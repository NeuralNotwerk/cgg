//! Task 6 integration tests: cross-file resolution for Python.

use assert_cmd::Command;
use std::fs;
use std::io::Write;
use std::path::Path;
use tempfile::TempDir;

fn cgg() -> Command {
    Command::cargo_bin("cgg").expect("cgg binary built")
}

fn write(dir: &Path, name: &str, body: &[u8]) {
    let p = dir.join(name);
    if let Some(parent) = p.parent() {
        fs::create_dir_all(parent).unwrap();
    }
    fs::File::create(&p).unwrap().write_all(body).unwrap();
}

fn mermaid_id(g: &str, qn: &str) -> Option<String> {
    g.lines().find_map(|l| {
        let l = l.trim();
        if l.starts_with(['C', 'N']) && l.contains(&format!("[\"{qn}\"]")) {
            Some(l.split('[').next()?.trim().to_string())
        } else {
            None
        }
    })
}

fn dead_code_qns(report: &Path) -> Vec<String> {
    let parsed: serde_json::Value =
        serde_json::from_str(&fs::read_to_string(report).unwrap()).unwrap();
    parsed["findings"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|f| f["qualified_name"].as_str().map(str::to_string))
        .collect()
}

#[test]
fn python_cross_file_import_resolves() {
    let tmp = TempDir::new().unwrap();
    write(
        tmp.path(),
        "helpers.py",
        b"def greet(name):\n    return name\n\ndef compute(x):\n    return x * 2\n",
    );
    write(
        tmp.path(),
        "main.py",
        b"from helpers import greet, compute\n\ndef process(name, x):\n    msg = greet(name)\n    return compute(x)\n",
    );

    let mmd = tmp.path().join("g.mmd");
    cgg()
        .args(["-t", "mermaid", "-o"])
        .arg(&mmd)
        .arg(tmp.path())
        .assert()
        .success();

    let g = fs::read_to_string(&mmd).unwrap();
    // Must include the process -> greet and process -> compute
    // cross-file edges.
    assert!(g.contains("main.process"), "mermaid:\n{g}");
    assert!(g.contains("helpers.greet"), "mermaid:\n{g}");
    assert!(g.contains("helpers.compute"), "mermaid:\n{g}");
    // Three callables minimum; at least two arrows targeting helpers.*.
    let arrow_lines: Vec<&str> = g.lines().filter(|l| l.contains(" --> ")).collect();
    assert!(
        arrow_lines.len() >= 2,
        "expected at least two edges, got {} in:\n{g}",
        arrow_lines.len()
    );
}

#[test]
fn python_module_alias_chain_resolves() {
    let tmp = TempDir::new().unwrap();
    write(
        tmp.path(),
        "stats.py",
        b"def average(xs):\n    return sum(xs) / len(xs)\n",
    );
    write(
        tmp.path(),
        "main.py",
        b"import stats as s\n\ndef run(xs):\n    return s.average(xs)\n",
    );

    let mmd = tmp.path().join("g.mmd");
    cgg()
        .args(["-t", "mermaid", "-o"])
        .arg(&mmd)
        .arg(tmp.path())
        .assert()
        .success();

    let g = fs::read_to_string(&mmd).unwrap();
    assert!(g.contains("main.run"));
    assert!(g.contains("stats.average"));
    // Expect at least one directed arrow.
    assert!(g.lines().any(|l| l.contains(" --> ")));
}

/// An unambiguous `from x import y` binding resolves at `high`.
///
/// This asserted `medium` until 0.6.6. That was the wrong calibration
/// and it had a concrete cost: same-file resolution scores `high`, so a
/// class method with a name colliding with an imported function
/// *outranked* the correct target. A single-candidate import binding is
/// not a guess — fan-out still scores `medium`, because that is one.
#[test]
fn audit_records_high_confidence_for_an_unambiguous_import() {
    let tmp = TempDir::new().unwrap();
    write(tmp.path(), "lib.py", b"def work():\n    return 1\n");
    write(
        tmp.path(),
        "caller.py",
        b"from lib import work\n\ndef main():\n    return work()\n",
    );

    let audit = tmp.path().join("run.json");
    cgg()
        .args(["--audit-format", "json", "--metrics"])
        .arg(&audit)
        .arg(tmp.path())
        .assert()
        .success();

    let text = fs::read_to_string(&audit).unwrap();
    let parsed: serde_json::Value = serde_json::from_str(&text).unwrap();
    let arr = parsed.as_array().unwrap();
    let finished = arr.iter().find(|e| e["event"] == "run_finished").unwrap();
    let confidence = &finished["metrics"]["confidence_histogram"];
    assert!(
        confidence["high"].as_u64().unwrap_or(0) >= 1,
        "an unambiguous import binding should resolve high: {confidence}"
    );
}

/// fork.5: the test-spy idiom — `real_launch = window._download.launch_worker`
/// then `real_launch(...)` — runs the real method. The chain types hop by
/// hop through the field table (`self._download = DownloadController(...)`
/// declared in `main.py`), so the call lands on the controller, not a
/// same-named facade elsewhere.
#[test]
fn python_member_alias_through_a_field_chain_resolves() {
    let tmp = TempDir::new().unwrap();
    write(
        tmp.path(),
        "store.py",
        b"class DownloadController:\n    def launch_worker(self, a):\n        return a\n",
    );
    write(
        tmp.path(),
        "main.py",
        b"from store import DownloadController\n\nclass MainWindow:\n    def __init__(self):\n        self._download = DownloadController(self)\n",
    );
    write(
        tmp.path(),
        "test_x.py",
        b"from main import MainWindow\n\ndef test_it():\n    window = MainWindow()\n    real_launch = window._download.launch_worker\n    real_launch(1)\n",
    );

    let out = tmp.path().join("g.json");
    cgg()
        .args(["-t", "json", "-o"])
        .arg(&out)
        .arg(tmp.path())
        .assert()
        .success();

    let g: serde_json::Value =
        serde_json::from_str(&fs::read_to_string(&out).unwrap()).unwrap();
    let callables = &g["callables"];
    let qn = |id: &serde_json::Value| {
        callables[id.as_str().unwrap()]["qualified_name"]
            .as_str()
            .unwrap_or("")
            .to_string()
    };
    let mut got = false;
    for e in g["edges"].as_array().unwrap() {
        let (s, d) = (qn(&e["src"]), qn(&e["dst"]));
        if s.ends_with("test_it") && d.ends_with("DownloadController.launch_worker") {
            got = true;
        }
    }
    assert!(
        got,
        "the alias call must bind the real method; edges: {:?}",
        g["edges"]
    );
}

/// fork.5: `host.launch_worker(...)` through an untyped receiver when a
/// facade and its delegatee both define the name — the call goes to the
/// facade, whose body calls the controller one hop away. Both used to
/// bind, putting the controller among the direct callers of a call that
/// happens one hop away.
#[test]
fn python_facade_delegation_binds_the_facade_not_the_delegatee() {
    let tmp = TempDir::new().unwrap();
    write(
        tmp.path(),
        "store.py",
        b"class DownloadController:
    def launch_worker(self, a):
        return a
",
    );
    write(
        tmp.path(),
        "main.py",
        b"from store import DownloadController

class MainWindow:
    def __init__(self):
        self._download = DownloadController(self)

    def launch_worker(self, a):
        self._download.launch_worker(a)
",
    );
    write(
        tmp.path(),
        "staging.py",
        b"class StagingController:
    def go(self, host):
        host.launch_worker(1)
",
    );

    let out = tmp.path().join("g.json");
    cgg()
        .args(["-t", "json", "-o"])
        .arg(&out)
        .arg(tmp.path())
        .assert()
        .success();

    let g: serde_json::Value =
        serde_json::from_str(&fs::read_to_string(&out).unwrap()).unwrap();
    let callables = &g["callables"];
    let qn = |id: &serde_json::Value| {
        callables[id.as_str().unwrap()]["qualified_name"]
            .as_str()
            .unwrap_or("")
            .to_string()
    };
    let edges: Vec<(String, String)> = g["edges"]
        .as_array()
        .unwrap()
        .iter()
        .map(|e| (qn(&e["src"]), qn(&e["dst"])))
        .collect();
    assert!(
        edges
            .iter()
            .any(|(s, d)| s.ends_with("StagingController.go")
                && d.ends_with("MainWindow.launch_worker")),
        "the call binds the facade; edges: {edges:?}"
    );
    assert!(
        !edges
            .iter()
            .any(|(s, d)| s.ends_with("StagingController.go")
                && d.ends_with("DownloadController.launch_worker")),
        "the delegatee is not a direct caller; edges: {edges:?}"
    );
}

#[test]
fn rust_cross_crate_use_resolves() {
    // Two-crate workspace; upstream defines `helper`, downstream
    // calls it via `use upstream::helper`.
    let tmp = TempDir::new().unwrap();

    // Workspace root
    write(
        tmp.path(),
        "Cargo.toml",
        br#"[workspace]
members = ["upstream", "downstream"]
"#,
    );

    // Upstream crate
    write(
        tmp.path(),
        "upstream/Cargo.toml",
        br#"[package]
name = "upstream"
version = "0.0.0"
edition = "2021"
"#,
    );
    write(
        tmp.path(),
        "upstream/src/lib.rs",
        b"pub fn helper() -> u32 { 42 }\npub fn unused() {}\n",
    );

    // Downstream crate
    write(
        tmp.path(),
        "downstream/Cargo.toml",
        br#"[package]
name = "downstream"
version = "0.0.0"
edition = "2021"
"#,
    );
    write(
        tmp.path(),
        "downstream/src/lib.rs",
        b"use upstream::helper;\n\npub fn caller() -> u32 { helper() }\n",
    );

    let mmd = tmp.path().join("g.mmd");
    cgg()
        .args(["-t", "mermaid", "-o"])
        .arg(&mmd)
        .arg(tmp.path())
        .assert()
        .success();

    let g = fs::read_to_string(&mmd).unwrap();
    // Both crates must have their callables extracted with the
    // crate-prefixed qualified name.
    assert!(
        g.contains("upstream::helper"),
        "missing upstream::helper in:\n{g}"
    );
    assert!(
        g.contains("downstream::caller"),
        "missing downstream::caller in:\n{g}"
    );
    // And a cross-crate edge downstream::caller -> upstream::helper.
    // Find the node ids and verify the arrow.
    let node_id = |qn: &str| {
        g.lines().find_map(|l| {
            let l = l.trim();
            if l.starts_with(['C', 'N']) && l.contains(&format!("[\"{qn}\"]")) {
                Some(l.split('[').next()?.trim().to_string())
            } else {
                None
            }
        })
    };
    let caller = node_id("downstream::caller").expect("node");
    let helper = node_id("upstream::helper").expect("node");
    let arrow = format!("{caller} --> {helper}");
    assert!(g.contains(&arrow), "missing edge {arrow} in:\n{g}");
}

#[test]
fn rust_pub_use_reexport_chains() {
    // `facade` re-exports `core_::work` as its own symbol; a caller
    // that imports `facade::work` should still resolve to the
    // original definition in `core_`.
    let tmp = TempDir::new().unwrap();

    write(
        tmp.path(),
        "Cargo.toml",
        br#"[workspace]
members = ["core_", "facade", "caller"]
"#,
    );

    write(
        tmp.path(),
        "core_/Cargo.toml",
        br#"[package]
name = "core_"
version = "0.0.0"
edition = "2021"
"#,
    );
    write(
        tmp.path(),
        "core_/src/lib.rs",
        b"pub fn work() -> i32 { 7 }\n",
    );

    write(
        tmp.path(),
        "facade/Cargo.toml",
        br#"[package]
name = "facade"
version = "0.0.0"
edition = "2021"
"#,
    );
    write(tmp.path(), "facade/src/lib.rs", b"pub use core_::work;\n");

    write(
        tmp.path(),
        "caller/Cargo.toml",
        br#"[package]
name = "caller"
version = "0.0.0"
edition = "2021"
"#,
    );
    write(
        tmp.path(),
        "caller/src/lib.rs",
        b"use facade::work;\n\npub fn run() -> i32 { work() }\n",
    );

    let mmd = tmp.path().join("g.mmd");
    cgg()
        .args(["-t", "mermaid", "-o"])
        .arg(&mmd)
        .arg(tmp.path())
        .assert()
        .success();

    let g = fs::read_to_string(&mmd).unwrap();
    // caller::run -> core_::work  (through the facade re-export).
    assert!(g.contains("core_::work"), "missing core_::work in:\n{g}");
    assert!(g.contains("caller::run"), "missing caller::run in:\n{g}");
    let node_id = |qn: &str| {
        g.lines().find_map(|l| {
            let l = l.trim();
            if l.starts_with(['C', 'N']) && l.contains(&format!("[\"{qn}\"]")) {
                Some(l.split('[').next()?.trim().to_string())
            } else {
                None
            }
        })
    };
    let run = node_id("caller::run").expect("node");
    let work = node_id("core_::work").expect("node");
    let arrow = format!("{run} --> {work}");
    assert!(
        g.contains(&arrow),
        "re-export chain missing edge {arrow}:\n{g}"
    );
}

#[test]
fn go_cross_package_call_resolves() {
    // Two-package Go fixture: `lib` defines `Helper`; `main` imports
    // lib and calls `lib.Helper()`.
    let tmp = TempDir::new().unwrap();
    write(
        tmp.path(),
        "lib/lib.go",
        b"package lib\n\nfunc Helper() int { return 1 }\n",
    );
    write(
        tmp.path(),
        "main.go",
        b"package main\n\nimport \"example.com/lib\"\n\nfunc Run() int { return lib.Helper() }\n",
    );

    let mmd = tmp.path().join("g.mmd");
    cgg()
        .args(["-t", "mermaid", "-o"])
        .arg(&mmd)
        .arg(tmp.path())
        .assert()
        .success();

    let g = fs::read_to_string(&mmd).unwrap();
    assert!(g.contains("main.Run"));
    assert!(g.contains("lib.Helper"));
    let node_id = |qn: &str| {
        g.lines().find_map(|l| {
            let l = l.trim();
            if l.starts_with(['C', 'N']) && l.contains(&format!("[\"{qn}\"]")) {
                Some(l.split('[').next()?.trim().to_string())
            } else {
                None
            }
        })
    };
    let run = node_id("main.Run").expect("main.Run node");
    let helper = node_id("lib.Helper").expect("lib.Helper node");
    let arrow = format!("{run} --> {helper}");
    assert!(g.contains(&arrow), "missing cross-package edge:\n{g}");
}

#[test]
fn go_aliased_import_resolves() {
    let tmp = TempDir::new().unwrap();
    write(
        tmp.path(),
        "stringz/stringz.go",
        b"package stringz\n\nfunc Upper(s string) string { return s }\n",
    );
    write(
        tmp.path(),
        "main.go",
        b"package main\n\nimport sz \"example.com/stringz\"\n\nfunc Run() string { return sz.Upper(\"hi\") }\n",
    );

    let mmd = tmp.path().join("g.mmd");
    cgg()
        .args(["-t", "mermaid", "-o"])
        .arg(&mmd)
        .arg(tmp.path())
        .assert()
        .success();

    let g = fs::read_to_string(&mmd).unwrap();
    assert!(g.contains("stringz.Upper"), "missing def:\n{g}");
    assert!(g.contains("main.Run"));
    let node_id = |qn: &str| {
        g.lines().find_map(|l| {
            let l = l.trim();
            if l.starts_with(['C', 'N']) && l.contains(&format!("[\"{qn}\"]")) {
                Some(l.split('[').next()?.trim().to_string())
            } else {
                None
            }
        })
    };
    let run = node_id("main.Run").expect("main.Run node");
    let upper = node_id("stringz.Upper").expect("stringz.Upper node");
    let arrow = format!("{run} --> {upper}");
    assert!(g.contains(&arrow), "aliased Go import failed:\n{g}");
}

#[test]
fn csharp_cross_file_namespace_call_resolves() {
    // Two C# files in the same namespace; one calls the other's
    // static method via the fully-qualified path.
    let tmp = TempDir::new().unwrap();
    write(
        tmp.path(),
        "helpers.cs",
        b"namespace App {\n    public static class Helpers {\n        public static int Add(int a, int b) { return a + b; }\n    }\n}\n",
    );
    write(
        tmp.path(),
        "main.cs",
        b"namespace App {\n    public class Runner {\n        public int Go() { return App.Helpers.Add(1, 2); }\n    }\n}\n",
    );

    let mmd = tmp.path().join("g.mmd");
    cgg()
        .args(["-t", "mermaid", "-o"])
        .arg(&mmd)
        .arg(tmp.path())
        .assert()
        .success();

    let g = fs::read_to_string(&mmd).unwrap();
    assert!(g.contains("App.Helpers.Add"), "missing def:\n{g}");
    assert!(g.contains("App.Runner.Go"), "missing def:\n{g}");
    let node_id = |qn: &str| {
        g.lines().find_map(|l| {
            let l = l.trim();
            if l.starts_with(['C', 'N']) && l.contains(&format!("[\"{qn}\"]")) {
                Some(l.split('[').next()?.trim().to_string())
            } else {
                None
            }
        })
    };
    let gogo = node_id("App.Runner.Go").expect("App.Runner.Go node");
    let add = node_id("App.Helpers.Add").expect("App.Helpers.Add node");
    let arrow = format!("{gogo} --> {add}");
    assert!(g.contains(&arrow), "missing C# cross-file edge:\n{g}");
}

#[test]
fn c_include_header_resolves() {
    // C project: header defines `add`, two TUs include it and call it.
    let tmp = TempDir::new().unwrap();
    write(tmp.path(), "helpers.h", b"int add(int a, int b);\n");
    write(
        tmp.path(),
        "helpers.c",
        b"#include \"helpers.h\"\nint add(int a, int b) { return a + b; }\n",
    );
    write(
        tmp.path(),
        "main.c",
        b"#include \"helpers.h\"\nint run() { return add(1, 2); }\n",
    );

    let mmd = tmp.path().join("g.mmd");
    cgg()
        .args(["-t", "mermaid", "-o"])
        .arg(&mmd)
        .arg(tmp.path())
        .assert()
        .success();

    let g = fs::read_to_string(&mmd).unwrap();
    assert!(g.contains("run"), "missing run:\n{g}");
    assert!(g.contains("add"), "missing add:\n{g}");
    // Find the run node and any add node, then check an edge exists.
    let node_id = |qn: &str| -> Vec<String> {
        g.lines()
            .filter_map(|l| {
                let l = l.trim();
                // A repeated name carries ` @ <file>` (mermaid labels).
                if l.starts_with(['C', 'N'])
                    && (l.contains(&format!("[\"{qn}\"]"))
                        || l.contains(&format!("[\"{qn} @ ")))
                {
                    Some(l.split('[').next()?.trim().to_string())
                } else {
                    None
                }
            })
            .collect()
    };
    let runs = node_id("run");
    let adds = node_id("add");
    assert!(!runs.is_empty(), "no run node");
    assert!(!adds.is_empty(), "no add node");
    let has_edge = runs
        .iter()
        .any(|r| adds.iter().any(|a| g.contains(&format!("{r} --> {a}"))));
    assert!(has_edge, "missing C include edge:\n{g}");
}

#[test]
fn cpp_namespace_cross_file_resolves() {
    // C++ project: header declares namespace::class::method; impl
    // file defines it; caller includes header and calls it.
    let tmp = TempDir::new().unwrap();
    write(
        tmp.path(),
        "math.hpp",
        b"namespace math {\nclass Calc {\npublic:\n    static int add(int a, int b);\n};\n}\n",
    );
    write(
        tmp.path(),
        "math.cpp",
        b"#include \"math.hpp\"\nnamespace math {\nint helper(int a, int b) { return a + b; }\nint Calc::add(int a, int b) { return helper(a, b); }\n}\n",
    );
    write(
        tmp.path(),
        "main.cpp",
        b"#include \"math.hpp\"\nint run() { return math::Calc::add(1, 2); }\n",
    );

    let mmd = tmp.path().join("g.mmd");
    cgg()
        .args(["-t", "mermaid", "-o"])
        .arg(&mmd)
        .arg(tmp.path())
        .assert()
        .success();

    let g = fs::read_to_string(&mmd).unwrap();
    assert!(g.contains("run"), "missing run:\n{g}");
    // The qualified call `math::Calc::add` should resolve.
    assert!(
        g.contains("math::Calc::add"),
        "missing math::Calc::add:\n{g}"
    );
    let node_id = |qn: &str| {
        g.lines().find_map(|l| {
            let l = l.trim();
            if l.starts_with(['C', 'N']) && l.contains(&format!("[\"{qn}\"]")) {
                Some(l.split('[').next()?.trim().to_string())
            } else {
                None
            }
        })
    };
    // The header declaration and the .cpp body are one function. The
    // edge has to land on the body, which is the node that calls helper.
    let add_nodes: Vec<&str> = g
        .lines()
        .filter(|l| l.contains("[\"math::Calc::add\"]"))
        .collect();
    assert_eq!(
        add_nodes.len(),
        1,
        "prototype and body should be one node:\n{g}"
    );
    let run = node_id("run").expect("run node");
    let add = node_id("math::Calc::add").expect("math::Calc::add node");
    let arrow = format!("{run} --> {add}");
    assert!(g.contains(&arrow), "missing C++ cross-file edge:\n{g}");
    let helper = node_id("math::helper").expect("math::helper node");
    let into_body = format!("{add} --> {helper}");
    assert!(
        g.contains(&into_body),
        "call from add should leave the definition, not an empty prototype:\n{g}"
    );
}

#[test]
fn cpp_typed_local_and_field_chain_resolve() {
    // `Kernel* kernel` types `kernel->add_module`. `streams` is a field
    // declared on the class, so `kernel->streams->printf` types as
    // StreamOutput even though the call and the field are in different
    // files. `this->streams` inside the method does the same.
    let tmp = TempDir::new().unwrap();
    write(
        tmp.path(),
        "kernel.h",
        b"class StreamOutput {\npublic:\n    void printf(const char*);\n};\nclass Kernel {\npublic:\n    StreamOutput* streams;\n    void add_module(int);\n};\n",
    );
    write(
        tmp.path(),
        "kernel.cpp",
        b"#include \"kernel.h\"\nvoid StreamOutput::printf(const char*) {}\nvoid Kernel::add_module(int) { this->streams->printf(\"x\"); }\n",
    );
    write(
        tmp.path(),
        "main.cpp",
        b"#include \"kernel.h\"\nvoid init() {\n    Kernel* kernel = new Kernel();\n    kernel->add_module(1);\n    kernel->streams->printf(\"hi\");\n}\nvoid shout(StreamOutput* stream) { stream->printf(\"z\"); }\n",
    );

    let mmd = tmp.path().join("g.mmd");
    cgg()
        .args(["-t", "mermaid", "-o"])
        .arg(&mmd)
        .arg(tmp.path())
        .assert()
        .success();

    let g = fs::read_to_string(&mmd).unwrap();
    let node_id = |qn: &str| {
        g.lines().find_map(|l| {
            let l = l.trim();
            if l.starts_with(['C', 'N']) && l.contains(&format!("[\"{qn}\"]")) {
                Some(l.split('[').next()?.trim().to_string())
            } else {
                None
            }
        })
    };
    let init = node_id("init").unwrap_or_else(|| panic!("init:\n{g}"));
    let add = node_id("Kernel::add_module").unwrap_or_else(|| panic!("add:\n{g}"));
    let printf =
        node_id("StreamOutput::printf").unwrap_or_else(|| panic!("printf:\n{g}"));
    let shout = node_id("shout").unwrap_or_else(|| panic!("shout:\n{g}"));
    assert!(
        g.contains(&format!("{init} --> {add}")),
        "kernel->add_module did not resolve:\n{g}"
    );
    assert!(
        g.contains(&format!("{init} --> {printf}")),
        "kernel->streams->printf did not resolve:\n{g}"
    );
    assert!(
        g.contains(&format!("{add} --> {printf}")),
        "this->streams->printf did not resolve:\n{g}"
    );
    assert!(
        g.contains(&format!("{shout} --> {printf}")),
        "stream parameter did not resolve:\n{g}"
    );
}

#[test]
fn cpp_same_local_name_in_two_functions_keeps_each_type() {
    let tmp = TempDir::new().unwrap();
    write(
        tmp.path(),
        "io.h",
        b"class StreamOutput {\npublic:\n    void printf(const char*);\n};\nclass Kernel {\npublic:\n    void add_module(int);\n};\n",
    );
    write(
        tmp.path(),
        "io.cpp",
        b"#include \"io.h\"\nvoid StreamOutput::printf(const char*) {}\nvoid Kernel::add_module(int) {}\nvoid a() { StreamOutput* stream; stream->printf(\"x\"); }\nvoid b() { Kernel* stream; stream->add_module(1); }\n",
    );
    let mmd = tmp.path().join("g.mmd");
    cgg()
        .args(["-t", "mermaid", "-o"])
        .arg(&mmd)
        .arg(tmp.path())
        .assert()
        .success();
    let g = fs::read_to_string(&mmd).unwrap();
    let node_id = |qn: &str| -> Option<String> {
        g.lines().find_map(|l| {
            let l = l.trim();
            if l.starts_with(['C', 'N']) && l.contains(&format!("[\"{qn}\"]")) {
                Some(l.split('[').next()?.trim().to_string())
            } else {
                None
            }
        })
    };
    let a = node_id("a").unwrap_or_else(|| panic!("a:\n{g}"));
    let b = node_id("b").unwrap_or_else(|| panic!("b:\n{g}"));
    let printf =
        node_id("StreamOutput::printf").unwrap_or_else(|| panic!("printf:\n{g}"));
    let add = node_id("Kernel::add_module").unwrap_or_else(|| panic!("add:\n{g}"));
    assert!(g.contains(&format!("{a} --> {printf}")), "a:\n{g}");
    assert!(g.contains(&format!("{b} --> {add}")), "b:\n{g}");
    assert!(
        !g.contains(&format!("{a} --> {add}")),
        "a must not pick b's stream:\n{g}"
    );
}

#[test]
fn cpp_object_like_macro_receivers_resolve() {
    // `#define THEKERNEL Kernel::instance` and aliases that hop through
    // it. The receiver is uppercase, so without macro typing it would
    // be left alone as a path and never bind.
    let tmp = TempDir::new().unwrap();
    write(
        tmp.path(),
        "kernel.h",
        b"#define THEKERNEL Kernel::instance\n#define THEROBOT THEKERNEL->robot\nclass StreamOutput {\npublic:\n    void printf(const char*);\n};\nclass Robot {\npublic:\n    void on_idle();\n};\nclass Kernel {\npublic:\n    static Kernel* instance;\n    StreamOutput* streams;\n    Robot* robot;\n    void add_module(int);\n};\n",
    );
    write(
        tmp.path(),
        "kernel.cpp",
        b"#include \"kernel.h\"\nKernel* Kernel::instance;\nvoid StreamOutput::printf(const char*) {}\nvoid Robot::on_idle() {}\nvoid Kernel::add_module(int) {}\n",
    );
    write(
        tmp.path(),
        "main.cpp",
        b"#include \"kernel.h\"\nvoid init() {\n    THEKERNEL->add_module(1);\n    THEKERNEL->streams->printf(\"hi\");\n    THEROBOT->on_idle();\n}\n",
    );

    let mmd = tmp.path().join("g.mmd");
    cgg()
        .args(["-t", "mermaid", "-o"])
        .arg(&mmd)
        .arg(tmp.path())
        .assert()
        .success();
    let g = fs::read_to_string(&mmd).unwrap();
    let node_id = |qn: &str| -> Option<String> {
        g.lines().find_map(|l| {
            let l = l.trim();
            if l.starts_with(['C', 'N']) && l.contains(&format!("[\"{qn}\"]")) {
                Some(l.split('[').next()?.trim().to_string())
            } else {
                None
            }
        })
    };
    let init = node_id("init").unwrap_or_else(|| panic!("init:\n{g}"));
    let add = node_id("Kernel::add_module").unwrap_or_else(|| panic!("add:\n{g}"));
    let printf =
        node_id("StreamOutput::printf").unwrap_or_else(|| panic!("printf:\n{g}"));
    let idle = node_id("Robot::on_idle").unwrap_or_else(|| panic!("on_idle:\n{g}"));
    assert!(
        g.contains(&format!("{init} --> {add}")),
        "THEKERNEL->add_module:\n{g}"
    );
    assert!(
        g.contains(&format!("{init} --> {printf}")),
        "THEKERNEL->streams->printf:\n{g}"
    );
    assert!(
        g.contains(&format!("{init} --> {idle}")),
        "THEROBOT->on_idle:\n{g}"
    );
}

/// Edges from `tmp` as (src, dst, confidence), rendered through `-t json`.
fn cpp_edges(tmp: &Path) -> Vec<(String, String, String)> {
    let out = tmp.join("g.json");
    cgg()
        .args(["-t", "json", "-o"])
        .arg(&out)
        .arg(tmp)
        .assert()
        .success();
    let g: serde_json::Value =
        serde_json::from_str(&fs::read_to_string(&out).unwrap()).unwrap();
    let c = g["callables"].as_object().unwrap();
    let file = |id: &serde_json::Value| {
        let f = c[id.as_str().unwrap()]["file"].as_str().unwrap();
        let p = g["files"][f]["path"].as_str().unwrap();
        // cgg reports `/`-separated paths on every platform (Windows
        // included), so `/` alone ends the file name.
        p.rsplit('/').next().unwrap().to_string()
    };
    let qn = |id: &serde_json::Value| {
        c[id.as_str().unwrap()]["qualified_name"]
            .as_str()
            .unwrap()
            .to_string()
    };
    let mut v: Vec<_> = g["edges"]
        .as_array()
        .unwrap()
        .iter()
        .map(|e| {
            (
                qn(&e["src"]),
                format!("{}@{}", qn(&e["dst"]), file(&e["dst"])),
                e["confidence"].as_str().unwrap().to_string(),
            )
        })
        .collect();
    v.sort();
    v
}

#[test]
fn cpp_header_declaration_merged_into_a_body_elsewhere_still_binds_through_include() {
    // The caller includes only the header; the body lives in a .cpp it
    // never includes. Merging the prototype away must not lose the call.
    let tmp = TempDir::new().unwrap();
    write(
        tmp.path(),
        "mocks/mock.h",
        b"#pragma once\nvoid mock_set_threads(int n);\n",
    );
    write(
        tmp.path(),
        "mocks/mock.cpp",
        b"#include \"mock.h\"\nvoid mock_set_threads(int n) { (void)n; }\n",
    );
    write(
        tmp.path(),
        "tests/t.cpp",
        b"#include \"mock.h\"\nvoid run_test() { mock_set_threads(3); }\n",
    );
    assert_eq!(
        cpp_edges(tmp.path()),
        vec![(
            "run_test".into(),
            "mock_set_threads@mock.cpp".into(),
            "high".into()
        )]
    );
}

#[test]
fn cpp_free_function_declared_in_several_programs_binds_to_its_own_declaration() {
    // Independent samples each declare and define `cpu_ref`. Merging one
    // sample's declaration into every same-named body made the call
    // ambiguous; it binds to the declaration in its own file instead.
    let tmp = TempDir::new().unwrap();
    for s in ["a", "b"] {
        write(
            tmp.path(),
            &format!("{s}/main.cpp"),
            b"extern \"C\" void cpu_ref(float *out, int n);\nint main() { cpu_ref(0, 1); return 0; }\n",
        );
        write(
            tmp.path(),
            &format!("{s}/gold.cpp"),
            b"extern \"C\" void cpu_ref(float *out, int n) { (void)out; (void)n; }\n",
        );
    }
    let e = cpp_edges(tmp.path());
    let calls: Vec<_> = e.iter().filter(|(s, _, _)| s == "main").collect();
    assert_eq!(calls.len(), 2, "one edge per program: {e:?}");
    assert!(
        calls
            .iter()
            .all(|(_, d, c)| d == "cpu_ref@main.cpp" && c == "high"),
        "{e:?}"
    );
}

#[test]
fn cpp_receiver_typed_through_an_alias_reaches_the_aliased_class() {
    // A `.hpp`, not a `.h`: a bare `.h` without a same-stem `.cpp` is
    // parsed as C, which has no templates (a known limitation).
    // `Rect` names no class; `using Rect = TRect<float>` makes it one.
    // A typed receiver or static call through the alias must land on
    // `TRect`, not on nothing.
    let tmp = TempDir::new().unwrap();
    write(
        tmp.path(),
        "rect.hpp",
        b"template <class T> struct TRect {\n  static TRect MakeXYWH(T x) { return TRect(); }\n  T GetRight() const { return r; }\n  T r;\n};\nusing Rect = TRect<float>;\ntypedef TRect<int> IRect;\n",
    );
    write(
        tmp.path(),
        "use.cpp",
        b"#include \"rect.hpp\"\nfloat use() {\n  Rect rect = Rect::MakeXYWH(1);\n  IRect ir;\n  ir.GetRight();\n  return rect.GetRight();\n}\n",
    );
    let e = cpp_edges(tmp.path());
    for dst in ["TRect::MakeXYWH@rect.hpp", "TRect::GetRight@rect.hpp"] {
        assert!(
            e.iter()
                .any(|(s, d, c)| s == "use" && d == dst && c != "low"),
            "missing use -> {dst}: {e:?}"
        );
    }
}

#[test]
fn cpp_receiver_of_an_outside_base_reaches_the_classes_deriving_from_it() {
    // `ITextProvider` is a COM interface cgg never sees. A call through it
    // may be any class here that implements it, a medium guess, and is no
    // unrelated class's method of the name.
    let tmp = TempDir::new().unwrap();
    write(
        tmp.path(),
        "impl.cc",
        b"class TextProviderWin : public ITextProvider {\npublic:\n  int GetSelection(int x);\n};\nint TextProviderWin::GetSelection(int x) { return x; }\nclass Listbox {\npublic:\n  int GetSelection(int x);\n};\nint Listbox::GetSelection(int x) { return x; }\n",
    );
    write(
        tmp.path(),
        "use.cc",
        b"struct ITextProvider;\nint probe(ITextProvider* document_provider) {\n  return document_provider->GetSelection(1);\n}\n",
    );
    let e = cpp_edges(tmp.path());
    assert_eq!(
        e,
        vec![(
            "probe".into(),
            "TextProviderWin::GetSelection@impl.cc".into(),
            "medium".into()
        )]
    );
}

#[test]
fn cpp_template_member_prototype_unifies_with_its_out_of_line_body() {
    // `Cursor::name` (in-class) and `Cursor<A>::name` (out of line) are one
    // member; left apart, every bare call to it inside the class is
    // ambiguous between the two.
    let tmp = TempDir::new().unwrap();
    write(
        tmp.path(),
        "cursor.hpp",
        b"template <typename A> class Cursor {\npublic:\n  int name(int x);\n  int step();\n};\ntemplate <typename A> int Cursor<A>::name(int x) { return x; }\ntemplate <typename A> int Cursor<A>::step() { return name(1); }\n",
    );
    let e = cpp_edges(tmp.path());
    assert!(
        e.contains(&(
            "Cursor<A>::step".into(),
            "Cursor<A>::name@cursor.hpp".into(),
            "high".into()
        )),
        "{e:?}"
    );
}

#[test]
fn chained_call_dropped_at_the_cap_stays_in_the_audit_when_the_inner_call_resolves() {
    // `runners.Get()->Post(1)`: both calls start at `runners`, so they
    // share a site byte. `Get` resolves; `Post` has more same-named
    // candidates than the cap and is dropped. The inner call's edge must
    // not erase the outer call's `fanout-cap-exceeded` record — a drop is
    // never silent.
    let tmp = TempDir::new().unwrap();
    let mut lib = String::new();
    for i in 0..7 {
        lib.push_str(&format!(
            "class R{i} {{\npublic:\n  void Post(int t);\n}};\nvoid R{i}::Post(int t) {{}}\n"
        ));
    }
    write(tmp.path(), "lib.cc", lib.as_bytes());
    write(
        tmp.path(),
        "use.cc",
        b"class Runners {\npublic:\n  R0* Get();\n};\nR0* Runners::Get() { return nullptr; }\nvoid go(Runners& runners) {\n  runners.Get()->Post(1);\n}\n",
    );
    let out = tmp.path().join("g.json");
    cgg()
        .args(["-t", "json", "-o"])
        .arg(&out)
        .arg(tmp.path())
        .assert()
        .success();
    let g: serde_json::Value =
        serde_json::from_str(&fs::read_to_string(&out).unwrap()).unwrap();
    let posts: Vec<_> = g["unresolved"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|u| u["name"] == "Post" && u["site_line"] == 7)
        .collect();
    assert_eq!(
        posts.len(),
        1,
        "the dropped Post call must be audited: {}",
        g["unresolved"]
    );
    assert_eq!(posts[0]["reason"]["stage"], "fanout-cap-exceeded");
}

#[test]
fn cpp_bare_call_in_a_member_prefers_the_enclosing_class() {
    // Unqualified lookup inside a member function searches the class
    // first: `get(...)` in `Reader::read` is `Reader::get`, not the
    // unrelated free `get` defined in the same file.
    let tmp = TempDir::new().unwrap();
    write(
        tmp.path(),
        "r.cpp",
        b"int get() { return 1; }\nclass Reader {\npublic:\n    int get(int n) { return n; }\n    int read() { return get(2); }\n};\n",
    );
    let e = cpp_edges(tmp.path());
    assert!(
        e.contains(&(
            "Reader::read".into(),
            "Reader::get@r.cpp".into(),
            "high".into()
        )),
        "{e:?}"
    );
}

#[test]
fn cpp_typed_call_reaches_every_definition_not_only_the_last() {
    // Two translation units define Kernel::add_module. by_qn keeps one
    // of them; a typed call must still reach both, or every call lands
    // on whichever file was indexed last.
    let tmp = TempDir::new().unwrap();
    write(
        tmp.path(),
        "kernel.h",
        b"class Kernel {\npublic:\n    Kernel();\n    void add_module(int);\n};\n",
    );
    write(
        tmp.path(),
        "kernel.cpp",
        b"#include \"kernel.h\"\nKernel::Kernel() {}\nvoid helper() {}\nvoid Kernel::add_module(int) { helper(); }\n",
    );
    write(
        tmp.path(),
        "stub.cpp",
        b"#include \"kernel.h\"\nvoid Kernel::add_module(int) {}\n",
    );
    write(
        tmp.path(),
        "main.cpp",
        b"#include \"kernel.h\"\nvoid init() {\n    Kernel* kernel = new Kernel();\n    kernel->add_module(1);\n}\n",
    );
    let mmd = tmp.path().join("g.mmd");
    cgg()
        .args(["-t", "mermaid", "-o"])
        .arg(&mmd)
        .arg(tmp.path())
        .assert()
        .success();
    let g = fs::read_to_string(&mmd).unwrap();
    let ids = |qn: &str| -> Vec<String> {
        g.lines()
            .filter_map(|l| {
                let l = l.trim();
                // A repeated name carries ` @ <file>` (mermaid labels).
                if l.starts_with(['C', 'N'])
                    && (l.contains(&format!("[\"{qn}\"]"))
                        || l.contains(&format!("[\"{qn} @ ")))
                {
                    Some(l.split('[').next()?.trim().to_string())
                } else {
                    None
                }
            })
            .collect()
    };
    let init = ids("init");
    let adds = ids("Kernel::add_module");
    let helpers = ids("helper");
    assert_eq!(init.len(), 1, "init:\n{g}");
    assert_eq!(adds.len(), 2, "both definitions:\n{g}");
    // Either confidence: `-->` (high) or `-->|?|` (not high).
    let arrow = |a: &str, b: &str| {
        g.contains(&format!("{a} --> {b}")) || g.contains(&format!("{a} -->|?| {b}"))
    };
    assert!(
        adds.iter().all(|a| arrow(&init[0], a)),
        "typed call should reach both definitions:\n{g}"
    );
    assert_eq!(helpers.len(), 1, "helper:\n{g}");
    assert!(
        arrow(&adds[0], &helpers[0]) || arrow(&adds[1], &helpers[0]),
        "the real body calls helper:\n{g}"
    );
}

#[test]
fn cpp_virtual_call_reaches_overrides() {
    let tmp = TempDir::new().unwrap();
    write(
        tmp.path(),
        "shape.h",
        b"class Shape {\npublic:\n    virtual void draw();\n};\nclass Circle : public Shape {\npublic:\n    void draw();\n};\nclass Square : public Shape {\npublic:\n    void draw();\n};\n",
    );
    write(
        tmp.path(),
        "shape.cpp",
        b"#include \"shape.h\"\nvoid Shape::draw() {}\nvoid Circle::draw() {}\nvoid Square::draw() {}\n",
    );
    write(
        tmp.path(),
        "main.cpp",
        b"#include \"shape.h\"\nvoid render(Shape* s) { s->draw(); }\n",
    );
    let mmd = tmp.path().join("g.mmd");
    cgg()
        .args(["--dynamic-dispatch", "-t", "mermaid", "-o"])
        .arg(&mmd)
        .arg(tmp.path())
        .assert()
        .success();
    let g = fs::read_to_string(&mmd).unwrap();
    let node_id = |qn: &str| -> Option<String> {
        g.lines().find_map(|l| {
            let l = l.trim();
            if l.starts_with(['C', 'N']) && l.contains(&format!("[\"{qn}\"]")) {
                Some(l.split('[').next()?.trim().to_string())
            } else {
                None
            }
        })
    };
    let render = node_id("render").unwrap_or_else(|| panic!("render:\n{g}"));
    let shape = node_id("Shape::draw").unwrap_or_else(|| panic!("Shape::draw:\n{g}"));
    let circle = node_id("Circle::draw").unwrap_or_else(|| panic!("Circle::draw:\n{g}"));
    let square = node_id("Square::draw").unwrap_or_else(|| panic!("Square::draw:\n{g}"));
    assert!(g.contains(&format!("{render} --> {shape}")), "base:\n{g}");
    assert!(
        g.contains(&format!("{render} -->|dyn| {circle}")),
        "Circle override should be dyn:\n{g}"
    );
    assert!(
        g.contains(&format!("{render} -->|dyn| {square}")),
        "Square override should be dyn:\n{g}"
    );
}

#[test]
fn cpp_virtual_overrides_are_not_capped() {
    // Duck-typed fan-out stops at 5. A vtable is the real override set
    // and must not be dropped when a class has more children than that.
    let tmp = TempDir::new().unwrap();
    let mut header =
        String::from("class Shape {\npublic:\n    virtual void draw();\n};\n");
    let mut body = String::from("#include \"shape.h\"\nvoid Shape::draw() {}\n");
    for i in 0..6 {
        header.push_str(&format!(
            "class D{i} : public Shape {{\npublic:\n    void draw();\n}};\n"
        ));
        body.push_str(&format!("void D{i}::draw() {{}}\n"));
    }
    write(tmp.path(), "shape.h", header.as_bytes());
    write(tmp.path(), "shape.cpp", body.as_bytes());
    write(
        tmp.path(),
        "main.cpp",
        b"#include \"shape.h\"\nvoid render(Shape* s) { s->draw(); }\n",
    );
    let mmd = tmp.path().join("g.mmd");
    cgg()
        .args(["--dynamic-dispatch", "-t", "mermaid", "-o"])
        .arg(&mmd)
        .arg(tmp.path())
        .assert()
        .success();
    let g = fs::read_to_string(&mmd).unwrap();
    let node_id = |qn: &str| -> Option<String> {
        g.lines().find_map(|l| {
            let l = l.trim();
            if l.starts_with(['C', 'N']) && l.contains(&format!("[\"{qn}\"]")) {
                Some(l.split('[').next()?.trim().to_string())
            } else {
                None
            }
        })
    };
    let render = node_id("render").unwrap_or_else(|| panic!("render:\n{g}"));
    for i in 0..6 {
        let d =
            node_id(&format!("D{i}::draw")).unwrap_or_else(|| panic!("D{i}::draw:\n{g}"));
        assert!(
            g.contains(&format!("{render} -->|dyn| {d}")),
            "override D{i} missing (cap would drop it):\n{g}"
        );
    }
}

#[test]
fn cpp_non_virtual_call_does_not_fan_out_to_overrides() {
    let tmp = TempDir::new().unwrap();
    write(
        tmp.path(),
        "shape.h",
        b"class Shape {\npublic:\n    void draw();\n};\nclass Circle : public Shape {\npublic:\n    void draw();\n};\n",
    );
    write(
        tmp.path(),
        "shape.cpp",
        b"#include \"shape.h\"\nvoid Shape::draw() {}\nvoid Circle::draw() {}\n",
    );
    write(
        tmp.path(),
        "main.cpp",
        b"#include \"shape.h\"\nvoid render(Shape* s) { s->draw(); }\n",
    );
    let mmd = tmp.path().join("g.mmd");
    cgg()
        .args(["--dynamic-dispatch", "-t", "mermaid", "-o"])
        .arg(&mmd)
        .arg(tmp.path())
        .assert()
        .success();
    let g = fs::read_to_string(&mmd).unwrap();
    let node_id = |qn: &str| -> Option<String> {
        g.lines().find_map(|l| {
            let l = l.trim();
            if l.starts_with(['C', 'N']) && l.contains(&format!("[\"{qn}\"]")) {
                Some(l.split('[').next()?.trim().to_string())
            } else {
                None
            }
        })
    };
    let render = node_id("render").unwrap_or_else(|| panic!("render:\n{g}"));
    let shape = node_id("Shape::draw").unwrap_or_else(|| panic!("Shape::draw:\n{g}"));
    let circle = node_id("Circle::draw").unwrap_or_else(|| panic!("Circle::draw:\n{g}"));
    assert!(g.contains(&format!("{render} --> {shape}")), "base:\n{g}");
    assert!(
        !g.contains(&format!("{render} --> {circle}")),
        "non-virtual must not fan out from the call site:\n{g}"
    );
    assert!(
        !g.contains(&format!("{shape} -->|dyn| {circle}")),
        "non-virtual C++ must not grow a declaration→override dyn edge:\n{g}"
    );
    assert_eq!(
        g.matches("-->|dyn|").count(),
        0,
        "this fixture has no virtual slot; dyn edges would be a language leak:\n{g}"
    );
}

#[test]
fn cpp_typed_derived_pointer_does_not_reach_sibling_overrides() {
    let tmp = TempDir::new().unwrap();
    write(
        tmp.path(),
        "shape.h",
        b"class Shape {\npublic:\n    virtual void draw();\n};\nclass Circle : public Shape {\npublic:\n    void draw();\n};\nclass Square : public Shape {\npublic:\n    void draw();\n};\n",
    );
    write(
        tmp.path(),
        "shape.cpp",
        b"#include \"shape.h\"\nvoid Shape::draw() {}\nvoid Circle::draw() {}\nvoid Square::draw() {}\n",
    );
    write(
        tmp.path(),
        "main.cpp",
        b"#include \"shape.h\"\nvoid render(Circle* c) { c->draw(); }\n",
    );
    let mmd = tmp.path().join("g.mmd");
    cgg()
        .args(["-t", "mermaid", "-o"])
        .arg(&mmd)
        .arg(tmp.path())
        .assert()
        .success();
    let g = fs::read_to_string(&mmd).unwrap();
    let node_id = |qn: &str| -> Option<String> {
        g.lines().find_map(|l| {
            let l = l.trim();
            if l.starts_with(['C', 'N']) && l.contains(&format!("[\"{qn}\"]")) {
                Some(l.split('[').next()?.trim().to_string())
            } else {
                None
            }
        })
    };
    let render = node_id("render").unwrap_or_else(|| panic!("render:\n{g}"));
    let circle = node_id("Circle::draw").unwrap_or_else(|| panic!("Circle::draw:\n{g}"));
    let square = node_id("Square::draw").unwrap_or_else(|| panic!("Square::draw:\n{g}"));
    assert!(
        g.contains(&format!("{render} --> {circle}")),
        "typed Circle* should call Circle::draw:\n{g}"
    );
    assert!(
        !g.contains(&format!("{render} --> {square}"))
            && !g.contains(&format!("{render} -->|dyn| {square}")),
        "sibling Square::draw must not be reached:\n{g}"
    );
}

#[test]
fn cpp_virtual_dyn_edges_are_opt_in_behind_dynamic_dispatch() {
    let tmp = TempDir::new().unwrap();
    write(
        tmp.path(),
        "shape.h",
        b"class Shape {\npublic:\n    virtual void draw();\n};\nclass Circle : public Shape {\npublic:\n    void draw();\n};\n",
    );
    write(
        tmp.path(),
        "shape.cpp",
        b"#include \"shape.h\"\nvoid Shape::draw() {}\nvoid Circle::draw() {}\n",
    );
    write(
        tmp.path(),
        "main.cpp",
        b"#include \"shape.h\"\nvoid render(Shape* s) { s->draw(); }\n",
    );
    let run = |name: &str, extra: &[&str]| {
        let out = tmp.path().join(name);
        let mut cmd = cgg();
        cmd.args(["-t", "mermaid", "-o"]).arg(&out);
        cmd.args(extra);
        cmd.arg(tmp.path()).assert().success();
        fs::read_to_string(&out)
            .unwrap()
            .matches("-->|dyn|")
            .count()
    };
    let plain = run("p.mmd", &[]);
    let flagged = run("d.mmd", &["--dynamic-dispatch"]);
    assert_eq!(
        plain, 0,
        "C++ vtable fan-out is opt-in: the default graph carries no dyn edges"
    );
    assert!(
        flagged >= 1,
        "--dynamic-dispatch must add the C++ vtable edges"
    );
}

#[test]
fn cpp_member_pointer_table_reaches_overrides() {
    let tmp = TempDir::new().unwrap();
    write(
        tmp.path(),
        "module.h",
        b"class Module {\npublic:\n    virtual void on_idle(void*);\n    virtual void on_tick(void*);\n};\nclass Robot : public Module {\npublic:\n    void on_idle(void*);\n};\ntypedef void (Module::*CB)(void*);\nextern const CB table[2];\n",
    );
    write(
        tmp.path(),
        "module.cpp",
        b"#include \"module.h\"\nconst CB table[2] = { &Module::on_idle, &Module::on_tick };\nvoid Module::on_idle(void*) {}\nvoid Module::on_tick(void*) {}\nvoid Robot::on_idle(void*) {}\n",
    );
    write(
        tmp.path(),
        "kernel.cpp",
        b"#include \"module.h\"\nvoid call_event(Module* m, int i) { (m->*table[i])(0); }\n",
    );
    let mmd = tmp.path().join("g.mmd");
    cgg()
        .args(["--dynamic-dispatch", "-t", "mermaid", "-o"])
        .arg(&mmd)
        .arg(tmp.path())
        .assert()
        .success();
    let g = fs::read_to_string(&mmd).unwrap();
    let node_id = |qn: &str| -> Option<String> {
        g.lines().find_map(|l| {
            let l = l.trim();
            if l.starts_with(['C', 'N']) && l.contains(&format!("[\"{qn}\"]")) {
                Some(l.split('[').next()?.trim().to_string())
            } else {
                None
            }
        })
    };
    let call = node_id("call_event").unwrap_or_else(|| panic!("call_event:\n{g}"));
    let idle = node_id("Module::on_idle").unwrap_or_else(|| panic!("on_idle:\n{g}"));
    let tick = node_id("Module::on_tick").unwrap_or_else(|| panic!("on_tick:\n{g}"));
    let robot =
        node_id("Robot::on_idle").unwrap_or_else(|| panic!("Robot::on_idle:\n{g}"));
    assert!(
        g.contains(&format!("{call} -->|dyn| {idle}")),
        "table on_idle:\n{g}"
    );
    assert!(
        g.contains(&format!("{call} -->|dyn| {tick}")),
        "table on_tick:\n{g}"
    );
    assert!(
        g.contains(&format!("{call} -->|dyn| {robot}")),
        "override of table take:\n{g}"
    );
}

#[test]
fn js_esm_import_resolves() {
    // JS project: utils.js exports helper; main.js imports and calls it.
    let tmp = TempDir::new().unwrap();
    write(
        tmp.path(),
        "utils.js",
        b"export function helper() { return 1; }\nexport function scale(x) { return helper() * x; }\n",
    );
    write(
        tmp.path(),
        "main.js",
        b"import { helper, scale } from './utils.js';\nfunction run() { helper(); scale(2); }\n",
    );

    let mmd = tmp.path().join("g.mmd");
    cgg()
        .args(["-t", "mermaid", "-o"])
        .arg(&mmd)
        .arg(tmp.path())
        .assert()
        .success();

    let g = fs::read_to_string(&mmd).unwrap();
    assert!(g.contains("helper"), "missing helper:\n{g}");
    assert!(g.contains("scale"), "missing scale:\n{g}");
    assert!(g.contains("run"), "missing run:\n{g}");
    // scale -> helper is intra-file; run -> helper and run -> scale are cross-file.
    let node_ids = |qn: &str| -> Vec<String> {
        g.lines()
            .filter_map(|l| {
                let l = l.trim();
                // A repeated name carries ` @ <file>` (mermaid labels).
                if l.starts_with(['C', 'N'])
                    && (l.contains(&format!("[\"{qn}\"]"))
                        || l.contains(&format!("[\"{qn} @ ")))
                {
                    Some(l.split('[').next()?.trim().to_string())
                } else {
                    None
                }
            })
            .collect()
    };
    let runs = node_ids("run");
    let helpers = node_ids("helper");
    assert!(!runs.is_empty() && !helpers.is_empty());
    let has_edge = runs
        .iter()
        .any(|r| helpers.iter().any(|h| g.contains(&format!("{r} --> {h}"))));
    assert!(has_edge, "missing JS cross-file edge run->helper:\n{g}");
}

#[test]
fn ts_namespace_import_resolves() {
    // TS project: math.ts exports add; app.ts imports * as math and calls math.add.
    let tmp = TempDir::new().unwrap();
    write(
        tmp.path(),
        "math.ts",
        b"export function add(a: number, b: number): number { return a + b; }\n",
    );
    write(
        tmp.path(),
        "app.ts",
        b"import * as math from './math';\nexport function run(): number { return math.add(1, 2); }\n",
    );

    let mmd = tmp.path().join("g.mmd");
    cgg()
        .args(["-t", "mermaid", "-o"])
        .arg(&mmd)
        .arg(tmp.path())
        .assert()
        .success();

    let g = fs::read_to_string(&mmd).unwrap();
    assert!(g.contains("add"), "missing add:\n{g}");
    assert!(g.contains("run"), "missing run:\n{g}");
    let node_ids = |qn: &str| -> Vec<String> {
        g.lines()
            .filter_map(|l| {
                let l = l.trim();
                // A repeated name carries ` @ <file>` (mermaid labels).
                if l.starts_with(['C', 'N'])
                    && (l.contains(&format!("[\"{qn}\"]"))
                        || l.contains(&format!("[\"{qn} @ ")))
                {
                    Some(l.split('[').next()?.trim().to_string())
                } else {
                    None
                }
            })
            .collect()
    };
    let runs = node_ids("run");
    let adds = node_ids("add");
    assert!(!runs.is_empty() && !adds.is_empty());
    let has_edge = runs
        .iter()
        .any(|r| adds.iter().any(|a| g.contains(&format!("{r} --> {a}"))));
    assert!(has_edge, "missing TS namespace import edge run->add:\n{g}");
}

#[test]
fn java_cross_file_import_resolves() {
    let tmp = TempDir::new().unwrap();
    write(tmp.path(), "Helper.java", b"package lib;\npublic class Helper {\n  public static int add(int a, int b) { return a + b; }\n}\n");
    write(tmp.path(), "Main.java", b"package app;\nimport lib.Helper;\npublic class Main {\n  public void run() { Helper.add(1, 2); }\n}\n");

    let mmd = tmp.path().join("g.mmd");
    cgg()
        .args(["-t", "mermaid", "-o"])
        .arg(&mmd)
        .arg(tmp.path())
        .assert()
        .success();
    let g = fs::read_to_string(&mmd).unwrap();
    assert!(g.contains("add"), "missing add:\n{g}");
    assert!(g.contains("run"), "missing run:\n{g}");
    // Cross-file edge: run -> add
    let node_ids = |qn: &str| -> Vec<String> {
        g.lines()
            .filter_map(|l| {
                let l = l.trim();
                // A repeated name carries ` @ <file>` (mermaid labels).
                if l.starts_with(['C', 'N'])
                    && (l.contains(&format!("[\"{qn}\"]"))
                        || l.contains(&format!("[\"{qn} @ ")))
                {
                    Some(l.split('[').next()?.trim().to_string())
                } else {
                    None
                }
            })
            .collect()
    };
    let runs = node_ids("app.Main.run");
    let adds = node_ids("lib.Helper.add");
    assert!(!runs.is_empty(), "no run node:\n{g}");
    assert!(!adds.is_empty(), "no add node:\n{g}");
    let has_edge = runs
        .iter()
        .any(|r| adds.iter().any(|a| g.contains(&format!("{r} --> {a}"))));
    assert!(has_edge, "missing Java cross-file edge:\n{g}");
}

#[test]
fn kotlin_cross_file_resolves() {
    let tmp = TempDir::new().unwrap();
    write(
        tmp.path(),
        "Helper.kt",
        b"package lib\nfun helper(): Int = 42\n",
    );
    write(
        tmp.path(),
        "Main.kt",
        b"package app\nimport lib.helper\nfun run(): Int = helper()\n",
    );

    let mmd = tmp.path().join("g.mmd");
    cgg()
        .args(["-t", "mermaid", "-o"])
        .arg(&mmd)
        .arg(tmp.path())
        .assert()
        .success();
    let g = fs::read_to_string(&mmd).unwrap();
    assert!(g.contains("helper"), "missing helper:\n{g}");
    assert!(g.contains("run"), "missing run:\n{g}");
}

#[test]
fn bash_source_resolves() {
    let tmp = TempDir::new().unwrap();
    write(
        tmp.path(),
        "lib.sh",
        b"#!/bin/bash\nhelper() { echo hi; }\n",
    );
    write(
        tmp.path(),
        "main.sh",
        b"#!/bin/bash\nsource ./lib.sh\nmain() { helper; }\n",
    );

    let mmd = tmp.path().join("g.mmd");
    cgg()
        .args(["-t", "mermaid", "-o"])
        .arg(&mmd)
        .arg(tmp.path())
        .assert()
        .success();
    let g = fs::read_to_string(&mmd).unwrap();
    assert!(g.contains("helper"), "missing helper:\n{g}");
    assert!(g.contains("main"), "missing main:\n{g}");
    let node_ids = |qn: &str| -> Vec<String> {
        g.lines()
            .filter_map(|l| {
                let l = l.trim();
                // A repeated name carries ` @ <file>` (mermaid labels).
                if l.starts_with(['C', 'N'])
                    && (l.contains(&format!("[\"{qn}\"]"))
                        || l.contains(&format!("[\"{qn} @ ")))
                {
                    Some(l.split('[').next()?.trim().to_string())
                } else {
                    None
                }
            })
            .collect()
    };
    let mains = node_ids("main");
    let helpers = node_ids("helper");
    assert!(!mains.is_empty() && !helpers.is_empty());
    let has_edge = mains
        .iter()
        .any(|m| helpers.iter().any(|h| g.contains(&format!("{m} --> {h}"))));
    assert!(has_edge, "missing bash source edge:\n{g}");
}

#[test]
fn rust_owner_disambiguation_and_constructor_cascade() {
    // Issues 1 + 5: two `new` methods (World::new, Other::new) are an
    // ambiguous name, but `World::new()` names its owner and the bound
    // local `w` types every subsequent `w.method()`. None of these may
    // mis-resolve to `Other`.
    let tmp = TempDir::new().unwrap();
    let src = r#"
struct World { v: u32 }
struct Other { v: u32 }
impl World {
    fn new() -> Self { World { v: 0 } }
    fn load(&self) {}
    fn step(&self) {}
}
impl Other {
    fn new() -> Self { Other { v: 0 } }
}
fn run() {
    let w = World::new();
    w.load();
    w.step();
}
"#;
    write(tmp.path(), "w.rs", src.as_bytes());

    let mmd = tmp.path().join("g.mmd");
    cgg()
        .args([
            "-t",
            "mermaid",
            "--stack-graphs",
            "off",
            "--filter",
            "crate::run$",
            "-n",
            "1",
            "-o",
        ])
        .arg(&mmd)
        .arg(tmp.path())
        .assert()
        .success();

    let g = fs::read_to_string(&mmd).unwrap();
    // The cascade resolves every call on `w` to World, including the
    // ambiguous `new`.
    assert!(g.contains("crate::World::new"), "missing World::new:\n{g}");
    assert!(
        g.contains("crate::World::load"),
        "missing World::load:\n{g}"
    );
    assert!(
        g.contains("crate::World::step"),
        "missing World::step:\n{g}"
    );
    // The same-named `Other::new` must never appear in run's neighborhood.
    assert!(
        !g.contains("crate::Other::new"),
        "Other::new mis-resolved:\n{g}"
    );
}

#[test]
fn rust_cross_file_receiver_method_resolves() {
    // Issue 2: a method call on a parameter of known type must resolve
    // to that type's method defined in *another* file, via the
    // (owner, method) index.
    let tmp = TempDir::new().unwrap();
    write(
        tmp.path(),
        "reg.rs",
        b"pub struct Registry { v: u32 }\nimpl Registry {\n    pub fn commit(&mut self) {}\n}\n",
    );
    write(
        tmp.path(),
        "flush.rs",
        b"use crate::Registry;\nfn flush(reg: &mut Registry) {\n    reg.commit();\n}\n",
    );

    let mmd = tmp.path().join("g.mmd");
    cgg()
        .args(["-t", "mermaid", "--stack-graphs", "off", "-o"])
        .arg(&mmd)
        .arg(tmp.path())
        .assert()
        .success();

    let g = fs::read_to_string(&mmd).unwrap();
    assert!(g.contains("crate::flush"), "missing flush:\n{g}");
    assert!(
        g.contains("crate::Registry::commit"),
        "missing commit:\n{g}"
    );
    // The flush -> commit edge must exist.
    let flush_id = g
        .lines()
        .find(|l| l.contains("crate::flush"))
        .and_then(|l| l.split('[').next())
        .map(|s| s.trim().to_string());
    let commit_id = g
        .lines()
        .find(|l| l.contains("crate::Registry::commit"))
        .and_then(|l| l.split('[').next())
        .map(|s| s.trim().to_string());
    let (Some(f), Some(c)) = (flush_id, commit_id) else {
        panic!("ids:\n{g}")
    };
    assert!(
        g.contains(&format!("{f} --> {c}")),
        "missing flush->commit edge:\n{g}"
    );
}

#[test]
fn rust_aliased_type_receiver_resolves() {
    // Issue 7: a receiver typed through an import alias
    // (`use ... as Motor`) must canonicalize to the real owner so the
    // method call resolves to the underlying type's method.
    let tmp = TempDir::new().unwrap();
    write(
        tmp.path(),
        "lib.rs",
        b"pub mod engine;\npub use engine::Engine;\n",
    );
    write(
        tmp.path(),
        "engine.rs",
        b"pub struct Engine;\nimpl Engine {\n    pub fn start(&self) {}\n}\n",
    );
    write(
        tmp.path(),
        "drive.rs",
        b"use crate::Engine as Motor;\nfn drive(m: &Motor) {\n    m.start();\n}\n",
    );

    let mmd = tmp.path().join("g.mmd");
    cgg()
        .args(["-t", "mermaid", "--stack-graphs", "off", "-o"])
        .arg(&mmd)
        .arg(tmp.path())
        .assert()
        .success();

    let g = fs::read_to_string(&mmd).unwrap();
    let drive_id = g
        .lines()
        .find(|l| l.contains("crate::drive"))
        .and_then(|l| l.split('[').next())
        .map(|s| s.trim().to_string());
    let start_id = g
        .lines()
        .find(|l| l.contains("crate::Engine::start"))
        .and_then(|l| l.split('[').next())
        .map(|s| s.trim().to_string());
    let (Some(d), Some(s)) = (drive_id, start_id) else {
        panic!("ids:\n{g}")
    };
    assert!(
        g.contains(&format!("{d} --> {s}")),
        "missing drive->Engine::start edge:\n{g}"
    );
}

#[test]
fn rust_dynamic_dispatch_fanout_is_opt_in() {
    let tmp = TempDir::new().unwrap();
    let src = r#"
trait Storage { fn put(&mut self, k: &str); }
struct DiskStorage;
struct MemStorage;
impl Storage for DiskStorage { fn put(&mut self, k: &str) {} }
impl Storage for MemStorage { fn put(&mut self, k: &str) {} }
"#;
    write(tmp.path(), "s.rs", src.as_bytes());

    // Default: no dynamic fan-out edges.
    let plain = tmp.path().join("p.mmd");
    cgg()
        .args(["--stack-graphs", "off", "-o"])
        .arg(&plain)
        .arg(tmp.path())
        .assert()
        .success();
    assert_eq!(
        fs::read_to_string(&plain)
            .unwrap()
            .matches("-->|dyn|")
            .count(),
        0
    );

    // With --dynamic-dispatch: Storage::put fans out to both impls.
    let dyn_out = tmp.path().join("d.mmd");
    cgg()
        .args(["--stack-graphs", "off", "--dynamic-dispatch", "-o"])
        .arg(&dyn_out)
        .arg(tmp.path())
        .assert()
        .success();
    let g = fs::read_to_string(&dyn_out).unwrap();
    assert_eq!(
        g.matches("-->|dyn|").count(),
        2,
        "expected 2 dynamic fan-out edges:\n{g}"
    );
}

#[test]
fn python_inheritance_fanout_is_opt_in() {
    let tmp = TempDir::new().unwrap();
    write(
        tmp.path(),
        "ops.py",
        b"class OperationsBase:\n    def generate(self):\n        return 1\n\
class BoreOperation(OperationsBase):\n    def generate(self):\n        return 2\n",
    );

    let plain = tmp.path().join("p.mmd");
    cgg()
        .args(["-o"])
        .arg(&plain)
        .arg(tmp.path())
        .assert()
        .success();
    assert_eq!(
        fs::read_to_string(&plain)
            .unwrap()
            .matches("-->|dyn|")
            .count(),
        0
    );

    let dyn_out = tmp.path().join("d.mmd");
    cgg()
        .args(["--dynamic-dispatch", "-o"])
        .arg(&dyn_out)
        .arg(tmp.path())
        .assert()
        .success();
    let g = fs::read_to_string(&dyn_out).unwrap();
    let base = mermaid_id(&g, "ops.OperationsBase.generate")
        .unwrap_or_else(|| panic!("ops.OperationsBase.generate:\n{g}"));
    let child = mermaid_id(&g, "ops.BoreOperation.generate")
        .unwrap_or_else(|| panic!("ops.BoreOperation.generate:\n{g}"));
    assert!(
        g.contains(&format!("{base} -->|dyn| {child}")),
        "expected OperationsBase.generate -->|dyn| BoreOperation.generate:\n{g}"
    );
}

#[test]
fn python_bare_call_binds_by_lexical_scope() {
    // A function nested in a method is a function, visible only inside
    // that method; the innermost definition shadows the module's.
    let tmp = TempDir::new().unwrap();
    write(
        tmp.path(),
        "m.py",
        b"def _scan(x):\n    return x\n\
class A:\n    def one(self):\n        def _scan(x):\n            return x\n        return _scan(1)\n    def two(self):\n        return _scan(2)\n\
class _Private:\n    def build(self):\n        def _walk(x):\n            return x\n        return _walk(1)\n",
    );
    let graph = tmp.path().join("g.json");
    cgg()
        .args(["-t", "json", "-o"])
        .arg(&graph)
        .arg(tmp.path())
        .assert()
        .success();
    let g: serde_json::Value =
        serde_json::from_str(&fs::read_to_string(&graph).unwrap()).unwrap();
    let c = g["callables"].as_object().unwrap();
    let qn = |id: &serde_json::Value| {
        c[id.as_str().unwrap()]["qualified_name"]
            .as_str()
            .unwrap()
            .to_string()
    };
    let mut edges: Vec<(String, String, String)> = g["edges"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|e| !qn(&e["src"]).starts_with('<'))
        .map(|e| {
            (
                qn(&e["src"]),
                qn(&e["dst"]),
                e["confidence"].as_str().unwrap().to_string(),
            )
        })
        .collect();
    edges.sort();
    let want: Vec<(String, String, String)> = [
        ("m.A.one", "m.A.one._scan"),
        ("m.A.two", "m._scan"),
        ("m._Private.build", "m._Private.build._walk"),
    ]
    .iter()
    .map(|(a, b)| (a.to_string(), b.to_string(), "high".to_string()))
    .collect();
    assert_eq!(edges, want);
}

#[test]
fn python_override_through_a_bodiless_intermediate_class_is_live() {
    // The template-method shape from a reachability audit: the base
    // calls `self.execute`, the override sits two levels down behind
    // `class Middle(BaseStep): pass`.
    let tmp = TempDir::new().unwrap();
    write(
        tmp.path(),
        "steps.py",
        b"class BaseStep:\n    def run(self, data):\n        return self.execute(data)\n    def execute(self, data):\n        raise NotImplementedError\n\
class Middle(BaseStep):\n    pass\n\
class ScoreStep(Middle):\n    def execute(self, data):\n        return data\n\
def main():\n    s = ScoreStep()\n    return s.run(1)\nmain()\n",
    );

    let graph = tmp.path().join("g.json");
    cgg()
        .args(["--dynamic-dispatch", "-t", "json", "-o"])
        .arg(&graph)
        .arg(tmp.path())
        .assert()
        .success();
    let g: serde_json::Value =
        serde_json::from_str(&fs::read_to_string(&graph).unwrap()).unwrap();
    let callables = g["callables"].as_object().unwrap();
    let qn = |id: &serde_json::Value| {
        callables[id.as_str().unwrap()]["qualified_name"]
            .as_str()
            .unwrap()
            .to_string()
    };
    // `s: ScoreStep` inherits `run` through the bodiless class, so the
    // typed-receiver base walk must reach `BaseStep.run` in the default
    // graph — a resolved edge, not a low-confidence guess.
    assert!(
        g["edges"].as_array().unwrap().iter().any(|e| {
            qn(&e["src"]) == "steps.main"
                && qn(&e["dst"]) == "steps.BaseStep.run"
                && e["confidence"] != "low"
                && e["via"]["kind"] == "direct"
        }),
        "main -> BaseStep.run through Middle is missing"
    );
    let dyn_edges: Vec<(String, String, String)> = g["edges"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|e| e["via"]["kind"] == "dynamic")
        .map(|e| {
            (
                qn(&e["src"]),
                qn(&e["dst"]),
                e["resolver"].as_str().unwrap_or("").to_string(),
            )
        })
        .collect();
    assert_eq!(
        dyn_edges,
        vec![(
            "steps.BaseStep.execute".to_string(),
            "steps.ScoreStep.execute".to_string(),
            "dispatch:inheritance".to_string()
        )],
        "one inheritance edge through the bodiless class, got {dyn_edges:?}"
    );
    // Inheritance is not a trait impl: Python nodes carry no
    // `trait_impl_target`, so `dispatch:fanout` never double-labels
    // the same edge and the JSON shape for Python is unchanged.
    assert!(
        callables
            .values()
            .all(|c| c.get("trait_impl_target").is_none()),
        "Python nodes must not carry trait_impl_target"
    );

    let report = tmp.path().join("dead.json");
    cgg()
        .args([
            "--dead-code",
            "--no-graph",
            "--dead-code-format",
            "json",
            "--dead-code-report",
        ])
        .arg(&report)
        .arg(tmp.path())
        .assert()
        .success();
    let parsed: serde_json::Value =
        serde_json::from_str(&fs::read_to_string(&report).unwrap()).unwrap();
    let qns: Vec<&str> = parsed["findings"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|f| f["qualified_name"].as_str())
        .collect();
    assert!(
        !qns.iter().any(|q| q.contains("ScoreStep.execute")),
        "ScoreStep.execute is reached through Middle; findings: {qns:?}"
    );
}

#[test]
fn python_subclass_override_is_live_when_base_method_is() {
    let tmp = TempDir::new().unwrap();
    write(
        tmp.path(),
        "ops.py",
        b"class OperationsBase:\n    def generate(self):\n        return 1\n\
class BoreOperation(OperationsBase):\n    def generate(self):\n        return 2\n    def unused(self):\n        return 3\n\
def entry():\n    x = OperationsBase()\n    return x.generate()\nentry()\n",
    );

    let report = tmp.path().join("dead.json");
    cgg()
        .args([
            "--dead-code",
            "--no-graph",
            "--dead-code-format",
            "json",
            "--dead-code-report",
        ])
        .arg(&report)
        .arg(tmp.path())
        .assert()
        .success();

    let parsed: serde_json::Value =
        serde_json::from_str(&fs::read_to_string(&report).unwrap()).unwrap();
    let qns: Vec<&str> = parsed["findings"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|f| f["qualified_name"].as_str())
        .collect();
    assert!(
        !qns.iter().any(|q| q.contains("BoreOperation.generate")),
        "subclass generate should be live via inheritance fan-out, findings: {qns:?}"
    );
    assert!(
        qns.iter().any(|q| q.contains("BoreOperation.unused")),
        "unused should still be reported, findings: {qns:?}"
    );
}

#[test]
fn python_override_walks_past_a_base_that_does_not_define_the_method() {
    let tmp = TempDir::new().unwrap();
    write(
        tmp.path(),
        "ops.py",
        b"class A:\n    def foo(self):\n        return 1\n\
class B(A):\n    def other(self):\n        return 0\n\
class C(B):\n    def foo(self):\n        return 2\n    def unused(self):\n        return 3\n\
def entry():\n    x = A()\n    return x.foo()\nentry()\n",
    );

    let dyn_out = tmp.path().join("d.mmd");
    cgg()
        .args(["--dynamic-dispatch", "-o"])
        .arg(&dyn_out)
        .arg(tmp.path())
        .assert()
        .success();
    let g = fs::read_to_string(&dyn_out).unwrap();
    let a = mermaid_id(&g, "ops.A.foo").unwrap_or_else(|| panic!("ops.A.foo:\n{g}"));
    let c = mermaid_id(&g, "ops.C.foo").unwrap_or_else(|| panic!("ops.C.foo:\n{g}"));
    assert!(
        g.contains(&format!("{a} -->|dyn| {c}")),
        "C.foo overrides A.foo through B, which does not define foo:\n{g}"
    );

    let report = tmp.path().join("dead.json");
    cgg()
        .args([
            "--dead-code",
            "--no-graph",
            "--dead-code-format",
            "json",
            "--dead-code-report",
        ])
        .arg(&report)
        .arg(tmp.path())
        .assert()
        .success();
    let qns = dead_code_qns(&report);
    assert!(
        !qns.iter().any(|q| q.contains(".C.foo")),
        "C.foo should be live via skip-a-generation fan-out, findings: {qns:?}"
    );
    assert!(
        qns.iter().any(|q| q.contains("C.unused")),
        "unused should still be reported, findings: {qns:?}"
    );
}

#[test]
fn python_private_class_override_is_live_when_base_method_is() {
    let tmp = TempDir::new().unwrap();
    write(
        tmp.path(),
        "tips.py",
        b"class ToolTipButton:\n    def on_mouse_pos(self):\n        return 1\n\
class _MarkerHoverToolTip(ToolTipButton):\n    def on_mouse_pos(self):\n        return 2\n\
def entry():\n    x = ToolTipButton()\n    return x.on_mouse_pos()\nentry()\n",
    );

    let report = tmp.path().join("dead.json");
    cgg()
        .args([
            "--dead-code",
            "--no-graph",
            "--dead-code-format",
            "json",
            "--dead-code-report",
        ])
        .arg(&report)
        .arg(tmp.path())
        .assert()
        .success();

    let parsed: serde_json::Value =
        serde_json::from_str(&fs::read_to_string(&report).unwrap()).unwrap();
    let qns: Vec<&str> = parsed["findings"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|f| f["qualified_name"].as_str())
        .collect();
    assert!(
        !qns.iter()
            .any(|q| q.contains("_MarkerHoverToolTip.on_mouse_pos")),
        "private-class override should be live via inheritance fan-out, findings: {qns:?}"
    );
}

#[test]
fn python_self_field_constructor_resolves_the_method_call() {
    let tmp = TempDir::new().unwrap();
    write(
        tmp.path(),
        "controller.py",
        b"class Controller:\n    def open(self):\n        return 1\n    def unused(self):\n        return 0\n",
    );
    write(
        tmp.path(),
        "app.py",
        b"from controller import Controller\n\
class App:\n    def __init__(self):\n        self.controller = Controller()\n    def connect(self):\n        return self.controller.open()\n\
def entry():\n    app = App()\n    return app.connect()\nentry()\n",
    );

    let report = tmp.path().join("dead.json");
    cgg()
        .args([
            "--dead-code",
            "--no-graph",
            "--dead-code-format",
            "json",
            "--dead-code-report",
        ])
        .arg(&report)
        .arg(tmp.path())
        .assert()
        .success();

    let parsed: serde_json::Value =
        serde_json::from_str(&fs::read_to_string(&report).unwrap()).unwrap();
    let qns: Vec<&str> = parsed["findings"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|f| f["qualified_name"].as_str())
        .collect();
    assert!(
        !qns.iter().any(|q| q.contains("Controller.open")),
        "Controller.open should be live via self.controller, findings: {qns:?}"
    );
    assert!(
        qns.iter().any(|q| q.contains("Controller.unused")),
        "unused should still be reported, findings: {qns:?}"
    );
}

#[test]
fn python_class_annotation_types_self_field_calls() {
    let tmp = TempDir::new().unwrap();
    write(
        tmp.path(),
        "ctrl.py",
        b"class Controller:\n    def open(self):\n        return 1\n",
    );
    write(
        tmp.path(),
        "panel.py",
        b"from ctrl import Controller\n\
class Panel:\n    controller: Controller\n    def __init__(self, controller):\n        self.controller = controller\n    def go(self):\n        return self.controller.open()\n\
def entry():\n    p = Panel(Controller())\n    return p.go()\nentry()\n",
    );

    let report = tmp.path().join("dead.json");
    cgg()
        .args([
            "--dead-code",
            "--no-graph",
            "--dead-code-format",
            "json",
            "--dead-code-report",
        ])
        .arg(&report)
        .arg(tmp.path())
        .assert()
        .success();

    let parsed: serde_json::Value =
        serde_json::from_str(&fs::read_to_string(&report).unwrap()).unwrap();
    let qns: Vec<&str> = parsed["findings"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|f| f["qualified_name"].as_str())
        .collect();
    assert!(
        !qns.iter().any(|q| q.contains("Controller.open")),
        "Controller.open should be live via annotated self.controller, findings: {qns:?}"
    );
}

#[test]
fn rust_reference_edges_are_opt_in() {
    let tmp = TempDir::new().unwrap();
    let src =
        "fn tick(w: u32) {}\nfn boot() { register(tick); }\nfn register(f: fn(u32)) {}\n";
    write(tmp.path(), "r.rs", src.as_bytes());

    // Default: tick has in-degree zero (no reference edge).
    let plain = tmp.path().join("p.mmd");
    cgg()
        .args(["--stack-graphs", "off", "-o"])
        .arg(&plain)
        .arg(tmp.path())
        .assert()
        .success();
    assert_eq!(
        fs::read_to_string(&plain).unwrap().matches("ref| ").count(),
        0
    );

    // --reference-edges: boot -[ref]-> tick.
    let refs = tmp.path().join("r.mmd");
    cgg()
        .args(["--stack-graphs", "off", "--reference-edges", "-o"])
        .arg(&refs)
        .arg(tmp.path())
        .assert()
        .success();
    let g = fs::read_to_string(&refs).unwrap();
    assert_eq!(
        g.matches("ref| ").count(),
        1,
        "expected one reference edge:\n{g}"
    );
    assert!(g.contains("crate::tick"), "{g}");
}

/// Property edges (`--property-edges`): an attribute read on a typed
/// receiver binds to the `@property` getter its type (or a base of it)
/// declares — the edge a call would have drawn, spelled without
/// parentheses. Opt-in like every other graph-content switch: the
/// default graph is untouched, so `feat` stays in-degree zero when the
/// flag is absent even though reading `s.feat` runs its getter.
#[test]
fn python_property_reads_are_opt_in_edges() {
    let tmp = TempDir::new().unwrap();
    let src = "class Pipeline:
    @property
    def device(self): return _dev


class Pipe(Pipeline):
    def run(self, pipeline: Pipe) -> None:
        _use(pipeline.device)
";
    write(tmp.path(), "m.py", src.as_bytes());

    // Default: no property edge; the getter is referenced only by its
    // own body.
    let plain = tmp.path().join("p.mmd");
    cgg()
        .args(["--stack-graphs", "off", "-o"])
        .arg(&plain)
        .arg(tmp.path())
        .assert()
        .success();
    let p = fs::read_to_string(&plain).unwrap();
    assert_eq!(
        p.matches(
            "| prop
"
        )
        .count()
            + p.matches("prop|").count(),
        0,
        "{p}"
    );

    // --property-edges: run -[prop]-> Pipeline.device, through the base
    // class, at high confidence (the parameter is annotated).
    let props = tmp.path().join("pr.mmd");
    cgg()
        .args(["--stack-graphs", "off", "--property-edges", "-o"])
        .arg(&props)
        .arg(tmp.path())
        .assert()
        .success();
    let g = fs::read_to_string(&props).unwrap();
    assert!(
        g.contains("prop|") || g.contains("| prop"),
        "expected a property edge:
{g}"
    );
    assert!(g.contains("Pipeline.device"), "{g}");
}

/// The return-type half: a variable assigned from a call whose target
/// declares `-> SparseTensor` reads properties off that type.
#[test]
fn python_property_reads_type_from_declared_returns() {
    let tmp = TempDir::new().unwrap();
    let src = "class SparseTensor:
    @property
    def feats(self): return self.data


class Codec:
    def decode(self) -> SparseTensor:
        return _mk()


def load(c: Codec):
    vox = c.decode()
    _use(vox.feats)
";
    write(tmp.path(), "m.py", src.as_bytes());

    let props = tmp.path().join("pr.mmd");
    cgg()
        .args(["--stack-graphs", "off", "--property-edges", "-o"])
        .arg(&props)
        .arg(tmp.path())
        .assert()
        .success();
    let g = fs::read_to_string(&props).unwrap();
    assert!(g.contains("prop|") || g.contains("| prop"), "{g}");
    assert!(
        g.contains("SparseTensor.feats"),
        "expected load -[prop]-> SparseTensor.feats:
{g}"
    );
}

/// WS26 (gap 25): a JavaScript function passed, stored or returned as a
/// value is a reference — live in the dead-code report and a `ref` edge
/// under `--reference-edges` — while the default graph is untouched. A
/// parameter of the same name, a string spelling it and an object key
/// spelling it are not references.
#[test]
fn javascript_function_values_are_references() {
    let tmp = TempDir::new().unwrap();
    let src = "function mapper(x) { return x; }\n\
function stored() {}\n\
function returned() {}\n\
function shadowed() {}\n\
function inString() {}\n\
function asKey() {}\n\
function orphan() {}\n\
class W { onTick() {} start() { [1].forEach(this.onTick); } }\n\
function make() { return returned; }\n\
function useParam(shadowed) { [1].forEach(shadowed); }\n\
export function main(o) {\n\
  [1].map(mapper);\n\
  o.cb = stored;\n\
  log('inString');\n\
  const t = { asKey: 1 };\n\
  new W().start();\n\
  make();\n\
  useParam(1);\n\
  return t;\n\
}\n\
main({});\n";
    write(tmp.path(), "app.js", src.as_bytes());

    let report = tmp.path().join("dead.json");
    cgg()
        .args([
            "--dead-code",
            "--no-graph",
            "--dead-code-format",
            "json",
            "--dead-code-report",
        ])
        .arg(&report)
        .arg(tmp.path())
        .assert()
        .success();
    let dead = dead_code_qns(&report);
    for live in ["mapper", "stored", "returned", "W.onTick"] {
        assert!(
            !dead.iter().any(|q| q == live),
            "{live} is referenced as a value, findings: {dead:?}"
        );
    }
    for gone in ["shadowed", "inString", "asKey", "orphan"] {
        assert!(
            dead.iter().any(|q| q == gone),
            "{gone} has no reference, findings: {dead:?}"
        );
    }

    let plain = tmp.path().join("p.mmd");
    cgg()
        .arg("-o")
        .arg(&plain)
        .arg(tmp.path())
        .assert()
        .success();
    assert_eq!(
        fs::read_to_string(&plain).unwrap().matches("ref|").count(),
        0
    );
    let refs = tmp.path().join("r.mmd");
    cgg()
        .args(["--reference-edges", "-o"])
        .arg(&refs)
        .arg(tmp.path())
        .assert()
        .success();
    let g = fs::read_to_string(&refs).unwrap();
    assert_eq!(g.matches("ref|").count(), 4, "{g}");
}

/// WS26 (gap 25): a Go function or method value — an argument, a
/// composite literal's value, an assignment, a return — is a reference:
/// live in the dead-code report and a `ref` edge under
/// `--reference-edges`, with the default graph untouched. A parameter or
/// local of the same name, a string and a struct field key are not.
#[test]
fn go_function_values_are_references() {
    let tmp = TempDir::new().unwrap();
    let src = "package main\n\
import \"sort\"\n\
type S struct{ Name string }\n\
type T struct{ Field int }\n\
func (s *S) handle() {}\n\
func (s *S) Name2() string { return s.Name }\n\
func less(i, j int) bool { return i < j }\n\
func inTable() {}\n\
func returned() {}\n\
func shadowed() {}\n\
func inString() {}\n\
func Field() {}\n\
func local() {}\n\
func orphan() {}\n\
func pass(f ...func()) {}\n\
func make() func() { return returned }\n\
func useParam(shadowed func()) { pass(shadowed) }\n\
func (s *S) routes() { pass(s.handle); println(s.Name) }\n\
func main() {\n\
\txs := []int{2, 1}\n\
\tsort.Slice(xs, less)\n\
\t_ = []func(){inTable}\n\
\tprintln(\"inString\")\n\
\t_ = T{Field: 1}\n\
\tlocal := func() {}\n\
\tpass(local)\n\
\t_ = make()\n\
\tuseParam(nil)\n\
\t(&S{}).routes()\n\
}\n";
    write(tmp.path(), "main.go", src.as_bytes());

    let report = tmp.path().join("dead.json");
    cgg()
        .args([
            "--dead-code",
            "--no-graph",
            "--dead-code-format",
            "json",
            "--dead-code-report",
        ])
        .arg(&report)
        .arg(tmp.path())
        .assert()
        .success();
    let dead = dead_code_qns(&report);
    for live in [
        "main.less",
        "main.inTable",
        "main.returned",
        "main.S.handle",
    ] {
        assert!(
            !dead.iter().any(|q| q == live),
            "{live} is referenced as a value, findings: {dead:?}"
        );
    }
    for gone in [
        "main.shadowed",
        "main.inString",
        "main.Field",
        "main.local",
        "main.orphan",
        "main.S.Name2",
    ] {
        assert!(
            dead.iter().any(|q| q == gone),
            "{gone} has no reference, findings: {dead:?}"
        );
    }

    let plain = tmp.path().join("p.mmd");
    cgg()
        .arg("-o")
        .arg(&plain)
        .arg(tmp.path())
        .assert()
        .success();
    assert_eq!(
        fs::read_to_string(&plain).unwrap().matches("ref|").count(),
        0
    );
    let refs = tmp.path().join("r.mmd");
    cgg()
        .args(["--reference-edges", "-o"])
        .arg(&refs)
        .arg(tmp.path())
        .assert()
        .success();
    let g = fs::read_to_string(&refs).unwrap();
    // less, inTable, returned, s.handle, and (WS27) `pass(local)`: the
    // value is the `local := func() {}` closure the local holds, never
    // the package's `local`, which stays dead above.
    assert_eq!(g.matches("ref|").count(), 5, "{g}");
}

/// WS26 (gap 25): a Kotlin callable reference (`::f`, `T::m`, `this::m`)
/// is a reference — live in the dead-code report and a `ref` edge under
/// `--reference-edges` — with the default graph untouched. A property
/// reference naming a same-named function of another class, a string
/// and a class literal are not references to it.
#[test]
fn kotlin_callable_references_are_references() {
    let tmp = TempDir::new().unwrap();
    let src = "package p\n\
class Item(val name: String)\n\
class Other { fun name(): String = \"\" }\n\
class Box {\n\
    fun handle(x: Int) {}\n\
    fun unused() {}\n\
    fun start(xs: List<Int>) { xs.forEach(this::handle) }\n\
}\n\
object Util { fun twice(x: Int) = x * 2 }\n\
fun top(x: Int) = x\n\
fun stored(x: Int) = x\n\
fun inString() {}\n\
fun orphan() {}\n\
fun main() {\n\
    val xs = listOf(1)\n\
    xs.map(::top)\n\
    xs.map(Util::twice)\n\
    val g = ::stored\n\
    println(\"inString\")\n\
    val items = listOf(Item(\"a\")).sortedBy(Item::name)\n\
    val k = Box::class\n\
    Box().start(xs)\n\
    println(g)\n\
    println(items)\n\
    println(k)\n\
}\n";
    write(tmp.path(), "main.kt", src.as_bytes());

    let report = tmp.path().join("dead.json");
    cgg()
        .args([
            "--dead-code",
            "--no-graph",
            "--dead-code-format",
            "json",
            "--dead-code-report",
        ])
        .arg(&report)
        .arg(tmp.path())
        .assert()
        .success();
    let dead = dead_code_qns(&report);
    for live in ["p.top", "p.stored", "p.Util.twice", "p.Box.handle"] {
        assert!(
            !dead.iter().any(|q| q == live),
            "{live} is referenced as a value, findings: {dead:?}"
        );
    }
    for gone in ["p.Other.name", "p.inString", "p.orphan", "p.Box.unused"] {
        assert!(
            dead.iter().any(|q| q == gone),
            "{gone} has no reference, findings: {dead:?}"
        );
    }

    let plain = tmp.path().join("p.mmd");
    cgg()
        .arg("-o")
        .arg(&plain)
        .arg(tmp.path())
        .assert()
        .success();
    assert_eq!(
        fs::read_to_string(&plain).unwrap().matches("ref|").count(),
        0
    );
    let refs = tmp.path().join("r.mmd");
    cgg()
        .args(["--reference-edges", "-o"])
        .arg(&refs)
        .arg(tmp.path())
        .assert()
        .success();
    let g = fs::read_to_string(&refs).unwrap();
    assert_eq!(g.matches("ref|").count(), 4, "{g}");
}

/// WS26 (gap 25): a C function named as a value — a callback table, an
/// assignment, an argument, a return, `&f` — is a reference: live in the
/// dead-code report and a `ref` edge under `--reference-edges`, with the
/// default graph untouched. A function-pointer parameter of the same
/// name, a string and another file's function named like this file's
/// variable are not references.
#[test]
fn c_function_values_are_references() {
    let tmp = TempDir::new().unwrap();
    let src = "struct ops { int (*open)(void); };\n\
static int my_open(void) { return 0; }\n\
static int assigned(void) { return 1; }\n\
static int returned_fn(void) { return 2; }\n\
static int addr_of(void) { return 3; }\n\
static int shadowed(void) { return 4; }\n\
static int in_string(void) { return 5; }\n\
static int orphan(void) { return 6; }\n\
static const struct ops table = { .open = my_open };\n\
static int limit = 3;\n\
static int (*pick(void))(void) { return returned_fn; }\n\
static void pass(int (*f)(void)) { (void)f; }\n\
static void pass_int(int x) { (void)x; }\n\
static void take(int (*shadowed)(void)) { pass(shadowed); }\n\
int main(void) {\n\
    struct ops o;\n\
    o.open = assigned;\n\
    pass(&addr_of);\n\
    puts(\"in_string\");\n\
    pass_int(limit);\n\
    (void)table;\n\
    pick();\n\
    take(0);\n\
    return o.open();\n\
}\n";
    write(tmp.path(), "ops.c", src.as_bytes());
    write(tmp.path(), "other.c", b"int limit(void) { return 9; }\n");

    let report = tmp.path().join("dead.json");
    cgg()
        .args([
            "--dead-code",
            "--no-graph",
            "--dead-code-format",
            "json",
            "--dead-code-report",
        ])
        .arg(&report)
        .arg(tmp.path())
        .assert()
        .success();
    let dead = dead_code_qns(&report);
    for live in ["my_open", "assigned", "returned_fn", "addr_of"] {
        assert!(
            !dead.iter().any(|q| q == live),
            "{live} is referenced as a value, findings: {dead:?}"
        );
    }
    for gone in ["shadowed", "in_string", "orphan", "limit"] {
        assert!(
            dead.iter().any(|q| q == gone),
            "{gone} has no reference, findings: {dead:?}"
        );
    }

    let plain = tmp.path().join("p.mmd");
    cgg()
        .arg("-o")
        .arg(&plain)
        .arg(tmp.path())
        .assert()
        .success();
    assert_eq!(
        fs::read_to_string(&plain).unwrap().matches("ref|").count(),
        0
    );
    let refs = tmp.path().join("r.mmd");
    cgg()
        .args(["--reference-edges", "-o"])
        .arg(&refs)
        .arg(tmp.path())
        .assert()
        .success();
    let g = fs::read_to_string(&refs).unwrap();
    assert_eq!(g.matches("ref|").count(), 3, "{g}");
}

/// WS26 (gap 25): a Ruby symbol naming a method without calling it —
/// `&method(:m)`, `K.instance_method(:m)`, `alias_method`'s and `alias`'s
/// old name — is a reference, with the default graph untouched;
/// `respond_to?`, `send` and `define_method`'s new name are not, and a
/// Rails `validate :m` roots `m`.
#[test]
fn ruby_method_naming_symbols_are_references() {
    let tmp = TempDir::new().unwrap();
    let src = "class Worker\n\
  alias_method :run_now, :run_later\n\
  alias newer older\n\
  def run_later; end\n\
  def older; end\n\
  def each_one(x); x; end\n\
  def asked; end\n\
  def sent; end\n\
  def orphan; end\n\
  def go(items)\n\
    items.each(&method(:each_one))\n\
    respond_to?(:asked)\n\
    send(:sent)\n\
  end\n\
end\n\
class Helper\n\
  def fmt(x); x; end\n\
end\n\
def main\n\
  Worker.new.go([1])\n\
  Helper.instance_method(:fmt)\n\
end\n\
main\n";
    write(tmp.path(), "app.rb", src.as_bytes());
    write(
        tmp.path(),
        "user.rb",
        b"require 'active_record'\nclass User < ActiveRecord::Base\n  validate :check_name\n  def check_name; end\nend\n",
    );
    // A same-named method of another file is not what the class-level
    // symbol names.
    write(
        tmp.path(),
        "other.rb",
        b"class Other\n  def check_name; end\nend\n",
    );
    let report = tmp.path().join("dead.json");
    cgg()
        .args([
            "--dead-code",
            "--no-graph",
            "--dead-code-format",
            "json",
            "--dead-code-report",
        ])
        .arg(&report)
        .arg(tmp.path())
        .assert()
        .success();
    let dead = dead_code_qns(&report);
    for live in [
        "Worker::run_later",
        "Worker::older",
        "Worker::each_one",
        "Helper::fmt",
        "User::check_name",
    ] {
        assert!(
            !dead.iter().any(|q| q == live),
            "{live} is referenced, findings: {dead:?}"
        );
    }
    for gone in [
        "Worker::asked",
        "Worker::sent",
        "Worker::orphan",
        "Other::check_name",
    ] {
        assert!(
            dead.iter().any(|q| q == gone),
            "{gone} has no reference, findings: {dead:?}"
        );
    }
    let plain = tmp.path().join("p.mmd");
    cgg()
        .arg("-o")
        .arg(&plain)
        .arg(tmp.path())
        .assert()
        .success();
    assert_eq!(
        fs::read_to_string(&plain).unwrap().matches("ref|").count(),
        0
    );
}

/// WS26 (gap 25): a PHP callable handed to a core callable-taking
/// function (`array_map('f', …)`, `usort($xs, [$this, 'm'])`,
/// `[self::class, 'm']`, `[Foo::class, 'm']`) is a reference, with the
/// default graph untouched; `is_callable('f')` and a string elsewhere are
/// not.
#[test]
fn php_callable_arguments_are_references() {
    let tmp = TempDir::new().unwrap();
    let src = "<?php\n\
function fmt($x) { return $x; }\n\
function asked() {}\n\
function orphan() {}\n\
function in_string() {}\n\
class Helper { public static function keep($x) { return true; } }\n\
class Sorter {\n\
    public function cmp($a, $b) { return 0; }\n\
    public static function load($c) {}\n\
    public function unused() {}\n\
    public function run($xs) {\n\
        array_map('fmt', $xs);\n\
        usort($xs, [$this, 'cmp']);\n\
        spl_autoload_register([self::class, 'load']);\n\
        array_filter($xs, [Helper::class, 'keep']);\n\
        is_callable('asked');\n\
        echo 'in_string';\n\
    }\n\
}\n\
(new Sorter())->run([2, 1]);\n";
    write(tmp.path(), "app.php", src.as_bytes());
    let report = tmp.path().join("dead.json");
    cgg()
        .args([
            "--dead-code",
            "--no-graph",
            "--dead-code-format",
            "json",
            "--dead-code-report",
        ])
        .arg(&report)
        .arg(tmp.path())
        .assert()
        .success();
    let dead = dead_code_qns(&report);
    for live in ["fmt", "Sorter::cmp", "Sorter::load", "Helper::keep"] {
        assert!(
            !dead.iter().any(|q| q == live),
            "{live} is referenced, findings: {dead:?}"
        );
    }
    for gone in ["asked", "orphan", "in_string", "Sorter::unused"] {
        assert!(
            dead.iter().any(|q| q == gone),
            "{gone} has no reference, findings: {dead:?}"
        );
    }
    let plain = tmp.path().join("p.mmd");
    cgg()
        .arg("-o")
        .arg(&plain)
        .arg(tmp.path())
        .assert()
        .success();
    assert_eq!(
        fs::read_to_string(&plain).unwrap().matches("ref|").count(),
        0
    );
    let refs = tmp.path().join("r.mmd");
    cgg()
        .args(["--reference-edges", "-o"])
        .arg(&refs)
        .arg(tmp.path())
        .assert()
        .success();
    let g = fs::read_to_string(&refs).unwrap();
    assert_eq!(g.matches("ref|").count(), 4, "{g}");
}

/// WS26 (gap 25): a Swift function named without being called —
/// `#selector(tap)`, `xs.map(transform)`, `sorted(by: compare)`,
/// `let g = self.handle`, `xs.map(Panel.process)` — is a reference, with
/// the default graph untouched. A parameter of the same name and a
/// function named like a stored property that is only read are not.
#[test]
fn swift_function_values_are_references() {
    let tmp = TempDir::new().unwrap();
    let src = "class Panel {\n\
    var title: String = \"\"\n\
    func tap() {}\n\
    func handle() {}\n\
    func unused() {}\n\
    static func process(_ x: Int) -> Int { x }\n\
    func wire(xs: [Int]) {\n\
        button.addTarget(self, action: #selector(tap), for: .touchUpInside)\n\
        let g = self.handle\n\
        let ys = xs.map(Panel.process)\n\
        _ = (g, ys, title)\n\
    }\n\
}\n\
func transform(_ x: Int) -> Int { x }\n\
func compare(_ a: Int, _ b: Int) -> Bool { a < b }\n\
func title() -> String { \"\" }\n\
func shadowed() {}\n\
func orphan() {}\n\
func use(_ shadowed: () -> Void) { invoke(shadowed) }\n\
func invoke(_ f: () -> Void) { f() }\n\
func main() {\n\
    let xs = [3, 1]\n\
    _ = xs.map(transform)\n\
    _ = xs.sorted(by: compare)\n\
    Panel().wire(xs: xs)\n\
    use({})\n\
}\n\
";
    write(tmp.path(), "App.swift", src.as_bytes());
    let report = tmp.path().join("dead.json");
    cgg()
        .args([
            "--dead-code",
            "--no-graph",
            "--dead-code-format",
            "json",
            "--dead-code-report",
        ])
        .arg(&report)
        .arg(tmp.path())
        .assert()
        .success();
    let dead = dead_code_qns(&report);
    for live in [
        "Panel.tap",
        "Panel.handle",
        "Panel.process",
        "transform",
        "compare",
    ] {
        assert!(
            !dead.iter().any(|q| q == live),
            "{live} is referenced, findings: {dead:?}"
        );
    }
    for gone in ["Panel.unused", "orphan", "shadowed", "title"] {
        assert!(
            dead.iter().any(|q| q == gone),
            "{gone} has no reference, findings: {dead:?}"
        );
    }
    let plain = tmp.path().join("p.mmd");
    cgg()
        .arg("-o")
        .arg(&plain)
        .arg(tmp.path())
        .assert()
        .success();
    assert_eq!(
        fs::read_to_string(&plain).unwrap().matches("ref|").count(),
        0
    );
}

/// WS26 (gap 25): a Dart tear-off (`onPressed: handleTap`,
/// `xs.map(parse)`, `Counter.new`) is a reference, with the default graph
/// untouched. A parameter of the same name and a function named like a
/// field that is only read are not.
#[test]
fn dart_tear_offs_are_references() {
    let tmp = TempDir::new().unwrap();
    let src = "class Counter {\n\
  int count = 0;\n\
  int get size => count;\n\
  Counter();\n\
  Counter.named();\n\
  void handleTap() {}\n\
  void unused() {}\n\
  void build(List<int> xs) {\n\
    final b = Button(onPressed: handleTap);\n\
    xs.map(parse);\n\
    final g = Counter.new;\n\
    final h = Counter.named;\n\
    print(b); print(g); print(h); print(size);\n\
  }\n\
}\n\
class Button { Button({required Function onPressed}); }\n\
int parse(int x) => x;\n\
int count() => 0;\n\
void shadowed() {}\n\
void orphan() {}\n\
void invoke(Function f) => f();\n\
void use(Function shadowed) { invoke(shadowed); }\n\
void main() {\n\
  Counter().build([1]);\n\
  use(() {});\n\
}\n\
";
    write(tmp.path(), "main.dart", src.as_bytes());
    let report = tmp.path().join("dead.json");
    cgg()
        .args([
            "--dead-code",
            "--no-graph",
            "--dead-code-format",
            "json",
            "--dead-code-report",
        ])
        .arg(&report)
        .arg(tmp.path())
        .assert()
        .success();
    let dead = dead_code_qns(&report);
    for live in ["Counter::handleTap", "parse"] {
        assert!(
            !dead.iter().any(|q| q == live),
            "{live} is referenced, findings: {dead:?}"
        );
    }
    for gone in ["Counter::unused", "orphan", "shadowed", "count"] {
        assert!(
            dead.iter().any(|q| q == gone),
            "{gone} has no reference, findings: {dead:?}"
        );
    }
    let plain = tmp.path().join("p.mmd");
    cgg()
        .arg("-o")
        .arg(&plain)
        .arg(tmp.path())
        .assert()
        .success();
    assert_eq!(
        fs::read_to_string(&plain).unwrap().matches("ref|").count(),
        0
    );
}

/// WS26 (gap 25): a Scala method value (`xs.map(parse)`, `handle _`,
/// `Util.twice _`, an `andThen` operand) is a reference, with the default
/// graph untouched; a parameterless `def` named bare stays a call, and a
/// function named like a `val` member that is only read is no reference.
#[test]
fn scala_method_values_are_references() {
    let tmp = TempDir::new().unwrap();
    let src = "package p\n\
\n\
import Funcs._\n\
\n\
class Svc(val label: String) {\n\
  val count = 1\n\
  def size: Int = 2\n\
  def handle(x: Int): Int = x\n\
  def unused(): Unit = ()\n\
  def go(xs: List[Int]): Int = {\n\
    val ys = xs.map(parse)\n\
    val g = handle _\n\
    val h = Util.twice _\n\
    val k = (parse _) andThen inc\n\
    ys.size + size + count + g(1) + h(1) + k(1)\n\
  }\n\
}\n\
object Util { def twice(x: Int): Int = x * 2 }\n\
object Funcs {\n\
  def parse(x: Int): Int = x\n\
  def inc(x: Int): Int = x + 1\n\
  def count(): Int = 0\n\
  def orphan(): Unit = ()\n\
}\n\
object Main {\n\
  import Funcs._\n\
  def main(args: Array[String]): Unit = { new Svc(\"a\").go(List(1)) }\n\
}\n\
";
    write(tmp.path(), "App.scala", src.as_bytes());
    let report = tmp.path().join("dead.json");
    cgg()
        .args([
            "--dead-code",
            "--no-graph",
            "--dead-code-format",
            "json",
            "--dead-code-report",
        ])
        .arg(&report)
        .arg(tmp.path())
        .assert()
        .success();
    let dead = dead_code_qns(&report);
    for live in ["Funcs::parse", "Funcs::inc", "Svc::handle", "Util::twice"] {
        assert!(
            !dead.iter().any(|q| q == live),
            "{live} is referenced, findings: {dead:?}"
        );
    }
    for gone in ["Funcs::count", "Funcs::orphan", "Svc::unused"] {
        assert!(
            dead.iter().any(|q| q == gone),
            "{gone} has no reference, findings: {dead:?}"
        );
    }
    let plain = tmp.path().join("p.mmd");
    cgg()
        .arg("-o")
        .arg(&plain)
        .arg(tmp.path())
        .assert()
        .success();
    assert_eq!(
        fs::read_to_string(&plain).unwrap().matches("ref|").count(),
        0
    );
}

/// WS26 (gap 25): a Lua function used as a value (`pcall(f)`,
/// `table.sort(t, util.cmp)`, `{ handler = f }`, `obj.cb = f`) is a
/// reference, with the default graph untouched; a parameter of the same
/// name and a string are not.
#[test]
fn lua_function_values_are_references() {
    let tmp = TempDir::new().unwrap();
    write(
        tmp.path(),
        "util.lua",
        "local M = {}\n\
function M.cmp(a, b) return a < b end\n\
function M.unused() end\n\
return M\n\
"
        .as_bytes(),
    );
    write(
        tmp.path(),
        "main.lua",
        "local util = require(\"util\")\n\
\n\
local function protected() return 1 end\n\
local function on_event() end\n\
local function stored() end\n\
local function orphan() end\n\
local function shadowed() end\n\
local function in_string() end\n\
\n\
local function use(shadowed) invoke(shadowed) end\n\
local function invoke(f) f() end\n\
\n\
local function main(t)\n\
  pcall(protected)\n\
  table.sort(t, util.cmp)\n\
  local h = { handler = on_event }\n\
  local obj = {}\n\
  obj.cb = stored\n\
  print(\"in_string\")\n\
  use(nil)\n\
  return h, obj\n\
end\n\
\n\
main({})\n\
"
        .as_bytes(),
    );
    let report = tmp.path().join("dead.json");
    cgg()
        .args([
            "--dead-code",
            "--no-graph",
            "--dead-code-format",
            "json",
            "--dead-code-report",
        ])
        .arg(&report)
        .arg(tmp.path())
        .assert()
        .success();
    let dead = dead_code_qns(&report);
    for live in ["protected", "on_event", "stored", "M.cmp"] {
        assert!(
            !dead.iter().any(|q| q == live),
            "{live} is referenced, findings: {dead:?}"
        );
    }
    for gone in ["orphan", "shadowed", "in_string", "M.unused"] {
        assert!(
            dead.iter().any(|q| q == gone),
            "{gone} has no reference, findings: {dead:?}"
        );
    }
    let plain = tmp.path().join("p.mmd");
    cgg()
        .arg("-o")
        .arg(&plain)
        .arg(tmp.path())
        .assert()
        .success();
    assert_eq!(
        fs::read_to_string(&plain).unwrap().matches("ref|").count(),
        0
    );
}

/// WS26 Erlang: `fun f/N`, `fun m:f/N`, `{M, F, A}` and `spawn(M, F, A)`
/// name a function of one arity. `fun helper/2` with only `helper/1`
/// names nothing, `fun worker:stop/1` leaves `stop/2` dead, and
/// `{ok, compute}` (no module `ok` in the tree) is data. A record
/// default's `fun tick/1` names its own module's `tick`, not another's.
#[test]
fn erlang_function_values_are_references() {
    let tmp = TempDir::new().unwrap();
    write(
        tmp.path(),
        "main.erl",
        b"-module(main).\n\
-export([main/0]).\n\
-record(st, {cb = fun tick/1}).\n\
\n\
main() ->\n\
    lists:map(fun step/1, [1]),\n\
    F = fun helper/2,\n\
    G = fun worker:stop/1,\n\
    S = {worker, start_link, []},\n\
    spawn(worker, loop, [1]),\n\
    D = {ok, compute},\n\
    L = [{worker, unused}],\n\
    {F, G, S, D, L}.\n\
\n\
step(X) -> X.\n\
helper(X) -> X.\n\
compute() -> ok.\n\
tick(X) -> X.\n",
    );
    write(
        tmp.path(),
        "worker.erl",
        b"-module(worker).\n\
\n\
start_link() -> ok.\n\
loop(N) -> N.\n\
stop(R) -> R.\n\
stop(R, T) -> {R, T}.\n\
unused() -> ok.\n\
tick(X) -> X.\n",
    );
    let report = tmp.path().join("dead.json");
    cgg()
        .args([
            "--dead-code",
            "--no-graph",
            "--dead-code-format",
            "json",
            "--dead-code-report",
        ])
        .arg(&report)
        .arg(tmp.path())
        .assert()
        .success();
    let dead = dead_code_qns(&report);
    for live in ["main:step", "main:tick", "worker:start_link", "worker:loop"] {
        assert!(
            !dead.iter().any(|q| q == live),
            "{live} is referenced, findings: {dead:?}"
        );
    }
    for gone in [
        "main:helper",
        "main:compute",
        "worker:unused",
        "worker:tick",
    ] {
        assert!(
            dead.iter().any(|q| q == gone),
            "{gone} has no reference, findings: {dead:?}"
        );
    }
    assert_eq!(
        dead.iter().filter(|q| *q == "worker:stop").count(),
        1,
        "only stop/2 is unreferenced: {dead:?}"
    );
    let plain = tmp.path().join("p.mmd");
    cgg()
        .arg("-o")
        .arg(&plain)
        .arg(tmp.path())
        .assert()
        .success();
    assert_eq!(
        fs::read_to_string(&plain).unwrap().matches("ref|").count(),
        0
    );
}

/// A Clojure definition's name metadata (`^:private`, `^{…}`) is not
/// part of its name: the callable is `ns/f`, and calls to it bind.
#[test]
fn clojure_name_metadata_is_not_part_of_the_name() {
    let tmp = TempDir::new().unwrap();
    write(
        tmp.path(),
        "src/a/core.clj",
        b"(ns a.core)\n\
(defn ^:private helper [x] x)\n\
(def ^{:doc \"d\"} table {})\n\
(defn run [] (helper table) ^String (helper 2))\n",
    );
    let g = graph_of(tmp.path());
    assert!(g.contains("\"a.core/helper\""), "{g}");
    assert!(!g.contains("^:private"), "{g}");
    assert!(g.matches("-->").count() >= 1, "the call must bind:\n{g}");
}

/// A bare Clojure symbol is a var of its own namespace, one it
/// `:refer`s, or one of a namespace it refers whole — never a same-named
/// var of a namespace it only `:require`s with an alias (`(- a b)` is
/// `clojure.core/-`, not a SQL helper's `-`).
#[test]
fn clojure_bare_calls_reach_only_referred_vars() {
    let tmp = TempDir::new().unwrap();
    write(
        tmp.path(),
        "src/h/sql.clj",
        b"(ns h.sql (:refer-clojure :exclude [-]))\n(defn ^{:arglists '([x y])} - [x y] x)\n(defn helper [x] x)\n",
    );
    write(
        tmp.path(),
        "src/h/refd.clj",
        b"(ns h.refd)\n(defn picked [x] x)\n(defn not-picked [x] x)\n",
    );
    write(
        tmp.path(),
        "src/h/whole.clj",
        b"(ns h.whole)\n(defn every [x] x)\n",
    );
    write(
        tmp.path(),
        "src/h/core.clj",
        b"(ns h.core (:require [h.sql :as sql] [h.refd :refer [picked]] [h.whole :refer :all]))\n\
(defn run [a b] (- a b) (helper a) (sql/helper a) (picked a) (not-picked a) (every a))\n",
    );
    let g = graph_of(tmp.path());
    let targets: Vec<&str> = g.lines().filter(|l| l.contains("-->")).collect();
    let named = |qn: &str| {
        g.lines()
            .find(|l| l.contains(&format!("[\"{qn}\"]")))
            .and_then(|l| l.trim().split('[').next())
            .map(str::to_string)
    };
    let edge_to = |qn: &str| {
        let id = named(qn).unwrap_or_else(|| panic!("{qn} missing:\n{g}"));
        targets
            .iter()
            .any(|l| l.trim_end().ends_with(&format!(" {id}")))
    };
    assert!(edge_to("h.sql/helper"), "sql/helper is called:\n{g}");
    assert!(edge_to("h.refd/picked"), "picked is referred:\n{g}");
    assert!(edge_to("h.whole/every"), ":refer :all reaches every:\n{g}");
    assert!(!edge_to("h.sql/-"), "(- a b) is clojure.core/-:\n{g}");
    assert!(!edge_to("h.refd/not-picked"), "not referred:\n{g}");
}

/// Clojure: a `#_` discarded form is nothing; a type's method lists are
/// methods owning their calls, linked to the protocol's declaration under
/// `--dynamic-dispatch`; and `x/defn` through a schema library or a tree
/// namespace defining `defn` is a definition.
#[test]
fn clojure_discards_methods_and_schema_defns() {
    let tmp = TempDir::new().unwrap();
    write(
        tmp.path(),
        "src/lib/malli.clj",
        b"(ns lib.malli)\n(defmacro defn [& args] `(clojure.core/defn ~@args))\n(defmacro other [& args] nil)\n",
    );
    write(
        tmp.path(),
        "src/app/proto.clj",
        b"(ns app.proto)\n(defprotocol Store\n  (put! [this k v] \"store\")\n  (fetch [this k]))\n",
    );
    write(
        tmp.path(),
        "src/app/core.clj",
        b"(ns app.core\n  (:require [app.proto :as p]\n            [lib.malli :as mu]\n            [schema.core :as s]))\n\n\
#_(defn commented [] (gone))\n\
(defn- helper [x] x)\n\
(defn- used-by-method [x] x)\n\
(mu/defn typed :- :int [x :- :int] (helper x))\n\
(s/defn checked :- s/Int [x :- s/Int] x)\n\
(mu/other not-a-def [x] x)\n\n\
(deftype MemStore [m]\n  p/Store\n  (put! [this k v] (used-by-method v))\n  (fetch [this k] (get m k)))\n\n\
(defn run [st] (p/fetch st :a) (typed 1) (checked 2))\n",
    );
    let out = tmp.path().join("g.mmd");
    cgg()
        .args(["--dynamic-dispatch", "-o"])
        .arg(&out)
        .arg(tmp.path())
        .assert()
        .success();
    let g = fs::read_to_string(&out).unwrap();
    let id = |qn: &str| {
        g.lines()
            .find(|l| l.contains(&format!("[\"{qn}\"]")))
            .and_then(|l| l.trim().split('[').next())
            .map(str::to_string)
            .unwrap_or_else(|| panic!("{qn} missing:\n{g}"))
    };
    let edge = |a: &str, b: &str, via: &str| {
        let (a, b) = (id(a), id(b));
        g.lines().any(|l| {
            let l = l.trim();
            l.starts_with(&format!("{a} -->"))
                && l.ends_with(&format!(" {b}"))
                && l.contains(via)
        })
    };
    for gone in ["commented", "not-a-def"] {
        assert!(!g.contains(gone), "{gone}:\n{g}");
    }
    assert!(edge("app.core/typed", "app.core/helper", "-->"), "{g}");
    assert!(edge("app.core/run", "app.core/typed", "-->"), "{g}");
    assert!(edge("app.core/run", "app.core/checked", "-->"), "{g}");
    assert!(
        edge("app.core/MemStore.put!", "app.core/used-by-method", "-->"),
        "{g}"
    );
    assert!(edge("app.core/run", "app.proto/fetch", "-->"), "{g}");
    assert!(
        edge("app.proto/fetch", "app.core/MemStore.fetch", "dyn"),
        "{g}"
    );
    assert!(
        edge("app.proto/put!", "app.core/MemStore.put!", "dyn"),
        "{g}"
    );
}

/// Clojure dead code: a method of an interface the tree does not declare
/// is called from outside; a top-level `alias/f` call roots exactly `f`
/// of the aliased namespace, through `import-vars` re-exports; and a call
/// through a re-exporting alias reaches the defining namespace.
#[test]
fn clojure_external_methods_toplevel_qualified_calls_and_reexports() {
    let tmp = TempDir::new().unwrap();
    write(
        tmp.path(),
        "src/lib/impl.clj",
        b"(ns lib.impl)\n(defn reexported-at-top [] 2)\n(defn via-reexport [] 3)\n(defn never [] 4)\n",
    );
    write(
        tmp.path(),
        "src/lib/api.clj",
        b"(ns lib.api (:require [potemkin :as p] [lib.impl]))\n(p/import-vars [lib.impl reexported-at-top via-reexport])\n",
    );
    write(
        tmp.path(),
        "src/app/util.clj",
        b"(ns app.util)\n(defn from-run [] 1)\n(defn at-top [] 1)\n(defn unused [] 1)\n",
    );
    write(
        tmp.path(),
        "src/app/core.clj",
        b"(ns app.core (:require [lib.api :as api] [app.util :as u]))\n\
(defprotocol Fmt (fmt [x]) (unused-op [x]))\n\
(extend-protocol Fmt String (fmt [s] s) (unused-op [s] s))\n\
(defmulti area :shape)\n\
(defmethod area :circle [c] 1)\n\
(defmulti unused-mm identity)\n\
(defmethod unused-mm :x [_] 1)\n\
(defmethod print-method String [x w] nil)\n\
(defn start [] (api/via-reexport) (map #(fmt %) [\"a\"]) (area {:shape :circle}))\n\
(def job (reify Runnable (run [this] (u/from-run))))\n\
(u/at-top)\n\
(api/reexported-at-top)\n\
(start)\n",
    );
    let report = tmp.path().join("dead.json");
    cgg()
        .args([
            "--dead-code",
            "--no-graph",
            "--dead-code-format",
            "json",
            "--dead-code-report",
        ])
        .arg(&report)
        .arg(tmp.path())
        .assert()
        .success();
    let dead = dead_code_qns(&report);
    for live in [
        "app.core/Runnable.run",
        "app.util/from-run",
        "app.util/at-top",
        "lib.impl/reexported-at-top",
        "lib.impl/via-reexport",
        "app.core/fmt",
        "app.core/String.fmt",
        "app.core/area[:circle]",
        "app.core/print-method[String]",
    ] {
        assert!(
            !dead.iter().any(|q| q == live),
            "{live} is live, findings: {dead:?}"
        );
    }
    for gone in [
        "app.util/unused",
        "lib.impl/never",
        "app.core/unused-op",
        "app.core/String.unused-op",
        "app.core/unused-mm[:x]",
    ] {
        assert!(
            dead.iter().any(|q| q == gone),
            "{gone} is dead, findings: {dead:?}"
        );
    }
}

/// WS37: a `letfn` spec is a local function. Calls in the form's body and
/// in sibling specs (mutual recursion, a multi-arity spec calling itself)
/// bind to it in its file; a value naming it is a reference to it. A call
/// of the name outside the form never reaches it, and another file's
/// same-named function is never reached through it.
#[test]
fn clojure_letfn_functions_are_local_callables() {
    let tmp = TempDir::new().unwrap();
    write(
        tmp.path(),
        "src/app/core.clj",
        concat!(
            "(ns app.core)\n\n(defn helper [x] x)\n\n",
            "(defn outer [xs]\n",
            "  (letfn [(even2? [n] (if (zero? n) true (odd2? (dec n))))\n",
            "          (odd2? [n] (if (zero? n) false (even2? (dec n))))\n",
            "          (multi ([a] (multi a 1)) ([a b] (+ a b)))]\n",
            "    (map multi xs)\n    (helper (even2? 4))))\n\n",
            "(defn other [] (even2? 3))\n",
        )
        .as_bytes(),
    );
    write(
        tmp.path(),
        "src/app/util.clj",
        b"(ns app.util)\n(defn even2? [n] (= 0 (mod n 2)))\n(defn user [] (even2? 2))\n",
    );
    let out = tmp.path().join("g.json");
    cgg()
        .args(["--reference-edges", "-t", "json", "-o"])
        .arg(&out)
        .arg(tmp.path())
        .assert()
        .success();
    let g: serde_json::Value =
        serde_json::from_str(&fs::read_to_string(&out).unwrap()).unwrap();
    let c = g["callables"].as_object().unwrap();
    let qn = |id: &serde_json::Value| {
        c[id.as_str().unwrap()]["qualified_name"].as_str().unwrap()
    };
    let mut edges: Vec<String> = g["edges"]
        .as_array()
        .unwrap()
        .iter()
        .map(|e| {
            format!(
                "{} -> {} {} {}",
                qn(&e["src"]),
                qn(&e["dst"]),
                e["confidence"].as_str().unwrap(),
                e["via"]["kind"].as_str().unwrap()
            )
        })
        .collect();
    edges.sort();
    assert_eq!(
        edges,
        vec![
            "app.core/outer -> app.core/helper high direct",
            "app.core/outer -> app.core/outer.even2? high direct",
            "app.core/outer -> app.core/outer.multi high reference",
            "app.core/outer.even2? -> app.core/outer.odd2? high direct",
            "app.core/outer.multi -> app.core/outer.multi high direct",
            "app.core/outer.odd2? -> app.core/outer.even2? high direct",
            "app.util/user -> app.util/even2? high direct",
        ]
    );
}

/// WS26 Clojure: a symbol argument, a threading step, `#'alias/f` and a
/// map value name a function; `alias/f` binds through the `require`
/// alias only, a bare name its own namespace's function, and a `let`
/// local or quoted data names nothing.
#[test]
fn clojure_function_values_are_references() {
    let tmp = TempDir::new().unwrap();
    write(
        tmp.path(),
        "src/app/util.clj",
        b"(ns app.util)\n\
\n\
(defn- normalize [x] x)\n\
(defn- hook [x] x)\n\
(defn- unused [] 1)\n\
(defn- step [x] (normalize x))\n\
(defn top-fn [] 1)\n",
    );
    write(
        tmp.path(),
        "src/app/core.clj",
        b"(ns app.core\n\
  (:require [app.util :as u]))\n\
\n\
(defn- on-req [r] r)\n\
(defn- step [x] x)\n\
(defn- orphan [] 1)\n\
(defn- shadowed [] 1)\n\
\n\
(defn -main [& args]\n\
  (let [shadowed identity]\n\
    (map shadowed args))\n\
  (map step args)\n\
  (-> args u/normalize)\n\
  (println #'u/hook '(orphan))\n\
  {:handler on-req})\n\
\n\
(defn top-fn [] 2)\n\
(register! top-fn)\n",
    );
    let report = tmp.path().join("dead.json");
    cgg()
        .args([
            "--dead-code",
            "--no-graph",
            "--dead-code-format",
            "json",
            "--dead-code-report",
        ])
        .arg(&report)
        .arg(tmp.path())
        .assert()
        .success();
    let dead = dead_code_qns(&report);
    for live in [
        "app.core/on-req",
        "app.core/step",
        "app.util/hook",
        "app.util/normalize",
        "app.core/top-fn",
    ] {
        assert!(
            !dead.iter().any(|q| q == live),
            "{live} is referenced, findings: {dead:?}"
        );
    }
    for gone in [
        "app.core/shadowed",
        "app.util/step",
        "app.util/unused",
        "app.util/top-fn",
    ] {
        assert!(
            dead.iter().any(|q| q == gone),
            "{gone} has no reference, findings: {dead:?}"
        );
    }
    let plain = tmp.path().join("p.mmd");
    cgg()
        .arg("-o")
        .arg(&plain)
        .arg(tmp.path())
        .assert()
        .success();
    assert_eq!(
        fs::read_to_string(&plain).unwrap().matches("ref|").count(),
        0
    );
}

/// WS26 Zig: a function passed (`std.sort.block(…, lessThan)`), stored
/// (`&f`, `&Self.f`), returned or named in a container-level vtable
/// (`.alloc = alloc`, `.free = mod.free`) is referenced; a parameter
/// shadowing a function's name is not.
#[test]
fn zig_function_values_are_references() {
    let tmp = TempDir::new().unwrap();
    write(
        tmp.path(),
        "main.zig",
        b"const std = @import(\"std\");\n\
const mod = @import(\"mod.zig\");\n\
const Self = @This();\n\
const VTable = struct { alloc: *const fn () void, free: *const fn () void };\n\
pub const vtable = VTable{ .alloc = alloc, .free = mod.free };\n\
fn alloc() void {}\n\
fn lessThan(a: u8, b: u8) bool { return a < b; }\n\
fn worker() void {}\n\
fn stored() void {}\n\
fn returned() void {}\n\
fn viaSelf() void {}\n\
fn orphan() void {}\n\
fn shadowed() void {}\n\
pub fn main() void {\n\
    var xs = [_]u8{ 3, 1 };\n\
    std.sort.block(u8, &xs, {}, lessThan);\n\
    _ = std.Thread.spawn(.{}, worker, .{}) catch {};\n\
    var cb: *const fn () void = &stored;\n\
    cb = &Self.viaSelf;\n\
    _ = pick();\n\
    use(1);\n\
    const t = .{elsewhere};\n\
    _ = t;\n\
}\n\
fn pick() *const fn () void { return returned; }\n\
fn use(shadowed: u8) void { _ = shadowed; }\n\
",
    );
    write(
        tmp.path(),
        "mod.zig",
        b"pub fn free() void {}\n\
pub fn unused() void {}\n\
pub fn elsewhere() void {}\n\
",
    );
    let report = tmp.path().join("dead.json");
    cgg()
        .args([
            "--dead-code",
            "--no-graph",
            "--dead-code-format",
            "json",
            "--dead-code-report",
        ])
        .arg(&report)
        .arg(tmp.path())
        .assert()
        .success();
    let dead = dead_code_qns(&report);
    for live in [
        "alloc", "free", "lessThan", "worker", "stored", "returned", "viaSelf",
    ] {
        assert!(
            !dead.iter().any(|q| q == live),
            "{live} is referenced, findings: {dead:?}"
        );
    }
    for gone in ["orphan", "shadowed", "unused", "elsewhere"] {
        assert!(
            dead.iter().any(|q| q == gone),
            "{gone} has no reference, findings: {dead:?}"
        );
    }
    let plain = tmp.path().join("p.mmd");
    cgg()
        .arg("-o")
        .arg(&plain)
        .arg(tmp.path())
        .assert()
        .success();
    assert_eq!(
        fs::read_to_string(&plain).unwrap().matches("ref|").count(),
        0
    );
}

/// A Zig value through an import binds only a function of the imported
/// file: `constants.verify` (a constant there) binds nothing, never the
/// caller's own `verify`; nor does an alias of a constant
/// (`const limit = constants.limit;`) bind another file's `limit`. A
/// capitalized bare name is a function only where this file defines one.
#[test]
fn zig_import_qualified_values_bind_only_in_the_imported_file() {
    let tmp = TempDir::new().unwrap();
    write(
        tmp.path(),
        "constants.zig",
        b"pub const verify = true;\npub fn check() void {}\npub const limit: u8 = 1;\n",
    );
    write(tmp.path(), "other.zig", b"pub fn limit() void {}\n");
    write(
        tmp.path(),
        "level.zig",
        b"const constants = @import(\"constants.zig\");\n\
const Ctx = struct { fn verify(self: Ctx) void { _ = self; } };\n\
const limit = constants.limit;\n\
fn CapFn() void {}\n\
fn uses() void { const v = .{ .limit = limit, .cap = CapFn, .w = WORD }; _ = v; }\n\
fn assert(b: bool) void { _ = b; }\n\
pub fn contains() void { assert(constants.verify); const c = &constants.check; _ = c; }\n",
    );
    let out = tmp.path().join("g.mmd");
    cgg()
        .args(["--reference-edges", "-o"])
        .arg(&out)
        .arg(tmp.path())
        .assert()
        .success();
    let g = fs::read_to_string(&out).unwrap();
    assert_eq!(
        g.matches("ref|").count(),
        2,
        "only `&constants.check` and `CapFn`:\n{g}"
    );
    assert!(g.contains("[\"check\"]"), "{g}");
}

/// WS26 Groovy: `this.&m`, `Util.&helper` (every overload) and `obj.&go`
/// through a typed receiver are method pointers; `C.go`, same-named but
/// of another type, is not reached.
#[test]
fn groovy_method_pointers_are_references() {
    let tmp = TempDir::new().unwrap();
    write(
        tmp.path(),
        "src/p/Util.groovy",
        b"package p\n\
\n\
class Util {\n\
    static def helper(x) { x }\n\
    static def helper(x, y) { x }\n\
    static def unused() { 1 }\n\
}\n\
",
    );
    write(
        tmp.path(),
        "src/p/B.groovy",
        b"package p\n\
\n\
class B {\n\
    def go(x) { x }\n\
    def stay() { 1 }\n\
    def fieldHandler() { 2 }\n\
}\n\
\n\
class C {\n\
    def go(x) { x }\n\
}\n\
",
    );
    write(
        tmp.path(),
        "src/p/A.groovy",
        b"package p\n\
\n\
class A {\n\
    def handler = this.&fieldHandler\n\
    private def fieldHandler() { 1 }\n\
    private def m(x) { x }\n\
    private def orphan() { 1 }\n\
    def run(List xs, B obj) {\n\
        def f = this.&m\n\
        xs.each(Util.&helper)\n\
        def g = obj.&go\n\
        return f\n\
    }\n\
    static void main(String[] args) { new A().run([], new B()) }\n\
}\n\
",
    );
    let report = tmp.path().join("dead.json");
    cgg()
        .args([
            "--dead-code",
            "--no-graph",
            "--dead-code-format",
            "json",
            "--dead-code-report",
        ])
        .arg(&report)
        .arg(tmp.path())
        .assert()
        .success();
    let dead = dead_code_qns(&report);
    for live in ["p.A.m", "p.B.go", "p.Util.helper", "p.A.fieldHandler"] {
        assert!(
            !dead.iter().any(|q| q == live),
            "{live} is referenced, findings: {dead:?}"
        );
    }
    for gone in [
        "p.A.orphan",
        "p.B.stay",
        "p.C.go",
        "p.Util.unused",
        "p.B.fieldHandler",
    ] {
        assert!(
            dead.iter().any(|q| q == gone),
            "{gone} has no reference, findings: {dead:?}"
        );
    }
    let plain = tmp.path().join("p.mmd");
    cgg()
        .arg("-o")
        .arg(&plain)
        .arg(tmp.path())
        .assert()
        .success();
    assert_eq!(
        fs::read_to_string(&plain).unwrap().matches("ref|").count(),
        0
    );
}

/// WS26 Objective-C: `@selector(tap:)` reaches every class's `tap:` (two
/// here, `medium`), `@selector(handle:with:)` and
/// `NSSelectorFromString(@"viaString:")` the one class declaring them, and
/// a C function passed by name is referenced — a variable passed by name
/// (`report(orphan)`) is not the method `orphan`.
#[test]
fn objc_selectors_and_function_values_are_references() {
    let tmp = TempDir::new().unwrap();
    write(
        tmp.path(),
        "A.m",
        b"#import \"A.h\"\n\
static int compare(const void *a, const void *b) { return 0; }\n\
static void unusedFn(void) {}\n\
@implementation A\n\
- (void)tap:(id)sender { }\n\
- (void)orphan { }\n\
- (void)go {\n\
  [button addTarget:self action:@selector(tap:) forControlEvents:1];\n\
  SEL s = @selector(handle:with:);\n\
  SEL t = NSSelectorFromString(@\"viaString:\");\n\
  sort_with(x, n, 4, compare);\n\
  report(orphan);\n\
}\n\
@end\n\
",
    );
    write(
        tmp.path(),
        "B.m",
        b"@implementation B\n\
- (void)tap:(id)sender { }\n\
- (void)handle:(id)a with:(id)b { }\n\
- (void)viaString:(id)a { }\n\
- (void)lonely { }\n\
@end\n\
",
    );
    let report = tmp.path().join("dead.json");
    cgg()
        .args([
            "--dead-code",
            "--no-graph",
            "--dead-code-format",
            "json",
            "--dead-code-report",
        ])
        .arg(&report)
        .arg(tmp.path())
        .assert()
        .success();
    let dead = dead_code_qns(&report);
    for live in ["A::tap", "B::tap", "B::handle", "B::viaString", "compare"] {
        assert!(
            !dead.iter().any(|q| q == live),
            "{live} is referenced, findings: {dead:?}"
        );
    }
    for gone in ["A::orphan", "B::lonely", "unusedFn"] {
        assert!(
            dead.iter().any(|q| q == gone),
            "{gone} has no reference, findings: {dead:?}"
        );
    }
    let plain = tmp.path().join("p.mmd");
    cgg()
        .arg("-o")
        .arg(&plain)
        .arg(tmp.path())
        .assert()
        .success();
    assert_eq!(
        fs::read_to_string(&plain).unwrap().matches("ref|").count(),
        0
    );
}

/// A field a C/C++ header declares is data in the Objective-C++ files that
/// use it: `use(view_controller_)` does not name a same-named callable.
#[test]
fn objc_values_see_c_header_fields() {
    let tmp = TempDir::new().unwrap();
    write(
        tmp.path(),
        "Delegate.h",
        b"struct Delegate {\n  void *view_controller_;\n};\n",
    );
    write(
        tmp.path(),
        "Delegate.mm",
        b"#import \"Delegate.h\"\nstatic void view_controller_(void) {}\nstatic void use(void *p) {}\n@implementation D\n- (void)go {\n  use(view_controller_);\n}\n@end\n",
    );
    let out = tmp.path().join("g.mmd");
    cgg()
        .args(["--reference-edges", "-o"])
        .arg(&out)
        .arg(tmp.path())
        .assert()
        .success();
    let g = fs::read_to_string(&out).unwrap();
    assert_eq!(g.matches("ref|").count(), 0, "{g}");
}

/// WS30: a Spock feature method named by a string (`def "builds the
/// project"()`) is a callable under that name, its calls are its own, and
/// the `spock` harness enters it (and `setup`) as a test case.
#[test]
fn groovy_string_named_spock_features_are_recovered() {
    let tmp = TempDir::new().unwrap();
    write(
        tmp.path(),
        "src/main/groovy/p/Builder.groovy",
        b"package p\n\
\n\
class Builder {\n\
    def build() { compile() }\n\
    def compile() { 1 }\n\
    def unused() { 2 }\n\
}\n\
",
    );
    write(
        tmp.path(),
        "src/test/groovy/p/BuilderSpec.groovy",
        b"package p\n\
\n\
import spock.lang.Specification\n\
\n\
class BuilderSpec extends Specification {\n\
    def builder = new Builder()\n\
\n\
    def setup() { }\n\
\n\
    def \"builds the project\"() {\n\
        when:\n\
        builder.build()\n\
\n\
        then:\n\
        noExceptionThrown()\n\
    }\n\
\n\
    def 'reports a failure'() {\n\
        expect:\n\
        builder.compile() == 1\n\
    }\n\
}\n\
",
    );
    let g = graph_of(tmp.path());
    let id = |qn: &str| {
        g.lines()
            .find(|l| l.contains(&format!("[\"{qn}\"]")))
            .and_then(|l| l.trim().split('[').next())
            .map(str::to_string)
            .unwrap_or_else(|| panic!("{qn} missing:\n{g}"))
    };
    let feature = id("p.BuilderSpec.builds the project");
    let single = id("p.BuilderSpec.reports a failure");
    let build = id("p.Builder.build");
    assert!(
        g.lines()
            .any(|l| l.trim().starts_with(&format!("{feature} -->"))
                && l.trim().ends_with(&format!(" {build}"))),
        "the feature's call is its own:\n{g}"
    );
    let entry = g
        .lines()
        .find(|l| l.contains("test::spock"))
        .and_then(|l| l.trim().split('[').next())
        .map(str::to_string)
        .unwrap_or_else(|| panic!("no spock harness node:\n{g}"));
    for case in [&feature, &single, &id("p.BuilderSpec.setup")] {
        assert!(
            g.lines()
                .any(|l| l.trim() == format!("{entry} -->|entry| {case}")),
            "{case} is a spock case:\n{g}"
        );
    }
    assert!(!g.contains("BuilderSpec.def\""), "{g}");
}

// ---------------------------------------------------------------------
// Resolution gaps reported from a large Python service (0.6.5 audit)
// ---------------------------------------------------------------------

/// `Widget(3)` enters `Widget.__init__`.
///
/// 107 constructors in the audited service had zero inbound edges out of
/// 1206 — "who constructs X?" was unanswerable for every Python class.
#[test]
fn instantiation_links_to_the_constructor() {
    let tmp = TempDir::new().unwrap();
    write(
        tmp.path(),
        "widget.py",
        b"class Widget:\n    def __init__(self, a):\n        self.a = a\n",
    );
    write(
        tmp.path(),
        "driver.py",
        b"from widget import Widget\ndef main():\n    return Widget(3)\n",
    );
    let g = graph_of(tmp.path());
    assert!(
        g.contains("Widget.__init__"),
        "expected a constructor edge:\n{g}"
    );
}

/// An *inherited* method resolves through the base chain.
///
/// The contrast is the bug: same receiver, same syntax, same file —
/// resolved when declared on the instantiated class, dropped when
/// inherited.
#[test]
fn an_inherited_method_call_resolves_through_the_base() {
    let tmp = TempDir::new().unwrap();
    write(
        tmp.path(),
        "base.py",
        b"class BaseWorker:\n    def apply(self, x):\n        return x\n",
    );
    write(tmp.path(), "child.py", b"from base import BaseWorker\nclass ChildWorker(BaseWorker):\n    def extra(self, x):\n        return x\n");
    write(
        tmp.path(),
        "driver.py",
        b"from child import ChildWorker\ndef main():\n    w = ChildWorker()\n    w.extra(1)\n    w.apply(2)\n",
    );
    let g = graph_of(tmp.path());
    assert!(
        g.contains("ChildWorker.extra"),
        "declared-on-subclass edge missing:\n{g}"
    );
    assert!(
        g.contains("BaseWorker.apply"),
        "inherited edge missing:\n{g}"
    );
}

/// Calling an instance enters `__call__`.
#[test]
fn calling_an_instance_resolves_to_the_call_operator() {
    let tmp = TempDir::new().unwrap();
    write(
        tmp.path(),
        "mod.py",
        b"class Agent:\n    def __call__(self, p):\n        return p\n",
    );
    write(
        tmp.path(),
        "use.py",
        b"from mod import Agent\ndef go():\n    a = Agent()\n    a(\"prompt\")\n",
    );
    let g = graph_of(tmp.path());
    assert!(
        g.contains("Agent.__call__"),
        "expected a __call__ edge:\n{g}"
    );
}

/// `super().m()` never targets the calling class's own `m`.
///
/// With the base out of graph this produced an edge back to the
/// subclass, and combined with the real forward edge it formed a
/// phantom cycle that reads as infinite recursion.
#[test]
fn super_does_not_resolve_to_the_calling_class() {
    let tmp = TempDir::new().unwrap();
    write(
        tmp.path(),
        "shape.py",
        b"from third_party_not_in_graph import ExternalBase\nclass Sub(ExternalBase):\n    def __call__(self, p):\n        return self._inner(p)\n    def _inner(self, p):\n        return super().__call__(p)\n",
    );
    let g = graph_of(tmp.path());
    assert!(
        g.contains("Sub.__call__"),
        "sanity: the class should be in the graph:\n{g}"
    );
    // The forward edge is real; the back edge is not.
    let back = g.lines().filter(|l| l.contains("-->")).any(|l| {
        l.contains("_inner")
            && l.split("-->")
                .nth(1)
                .is_some_and(|r| r.contains("__call__"))
    });
    assert!(
        !back,
        "super() must not resolve to the subclass's own override:\n{g}"
    );
}

/// A bare identifier bound by `from x import y` resolves only to the
/// import, and at `high`.
#[test]
fn a_bare_name_prefers_its_import_over_a_same_file_method() {
    let tmp = TempDir::new().unwrap();
    write(tmp.path(), "lib.py", b"def helper(x):\n    return x\n");
    write(
        tmp.path(),
        "use.py",
        b"from lib import helper\nclass Holder:\n    def helper(self, x):\n        return x\ndef go():\n    helper(2)\n",
    );
    let g = graph_of(tmp.path());
    // The method is still a node — it is a real definition. What it must
    // not be is the *target* of the bare call.
    let id = |qn: &str| {
        g.lines().find_map(|l| {
            let l = l.trim();
            l.starts_with(['C', 'N'])
                .then(|| {
                    l.contains(&format!("[\"{qn}\"]"))
                        .then(|| l.split('[').next())
                })
                .flatten()
                .flatten()
                .map(str::to_string)
        })
    };
    let lib = id("lib.helper").expect("lib.helper node");
    let method = id("use.Holder.helper").expect("Holder.helper node");
    let targets: Vec<&str> = g
        .lines()
        .filter_map(|l| l.split("-->").nth(1))
        .map(str::trim)
        .collect();
    assert!(
        targets.iter().any(|t| *t == lib),
        "expected an edge to lib.helper:\n{g}"
    );
    assert!(
        !targets.iter().any(|t| *t == method),
        "a method is not in scope for a bare call:\n{g}"
    );
}

/// Render `dir` and return the mermaid graph.
fn graph_of(dir: &Path) -> String {
    let out = dir.join("g.mmd");
    cgg()
        .args(["-t", "mermaid", "-o"])
        .arg(&out)
        .arg(dir)
        .assert()
        .success();
    fs::read_to_string(&out).unwrap()
}

/// Duck-typed fan-out is narrowed by what a candidate can accept.
///
/// The field report's example: a call passing `data=`/`context=` fanned
/// out to four same-named `evaluate` methods, three of which accept
/// neither keyword and require four others.
#[test]
fn fanout_is_narrowed_by_keyword_compatibility() {
    let tmp = TempDir::new().unwrap();
    write(
        tmp.path(),
        "impls.py",
        b"class A:\n    def evaluate(self, data=None, context=None):\n        return data\n\
          class B:\n    def evaluate(self, w, x, y, z):\n        return w\n\
          class C:\n    def evaluate(self, w, x, y, z):\n        return w\n",
    );
    write(
        tmp.path(),
        "use.py",
        b"def go(obj):\n    return obj.evaluate(data=1, context=2)\n",
    );
    let g = graph_of(tmp.path());
    // B and C are still nodes — they are real definitions. What they
    // must not be is targets of this call.
    let targets: Vec<String> = g
        .lines()
        .filter_map(|l| l.split("-->").nth(1))
        .map(|t| {
            // Past any `|label|` (the `?` confidence mark, a count).
            let id = t.trim().rsplit(' ').next().unwrap_or("");
            g.lines()
                .find(|n| n.trim().starts_with(&format!("{id}[")))
                .unwrap_or("")
                .to_string()
        })
        .collect();
    let joined = targets.join("\n");
    assert!(
        joined.contains("A.evaluate"),
        "the compatible one must resolve:\n{g}"
    );
    assert!(
        !joined.contains("B.evaluate"),
        "B accepts neither keyword:\n{g}"
    );
    assert!(
        !joined.contains("C.evaluate"),
        "C accepts neither keyword:\n{g}"
    );
}

/// Narrowing never removes the last candidate.
///
/// One-sided by design: a keyword no candidate accepts is evidence that
/// cgg's picture is incomplete, not licence to drop every edge.
#[test]
fn a_keyword_matching_nothing_does_not_erase_the_fanout() {
    let tmp = TempDir::new().unwrap();
    write(
        tmp.path(),
        "impls.py",
        b"class A:\n    def run(self, w):\n        return w\n\
          class B:\n    def run(self, w):\n        return w\n",
    );
    write(
        tmp.path(),
        "use.py",
        b"def go(obj):\n    return obj.run(nonexistent=1)\n",
    );
    let g = graph_of(tmp.path());
    assert!(
        g.contains("A.run") && g.contains("B.run"),
        "both candidates should survive:\n{g}"
    );
}

/// A name imported in a parenthesised `from … import (…)` block — the
/// reporter's shape: first name unaliased, later names aliased,
/// multi-line, trailing comma — must bind through the import, at high
/// confidence, and must not fall to the same-name fan-out. With seven
/// same-named definitions elsewhere the fan-out would exceed the cap and
/// the callee would be reported unreferenced although it is called.
#[test]
fn parenthesised_from_import_binds_at_high_confidence_past_the_fanout_cap() {
    let tmp = TempDir::new().unwrap();
    write(
        tmp.path(),
        "client.py",
        b"def create_remediation_request(payload):\n    return payload\n\ndef _create_client(stage):\n    return stage\n",
    );
    for i in 0..7 {
        write(
            tmp.path(),
            &format!("dup{i}.py"),
            b"def create_remediation_request(payload):\n    return -payload\n",
        );
    }
    write(
        tmp.path(),
        "caller.py",
        b"from client import (\n    create_remediation_request,\n    _create_client as _create_local_client,\n)\n\ndef go(payload):\n    return create_remediation_request(payload)\n",
    );

    let out = tmp.path().join("g.json");
    cgg()
        .args(["-t", "json", "-o"])
        .arg(&out)
        .arg(tmp.path())
        .assert()
        .success();
    let g: serde_json::Value =
        serde_json::from_str(&fs::read_to_string(&out).unwrap()).unwrap();
    let callables = g["callables"].as_object().unwrap();
    let qn = |id: &str| {
        callables[id]["qualified_name"]
            .as_str()
            .unwrap()
            .to_string()
    };
    let edges: Vec<(String, String, String)> = g["edges"]
        .as_array()
        .unwrap()
        .iter()
        .map(|e| {
            (
                qn(e["src"].as_str().unwrap()),
                qn(e["dst"].as_str().unwrap()),
                e["confidence"].as_str().unwrap().to_string(),
            )
        })
        .filter(|(s, _, _)| s == "caller.go")
        .collect();
    assert_eq!(
        edges,
        vec![(
            "caller.go".to_string(),
            "client.create_remediation_request".to_string(),
            "high".to_string()
        )],
        "the parenthesised import must bind exactly the imported definition: {edges:?}"
    );

    let report = cgg()
        .args(["--report-unreferenced"])
        .arg(tmp.path())
        .output()
        .unwrap();
    let text = String::from_utf8_lossy(&report.stdout).to_string()
        + &String::from_utf8_lossy(&report.stderr);
    assert!(
        !text.contains("client.create_remediation_request"),
        "a called function must not be reported unreferenced:\n{text}"
    );
}

#[test]
fn c_parent_relative_include_resolves_to_the_named_header() {
    // `#include "../common/util.h"` from `src/` names `common/util.h`.
    // Unnormalised, the joined path `src/../common/util.h` matched no
    // file and the `..` defeated the suffix fallback, so the call went
    // unresolved. The decoy shares the suffix and sorts first; the exact
    // path must still win.
    let tmp = TempDir::new().unwrap();
    write(
        tmp.path(),
        "aaa/common/util.h",
        b"int twice(int x) { return x + x; }\n",
    );
    write(
        tmp.path(),
        "common/util.h",
        b"int twice(int x) { return 2 * x; }\n",
    );
    write(
        tmp.path(),
        "src/main.c",
        b"#include \"../common/util.h\"\nint run(void) { return twice(3); }\n",
    );
    let out = tmp.path().join("g.json");
    cgg()
        .args(["-t", "json", "-o"])
        .arg(&out)
        .arg(tmp.path())
        .assert()
        .success();
    let g: serde_json::Value =
        serde_json::from_str(&fs::read_to_string(&out).unwrap()).unwrap();
    let path_of = |id: &str| {
        let c = &g["callables"][id];
        g["files"][c["file"].as_str().unwrap()]["path"]
            .as_str()
            .unwrap()
            .replace('\\', "/")
    };
    let targets: Vec<String> = g["edges"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|e| g["callables"][e["src"].as_str().unwrap()]["simple_name"] == "run")
        .map(|e| path_of(e["dst"].as_str().unwrap()))
        .collect();
    assert_eq!(targets.len(), 1, "{targets:?}");
    assert!(
        targets[0].ends_with("common/util.h") && !targets[0].contains("aaa"),
        "{targets:?}"
    );
}

/// `(callee file, confidence)` of every edge out of the callables named
/// `caller` in the JSON graph of `root`.
fn callee_files(root: &Path, caller: &str) -> Vec<(String, String)> {
    let out = root.join("g.json");
    cgg()
        .args(["-t", "json", "-o"])
        .arg(&out)
        .arg(root)
        .assert()
        .success();
    let g: serde_json::Value =
        serde_json::from_str(&fs::read_to_string(&out).unwrap()).unwrap();
    let path_of = |id: &str| {
        let c = &g["callables"][id];
        g["files"][c["file"].as_str().unwrap()]["path"]
            .as_str()
            .unwrap()
            .replace('\\', "/")
    };
    g["edges"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|e| g["callables"][e["src"].as_str().unwrap()]["simple_name"] == caller)
        .map(|e| {
            (
                path_of(e["dst"].as_str().unwrap()),
                e["confidence"].as_str().unwrap().to_string(),
            )
        })
        .collect()
}

#[test]
fn c_suffix_include_picks_the_include_root_nearest_the_includer() {
    // `#include "util.h"` from `proj/src` matches no file beside it; two
    // headers end in `util.h`. The decoy sorts first, but `proj/include`
    // is one directory up and over, `aaa/include` two: the nearer wins.
    // Neither root is an ancestor of the includer, so the pick between
    // two copies is still a guess, never `high`.
    let tmp = TempDir::new().unwrap();
    write(
        tmp.path(),
        "aaa/include/util.h",
        b"int twice(int x) { return x + x; }\n",
    );
    write(
        tmp.path(),
        "proj/include/util.h",
        b"int twice(int x) { return 2 * x; }\n",
    );
    write(
        tmp.path(),
        "proj/src/main.c",
        b"#include \"util.h\"\nint run(void) { return twice(3); }\n",
    );
    let targets = callee_files(tmp.path(), "run");
    assert_eq!(targets.len(), 1, "{targets:?}");
    assert!(targets[0].0.ends_with("proj/include/util.h"), "{targets:?}");
    assert_eq!(targets[0].1, "medium", "{targets:?}");
}

#[test]
fn c_suffix_include_prefers_an_ancestor_root_to_a_nearer_subdirectory() {
    // `bar.h` from `include/modules/k.h` is the project's
    // `include/bar.h` (an `-I include`), not `include/modules/sway/bar.h`,
    // which sits nearer but below the includer: that copy pulls in
    // another module's `open`, which must not capture libc's. A sole
    // best ancestor root is certain.
    let tmp = TempDir::new().unwrap();
    write(
        tmp.path(),
        "include/bar.h",
        b"int bar(void) { return 1; }\n",
    );
    write(
        tmp.path(),
        "include/modules/sway/bar.h",
        b"int bar(void) { return 2; }\nint open(const char *p, int f) { return 0; }\n",
    );
    write(tmp.path(), "include/modules/k.h", b"#include \"bar.h\"\n");
    write(
        tmp.path(),
        "src/k.c",
        b"#include \"modules/k.h\"\nint run(void) { return bar() + open(\"x\", 0); }\n",
    );
    let targets = callee_files(tmp.path(), "run");
    assert_eq!(targets.len(), 1, "{targets:?}");
    assert!(targets[0].0.ends_with("include/bar.h"), "{targets:?}");
    assert!(!targets[0].0.contains("sway"), "{targets:?}");
    assert_eq!(targets[0].1, "high", "{targets:?}");
}

#[test]
fn c_suffix_include_skips_a_sibling_programs_private_copy() {
    // Each sample is its own program; `a` keeps a private copy of the
    // shared `common/helper.h` beside its `main`. Sample `b`, a program
    // too, includes the shared one, though `a`'s directory is nearer.
    let tmp = TempDir::new().unwrap();
    write(
        tmp.path(),
        "common/helper.h",
        b"int help(void) { return 1; }\n",
    );
    write(
        tmp.path(),
        "samples/a/helper.h",
        b"int help(void) { return 2; }\n",
    );
    write(
        tmp.path(),
        "samples/a/a.c",
        b"#include \"helper.h\"\nint main(void) { return help(); }\n",
    );
    write(
        tmp.path(),
        "samples/b/b.c",
        b"#include \"helper.h\"\nint run(void) { return help(); }\nint main(void) { return run(); }\n",
    );
    let targets = callee_files(tmp.path(), "run");
    assert_eq!(targets.len(), 1, "{targets:?}");
    assert!(targets[0].0.ends_with("common/helper.h"), "{targets:?}");
    assert_ne!(targets[0].1, "high", "{targets:?}");
}

#[test]
fn c_suffix_include_from_production_skips_a_unit_test_mock() {
    // A unit test's `mock_include/utils.h` sits below the production
    // source; production code includes the library's `utils.h`.
    let tmp = TempDir::new().unwrap();
    write(
        tmp.path(),
        "lib/include/utils.h",
        b"int util(void) { return 1; }\n",
    );
    write(
        tmp.path(),
        "app/src/cam/unit_tests/cam/mock_include/utils.h",
        b"int util(void) { return 2; }\n",
    );
    write(
        tmp.path(),
        "app/src/cam/cam.c",
        b"#include \"utils.h\"\nint run(void) { return util(); }\n",
    );
    let targets = callee_files(tmp.path(), "run");
    assert_eq!(targets.len(), 1, "{targets:?}");
    assert!(targets[0].0.ends_with("lib/include/utils.h"), "{targets:?}");
    assert_ne!(targets[0].1, "high", "{targets:?}");
}

#[test]
fn c_suffix_include_from_a_test_skips_another_tests_data() {
    // `<api.h>` from one test's data directory is the product's header,
    // not the frozen copy in a sibling test's data directory, though that
    // one is nearer. A test keeps its own mocks only.
    let tmp = TempDir::new().unwrap();
    write(
        tmp.path(),
        "emu/beam/api.h",
        b"int api(void) { return 1; }\n",
    );
    write(
        tmp.path(),
        "emu/test/a_data/old/api.h",
        b"int api(void) { return 2; }\n",
    );
    write(
        tmp.path(),
        "emu/test/b_data/b.c",
        b"#include <api.h>\nint run(void) { return api(); }\n",
    );
    let targets = callee_files(tmp.path(), "run");
    assert_eq!(targets.len(), 1, "{targets:?}");
    assert!(targets[0].0.ends_with("emu/beam/api.h"), "{targets:?}");
    assert_ne!(targets[0].1, "high", "{targets:?}");
}

/// Two libraries side by side (`libc/alpha`, `libc/beta`), each shipped
/// with its own license and each with its own internal `impl.h`. Alpha's
/// sources call `sem_setup` and `cancel_point` through `<pthread.h>`, a
/// platform header cgg does not read, so the include closure declares
/// neither and the call is matched by name.
fn sibling_libraries(tmp: &Path) {
    for lib in ["alpha", "beta"] {
        write(tmp, &format!("libc/{lib}/COPYRIGHT"), b"license text\n");
        write(
            tmp,
            &format!("libc/{lib}/src/internal/impl.h"),
            b"static inline int impl_helper(void) { return 0; }\n",
        );
    }
    // Alpha defines `sem_setup`; its `cancel_point` is an alias of a
    // differently named body (`weak_alias`), which cgg does not read.
    write(
        tmp,
        "libc/alpha/src/thread/sem.c",
        b"#include \"impl.h\"\nint sem_setup(int n) { return impl_helper() + n; }\n",
    );
    write(
        tmp,
        "libc/alpha/src/thread/cancel.c",
        b"#include \"impl.h\"\nvoid __cancel_point(void) { }\nweak_alias(__cancel_point, cancel_point);\n",
    );
    // Beta, another libc, defines both under their own names.
    write(
        tmp,
        "libc/beta/thread.c",
        b"int sem_setup(int n) { return n; }\nvoid cancel_point(void) { }\n",
    );
    write(
        tmp,
        "libc/alpha/src/process/system.c",
        b"#include <pthread.h>\n#include \"impl.h\"\n\
int run(void) { cancel_point(); return sem_setup(1); }\n",
    );
    // A compat shim of alpha's own, whose closure stays beside it.
    write(
        tmp,
        "libc/alpha/compat/shim.h",
        b"static inline int shim(void) { return 0; }\n",
    );
    write(
        tmp,
        "libc/alpha/compat/shim.c",
        b"#include <pthread.h>\n#include \"shim.h\"\nint compat_run(void) { return shim() + sem_setup(2); }\n",
    );
}

#[test]
fn c_by_name_call_stays_inside_its_own_library() {
    let tmp = TempDir::new().unwrap();
    sibling_libraries(tmp.path());
    let targets = callee_files(tmp.path(), "run");
    // `sem_setup` is alpha's own, by name only (medium); beta's is another
    // program's. `cancel_point` has no definition alpha's tree names, and
    // beta's is never a stand-in for it.
    assert!(
        targets.iter().all(|(f, _)| !f.contains("libc/beta/")),
        "{targets:?}"
    );
    let sem: Vec<_> = targets
        .iter()
        .filter(|(f, _)| f.ends_with("libc/alpha/src/thread/sem.c"))
        .collect();
    assert_eq!(sem.len(), 1, "{targets:?}");
    assert_eq!(sem[0].1, "medium", "{targets:?}");
    // Calls between two directories of one library still bind.
    let compat = callee_files(tmp.path(), "compat_run");
    assert!(
        compat
            .iter()
            .any(|(f, _)| f.ends_with("libc/alpha/src/thread/sem.c")),
        "{compat:?}"
    );
    assert!(
        compat.iter().all(|(f, _)| !f.contains("libc/beta/")),
        "{compat:?}"
    );
}

#[test]
fn c_by_name_call_reaches_a_library_whose_headers_it_includes() {
    // Two separately licensed libraries; `zip` includes a header of
    // `lzma`, so a call by name into `lzma` is a call into a library it
    // uses. `other`, whose headers `zip` never includes, is not.
    let tmp = TempDir::new().unwrap();
    let t = tmp.path();
    for lib in ["zip", "lzma", "other"] {
        write(t, &format!("libs/{lib}/COPYING"), b"license text\n");
    }
    write(
        t,
        "libs/lzma/api/lzma_api.h",
        b"#define LZMA_OK 0\nstatic inline int lzma_version(void) { return 5; }\n",
    );
    write(
        t,
        "libs/lzma/common.c",
        b"void lzma_end(int *s) { *s = 0; }\n",
    );
    write(
        t,
        "libs/other/other.c",
        b"void other_end(int *s) { *s = 1; }\n",
    );
    write(
        t,
        "libs/zip/filter.c",
        b"#include <lzma_api.h>\nvoid close_xz(int *s) { lzma_end(s); other_end(s); }\n",
    );
    let targets = callee_files(t, "close_xz");
    assert!(
        targets
            .iter()
            .any(|(f, _)| f.ends_with("libs/lzma/common.c")),
        "{targets:?}"
    );
    assert!(
        targets.iter().all(|(f, _)| !f.contains("libs/other/")),
        "{targets:?}"
    );
}

#[test]
fn c_header_reached_through_an_uncertain_pick_is_uncertain() {
    // `util.h` is a guess between two equally near copies; `impl.h`
    // beside the picked copy is the only match from there, but the
    // binding into it rests on the guess, so it is not `high`.
    let tmp = TempDir::new().unwrap();
    for dir in ["a", "b"] {
        write(
            tmp.path(),
            &format!("{dir}/util.h"),
            b"#include \"impl.h\"\n",
        );
        write(
            tmp.path(),
            &format!("{dir}/impl.h"),
            b"int twice(int x) { return x + x; }\n",
        );
    }
    write(
        tmp.path(),
        "src/main.c",
        b"#include \"util.h\"\nint run(void) { return twice(3); }\n",
    );
    let targets = callee_files(tmp.path(), "run");
    assert_eq!(targets.len(), 1, "{targets:?}");
    assert_ne!(targets[0].1, "high", "{targets:?}");
}

#[test]
fn c_suffix_include_between_equally_near_roots_is_uncertain() {
    // `a/util.h` and `b/util.h` are both one directory over from `src`:
    // the include could name either, so the binding is not `high`.
    let tmp = TempDir::new().unwrap();
    write(
        tmp.path(),
        "a/util.h",
        b"int twice(int x) { return x + x; }\n",
    );
    write(
        tmp.path(),
        "b/util.h",
        b"int twice(int x) { return 2 * x; }\n",
    );
    write(
        tmp.path(),
        "src/main.c",
        b"#include \"util.h\"\nint run(void) { return twice(3); }\n",
    );
    let targets = callee_files(tmp.path(), "run");
    assert_eq!(targets.len(), 1, "{targets:?}");
    assert!(targets[0].0.ends_with("a/util.h"), "{targets:?}");
    assert_ne!(targets[0].1, "high", "{targets:?}");
}

#[test]
fn c_include_root_learned_earlier_breaks_a_tie_but_never_beats_a_nearer_root() {
    // `x/a.h` exists only under `b`, so the unit has included from `b`:
    // between the equally near `a/util.h` and `b/util.h` it picks `b`'s,
    // still a guess. `plat/w.h` teaches `lib` the same way, but `c.h`
    // binds to `src/inc/c.h`, nearer than `lib/c.h`: cgg evaluates no
    // `#if`, so a root learned from a conditional include must not steer
    // the rest of the unit.
    let tmp = TempDir::new().unwrap();
    write(tmp.path(), "b/x/a.h", b"int one(void) { return 1; }\n");
    write(
        tmp.path(),
        "a/util.h",
        b"int twice(int x) { return x + x; }\n",
    );
    write(
        tmp.path(),
        "b/util.h",
        b"int twice(int x) { return 2 * x; }\n",
    );
    write(tmp.path(), "lib/plat/w.h", b"int w(void) { return 3; }\n");
    write(tmp.path(), "lib/c.h", b"int c(void) { return 4; }\n");
    write(tmp.path(), "src/inc/c.h", b"int c(void) { return 5; }\n");
    write(
        tmp.path(),
        "src/main.c",
        b"#include \"x/a.h\"\n#include \"util.h\"\n#include \"plat/w.h\"\n#include \"c.h\"\n\
          int run(void) { return one() + twice(2) + w() + c(); }\n",
    );
    let targets = callee_files(tmp.path(), "run");
    let find = |file: &str| targets.iter().find(|(path, _)| path.ends_with(file));
    assert!(find("b/x/a.h").is_some(), "{targets:?}");
    assert!(find("lib/plat/w.h").is_some(), "{targets:?}");
    let util = find("b/util.h").unwrap_or_else(|| panic!("{targets:?}"));
    assert_ne!(util.1, "high", "{targets:?}");
    assert!(find("src/inc/c.h").is_some(), "{targets:?}");
    assert_eq!(targets.len(), 4, "{targets:?}");
}

#[test]
fn rust_std_enum_variant_binding_is_typed_as_its_std_payload() {
    // `prefix` is a `std::path::PrefixComponent` and `e` a hash-map
    // `OccupiedEntry`: `prefix.kind()` and `e.touch(..)` are not guesses
    // among the project's methods of those names. `mut`, `ref` and the
    // bare form all bind; `touch` is absent from the Rust stdlib list, so
    // the control `untyped` call (no receiver type) does fan out and the
    // assertion below cannot pass vacuously.
    let tmp = TempDir::new().unwrap();
    write(
        tmp.path(),
        "src/lib.rs",
        b"use std::collections::hash_map::{Entry, HashMap};\n\
          use std::path::{self, Path};\n\
          pub struct Node;\n\
          impl Node { pub fn kind(&self) -> u8 { 1 } pub fn touch(&self, v: u8) {} }\n\
          pub struct Other;\n\
          impl Other { pub fn kind(&self) -> u8 { 2 } pub fn touch(&self, v: u8) {} }\n\
          pub fn walk(p: &Path) {\n\
              for c in p.components() {\n\
                  match c {\n\
                      path::Component::Prefix(prefix) => { prefix.kind(); }\n\
                      path::Component::CurDir => {}\n\
                      _ => {}\n\
                  }\n\
              }\n\
          }\n\
          // The `ref` and `mut` forms the unwrapping must see through.\n\
          pub fn by_ref(c: path::Component) {\n\
              match c { path::Component::Normal(ref n) => { n.kind(); } _ => {} }\n\
          }\n\
          pub fn by_mut(mut c: path::Component) {\n\
              match c { path::Component::Normal(ref mut n) => { n.kind(); } _ => {} }\n\
          }\n\
          pub fn put(m: &mut HashMap<u8, u8>) {\n\
              if let Entry::Occupied(mut e) = m.entry(1) { e.touch(2); }\n\
          }\n\
          pub fn untyped(o) { o.kind(); }\n",
    );
    for caller in ["walk", "by_ref", "by_mut", "put"] {
        let targets = callee_files(tmp.path(), caller);
        assert!(targets.is_empty(), "{caller}: {targets:?}");
    }
    let control = callee_files(tmp.path(), "untyped");
    assert_eq!(control.len(), 2, "control must fan out: {control:?}");
}

const RUST_LEXICAL_PROJECT: &[u8] =
    b"pub mod proj {\n    pub enum Component { Prefix(Thing) }\n    \
    pub struct Thing;\n    impl Thing { pub fn kind(&self) -> u8 { 1 } }\n";
const RUST_LEXICAL_MOD_END: &[u8] = b"}\n";

#[test]
fn rust_lexical_import_shadow_does_not_misclassify_a_project_enum() {
    // Two imports for one head: the module-wide project one and a local
    // std one. They disagree at the match, so the guard types nothing and
    // the name fan-out stays; the sibling-scope case is the next test.
    let tmp = TempDir::new().unwrap();
    write(
        tmp.path(),
        "src/proj.rs",
        b"pub enum Component { Prefix(Thing) }\npub struct Thing;\n\
          impl Thing { pub fn kind(&self) -> u8 { 1 } }\n",
    );
    write(
        tmp.path(),
        "src/lib.rs",
        b"mod proj;\nuse proj::Component;\n\
          pub fn a() {\n    use std::path::Component;\n    let _c: Component;\n}\n\
          pub fn b(c: Component) -> u8 {\n    match c { Component::Prefix(p) => p.kind() }\n}\n",
    );
    let targets = callee_files(tmp.path(), "b");
    assert!(
        targets.iter().any(|(p, _)| p.ends_with("src/proj.rs")),
        "{targets:?}"
    );
}

#[test]
fn rust_local_std_import_does_not_retype_a_sibling_functions_project_enum() {
    // Regression: a `use` inside `a` typed the module's own `Component`
    // in `b` as `std::path::PrefixComponent`, so `p.kind()` was refused
    // and the edge disappeared. The import is visible only in `a`.
    let tmp = TempDir::new().unwrap();
    let mut src = RUST_LEXICAL_PROJECT.to_vec();
    src.extend_from_slice(
        b"    pub fn a() {\n        use std::path::Component;\n        let _c: Component;\n    }\n\
          pub fn b(c: Component) -> u8 {\n        match c { Component::Prefix(p) => p.kind() }\n    }\n",
    );
    src.extend_from_slice(RUST_LEXICAL_MOD_END);
    write(tmp.path(), "src/proj.rs", &src);
    let targets = callee_files(tmp.path(), "b");
    assert!(
        targets.iter().any(|(p, _)| p.ends_with("src/proj.rs")),
        "{targets:?}"
    );
}

#[test]
fn rust_nested_block_std_import_does_not_outlive_its_block() {
    // The same leak, one level in: the import is in a nested block, the
    // match is after that block in the same function. The module's
    // `Component` is the one in scope there.
    let tmp = TempDir::new().unwrap();
    let mut src = RUST_LEXICAL_PROJECT.to_vec();
    src.extend_from_slice(
        b"    pub fn a(c: Component) -> u8 {\n        {\n            use std::path::Component;\n            \
          let _c: Component;\n        }\n        match c { Component::Prefix(p) => p.kind() }\n    }\n",
    );
    src.extend_from_slice(RUST_LEXICAL_MOD_END);
    write(tmp.path(), "src/proj.rs", &src);
    let targets = callee_files(tmp.path(), "a");
    assert!(
        targets.iter().any(|(p, _)| p.ends_with("src/proj.rs")),
        "{targets:?}"
    );
}

#[test]
fn rust_std_variant_binding_does_not_type_another_functions_name() {
    // `p` from a std `Component::Prefix(p)` arm in `a` is a
    // `PrefixComponent` only in `a`. `b`'s `p` comes from the project's
    // own enum and has no `let`: the file-wide reading of `p` must not
    // retype it, or `p.kind()` is refused and the edge is lost.
    let tmp = TempDir::new().unwrap();
    write(
        tmp.path(),
        "src/lib.rs",
        b"use std::path::Path;\n\
          pub enum Shape { Prefix(Thing) }\n\
          pub struct Thing;\n\
          impl Thing { pub fn kind(&self) -> u8 { 1 } }\n\
          pub fn a(path: &Path) {\n\
              for c in path.components() {\n\
                  if let std::path::Component::Prefix(p) = c { p.kind(); }\n\
              }\n\
          }\n\
          pub fn b(s: Shape) -> u8 {\n\
              match s { Shape::Prefix(p) => p.kind() }\n\
          }\n",
    );
    assert!(callee_files(tmp.path(), "a").is_empty());
    let targets = callee_files(tmp.path(), "b");
    assert_eq!(targets.len(), 1, "{targets:?}");
}

#[test]
fn angle_include_follows_an_in_tree_header_but_not_a_vendored_libc() {
    // `#include <helper_cuda.h>` with `-I Common` names a header in the
    // tree; the call binds to it. `<stdio.h>` is the toolchain's even
    // when the tree vendors a copy, so `printf` must not bind there.
    let tmp = TempDir::new().unwrap();
    write(
        tmp.path(),
        "Common/helper_cuda.h",
        b"static inline int checkErrors(int e) { return e; }\n",
    );
    write(
        tmp.path(),
        "vendor/libc/stdio.h",
        b"int printf(const char *f) { return 0; }\n",
    );
    write(
        tmp.path(),
        "samples/main.c",
        b"#include <stdio.h>\n#include <helper_cuda.h>\nint run(void) { printf(\"x\"); return checkErrors(1); }\n",
    );
    let out = tmp.path().join("g.json");
    cgg()
        .args(["-t", "json", "-o"])
        .arg(&out)
        .arg(tmp.path())
        .assert()
        .success();
    let g: serde_json::Value =
        serde_json::from_str(&fs::read_to_string(&out).unwrap()).unwrap();
    let targets: Vec<&str> = g["edges"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|e| g["callables"][e["src"].as_str().unwrap()]["simple_name"] == "run")
        .map(|e| {
            g["callables"][e["dst"].as_str().unwrap()]["simple_name"]
                .as_str()
                .unwrap()
        })
        .collect();
    assert_eq!(targets, vec!["checkErrors"], "{targets:?}");
}

/// Edges out of `src_qn` (by destination qualified name) and the
/// external-bucket records of the run, from `-t json -o` and its audit.
fn edges_and_external(dir: &Path, src_qn: &str) -> (Vec<String>, Vec<(String, String)>) {
    let out = dir.join("g.json");
    cgg()
        .args(["-t", "json", "-o"])
        .arg(&out)
        .arg(dir)
        .assert()
        .success();
    let g: serde_json::Value =
        serde_json::from_str(&fs::read_to_string(&out).unwrap()).unwrap();
    let qn = |id: &serde_json::Value| {
        g["callables"][id.as_str().unwrap()]["qualified_name"]
            .as_str()
            .unwrap()
            .to_string()
    };
    let mut dsts: Vec<String> = g["edges"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|e| qn(&e["src"]) == src_qn)
        .map(|e| qn(&e["dst"]))
        .collect();
    dsts.sort();
    let audit: serde_json::Value =
        serde_json::from_str(&fs::read_to_string(dir.join("g.json.audit.json")).unwrap())
            .unwrap();
    let mut ext = Vec::new();
    for ev in audit.as_array().unwrap() {
        for u in ev["external_calls"].as_array().into_iter().flatten() {
            if u["reason"]["stage"] == "external-module" {
                ext.push((
                    u["name"].as_str().unwrap().to_string(),
                    u["reason"]["detail"]["module"]
                        .as_str()
                        .unwrap()
                        .to_string(),
                ));
            }
        }
        assert!(
            ev["unresolved_calls"]
                .as_array()
                .into_iter()
                .flatten()
                .all(|u| u["reason"]["stage"] != "external-module"),
            "an external-module site is filed as external, never unresolved"
        );
    }
    ext.sort();
    (dsts, ext)
}

/// FINDINGS A1, end to end: a Go import outside the tree's `go.mod`
/// module is a dependency — `uuid.NewString()` must not bind to a
/// workspace `IDs.NewString` — while a same-module package resolves.
#[test]
fn go_call_into_a_module_outside_go_mod_is_external() {
    let tmp = TempDir::new().unwrap();
    write(tmp.path(), "go.mod", b"module example.com/app\n\ngo 1.21\n");
    write(
        tmp.path(),
        "util/util.go",
        b"package util\n\ntype IDs struct{}\n\nfunc (i IDs) NewString() string { return \"\" }\n",
    );
    write(
        tmp.path(),
        "jobs/jobs.go",
        b"package jobs\n\nfunc Spawn() int { return 1 }\n",
    );
    write(
        tmp.path(),
        "main.go",
        b"package main\n\nimport (\n\t\"example.com/app/jobs\"\n\t\"github.com/google/uuid\"\n)\n\n\
          func Run() string {\n\tjobs.Spawn()\n\treturn uuid.NewString()\n}\n",
    );
    let (dsts, ext) = edges_and_external(tmp.path(), "main.Run");
    assert_eq!(dsts, vec!["jobs.Spawn".to_string()]);
    assert_eq!(
        ext,
        vec![(
            "NewString".to_string(),
            "github.com/google/uuid".to_string()
        )]
    );
}

/// A dependency `go mod vendor` copied into the tree has no `go.mod` of
/// its own. When the run walks `vendor/` (`--allow-dir vendor`), an
/// import of it binds to the vendored package; when it does not, the
/// call stays the dependency's.
#[test]
fn go_call_into_a_walked_vendored_module_binds() {
    let tmp = TempDir::new().unwrap();
    write(
        tmp.path(),
        "go.mod",
        b"module example.com/app\n\ngo 1.21\n\nrequire github.com/google/uuid v1.6.0\n",
    );
    write(
        tmp.path(),
        "vendor/modules.txt",
        b"# github.com/google/uuid v1.6.0\n## explicit\ngithub.com/google/uuid\n",
    );
    write(
        tmp.path(),
        "vendor/github.com/google/uuid/uuid.go",
        b"package uuid\n\nfunc NewString() string { return inner() }\n\nfunc inner() string { return \"\" }\n",
    );
    write(
        tmp.path(),
        "main.go",
        b"package main\n\nimport \"github.com/google/uuid\"\n\nfunc Run() string { return uuid.NewString() }\n",
    );
    let run = |allow: bool| {
        let out = tmp.path().join(if allow { "a.json" } else { "d.json" });
        let mut cmd = cgg();
        cmd.args(["-t", "json", "-o"]).arg(&out);
        if allow {
            cmd.args(["--allow-dir", "vendor"]);
        }
        cmd.arg(tmp.path()).assert().success();
        let g: serde_json::Value =
            serde_json::from_str(&fs::read_to_string(&out).unwrap()).unwrap();
        let qn = |id: &serde_json::Value| {
            g["callables"][id.as_str().unwrap()]["qualified_name"]
                .as_str()
                .unwrap_or_default()
                .to_string()
        };
        let mut edges: Vec<(String, String)> = g["edges"]
            .as_array()
            .unwrap()
            .iter()
            .map(|e| (qn(&e["src"]), qn(&e["dst"])))
            .collect();
        edges.sort();
        edges
    };
    assert_eq!(
        run(true),
        vec![
            ("main.Run".to_string(), "uuid.NewString".to_string()),
            ("uuid.NewString".to_string(), "uuid.inner".to_string()),
        ]
    );
    assert!(
        run(false).is_empty(),
        "vendor/ not walked: nothing to bind to"
    );
}

/// FINDINGS A1, end to end: an npm dependency's default export is not a
/// workspace function of the same name; a monorepo package (named by a
/// `package.json` in the tree) still is the workspace's.
#[test]
fn js_dependency_call_is_external_but_a_workspace_package_resolves() {
    let tmp = TempDir::new().unwrap();
    write(
        tmp.path(),
        "packages/net/package.json",
        b"{\"name\": \"@acme/net\", \"version\": \"1.0.0\"}",
    );
    write(
        tmp.path(),
        "packages/net/index.js",
        b"export function fetchAll(u) { return u; }\n",
    );
    write(
        tmp.path(),
        "app/util.js",
        b"export function post(u) { return u; }\n",
    );
    write(
        tmp.path(),
        "app/main.js",
        b"import axios from 'axios';\nimport net from '@acme/net';\n\
          export function run() {\n  axios.post('/u');\n  net.fetchAll('/v');\n}\n",
    );
    let (dsts, ext) = edges_and_external(tmp.path(), "run");
    assert_eq!(dsts, vec!["fetchAll".to_string()]);
    assert_eq!(ext, vec![("post".to_string(), "axios".to_string())]);
}

/// FINDINGS A2, end to end: a generic parameter is typed as the generic,
/// never as one of its type arguments. `Map<String, Handler> h` typed `h`
/// as `Handler` (the piece after the comma) and `h.get()` bound to
/// `Handler.get` at high; `Repo<String, Integer> r` typed `r` as `Integer`.
#[test]
fn a_generic_parameter_is_never_typed_as_its_type_argument() {
    let tmp = TempDir::new().unwrap();
    write(
        tmp.path(),
        "p/A.java",
        concat!(
            "package p;\nimport java.util.Map;\n",
            "class Handler { Object get(String k) { return null; } }\n",
            "class Repo<K, V> { int quux() { return 1; } }\n",
            "class Other { int quux() { return 2; } }\n",
            "public class A {\n    void lookup(Map<String, Handler> h) { h.get(\"a\"); }\n",
            "    void typed(Repo<String, Integer> r) { r.quux(); }\n}\n",
        )
        .as_bytes(),
    );
    let (lookup, _) = edges_and_external(tmp.path(), "p.A.lookup");
    assert!(lookup.is_empty(), "Map.get is not Handler.get: {lookup:?}");
    let (typed, _) = edges_and_external(tmp.path(), "p.A.typed");
    assert_eq!(typed, vec!["p.Repo.quux"]);
}

/// FINDINGS A7, end to end: a receiver chain wrapped over several lines
/// resolves exactly like the one-line form — through the self-field type,
/// not by duck typing onto every same-named method.
#[test]
fn a_wrapped_python_self_chain_keeps_its_field_type() {
    let tmp = TempDir::new().unwrap();
    write(
        tmp.path(),
        "a.py",
        concat!(
            "class Repo:\n    def quux(self): return 1\n",
            "class Other:\n    def quux(self): return 2\n",
            "class A:\n    def __init__(self):\n        self.repo = Repo()\n",
            "    def multi(self):\n        (self\n            .repo\n            .quux())\n",
        )
        .as_bytes(),
    );
    let (dsts, _) = edges_and_external(tmp.path(), "a.A.multi");
    assert_eq!(dsts, vec!["a.Repo.quux"]);
}

/// FINDINGS A3, end to end: a Kotlin call with a receiver other than a
/// plain identifier is a receiver call, never a bare one. A constructed
/// receiver is its type; `super` is the base; a package-qualified call
/// and a call on a constructed dependency type are external.
#[test]
fn kotlin_receivers_are_never_read_as_bare_calls() {
    let tmp = TempDir::new().unwrap();
    write(
        tmp.path(),
        "src/Model.kt",
        concat!(
            "package com.acme.model\nopen class Base { open fun greet() { } }\n",
            "class Widget { fun paint() { } }\n",
            "object Registry {\n    fun lookup(k: String): Widget = Widget()\n}\n",
            "fun runBlocking(b: () -> Unit) { }\n",
            "class Texts { fun readText(): String = \"\" }\n",
        )
        .as_bytes(),
    );
    write(
        tmp.path(),
        "src/App.kt",
        concat!(
            "package com.acme.app\nimport com.acme.model.Base\nimport com.acme.model.Widget\n",
            "import com.acme.model.Registry\nimport java.io.File\nimport kotlinx.coroutines.delay\n",
            "class Screen : Base() {\n    fun paint() { }\n    override fun greet() {\n",
            "        super.greet()\n        Widget().paint()\n",
            "        Registry.lookup(\"b\").paint()\n",
            "        kotlinx.coroutines.runBlocking { }\n        File(\"x\").readText()\n",
            "    }\n}\n",
        )
        .as_bytes(),
    );
    let (dsts, ext) = edges_and_external(tmp.path(), "com.acme.app.Screen.greet");
    assert_eq!(
        dsts,
        vec![
            "com.acme.model.Base.greet",
            "com.acme.model.Registry.lookup",
            "com.acme.model.Widget",
            "com.acme.model.Widget.paint",
            "com.acme.model.Widget.paint",
        ],
        "no edge to Screen.paint / Screen.greet / the workspace runBlocking or readText"
    );
    assert!(
        ext.contains(&("runBlocking".into(), "kotlinx.coroutines".into())),
        "{ext:?}"
    );
    assert!(
        ext.contains(&("readText".into(), "java.io".into())),
        "{ext:?}"
    );
}

/// `super.m()` resolves through the caller's declared bases — across a
/// bodiless intermediate class — and, in a language whose plugin records
/// every class, a chain that leaves the tree is refused instead of being
/// name-matched onto unrelated workspace methods.
#[test]
fn super_resolves_through_the_declared_base_chain() {
    let tmp = TempDir::new().unwrap();
    write(
        tmp.path(),
        "App.kt",
        concat!(
            "package app\nimport android.app.Application\n",
            "class Other { fun onCreate() { } }\n",
            "class MyApp : Application() {\n    override fun onCreate() { super.onCreate() }\n}\n",
            "open class Base { open fun start() { } }\nopen class Mid : Base()\n",
            "class Leaf : Mid() {\n    override fun start() { super.start() }\n}\n",
        )
        .as_bytes(),
    );
    write(
        tmp.path(),
        "net.py",
        concat!(
            "import torch.nn as nn\nclass Other:\n    def forward(self, x): return x\n",
            "class Net(nn.Module):\n    def forward(self, x):\n        return super().forward(x)\n",
        )
        .as_bytes(),
    );
    let (my_app, _) = edges_and_external(tmp.path(), "app.MyApp.onCreate");
    assert!(my_app.is_empty(), "external base: {my_app:?}");
    let (leaf, _) = edges_and_external(tmp.path(), "app.Leaf.start");
    assert_eq!(leaf, vec!["app.Base.start"]);
    let (net, _) = edges_and_external(tmp.path(), "net.Net.forward");
    assert!(net.is_empty(), "external base: {net:?}");
}

/// Java and C# record every class, so `super.m()` / `base.M()` whose
/// chain leaves the tree is refused rather than bound by name onto an
/// unrelated workspace `m`; an in-tree base still binds.
#[test]
fn java_and_csharp_super_into_an_outside_base_is_refused() {
    let tmp = TempDir::new().unwrap();
    write(
        tmp.path(),
        "q/E.java",
        b"package q;\nimport org.other.*;\npublic class E extends Widget {\n    @Override public void stop() { super.stop(); }\n}\n",
    );
    write(
        tmp.path(),
        "q/B.java",
        b"package q;\npublic class B { public void stop() { } }\nclass C extends B {\n    @Override public void stop() { super.stop(); }\n}\n",
    );
    write(
        tmp.path(),
        "W.cs",
        b"namespace App {\n  class W : ExternalBase {\n    protected override void Layout() { base.Layout(); }\n  }\n  class Other { internal void Layout() { } }\n}\n",
    );
    let (e, _) = edges_and_external(tmp.path(), "q.E.stop");
    assert!(e.is_empty(), "outside base: {e:?}");
    let (c, _) = edges_and_external(tmp.path(), "q.C.stop");
    assert_eq!(c, vec!["q.B.stop"]);
    let (w, _) = edges_and_external(tmp.path(), "App.W.Layout");
    assert!(w.is_empty(), "outside base: {w:?}");
    // An anonymous subclass's `super` is its own base, not the enclosing
    // class's (`F` extends nothing).
    write(
        tmp.path(),
        "q/F.java",
        b"package q;\npublic class F {\n    void go() {\n        B b = new B() {\n            @Override public void stop() { super.stop(); }\n        };\n    }\n}\n",
    );
    let (f, _) = edges_and_external(tmp.path(), "q.F.stop");
    assert_eq!(f, vec!["q.B.stop"]);
}

/// Dead code: an override reached only by dispatch from a called base
/// declaration is live; an override of an outside contract is never in
/// the top band; an unrelated private method still is.
#[test]
fn dispatch_through_declared_bases_keeps_overrides_out_of_the_top_band() {
    let tmp = TempDir::new().unwrap();
    write(
        tmp.path(),
        "src/p/V.java",
        concat!(
            "package p;\nimport org.thirdparty.Handler;\n",
            "abstract class Validator { abstract String member(int x); }\n",
            "final class Input extends Validator { @Override String member(int x) { return \"i\"; } }\n",
            "class Ext extends Handler { @Override void handle(int c) { } }\n",
            "public class V {\n    public static void main(String[] a) { Validator v = pick(); v.member(1); }\n",
            "    private static Validator pick() { return null; }\n    private void orphan() { }\n}\n",
        )
        .as_bytes(),
    );
    let report = tmp.path().join("dead.json");
    cgg()
        .args(["--no-graph", "--dead-code", "--dead-code-format", "json"])
        .arg("--dead-code-report")
        .arg(&report)
        .arg(tmp.path())
        .assert()
        .success();
    let parsed: serde_json::Value =
        serde_json::from_str(&fs::read_to_string(&report).unwrap()).unwrap();
    let conf = |qn: &str| {
        parsed["findings"]
            .as_array()
            .unwrap()
            .iter()
            .find(|f| f["qualified_name"] == qn)
            .map(|f| f["confidence"].as_str().unwrap().to_string())
    };
    assert_eq!(conf("p.Input.member"), None, "dispatched to");
    assert_eq!(conf("p.Ext.handle").as_deref(), Some("low"));
    assert_eq!(conf("p.V.orphan").as_deref(), Some("high"));
}

/// A Kotlin extension function in scope — declared in the calling file or
/// imported by name — is what `expr.ext()` calls, whatever the receiver
/// expression; a receiver of a known type that declares the member keeps
/// the member.
#[test]
fn kotlin_extension_calls_resolve_through_their_scope() {
    let tmp = TempDir::new().unwrap();
    write(
        tmp.path(),
        "src/Ext.kt",
        concat!(
            "package com.acme.util\nfun String.shout(): String = this\n",
            "class Other { fun shout(): String = \"\" }\n",
        )
        .as_bytes(),
    );
    write(
        tmp.path(),
        "src/Use.kt",
        concat!(
            "package com.acme.app\nimport com.acme.util.shout\n",
            "class Box { fun firstUpper(): String = \"\" }\n",
            "class UseIt {\n    private fun List<String>.firstUpper(): String = \"\"\n",
            "    fun go(items: List<String>, b: Box) {\n",
            "        items.map { it }.firstUpper()\n",
            "        items.first().shout()\n",
            "        b.firstUpper()\n",
            "    }\n}\n",
        )
        .as_bytes(),
    );
    let (dsts, _) = edges_and_external(tmp.path(), "com.acme.app.UseIt.go");
    assert_eq!(
        dsts,
        vec![
            "com.acme.app.Box.firstUpper",
            "com.acme.app.UseIt.firstUpper",
            "com.acme.util.shout",
        ],
        "the import is the extension, not Other.shout; b.firstUpper() is Box's member"
    );
}

/// Duck typing offers a Kotlin extension function only where Kotlin can
/// see it: same file, imported by name, or top-level in the caller's
/// package or a `*`-imported one. `assertThat(x).isEqualTo(y)` (AssertJ)
/// is not a workspace `List<Int>.isEqualTo` from a package never imported.
#[test]
fn kotlin_duck_typing_offers_only_extensions_in_scope() {
    let tmp = TempDir::new().unwrap();
    write(
        tmp.path(),
        "src/Utils.kt",
        concat!(
            "package com.acme.utils\nfun List<Int>.isEqualTo(x: Int): Boolean = true\n",
            "fun String.shout(): String = this\n",
        )
        .as_bytes(),
    );
    write(
        tmp.path(),
        "src/NotImported.kt",
        concat!(
            "package com.acme.reader\nimport org.assertj.core.api.Assertions.assertThat\n",
            "fun check() { assertThat(1).isEqualTo(1) }\n",
        )
        .as_bytes(),
    );
    write(
        tmp.path(),
        "src/StarImported.kt",
        concat!(
            "package com.acme.app\nimport com.acme.utils.*\n",
            "fun go(xs: List<String>) { xs.first().shout() }\n",
        )
        .as_bytes(),
    );
    // A top-level function that is not an extension is never reached
    // through a receiver; a member of the same name still may be.
    write(
        tmp.path(),
        "src/Free.kt",
        concat!(
            "package com.acme.dates
private fun zork(a: Int, b: Int) { }
",
            "class Tracker { fun zork(x: Int) { } }
fun make() = listOf(1)
",
            "fun use() { val l = make(); l.zork(1) }
",
        )
        .as_bytes(),
    );
    let (check, _) = edges_and_external(tmp.path(), "com.acme.reader.check");
    assert!(check.is_empty(), "out of scope: {check:?}");
    let (go, _) = edges_and_external(tmp.path(), "com.acme.app.go");
    assert_eq!(go, vec!["com.acme.utils.shout"]);
    let (used, _) = edges_and_external(tmp.path(), "com.acme.dates.use");
    assert_eq!(
        used,
        vec!["com.acme.dates.Tracker.zork", "com.acme.dates.make"]
    );
}

/// A bare call to a member the calling class inherits beats an import of
/// the same name from a dependency (Kotlin/Java resolve members first), and
/// it is that member — not every other callable sharing the name. Kotlin
/// records a superclass written as a constructor call (`: BaseUnitTest()`).
#[test]
fn a_bare_call_to_an_inherited_member_is_that_member() {
    let tmp = TempDir::new().unwrap();
    write(
        tmp.path(),
        "src/Base.kt",
        b"package org.acme\nopen class BaseUnitTest { protected fun test(block: () -> Unit) { block() } }\n",
    );
    write(
        tmp.path(),
        "src/Other.kt",
        b"package org.acme.other\nfun test(x: Int) { }\n",
    );
    write(
        tmp.path(),
        "src/MyTest.kt",
        concat!(
            "package org.acme.t\nimport app.cash.turbine.test\nimport org.acme.BaseUnitTest\n",
            "class MyTest : BaseUnitTest() {\n    fun check() { test { } }\n}\n",
        )
        .as_bytes(),
    );
    let (dsts, _) = edges_and_external(tmp.path(), "org.acme.t.MyTest.check");
    assert_eq!(dsts, vec!["org.acme.BaseUnitTest.test"]);
}

/// A Kotlin extension declared in a companion object is imported through
/// it (`HttpUrl.Companion.toHttpUrl`) and resolves to the extension.
#[test]
fn a_companion_imported_kotlin_extension_resolves() {
    let tmp = TempDir::new().unwrap();
    write(
        tmp.path(),
        "src/HttpUrl.kt",
        b"package okhttp3\nclass HttpUrl {\n    companion object {\n        fun String.toHttpUrl(): HttpUrl = HttpUrl()\n    }\n}\n",
    );
    write(
        tmp.path(),
        "src/Use.kt",
        b"package app\nimport okhttp3.HttpUrl.Companion.toHttpUrl\nfun go() { \"https://x\".toHttpUrl() }\n",
    );
    let (dsts, _) = edges_and_external(tmp.path(), "app.go");
    assert_eq!(dsts, vec!["okhttp3.HttpUrl.toHttpUrl"]);
}

/// FINDINGS C2: a receiver written as a parenthesised value, a cast or a
/// construction resolves exactly as its bare, typed form does — to the
/// type's own member, never by name to a same-named decoy. A call on what
/// a call returned (`make().m()`) stays the unresolved call it was.
#[test]
fn shaped_java_receivers_resolve_as_their_typed_form() {
    let tmp = TempDir::new().unwrap();
    write(tmp.path(), "Foo.java", b"class Foo { void m() {} }\n");
    write(tmp.path(), "Bar.java", b"class Bar { void m() {} }\n");
    write(
        tmp.path(),
        "Main.java",
        concat!(
            "class Main {\n  Object make() { return null; }\n",
            "  void run(Object o, Foo f) {\n",
            "    (f).m();\n    ((Foo) o).m();\n    new Foo().m();\n    (new Foo()).m();\n",
            "  }\n  void near(java.util.List l) { l.get(0).m(); }\n  void none() { make().m(); }\n}\n",
        )
        .as_bytes(),
    );
    let (dsts, _) = edges_and_external(tmp.path(), "Main.run");
    assert_eq!(dsts, vec!["Foo.m"; 4], "no edge to the Bar.m decoy");
    // Near miss: an element of a raw list has no known type, and
    // keeps the by-name reading; an `Object` has no such method.
    let (near, _) = edges_and_external(tmp.path(), "Main.near");
    assert_eq!(near, vec!["Bar.m", "Foo.m"]);
    let (none, _) = edges_and_external(tmp.path(), "Main.none");
    assert_eq!(none, vec!["Main.make"]);
}

/// Go: a composite literal, its address and a type assertion are values
/// of the type they name, lowercase or not; an unexported type is a type,
/// never a variable to fan out over.
#[test]
fn shaped_go_receivers_name_their_type() {
    let tmp = TempDir::new().unwrap();
    write(tmp.path(), "go.mod", b"module ex\n\ngo 1.21\n");
    write(
        tmp.path(),
        "a.go",
        concat!(
            "package main\ntype server struct{ A int }\nfunc (s server) M() {}\n",
            "type other struct{}\nfunc (o other) M() {}\n",
            "func run(v interface{}) {\n\tserver{A: 1}.M()\n\t(&server{}).M()\n\tv.(server).M()\n}\n",
        )
        .as_bytes(),
    );
    let (dsts, _) = edges_and_external(tmp.path(), "main.run");
    assert_eq!(dsts, vec!["main.server.M"; 3], "never other.M");
}

/// TypeScript: a `.ts` file is parsed with the TypeScript grammar, where
/// `<Foo>o` is a type assertion — the TSX grammar read it as an unclosed
/// JSX element and lost every call after it. Casts, `new` and parentheses
/// all reach `Foo.m`.
#[test]
fn ts_type_assertions_parse_and_type_their_receiver() {
    let tmp = TempDir::new().unwrap();
    write(
        tmp.path(),
        "a.ts",
        concat!(
            "class Foo { m() {} }\nclass Bar { m() {} }\n",
            "function run(o: any, f: Foo) {\n  (<Foo>o).m();\n  (o as Foo).m();\n",
            "  new Foo().m();\n  (f).m();\n  f!.m();\n}\n",
        )
        .as_bytes(),
    );
    let (dsts, _) = edges_and_external(tmp.path(), "run");
    assert_eq!(dsts, vec!["Foo.m"; 5]);
}

/// Null-conditional calls are calls: Dart `x?.m()` and PHP `$x?->m()`
/// were never recorded at all.
#[test]
fn null_conditional_calls_are_recorded_in_dart_and_php() {
    let tmp = TempDir::new().unwrap();
    write(
        tmp.path(),
        "a.dart",
        b"class Foo { void m() {} }\nvoid run(Foo f) {\n  f?.m();\n}\n",
    );
    write(
        tmp.path(),
        "b.php",
        b"<?php\nclass Baz { public function n() {} }\nfunction go(Baz $b) {\n    $b?->n();\n}\n",
    );
    let (dart, _) = edges_and_external(tmp.path(), "run");
    assert_eq!(dart, vec!["Foo::m"]);
    let (php, _) = edges_and_external(tmp.path(), "go");
    assert_eq!(php, vec!["Baz::n"]);
}

/// Solidity `using L for T;`: a call on a value typed `T` that `T` does
/// not declare is library `L`'s function — not a same-named function of
/// another library, and not lost because the receiver is typed.
#[test]
fn solidity_using_for_reaches_the_library_on_a_typed_receiver() {
    let tmp = TempDir::new().unwrap();
    write(
        tmp.path(),
        "Lib.sol",
        concat!(
            "pragma solidity ^0.8.0;\nstruct Pos { uint x; }\n",
            "library PosLib { function shift(Pos memory p, uint d) internal pure returns (uint) { return p.x + d; } }\n",
            "library Other { function shift(uint a, uint d) internal pure returns (uint) { return a + d; } }\n",
        )
        .as_bytes(),
    );
    write(
        tmp.path(),
        "Main.sol",
        concat!(
            "pragma solidity ^0.8.0;\nimport \"./Lib.sol\";\n",
            "contract Main {\n    using PosLib for Pos;\n",
            "    function run(Pos memory p) public pure returns (uint) { return p.shift(1); }\n}\n",
        )
        .as_bytes(),
    );
    let (dsts, _) = edges_and_external(tmp.path(), "Main.run");
    assert_eq!(dsts, vec!["PosLib.shift"]);
}

/// Scala: `math.ceil(x)` is `scala.math.ceil` — every file sees the
/// `scala` package's members without an import — and is never bound by
/// name to a workspace `ceil`; an imported dependency's object is
/// refused the same way. A member `val` of that name (`io`) or a
/// parameter (`math`) is a value, and keeps its reading.
#[test]
fn scala_calls_through_standard_and_dependency_packages_are_external() {
    let tmp = TempDir::new().unwrap();
    write(
        tmp.path(),
        "B.scala",
        b"package app.util\nclass Helper { def ceil(x: Double): Double = x; def escapeJava(s: String) = s }\n",
    );
    write(
        tmp.path(),
        "A.scala",
        concat!(
            "package app.core\nimport org.apache.commons.text.StringEscapeUtils\n",
            "import app.util.Helper\n",
            "class A {\n  val io = new Helper\n",
            "  def run(h: Helper): Unit = {\n    math.ceil(1.0)\n    StringEscapeUtils.escapeJava(\"x\")\n",
            "    io.ceil(2.0)\n  }\n",
            "  def param(math: Helper): Unit = { math.ceil(3.0) }\n}\n",
        )
        .as_bytes(),
    );
    let (dsts, ext) = edges_and_external(tmp.path(), "A::run");
    assert_eq!(
        dsts,
        vec!["Helper::ceil"],
        "only the member val's call binds"
    );
    let mut ext = ext;
    ext.sort();
    assert_eq!(
        ext,
        vec![
            ("ceil".to_string(), "scala.math".to_string()),
            (
                "escapeJava".to_string(),
                "org.apache.commons.text".to_string()
            ),
        ]
    );
    let (param, _) = edges_and_external(tmp.path(), "A::param");
    assert_eq!(
        param,
        vec!["Helper::ceil"],
        "a parameter named math is a value"
    );
}

/// Ruby `Foo.new.m` and C++ `Foo{}.m()` / `(*p).m()`: constructions and
/// dereferences are instances of their type.
#[test]
fn ruby_and_cpp_construction_receivers_name_their_type() {
    let tmp = TempDir::new().unwrap();
    write(
        tmp.path(),
        "a.rb",
        b"class Foo\n  def m; end\nend\nclass Bar\n  def m; end\nend\nclass Main\n  def run\n    Foo.new.m\n  end\nend\n",
    );
    write(
        tmp.path(),
        "a.cpp",
        concat!(
            "struct Qux { void k() {} };\nstruct Quz { void k() {} };\n",
            "void go(Qux* p, void* o) {\n  Qux{}.k();\n  (*p).k();\n  static_cast<Qux*>(o)->k();\n}\n",
        )
        .as_bytes(),
    );
    let (rb, _) = edges_and_external(tmp.path(), "Main::run");
    assert_eq!(rb, vec!["Foo::m"]);
    let (cpp, _) = edges_and_external(tmp.path(), "go");
    assert_eq!(cpp, vec!["Qux::k"; 3]);
}

/// A class the calling file declares is what a receiver of that name
/// means there: `TestScript().as_form()` in a test that declares its own
/// `TestScript(Script)` reaches the inherited `Script.as_form`, never the
/// `as_form` of another test file's same-named class.
#[test]
fn a_receiver_type_the_file_declares_is_that_files_class() {
    let tmp = TempDir::new().unwrap();
    write(
        tmp.path(),
        "scripts.py",
        b"class Script:\n    def as_form(self):\n        pass\n",
    );
    write(
        tmp.path(),
        "test_a.py",
        concat!(
            "from scripts import Script\n",
            "def test_a():\n    class TestScript(Script):\n        def as_form(self):\n            pass\n",
            "    TestScript().as_form()\n",
        )
        .as_bytes(),
    );
    write(
        tmp.path(),
        "test_b.py",
        concat!(
            "from scripts import Script\n",
            "def test_b():\n    class TestScript(Script):\n        pass\n",
            "    TestScript().as_form()\n",
        )
        .as_bytes(),
    );
    let (b, _) = edges_and_external(tmp.path(), "test_b.test_b");
    assert_eq!(b, vec!["scripts.Script.as_form"]);
    let (a, _) = edges_and_external(tmp.path(), "test_a.test_a");
    assert_eq!(a, vec!["test_a.test_a.TestScript.as_form"]);
}

/// Scala: an import that starts at a value (`import spark.implicits._`)
/// does not make `spark` a package root, so `spark.sparkContext.f()` is
/// not refused as a call into a package `spark`.
#[test]
fn a_scala_import_from_a_value_is_not_a_package_root() {
    let tmp = TempDir::new().unwrap();
    write(
        tmp.path(),
        "A.scala",
        concat!(
            "package org.acme.bench\nobject Misc extends Base {\n  import spark.implicits._\n",
            "  def f(): Unit = {\n    spark.sparkContext.parallelize(Seq(1))\n  }\n}\n",
        )
        .as_bytes(),
    );
    write(
        tmp.path(),
        "B.scala",
        b"package org.acme.ctx\nclass Ctx { def parallelize(x: Int) = x }\n",
    );
    let (dsts, ext) = edges_and_external(tmp.path(), "Misc::f");
    assert_eq!(dsts, vec!["Ctx::parallelize"]);
    assert!(ext.is_empty(), "{ext:?}");
}

/// Every edge of `dir`'s default graph as `(caller, callee, confidence)`,
/// by qualified name, read from the JSON output.
fn edge_confidences(dir: &Path) -> Vec<(String, String, String)> {
    let out = dir.join("g.json");
    cgg()
        .args(["-t", "json", "-o"])
        .arg(&out)
        .arg(dir)
        .assert()
        .success();
    let g: serde_json::Value =
        serde_json::from_str(&fs::read_to_string(&out).unwrap()).unwrap();
    let qn = |id: &serde_json::Value| -> String {
        g["callables"][id.as_str().unwrap()]["qualified_name"]
            .as_str()
            .unwrap()
            .to_string()
    };
    g["edges"]
        .as_array()
        .unwrap()
        .iter()
        .map(|e| {
            (
                qn(&e["src"]),
                qn(&e["dst"]),
                e["confidence"].as_str().unwrap().to_string(),
            )
        })
        .collect()
}

fn confidence_of(edges: &[(String, String, String)], src: &str, dst: &str) -> String {
    edges
        .iter()
        .find(|(s, d, _)| s == src && d == dst)
        .map(|(_, _, c)| c.clone())
        .unwrap_or_else(|| panic!("no edge {src} -> {dst} in {edges:?}"))
}

/// WS17: a Rust call through a path a `use` anchors (`use crate::util;
/// util::helper()`), or written relative to the crate (`crate::x::f`,
/// `super::x::f`), binds to the one callable carrying that qualified name:
/// structurally certain, so `high`. A method found only by name through an
/// untyped receiver stays `medium` even with a single candidate.
#[test]
fn rust_paths_anchored_by_use_or_crate_are_high_duck_stays_medium() {
    let tmp = TempDir::new().unwrap();
    write(
        tmp.path(),
        "Cargo.toml",
        b"[package]\nname = \"app\"\nversion = \"0.1.0\"\n",
    );
    write(
        tmp.path(),
        "src/lib.rs",
        b"pub mod util;\npub mod run;\npub mod thing;\n",
    );
    write(
        tmp.path(),
        "src/util.rs",
        b"pub fn helper() -> u32 { 1 }\npub fn other() -> u32 { 2 }\n",
    );
    write(
        tmp.path(),
        "src/thing.rs",
        b"pub struct Thing;\nimpl Thing {\n    pub fn only_here(&self) -> u32 { 3 }\n}\n",
    );
    write(
        tmp.path(),
        "src/run.rs",
        b"use crate::util;\n\
          pub fn go() -> u32 { util::helper() }\n\
          pub fn abs() -> u32 { crate::util::other() }\n\
          pub fn duck(xs: &[u8]) {\n    for x in xs {\n        x.only_here();\n    }\n}\n",
    );
    let edges = edge_confidences(tmp.path());
    assert_eq!(
        confidence_of(&edges, "app::run::go", "app::util::helper"),
        "high"
    );
    assert_eq!(
        confidence_of(&edges, "app::run::abs", "app::util::other"),
        "high"
    );
    assert_eq!(
        confidence_of(&edges, "app::run::duck", "app::thing::Thing::only_here"),
        "medium",
        "a by-name match through an untyped receiver is a guess"
    );
}

/// WS17: a Java receiver typed by a declared parameter, its type imported
/// by name, binds to that class's method at `high`. The same call through
/// a variable the calling method never declares — typed only because
/// another method of the file declares a local of that name — stays
/// `medium`: the type is a file-wide guess, not a declaration in scope.
#[test]
fn java_declared_receiver_through_import_is_high_file_wide_guess_is_medium() {
    let tmp = TempDir::new().unwrap();
    write(
        tmp.path(),
        "src/com/a/Store.java",
        b"package com.a;\npublic class Store {\n    public void save() {}\n}\n",
    );
    write(
        tmp.path(),
        "src/com/b/User.java",
        b"package com.b;\nimport com.a.Store;\npublic class User {\n\
          void put(Store s) {\n        s.save();\n    }\n\
          void make() {\n        Store cache = new Store();\n    }\n\
          void later() {\n        cache.save();\n    }\n}\n",
    );
    let edges = edge_confidences(tmp.path());
    assert_eq!(
        confidence_of(&edges, "com.b.User.put", "com.a.Store.save"),
        "high"
    );
    assert_eq!(
        confidence_of(&edges, "com.b.User.later", "com.a.Store.save"),
        "medium",
        "a receiver typed only by another method's local is a guess"
    );
}

/// WS17: an overload set the argument count cuts to one member is a known
/// callee (`high`); one it leaves two members of stays `medium`.
#[test]
fn java_overload_cut_to_one_by_arity_is_high() {
    let tmp = TempDir::new().unwrap();
    write(
        tmp.path(),
        "src/O.java",
        b"public class O {\n\
          void f(int a) {}\n    void f(int a, int b) {}\n\
          void k(int a) {}\n    void k(String s) {}\n\
          void g() {\n        f(1, 2);\n        k(1);\n    }\n}\n",
    );
    let edges = edge_confidences(tmp.path());
    let fs: Vec<&String> = edges
        .iter()
        .filter(|(s, d, _)| s == "O.g" && d == "O.f")
        .map(|(_, _, c)| c)
        .collect();
    assert_eq!(fs, vec!["high"], "{edges:?}");
    let ks: Vec<&String> = edges
        .iter()
        .filter(|(s, d, _)| s == "O.g" && d == "O.k")
        .map(|(_, _, c)| c)
        .collect();
    assert_eq!(ks, vec!["medium", "medium"], "{edges:?}");
}

/// WS17: a Python receiver whose type is imported by name from the
/// workspace binds `high`; one whose type was read off a call through an
/// outside module (`pd.Series(...)`, recorded as the bare `Series`) stays
/// `medium` even though the workspace declares a `Series` with that
/// method — the type's module is not known. An inherited method two bases
/// declare is the first's in Python's method resolution order.
#[test]
fn python_typed_receivers_are_high_only_when_the_type_is_anchored() {
    let tmp = TempDir::new().unwrap();
    write(tmp.path(), "shop/__init__.py", b"");
    write(
        tmp.path(),
        "shop/store.py",
        b"class Store:\n    def save(self):\n        return 1\n\n\
          class Series:\n    def rename_axis(self):\n        return 2\n\n\
          class A:\n    def ping(self):\n        return 3\n\n\
          class B:\n    def ping(self):\n        return 5\n\n\
          class C(A, B):\n    pass\n",
    );
    write(
        tmp.path(),
        "shop/use.py",
        b"import pandas as pd\nfrom shop.store import Store, C, Series\n\n\
          def keep(s: Store):\n    return s.save()\n\n\
          def frame():\n    x = pd.Series([1])\n    return x.rename_axis()\n\n\
          def built():\n    return pd.Series([1]).rename_axis()\n\n\
          def both(c: C):\n    return c.ping()\n",
    );
    let edges = edge_confidences(tmp.path());
    assert_eq!(
        confidence_of(&edges, "shop.use.keep", "shop.store.Store.save"),
        "high"
    );
    for (s, d, c) in &edges {
        if s == "shop.use.both" {
            assert_eq!((d.as_str(), c.as_str()), ("shop.store.A.ping", "high"));
        }
        if s == "shop.use.frame" || s == "shop.use.built" {
            assert_eq!(c, "medium", "{s} -> {d} must not be high: {edges:?}");
        }
    }
}

/// WS17: `pub use expand::{run as go_run};` in a crate root names the
/// child module `expand` (Rust 2018 uniform paths). A call through the
/// re-export (`app::go_run()`, `app::run_direct()`) reaches the function
/// it names, at `high`, instead of falling through to a by-name fan-out
/// over every same-named method in the workspace.
#[test]
fn rust_reexport_of_a_child_module_item_is_followed() {
    let tmp = TempDir::new().unwrap();
    write(
        tmp.path(),
        "app/Cargo.toml",
        b"[package]\nname = \"app\"\nversion = \"0.1.0\"\n",
    );
    write(
        tmp.path(),
        "app/src/lib.rs",
        b"pub mod expand;\npub use expand::{run as go_run, run_direct};\n",
    );
    write(
        tmp.path(),
        "app/src/expand.rs",
        b"pub fn run() -> u32 { 1 }\npub fn run_direct() -> u32 { 2 }\n",
    );
    write(
        tmp.path(),
        "other/Cargo.toml",
        b"[package]\nname = \"other\"\nversion = \"0.1.0\"\n",
    );
    write(
        tmp.path(),
        "other/src/lib.rs",
        b"pub struct Decoy;\nimpl Decoy {\n    pub fn run_direct(&self) -> u32 { 3 }\n}\n\
          pub fn call() -> u32 {\n    app::go_run() + app::run_direct()\n}\n",
    );
    let edges = edge_confidences(tmp.path());
    assert_eq!(
        confidence_of(&edges, "other::call", "app::expand::run"),
        "high"
    );
    assert_eq!(
        confidence_of(&edges, "other::call", "app::expand::run_direct"),
        "high"
    );
    assert!(
        !edges
            .iter()
            .any(|(_, d, _)| d == "other::Decoy::run_direct"),
        "the re-export, not a same-named method, is the callee: {edges:?}"
    );
}

/// WS17: `super().m()` binds `high` only through bases the calling file
/// anchors. A base imported from a dependency (`from django.test import
/// TestCase`) is not the workspace's own `TestCase`, though bases are
/// recorded by bare name and the walk finds the workspace one.
#[test]
fn python_super_through_a_dependency_base_is_not_high() {
    let tmp = TempDir::new().unwrap();
    write(tmp.path(), "app/__init__.py", b"");
    write(
        tmp.path(),
        "app/base.py",
        b"class TestCase:\n    def setUp(self):\n        return 1\n\n\
          class Base:\n    def ready(self):\n        return 2\n",
    );
    write(
        tmp.path(),
        "app/tests.py",
        b"from django.test import TestCase\nfrom app.base import Base\n\n\
          class Outside(TestCase):\n    def setUp(self):\n        super().setUp()\n\n\
          class Inside(Base):\n    def ready(self):\n        return super().ready()\n",
    );
    let edges = edge_confidences(tmp.path());
    assert_eq!(
        confidence_of(&edges, "app.tests.Inside.ready", "app.base.Base.ready"),
        "high"
    );
    for (s, d, c) in &edges {
        if s == "app.tests.Outside.setUp" {
            assert_eq!(c, "medium", "{s} -> {d}: {edges:?}");
        }
    }
}

/// WS23 gap 10: a Go method's receiver and a parameter of a same-package
/// type written bare are typed, name first, and bind to that package's
/// type at high. A same-named type of another package is not it; a `:=`
/// in an inner block or a function literal's own parameter hides the
/// parameter; an embedded field's methods are promoted.
#[test]
fn go_receivers_and_bare_parameter_types_bind_their_package_type() {
    let tmp = TempDir::new().unwrap();
    write(tmp.path(), "go.mod", b"module ex\n\ngo 1.21\n");
    write(
        tmp.path(),
        "a.go",
        concat!(
            "package main\n",
            "type Base struct{}\nfunc (b *Base) Hello() {}\n",
            "type Server struct{ *Base }\nfunc (s *Server) zip() {}\n",
            "type Third struct{}\nfunc (t *Third) zip() {}\n",
            "type Other struct{}\nfunc (o *Other) Hello() {}\n",
            "func (s *Server) Zap() { s.zip() }\n",
            "func use(q *Server) { q.zip() }\n",
            "func run(s *Server) { s.Hello() }\n",
            "func inner(s *Server) {\n\tif s := (&Third{}); s != nil {\n\t\ts.zip()\n\t}\n}\n",
            "func lit(s *Server) { _ = func(s *Third) { s.zip() } }\n",
        )
        .as_bytes(),
    );
    write(
        tmp.path(),
        "b/b.go",
        b"package b\ntype Server struct{}\nfunc (s *Server) zip() {}\nfunc local(s *Server) { s.zip() }\n",
    );
    let e = cpp_edges(tmp.path());
    let has = |src: &str, dst: &str, conf: &str| {
        e.contains(&(src.to_string(), dst.to_string(), conf.to_string()))
    };
    assert!(
        has("main.Server.Zap", "main.Server.zip@a.go", "high"),
        "{e:?}"
    );
    assert!(has("main.use", "main.Server.zip@a.go", "high"), "{e:?}");
    // Promoted through the embedded `*Base`; medium, because another
    // package also declares a `Server`, which the base chain is keyed by.
    assert!(
        e.iter()
            .any(|(s, d, _)| s == "main.run" && d == "main.Base.Hello@a.go"),
        "{e:?}"
    );
    assert!(has("b.local", "b.Server.zip@b.go", "high"), "{e:?}");
    for src in ["main.inner", "main.lit"] {
        assert!(
            !e.iter()
                .any(|(s, d, _)| s == src && d == "main.Server.zip@a.go"),
            "{src}: the hidden parameter types nothing: {e:?}"
        );
    }
    assert!(
        !e.iter()
            .any(|(s, d, _)| s.starts_with("main.") && d.ends_with("@b.go")),
        "another package's Server is never the callee: {e:?}"
    );
}

/// WS23 gap 26: a bare call's declared return type types a receiver
/// written as the call (`make().work()`) and a local assigned from it
/// (`var x = make()`), each in the function that declares it. A function
/// returning `Object`, or one whose definitions disagree, types nothing.
#[test]
fn declared_return_types_type_call_results_in_type_first_languages() {
    let tmp = TempDir::new().unwrap();
    write(
        tmp.path(),
        "A.java",
        concat!(
            "class Tool { void work() {} }\nclass Other { void work() {} }\n",
            "class F {\n  static Tool make() { return null; }\n  Other other() { return null; }\n",
            "  Object any() { return null; }\n",
            "  void a() { var x = make(); x.work(); }\n",
            "  void b() { var x = other(); x.work(); }\n",
            "  void c() { make().work(); }\n",
            "  void d() { any().work(); }\n}\n",
        )
        .as_bytes(),
    );
    write(
        tmp.path(),
        "a.cpp",
        concat!(
            "class Gear { public: void spin() {} };\nclass Cog { public: void spin() {} };\n",
            "Gear* gear() { return nullptr; }\n",
            "void e() { auto g = gear(); g->spin(); }\n",
        )
        .as_bytes(),
    );
    let e = cpp_edges(tmp.path());
    let to = |src: &str| -> Vec<String> {
        e.iter()
            .filter(|(s, d, _)| s == src && (d.contains("work") || d.contains("spin")))
            .map(|(_, d, c)| format!("{d} {c}"))
            .collect()
    };
    assert_eq!(to("F.a"), vec!["Tool.work@A.java high"]);
    assert_eq!(to("F.b"), vec!["Other.work@A.java high"]);
    assert_eq!(to("F.c"), vec!["Tool.work@A.java high"]);
    // Near miss: an `Object` has no method of the tree.
    assert!(to("F.d").is_empty());
    assert_eq!(to("e"), vec!["Gear::spin@a.cpp high"]);
}

/// WS36: a C or Objective-C function defined once per preprocessor
/// branch (`#ifdef _WIN32 … #elif … #else … #endif`, nested chains too)
/// is one callee whichever configuration is built: a call in the same
/// file binds every alternative at `medium`, or, from inside one
/// branch, that branch's alternative. Near misses stay
/// `ambiguous-in-file`: an `#ifdef` body beside an unconditional one,
/// two unconditional bodies, and two bodies in one branch.
#[test]
fn same_file_preprocessor_alternatives_bind_at_medium() {
    let src = concat!(
        "#ifdef _WIN32\nstatic int plat(void) { return 1; }\n",
        "#elif defined(__APPLE__)\nstatic int plat(void) { return 2; }\n",
        "#else\nstatic int plat(void) { return 3; }\n#endif\n",
        "#if A\nstatic void nest(void) {}\n#else\n# if B\nstatic void nest(void) {}\n",
        "# else\nstatic void nest(void) {}\n# endif\n#endif\n",
        "#ifdef X\nstatic void dup(void) {}\n#endif\nstatic void dup(void) {}\n",
        "static void twice(void) {}\nstatic void twice(void) {}\n",
        "#if Y\nstatic void same_branch(void) {}\nstatic void same_branch(void) {}\n#endif\n",
        "int main(void) { plat(); nest(); dup(); twice(); same_branch(); return 0; }\n",
        "#ifdef Q\nstatic void q(void) {}\nstatic void useq(void) { q(); }\n",
        "#else\nstatic void q(void) {}\n#endif\n",
    );
    for file in ["a.c", "a.m"] {
        let tmp = TempDir::new().unwrap();
        write(tmp.path(), file, src.as_bytes());
        let e = cpp_edges(tmp.path());
        let to = |name: &str| -> Vec<String> {
            e.iter()
                .filter(|(s, d, _)| s == "main" && d.starts_with(&format!("{name}@")))
                .map(|(_, _, c)| c.clone())
                .collect()
        };
        assert_eq!(to("plat"), vec!["medium"; 3], "{file}");
        assert_eq!(to("nest"), vec!["medium"; 3], "{file}");
        // A caller inside one branch reaches that branch's alternative.
        let useq: Vec<&(String, String, String)> =
            e.iter().filter(|(s, _, _)| s == "useq").collect();
        assert_eq!(useq.len(), 1, "{file}: {useq:?}");
        assert_eq!(useq[0].2, "medium", "{file}");
        for name in ["dup", "twice", "same_branch"] {
            assert!(to(name).is_empty(), "{file}: {name}");
        }
    }
}

/// `(dst file, dst qn, confidence, uncertain)` for every edge out of the
/// callables named `caller`, paths relative to `dir`, sorted.
fn edges_from(dir: &Path, caller: &str) -> Vec<(String, String, String, String)> {
    let out = dir.join("g.json");
    cgg()
        .args(["-t", "json", "-o"])
        .arg(&out)
        .arg(dir)
        .assert()
        .success();
    let g: serde_json::Value =
        serde_json::from_str(&fs::read_to_string(&out).unwrap()).unwrap();
    let c = g["callables"].as_object().unwrap();
    let mut v: Vec<(String, String, String, String)> = g["edges"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|e| c[e["src"].as_str().unwrap()]["simple_name"] == caller)
        .map(|e| {
            let d = &c[e["dst"].as_str().unwrap()];
            let file = g["files"][d["file"].as_str().unwrap()]["path"]
                .as_str()
                .unwrap()
                .replace('\\', "/");
            let rel = Path::new(&file)
                .strip_prefix(dir)
                .map(|p| p.to_string_lossy().replace('\\', "/"))
                .unwrap_or(file);
            (
                rel,
                d["qualified_name"].as_str().unwrap().to_string(),
                e["confidence"].as_str().unwrap().to_string(),
                e["uncertain"].as_str().unwrap_or("").to_string(),
            )
        })
        .collect();
    v.sort();
    v
}

/// A header prototype merged into its body remembers which body: two files
/// beside the caller each define an overload of `app::run`, and a call
/// through the header of one reaches that overload's body, at `medium`
/// (other same-named bodies exist). A caller seeing both declarations
/// reaches both overloads the argument count allows, never the
/// `internal::run` it rules out (its default argument is written on the
/// header's prototype, not the body). Near misses: a header's declaration
/// vouches for its body beside the header, never a body of another
/// signature beside the caller; a declaration in the calling file whose
/// only text-identical body is another program's, in another directory,
/// vouches for nothing, so the body beside the caller still binds.
#[test]
fn a_merged_declaration_reaches_the_body_it_was_merged_into() {
    let tmp = TempDir::new().unwrap();
    let d = tmp.path();
    write(
        d,
        "srv/util.h",
        b"namespace app {\nnamespace internal {\nint run(int a, int b, int mode, int extra = 0);\n}\nint run(int a, int b, int extra = 0);\n}\n",
    );
    write(
        d,
        "srv/util.cc",
        b"#include \"util.h\"\nnamespace app {\nnamespace internal {\nint run(int a, int b, int mode, int extra) { return a + b + mode + extra; }\n}\nint run(int a, int b, int extra) { return internal::run(a, b, 0, extra); }\n}\n",
    );
    write(
        d,
        "srv/other_util.h",
        b"namespace app {\nint run(const char* s, int n, int extra = 0);\n}\n",
    );
    write(
        d,
        "srv/other_util.cc",
        b"#include \"other_util.h\"\nnamespace app {\nint run(const char* s, int n, int extra) { return s[0] + n + extra; }\n}\n",
    );
    write(
        d,
        "srv/warmup.cc",
        b"#include \"util.h\"\nnamespace app {\nint warm() { return run(1, 2); }\n}\n",
    );
    write(
        d,
        "srv/other_warmup.cc",
        b"#include \"other_util.h\"\nnamespace app {\nint warm_other() { return run(\"x\", 2); }\n}\n",
    );
    write(
        d,
        "srv/both.cc",
        b"#include \"util.h\"\n#include \"other_util.h\"\nnamespace app {\nint warm_both() { return run(\"x\", 2); }\n}\n",
    );
    let s = |f: &str, q: &str, c: &str, u: &str| {
        (f.to_string(), q.to_string(), c.to_string(), u.to_string())
    };
    assert_eq!(
        edges_from(d, "warm"),
        vec![s("srv/util.cc", "app::run", "medium", "candidates")]
    );
    assert_eq!(
        edges_from(d, "warm_other"),
        vec![s("srv/other_util.cc", "app::run", "medium", "candidates")]
    );
    assert_eq!(
        edges_from(d, "warm_both"),
        vec![
            s("srv/other_util.cc", "app::run", "medium", "candidates"),
            s("srv/util.cc", "app::run", "medium", "candidates"),
        ]
    );

    // Near misses, in C.
    let tmp = TempDir::new().unwrap();
    let d = tmp.path();
    // `far/` includes the header `lib/` declares and defines beside it.
    write(d, "lib/api.h", b"int go(int x);\n");
    write(
        d,
        "lib/api.c",
        b"#include \"api.h\"\nint go(int x) { return x; }\n",
    );
    write(
        d,
        "lib/use.c",
        b"#include \"api.h\"\nint near_use(void) { return go(1); }\n",
    );
    write(d, "other/go.c", b"long go(long x) { return x + 1; }\n");
    write(
        d,
        "far/main.c",
        b"#include \"../lib/api.h\"\nint far_use(void) { return go(2); }\n",
    );
    // A body of another signature beside the caller is not what the
    // header declares.
    write(
        d,
        "far/go_local.c",
        b"long go(const char *s) { return s[0]; }\n",
    );
    assert_eq!(
        edges_from(d, "near_use"),
        vec![s("lib/api.c", "go", "medium", "candidates")]
    );
    assert_eq!(
        edges_from(d, "far_use"),
        vec![s("lib/api.c", "go", "medium", "candidates")]
    );

    // Two programs: each declares `price` in its own file, spelled with a
    // typedef in one and its body spelled `float` beside it. The other
    // program's body matches the first declaration's text exactly; it is
    // still the other program's.
    let tmp = TempDir::new().unwrap();
    let d = tmp.path();
    write(
        d,
        "p1/main.cpp",
        b"typedef float real;\nextern \"C\" void price(real &out, int n);\nint main_one() { real v; price(v, 1); return 0; }\n",
    );
    write(
        d,
        "p1/gold.cpp",
        b"typedef float real;\nextern \"C\" void price(real &out, int n) { out = n; }\n",
    );
    write(
        d,
        "p2/main.cpp",
        b"typedef float real;\nextern \"C\" void price(real &out, int n);\nint main_two() { real v; price(v, 2); return 0; }\n",
    );
    write(
        d,
        "p2/gold.cpp",
        b"extern \"C\" void price(float &out, int n) { out = n + 1; }\n",
    );
    write(
        d,
        "p3/gold.cpp",
        b"extern \"C\" void price(float &result, int n) { result = n + 2; }\n",
    );
    assert_eq!(
        edges_from(d, "main_one"),
        vec![s("p1/gold.cpp", "price", "medium", "candidates")]
    );
    let two = edges_from(d, "main_two");
    assert!(
        two.iter().all(|(f, _, _, _)| f == "p2/gold.cpp") && !two.is_empty(),
        "{two:?}"
    );
}

/// A C caller's own libc-style prototype merged into the one
/// text-identical body the tree holds, in another program's directory,
/// binds that body, never at `high`: the declaration vouches only for a
/// body beside the caller or beside itself. The same body beside the
/// caller is structurally the caller's (`high`). A C body of the name
/// beside a C++ copy is one of several in the C family's one link
/// namespace, so neither is `high` either.
#[test]
fn a_far_text_identical_body_of_a_callers_prototype_is_not_high() {
    let s = |f: &str, q: &str, c: &str, u: &str| {
        (f.to_string(), q.to_string(), c.to_string(), u.to_string())
    };
    let proto = b"void *copy_bytes(void *d, const void *s, unsigned long n);\n";
    let body =
        b"void *copy_bytes(void *d, const void *s, unsigned long n) { return d; }\n";

    // Far: the only body is in a bundled libc elsewhere.
    let tmp = TempDir::new().unwrap();
    let d = tmp.path();
    write(
        d,
        "app/main.c",
        &[
            &proto[..],
            b"int run(void) { char a[2], b[2]; copy_bytes(a, b, 2); return 0; }\n",
        ]
        .concat(),
    );
    write(d, "libs/minilibc/copy_bytes.c", body);
    assert_eq!(
        edges_from(d, "run"),
        vec![s(
            "libs/minilibc/copy_bytes.c",
            "copy_bytes",
            "medium",
            "name-only"
        )]
    );

    // Near: the body sits beside the caller.
    let tmp = TempDir::new().unwrap();
    let d = tmp.path();
    write(
        d,
        "app/main.c",
        &[
            &proto[..],
            b"int run(void) { char a[2], b[2]; copy_bytes(a, b, 2); return 0; }\n",
        ]
        .concat(),
    );
    write(d, "app/copy_bytes.c", body);
    assert_eq!(
        edges_from(d, "run"),
        vec![s("app/copy_bytes.c", "copy_bytes", "high", "")]
    );

    // Family: a C++ body of the name (`extern "C"`) beside the C one.
    let tmp = TempDir::new().unwrap();
    let d = tmp.path();
    write(d, "inc/mem.h", proto);
    write(
        d,
        "app/main.c",
        b"#include \"../inc/mem.h\"\nint run(void) { char a[2], b[2]; copy_bytes(a, b, 2); return 0; }\n",
    );
    write(d, "app/copy_bytes.c", body);
    write(
        d,
        "app/shim.cpp",
        b"extern \"C\" void *copy_bytes(void *d, const void *s, unsigned long n) { return d; }\n",
    );
    let run = edges_from(d, "run");
    assert!(
        !run.is_empty() && run.iter().all(|(_, _, c, _)| c != "high"),
        "{run:?}"
    );

    // Header-declared C++ function with one body; a `static` C function
    // of the same name in another file is its own file's and leaves the
    // binding certain.
    let tmp = TempDir::new().unwrap();
    let d = tmp.path();
    write(
        d,
        "lib/util.h",
        b"void copy_text(const char *s, char *d);
",
    );
    write(
        d,
        "lib/util.cpp",
        b"#include \"util.h\"\nvoid copy_text(const char *s, char *d) { *d = *s; }\n",
    );
    write(
        d,
        "app/use.cpp",
        b"#include \"../lib/util.h\"\nvoid run() { char d; copy_text(\"x\", &d); }\n",
    );
    write(
        d,
        "ext/parse.c",
        b"static void copy_text(const char *s, char *d) { *d = *s; }\nvoid p(void) { char d; copy_text(\"y\", &d); }\n",
    );
    let run = edges_from(d, "run");
    assert!(
        run.len() == 1 && run[0].0.starts_with("lib/util.") && run[0].2 == "high",
        "{run:?}"
    );

    // One external body beside `static` copies of the name in sibling
    // files: the header's declaration is that body's, still certain.
    let tmp = TempDir::new().unwrap();
    let d = tmp.path();
    write(d, "src/clock.h", b"long now_ms(void);\n");
    write(d, "src/clock.c", b"long now_ms(void) { return 1; }\n");
    write(
        d,
        "src/bench.c",
        b"static long now_ms(void) { return 2; }\n",
    );
    write(d, "src/cli.c", b"static long now_ms(void) { return 3; }\n");
    write(
        d,
        "src/run.c",
        b"#include \"clock.h\"\nlong run(void) { return now_ms(); }\n",
    );
    let run = edges_from(d, "run");
    assert!(
        run.len() == 1 && run[0].0.starts_with("src/clock.") && run[0].2 == "high",
        "{run:?}"
    );
}

/// A bare C++ call names a class's method only from inside the class or
/// a class derived from it. A member another class's header declares is
/// in the include closure but not in the call's scope (the caller's
/// method comes from a base outside the tree): the edge is never
/// `high`, though the header's default arguments let the call's count
/// pick that member out. A construction names its class from anywhere,
/// a base whose name begins with a keyword (`virtualDevice`) is still
/// that base, and a class nested in another, or deriving from a type
/// alias, sees what the enclosing class's or the aliased type's chain
/// declares.
#[test]
fn a_bare_call_to_another_classs_member_is_out_of_scope() {
    let tmp = TempDir::new().unwrap();
    let d = tmp.path();
    write(
        d,
        "sensor/ina.h",
        b"class Ina {\npublic:\n  void begin(int *wire = nullptr, int addr = 0);\n};\n",
    );
    write(
        d,
        "sensor/ina.cpp",
        b"#include \"ina.h\"\nvoid Ina::begin(int *wire, int addr) {}\n",
    );
    write(
        d,
        "sensor/panel.h",
        b"class Panel {\npublic:\n  virtual void begin(int spi, int dc, int cs) {}\n};\n",
    );
    write(
        d,
        "sensor/gauge.h",
        b"#define INLINE\nclass Gauge {\npublic:\n  Gauge(int scale);\n};\nclass virtualDevice {\npublic:\n  void ack();\n};\nclass Span {\npublic:\n  INLINE Span(int *p, int n) {}\n};\n",
    );
    write(
        d,
        "sensor/gauge.cpp",
        b"#include \"gauge.h\"\nGauge::Gauge(int scale) {}\nvoid virtualDevice::ack() {}\n",
    );
    write(
        d,
        "sensor/bmm.cpp",
        b"#include \"ina.h\"\n#include \"panel.h\"\n#include \"gauge.h\"\nclass Bmm : public Driver {\npublic:\n  int init();\n};\nint Bmm::init() { begin(); return 0; }\nclass Child : public Ina {\npublic:\n  void go();\n};\nvoid Child::go() { begin(); }\nclass Fuji : public virtualDevice {\npublic:\n  void process();\n};\nvoid Fuji::process() { ack(); new Gauge(2); Span(nullptr, 2); }\n",
    );
    let init = edges_from(d, "init");
    assert_eq!(
        init,
        vec![(
            "sensor/ina.cpp".to_string(),
            "Ina::begin".to_string(),
            "medium".to_string(),
            "out-of-scope".to_string()
        )],
    );
    let process = edges_from(d, "process");
    for callee in ["virtualDevice::ack", "Gauge::Gauge", "Span::Span"] {
        assert!(
            process
                .iter()
                .any(|(_, q, _, u)| q == callee && u != "out-of-scope"),
            "{process:?}"
        );
    }
    write(
        d,
        "gen/gen.h",
        b"class Gen {\npublic:\n  static int quoted(int x);\n};\nclass FileDev {\npublic:\n  void clear();\n};\nusing DriveBase = FileDev;\n",
    );
    write(
        d,
        "gen/gen.cpp",
        b"#include \"gen.h\"\nint Gen::quoted(int x) { return x; }\nvoid FileDev::clear() {}\n",
    );
    write(
        d,
        "gen/auto.cpp",
        b"#include \"gen.h\"\nclass Auto : public Gen {\npublic:\n  void start();\n  class Job {\n  public:\n    void run();\n  };\n};\nvoid Auto::Job::run() { quoted(1); }\nclass Drive : public DriveBase {\npublic:\n  void exec();\n};\nvoid Drive::exec() { clear(); }\n",
    );
    for (caller, callee) in [("run", "Gen::quoted"), ("exec", "FileDev::clear")] {
        let got = edges_from(d, caller);
        assert!(
            got.iter()
                .any(|(_, q, _, u)| q == callee && u != "out-of-scope"),
            "{caller}: {got:?}"
        );
    }
    let go = edges_from(d, "go");
    assert!(
        go.iter()
            .any(|(f, q, _, _)| f == "sensor/ina.cpp" && q == "Ina::begin"),
        "{go:?}"
    );
    assert!(go.iter().all(|(_, _, _, u)| u != "out-of-scope"), "{go:?}");
}

/// A body whose header prototype gives a default argument takes the
/// shorter call, but a C++ `override` takes it too, through the default
/// of the in-tree virtual declaration it overrides, which it does not
/// repeat: the call's argument count does not pick between them, and
/// neither is `high`. An override of a base outside the tree keeps its
/// own parameter list, which the shorter call cannot fill.
#[test]
fn an_override_takes_its_bases_default_arguments() {
    let tmp = TempDir::new().unwrap();
    let d = tmp.path();
    write(
        d,
        "radio/radio.h",
        b"struct Packet { unsigned len; };\nclass Radio {\npublic:\n  unsigned airtime(const Packet *p, bool rx = false);\n  virtual unsigned airtime(unsigned len, bool rx = false) = 0;\n};\n",
    );
    write(
        d,
        "radio/radio.cpp",
        b"#include \"radio.h\"\nunsigned Radio::airtime(const Packet *p, bool rx) { return airtime(p->len, rx); }\n",
    );
    write(
        d,
        "radio/lora.h",
        b"#include \"radio.h\"\nclass Lora : public Radio {\npublic:\n  unsigned airtime(unsigned len, bool rx) override { return len + rx; }\n};\n",
    );
    write(
        d,
        "radio/wire.h",
        b"class Wire : public TwoWire {\npublic:\n  unsigned airtime(unsigned len, bool rx) override { return len; }\n};\n",
    );
    write(
        d,
        "radio/link.cpp",
        b"#include \"radio.h\"\n#include \"lora.h\"\n#include \"wire.h\"\nclass Link : public Radio {\npublic:\n  unsigned longest();\n};\nunsigned Link::longest() { return airtime(255u); }\n",
    );
    let got = edges_from(d, "longest");
    assert!(
        got.iter()
            .any(|(f, q, _, _)| f == "radio/lora.h" && q == "Lora::airtime"),
        "{got:?}"
    );
    assert!(
        !got.iter().any(|(_, q, _, _)| q == "Wire::airtime"),
        "{got:?}"
    );
    assert!(got.iter().all(|(_, _, c, _)| c != "high"), "{got:?}");
}

/// A header whose `#ifdef` branch declares a function (merged into its
/// body in a `.c` the caller never includes) and whose `#else` branch
/// defines a function-like macro of the name: the call reaches either,
/// whichever the configuration compiles, so both bind at `medium`,
/// `preprocessor`. A macro beside an unconditional prototype is what the
/// call expands, and stays the only callee. C and Objective-C.
#[test]
fn a_merged_declarations_macro_alternative_binds_both() {
    for (body, caller) in [
        ("lib/dec.c", "tests/t1/use.c"),
        ("lib/dec.m", "tests/t1/use.m"),
    ] {
        let tmp = TempDir::new().unwrap();
        let d = tmp.path();
        write(
            d,
            "lib/dec.h",
            b"#ifndef DEC_H\n#define DEC_H\n#ifdef ENABLE_MALLOC\nvoid release(const void *fields, void *dest);\n#else\n#define release(fields, dest) (void)(fields); (void)(dest);\n#endif\nvoid drop(void *p);\n#define drop(p) free_it(p)\n#endif\n",
        );
        write(
            d,
            body,
            b"#include \"dec.h\"\n#ifdef ENABLE_MALLOC\nvoid release(const void *fields, void *dest) { (void)fields; (void)dest; }\n#endif\n",
        );
        write(d, "lib/drop.c", b"void drop(void *p) { (void)p; }\n");
        write(
            d,
            caller,
            b"#include \"../../lib/dec.h\"\nint check(void) { int a; release(0, &a); return 0; }\nint check_drop(void) { int a; drop(&a); return 0; }\n",
        );
        let s = |f: &str, q: &str, c: &str, u: &str| {
            (f.to_string(), q.to_string(), c.to_string(), u.to_string())
        };
        let mut want = vec![
            s(body, "release", "medium", "preprocessor"),
            s("lib/dec.h", "release", "medium", "preprocessor"),
        ];
        want.sort();
        assert_eq!(edges_from(d, "check"), want, "{caller}");
        let drop = edges_from(d, "check_drop");
        assert!(
            !drop.is_empty()
                && drop
                    .iter()
                    .all(|(f, q, _, _)| f == "lib/dec.h" && q == "drop"),
            "{caller}: {drop:?}"
        );
    }
}

/// WS38: Groovy shapes tree-sitter-groovy rejects — the empty string and
/// map, a closure opening with a declaration, a command with a literal or
/// named argument in a method body, safe navigation, `as` coercion, Spock
/// wildcards, `assert a.b` — no longer drop a whole class into an ERROR.
/// The grammar reads a same-length rewrite; names and lines are the
/// file's.
#[test]
fn groovy_error_shapes_keep_their_class() {
    let tmp = TempDir::new().unwrap();
    write(
        tmp.path(),
        "Spec.groovy",
        concat!(
            "package app\n\n",
            "class Helper {\n    String name() { '' }\n    def tidy(int x) { x }\n}\n\n",
            "class FeatureSpec {\n    Helper helper = new Helper()\n\n",
            "    def \"runs a build\"() {\n",
            "        given:\n        def opts = [:]\n",
            "        def items = ['a', 'b'].collect { s ->\n",
            "            def t = s.trim()\n            check(t)\n        }\n\n",
            "        when:\n        run \"build\", \"--info\"\n        exclude module: 'x'\n\n",
            "        then:\n        helper?.name() == ''\n        assert opts.empty\n",
            "        (helper as Helper).tidy(1)\n        1 * helper.tidy(_) >> ''\n",
            "        _ * helper.name()\n    }\n\n",
            "    def check(String s) { s }\n",
            "}\n",
        )
        .as_bytes(),
    );
    let out = tmp.path().join("g.json");
    cgg()
        .args(["-t", "json", "-o"])
        .arg(&out)
        .arg(tmp.path())
        .assert()
        .success();
    let g: serde_json::Value =
        serde_json::from_str(&fs::read_to_string(&out).unwrap()).unwrap();
    let c = g["callables"].as_object().unwrap();
    let mut defs: Vec<(String, u64)> = c
        .values()
        // Generated property accessors (`getHelper`) are not the
        // shapes under test.
        .filter(|v| !v["synthetic"].as_bool().unwrap_or(false))
        .map(|v| {
            (
                v["qualified_name"].as_str().unwrap().to_string(),
                v["start_line"].as_u64().unwrap(),
            )
        })
        .collect();
    defs.sort();
    assert_eq!(
        defs,
        vec![
            ("app.FeatureSpec.<instance-init>".to_string(), 9),
            ("app.FeatureSpec.check".to_string(), 31),
            ("app.FeatureSpec.runs a build".to_string(), 11),
            ("app.Helper.name".to_string(), 4),
            ("app.Helper.tidy".to_string(), 5),
        ]
    );
    let qn = |id: &serde_json::Value| {
        c[id.as_str().unwrap()]["qualified_name"].as_str().unwrap()
    };
    let edges: Vec<(String, String, u64)> = g["edges"]
        .as_array()
        .unwrap()
        .iter()
        .map(|e| {
            (
                qn(&e["src"]).to_string(),
                qn(&e["dst"]).to_string(),
                e["site_line"].as_u64().unwrap(),
            )
        })
        .collect();
    for (dst, line) in [
        ("app.FeatureSpec.check", 16),
        ("app.Helper.name", 24),
        ("app.Helper.tidy", 26),
        ("app.Helper.tidy", 27),
        ("app.Helper.name", 28),
    ] {
        assert!(
            edges
                .iter()
                .any(|(s, d, l)| s == "app.FeatureSpec.runs a build"
                    && d == dst
                    && *l == line),
            "{dst} line {line}: {edges:?}"
        );
    }
}

/// WS35: Kotlin declares a return type after the parameter list (`fun
/// make(): Tool`). A bare call's declared type types the call as a
/// receiver and a `val` assigned from it; a member of the calling class
/// is read before a top-level function, an expression body with no written
/// type is its expression's, and an extension of the name needs a receiver.
/// A type parameter (the function's or the class's) stays untyped, a
/// container and a value from outside the tree reach neither class, and a
/// local with a written type keeps that type.
#[test]
fn kotlin_declared_return_types_type_call_results() {
    let tmp = TempDir::new().unwrap();
    write(
        tmp.path(),
        "Lib.kt",
        concat!(
            "package app\n\nclass Tool { fun work() {} }\nclass Other { fun work() {} }\n",
            "fun make(): Tool = Tool()\nfun many(): List<Tool> = listOf()\n",
            "fun maybe(): Tool? = null\nfun inferred() = Other()\n",
            "fun <Item> pick(x: Item): Item = x\nfun shared(): Tool = Tool()\n",
            "fun builder(): Tool = Tool()\nclass Ext\nfun Ext.builder(): Other = Other()\n",
        )
        .as_bytes(),
    );
    write(
        tmp.path(),
        "Holder.kt",
        concat!(
            "package app\n\nclass Holder {\n    fun own(): Other = Other()\n",
            "    fun shared(): Other = Other()\n",
            "    fun h1() { own().work() }\n    fun h2() { this.own().work() }\n",
            "    fun h3() { shared().work() }\n    fun h4() { val o = own(); o.work() }\n}\n",
            "class Box<Item> {\n    fun get(): Item? = null\n    fun b1() { get().work() }\n}\n",
        )
        .as_bytes(),
    );
    write(
        tmp.path(),
        "Use.kt",
        concat!(
            "package app\n\n",
            "fun u1() { make().work() }\nfun u2() { val t = make(); t.work() }\n",
            "fun u3() { val m = maybe(); m?.work() }\nfun u4() { val i = inferred(); i.work() }\n",
            "fun u5() { many().work() }\nfun u6() { pick(1).work() }\n",
            "fun u7() { val a: Other = make(); a.work() }\n",
            "fun u8(x: Ext) { x.run { make().work() } }\nfun u9() { builder().work() }\n",
            "fun u10() {\n    val t: Other = Other()\n",
            "    val o = object { fun x() { val t = make() } }\n    t.work()\n}\n",
        )
        .as_bytes(),
    );
    write(
        tmp.path(),
        "ext/Imp.kt",
        "package other\n\nimport lib.outside.make\n\nfun i1() { make().work() }\n"
            .as_bytes(),
    );
    let e = cpp_edges(tmp.path());
    let to = |src: &str| -> Vec<String> {
        e.iter()
            .filter(|(s, d, _)| s == src && d.contains(".work"))
            .map(|(_, d, c)| format!("{d} {c}"))
            .collect()
    };
    let other = vec!["app.Other.work@Lib.kt high".to_string()];
    let tool = vec!["app.Tool.work@Lib.kt high".to_string()];
    let both = vec![
        "app.Other.work@Lib.kt medium".to_string(),
        "app.Tool.work@Lib.kt medium".to_string(),
    ];
    // `u10`: a nested function's own call-result local does not hide the
    // outer declared one once that function has ended.
    for f in [
        "app.Holder.h1",
        "app.Holder.h2",
        "app.Holder.h3",
        "app.Holder.h4",
        "app.u4",
        "app.u7",
        "app.u10",
    ] {
        assert_eq!(to(f), other, "{f}");
    }
    for f in ["app.u1", "app.u2", "app.u3", "app.u8", "app.u9"] {
        assert_eq!(to(f), tool, "{f}");
    }
    for f in ["app.Box.b1", "app.u6"] {
        assert_eq!(to(f), both, "{f}");
    }
    for f in ["app.u5", "other.i1"] {
        assert_eq!(to(f), Vec::<String>::new(), "{f}");
    }
}

/// WS23 gap 28: a JS/TS local declared from a construction or with a
/// type annotation types its receiver where that declaration is the
/// binding in scope. Another function's local of the name, an inner
/// block's own declaration, and a constructed `let` reassigned later do
/// not.
#[test]
fn ts_locals_type_their_receivers_where_they_are_in_scope() {
    let tmp = TempDir::new().unwrap();
    write(
        tmp.path(),
        "a.ts",
        concat!(
            "class Svc { run() {} }\nclass Other { run() {} }\n",
            "function a() { const x = new Svc(); x.run(); }\n",
            "function b() { const x: Other = mk(); x.run(); }\n",
            "function c() { let y = new Svc(); y = mk(); y.run(); }\n",
            "function d() { const z = new Svc(); { const z = new Other(); z.run(); } }\n",
            "function mk(): any { return null; }\n",
        )
        .as_bytes(),
    );
    let e = cpp_edges(tmp.path());
    let to = |src: &str| -> Vec<String> {
        e.iter()
            .filter(|(s, d, _)| s == src && d.contains(".run"))
            .map(|(_, d, c)| format!("{d} {c}"))
            .collect()
    };
    assert_eq!(to("a"), vec!["Svc.run@a.ts high"]);
    assert_eq!(to("b"), vec!["Other.run@a.ts high"]);
    assert_eq!(to("d"), vec!["Other.run@a.ts high"]);
    // Reassigned: the construction no longer types it.
    assert_eq!(
        to("c"),
        vec!["Other.run@a.ts medium", "Svc.run@a.ts medium"]
    );
}

/// A JS/TS module's own binding (`const redis = new Redis()` at the top
/// of the file) types its receiver inside the module's functions as a
/// function's local would: a class imported from a dependency is
/// `external-module`, never fanned out by name onto a same-named
/// function of the tree. ESM, CommonJS and TypeScript, exported or not.
#[test]
fn js_ts_module_level_construction_of_an_external_class_is_external() {
    let tmp = TempDir::new().unwrap();
    write(
        tmp.path(),
        "esm/main.js",
        b"import Redis from \"ioredis\";\nconst redis = new Redis();\nexport async function load(k) {\n  return redis.fetchAll(k);\n}\n",
    );
    write(
        tmp.path(),
        "cjs/main.js",
        b"const Redis = require(\"ioredis\");\nconst redis = new Redis();\nasync function loadCjs(k) { return redis.fetchAll(k); }\nmodule.exports = { loadCjs };\n",
    );
    write(
        tmp.path(),
        "ts/main.ts",
        b"import { Hub, makeHub } from \"fancyjs\";\nexport const hub = new Hub();\nlet later: Hub;\nexport function init() { later = makeHub(); }\nexport function go() {\n  hub.fetchAll(\"a\");\n  later.fetchAll(\"b\");\n}\n",
    );
    let util = b"export function fetchAll(x) { return x; }\nexport class Other { fetchAll(x) { return x; } }\n";
    write(tmp.path(), "util.js", util);
    write(tmp.path(), "util.ts", util);
    for src in ["load", "loadCjs", "go"] {
        let (dsts, _) = edges_and_external(tmp.path(), src);
        assert!(
            dsts.iter().all(|d| !d.contains("fetchAll")),
            "{src}: {dsts:?}"
        );
    }
    let (_, ext) = edges_and_external(tmp.path(), "go");
    let fetch: Vec<&str> = ext
        .iter()
        .filter(|(n, _)| n == "fetchAll")
        .map(|(_, m)| m.as_str())
        .collect();
    assert_eq!(fetch, vec!["fancyjs", "fancyjs", "ioredis", "ioredis"]);
}

/// The module-level reading yields to every binding of the calling
/// function: a parameter or local of the name (typed or not), and a
/// module-level `let`/`var` constructed once and assigned again anywhere
/// in the file types nothing. A module-level construction of an in-tree
/// class is a typed lookup, at the confidence a function's own `const`
/// gets; a namespace's binding is the namespace's.
#[test]
fn ts_module_level_bindings_yield_to_locals_and_reassignment() {
    let tmp = TempDir::new().unwrap();
    write(
        tmp.path(),
        "local.ts",
        b"export class Local { emitSignal(x: string) { return x; } }\nexport class Third { emitSignal(x: string) { return x; } }\nexport function mk(): any { return null; }\n",
    );
    write(
        tmp.path(),
        "main.ts",
        concat!(
            "import { Local, mk } from \"./local\";\n",
            "const store = new Local();\n",
            "let moved = new Local();\n",
            "export function reset() { moved = mk(); }\n",
            "export function typed() { store.emitSignal(\"a\"); }\n",
            "export function param(store: any) { store.emitSignal(\"a\"); }\n",
            "export function untypedLocal() { const store = mk(); store.emitSignal(\"a\"); }\n",
            "export function reassigned() { moved.emitSignal(\"a\"); }\n",
            "namespace NS {\n  const inner = new Local();\n  export function nsUse() { inner.emitSignal(\"a\"); }\n}\n",
            "export function outside() { inner.emitSignal(\"a\"); }\n",
            "const proxied = new Proxy(new Local(), {});\n",
            "export function viaProxy() { proxied.emitSignal(\"a\"); }\n",
        )
        .as_bytes(),
    );
    let e = cpp_edges(tmp.path());
    let to = |src: &str| -> Vec<String> {
        e.iter()
            .filter(|(s, d, _)| s == src && d.contains("emitSignal"))
            .map(|(_, d, c)| format!("{d} {c}"))
            .collect()
    };
    assert_eq!(to("typed"), vec!["Local.emitSignal@local.ts high"]);
    assert_eq!(to("NS.nsUse"), vec!["Local.emitSignal@local.ts high"]);
    // Before: the module-level `store` typed the parameter and the
    // untyped local as `Local`, at `high`.
    // A `Proxy` stands for its target, not for the class `Proxy`.
    for f in ["param", "untypedLocal", "reassigned", "outside", "viaProxy"] {
        assert_eq!(
            to(f),
            vec![
                "Local.emitSignal@local.ts medium",
                "Third.emitSignal@local.ts medium"
            ],
            "{f}"
        );
    }
}

/// A call through a receiver is certain by a module alias only when an
/// import binds that name and no local hides it. A Ruby `require` binds
/// no name, nor does a Lua `require` assigned to nothing, so `redis.f()`
/// after `require "redis"` keeps the by-name reading any untyped receiver
/// gets; a local named like an import (`redis = make()`) is the local,
/// whatever the import. Before: each of these bound an unrelated in-tree
/// method at `high`.
#[test]
fn require_and_shadowed_aliases_never_make_a_receiver_call_certain() {
    let tmp = TempDir::new().unwrap();
    write(
        tmp.path(),
        "rb/main.rb",
        concat!(
            "require \"redis\"\nrequire_relative \"store\"\n\n",
            "def rb_bare(k)\n  redis.fetch_all(k)\nend\n\n",
            "def rb_local(k)\n  redis = make\n  redis.fetch_all(k)\nend\n\n",
            "def rb_rel(k)\n  store.fetch_all(k)\nend\n\n",
            "def rb_typed(k)\n  Store.new.fetch_all(k)\nend\n",
        )
        .as_bytes(),
    );
    write(
        tmp.path(),
        "rb/store.rb",
        b"class Store\n  def fetch_all(k)\n    k\n  end\nend\n",
    );
    write(
        tmp.path(),
        "lua/main.lua",
        concat!(
            "require \"redis\"\nlocal store = require \"store\"\n\n",
            "function lua_bare(k)\n  return redis.fetch_all(k)\nend\n\n",
            "function lua_shadow(k)\n  local store = make()\n  return store.fetch_all(k)\nend\n\n",
            "function lua_ok(k)\n  return store.fetch_all(k)\nend\n",
        )
        .as_bytes(),
    );
    write(
        tmp.path(),
        "lua/store.lua",
        b"local Store = {}\nfunction Store.fetch_all(k)\n  return k\nend\nreturn Store\n",
    );
    write(
        tmp.path(),
        "py/main.py",
        concat!(
            "import redis\nimport other\n\n\n",
            "def py_shadow(k):\n    redis = make()\n    return redis.fetch_all(k)\n\n\n",
            "def py_module_shadow(k):\n    other = make()\n    return other.fetch_all(k)\n\n\n",
            "def py_ok():\n    return other.helper()\n",
        )
        .as_bytes(),
    );
    write(
        tmp.path(),
        "py/other.py",
        b"def helper():\n    return 1\n\n\nclass Store:\n    def fetch_all(self, k):\n        return k\n",
    );
    let e = cpp_edges(tmp.path());
    let to = |src: &str| -> Vec<String> {
        e.iter()
            .filter(|(s, d, _)| {
                s == src && (d.contains("fetch_all") || d.contains("helper"))
            })
            .map(|(_, d, c)| format!("{d} {c}"))
            .collect()
    };
    for f in ["rb_bare", "rb_local", "rb_rel"] {
        assert_eq!(to(f), vec!["Store::fetch_all@store.rb medium"], "{f}");
    }
    assert_eq!(to("rb_typed"), vec!["Store::fetch_all@store.rb high"]);
    for f in ["lua_bare", "lua_shadow"] {
        assert_eq!(to(f), vec!["Store.fetch_all@store.lua medium"], "{f}");
    }
    assert_eq!(to("lua_ok"), vec!["Store.fetch_all@store.lua high"]);
    for f in ["main.py_shadow", "main.py_module_shadow"] {
        assert_eq!(to(f), vec!["other.Store.fetch_all@other.py medium"], "{f}");
    }
    assert_eq!(to("main.py_ok"), vec!["other.helper@other.py high"]);
}

/// Go `var`s are typed as `:=` locals are: a package-level `var c =
/// redis.NewClient()`, `var c *redis.Client` or `var c = &redis.Client{}`
/// (and the same inside a function) is `external-module`, never fanned
/// out onto a same-named method of the tree; an in-tree one is a typed
/// lookup. A parameter or local of the name hides the package's; another
/// file of the package that imports the type's package sees it too.
#[test]
fn go_vars_type_their_receivers_like_short_declarations() {
    let tmp = TempDir::new().unwrap();
    write(tmp.path(), "go.mod", b"module example.com/app\n\ngo 1.21\n");
    write(
        tmp.path(),
        "util/util.go",
        b"package util\n\ntype Store struct{}\n\nfunc New() *Store { return &Store{} }\n\nfunc (s *Store) FetchAll(k string) string { return k }\n\ntype Other struct{}\n\nfunc (o *Other) FetchAll(k string) string { return k }\n\ntype Fn func(string) string\n\nfunc Pick(k string) string { return k }\n",
    );
    write(
        tmp.path(),
        "main.go",
        concat!(
            "package main\n\n",
            "import (\n\t\"example.com/app/util\"\n\t\"github.com/ext/redis\"\n)\n\n",
            "var a = redis.NewClient()\n",
            "var b *redis.Client\n",
            "var (\n\tc = &redis.Client{}\n\ts = util.New()\n)\n\n",
            "func pkgVars() { a.FetchAll(\"k\"); b.FetchAll(\"k\"); c.FetchAll(\"k\") }\n",
            "func inTree() { s.FetchAll(\"k\") }\n",
            "func localVars() {\n\tvar d *redis.Client\n\tvar e = redis.NewClient()\n\td.FetchAll(\"k\")\n\te.FetchAll(\"k\")\n}\n",
            "func shadowed(a *util.Store) { a.FetchAll(\"k\") }\n",
            "func ranged(xs []int) {\n\tfor _, a := range xs {\n\t\t_ = a\n\t}\n\ta.FetchAll(\"k\")\n}\n",
            "func fnVar() {\n\tvar f util.Fn = util.Pick\n\tf(\"k\")\n}\n",
        )
        .as_bytes(),
    );
    write(
        tmp.path(),
        "other.go",
        b"package main\n\nimport r \"github.com/ext/redis\"\n\nvar _ r.Client\n\nfunc otherFile() { a.FetchAll(\"k\") }\n",
    );
    let e = cpp_edges(tmp.path());
    let to = |src: &str| -> Vec<String> {
        e.iter()
            .filter(|(s, d, _)| s == src && d.contains("FetchAll"))
            .map(|(_, d, c)| format!("{d} {c}"))
            .collect()
    };
    for f in [
        "main.pkgVars",
        "main.localVars",
        "main.ranged",
        "main.otherFile",
    ] {
        assert_eq!(to(f), Vec::<String>::new(), "{f}");
    }
    assert_eq!(to("main.inTree"), vec!["util.Store.FetchAll@util.go high"]);
    // A `var` holding a function: its bare call is that function's.
    let picks: Vec<_> = e
        .iter()
        .filter(|(s, d, _)| s == "main.fnVar" && d.starts_with("util.Pick"))
        .map(|(_, d, c)| format!("{d} {c}"))
        .collect();
    assert_eq!(picks, vec!["util.Pick@util.go high"]);
    assert_eq!(
        to("main.shadowed"),
        vec!["util.Store.FetchAll@util.go high"]
    );
    let (_, ext) = edges_and_external(tmp.path(), "main.pkgVars");
    let fetch = ext
        .iter()
        .filter(|(n, m)| n == "FetchAll" && m == "github.com/ext/redis");
    // a, b, c; d, e; the package's `a` after the range loop; other.go's `a`.
    assert_eq!(fetch.count(), 7);
}

/// WS23 gap 16: Swift and Groovy record a call's argument count, so a
/// typed lookup into another file's overload set binds the overload the
/// count admits, never one arbitrary member.
#[test]
fn swift_and_groovy_typed_overload_lookups_narrow_by_arity() {
    let tmp = TempDir::new().unwrap();
    write(
        tmp.path(),
        "A.swift",
        b"class Tool {\n  func work() {}\n  func work(_ n: Int) {}\n  func work(_ n: Int, _ m: Int) {}\n}\n",
    );
    write(
        tmp.path(),
        "B.swift",
        b"func one(t: Tool) { t.work(1) }\nfunc two(t: Tool) { t.work(1) { } }\n",
    );
    write(
        tmp.path(),
        "A.groovy",
        b"class Gear {\n  void spin() {}\n  void spin(int n) {}\n  void spin(int n, int m) {}\n}\n",
    );
    write(
        tmp.path(),
        "B.groovy",
        b"class U {\n  void none(Gear g) { g.spin() }\n  void named(Gear g) { g.spin(a: 1, b: 2) }\n}\n",
    );
    let g = tmp.path().join("g.json");
    cgg()
        .args(["-t", "json", "-o"])
        .arg(&g)
        .arg(tmp.path())
        .assert()
        .success();
    let g: serde_json::Value =
        serde_json::from_str(&fs::read_to_string(&g).unwrap()).unwrap();
    let c = &g["callables"];
    let lines = |src: &str| -> Vec<u64> {
        let mut v: Vec<u64> = g["edges"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|e| c[e["src"].as_str().unwrap()]["qualified_name"] == src)
            .map(|e| {
                c[e["dst"].as_str().unwrap()]["start_line"]
                    .as_u64()
                    .unwrap()
            })
            .collect();
        v.sort();
        v
    };
    assert_eq!(lines("one"), vec![3]);
    // A trailing closure is an argument.
    assert_eq!(lines("two"), vec![4]);
    assert_eq!(lines("U.none"), vec![2]);
    // Near miss: named arguments are one map, so the count says nothing
    // and the whole set stands.
    assert_eq!(lines("U.named"), vec![2, 3, 4]);
}

/// WS23: a typed receiver whose type's bare name several classes nest
/// (`Builder` in each of six classes) is a guess among them, refused over
/// the fan-out cap and recorded, never bound to all of them.
#[test]
fn java_same_named_nested_owner_fanout_is_capped() {
    let tmp = TempDir::new().unwrap();
    // Distinct outer classes, each in its own file: not copies of one
    // class, so the nearest is no more the callee than the others.
    for i in 0..6 {
        write(
            tmp.path(),
            &format!("A{i}.java"),
            format!("class A{i} {{ static class Builder {{ Object build() {{ return null; }} }} }}\n")
                .as_bytes(),
        );
    }
    write(
        tmp.path(),
        "Use.java",
        b"class Use {\n  A0.Builder mk() { return null; }\n  Builder b() { return null; }\n  void run() { b().build(); }\n}\n",
    );
    let e = cpp_edges(tmp.path());
    assert!(
        !e.iter()
            .any(|(s, d, _)| s == "Use.run" && d.contains("build")),
        "{e:?}"
    );
}

/// WS23: over the cap, copies of one same-named class narrow to the copy
/// nearest the caller (as Java/C# bare calls do) before anything is
/// refused; a tie stays refused.
#[test]
fn java_same_named_owner_cap_narrows_to_the_nearest_copy() {
    let tmp = TempDir::new().unwrap();
    for i in 0..6 {
        write(
            tmp.path(),
            &format!("s{i}/Calc.java"),
            b"class Calc { int add() { return 0; } }\n",
        );
    }
    write(
        tmp.path(),
        "s3/Use.java",
        b"class Use {\n  Calc mk() { return null; }\n  void run() { mk().add(); }\n}\n",
    );
    let e = cpp_edges(tmp.path());
    let to: Vec<&String> = e
        .iter()
        .filter(|(s, d, _)| s == "Use.run" && d.contains("add"))
        .map(|(_, d, _)| d)
        .collect();
    assert_eq!(to.len(), 1, "{e:?}");
}

/// A CMake project function named like a built-in command (`message`)
/// overrides it only where it is in scope: its own file still binds, but
/// another file's `message(...)` is the built-in, never matched to it by
/// name. A project command with an ordinary name still binds across files
/// through `include()`.
#[test]
fn cmake_builtin_command_override_is_not_matched_by_name() {
    let tmp = TempDir::new().unwrap();
    write(
        tmp.path(),
        "a/CMakeLists.txt",
        b"function(message)\nendfunction()\nfunction(helper)\n  message(STATUS \"x\")\nendfunction()\n",
    );
    write(
        tmp.path(),
        "b/util.cmake",
        b"function(shared)\nendfunction()\n",
    );
    write(
        tmp.path(),
        "b/CMakeLists.txt",
        b"include(util.cmake)\nfunction(other)\n  message(STATUS \"y\")\n  shared()\nendfunction()\n",
    );
    let out = cgg().args(["-t", "json"]).arg(tmp.path()).output().unwrap();
    assert!(out.status.success());
    let g: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    let cs = g["callables"].as_object().unwrap();
    let name = |id: &serde_json::Value| {
        cs[id.as_str().unwrap()]["qualified_name"]
            .as_str()
            .unwrap()
            .to_string()
    };
    let edges: Vec<(String, String)> = g["edges"]
        .as_array()
        .unwrap()
        .iter()
        .map(|e| (name(&e["src"]), name(&e["dst"])))
        .collect();
    assert!(
        edges.contains(&("helper".into(), "message".into())),
        "{edges:?}"
    );
    assert!(
        !edges.contains(&("other".into(), "message".into())),
        "{edges:?}"
    );
    assert!(
        edges.contains(&("other".into(), "shared".into())),
        "{edges:?}"
    );
}

/// WS27 (gap 27): a Go parameter, receiver, named result, `:=`, `var`,
/// `range`, `if` initializer, type-switch or `select` binding shadows a
/// same-named package function: a bare call through one is
/// `shadowed-by-local`, never a (wrong, `high`) edge to the function. A
/// declaration's own initializer, a call after its block ends and a value
/// named before a sibling block's local still reach the function.
/// A parameter named like the package of its own type (`store
/// store.Store`) still reaches the type's methods through the package.
#[test]
fn go_parameters_and_locals_shadow_package_functions() {
    let tmp = TempDir::new().unwrap();
    write(
        tmp.path(),
        "go.mod",
        b"module example.com/ws27\n\ngo 1.22\n",
    );
    write(
        tmp.path(),
        "funcs.go",
        r#"package main

// Package functions whose names the locals in main.go reuse.
func cb()     {}
func next()   {}
func h()      {}
func f()      {}
func fn()     {}
func run()    {}
func step()   {}
func build()  {}
func work()   {}
func now() int { return 0 }
func later()  {}
func helper() {}
func pick() func() { return nil }
"#
        .as_bytes(),
    );
    write(
        tmp.path(),
        "main.go",
        r#"package main

import "example.com/ws27/store"

type HandlerFunc func()

func pass(fs ...interface{}) {}

// Parameter.
func withParam(cb func()) { cb() }

// := local.
func withShort(chain []func()) {
	next := chain[0]
	next()
}

// range variable.
func withRange(hs []func()) {
	for _, h := range hs {
		h()
	}
}

// type-switch binding.
func withTypeSwitch(v interface{}) {
	switch f := v.(type) {
	case func():
		f()
	}
}

// select case binding.
func withSelect(ch chan func()) {
	select {
	case fn := <-ch:
		fn()
	}
}

// if initializer.
func withIf() {
	if run := pick(); run != nil {
		run()
	}
}

// var in a body.
func withVar() {
	var step func() = pick()
	step()
}

// named result.
func withResult() (build func()) {
	build = pick()
	build()
	return
}

// receiver.
func (work HandlerFunc) Serve() { work() }

// func literal parameter.
func withLiteral() {
	go func(work func()) { work() }(nil)
}

// Value positions through a parameter: no reference.
func passParam(cb func()) { pass(cb) }

// A parameter named like its type's package: `store.Get()` is a call
// through the value, typed `store.Store`, reached through the package.
func useStore(store store.Store) string { return store.Get() }

// Another parameter named like that package: `g`'s type was written in
// the signature, where no parameter is in scope.
func useStoreBeside(g store.Store, store int) { _ = store; g.Put("x") }

// Positive controls: the initializer sees the package function; after
// an inner block ends the package function is visible again; a local in
// a sibling block does not hide a value named before it.
func controls() {
	n := now()
	_ = n
	{
		later := 1
		_ = later
	}
	later()
	pass(helper)
	{
		helper := 2
		_ = helper
	}
}

func main() {
	withParam(nil)
	withShort(nil)
	withRange(nil)
	withTypeSwitch(nil)
	withSelect(nil)
	withIf()
	withVar()
	withResult()
	HandlerFunc(nil).Serve()
	withLiteral()
	passParam(nil)
	controls()
	useStore(nil)
	useStoreBeside(nil, 0)
}
"#
        .as_bytes(),
    );
    write(
        tmp.path(),
        "other/other.go",
        r#"package other

// Store shares its name and method with store.Store.
type Store struct{}

func (s *Store) Put(string) {}
"#
        .as_bytes(),
    );
    write(
        tmp.path(),
        "store/store.go",
        r#"package store

// Getter declares the method; Store embeds it.
type Getter interface {
	Get() string
}

// Store is what a parameter named like this package holds.
type Store interface {
	Getter
	Put(string)
}
"#
        .as_bytes(),
    );
    let out = tmp.path().join("g.json");
    cgg()
        .args(["-t", "json", "-o"])
        .arg(&out)
        .arg(tmp.path())
        .assert()
        .success();
    let g: serde_json::Value =
        serde_json::from_str(&fs::read_to_string(&out).unwrap()).unwrap();
    let qn = |id: &serde_json::Value| {
        g["callables"][id.as_str().unwrap()]["qualified_name"]
            .as_str()
            .unwrap()
            .to_string()
    };
    let edges: Vec<(String, String)> = g["edges"]
        .as_array()
        .unwrap()
        .iter()
        .map(|e| (qn(&e["src"]), qn(&e["dst"])))
        .collect();
    let shadowed: Vec<(String, String)> = g["unresolved"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|u| u["reason"]["stage"] == "shadowed-by-local")
        .map(|u| (qn(&u["src"]), u["name"].as_str().unwrap().to_string()))
        .collect();
    for (caller, name) in [
        ("main.withParam", "cb"),
        ("main.withShort", "next"),
        ("main.withRange", "h"),
        ("main.withTypeSwitch", "f"),
        ("main.withSelect", "fn"),
        ("main.withIf", "run"),
        ("main.withVar", "step"),
        ("main.withResult", "build"),
        ("main.HandlerFunc.Serve", "work"),
        ("main.withLiteral", "work"),
    ] {
        let callee = format!("main.{name}");
        assert!(
            !edges.iter().any(|(s, d)| s == caller && *d == callee),
            "{caller} -> {callee} goes through a local: {edges:?}"
        );
        assert!(
            shadowed.iter().any(|(s, n)| s == caller && n == name),
            "{caller} {name}() is not recorded shadowed: {shadowed:?}"
        );
    }
    for (caller, callee) in [
        ("main.controls", "main.now"),
        ("main.controls", "main.later"),
        ("main.withIf", "main.pick"),
        ("main.withVar", "main.pick"),
        // `store.Get()` through a parameter `store store.Store`: the
        // receiver's type names the package, not the parameter.
        ("main.useStore", "store.Getter.Get"),
    ] {
        assert!(
            edges.iter().any(|(s, d)| s == caller && d == callee),
            "{caller} -> {callee} lost: {edges:?}"
        );
    }

    // `g.Put()` with `g store.Store` beside a parameter `store`: the type
    // was written in the signature, where no parameter is in scope, so the
    // call goes through the package — certain, never `other.Store.Put`.
    let put: Vec<(String, String)> = g["edges"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|e| qn(&e["src"]) == "main.useStoreBeside")
        .map(|e| (qn(&e["dst"]), e["confidence"].as_str().unwrap().to_string()))
        .collect();
    assert_eq!(
        put,
        vec![("store.Store.Put".to_string(), "high".to_string())],
        "{put:?}"
    );

    // Value positions: `pass(cb)` with a parameter `cb` names no function;
    // `pass(helper)` before a sibling block's `helper := 2` names the
    // package's `helper` (the old whole-function filter dropped it).
    let refs = tmp.path().join("r.json");
    cgg()
        .args(["--reference-edges", "-t", "json", "-o"])
        .arg(&refs)
        .arg(tmp.path())
        .assert()
        .success();
    let r: serde_json::Value =
        serde_json::from_str(&fs::read_to_string(&refs).unwrap()).unwrap();
    let ref_edges: Vec<(String, String)> = r["edges"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|e| e["via"]["kind"] == "reference")
        .map(|e| {
            let q = |id: &serde_json::Value| {
                r["callables"][id.as_str().unwrap()]["qualified_name"]
                    .as_str()
                    .unwrap()
                    .to_string()
            };
            (q(&e["src"]), q(&e["dst"]))
        })
        .collect();
    assert_eq!(
        ref_edges,
        vec![("main.controls".to_string(), "main.helper".to_string())],
        "{ref_edges:?}"
    );
}

/// WS27: a Go value made by a bare call (`cron := getCronMap()`,
/// `getCronMap().Start()`) has the type the calling package's function
/// declares it returns: through a dependency's type it is external, never
/// a by-name match on a workspace `Start`; through the package's own type
/// it binds that method. A function value called through a local keeps
/// its old reading.
#[test]
fn go_bare_call_results_type_their_values() {
    let tmp = TempDir::new().unwrap();
    write(tmp.path(), "go.mod", b"module example.com/fx\n\ngo 1.22\n");
    write(
        tmp.path(),
        "main.go",
        r#"package main

import "github.com/robfig/cron/v3"

type Runner struct{}

func (r *Runner) Start() {}

func getCronMap(name string) *cron.Cron { return nil }
func newRunner() (*Runner, error)       { return nil, nil }
func pick() func() *Runner              { return nil }

func add() {
	cron := getCronMap("x")
	cron.Start()
	getCronMap("y").Start()
	r, _ := newRunner()
	r.Start()
	f := pick()
	v := f()
	v.Start()
	m := make(map[string]int)
	_ = m
}
"#
        .as_bytes(),
    );
    write(
        tmp.path(),
        "svc/svc.go",
        r#"package svc

type S struct{}

func (s *S) Start() {}
"#
        .as_bytes(),
    );
    let out = tmp.path().join("g.json");
    cgg()
        .args(["-t", "json", "-o"])
        .arg(&out)
        .arg(tmp.path())
        .assert()
        .success();
    let g: serde_json::Value =
        serde_json::from_str(&fs::read_to_string(&out).unwrap()).unwrap();
    let qn = |id: &serde_json::Value| {
        g["callables"][id.as_str().unwrap()]["qualified_name"]
            .as_str()
            .unwrap()
            .to_string()
    };
    let start: Vec<(u64, String, String)> = g["edges"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|e| qn(&e["dst"]).ends_with(".Start"))
        .map(|e| {
            (
                e["site_line"].as_u64().unwrap(),
                qn(&e["dst"]),
                e["confidence"].as_str().unwrap().to_string(),
            )
        })
        .collect();
    // Lines 15 and 16 call the dependency's `Cron.Start`: no edge.
    assert!(
        !start.iter().any(|(l, _, _)| *l == 15 || *l == 16),
        "{start:?}"
    );
    assert!(
        start.contains(&(18, "main.Runner.Start".into(), "high".into())),
        "{start:?}"
    );
    assert!(start.iter().any(|(l, _, _)| *l == 21), "{start:?}");
}
/// WS27: a C# parameter, `foreach` variable, pattern variable (in scope
/// after its `if`), `out var` or lambda parameter shadows a same-named
/// method of the calling class: a call through one is `shadowed-by-local`,
/// never a (wrong, `high`) edge to the method. A local function is the
/// callee of a call through its name. Locals typed from a call's declared
/// return type (plain, `using var`, in a block) keep their edges.
#[test]
fn csharp_parameters_and_locals_shadow_methods() {
    let tmp = TempDir::new().unwrap();
    write(
        tmp.path(),
        "Program.cs",
        r#"using System;
using System.Collections.Generic;
using System.Linq;

namespace App
{
    public class Tool : IDisposable
    {
        public void Work() { }
        public void Dispose() { }
    }

    public class Program
    {
        // Parameter.
        static void Use(Action next) { next(); }

        // foreach variable.
        static void Each(List<Action<int>> hs) { foreach (var handler in hs) handler(1); }

        // Pattern variable, in scope after the if.
        static void Pattern(object o)
        {
            if (!(o is Action callback)) return;
            callback();
        }

        // out var.
        static void Out()
        {
            Try(out Action step);
            step();
        }

        // Lambda parameter.
        static void Lambda(List<Func<int>> fs)
        {
            var total = fs.Sum(factory => factory());
        }

        // Local function: the call is the local function.
        static int Local(int x)
        {
            int twice(int v) => v * 2;
            return twice(x);
        }

        static void Try(out Action a) { a = null; }

        // Same-class methods named like the locals above.
        static void next() { }
        static void handler(int x) { }
        static void callback() { }
        static void step() { }
        static int factory() { return 0; }
        static int twice(int v) { return v; }

        static Tool Make() { return null; }

        // Positive controls: a typed parameter, and locals typed from a
        // call's declared return type (plain, `using var`, in a block).
        static void Control(Other other)
        {
            other.Done();
            var tool = Make();
            tool.Work();
            using var held = Make();
            held.Work();
            {
                var inner = Make();
                inner.Work();
            }
        }

        public static void Main()
        {
            Use(null);
            Each(null);
            Pattern(null);
            Out();
            Lambda(null);
            Local(1);
            Control(null);
        }
    }
}
"#
        .as_bytes(),
    );
    write(
        tmp.path(),
        "Other.cs",
        r#"using System;

namespace App
{
    // Methods whose names the locals in Program.cs reuse.
    public class Other
    {
        public void next() { }
        public void handler(int x) { }
        public void callback() { }
        public void step() { }
        public void factory() { }
        public int twice(int v) { return v; }
        public void Done() { }
    }
}
"#
        .as_bytes(),
    );
    let out = tmp.path().join("g.json");
    cgg()
        .args(["-t", "json", "-o"])
        .arg(&out)
        .arg(tmp.path())
        .assert()
        .success();
    let g: serde_json::Value =
        serde_json::from_str(&fs::read_to_string(&out).unwrap()).unwrap();
    let qn = |id: &serde_json::Value| {
        g["callables"][id.as_str().unwrap()]["qualified_name"]
            .as_str()
            .unwrap()
            .to_string()
    };
    let edges: Vec<(String, String, u64, String)> = g["edges"]
        .as_array()
        .unwrap()
        .iter()
        .map(|e| {
            (
                qn(&e["src"]),
                qn(&e["dst"]),
                e["site_line"].as_u64().unwrap(),
                e["confidence"].as_str().unwrap().to_string(),
            )
        })
        .collect();
    let shadowed: Vec<(String, String)> = g["unresolved"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|u| u["reason"]["stage"] == "shadowed-by-local")
        .map(|u| (qn(&u["src"]), u["name"].as_str().unwrap().to_string()))
        .collect();
    for (caller, name) in [
        ("App.Program.Use", "next"),
        ("App.Program.Each", "handler"),
        ("App.Program.Pattern", "callback"),
        ("App.Program.Out", "step"),
        ("App.Program.Lambda", "factory"),
    ] {
        let callee = format!("App.Program.{name}");
        assert!(
            !edges.iter().any(|(s, d, _, _)| s == caller && *d == callee),
            "{caller} -> {callee}: {edges:?}"
        );
        assert!(
            shadowed.iter().any(|(s, n)| s == caller && n == name),
            "{caller} {name}(): {shadowed:?}"
        );
    }
    // `twice(x)` is the local function (declared on line 44), once.
    let twice: Vec<_> = edges
        .iter()
        .filter(|(s, d, _, _)| s == "App.Program.Local" && d == "App.Program.twice")
        .collect();
    assert_eq!(twice.len(), 1, "{twice:?}");
    let local_fn = g["callables"]
        .as_object()
        .unwrap()
        .values()
        .filter(|c| c["qualified_name"] == "App.Program.twice")
        .map(|c| c["start_line"].as_u64().unwrap())
        .min()
        .unwrap();
    let bound = g["edges"]
        .as_array()
        .unwrap()
        .iter()
        .find(|e| {
            qn(&e["src"]) == "App.Program.Local" && qn(&e["dst"]) == "App.Program.twice"
        })
        .unwrap();
    assert_eq!(
        g["callables"][bound["dst"].as_str().unwrap()]["start_line"].as_u64(),
        Some(local_fn)
    );
    let works: Vec<&String> = edges
        .iter()
        .filter(|(s, d, _, _)| s == "App.Program.Control" && d == "App.Tool.Work")
        .map(|(_, _, _, c)| c)
        .collect();
    assert_eq!(works, vec!["high", "high", "high"], "{edges:?}");
}

/// WS27: a C parameter (a function pointer, K&R too), a block-scope
/// function-pointer variable, a `for` init declaration and a `static`
/// local shadow a same-named function: a call through one is
/// `shadowed-by-local`, never a (wrong, `high`) edge. An initializer,
/// a call after the declaring block and a value outside it reach the
/// function.
#[test]
fn c_parameters_and_locals_shadow_functions() {
    let tmp = TempDir::new().unwrap();
    write(
        tmp.path(),
        "main.c",
        r#"#include <stddef.h>
#include "macros.h"

int cb(int x);
int handler(int x);
int step(void);
int fn(void);
int now(void);
int later(void);
int helper(void);

static void pass(int (*f)(void)) { (void)f; }

/* Parameter (a function pointer). */
static int with_param(int (*cb)(int)) { return cb(1); }

/* K&R parameter. */
static int with_kr(handler) int (*handler)(int); { return handler(2); }

/* Block-scope function-pointer variable. */
static int with_local(void)
{
    int (*step)(void) = 0;
    return step();
}

/* for init declaration. */
static int with_for(void)
{
    int t = 0;
    for (int (*fn)(void) = 0; t < 1; t++) {
        t += fn();
    }
    return t;
}

/* static local. */
static int with_static(void)
{
    static int (*handler)(int);
    return handler(3);
}

/* Value position through a parameter: no reference. */
static void pass_param(int (*helper)(void)) { pass(helper); }

/* A function-like macro expands whatever local shares its name. */
static int with_macro(int pick) { return pick(pick); }

/* Positive controls: an initializer sees the function; after the block
 * ends the function is visible again; a value named outside a block that
 * declares the name is the function. */
static int controls(void)
{
    int n = now();
    {
        int later = 1;
        (void)later;
    }
    pass(helper);
    return n + later();
}

int main(void)
{
    with_param(0);
    with_kr(0);
    with_local();
    with_for();
    with_static();
    pass_param(0);
    with_macro(0);
    return controls();
}
"#
        .as_bytes(),
    );
    write(
        tmp.path(),
        "macros.h",
        r#"/* A function-like macro a parameter of main.c shares its name with. */
#define pick(x) ((x) + 1)
"#
        .as_bytes(),
    );
    write(
        tmp.path(),
        "funcs.c",
        r#"/* Functions whose names the locals in main.c reuse. */
int cb(int x) { return x; }
int handler(int x) { return x; }
int step(void) { return 0; }
int fn(void) { return 0; }
int now(void) { return 0; }
int later(void) { return 0; }
int helper(void) { return 0; }
"#
        .as_bytes(),
    );
    let out = tmp.path().join("g.json");
    cgg()
        .args(["-t", "json", "-o"])
        .arg(&out)
        .arg(tmp.path())
        .assert()
        .success();
    let g: serde_json::Value =
        serde_json::from_str(&fs::read_to_string(&out).unwrap()).unwrap();
    let qn = |id: &serde_json::Value| {
        g["callables"][id.as_str().unwrap()]["qualified_name"]
            .as_str()
            .unwrap()
            .to_string()
    };
    let edges: Vec<(String, String)> = g["edges"]
        .as_array()
        .unwrap()
        .iter()
        .map(|e| (qn(&e["src"]), qn(&e["dst"])))
        .collect();
    let shadowed: Vec<(String, String)> = g["unresolved"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|u| u["reason"]["stage"] == "shadowed-by-local")
        .map(|u| (qn(&u["src"]), u["name"].as_str().unwrap().to_string()))
        .collect();
    for (caller, name) in [
        ("with_param", "cb"),
        ("with_kr", "handler"),
        ("with_local", "step"),
        ("with_for", "fn"),
        ("with_static", "handler"),
    ] {
        assert!(
            !edges.iter().any(|(s, d)| s == caller && d == name),
            "{caller} -> {name}: {edges:?}"
        );
        assert!(
            shadowed.iter().any(|(s, n)| s == caller && n == name),
            "{caller} {name}(): {shadowed:?}"
        );
    }
    // A function-like macro expands whatever parameter shares its name.
    assert!(
        edges.iter().any(|(s, d)| s == "with_macro" && d == "pick"),
        "with_macro -> pick: {edges:?}"
    );
    for callee in ["now", "later"] {
        assert!(
            edges.iter().any(|(s, d)| s == "controls" && d == callee),
            "controls -> {callee}: {edges:?}"
        );
    }
}

/// WS27: a C function named as a value is hidden as a field read only
/// when a struct the file can see (itself or its `#include` closure) has a
/// field of that name and the file does not define the function itself.
/// `start` and `handler`, fields of a struct in a header the file never
/// includes, are references; so is `width`, a field of an included struct
/// that the file also defines as a function; `height`, a field of an
/// included struct defined as a function only elsewhere, is data.
#[test]
fn c_fields_hide_values_only_through_the_include_closure() {
    let tmp = TempDir::new().unwrap();
    write(
        tmp.path(),
        "main.c",
        r#"#include "local.h"

static int start(void *p) { (void)p; return 0; }
static void handler(int sig) { (void)sig; }
static int width(void) { return 0; }

int spawn(int (*fn)(void *), void *arg);
int on_signal(void (*fn)(int));

int main(void)
{
    spawn(start, 0);
    on_signal(handler);
    struct shape s;
    s.width = 1;
    s.height = 2;
    spawn((int (*)(void *))width, 0);
    return spawn((int (*)(void *))height, 0);
}
"#
        .as_bytes(),
    );
    write(
        tmp.path(),
        "local.h",
        r#"/* A struct main.c sees: a bare `height` is its field there. */
struct shape { int width; int height; };
"#
        .as_bytes(),
    );
    write(
        tmp.path(),
        "util.c",
        r#"/* A function named like the field; main.c does not see it. */
int height(void) { return 0; }
"#
        .as_bytes(),
    );
    write(
        tmp.path(),
        "other/unrelated.h",
        r#"/* A struct main.c does not include: its fields hide nothing there. */
struct thread { void *start; void (*handler)(int); };
"#
        .as_bytes(),
    );
    let report = tmp.path().join("dead.json");
    cgg()
        .args([
            "--dead-code",
            "--no-graph",
            "--dead-code-format",
            "json",
            "--dead-code-report",
        ])
        .arg(&report)
        .arg(tmp.path())
        .assert()
        .success();
    let dead = dead_code_qns(&report);
    for live in ["start", "handler", "width"] {
        assert!(!dead.iter().any(|q| q == live), "{live}: {dead:?}");
    }
    assert!(dead.iter().any(|q| q == "height"), "{dead:?}");
}

/// WS27: a C++ parameter, lambda parameter or init-capture, structured
/// binding of a range-for, `if` initializer and `catch` parameter shadow a
/// same-named function: a call through one is `shadowed-by-local`, never
/// a (wrong, `high`) edge. An initializer and a call after the declaring
/// block reach the function.
#[test]
fn cpp_parameters_and_locals_shadow_functions() {
    let tmp = TempDir::new().unwrap();
    write(tmp.path(), "main.cc", r#"#include <functional>
#include <map>
#include <vector>

int cb(int x);
int handler(int x);
int item(int x);
int first(int x);
int ok(int x);
int err(int x);
int fn(int x);
int later(int x);
int now();

struct Result {
  int (*ok)(int);
};
std::map<int, std::function<int(int)>> table();
Result make();
std::function<int(int)> pick();
void pass(std::function<int(int)> f);

// Parameter.
int with_param(std::function<int(int)> cb) { return cb(1); }

// Lambda parameter and init-capture.
int with_lambda() {
  auto l = [handler = pick()](std::function<int(int)> item) { return handler(item(2)); };
  return l(nullptr);
}

// Range-for over structured bindings.
int with_range() {
  int t = 0;
  for (auto& [first, fn] : table()) t += fn(first);
  return t;
}

// if initializer.
int with_if() {
  if (auto ok = pick(); ok) return ok(3);
  return 0;
}

// catch parameter.
int with_catch() {
  try { return 0; } catch (std::function<int(int)> err) { return err(4); }
}

// Value position through a parameter: no reference.
void pass_param(std::function<int(int)> later) { pass(later); }

// Positive controls: the initializer sees the function; a call after the
// block reaches it again.
int controls() {
  int n = now();
  { auto later = pick(); later(5); }
  return n + later(6);
}

int main() {
  return with_param(nullptr) + with_lambda() + with_range() + with_if() + with_catch() + controls();
}
"#.as_bytes());
    write(
        tmp.path(),
        "funcs.cc",
        r#"// Functions whose names the locals in main.cc reuse.
int cb(int x) { return x; }
int handler(int x) { return x; }
int item(int x) { return x; }
int first(int x) { return x; }
int ok(int x) { return x; }
int err(int x) { return x; }
int fn(int x) { return x; }
int later(int x) { return x; }
int now() { return 0; }
"#
        .as_bytes(),
    );
    let out = tmp.path().join("g.json");
    cgg()
        .args(["-t", "json", "-o"])
        .arg(&out)
        .arg(tmp.path())
        .assert()
        .success();
    let g: serde_json::Value =
        serde_json::from_str(&fs::read_to_string(&out).unwrap()).unwrap();
    let qn = |id: &serde_json::Value| {
        g["callables"][id.as_str().unwrap()]["qualified_name"]
            .as_str()
            .unwrap()
            .to_string()
    };
    let edges: Vec<(String, String, u64)> = g["edges"]
        .as_array()
        .unwrap()
        .iter()
        .map(|e| {
            (
                qn(&e["src"]),
                qn(&e["dst"]),
                e["site_line"].as_u64().unwrap(),
            )
        })
        .collect();
    let shadowed: Vec<(String, String)> = g["unresolved"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|u| u["reason"]["stage"] == "shadowed-by-local")
        .map(|u| (qn(&u["src"]), u["name"].as_str().unwrap().to_string()))
        .collect();
    for (caller, name) in [
        ("with_param", "cb"),
        ("with_lambda", "handler"),
        ("with_lambda", "item"),
        ("with_range", "fn"),
        ("with_if", "ok"),
        ("with_catch", "err"),
    ] {
        assert!(
            !edges.iter().any(|(s, d, _)| s == caller && d == name),
            "{caller} -> {name}: {edges:?}"
        );
        assert!(
            shadowed.iter().any(|(s, n)| s == caller && n == name),
            "{caller} {name}(): {shadowed:?}"
        );
    }
    assert!(edges.iter().any(|(s, d, _)| s == "controls" && d == "now"));
    // `later(6)`, after the block that declares a local `later`, line 58.
    assert!(
        edges
            .iter()
            .any(|(s, d, l)| s == "controls" && d == "later" && *l == 58),
        "{edges:?}"
    );
    assert!(
        !edges
            .iter()
            .any(|(s, d, l)| s == "controls" && d == "later" && *l == 57),
        "{edges:?}"
    );
}

/// WS27: a Groovy method parameter (untyped too), closure parameter, the
/// implicit `it`, a `def` local, a `for` variable, a `catch` parameter and
/// a multiple assignment shadow a same-named method of the calling class:
/// a call through one is `shadowed-by-local`, never a (wrong, `high`)
/// edge. An initializer and a call after the declaring block reach the
/// method.
#[test]
fn groovy_parameters_and_locals_shadow_methods() {
    let tmp = TempDir::new().unwrap();
    write(
        tmp.path(),
        "Main.groovy",
        r#"class Main {
    // Methods whose names the parameters and locals below reuse.
    def handler(x) { x }
    def cb(x) { x }
    def fn(x) { x }
    def item(x) { x }
    def it(x) { x }
    def ok(x) { x }
    def step(x) { x }
    def err(x) { x }
    def first(x) { x }
    def later(x) { x }
    def now() { 0 }
    def steps() { [] }
    def pair() { [1, 2] }

    // Parameter: an untyped one too.
    def withParam(Closure cb, fn) { cb(1); fn(2) }

    // Closure parameter and the implicit `it`.
    def withClosure() { [1].each { item -> item(3) } }
    def withIt() { [1].each { it(4) } }

    // A `def` local holding a closure.
    def withLocal() {
        def ok = { x -> x }
        ok(5)
    }

    // A `for` variable, a `catch` parameter, multiple assignment.
    def withFor() { for (step in steps()) { step(6) } }
    def withCatch() {
        try { now() } catch (Exception err) { err(7) }
    }
    def withMulti() {
        def (first, second) = pair()
        first(8)
    }

    // A same-class method through a parameter of that name.
    def withHandler(handler) { handler(9) }

    // Positive controls: the initializer sees the function; a call after
    // the block that declares a local reaches the function again.
    def controls() {
        def n = now()
        if (n) {
            def later = { x -> x }
            later(10)
        }
        later(11)
    }
}
"#
        .as_bytes(),
    );
    let out = tmp.path().join("g.json");
    cgg()
        .args(["-t", "json", "-o"])
        .arg(&out)
        .arg(tmp.path())
        .assert()
        .success();
    let g: serde_json::Value =
        serde_json::from_str(&fs::read_to_string(&out).unwrap()).unwrap();
    let qn = |id: &serde_json::Value| {
        g["callables"][id.as_str().unwrap()]["qualified_name"]
            .as_str()
            .unwrap()
            .to_string()
    };
    let edges: Vec<(String, String, u64)> = g["edges"]
        .as_array()
        .unwrap()
        .iter()
        .map(|e| {
            (
                qn(&e["src"]),
                qn(&e["dst"]),
                e["site_line"].as_u64().unwrap(),
            )
        })
        .collect();
    let shadowed: Vec<(String, String)> = g["unresolved"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|u| u["reason"]["stage"] == "shadowed-by-local")
        .map(|u| (qn(&u["src"]), u["name"].as_str().unwrap().to_string()))
        .collect();
    for (caller, name) in [
        ("withParam", "cb"),
        ("withParam", "fn"),
        ("withClosure", "item"),
        ("withIt", "it"),
        ("withLocal", "ok"),
        ("withFor", "step"),
        ("withCatch", "err"),
        ("withMulti", "first"),
        ("withHandler", "handler"),
    ] {
        let (caller, name) = (format!("Main.{caller}"), format!("Main.{name}"));
        assert!(
            !edges.iter().any(|(s, d, _)| *s == caller && *d == name),
            "{caller} -> {name}: {edges:?}"
        );
        let bare = name.trim_start_matches("Main.");
        assert!(
            shadowed.iter().any(|(s, n)| *s == caller && n == bare),
            "{caller} {bare}(): {shadowed:?}"
        );
    }
    for (caller, callee) in [
        ("withFor", "steps"),
        ("withCatch", "now"),
        ("withMulti", "pair"),
        ("controls", "now"),
    ] {
        assert!(
            edges.iter().any(|(s, d, _)| *s == format!("Main.{caller}")
                && *d == format!("Main.{callee}")),
            "{caller} -> {callee}: {edges:?}"
        );
    }
    // `later(11)`, after the block that declares a local `later`, line 51;
    // `later(10)` inside it, line 49.
    let later = |l: u64| {
        edges
            .iter()
            .any(|(s, d, at)| s == "Main.controls" && d == "Main.later" && *at == l)
    };
    assert!(later(51), "{edges:?}");
    assert!(!later(49), "{edges:?}");
}

/// WS27: an R parameter (a `\(x)` lambda's too), a local assigned a
/// function or an unknown value, a `->` local and a `for` variable shadow
/// a same-named function: a call through one is `shadowed-by-local`,
/// never a (wrong, `high`) edge. A local function binds its own
/// definition; `<<-`, a local holding a literal number, a parameter
/// holding a logical or its own function's result, a call before the
/// assignment and the assignment's own value reach the file's function.
#[test]
fn r_parameters_and_locals_shadow_functions() {
    let tmp = TempDir::new().unwrap();
    write(
        tmp.path(),
        "main.R",
        r#"# Functions whose names the parameters and locals below reuse.
cb <- function(x) x
handler <- function(x) x
helper <- function(x) x
step <- function(x) x
made <- function(x) x
later <- function(x) x
num <- function(x) x
now <- function() 0

# Parameter, and a `\(x)` lambda parameter.
with_param <- function(cb) cb(1)
with_lambda <- function(xs) lapply(xs, \(handler) handler(2))

# Locals: a function, an unknown value, `->`, assign() with a literal name.
with_local <- function() {
  helper <- function(x) x * 2
  helper(3)
}
with_unknown <- function(make) {
  made <- make()
  made(4)
}
with_arrow <- function() {
  (function(x) x) -> step
  step(5)
}
with_for <- function(fs) {
  for (later in fs) later(6)
}

# Not locals: `<<-`, a literal value, a top-level assignment.
with_global <- function() {
  cb <<- function(x) x
  cb(7)
}
with_literal <- function() {
  num <- 1
  num(8)
}

# Positive controls: the initializer sees the function, and a call before
# the assignment reaches it.
controls <- function() {
  now()
  handler(9)
  handler <- now()
  handler(10)
}

# A parameter holding a logical, or its own function's result, is passed
# by: R resolves a call to a function binding only.
with_flag <- function(num = TRUE, now = now()) {
  if (num) num(11)
  now()
}
"#
        .as_bytes(),
    );
    let out = tmp.path().join("g.json");
    cgg()
        .args(["-t", "json", "-o"])
        .arg(&out)
        .arg(tmp.path())
        .assert()
        .success();
    let g: serde_json::Value =
        serde_json::from_str(&fs::read_to_string(&out).unwrap()).unwrap();
    let qn = |id: &serde_json::Value| {
        g["callables"][id.as_str().unwrap()]["qualified_name"]
            .as_str()
            .unwrap()
            .to_string()
    };
    let line = |id: &serde_json::Value| {
        g["callables"][id.as_str().unwrap()]["start_line"]
            .as_u64()
            .unwrap()
    };
    let edges: Vec<(String, String, u64, u64)> = g["edges"]
        .as_array()
        .unwrap()
        .iter()
        .map(|e| {
            (
                qn(&e["src"]),
                qn(&e["dst"]),
                line(&e["dst"]),
                e["site_line"].as_u64().unwrap(),
            )
        })
        .collect();
    let shadowed: Vec<(String, u64)> = g["unresolved"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|u| u["reason"]["stage"] == "shadowed-by-local")
        .map(|u| {
            (
                u["name"].as_str().unwrap().to_string(),
                u["site_line"].as_u64().unwrap(),
            )
        })
        .collect();
    for (name, site) in [
        ("cb", 12),
        ("handler", 13),
        ("made", 22),
        ("later", 29),
        ("handler", 48),
    ] {
        assert!(
            !edges.iter().any(|(_, d, _, l)| d == name && *l == site),
            "{name}() line {site}: {edges:?}"
        );
        assert!(
            shadowed.contains(&(name.to_string(), site)),
            "{name}() line {site}: {shadowed:?}"
        );
    }
    let has = |src: &str, dst: &str, def: u64, site: u64| {
        edges
            .iter()
            .any(|(s, d, dl, l)| s == src && d == dst && *dl == def && *l == site)
    };
    // `(function(x) x) -> step` defines the local `step` it calls.
    assert!(has("with_arrow", "step", 25, 26), "{edges:?}");
    assert!(!has("with_arrow", "step", 5, 26), "{edges:?}");
    // The local function, not the file's `helper` on line 4.
    assert!(has("with_local", "helper", 17, 18), "{edges:?}");
    // A literal number does not hide the function.
    assert!(has("with_literal", "num", 8, 39), "{edges:?}");
    // Before the assignment, and its own value.
    assert!(has("controls", "handler", 3, 46), "{edges:?}");
    assert!(has("controls", "now", 9, 47), "{edges:?}");
    // Parameters holding a logical, or `now()`'s own result.
    assert!(has("with_flag", "num", 8, 54), "{edges:?}");
    assert!(has("with_flag", "now", 9, 55), "{edges:?}");
}

/// WS27: a Julia parameter (positional, keyword, short-form, lambda, `do`
/// block), a local holding a function or a literal, and a `for` variable
/// shadow a same-named function: a call through one is
/// `shadowed-by-local`, never a (wrong, `high`) edge. A `global`
/// assignment, a call after the loop and the assignment's own value reach
/// the file's function.
#[test]
fn julia_parameters_and_locals_shadow_functions() {
    let tmp = TempDir::new().unwrap();
    write(
        tmp.path(),
        "main.jl",
        r#"# Functions whose names the parameters and locals below reuse.
cb(x) = x
handler(x) = x
helper(x) = x
item(x) = x
step(x) = x
err(x) = x
num(x) = x
later(x) = x
now() = 0

# Parameters: positional, keyword, short form, lambda, do block.
function with_param(cb; handler = identity)
    cb(1)
    handler(2)
end
with_short(item) = item(3)
with_lambda(xs) = map(step -> step(4), xs)
function with_do(xs)
    map(xs) do err
        err(5)
    end
end

# Locals: a function, a local function, a literal, a `for` variable.
function with_local()
    helper = x -> x * 2
    helper(6)
end
function with_literal()
    num = 1
    num(7)
end
function with_for(fs)
    for later in fs
        later(8)
    end
    later(9)
end

# A `global` assignment is not a local.
function with_global()
    global step = 1
    step(10)
end

# Positive control: the value sees the function.
function controls()
    now = now()
    now(11)
end

# A parameter's own default still sees the function.
function with_default(handler = handler(12))
    handler
end
"#
        .as_bytes(),
    );
    let out = tmp.path().join("g.json");
    cgg()
        .args(["-t", "json", "-o"])
        .arg(&out)
        .arg(tmp.path())
        .assert()
        .success();
    let g: serde_json::Value =
        serde_json::from_str(&fs::read_to_string(&out).unwrap()).unwrap();
    let qn = |id: &serde_json::Value| {
        g["callables"][id.as_str().unwrap()]["qualified_name"]
            .as_str()
            .unwrap()
            .to_string()
    };
    let edges: Vec<(String, String, u64)> = g["edges"]
        .as_array()
        .unwrap()
        .iter()
        .map(|e| {
            (
                qn(&e["src"]),
                qn(&e["dst"]),
                e["site_line"].as_u64().unwrap(),
            )
        })
        .collect();
    let shadowed: Vec<(String, u64)> = g["unresolved"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|u| u["reason"]["stage"] == "shadowed-by-local")
        .map(|u| {
            (
                u["name"].as_str().unwrap().to_string(),
                u["site_line"].as_u64().unwrap(),
            )
        })
        .collect();
    for (name, site) in [
        ("cb", 14),
        ("handler", 15),
        ("item", 17),
        ("step", 18),
        ("err", 21),
        ("helper", 28),
        ("num", 32),
        ("later", 36),
        ("now", 50),
    ] {
        assert!(
            !edges.iter().any(|(_, d, l)| d == name && *l == site),
            "{name}() line {site}: {edges:?}"
        );
        assert!(
            shadowed.contains(&(name.to_string(), site)),
            "{name}() line {site}: {shadowed:?}"
        );
    }
    for (src, dst, site) in [
        ("with_for", "later", 38),
        ("with_global", "step", 44),
        ("controls", "now", 49),
        ("with_default", "handler", 54),
    ] {
        assert!(
            edges
                .iter()
                .any(|(s, d, l)| s == src && d == dst && *l == site),
            "{src} -> {dst} line {site}: {edges:?}"
        );
    }
}

/// WS27: a Haskell argument pattern, lambda pattern, `case` alternative
/// and pattern guard shadow a same-named top-level function: a call
/// through one is `shadowed-by-local`, never a (wrong, `high`) edge. A
/// `where` function with a top-level twin keeps binding the `where` one,
/// and a call in another clause reaches the top-level one.
#[test]
fn haskell_patterns_and_where_bindings_shadow_functions() {
    let tmp = TempDir::new().unwrap();
    write(
        tmp.path(),
        "Main.hs",
        r#"module Main where

-- Top-level functions whose names the bindings below reuse.
cb x = x
go x = x
step x = x
item x = x
found x = x
alt x = x
done x = x
tmp x = x
now x = x

-- An argument pattern, a lambda, a `do` bind and a `case` alternative.
withArg cb = cb 1
withLambda = \step -> step 2
withDo = do
  item <- pure id
  pure (item 3)
withCase m = case m of
  Just alt -> alt 4
  Nothing -> 0

-- A pattern guard, an expression `let`, a `where` value.
withGuard m
  | Just found <- m = found 5
  | otherwise = 0
withLet = let done = id in done 6
withWhereValue = tmp 7
  where
    tmp = id

-- A `where` function with a top-level twin: calls bind the `where` one.
withWhere x = go x
  where
    go y = y + 1

-- Positive controls: the binding's own scope ends; another clause.
controls = now 8
otherClause = go 9
"#
        .as_bytes(),
    );
    let out = tmp.path().join("g.json");
    cgg()
        .args(["-t", "json", "-o"])
        .arg(&out)
        .arg(tmp.path())
        .assert()
        .success();
    let g: serde_json::Value =
        serde_json::from_str(&fs::read_to_string(&out).unwrap()).unwrap();
    let field =
        |id: &serde_json::Value, f: &str| g["callables"][id.as_str().unwrap()][f].clone();
    let edges: Vec<(String, String, u64, u64)> = g["edges"]
        .as_array()
        .unwrap()
        .iter()
        .map(|e| {
            (
                field(&e["src"], "qualified_name")
                    .as_str()
                    .unwrap()
                    .to_string(),
                field(&e["dst"], "qualified_name")
                    .as_str()
                    .unwrap()
                    .to_string(),
                field(&e["dst"], "start_line").as_u64().unwrap(),
                e["site_line"].as_u64().unwrap(),
            )
        })
        .collect();
    let shadowed: Vec<(String, u64)> = g["unresolved"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|u| u["reason"]["stage"] == "shadowed-by-local")
        .map(|u| {
            (
                u["name"].as_str().unwrap().to_string(),
                u["site_line"].as_u64().unwrap(),
            )
        })
        .collect();
    for (name, site) in [("cb", 15), ("step", 16), ("alt", 21), ("found", 26)] {
        assert!(
            !edges.iter().any(|(_, _, _, l)| *l == site),
            "{name}() line {site}: {edges:?}"
        );
        assert!(
            shadowed.contains(&(name.to_string(), site)),
            "{name}() line {site}: {shadowed:?}"
        );
    }
    let has = |src: &str, def: u64, site: u64| {
        edges
            .iter()
            .any(|(s, _, dl, l)| s == src && *dl == def && *l == site)
    };
    // The `where` `go` (line 36), not the top-level one (line 5).
    assert!(has("Main.withWhere", 36, 34), "{edges:?}");
    assert!(!has("Main.withWhere", 5, 34), "{edges:?}");
    assert!(!shadowed.iter().any(|(n, l)| n == "go" && *l == 34));
    // Another clause, and an unrelated call.
    assert!(has("Main.otherClause", 5, 40), "{edges:?}");
    assert!(has("Main.controls", 12, 39), "{edges:?}");
}

/// WS27: a Clojure parameter, destructured key, `let` and `for` binding,
/// `catch` binding and `letfn` name shadow a same-named function of the
/// namespace: a call through one is `shadowed-by-local`, never a (wrong,
/// `high`) edge. A `binding` var, a `let` init, a qualified call and the
/// code a syntax-quote generates still reach the function.
#[test]
fn clojure_parameters_and_locals_shadow_functions() {
    let tmp = TempDir::new().unwrap();
    let dir = tmp.path().join("src/app");
    fs::create_dir_all(&dir).unwrap();
    write(
        &dir,
        "core.clj",
        r#"(ns app.core)

;; Functions whose names the bindings below reuse.
(defn cb [x] x)
(defn handler [x] x)
(defn item [x] x)
(defn step [x] x)
(defn err [x] x)
(defn helper [x] x)
(defn later [x] x)
(defn stub [x] x)
(defn now [] 0)

;; A parameter, a destructured key, a `let`, a `for`, a `catch`, a `letfn`.
(defn with-param [cb] (cb 1))
(defn with-keys [{:keys [handler]}] (handler 2))
(defn with-let [] (let [item (now)] (item 3)))
(defn with-for [fs] (for [step fs] (step 4)))
(defn with-catch [] (try (now) (catch Exception err (err 5))))
(defn with-letfn [] (letfn [(helper [x] x)] (helper 6)))

;; Not locals: `binding` rebinds the var; the init sees the function; a
;; qualified call; generated code in a syntax-quote.
;; (`later` is rebound below; `binding` does not make it a local.)
(defn with-binding [] (binding [later inc] (later 7)))
(defn with-init [] (let [now (now)] now))
(defn with-qualified [stub] (app.core/stub stub))
(defmacro with-template [cb] `(cb ~cb))
"#
        .as_bytes(),
    );
    let out = tmp.path().join("g.json");
    cgg()
        .args(["-t", "json", "-o"])
        .arg(&out)
        .arg(tmp.path())
        .assert()
        .success();
    let g: serde_json::Value =
        serde_json::from_str(&fs::read_to_string(&out).unwrap()).unwrap();
    let qn = |id: &serde_json::Value| {
        g["callables"][id.as_str().unwrap()]["qualified_name"]
            .as_str()
            .unwrap()
            .to_string()
    };
    let edges: Vec<(String, String, u64)> = g["edges"]
        .as_array()
        .unwrap()
        .iter()
        .map(|e| {
            (
                qn(&e["src"]),
                qn(&e["dst"]),
                e["site_line"].as_u64().unwrap(),
            )
        })
        .collect();
    let shadowed: Vec<(String, u64)> = g["unresolved"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|u| u["reason"]["stage"] == "shadowed-by-local")
        .map(|u| {
            (
                u["name"].as_str().unwrap().to_string(),
                u["site_line"].as_u64().unwrap(),
            )
        })
        .collect();
    for (name, site) in [
        ("cb", 15),
        ("handler", 16),
        ("item", 17),
        ("step", 18),
        ("err", 19),
    ] {
        let dst = format!("app.core/{name}");
        assert!(
            !edges.iter().any(|(_, d, l)| *d == dst && *l == site),
            "{name} line {site}: {edges:?}"
        );
        assert!(
            shadowed.contains(&(name.to_string(), site)),
            "{name} line {site}: {shadowed:?}"
        );
    }
    // A `letfn` name is the local function the form defines (WS37): the
    // call binds it, never the namespace's `helper`.
    assert!(
        edges.iter().any(|(s, d, l)| s == "app.core/with-letfn"
            && d == "app.core/with-letfn.helper"
            && *l == 20),
        "{edges:?}"
    );
    assert!(
        !edges
            .iter()
            .any(|(_, d, l)| d == "app.core/helper" && *l == 20)
    );
    for (src, dst, site) in [
        ("with-binding", "later", 25),
        ("with-init", "now", 26),
        ("with-qualified", "stub", 27),
        ("with-template", "cb", 28),
    ] {
        let (src, dst) = (format!("app.core/{src}"), format!("app.core/{dst}"));
        assert!(
            edges
                .iter()
                .any(|(s, d, l)| *s == src && *d == dst && *l == site),
            "{src} -> {dst} line {site}: {edges:?}"
        );
    }
}

/// WS27: a Nix lambda parameter, formal and `let` binding shadow a
/// same-named function of the file: a call through one is
/// `shadowed-by-local`, never a (wrong, `high`) edge. A `let` function and
/// a `rec` attribute keep their edges, a qualified select is never
/// shadowed, an `inherit` from an import still reaches that file, and two
/// functions' same-named `let` functions each bind their own.
#[test]
fn nix_parameters_and_let_bindings_shadow_functions() {
    let tmp = TempDir::new().unwrap();
    write(
        tmp.path(),
        "lib.nix",
        r#"# A function default.nix inherits through an import.
{ }:
{
  mkPath = x: x;
}
"#
        .as_bytes(),
    );
    write(
        tmp.path(),
        "default.nix",
        r#"{ pkgs, mine, cb ? null, ... }@args:
let
  # A `let` function: calls bind it.
  helper = x: x + 1;
in
rec {
  # Functions whose names the bindings below reuse.
  step = x: x;
  handler = x: x;
  item = x: x;
  fmt = x: x;

  # A `let` function and a `rec` attribute keep their edges.
  useHelper = y: helper y;
  useFmt = y: fmt y;
  # A lambda parameter, a formal set, a `let` inside, the file's formal.
  withParam = step: step 2;
  withFormals = { handler, ... }: handler 3;
  withLet = y: let item = y; in item 4;
  withFileFormal = y: cb y;
  # `with` never shadows a lexical name, nor names one.
  dynamic = y: with pkgs; mkThing y;
  # A qualified select is never shadowed by a local of its last name.
  selected = step: mine.step step;
  # An `inherit` from an import names that file's function.
  withImport = y: let inherit (import ./lib.nix { }) mkPath; in mkPath y;
  # Two functions' own `let` functions of one name: each binds its own.
  twinA = y: let pick = v: v; in pick y;
  twinB = y: let pick = v: v + 1; in pick y;
}
"#
        .as_bytes(),
    );
    let out = tmp.path().join("g.json");
    cgg()
        .args(["-t", "json", "-o"])
        .arg(&out)
        .arg(tmp.path())
        .assert()
        .success();
    let g: serde_json::Value =
        serde_json::from_str(&fs::read_to_string(&out).unwrap()).unwrap();
    let field =
        |id: &serde_json::Value, f: &str| g["callables"][id.as_str().unwrap()][f].clone();
    let edges: Vec<(String, u64, u64)> = g["edges"]
        .as_array()
        .unwrap()
        .iter()
        .map(|e| {
            (
                field(&e["src"], "qualified_name")
                    .as_str()
                    .unwrap()
                    .to_string(),
                field(&e["dst"], "start_line").as_u64().unwrap(),
                e["site_line"].as_u64().unwrap(),
            )
        })
        .collect();
    let shadowed: Vec<(String, u64)> = g["unresolved"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|u| u["reason"]["stage"] == "shadowed-by-local")
        .map(|u| {
            (
                u["name"].as_str().unwrap().to_string(),
                u["site_line"].as_u64().unwrap(),
            )
        })
        .collect();
    for (name, site) in [("step", 17), ("handler", 18), ("item", 19)] {
        assert!(
            !edges.iter().any(|(_, _, l)| *l == site),
            "{name} line {site}: {edges:?}"
        );
        assert!(
            shadowed.contains(&(name.to_string(), site)),
            "{name} line {site}: {shadowed:?}"
        );
    }
    // `let` and `rec` functions, a qualified select, an `inherit` from an
    // import (lib.nix's `mkPath`, line 4), and each twin `pick` its own.
    for (src, def, site) in [
        ("useHelper", 4, 14),
        ("useFmt", 11, 15),
        ("selected", 8, 24),
        ("withImport", 4, 26),
        ("twinA", 28, 28),
        ("twinB", 29, 29),
    ] {
        assert!(
            edges
                .iter()
                .any(|(s, d, l)| s == src && *d == def && *l == site),
            "{src} line {site}: {edges:?}"
        );
    }
}

/// WS27: a Starlark parameter, `lambda` parameter, local and `for` target
/// shadow a same-named function of the file: a call through one is
/// `shadowed-by-local`, never a (wrong, `high`) edge. A nested `def` binds
/// its own, another function reaches the module's, and a default or a
/// keyword argument still sees the module's function.
#[test]
fn starlark_parameters_and_locals_shadow_functions() {
    let tmp = TempDir::new().unwrap();
    write(
        tmp.path(),
        "rules.bzl",
        r#"# Functions whose names the parameters and locals below reuse.
def cb(x):
    return x
def handler(x):
    return x
def item(x):
    return x
def step(x):
    return x
def helper(x):
    return x
def now():
    return 0

# A parameter, a `lambda` parameter, a local, a `for` target.
def with_param(cb):
    return cb(1)
def with_lambda(xs):
    return [f(2) for f in xs] + [(lambda handler: handler(3))(cb)]
def with_local():
    item = now()
    return item(4)
def with_for(fs):
    for step in fs:
        step(5)

# A nested def keeps its edge; another function's call reaches the
# module's `helper`.
def with_nested():
    def helper(x):
        return x + 1
    return helper(6)
def with_module():
    return helper(7)

# A default sees the module's function; a keyword argument binds nothing.
def with_default(v = now()):
    return cb(v, handler = handler)
"#
        .as_bytes(),
    );
    let out = tmp.path().join("g.json");
    cgg()
        .args(["-t", "json", "-o"])
        .arg(&out)
        .arg(tmp.path())
        .assert()
        .success();
    let g: serde_json::Value =
        serde_json::from_str(&fs::read_to_string(&out).unwrap()).unwrap();
    let field =
        |id: &serde_json::Value, f: &str| g["callables"][id.as_str().unwrap()][f].clone();
    let edges: Vec<(String, u64, u64)> = g["edges"]
        .as_array()
        .unwrap()
        .iter()
        .map(|e| {
            (
                field(&e["src"], "qualified_name")
                    .as_str()
                    .unwrap()
                    .to_string(),
                field(&e["dst"], "start_line").as_u64().unwrap(),
                e["site_line"].as_u64().unwrap(),
            )
        })
        .collect();
    let shadowed: Vec<(String, u64)> = g["unresolved"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|u| u["reason"]["stage"] == "shadowed-by-local")
        .map(|u| {
            (
                u["name"].as_str().unwrap().to_string(),
                u["site_line"].as_u64().unwrap(),
            )
        })
        .collect();
    for (name, site) in [("cb", 17), ("handler", 19), ("item", 22), ("step", 25)] {
        assert!(
            !edges.iter().any(|(_, _, l)| *l == site),
            "{name} line {site}: {edges:?}"
        );
        assert!(
            shadowed.contains(&(name.to_string(), site)),
            "{name} line {site}: {shadowed:?}"
        );
    }
    for (src, def, site) in [
        ("with_nested", 30, 32),
        ("with_module", 10, 34),
        ("with_default", 12, 37),
        ("with_default", 2, 38),
        ("with_local", 12, 21),
    ] {
        assert!(
            edges
                .iter()
                .any(|(s, d, l)| s == src && *d == def && *l == site),
            "{src} line {site}: {edges:?}"
        );
    }
}

/// WS27: a Solidity function-typed parameter or local, and one in a `for`
/// body, shadow a same-named function of the contract: a call through one
/// is `shadowed-by-local`, never a (wrong, `high`) edge. A call after the
/// local's block and a member call reach the contract's function.
#[test]
fn solidity_parameters_and_locals_shadow_functions() {
    let tmp = TempDir::new().unwrap();
    write(tmp.path(), "Vault.sol", r#"pragma solidity ^0.8.0;

contract Token {
    constructor(address a) {}
}

contract Vault {
    // Functions whose names the parameters and locals below reuse.
    function cb(uint x) internal pure returns (uint) { return x; }
    function handler(uint x) internal pure returns (uint) { return x; }
    function step(uint x) internal pure returns (uint) { return x; }
    function now2() internal pure returns (uint) { return 0; }

    // A function-typed parameter, a local, a `for`-scoped local.
    function withParam(function(uint) internal pure returns (uint) cb) internal pure returns (uint) {
        return cb(1);
    }
    function withLocal() internal pure returns (uint) {
        function(uint) internal pure returns (uint) handler = step;
        return handler(2);
    }
    function withFor(function(uint) internal pure returns (uint)[] memory fs) internal pure {
        for (uint i = 0; i < fs.length; i++) {
            function(uint) internal pure returns (uint) step = fs[i];
            step(3);
        }
        step(4);
    }

    // A member call is never shadowed; the value sees the function; a
    // local named like a contract does not hide its cast.
    function controls(uint now2) internal pure returns (uint) {
        uint v = this.cb2(now2);
        Token Token2 = Token(address(0));
        return v;
    }
    function cb2(uint x) public pure returns (uint) { return cb(x); }
}
"#.as_bytes());
    let out = tmp.path().join("g.json");
    cgg()
        .args(["-t", "json", "-o"])
        .arg(&out)
        .arg(tmp.path())
        .assert()
        .success();
    let g: serde_json::Value =
        serde_json::from_str(&fs::read_to_string(&out).unwrap()).unwrap();
    let qn = |id: &serde_json::Value| {
        g["callables"][id.as_str().unwrap()]["qualified_name"]
            .as_str()
            .unwrap()
            .to_string()
    };
    let edges: Vec<(String, String, u64)> = g["edges"]
        .as_array()
        .unwrap()
        .iter()
        .map(|e| {
            (
                qn(&e["src"]),
                qn(&e["dst"]),
                e["site_line"].as_u64().unwrap(),
            )
        })
        .collect();
    let shadowed: Vec<(String, u64)> = g["unresolved"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|u| u["reason"]["stage"] == "shadowed-by-local")
        .map(|u| {
            (
                u["name"].as_str().unwrap().to_string(),
                u["site_line"].as_u64().unwrap(),
            )
        })
        .collect();
    for (name, site) in [("cb", 16), ("handler", 20), ("step", 25)] {
        assert!(
            !edges.iter().any(|(_, _, l)| *l == site),
            "{name} line {site}: {edges:?}"
        );
        assert!(
            shadowed.contains(&(name.to_string(), site)),
            "{name} line {site}: {shadowed:?}"
        );
    }
    for (src, dst, site) in [
        ("Vault.withFor", "Vault.step", 27),
        ("Vault.controls", "Vault.cb2", 33),
        ("Vault.cb2", "Vault.cb", 37),
    ] {
        assert!(
            edges
                .iter()
                .any(|(s, d, l)| s == src && d == dst && *l == site),
            "{src} -> {dst} line {site}: {edges:?}"
        );
    }
}

/// WS27: an F# parameter, lambda pattern, `match` and `try … with` rule
/// pattern and local `let` shadow a same-named function of the module: a
/// call through one is `shadowed-by-local`, never a (wrong, `high`) edge.
/// A nested function and the module's same-named one each keep their
/// edge, and a value's own initializer sees the module's function.
#[test]
fn fsharp_parameters_and_locals_shadow_functions() {
    let tmp = TempDir::new().unwrap();
    write(
        tmp.path(),
        "Lib.fs",
        r#"module Lib

// Functions whose names the bindings below reuse.
let cb x = x
let handler x = x
let item x = x
let step x = x
let err x = x
let now () = 0

// A parameter, a lambda, a match rule, a local, a `for` target, `try`.
let withParam cb = cb 1
let withLambda xs = List.map (fun handler -> handler 2) xs
let withMatch o =
    match o with
    | Some item -> item 3
    | None -> 0
let withLocal () =
    let step = now
    step ()
let withTry () =
    try now () with err -> err ()

// A nested function keeps its edge; positional shadowing still picks it.
let withNested x =
    let helper y = y + 1
    helper x
let helper y = y
let useHelper x = helper x

// A qualified call is never shadowed; a value sees the module function.
let withQualified cb = Lib.cb cb
let withValue () =
    let now = now ()
    now
"#
        .as_bytes(),
    );
    let out = tmp.path().join("g.json");
    cgg()
        .args(["-t", "json", "-o"])
        .arg(&out)
        .arg(tmp.path())
        .assert()
        .success();
    let g: serde_json::Value =
        serde_json::from_str(&fs::read_to_string(&out).unwrap()).unwrap();
    let field =
        |id: &serde_json::Value, f: &str| g["callables"][id.as_str().unwrap()][f].clone();
    let edges: Vec<(String, u64, u64)> = g["edges"]
        .as_array()
        .unwrap()
        .iter()
        .map(|e| {
            (
                field(&e["src"], "qualified_name")
                    .as_str()
                    .unwrap()
                    .to_string(),
                field(&e["dst"], "start_line").as_u64().unwrap(),
                e["site_line"].as_u64().unwrap(),
            )
        })
        .collect();
    let shadowed: Vec<(String, u64)> = g["unresolved"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|u| u["reason"]["stage"] == "shadowed-by-local")
        .map(|u| {
            (
                u["name"].as_str().unwrap().to_string(),
                u["site_line"].as_u64().unwrap(),
            )
        })
        .collect();
    // Each site against the line of the module function it reused.
    for (name, def, site) in [
        ("cb", 4, 12),
        ("handler", 5, 13),
        ("item", 6, 16),
        ("step", 7, 20),
        ("err", 8, 22),
    ] {
        assert!(
            !edges.iter().any(|(_, d, l)| *d == def && *l == site),
            "{name} line {site}: {edges:?}"
        );
        assert!(
            shadowed.contains(&(name.to_string(), site)),
            "{name} line {site}: {shadowed:?}"
        );
    }
    for (src, def, site) in [
        ("Lib.withNested", 26, 27),
        ("Lib.useHelper", 28, 29),
        ("Lib.withTry", 9, 22),
        ("Lib.withValue", 9, 34),
    ] {
        assert!(
            edges
                .iter()
                .any(|(s, d, l)| s == src && *d == def && *l == site),
            "{src} line {site}: {edges:?}"
        );
    }
}

/// WS27: in Fortran an array element `a(i)` reads like a call. A local
/// array (declared in any case: `REAL :: Tbl(3)` then `tbl(i)`), a dummy
/// procedure and a statement function shadow a same-named function of
/// another module: a reference through one is `shadowed-by-local`, never
/// a (wrong, `high`) edge. A real call still binds.
#[test]
fn fortran_arrays_dummies_and_statement_functions_shadow_functions() {
    let tmp = TempDir::new().unwrap();
    write(
        tmp.path(),
        "lib.f90",
        r#"! Functions whose names the arrays, dummies and locals in main.f90 reuse.
module lib
contains
  real function weights(i)
    integer :: i
    weights = i
  end function
  real function cb(x)
    real :: x
    cb = x
  end function
  real function tbl(i)
    integer :: i
    tbl = i
  end function
  real function scale(x)
    real :: x
    scale = x
  end function
  real function helper(x)
    real :: x
    helper = x
  end function
end module
"#
        .as_bytes(),
    );
    write(
        tmp.path(),
        "main.f90",
        r#"module app
  use lib
contains
  ! An array, a dummy procedure, an array declared in another case.
  real function use_array(n)
    integer :: n
    real :: weights(10)
    weights = 1.0
    use_array = weights(n)
  end function
  real function use_dummy(cb, x)
    procedure(cb_iface) :: cb
    real :: x
    use_dummy = cb(x)
  end function
  real function use_case(i)
    integer :: i
    REAL :: Tbl(3)
    Tbl = 0.0
    use_case = tbl(i)
  end function
  ! A statement function.
  real function use_stmt(x)
    real :: x, scale
    scale(x) = x * 2.0
    use_stmt = scale(x)
  end function
  ! Positive control: a real call to a module function.
  real function use_call(x)
    real :: x
    use_call = helper(x)
  end function
end module
"#
        .as_bytes(),
    );
    let out = tmp.path().join("g.json");
    cgg()
        .args(["-t", "json", "-o"])
        .arg(&out)
        .arg(tmp.path())
        .assert()
        .success();
    let g: serde_json::Value =
        serde_json::from_str(&fs::read_to_string(&out).unwrap()).unwrap();
    let qn = |id: &serde_json::Value| {
        g["callables"][id.as_str().unwrap()]["qualified_name"]
            .as_str()
            .unwrap()
            .to_string()
    };
    let edges: Vec<(String, String, u64)> = g["edges"]
        .as_array()
        .unwrap()
        .iter()
        .map(|e| {
            (
                qn(&e["src"]),
                qn(&e["dst"]),
                e["site_line"].as_u64().unwrap(),
            )
        })
        .collect();
    let shadowed: Vec<(String, u64)> = g["unresolved"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|u| u["reason"]["stage"] == "shadowed-by-local")
        .map(|u| {
            (
                u["name"].as_str().unwrap().to_string(),
                u["site_line"].as_u64().unwrap(),
            )
        })
        .collect();
    for (name, site) in [("weights", 9), ("cb", 14), ("tbl", 20), ("scale", 26)] {
        assert!(
            !edges.iter().any(|(_, _, l)| *l == site),
            "{name} line {site}: {edges:?}"
        );
        assert!(
            shadowed.contains(&(name.to_string(), site)),
            "{name} line {site}: {shadowed:?}"
        );
    }
    // The statement function's own definition is no call.
    assert!(!edges.iter().any(|(_, _, l)| *l == 25), "{edges:?}");
    assert!(
        edges
            .iter()
            .any(|(s, d, l)| s == "app::use_call" && d == "lib::helper" && *l == 31),
        "{edges:?}"
    );
}

/// WS26b: an OCaml, Haskell or F# function passed as an argument, piped,
/// composed, stored in a record or list, or bound to a name is a
/// reference — live in the dead-code report and a `ref` edge under
/// `--reference-edges` — while the default graph is untouched. A
/// parameter of the same name is not a reference.
#[test]
fn ml_family_function_values_are_references() {
    let tmp = TempDir::new().unwrap();
    write(
        tmp.path(),
        "main.ml",
        b"let mapped x = x + 1\n\
let piped x = x\n\
let stored x = x\n\
let shadowed x = x\n\
let orphan_ml x = x\n\
let use_param shadowed = List.map shadowed [1]\n\
let table () = [ stored ]\n\
let () = ignore (List.map mapped [1] |> List.map piped, table (), use_param)\n",
    );
    write(
        tmp.path(),
        "Main.hs",
        b"module Main where\n\
composedA x = x\n\
composedB x = x\n\
fmapped x = x\n\
viaWhere x = x\n\
orphanHs x = x\n\
main = print (map (composedA . composedB) [1], fmapped <$> Just 1, h 1)\n\
  where h = viaWhere\n",
    );
    write(
        tmp.path(),
        "Program.fs",
        b"module Program\n\
let fsMapped x = x + 1\n\
let fsPiped x = x\n\
let fsInRecord x = x\n\
let fsShadowed x = x\n\
let orphanFs x = x\n\
let useParam fsShadowed = List.map fsShadowed [1]\n\
type R = { F: int -> int }\n\
[<EntryPoint>]\n\
let main argv =\n\
    let r = { F = fsInRecord }\n\
    [1] |> List.map fsMapped |> List.map fsPiped |> ignore\n\
    useParam 1 |> ignore\n\
    r.F 1\n",
    );

    let report = tmp.path().join("dead.json");
    cgg()
        .args([
            "--dead-code",
            "--no-graph",
            "--dead-code-format",
            "json",
            "--dead-code-report",
        ])
        .arg(&report)
        .arg(tmp.path())
        .assert()
        .success();
    let dead = dead_code_qns(&report);
    for live in [
        "mapped",
        "piped",
        "stored",
        "Main.composedA",
        "Main.composedB",
        "Main.fmapped",
        "Main.viaWhere",
        "Program.fsMapped",
        "Program.fsPiped",
        "Program.fsInRecord",
    ] {
        assert!(
            !dead.iter().any(|q| q == live),
            "{live} is referenced as a value, findings: {dead:?}"
        );
    }
    for gone in [
        "shadowed",
        "orphan_ml",
        "Main.orphanHs",
        "Program.fsShadowed",
        "Program.orphanFs",
    ] {
        assert!(
            dead.iter().any(|q| q == gone),
            "{gone} has no reference, findings: {dead:?}"
        );
    }

    let plain = tmp.path().join("p.mmd");
    cgg()
        .arg("-o")
        .arg(&plain)
        .arg(tmp.path())
        .assert()
        .success();
    assert_eq!(
        fs::read_to_string(&plain).unwrap().matches("ref|").count(),
        0
    );
    let refs = tmp.path().join("r.mmd");
    cgg()
        .args(["--reference-edges", "-o"])
        .arg(&refs)
        .arg(tmp.path())
        .assert()
        .success();
    let g = fs::read_to_string(&refs).unwrap();
    assert!(g.matches("ref|").count() >= 5, "{g}");
}

/// WS26b: every F# function binding is a callable — the second binding of
/// `let rec … and …` and a function with a return-type annotation, which
/// the grammar reads as a value pattern — and owns the calls in its body.
#[test]
fn fsharp_and_bindings_and_annotated_functions_are_callables() {
    let tmp = TempDir::new().unwrap();
    write(
        tmp.path(),
        "Lib.fs",
        b"module Lib\n\
let leaf x = x\n\
let rec first x = second x\n\
and second (y: int) : int = leaf y\n\
let annotated (s: int) : int = leaf s\n\
let value = 1\n",
    );
    let out = tmp.path().join("g.json");
    cgg()
        .args(["-t", "json", "-o"])
        .arg(&out)
        .arg(tmp.path())
        .assert()
        .success();
    let g: serde_json::Value =
        serde_json::from_str(&fs::read_to_string(&out).unwrap()).unwrap();
    let qn = |id: &serde_json::Value| {
        g["callables"][id.as_str().unwrap()]["qualified_name"]
            .as_str()
            .unwrap()
            .to_string()
    };
    let edges: Vec<(String, String)> = g["edges"]
        .as_array()
        .unwrap()
        .iter()
        .map(|e| (qn(&e["src"]), qn(&e["dst"])))
        .collect();
    // WS34: a module-level function is named by its module path.
    for (src, dst) in [
        ("Lib.first", "Lib.second"),
        ("Lib.second", "Lib.leaf"),
        ("Lib.annotated", "Lib.leaf"),
    ] {
        assert!(
            edges.iter().any(|(s, d)| s == src && d == dst),
            "{src} -> {dst}: {edges:?}"
        );
    }
    // `second`'s call belongs to `second`, not to `first`.
    assert!(
        !edges
            .iter()
            .any(|(s, d)| s == "Lib.first" && d == "Lib.leaf"),
        "{edges:?}"
    );
    let names: Vec<String> = g["callables"]
        .as_object()
        .unwrap()
        .values()
        .filter_map(|c| c["qualified_name"].as_str().map(str::to_string))
        .collect();
    assert!(
        !names.iter().any(|n| n.rsplit('.').next() == Some("value")),
        "{names:?}"
    );
}

/// WS31: a Go type satisfies an interface by having its methods. A call
/// through an interface-typed field (`s.driver.Get`) keeps the methods of
/// every type whose method set covers the interface live — value and
/// pointer receivers, and methods promoted through an embedded field —
/// while a type missing a method, or holding one with another parameter
/// count, is not credited. Under `--dynamic-dispatch` the declaration →
/// implementation edges are in the graph; the default graph has none.
#[test]
fn go_types_implementing_an_interface_are_live() {
    let tmp = TempDir::new().unwrap();
    write(tmp.path(), "go.mod", b"module example.com/app\n\ngo 1.21\n");
    write(
        tmp.path(),
        "store/driver.go",
        b"package store\n\n\
type Driver interface {\n\
\tGet(key string) (string, error)\n\
\tPut(key, value string) error\n\
\tFlush() error\n\
}\n\n\
type Store struct{ driver Driver }\n\n\
func (s *Store) Lookup(k string) (string, error) {\n\
\ts.driver.Put(k, k)\n\
\ts.driver.Flush()\n\
\treturn s.driver.Get(k)\n\
}\n",
    );
    write(
        tmp.path(),
        "impl/impl.go",
        b"package impl\n\n\
import \"example.com/app/store\"\n\n\
type base struct{}\n\n\
func (b *base) Flush() error { return nil }\n\n\
type Mem struct{ base }\n\n\
func (m Mem) Get(key string) (string, error) { return \"\", nil }\n\
func (m *Mem) Put(key, value string) error    { return nil }\n\n\
type Half struct{}\n\n\
func (h Half) Get(key string) (string, error) { return \"\", nil }\n\
func (h Half) Flush() error                   { return nil }\n\n\
type Odd struct{}\n\n\
func (o Odd) Get(key string) (string, error) { return \"\", nil }\n\
func (o Odd) Put(key string) error            { return nil }\n\
func (o Odd) Flush() error                    { return nil }\n\n\
func main() {\n\
\ts := &store.Store{}\n\
\ts.Lookup(\"k\")\n\
\t_, _, _ = Mem{}, Half{}, Odd{}\n\
}\n",
    );
    let report = tmp.path().join("dead.json");
    cgg()
        .args([
            "--dead-code",
            "--no-graph",
            "--dead-code-format",
            "json",
            "--dead-code-report",
        ])
        .arg(&report)
        .arg(tmp.path())
        .assert()
        .success();
    let dead = dead_code_qns(&report);
    for live in ["impl.Mem.Get", "impl.Mem.Put", "impl.base.Flush"] {
        assert!(
            !dead.iter().any(|q| q == live),
            "{live} implements store.Driver, findings: {dead:?}"
        );
    }
    // (`Odd.Put` is left out: with three candidates the resolver binds
    // `s.driver.Put` by name.)
    for gone in [
        "impl.Half.Get",
        "impl.Half.Flush",
        "impl.Odd.Get",
        "impl.Odd.Flush",
    ] {
        assert!(
            dead.iter().any(|q| q == gone),
            "{gone}'s type does not satisfy store.Driver, findings: {dead:?}"
        );
    }

    let plain = tmp.path().join("p.mmd");
    cgg()
        .arg("-o")
        .arg(&plain)
        .arg(tmp.path())
        .assert()
        .success();
    assert_eq!(
        fs::read_to_string(&plain).unwrap().matches("dyn|").count(),
        0
    );
    let dynamic = tmp.path().join("d.mmd");
    cgg()
        .args(["--dynamic-dispatch", "-o"])
        .arg(&dynamic)
        .arg(tmp.path())
        .assert()
        .success();
    let g = fs::read_to_string(&dynamic).unwrap();
    assert_eq!(g.matches("dyn|").count(), 3, "{g}");
}

/// WS28: a call's argument count (C#, Kotlin, TypeScript) and Swift's
/// argument labels pick among an overload set, cross-file too; an
/// overload set the count narrows to one is one callee, `high` where the
/// lookup is otherwise certain (Java). Same-count overloads stay, at
/// `medium`.
#[test]
fn overloads_narrow_by_argument_count_and_labels() {
    let tmp = TempDir::new().unwrap();
    write(
        tmp.path(),
        "cs/Svc.cs",
        b"namespace App {\n  public class Svc {\n    public void Run() {}\n    public void Run(int a) {}\n    public void Run(int a, int b, int c = 0) {}\n    public void Log(object o) {}\n    public void Log(string s) {}\n  }\n}\n",
    );
    write(
        tmp.path(),
        "cs/Use.cs",
        b"namespace App {\n  public class Use {\n    public void Go(Svc s) {\n      s.Run(1);\n      s.Log(\"a\");\n    }\n  }\n}\n",
    );
    write(
        tmp.path(),
        "kt/Lib.kt",
        b"package app\nclass Lib {\n  fun each(f: (Int) -> Unit) {}\n  fun each(n: Int, f: (Int) -> Unit) {}\n}\n",
    );
    write(
        tmp.path(),
        "kt/Use.kt",
        b"package app\nfun go(l: Lib) {\n  l.each(3) { }\n}\n",
    );
    write(
        tmp.path(),
        "sw/Buf.swift",
        b"final class Buf {\n  init(count: Int) {}\n  init(data: String) {}\n}\n",
    );
    write(
        tmp.path(),
        "sw/Use.swift",
        b"func go() {\n  _ = Buf(count: 2)\n}\n",
    );
    write(
        tmp.path(),
        "java/p/Svc.java",
        b"package p;\npublic class Svc {\n  public void run() {}\n  public void run(int a) {}\n}\n",
    );
    write(
        tmp.path(),
        "java/p/Use.java",
        b"package p;\npublic class Use {\n  void go() {\n    Svc s = new Svc();\n    s.run(1);\n  }\n}\n",
    );
    let out = tmp.path().join("g.json");
    cgg()
        .args(["-t", "json", "-o"])
        .arg(&out)
        .arg(tmp.path())
        .assert()
        .success();
    let g: serde_json::Value =
        serde_json::from_str(&fs::read_to_string(&out).unwrap()).unwrap();
    let field = |id: &serde_json::Value, f: &str| {
        g["callables"][id.as_str().unwrap()][f]
            .as_str()
            .unwrap_or_default()
            .to_string()
    };
    let edges: Vec<(String, String, String)> = g["edges"]
        .as_array()
        .unwrap()
        .iter()
        .map(|e| {
            (
                field(&e["src"], "qualified_name"),
                field(&e["dst"], "signature_hint"),
                e["confidence"].as_str().unwrap().to_string(),
            )
        })
        .collect();
    let to = |src: &str, sig: &str| -> Vec<&str> {
        edges
            .iter()
            .filter(|(s, d, _)| s.ends_with(src) && d.starts_with(sig))
            .map(|(_, _, c)| c.as_str())
            .collect()
    };
    // C#: one argument reaches `Run(int a)` only; `Log` keeps both.
    assert_eq!(to("Use.Go", "public void Run(int a)").len(), 1, "{edges:?}");
    assert!(to("Use.Go", "public void Run()").is_empty(), "{edges:?}");
    assert!(
        to("Use.Go", "public void Run(int a, int b").is_empty(),
        "{edges:?}"
    );
    assert_eq!(to("Use.Go", "public void Log").len(), 2, "{edges:?}");
    // Kotlin: an argument and a trailing lambda are two.
    assert_eq!(to("go", "fun each(n: Int").len(), 1, "{edges:?}");
    assert!(to("go", "fun each(f:").is_empty(), "{edges:?}");
    // Swift: the label picks the initializer.
    assert_eq!(to("go", "init(count: Int)").len(), 1, "{edges:?}");
    assert!(to("go", "init(data: String)").is_empty(), "{edges:?}");
    // Java: an overload set narrowed to one by arity, cross-file, is high.
    assert_eq!(
        to("Use.go", "public void run(int a)"),
        vec!["high"],
        "{edges:?}"
    );
}

/// WS33: a function nested in another function is visible by name only
/// inside it: a bare call in another file never binds it (a Python
/// nested `def`, a Haskell `where` helper), and a local named like it
/// binds it only when the local's initializer calls the function it is
/// nested in (`check = make_checker()`); a local holding something else
/// (`check = other()`) shadows.
#[test]
fn nested_functions_are_not_visible_outside_their_function() {
    let tmp = TempDir::new().unwrap();
    write(
        tmp.path(),
        "lib.py",
        b"def make_checker():\n    def check(x):\n        return x\n    return check\n\ndef other():\n    return 1\n\ndef good():\n    check = make_checker()\n    return check(1)\n\ndef bad():\n    check = other()\n    return check(1)\n",
    );
    write(
        tmp.path(),
        "use.py",
        b"def caller():\n    return check(2)\n",
    );
    write(
        tmp.path(),
        "A.hs",
        b"module A where\nmk n = R { parties = ps }\n  where ps = n\n        parties = 1\n",
    );
    write(
        tmp.path(),
        "B.hs",
        b"module B where\nimport A\ncount r = parties r\n",
    );
    let out = tmp.path().join("g.json");
    cgg()
        .args(["-t", "json", "-o"])
        .arg(&out)
        .arg(tmp.path())
        .assert()
        .success();
    let g: serde_json::Value =
        serde_json::from_str(&fs::read_to_string(&out).unwrap()).unwrap();
    let qn = |id: &serde_json::Value| {
        g["callables"][id.as_str().unwrap()]["qualified_name"]
            .as_str()
            .unwrap()
            .to_string()
    };
    let edges: Vec<(String, String)> = g["edges"]
        .as_array()
        .unwrap()
        .iter()
        .map(|e| (qn(&e["src"]), qn(&e["dst"])))
        .collect();
    let has =
        |s: &str, d: &str| edges.iter().any(|(a, b)| a.ends_with(s) && b.ends_with(d));
    assert!(has("good", "make_checker.check"), "{edges:?}");
    assert!(!has("bad", "make_checker.check"), "{edges:?}");
    assert!(!has("caller", "make_checker.check"), "{edges:?}");
    assert!(!has("count", "parties"), "{edges:?}");
}

/// WS34: an F# `Mod.f` call reaches the `f` of the module that path names
/// — written whole, relative to an `open`, or through the file's own
/// namespace — never a same-named `f` of another module; a library
/// module (`List.map`) stays outside the tree.
#[test]
fn fsharp_module_qualified_calls_reach_their_module() {
    let tmp = TempDir::new().unwrap();
    write(
        tmp.path(),
        "AddA.fs",
        b"module App.CodeFixes.AddA\n\nlet fix (x: int) = x + 1\nlet map f xs = xs\n",
    );
    write(
        tmp.path(),
        "AddB.fs",
        b"module App.CodeFixes.AddB\n\nlet fix (x: int) = x + 2\n",
    );
    write(
        tmp.path(),
        "Ns.fs",
        b"namespace N.S\n\nmodule Mod =\n    let h z = z\n",
    );
    write(
        tmp.path(),
        "Use.fs",
        b"module App.Use\nopen App.CodeFixes\n\nlet run () =\n    let d = AddA.fix 4 + N.S.Mod.h 3\n    let e = List.map id [1]\n    d\n",
    );
    let out = tmp.path().join("g.json");
    cgg()
        .args(["-t", "json", "-o"])
        .arg(&out)
        .arg(tmp.path())
        .assert()
        .success();
    let g: serde_json::Value =
        serde_json::from_str(&fs::read_to_string(&out).unwrap()).unwrap();
    let qn = |id: &serde_json::Value| {
        g["callables"][id.as_str().unwrap()]["qualified_name"]
            .as_str()
            .unwrap()
            .to_string()
    };
    let edges: Vec<(String, String, String)> = g["edges"]
        .as_array()
        .unwrap()
        .iter()
        .map(|e| {
            (
                qn(&e["src"]),
                qn(&e["dst"]),
                e["confidence"].as_str().unwrap().to_string(),
            )
        })
        .collect();
    let to = |d: &str| -> Vec<&str> {
        edges
            .iter()
            .filter(|(s, t, _)| s == "App.Use.run" && t == d)
            .map(|(_, _, c)| c.as_str())
            .collect()
    };
    assert_eq!(to("App.CodeFixes.AddA.fix"), vec!["high"], "{edges:?}");
    assert_eq!(to("N.S.Mod.h"), vec!["high"], "{edges:?}");
    // Near misses: the other module's `fix`, and an in-tree `map` for
    // the library's `List.map`.
    assert!(to("App.CodeFixes.AddB.fix").is_empty(), "{edges:?}");
    assert!(to("App.CodeFixes.AddA.map").is_empty(), "{edges:?}");
}

/// Same rendering as [`cpp_edges`]; the graph shape is language-agnostic.
fn py_edges(tmp: &Path) -> Vec<(String, String, String)> {
    cpp_edges(tmp)
}

#[test]
fn namespace_package_import_binds_the_file_it_names() {
    // PEP 420: no `__init__.py` anywhere above `pkg/`. The module table
    // only knows bare stems, so `import pkg.helpers` +
    // `pkg.helpers.f()` used to fall through to the same-name fan-out
    // and bind `pkg/other.py`'s `f` beside the right one. The written
    // path is the module the call goes through.
    let tmp = TempDir::new().unwrap();
    write(tmp.path(), "pkg/helpers.py", b"def f(x):\n    return x\n");
    write(tmp.path(), "pkg/other.py", b"def f(y):\n    return y\n");
    write(
        tmp.path(),
        "main.py",
        b"import pkg.helpers\nimport pkg.other\n\ndef run():\n    return pkg.helpers.f(1)\n",
    );
    let edges = py_edges(tmp.path());
    let to = |d: &str| -> Vec<&str> {
        edges
            .iter()
            .filter(|(s, t, _)| s.ends_with("run") && t.contains(d))
            .map(|(_, _, c)| c.as_str())
            .collect()
    };
    assert_eq!(to("f@helpers.py"), vec!["high"], "edges: {edges:?}");
    assert!(to("f@other.py").is_empty(), "edges: {edges:?}");
}

#[test]
fn python_method_beats_same_named_free_function_in_fanout() {
    // `demo.load_model(...)` through an untyped receiver: a module-level
    // function of the same name is unreachable through a value, and it
    // was exactly the false partner the duck-typed fan-out bound beside
    // the method.
    let tmp = TempDir::new().unwrap();
    write(
        tmp.path(),
        "model.py",
        b"def load_model(name):\n    return name\n",
    );
    write(
        tmp.path(),
        "app.py",
        b"class Demo:\n    def load_model(self, name):\n        return name\n",
    );
    write(
        tmp.path(),
        "ui.py",
        b"def run(demo):\n    return demo.load_model('g1')\n",
    );
    let edges = py_edges(tmp.path());
    let to = |d: &str| {
        edges
            .iter()
            .filter(|(s, t, _)| s.ends_with("run") && t.contains(d))
            .count()
    };
    assert_eq!(to("Demo.load_model@app.py"), 1, "edges: {edges:?}");
    assert_eq!(to("load_model@model.py"), 0, "edges: {edges:?}");
}

#[test]
fn constructor_qualifier_picks_its_own_class() {
    // `sampler = pkg.samplers.Sampler(...)` types the receiver `Sampler`
    // and carries the module. Two same-named classes pool into one
    // bare-owner bucket; the qualifier rules the foreign copy out.
    let tmp = TempDir::new().unwrap();
    write(
        tmp.path(),
        "pkg/samplers.py",
        b"class Sampler:\n    def sample(self, noise):\n        return noise\n",
    );
    write(
        tmp.path(),
        "nodes.py",
        b"class Sampler:\n    def sample(self, model):\n        return model\n",
    );
    write(
        tmp.path(),
        "main.py",
        b"import pkg.samplers\n\ndef run(model):\n    sampler = pkg.samplers.Sampler(model)\n    return sampler.sample(model)\n",
    );
    let edges = py_edges(tmp.path());
    let to = |d: &str| {
        edges
            .iter()
            .filter(|(s, t, _)| s.ends_with("run") && t.contains(d))
            .count()
    };
    assert_eq!(to("Sampler.sample@samplers.py"), 1, "edges: {edges:?}");
    assert_eq!(to("Sampler.sample@nodes.py"), 0, "edges: {edges:?}");
}

/// TypeScript: a class field's declared type, a constructor parameter
/// property's and a `new T()` initializer's type `this.<field>.m()`, so
/// the call reaches that class's `m` and not a same-named method of
/// another class.
#[test]
fn typescript_this_fields_type_their_calls() {
    let tmp = TempDir::new().unwrap();
    write(
        tmp.path(),
        "repo.ts",
        b"export class UserRepo { save() { return 1; } }\n\
          export class OrderRepo { save() { return 2; } }\n\
          export class Cache { save() { return 3; } }\n",
    );
    write(
        tmp.path(),
        "svc.ts",
        b"import { UserRepo, OrderRepo, Cache } from './repo';\n\
          export class Svc {\n\
          \x20 private orders: OrderRepo;\n\
          \x20 private cache = new Cache();\n\
          \x20 constructor(private readonly users: UserRepo) {}\n\
          \x20 a() { return this.users.save(); }\n\
          \x20 b() { return this.orders.save(); }\n\
          \x20 c() { return this.cache.save(); }\n\
          }\n",
    );
    let out = cgg().args(["-t", "json"]).arg(tmp.path()).output().unwrap();
    assert!(out.status.success());
    let g: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    let qn = |id: &serde_json::Value| {
        g["callables"][id.as_str().unwrap()]["qualified_name"]
            .as_str()
            .unwrap()
            .to_string()
    };
    let mut e: Vec<(String, String)> = g["edges"]
        .as_array()
        .unwrap()
        .iter()
        .map(|e| (qn(&e["src"]), qn(&e["dst"])))
        .filter(|(s, _)| s.starts_with("Svc."))
        .collect();
    e.sort();
    assert_eq!(
        e,
        vec![
            ("Svc.a".to_string(), "UserRepo.save".to_string()),
            ("Svc.b".to_string(), "OrderRepo.save".to_string()),
            ("Svc.c".to_string(), "Cache.save".to_string()),
        ]
    );
}

/// A `this.<field>` call typed with an in-tree class whose base chain
/// leaves the tree (an imported base, a mixin `extends M(Base)`) and that
/// declares no such member keeps its untyped reading; a class whose chain
/// is all in the tree refuses it; `Partial<T>` is read as `T`.
#[test]
fn typescript_this_fields_with_open_base_chains() {
    let tmp = TempDir::new().unwrap();
    write(
        tmp.path(),
        "lib.ts",
        b"import { RepoLib } from '@pkg/libs';
          export class ScheduleRepo { findDetailed() { return 1; } }
          export class PrismaRepo extends RepoLib { own() { return 2; } }
          export const Mixin = (B: any) => class MixinClass extends B { addFields() { return 3; } };
          export class Editor extends Mixin(Object) { mine() { return 4; } }
          export class Closed { a() { return 5; } }
",
    );
    write(
        tmp.path(),
        "svc.ts",
        b"import { PrismaRepo, Editor, Closed } from './lib';
          export class Svc {
            constructor(private readonly repo: PrismaRepo, private ed: Partial<Editor>, private c: Closed) {}
            x() { this.repo.findDetailed(); this.repo.own(); }
            y() { this.ed.addFields(); this.ed.mine(); }
            z() { this.c.findDetailed(); }
          }
",
    );
    let out = cgg().args(["-t", "json"]).arg(tmp.path()).output().unwrap();
    assert!(out.status.success());
    let g: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    let qn = |id: &serde_json::Value| {
        g["callables"][id.as_str().unwrap()]["qualified_name"]
            .as_str()
            .unwrap()
            .to_string()
    };
    let mut e: Vec<(String, String, String)> = g["edges"]
        .as_array()
        .unwrap()
        .iter()
        .map(|e| {
            (
                qn(&e["src"]),
                qn(&e["dst"]),
                e["confidence"].as_str().unwrap().to_string(),
            )
        })
        .collect();
    e.sort();
    let s = |a: &str, b: &str, c: &str| (a.to_string(), b.to_string(), c.to_string());
    assert_eq!(
        e,
        vec![
            s("Svc.x", "PrismaRepo.own", "high"),
            s("Svc.x", "ScheduleRepo.findDetailed", "medium"),
            s("Svc.y", "Editor.mine", "high"),
            s("Svc.y", "MixinClass.addFields", "medium"),
        ]
    );
}

/// The contributor's hand-labelled QL pairs (PR #31), corrected at
/// landing to QL's own semantics: `B.super.m()` is `B`'s definition, and
/// an unqualified `super.m()` two bases declare is ambiguous. Asserts the
/// whole edge set, not a sample.
#[test]
fn ql_golden_resolver_edges_and_forbidden_pairs() {
    let tmp = TempDir::new().unwrap();
    let files: &[(&str, &str)] = &[
        ("lib/Util.qll", "predicate ping(int x) { x = 1 }\n"),
        ("lib/Alt.qll", "predicate ping(int x) { x = 2 }\n"),
        (
            "lib/Base.qll",
            "class Base {\n  string tag() { result = \"base\" }\n  string rooted() { result = \"root\" }\n}\n",
        ),
        (
            "lib/A.qll",
            "class ARoot { string who() { result = \"a\" } }\nclass Container extends ARoot { }\n",
        ),
        (
            "lib/B.qll",
            "class BRoot { string who() { result = \"b\" } }\nclass Container extends BRoot { }\n",
        ),
        (
            "lib/Impl.qll",
            "import Base\nclass Container extends Base {\n  override string tag() { result = \"impl\" }\n}\n",
        ),
        (
            "lib/Derived.qll",
            "import A\nimport B\nimport Impl\nclass Derived extends Impl::Container, Base {\n  override string tag() { result = super.tag() }\n  string plain() { result = super.tag() }\n  string qualified() { result = Impl::Container.super.tag() }\n  string qualifiedRooted() { result = Impl::Container.super.rooted() }\n  string viaTyped(B::Container c) { result = c.who() }\n  string viaTypedDerived(Impl::Container c) { result = c.tag() }\n}\n",
        ),
        (
            "lib/Both.qll",
            "import A\nimport B\nclass Both extends A::Container, B::Container {\n  string plain() { result = super.who() }\n  string qualified() { result = B::Container.super.who() }\n}\n",
        ),
        (
            "lib/AliasMod.qll",
            "module Make {\n  class Root { string t() { result = \"r\" } }\n  class C extends Root { }\n}\n",
        ),
        (
            "lib/UseAlias.qll",
            "import AliasMod\nprivate module Impl = Make;\nclass D extends Impl::C {\n  override string t() { result = Impl::C.super.t() }\n}\n",
        ),
        (
            "q/Alias.ql",
            "import Util as U\nfrom int x where U::ping(x) select x\n",
        ),
        (
            "q/Inner.ql",
            "private import Outer::Inner\nfrom int x where Inner::ping(x) select x\n",
        ),
        (
            "lib/Outer.qll",
            "module Inner {\n  predicate ping(int x) { x = 3 }\n}\n",
        ),
        (
            "q/Missing.ql",
            "import semmle.code.java.Missing as M\nfrom int x where M::ping(x) select x\n",
        ),
        (
            "q/Forms.ql",
            "import Util\nfrom int x\nwhere x = count(int y | y = 1) and (x.(string)) = \"s\" and Util::ping(x)\nselect x, Util::ping(x)\n",
        ),
        (
            "q/Recovered.ql",
            "overlay[local?]\nmodule;\n\nprivate import Util\nprivate import Base\n\npragma[nomagic]\npredicate shelf(int y) { y = 1 }\n\nclass Holder extends Base {\n  override string tag() { result = super.tag() }\n  pragma[inline]\n  string unrooted() { result = \"u\" }\n}\n",
        ),
    ];
    for (name, body) in files {
        write(tmp.path(), name, body.as_bytes());
    }
    let out = cgg().args(["-t", "json"]).arg(tmp.path()).output().unwrap();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let g: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    let qn = |id: &serde_json::Value| {
        g["callables"][id.as_str().unwrap()]["qualified_name"]
            .as_str()
            .unwrap()
            .to_string()
    };
    let mut edges: Vec<(String, String, String)> = g["edges"]
        .as_array()
        .unwrap()
        .iter()
        .map(|e| {
            (
                qn(&e["src"]),
                qn(&e["dst"]),
                e["confidence"].as_str().unwrap().to_string(),
            )
        })
        .collect();
    edges.sort();
    let s = |a: &str, b: &str, c: &str| (a.to_string(), b.to_string(), c.to_string());
    let want = vec![
        s("Alias::select", "Util::ping", "high"),
        // An unqualified `super.who()` with two bases declaring `who` is
        // ambiguous (QL wants `B::Container.super.who()`): both, medium.
        s("Both::Both::plain", "A::ARoot::who", "medium"),
        s("Both::Both::plain", "B::BRoot::who", "medium"),
        s("Both::Both::qualified", "B::BRoot::who", "high"),
        s("Derived::Derived::plain", "Impl::Container::tag", "high"),
        // `B.super.m()` is `m` as `B` defines it: `Impl::Container`
        // overrides `tag`, so its own definition, not `Base`'s.
        s(
            "Derived::Derived::qualified",
            "Impl::Container::tag",
            "high",
        ),
        s(
            "Derived::Derived::qualifiedRooted",
            "Base::Base::rooted",
            "high",
        ),
        s("Derived::Derived::tag", "Impl::Container::tag", "high"),
        s("Derived::Derived::viaTyped", "B::BRoot::who", "high"),
        s(
            "Derived::Derived::viaTypedDerived",
            "Impl::Container::tag",
            "high",
        ),
        s("Forms::select", "Util::ping", "high"),
        s("Forms::select", "Util::ping", "high"),
        s("Inner::select", "Outer::Inner::ping", "high"),
        s("Recovered::Holder::tag", "Base::Base::tag", "high"),
        s("UseAlias::D::t", "AliasMod::Make::Root::t", "high"),
    ];
    assert_eq!(edges, want, "full edge set");
    // Quiet the unused-closure warning while naming every forbidden pair
    // explicitly: none of these may be in `edges`.
    for f in [
        ("Derived::Derived::qualified", "Base::Base::tag"),
        ("Derived::Derived::tag", "Base::Base::tag"),
        ("Derived::Derived::plain", "Base::Base::tag"),
        ("Both::Both::qualified", "A::ARoot::who"),
        ("Derived::Derived::viaTyped", "A::ARoot::who"),
        ("Missing::select", "Util::ping"),
        ("Missing::select", "Alt::ping"),
        ("Forms::select", "Alt::ping"),
    ] {
        assert!(
            !edges.iter().any(|(a, b, _)| a == f.0 && b == f.1),
            "forbidden {f:?} in {edges:?}"
        );
    }
    assert!(
        !edges
            .iter()
            .any(|(_, b, _)| b.ends_with("::count") || b.ends_with("::string")),
        "cast/aggregate became an edge: {edges:?}"
    );
}

/// QL fixups at landing (PR #31), one wrong edge each:
/// * arity: `src/1`, `src/2` and `src/3` are three predicates, and a call
///   binds only the one its argument count names;
/// * casts: `s.(A).who()` and `((B)s).who()` are typed receivers;
/// * `super.who()` with two bases declaring `who` is ambiguous (medium),
///   while `A.super.who()` is `A`'s own `who` (high);
/// * a member predicate is never a bare-name import (`pick()` in a query
///   reaches no class's `pick`), and a chained untyped receiver is fanned
///   out by name under `--fanout-cap` (seven `toString`s: refused).
#[test]
fn ql_arity_casts_super_and_the_fanout_cap() {
    let tmp = TempDir::new().unwrap();
    write(
        tmp.path(),
        "lib/Base.qll",
        b"class A extends string {\n  A() { this = \"a\" }\n  string who() { result = \"A\" }\n  string get() { result = this }\n}\n\
class B extends string {\n  B() { this = \"b\" }\n  string who() { result = \"B\" }\n}\n\
class C extends A, B {\n  C() { this = \"c\" }\n  override string who() { result = super.who() }\n\
  string viaQual() { result = A.super.who() }\n\
  string castCall(string s) { result = s.(A).who() and result = ((B)s).who() }\n\
  string chained() { result = this.get().toString() }\n}\n\
predicate src(string x) { x = \"1\" }\n\
predicate src(string x, string y) { x = y }\n\
predicate src(string x, string y, int z) { x = y and z = 1 }\n",
    );
    for i in 1..=7 {
        write(
            tmp.path(),
            &format!("lib/T{i}.qll"),
            format!(
                "class T{i} extends string {{ T{i}() {{ this = \"{i}\" }} \
                 string toString() {{ result = \"t{i}\" }} string pick() {{ result = \"p{i}\" }} }}\n"
            )
            .as_bytes(),
        );
    }
    write(
        tmp.path(),
        "q/Use.ql",
        b"import lib.Base\nimport lib.T1\nimport lib.T2\nimport lib.T3\nimport lib.T4\n\
import lib.T5\nimport lib.T6\nimport lib.T7\nfrom string s\n\
where src(s, \"x\") and src(s)\nselect s, pick()\n",
    );
    let out = cgg().args(["-t", "json"]).arg(tmp.path()).output().unwrap();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let g: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    let node = |id: &serde_json::Value| {
        let c = &g["callables"][id.as_str().unwrap()];
        format!(
            "{}@{}",
            c["qualified_name"].as_str().unwrap(),
            c["start_line"].as_u64().unwrap()
        )
    };
    let mut edges: Vec<(String, String, String)> = g["edges"]
        .as_array()
        .unwrap()
        .iter()
        .map(|e| {
            (
                node(&e["src"]),
                node(&e["dst"]),
                e["confidence"].as_str().unwrap().to_string(),
            )
        })
        .collect();
    edges.sort();
    edges.dedup();
    let s = |a: &str, b: &str, c: &str| (a.to_string(), b.to_string(), c.to_string());
    assert_eq!(
        edges,
        vec![
            s("Base::C::castCall@14", "Base::A::who@3", "high"),
            s("Base::C::castCall@14", "Base::B::who@8", "high"),
            s("Base::C::chained@15", "Base::A::get@4", "high"),
            s("Base::C::viaQual@13", "Base::A::who@3", "high"),
            s("Base::C::who@12", "Base::A::who@3", "medium"),
            s("Base::C::who@12", "Base::B::who@8", "medium"),
            s("Use::select@9", "Base::src@17", "high"),
            s("Use::select@9", "Base::src@18", "high"),
        ],
        "full edge set"
    );
}

/// QL scope: an unqualified call is the predicate of the innermost
/// enclosing module or class declaring the name, never a sibling
/// module's (each `Stage` of a data-flow library declares `fwdFlow`).
#[test]
fn ql_unqualified_call_takes_the_innermost_enclosing_declaration() {
    let tmp = TempDir::new().unwrap();
    write(
        tmp.path(),
        "lib/Stages.qll",
        b"predicate step(int x) { x = 0 }\n\
module Stage1 {\n  predicate step(int x) { x = 1 }\n  predicate fwd(int x) { step(x) }\n}\n\
module Stage2 {\n  predicate step(int x) { x = 2 }\n  predicate fwd(int x) { step(x) }\n}\n\
module Stage3 {\n  predicate fwd(int x) { step(x) }\n}\n\
class K extends int {\n  K() { this = 1 }\n  int step() { result = 3 }\n  int use() { result = step() }\n}\n",
    );
    let out = cgg().args(["-t", "json"]).arg(tmp.path()).output().unwrap();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let g: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    let qn = |id: &serde_json::Value| {
        g["callables"][id.as_str().unwrap()]["qualified_name"]
            .as_str()
            .unwrap()
            .to_string()
    };
    let mut edges: Vec<(String, String)> = g["edges"]
        .as_array()
        .unwrap()
        .iter()
        .map(|e| (qn(&e["src"]), qn(&e["dst"])))
        .collect();
    edges.sort();
    let s = |a: &str, b: &str| (a.to_string(), b.to_string());
    assert_eq!(
        edges,
        vec![
            s("Stages::K::use", "Stages::K::step"),
            s("Stages::Stage1::fwd", "Stages::Stage1::step"),
            s("Stages::Stage2::fwd", "Stages::Stage2::step"),
            s("Stages::Stage3::fwd", "Stages::step"),
        ]
    );
}

/// QL scope across packs: every language's library repeats file and
/// class names (`RegExpTracking::regExpSource`, `Expr::getType`). A call
/// binds the copy the caller's imports reach, and a type only another
/// pack declares binds nothing (it used to bind the other pack's).
#[test]
fn ql_calls_bind_the_copy_in_import_scope() {
    let tmp = TempDir::new().unwrap();
    for lang in ["py", "rb"] {
        write(
            tmp.path(),
            &format!("{lang}/lib/{lang}/RegExpTracking.qll"),
            b"predicate regExpSource(int x) { x = 1 }\n",
        );
        write(
            tmp.path(),
            &format!("{lang}/lib/{lang}/Expr.qll"),
            b"class Expr extends int { Expr() { this = 1 } int getType() { result = 2 } }\n",
        );
    }
    write(
        tmp.path(),
        "rb/lib/rb/Aliases.qll",
        b"predicate aliased(int x) { x = 1 }\n",
    );
    write(
        tmp.path(),
        "py/lib/py/Common.qll",
        b"module Aliases { predicate aliased(int x) { x = 2 } }\n",
    );
    write(
        tmp.path(),
        "rb/lib/rb/Only.qll",
        b"class OnlyRb extends int { OnlyRb() { this = 1 } int m() { result = 1 } }\n",
    );
    write(
        tmp.path(),
        "py/src/Q.ql",
        b"import py.RegExpTracking as RegExpTracking\nimport py.Expr\nimport Aliases\n\
from Expr e, int i\nwhere RegExpTracking::regExpSource(i) and e.getType() = i and i.(OnlyRb).m() = 1 \
and aliased(i)\nselect e\n",
    );
    let out = cgg().args(["-t", "json"]).arg(tmp.path()).output().unwrap();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let g: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    let node = |id: &serde_json::Value| {
        let c = &g["callables"][id.as_str().unwrap()];
        let path = g["files"][c["file"].as_str().unwrap()]["path"]
            .as_str()
            .unwrap()
            .to_string();
        format!("{}@{path}", c["qualified_name"].as_str().unwrap())
    };
    let mut edges: Vec<(String, String)> = g["edges"]
        .as_array()
        .unwrap()
        .iter()
        .map(|e| {
            (
                node(&e["dst"]),
                e["confidence"].as_str().unwrap().to_string(),
            )
        })
        .collect();
    edges.sort();
    // The two copies of `Expr` share a qualified name; the import says
    // which one `Expr e` is.
    assert_eq!(edges.len(), 2, "{edges:?}");
    assert!(
        edges[0].0.starts_with("Expr::Expr::getType@")
            && edges[0].0.ends_with("py/lib/py/Expr.qll")
            && edges[0].1 == "high",
        "{edges:?}"
    );
    assert!(
        edges[1].0.starts_with("RegExpTracking::regExpSource@")
            && edges[1].0.ends_with("py/lib/py/RegExpTracking.qll")
            && edges[1].1 == "high",
        "{edges:?}"
    );
    assert!(
        edges.iter().all(|(d, _)| !d.contains("rb/lib")),
        "a copy outside the import scope: {edges:?}"
    );
}

/// QL types and modules whose names are no file's stem (a class `Sink`
/// in `Flow.qll`, a module declared inside an imported file, a
/// parameterised module, a type alias, a module alias of an
/// instantiation, a module parameter) are the tree's: reached through a
/// typed variable, `this`, a cast or a `M::p()` path, never refused as
/// an external module. A member call never binds a classless predicate,
/// a member of a primitive is built in, a predicate parameter shadows a
/// same-named predicate, and a type the tree does not declare stays
/// external.
#[test]
fn ql_types_and_modules_named_apart_from_their_files() {
    let tmp = TempDir::new().unwrap();
    write(
        tmp.path(),
        "lib/Flow.qll",
        b"class Sink extends string {\n  Sink() { this = \"s\" }\n  string describe() { result = \"d\" }\n}\n\
module Inner {\n  predicate deep() { any() }\n}\n\
signature module Sig {\n  predicate cfgp();\n}\n\
module Make<Sig Cfg> {\n  predicate inst() { Cfg::cfgp() }\n}\n\
module MakeP<pick/1 q> {\n  predicate r(int y) { q(y) }\n}\n\
signature predicate pick(int x);\n\
class SinkAlias = Sink;\n\
predicate toString(int x) { x = 1 }\n\
predicate q(int x) { x = 2 }\n\
class Other extends string {\n  Other() { this = \"o\" }\n  string foo() { result = \"f\" }\n}\n",
    );
    write(
        tmp.path(),
        "lib/Sub.qll",
        b"import lib.Flow\n\
class SubSink extends Sink {\n  string more() { result = this.describe() }\n}\n",
    );
    write(
        tmp.path(),
        "q/Use.ql",
        b"import lib.Flow\nimport lib.Sub\n\
module Cfg implements Sig { predicate cfgp() { any() } }\n\
module N = MakeP<q/1>;\n\
from Sink s, string t, SinkAlias a, SubSink b, Undeclared u\n\
where s.describe() = t and t.toString() = \"x\" and Inner::deep() and Make<Cfg>::inst()\n\
  and N::r(1) and a.describe() = t and t.(Sink).describe() = \"y\" and b.more() = t\n\
  and s.describe().toString() = t and u.foo() = t\n\
select s\n",
    );
    let out = cgg().args(["-t", "json"]).arg(tmp.path()).output().unwrap();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let g: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    let qn = |id: &serde_json::Value| {
        let c = &g["callables"][id.as_str().unwrap()];
        format!(
            "{}@{}",
            c["qualified_name"].as_str().unwrap(),
            c["start_line"].as_u64().unwrap()
        )
    };
    let mut edges: Vec<(String, String, String)> = g["edges"]
        .as_array()
        .unwrap()
        .iter()
        .map(|e| {
            (
                qn(&e["src"]),
                qn(&e["dst"]),
                e["confidence"].as_str().unwrap().to_string(),
            )
        })
        .collect();
    edges.sort();
    edges.dedup();
    let s = |a: &str, b: &str, c: &str| (a.to_string(), b.to_string(), c.to_string());
    assert_eq!(
        edges,
        vec![
            // `Cfg::` in `Make<Sig Cfg>` is the signature's declaration.
            s("Flow::Make::inst@12", "Flow::Sig::cfgp@9", "high"),
            // `this.describe()` inherited across files.
            s("Sub::SubSink::more@3", "Flow::Sink::describe@3", "high"),
            s("Use::select@5", "Flow::Inner::deep@6", "high"),
            s("Use::select@5", "Flow::Make::inst@12", "high"),
            // `module N = MakeP<q/1>; N::r(1)`.
            s("Use::select@5", "Flow::MakeP::r@15", "high"),
            // `s.describe()`, the cast `t.(Sink).describe()` and
            // `a.describe()` through the alias `SinkAlias = Sink`.
            s("Use::select@5", "Flow::Sink::describe@3", "high"),
            s("Use::select@5", "Sub::SubSink::more@3", "high"),
            // Not `t.toString()` (a primitive's member), not the chain's
            // `.toString()` (a member call is never the classless
            // `toString`), not `q(y)` in `MakeP` (its predicate
            // parameter), not `u.foo()` (`Undeclared` is no tree type).
        ],
        "full edge set"
    );
    // `t.toString()` on a `string` is a stdlib call: no unresolved record.
    let prim_site = use_ql_site(&tmp, "t.toString()");
    assert!(
        !g["unresolved"]
            .as_array()
            .unwrap()
            .iter()
            .any(|u| { u["site_byte"].as_u64() == Some(prim_site) }),
        "primitive member left an unresolved record"
    );
    // The alias site is bound itself, not only the other `describe()`s.
    let use_ql = std::fs::read_to_string(tmp.path().join("q/Use.ql")).unwrap();
    let alias_site = use_ql.find("a.describe()").unwrap() as u64 + 2;
    assert!(
        g["edges"].as_array().unwrap().iter().any(|e| {
            e["site_byte"].as_u64() == Some(alias_site)
                && qn(&e["dst"]).starts_with("Flow::Sink::describe")
        }),
        "alias receiver unbound"
    );
    // A signature predicate is a type, never a callable; a signature
    // module's predicate is a declaration.
    let callables: Vec<(&str, bool)> = g["callables"]
        .as_object()
        .unwrap()
        .values()
        .map(|c| {
            (
                c["qualified_name"].as_str().unwrap(),
                c["attributes"]
                    .as_array()
                    .is_some_and(|a| a.iter().any(|x| x == "abstract")),
            )
        })
        .collect();
    assert!(
        !callables.iter().any(|(q, _)| *q == "Flow::pick"),
        "{callables:?}"
    );
    assert!(
        callables.contains(&("Flow::Sig::cfgp", true)),
        "{callables:?}"
    );
    assert!(
        callables.contains(&("Use::Cfg::cfgp", false)),
        "{callables:?}"
    );
}

/// Byte of the callee name of `call` (`recv.name(`) in `q/Use.ql`.
fn use_ql_site(tmp: &TempDir, call: &str) -> u64 {
    let src = std::fs::read_to_string(tmp.path().join("q/Use.ql")).unwrap();
    (src.find(call).unwrap() + call.find('.').unwrap() + 1) as u64
}

/// A receiver typed by a signature or a module parameter calls whichever
/// instantiation is applied: an instantiation's body is never `high`.
/// The signature's own declaration is, when it is the one candidate.
#[test]
fn ql_signature_typed_receivers_are_never_high() {
    let tmp = TempDir::new().unwrap();
    write(
        tmp.path(),
        "Impl.qll",
        b"signature module StageParam {\n  class Ap {\n    int length();\n  }\n}\n\
module Stage<StageParam Param> {\n  import Param\n\n  int lowerBound(Ap ap) { result = ap.length() }\n}\n\
module Stage2Param implements StageParam {\n  class Ap extends boolean {\n    int length() { this = false and result = 0 }\n  }\n}\n\
module Make<StageParam P> {\n  int viaParam(P::Ap ap) { result = ap.length() }\n}\n",
    );
    let out = cgg().args(["-t", "json"]).arg(tmp.path()).output().unwrap();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let g: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    let qn = |id: &serde_json::Value| {
        g["callables"][id.as_str().unwrap()]["qualified_name"]
            .as_str()
            .unwrap()
            .to_string()
    };
    let mut edges: Vec<(String, String, String, String)> = g["edges"]
        .as_array()
        .unwrap()
        .iter()
        .map(|e| {
            (
                qn(&e["src"]),
                qn(&e["dst"]),
                e["confidence"].as_str().unwrap().to_string(),
                e["uncertain"].as_str().unwrap_or("").to_string(),
            )
        })
        .collect();
    edges.sort();
    let s = |a: &str, b: &str, c: &str, d: &str| {
        (a.to_string(), b.to_string(), c.to_string(), d.to_string())
    };
    assert_eq!(
        edges,
        vec![
            // `P::Ap` is `StageParam::Ap`: its declaration is the callee.
            s(
                "Impl::Make::viaParam",
                "Impl::StageParam::Ap::length",
                "high",
                ""
            ),
            // `Ap` is `Param::Ap` through `import Param`: the signature's
            // declaration or an instantiation's body, never one for sure.
            s(
                "Impl::Stage::lowerBound",
                "Impl::Stage2Param::Ap::length",
                "medium",
                "candidates"
            ),
            s(
                "Impl::Stage::lowerBound",
                "Impl::StageParam::Ap::length",
                "medium",
                "candidates"
            ),
        ]
    );
}

#[test]
fn non_ql_super_and_namespace_controls_still_resolve() {
    let tmp = TempDir::new().unwrap();
    write(
        tmp.path(),
        "pkg/Base.java",
        b"package pkg; public class Base { public void p() {} }\n",
    );
    write(
        tmp.path(),
        "pkg/Child.java",
        b"package pkg; public class Child extends Base { public void p() { super.p(); } }\n",
    );
    write(
        tmp.path(),
        "pkg/Other.java",
        b"package pkg; public class Other { public void p() {} }\n",
    );
    write(
        tmp.path(),
        "b.h",
        b"#pragma once\nstruct B { void f(); };\n",
    );
    write(
        tmp.path(),
        "d.h",
        b"#pragma once\n#include \"b.h\"\nstruct D : B { void f(); };\n",
    );
    write(tmp.path(), "b.cc", b"#include \"b.h\"\nvoid B::f() {}\n");
    write(
        tmp.path(),
        "d.cc",
        b"#include \"d.h\"\nvoid D::f() { B::f(); }\n",
    );
    let out = cgg().args(["-t", "json"]).arg(tmp.path()).output().unwrap();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let g: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    let qn = |id: &serde_json::Value| {
        g["callables"][id.as_str().unwrap()]["qualified_name"]
            .as_str()
            .unwrap()
            .to_string()
    };
    let edges: Vec<(String, String, String)> = g["edges"]
        .as_array()
        .unwrap()
        .iter()
        .map(|e| {
            (
                qn(&e["src"]),
                qn(&e["dst"]),
                e["confidence"].as_str().unwrap().to_string(),
            )
        })
        .collect();
    let has = |s: &str, d: &str, c: &str| {
        edges
            .iter()
            .any(|(a, b, x)| a.ends_with(s) && b.ends_with(d) && x == c)
    };
    assert!(
        has("Child.p", "Base.p", "high"),
        "java super missing: {edges:?}"
    );
    assert!(
        !edges
            .iter()
            .any(|(a, b, _)| a.ends_with("Child.p") && b.ends_with("Other.p"))
    );
    assert!(
        has("D::f", "B::f", "high"),
        "c++ namespace call missing: {edges:?}"
    );
}

/// `(src file, src qn, dst file, dst qn, confidence)` for every edge of a
/// `-t json` run over `dir`, paths relative to it.
fn file_edges(dir: &Path) -> Vec<(String, String, String, String, String)> {
    let out = dir.join("g.json");
    cgg()
        .args(["-t", "json", "-o"])
        .arg(&out)
        .arg(dir)
        .assert()
        .success();
    let g: serde_json::Value =
        serde_json::from_str(&fs::read_to_string(&out).unwrap()).unwrap();
    let node = |id: &serde_json::Value| {
        let c = &g["callables"][id.as_str().unwrap()];
        let file = g["files"][c["file"].as_str().unwrap()]["path"]
            .as_str()
            .unwrap()
            .to_string();
        let rel = Path::new(&file)
            .strip_prefix(dir)
            .map(|p| p.to_string_lossy().replace('\\', "/"))
            .unwrap_or(file);
        (rel, c["qualified_name"].as_str().unwrap().to_string())
    };
    g["edges"]
        .as_array()
        .unwrap()
        .iter()
        .map(|e| {
            let (sf, sq) = node(&e["src"]);
            let (df, dq) = node(&e["dst"]);
            (
                sf,
                sq,
                df,
                dq,
                e["confidence"].as_str().unwrap().to_string(),
            )
        })
        .collect()
}

#[test]
fn starlark_load_labels_name_files_from_the_workspace_root_and_the_package() {
    let tmp = TempDir::new().unwrap();
    let d = tmp.path();
    write(d, "WORKSPACE", b"");
    write(d, "a.bzl", b"def f():\n    pass\n");
    // A decoy of the same file name in another package.
    write(d, "other/a.bzl", b"def f():\n    pass\n");
    write(d, "p/BUILD", b"");
    write(d, "p/lib.bzl", b"def g():\n    pass\n");
    write(d, "q/lib.bzl", b"def g():\n    pass\n");
    // `//:a.bzl` is the root package's file; `:lib.bzl` the loading
    // file's package's.
    write(
        d,
        "p/sub/c.bzl",
        b"load(\"//:a.bzl\", \"f\")\nload(\"//p:lib.bzl\", \"g\")\ndef h():\n    f()\n    g()\n",
    );
    write(
        d,
        "p/u.bzl",
        b"load(\":lib.bzl\", \"g\")\ndef u():\n    g()\n",
    );
    // Another repository's label names nothing in the tree.
    write(
        d,
        "x.bzl",
        b"load(\"@ext//p:lib.bzl\", \"g\")\ndef x():\n    g()\n",
    );
    let edges = file_edges(d);
    let has = |sq: &str, df: &str, dq: &str| {
        edges
            .iter()
            .any(|(_, s, f, q, c)| s == sq && f == df && q == dq && c == "high")
    };
    assert!(has("h", "a.bzl", "f"), "{edges:#?}");
    assert!(has("h", "p/lib.bzl", "g"), "{edges:#?}");
    assert!(has("u", "p/lib.bzl", "g"), "{edges:#?}");
    for (s, _, f, _, _) in edges.iter().map(|e| (&e.1, (), &e.2, (), ())) {
        assert!(
            !(f == "other/a.bzl" || f == "q/lib.bzl") || s == "x",
            "a decoy bound: {edges:#?}"
        );
    }
    assert!(
        !edges.iter().any(|e| e.1 == "x" && e.4 == "high"),
        "an external label bound in the tree: {edges:#?}"
    );
}

#[test]
fn python_constructor_through_an_import_alias_types_its_own_module() {
    // `import p.m as mm` / `from p import m as m2`: the receiver typed
    // `mm.Tool()` is `p.m.Tool`, not every class named `Tool` — with or
    // without `p/__init__.py` (PEP 420).
    for init in [false, true] {
        let tmp = TempDir::new().unwrap();
        let d = tmp.path();
        let class = b"class Tool:\n    def work(self):\n        pass\n";
        write(d, "p/m.py", class);
        write(d, "q/m.py", class);
        if init {
            write(d, "p/__init__.py", b"");
            write(d, "q/__init__.py", b"");
        }
        write(
            d,
            "w.py",
            b"import p.m as mm\nfrom p import m as m2\n\ndef w():\n    t = mm.Tool()\n    t.work()\n\ndef v():\n    t = m2.Tool()\n    t.work()\n",
        );
        let edges = file_edges(d);
        for caller in ["w.w", "w.v"] {
            let to: Vec<&str> = edges
                .iter()
                .filter(|e| e.1 == caller && e.3.ends_with("Tool.work"))
                .map(|e| e.2.as_str())
                .collect();
            assert_eq!(to, ["p/m.py"], "init={init} {caller}: {edges:#?}");
        }
    }
}

#[test]
fn julia_using_brings_a_module_into_scope_and_import_does_not() {
    let tmp = TempDir::new().unwrap();
    let d = tmp.path();
    write(
        d,
        "foo.jl",
        b"module Foo\nexport f\nf() = 1\nsel() = 2\nend\n",
    );
    write(d, "bar.jl", b"module Bar\nf() = 10\nsel() = 20\nend\n");
    // `using Foo`: `f` is Foo's, never Bar's.
    write(d, "use.jl", b"using Foo\na() = f()\n");
    // `using .Foo`: the same, written relative.
    write(d, "rel.jl", b"using .Foo\nb() = f()\n");
    // `using Foo: sel`: the one name selected.
    write(d, "sel.jl", b"using Foo: sel\nc() = sel()\n");
    // `import Foo`: only the module name.
    write(d, "imp.jl", b"import Foo\nd() = f()\n");
    let edges = file_edges(d);
    let to = |caller: &str| -> Vec<(String, String)> {
        edges
            .iter()
            .filter(|e| e.1 == caller)
            .map(|e| (e.2.clone(), e.3.clone()))
            .collect()
    };
    let foo = |q: &str| vec![("foo.jl".to_string(), q.to_string())];
    assert_eq!(to("a"), foo("Foo.f"), "{edges:#?}");
    assert_eq!(to("b"), foo("Foo.f"), "{edges:#?}");
    assert_eq!(to("c"), foo("Foo.sel"), "{edges:#?}");
    // `import Foo` puts no name of Foo in scope: at most the by-name
    // fallback's guess, never an import-anchored binding.
    assert!(
        !edges.iter().any(|e| e.1 == "d" && e.4 == "high"),
        "`import Foo` bound a bare `f` as certain: {edges:#?}"
    );
}

#[test]
fn scala_explicit_import_binds_only_that_package_type() {
    let tmp = TempDir::new().unwrap();
    let d = tmp.path();
    write(
        d,
        "p/P.scala",
        b"package p\nobject Util { def f(): Unit = {} }\n",
    );
    write(
        d,
        "q/Q.scala",
        b"package q\nobject Util { def f(): Unit = {} }\n",
    );
    // Both packages' files in one directory too: the package, not the
    // path, decides.
    write(
        d,
        "flat/P2.scala",
        b"package p2\nobject Tool { def g(): Unit = {} }\n",
    );
    write(
        d,
        "flat/Q2.scala",
        b"package q2\nobject Tool { def g(): Unit = {} }\n",
    );
    write(
        d,
        "m/M.scala",
        b"package m\nimport p.Util\nimport p2.Tool\nobject M {\n  def b(): Unit = { Util.f() }\n  def c(): Unit = { Tool.g() }\n  def e(): Unit = {\n    import q2.Tool._\n    g()\n  }\n}\n",
    );
    // An import of a package the tree does not have binds nothing in it.
    write(
        d,
        "n/N.scala",
        b"package n\nimport r.Util\nobject N {\n  def b(): Unit = { Util.f() }\n}\n",
    );
    let edges = file_edges(d);
    let to = |caller: &str| -> Vec<String> {
        edges
            .iter()
            .filter(|e| e.1 == caller)
            .map(|e| e.2.clone())
            .collect()
    };
    assert_eq!(to("M::b"), ["p/P.scala"], "{edges:#?}");
    assert_eq!(to("M::c"), ["flat/P2.scala"], "{edges:#?}");
    assert_eq!(to("M::e"), ["flat/Q2.scala"], "{edges:#?}");
    assert!(to("N::b").is_empty(), "{edges:#?}");
}

/// A test harness's global object (`cy`, `Cypress`, `vi`, …) is the
/// library's: `cy.intercept()` in a Cypress support file is refused as
/// `external-module` (attributed to `cypress`), never name-matched onto
/// an in-tree `intercept` method; chained calls off it too.
#[test]
fn js_harness_global_receivers_are_external() {
    let tmp = TempDir::new().unwrap();
    let dir = tmp.path();
    write(
        dir,
        "src/interceptor.ts",
        b"export class AuthInterceptor {\n  intercept(req: any) { return req; }\n  click() { return 1; }\n  fn() { return 2; }\n}\n",
    );
    write(
        dir,
        "cypress/support/commands.ts",
        b"export function stubApi() {\n  cy.intercept('GET', '/api/**', { statusCode: 200 });\n  cy.get('[data-cy=go]').click();\n  Cypress.Commands.add('login', () => {});\n}\n",
    );
    write(
        dir,
        "src/setup.test.ts",
        b"export function mocks() {\n  return vi.fn();\n}\n",
    );
    let (dsts, ext) = edges_and_external(dir, "stubApi");
    assert!(
        dsts.is_empty(),
        "cy.* reaches nothing in the tree: {dsts:?}"
    );
    // `Cypress.Commands.add` has no in-tree candidate to refuse: it is
    // left external, and `--externals` names its library (externals.rs).
    for (name, lib) in [("intercept", "cypress"), ("click", "cypress")] {
        assert!(
            ext.contains(&(name.to_string(), lib.to_string())),
            "{name} through the harness global is {lib}'s: {ext:?}"
        );
    }
    let (dsts, ext) = edges_and_external(dir, "mocks");
    assert!(
        dsts.is_empty(),
        "vi.fn() reaches nothing in the tree: {dsts:?}"
    );
    assert!(
        ext.contains(&("fn".to_string(), "vitest".to_string())),
        "{ext:?}"
    );
}

/// A Cypress custom command the run registers is project code: `cy.x()`,
/// or `.x()` chained off `cy`, reaches the function some file registers
/// with `Cypress.Commands.add("x", f)` (never a same-named method of the
/// tree: `Button.click`, `LoginPage.login`), and a built-in another file
/// overwrites (`request`) reaches the wrapper. A commented-out
/// registration does not count, and an unregistered name stays
/// Cypress's.
#[test]
fn a_registered_cypress_command_reaches_its_registration() {
    let tmp = TempDir::new().unwrap();
    let dir = tmp.path();
    write(
        dir,
        "src/button.ts",
        b"export class Button {\n  click() { return 1; }\n}\nexport class LoginPage {\n  login() { return 2; }\n}\nexport class ApiClient {\n  request() { return 3; }\n}\n",
    );
    write(
        dir,
        "cypress/support/process.ts",
        b"export function visitProcess(name: string) {\n  return cy.visit('/p/' + name);\n}\n\
          Cypress.Commands.add('visitProcess', visitProcess);\n\
          // Cypress.Commands.add('login', (email, password) => { ... })\n\
          /* Cypress.Commands.add(\"login\", login) */\n\
          Cypress.Commands.overwrite('request', (orig, ...args) => orig(...args));\n",
    );
    write(
        dir,
        "cypress/e2e/process.cy.ts",
        b"export function opens() {\n  cy.visitProcess('a');\n  cy.get('b').visitProcess('c');\n  cy.get('d').click();\n  cy.login();\n  cy.request('/api');\n}\n",
    );
    let (mut dsts, ext) = edges_and_external(dir, "opens");
    dsts.dedup();
    assert_eq!(
        dsts,
        vec!["handler_at_7".to_string(), "visitProcess".to_string()],
        "only the registered command and the overwrite wrapper reach the tree"
    );
    for name in ["click", "login", "request"] {
        assert!(
            ext.contains(&(name.to_string(), "cypress".to_string())),
            "{name} is not a registered command: {ext:?}"
        );
    }
    assert!(!ext.iter().any(|(n, _)| n == "visitProcess"), "{ext:?}");
}

/// A file that binds the harness name itself keeps the ordinary reading:
/// a parameter, a module-level `const`, or an import of that name.
#[test]
fn a_bound_harness_name_keeps_its_reading() {
    let tmp = TempDir::new().unwrap();
    let dir = tmp.path();
    write(
        dir,
        "src/interceptor.ts",
        b"export class AuthInterceptor {\n  intercept(req: any) { return req; }\n}\n",
    );
    write(
        dir,
        "src/param.ts",
        b"export function viaParam(cy: any) {\n  cy.intercept('x');\n}\n",
    );
    write(
        dir,
        "src/module.ts",
        b"import { AuthInterceptor } from './interceptor';\nconst cy = new AuthInterceptor();\nexport function viaConst() {\n  cy.intercept('x');\n}\n",
    );
    write(
        dir,
        "src/helpers.ts",
        b"import { AuthInterceptor } from './interceptor';\nexport const cy = new AuthInterceptor();\n",
    );
    write(
        dir,
        "src/imported.ts",
        b"import { cy } from './helpers';\nexport function viaImport() {\n  cy.intercept('x');\n}\n",
    );
    for caller in ["viaParam", "viaConst", "viaImport"] {
        let (dsts, ext) = edges_and_external(dir, caller);
        assert_eq!(
            dsts,
            vec!["AuthInterceptor.intercept".to_string()],
            "{caller}: a bound `cy` is not Cypress's"
        );
        assert!(
            !ext.iter().any(|(_, lib)| lib == "cypress"),
            "{caller}: {ext:?}"
        );
    }
}

/// A module- or package-level instance of a dependency's class, declared
/// in one file and used from another (`import { redis } from "./db"`,
/// `from db import hub`, a Go `var` of the package in a file that does not
/// import the type's package), is the dependency's: `external-module`,
/// never fanned out by name. An instance of an in-tree class, or a
/// binding the declaring module rebinds, keeps the old reading.
#[test]
fn module_instances_of_a_dependency_are_external_from_other_files() {
    let tmp = TempDir::new().unwrap();
    let util_js = b"export function fetchAll(x) { return x; }\nexport class Other { fetchAll(x) { return x; } }\n";
    write(tmp.path(), "js/util.js", util_js);
    write(
        tmp.path(),
        "js/db.js",
        b"import Redis from \"ioredis\";\nimport { Other } from \"./util\";\nexport const redis = new Redis();\nexport const local = new Other();\n",
    );
    write(
        tmp.path(),
        "js/handler.js",
        b"import { redis, local } from \"./db\";\nexport function load(k) { return redis.fetchAll(k); }\nexport function loadLocal(k) { return local.fetchAll(k); }\n",
    );
    write(
        tmp.path(),
        "py/util.py",
        b"def emit_signal(x):\n    return x\n\nclass Other:\n    def emit_signal(self, x):\n        return x\n",
    );
    write(
        tmp.path(),
        "py/db.py",
        b"from fancypy import Hub\nfrom werkzeug.local import LocalProxy\n\nhub = Hub()\nmoved = Hub()\nmoved = make()\nproxied = LocalProxy(lambda: Hub())\nnamed: Hub = LocalProxy(lambda: Hub())\n",
    );
    write(
        tmp.path(),
        "py/main.py",
        b"from db import hub, moved, proxied, named\n\ndef go():\n    hub.emit_signal(1)\n\ndef again():\n    moved.emit_signal(1)\n\ndef via_proxy():\n    proxied.emit_signal(1)\n\ndef via_named():\n    named.emit_signal(1)\n",
    );
    write(tmp.path(), "go.mod", b"module example.com/app\n\ngo 1.21\n");
    write(
        tmp.path(),
        "util/util.go",
        b"package util\n\ntype Store struct{}\n\nfunc (s *Store) FetchAll(k string) string { return k }\n\ntype Other struct{}\n\nfunc (o *Other) FetchAll(k string) string { return k }\n",
    );
    write(
        tmp.path(),
        "app/db.go",
        b"package app\n\nimport \"github.com/ext/redis\"\n\nvar c = redis.NewClient()\n",
    );
    write(
        tmp.path(),
        "app/main.go",
        b"package app\n\nfunc load() { c.FetchAll(\"k\") }\n\nfunc shadowed(c interface{ FetchAll(string) string }) { c.FetchAll(\"k\") }\n",
    );
    let e = cpp_edges(tmp.path());
    let to = |src: &str| -> Vec<String> {
        e.iter()
            .filter(|(s, d, _)| {
                s == src
                    && (d.to_lowercase().contains("fetchall")
                        || d.contains("emit_signal"))
            })
            .map(|(_, d, c)| format!("{d} {c}"))
            .collect()
    };
    // A proxy's annotation names what it stands for (`via_named`).
    for f in ["load", "main.go", "main.via_named", "app.load"] {
        assert_eq!(to(f), Vec::<String>::new(), "{f}");
    }
    // An in-tree instance from another module keeps the by-name reading.
    assert_eq!(to("loadLocal"), vec!["Other.fetchAll@util.js medium"]);
    // `moved` is bound twice in its module: no one instance; a proxy
    // with no annotation stands for something unknown.
    for f in ["main.again", "main.via_proxy"] {
        assert_eq!(to(f), vec!["util.Other.emit_signal@util.py medium"], "{f}");
    }
    let (_, ext) = edges_and_external(tmp.path(), "load");
    let mods = |name: &str| -> Vec<String> {
        let mut v: Vec<String> = ext
            .iter()
            .filter(|(n, _)| n == name)
            .map(|(_, m)| m.clone())
            .collect();
        v.sort();
        v
    };
    assert_eq!(mods("fetchAll"), vec!["ioredis"]);
    assert_eq!(mods("emit_signal"), vec!["fancypy", "fancypy"]);
    assert_eq!(mods("FetchAll"), vec!["github.com/ext/redis"]);
}

/// What a module-level binding does not type: an object the file hangs
/// function members on (a namespace built with `new Object()`), whose
/// calls keep their reading of those members, and a computed TypeScript
/// type (`ReturnType<typeof make>`), which names no class.
#[test]
fn js_ts_module_level_namespaces_and_computed_types_stay_untyped() {
    let tmp = TempDir::new().unwrap();
    write(
        tmp.path(),
        "ns.js",
        b"var detector = new Object();\ndetector.offset = function (d) { return d; };\nfunction run() { return detector.offset(1); }\n",
    );
    write(
        tmp.path(),
        "sub.ts",
        b"export class Sub { emit(x: string) { return x; } }\nexport function makeSub() { return new Sub(); }\nlet subscriber: ReturnType<typeof makeSub>;\nexport function init() { subscriber = makeSub(); }\nexport function fire() { subscriber.emit(\"a\"); }\n",
    );
    let e = cpp_edges(tmp.path());
    let to = |src: &str, name: &str| -> Vec<String> {
        e.iter()
            .filter(|(s, d, _)| s == src && d.contains(name))
            .map(|(_, d, c)| format!("{d} {c}"))
            .collect()
    };
    assert_eq!(to("run", "offset"), vec!["offset@ns.js medium"]);
    assert_eq!(to("fire", "emit"), vec!["Sub.emit@sub.ts medium"]);
}

/// A Rust crate calls only into itself and its dependency closure: in a
/// workspace where `store` has no dependencies, an untyped `c.peek()` there
/// never binds a sibling crate's `Meter::peek`, while `app`, which depends
/// on both, reaches both. A dev-dependency counts for the crate's
/// `tests/` target only, and a dependency reached through another crate
/// (`app` → `mid` → `leaf`) counts too.
#[test]
fn rust_candidates_stay_inside_the_dependency_closure() {
    let tmp = TempDir::new().unwrap();
    let t = tmp.path();
    write(t, "Cargo.toml", b"[workspace]\nmembers = [\"*\"]\n");
    write(
        t,
        "store/Cargo.toml",
        b"[package]\nname = \"store\"\nversion = \"0.1.0\"\n\n\
          [dev-dependencies]\nextras = { path = \"../extras\" }\n",
    );
    write(
        t,
        "store/src/lib.rs",
        b"pub struct Cache;\nimpl Cache {\n    pub fn peek(&self) -> u32 { 1 }\n}\n\
          pub fn look(cs: Vec<u32>) {\n    for c in cs {\n        c.peek();\n    }\n}\n",
    );
    write(
        t,
        "store/tests/it.rs",
        b"fn probe(ms: Vec<u32>) {\n    for m in ms {\n        m.peek();\n    }\n}\n",
    );
    write(
        t,
        "extras/Cargo.toml",
        b"[package]\nname = \"extras\"\nversion = \"0.1.0\"\n",
    );
    write(
        t,
        "extras/src/lib.rs",
        b"pub struct Meter;\nimpl Meter {\n    pub fn peek(&self) -> u32 { 2 }\n}\n",
    );
    write(
        t,
        "leaf/Cargo.toml",
        b"[package]\nname = \"leaf\"\nversion = \"0.1.0\"\n",
    );
    write(
        t,
        "leaf/src/lib.rs",
        b"pub struct Gauge;\nimpl Gauge {\n    pub fn peek(&self) -> u32 { 3 }\n}\n",
    );
    write(
        t,
        "mid/Cargo.toml",
        b"[package]\nname = \"mid\"\nversion = \"0.1.0\"\n\n\
          [target.'cfg(unix)'.dependencies]\nleaf.path = \"../leaf\"\n",
    );
    write(t, "mid/src/lib.rs", b"pub fn noop() {}\n");
    write(
        t,
        "app/Cargo.toml",
        b"[package]\nname = \"app\"\nversion = \"0.1.0\"\n\n[dependencies]\n\
          store = { path = \"../store\" }\nmeters = { package = \"extras\", path = \"../extras\" }\n\
          mid = { path = \"../mid\" }\n",
    );
    write(
        t,
        "app/src/main.rs",
        b"fn main() {\n    let x = make();\n    x.peek();\n}\nfn make() -> u32 { 0 }\n",
    );
    let edges = edge_confidences(t);
    let callees = |src: &str| -> Vec<String> {
        let mut v: Vec<String> = edges
            .iter()
            .filter(|(s, _, _)| s == src)
            .map(|(_, d, _)| d.clone())
            .collect();
        v.sort();
        v
    };
    assert_eq!(
        callees("store::look"),
        vec!["store::Cache::peek"],
        "{edges:?}"
    );
    assert_eq!(
        confidence_of(&edges, "store::look", "store::Cache::peek"),
        "medium",
        "narrowed by crate scope, never more certain than the set"
    );
    assert_eq!(
        callees("store::tests::it::probe"),
        vec!["extras::Meter::peek", "store::Cache::peek"],
        "a tests/ target reaches its dev-dependencies"
    );
    assert_eq!(
        callees("app::main"),
        vec![
            "app::make",
            "extras::Meter::peek",
            "leaf::Gauge::peek",
            "store::Cache::peek"
        ],
        "a renamed dependency and a dependency's own dependency count"
    );
}

/// `x.m()` is a Rust method call: it runs a method taking `self`, never a
/// free function or an associated function without a receiver, whatever
/// their names. An `async fn` method (labelled a function) still counts.
/// A path call (`util::label()`) is not a method call and keeps them.
#[test]
fn rust_method_call_never_binds_a_free_function() {
    let tmp = TempDir::new().unwrap();
    let t = tmp.path();
    write(
        t,
        "Cargo.toml",
        b"[package]\nname = \"app\"\nversion = \"0.1.0\"\n",
    );
    write(
        t,
        "src/lib.rs",
        b"pub mod status;\npub mod util;\npub mod run;\n",
    );
    write(
        t,
        "src/status.rs",
        b"pub struct Status;\nimpl Status {\n    pub fn label(&self) -> &'static str { \"s\" }\n\
          pub async fn fetch(&self) -> u32 { 1 }\n    pub fn build() -> Self { Status }\n}\n",
    );
    write(
        t,
        "src/util.rs",
        b"pub fn label() -> &'static str { \"u\" }\npub fn fetch() -> u32 { 2 }\n\
          pub fn build() -> u32 { 3 }\n",
    );
    write(
        t,
        "src/run.rs",
        b"pub fn go(sts: Vec<u32>) {\n    for st in sts {\n        st.label();\n        st.fetch();\n        st.build();\n    }\n}\n",
    );
    let edges = edge_confidences(t);
    let callees: std::collections::BTreeSet<&str> = edges
        .iter()
        .filter(|(s, _, _)| s == "app::run::go")
        .map(|(_, d, _)| d.as_str())
        .collect();
    assert_eq!(
        callees,
        ["app::status::Status::fetch", "app::status::Status::label"]
            .into_iter()
            .collect(),
        "{edges:?}"
    );
}

/// An `Option<T>` field reached through a borrow, an adapter, a `match`
/// or an `.unwrap()` is a `T`: each form binds `Cache`'s method only,
/// never the same-named method of another type. The field itself stays
/// an `Option`, so `self.cache.is_some()` is not `Cache::is_some`.
#[test]
fn rust_option_field_payload_types_its_binding() {
    let tmp = TempDir::new().unwrap();
    let t = tmp.path();
    write(
        t,
        "Cargo.toml",
        b"[package]\nname = \"app\"\nversion = \"0.1.0\"\n",
    );
    write(
        t,
        "src/lib.rs",
        b"pub mod meter;\n\
pub struct Cache;\n\
impl Cache {\n\
    pub fn peek(&self) -> u32 { 1 }\n\
    pub fn fill(&mut self, x: u32) -> bool { x > 3 }\n\
    pub fn is_some(&self) -> bool { true }\n\
}\n\
pub struct Tiered { cache: Option<Cache>, boxed: Option<Box<Cache>> }\n\
impl Tiered {\n\
    pub fn by_ref(&self) -> u32 {\n\
        if let Some(c) = &self.cache { return c.peek(); }\n\
        match self.cache.as_ref() { Some(c) => c.peek(), None => 0 }\n\
    }\n\
    pub fn by_mut(&mut self, x: u32) -> bool {\n\
        if let Some(c) = self.cache.as_mut() { return c.fill(x); }\n\
        let c = self.cache.as_mut().unwrap();\n\
        c.fill(x)\n\
    }\n\
    pub fn chained(&mut self) -> u32 {\n\
        let d = self.boxed.as_deref().expect(\"boxed\");\n\
        d.peek() + self.cache.as_ref().unwrap().peek()\n\
    }\n\
    pub fn container(&self) -> bool { self.cache.is_some() }\n\
}\n",
    );
    write(
        t,
        "src/meter.rs",
        b"pub struct Meter;\nimpl Meter {\n    pub fn peek(&self) -> u32 { 2 }\n\
          pub fn fill(&mut self, _x: u32) -> bool { false }\n\
          pub fn is_some(&self) -> bool { false }\n}\n",
    );
    let edges = edge_confidences(t);
    let callees = |src: &str| -> std::collections::BTreeSet<&str> {
        edges
            .iter()
            .filter(|(s, _, _)| s == src)
            .map(|(_, d, _)| d.as_str())
            .collect()
    };
    assert_eq!(
        callees("app::Tiered::by_ref"),
        ["app::Cache::peek"].into(),
        "{edges:?}"
    );
    assert_eq!(
        callees("app::Tiered::by_mut"),
        ["app::Cache::fill"].into(),
        "{edges:?}"
    );
    assert_eq!(
        callees("app::Tiered::chained"),
        ["app::Cache::peek"].into(),
        "{edges:?}"
    );
    assert!(
        !callees("app::Tiered::container").contains("app::Cache::is_some"),
        "the field is an Option, not its payload: {edges:?}"
    );
}

/// A module path call through a module's `pub use` (`views::build` with
/// `pub use model::build;` in `views/mod.rs`, a file defining nothing
/// itself) binds the one item re-exported there, at `high` like any
/// call a `use` anchors; a same-named function of another crate the
/// caller depends on is not a candidate.
#[test]
fn rust_module_path_call_follows_the_modules_pub_use() {
    let tmp = TempDir::new().unwrap();
    let t = tmp.path();
    write(
        t,
        "Cargo.toml",
        b"[workspace]\nmembers = [\"report\", \"extras\", \"app\"]\n",
    );
    write(t, "report/Cargo.toml", b"[package]\nname = \"report\"\n");
    write(t, "report/src/lib.rs", b"pub mod views;\n");
    write(
        t,
        "report/src/views/mod.rs",
        b"mod doc;\npub mod model;\npub use doc::{plain, Span};\npub use model::build;\n",
    );
    write(
        t,
        "report/src/views/model.rs",
        b"pub fn build(n: u32) -> u32 { n + 1 }\n",
    );
    write(
        t,
        "report/src/views/doc.rs",
        b"pub struct Span;\npub fn plain(_s: &[Span]) -> String { String::new() }\n",
    );
    write(t, "extras/Cargo.toml", b"[package]\nname = \"extras\"\n");
    write(
        t,
        "extras/src/lib.rs",
        b"pub mod inventory;\npub fn build() -> u32 { 0 }\npub fn plain() {}\n",
    );
    write(
        t,
        "extras/src/inventory.rs",
        b"pub fn build() -> u32 { 0 }\n",
    );
    write(
        t,
        "app/Cargo.toml",
        b"[package]\nname = \"app\"\n[dependencies]\nreport = { path = \"../report\" }\n\
          extras = { path = \"../extras\" }\n",
    );
    write(
        t,
        "app/src/main.rs",
        b"use report::views;\nfn main() {\n    let n = views::build(1);\n    let p = views::plain(&[]);\n}\n",
    );
    let edges = edge_confidences(t);
    let callees: std::collections::BTreeSet<&str> = edges
        .iter()
        .filter(|(s, _, _)| s == "app::main")
        .map(|(_, d, _)| d.as_str())
        .collect();
    assert_eq!(
        callees,
        ["report::views::doc::plain", "report::views::model::build"]
            .into_iter()
            .collect(),
        "{edges:?}"
    );
    assert_eq!(
        confidence_of(&edges, "app::main", "report::views::model::build"),
        "high"
    );
    assert_eq!(
        confidence_of(&edges, "app::main", "report::views::doc::plain"),
        "high"
    );
}

/// A pattern binding through a workspace enum's variant takes the payload
/// type that variant declares: a tuple variant's by position
/// (`Span::Status(st)`), a struct variant's by field name
/// (`Cmd::Run { opts }`, `Cmd::Run { opts: o }`, `Self::Run { .. }`).
/// `Status::label` and `Opts::level` then bind through their type alone,
/// never `Badge::label` or `Gauge::level` beside them; a payload typed by
/// the enum's own type parameter, and a variant two enums of the same name
/// declare with different payload types, type nothing.
#[test]
fn rust_enum_variant_payload_types_its_binding() {
    let tmp = TempDir::new().unwrap();
    let t = tmp.path();
    write(t, "Cargo.toml", b"[package]\nname = \"app\"\n");
    write(
        t,
        "src/model.rs",
        b"pub struct Status;\nimpl Status { pub fn label(&self) -> u8 { 1 } }\n\
          pub struct Opts;\nimpl Opts { pub fn level(&self) -> u8 { 2 } }\n\
          pub struct Badge;\nimpl Badge { pub fn label(&self) -> u8 { 3 } }\n\
          pub struct Gauge;\nimpl Gauge { pub fn level(&self) -> u8 { 4 } }\n\
          pub enum Span { Status(Status), Text(String) }\n\
          pub enum Cmd { Run { opts: Opts, dry: bool }, Stop }\n\
          pub enum Wrap<T> { One(T) }\n\
          impl Cmd {\n    pub fn level(&self) -> u8 {\n        match self {\n            Self::Run { opts, .. } => opts.level(),\n            Self::Stop => 0,\n        }\n    }\n}\n",
    );
    write(
        t,
        "src/main.rs",
        b"mod model;\nuse model::{Cmd, Span, Wrap};\n\
          fn tuple(s: &Span) -> u8 {\n    match s {\n        Span::Status(st) => st.label(),\n        Span::Text(_) => 0,\n    }\n}\n\
          fn named(c: Cmd) -> u8 {\n    if let Cmd::Run { opts: o, .. } = c { o.level() } else { 0 }\n}\n\
          fn generic(w: Wrap<model::Gauge>) -> u8 {\n    match w { Wrap::One(g) => g.level() }\n}\n\
          fn main() { tuple(&Span::Text(String::new())); named(Cmd::Stop); }\n",
    );
    let edges = edge_confidences(t);
    let callees = |src: &str| -> std::collections::BTreeSet<String> {
        edges
            .iter()
            .filter(|(s, _, _)| s == src)
            .map(|(_, d, _)| d.clone())
            .collect()
    };
    assert_eq!(
        callees("app::tuple"),
        ["app::model::Status::label".to_string()]
            .into_iter()
            .collect(),
        "{edges:?}"
    );
    assert_eq!(
        callees("app::named"),
        ["app::model::Opts::level".to_string()]
            .into_iter()
            .collect(),
        "{edges:?}"
    );
    assert_eq!(
        callees("app::model::Cmd::level"),
        ["app::model::Opts::level".to_string()]
            .into_iter()
            .collect(),
        "{edges:?}"
    );
    // `Wrap<T>`'s payload is the type parameter: `g` stays untyped, and
    // the call keeps its by-name reading (both `level`s, `Cmd::level`
    // aside), never a guess at `Opts`.
    assert!(
        callees("app::generic").contains("app::model::Gauge::level"),
        "{edges:?}"
    );
}

/// Crate scope and trait dispatch: generic code in an upstream crate runs
/// the impls downstream crates write (`ep.wait_enabled()` on an endpoint
/// a driver hands back). The downstream impl is not a candidate of the
/// upstream call, but the trait's declaration of the method stands in for
/// it, so the dead-code pass (dispatch fan-out from the declaration) still
/// reaches the impl and reports neither dead.
#[test]
fn rust_dropped_downstream_impl_leaves_its_trait_declaration() {
    let tmp = TempDir::new().unwrap();
    let t = tmp.path();
    write(
        t,
        "Cargo.toml",
        b"[workspace]\nmembers = [\"usb\", \"fw\"]\n",
    );
    write(t, "usb/Cargo.toml", b"[package]\nname = \"usb\"\n");
    write(
        t,
        "usb/src/lib.rs",
        b"pub trait Endpoint { fn wait_enabled(&mut self); }\n\
          pub trait Driver { type Ep: Endpoint; fn alloc(&mut self) -> Self::Ep; }\n\
          pub struct Loop;\nimpl Endpoint for Loop { fn wait_enabled(&mut self) {} }\n\
          pub fn run<D: Driver>(mut d: D) {\n    let mut ep = d.alloc();\n    ep.wait_enabled();\n}\n",
    );
    write(
        t,
        "fw/Cargo.toml",
        b"[package]\nname = \"fw\"\n[dependencies]\nusb = { path = \"../usb\" }\n",
    );
    write(
        t,
        "fw/src/main.rs",
        b"struct Ep;\nimpl usb::Endpoint for Ep { fn wait_enabled(&mut self) {} }\n\
          struct Drv;\nimpl usb::Driver for Drv { type Ep = Ep; fn alloc(&mut self) -> Ep { Ep } }\n\
          fn main() { usb::run(Drv); }\n",
    );
    let edges = edge_confidences(t);
    let callees: std::collections::BTreeSet<&str> = edges
        .iter()
        .filter(|(s, _, _)| s == "usb::run")
        .map(|(_, d, _)| d.as_str())
        .collect();
    assert!(callees.contains("usb::Endpoint::wait_enabled"), "{edges:?}");
    assert!(!callees.iter().any(|d| d.starts_with("fw::")), "{edges:?}");

    cgg()
        .args([
            "--dead-code",
            "--dead-code-format",
            "json",
            "--no-graph",
            "-o",
        ])
        .arg(t.join("dead.json"))
        .arg(t)
        .assert()
        .success();
    let report = fs::read_to_string(t.join("dead.json.deadcode.json")).unwrap();
    let v: serde_json::Value = serde_json::from_str(&report).unwrap();
    let found: Vec<&str> = v["findings"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|f| f["qualified_name"].as_str())
        .collect();
    assert!(
        !found.iter().any(|q| q.contains("wait_enabled")),
        "{found:?}"
    );
}

/// A receiver typed by a function's own type parameter reads as its one
/// trait bound, written in the parameter list (`fn f<B: Backend>`) or a
/// `where` clause, like `b: &mut impl Backend`: the call binds the trait's
/// declaration, which `--dynamic-dispatch` fans out to the impls. A
/// parameter with two real bounds, or none, is left as it was.
#[test]
fn rust_generic_bound_receiver_binds_the_trait_declaration() {
    let tmp = TempDir::new().unwrap();
    let t = tmp.path();
    write(t, "Cargo.toml", b"[package]\nname = \"app\"\n");
    write(
        t,
        "src/store.rs",
        b"pub trait Backend { fn put(&mut self, x: u32) -> bool; }\n\
          pub trait Audit { fn put(&mut self, x: u32) -> bool; }\n\
          pub struct Mem;\nimpl Backend for Mem { fn put(&mut self, _x: u32) -> bool { true } }\n\
          pub struct Disk;\nimpl Backend for Disk { fn put(&mut self, _x: u32) -> bool { false } }\n",
    );
    write(
        t,
        "src/main.rs",
        b"mod store;\nuse store::{Audit, Backend};\n\
          fn listed<B: Backend + Send>(b: &mut B) -> bool { b.put(1) }\n\
          fn clause<B>(b: &mut B) -> bool\nwhere\n    B: Backend + Sync,\n{\n    b.put(2)\n}\n\
          fn opaque(b: &mut impl Backend) -> bool { b.put(3) }\n\
          fn both<B: Backend + Audit>(b: &mut B) -> bool { b.put(4) }\n\
          fn main() {}\n",
    );
    let edges = edge_confidences(t);
    let callees = |src: &str| -> std::collections::BTreeSet<String> {
        edges
            .iter()
            .filter(|(s, _, _)| s == src)
            .map(|(_, d, _)| d.clone())
            .collect()
    };
    let decl: std::collections::BTreeSet<String> =
        ["app::store::Backend::put".to_string()]
            .into_iter()
            .collect();
    assert_eq!(callees("app::listed"), decl, "{edges:?}");
    assert_eq!(callees("app::clause"), decl, "{edges:?}");
    assert_eq!(callees("app::opaque"), decl, "{edges:?}");
    assert_ne!(callees("app::both"), decl, "{edges:?}");

    let out = t.join("d.json");
    cgg()
        .args(["-t", "json", "--dynamic-dispatch", "-o"])
        .arg(&out)
        .arg(t)
        .assert()
        .success();
    let g: serde_json::Value =
        serde_json::from_str(&fs::read_to_string(&out).unwrap()).unwrap();
    let qn = |id: &serde_json::Value| -> String {
        g["callables"][id.as_str().unwrap()]["qualified_name"]
            .as_str()
            .unwrap()
            .to_string()
    };
    let fanned: std::collections::BTreeSet<String> = g["edges"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|e| qn(&e["src"]) == "app::store::Backend::put")
        .map(|e| qn(&e["dst"]))
        .collect();
    assert_eq!(fanned.len(), 2, "{fanned:?}");
}

/// A Rust pattern binding types its name only where the pattern is in
/// scope: `Content::Deflate(decoder)` in one method says nothing about
/// the untyped `decoder` of a `for` loop in another, which the file-wide
/// reading of the name used to retype. `Some(mut w)` binds `w` as `Some(w)`
/// does.
#[test]
fn rust_pattern_binding_types_only_its_own_scope() {
    let tmp = TempDir::new().unwrap();
    let t = tmp.path();
    write(t, "Cargo.toml", b"[package]\nname = \"app\"\n");
    write(
        t,
        "src/main.rs",
        b"pub struct Writer;\nimpl Writer {\n    pub fn flush(&mut self) {}\n}\n\
          pub struct Gz;\nimpl Gz {\n    pub fn flush(&mut self) {}\n}\n\
          enum Content {\n    Deflate(Gz),\n}\n\
          impl Content {\n    fn feed(&mut self) {\n        match self {\n            Content::Deflate(decoder) => decoder.flush(),\n        }\n    }\n}\n\
          pub struct Dec {\n    inner: Option<Writer>,\n    list: Vec<Writer>,\n}\n\
          impl Dec {\n    fn poll(&mut self) {\n        for decoder in self.list.iter_mut() {\n            decoder.flush();\n        }\n    }\n\
          \x20   fn take_it(&mut self) {\n        if let Some(mut w) = self.inner.take() {\n            w.flush();\n        }\n    }\n}\n\
          fn main() {}\n",
    );
    let edges = edge_confidences(t);
    assert_eq!(
        confidence_of(&edges, "app::Content::feed", "app::Gz::flush"),
        "high"
    );
    assert!(
        !edges
            .iter()
            .any(|(s, d, _)| s == "app::Dec::poll" && d == "app::Gz::flush"),
        "{edges:?}"
    );
    assert_eq!(
        confidence_of(&edges, "app::Dec::take_it", "app::Writer::flush"),
        "high"
    );
}

/// Objective-C parameters and locals shadow a same-named C function: a
/// function-pointer parameter, a method's block parameter, a block
/// literal's parameter and a function-pointer local. A call through one is
/// `shadowed-by-local`, never a (wrong, `high`) edge to the function; a
/// method that binds no such name still reaches it.
#[test]
fn objc_parameters_and_locals_shadow_functions() {
    let tmp = TempDir::new().unwrap();
    write(
        tmp.path(),
        "a.m",
        br#"#import <Foundation/Foundation.h>
void cb(void) { }
void y(int v) { }
void run(void (*cb)(void)) { cb(); }
void shadow_local(void) { void (*cb)(void) = 0; cb(); }
void blocks(void) { void (^k)(int) = ^(int y) { y(1); }; k(2); }
@interface Foo : NSObject
@end
@implementation Foo
- (void)go:(void (^)(void))cb { cb(); }
- (void)plain { cb(); }
@end
"#,
    );
    let out = tmp.path().join("g.json");
    cgg()
        .args(["-t", "json", "-o"])
        .arg(&out)
        .arg(tmp.path())
        .assert()
        .success();
    let g: serde_json::Value =
        serde_json::from_str(&fs::read_to_string(&out).unwrap()).unwrap();
    let qn = |id: &serde_json::Value| {
        g["callables"][id.as_str().unwrap()]["qualified_name"]
            .as_str()
            .unwrap()
            .to_string()
    };
    let edges: Vec<(String, String)> = g["edges"]
        .as_array()
        .unwrap()
        .iter()
        .map(|e| (qn(&e["src"]), qn(&e["dst"])))
        .collect();
    for (caller, callee) in [
        ("run", "cb"),
        ("shadow_local", "cb"),
        ("blocks", "y"),
        ("Foo::go", "cb"),
    ] {
        assert!(
            !edges.iter().any(|(s, d)| s == caller && d == callee),
            "{caller} -> {callee}: {edges:?}"
        );
    }
    assert!(
        edges.iter().any(|(s, d)| s == "Foo::plain" && d == "cb"),
        "{edges:?}"
    );
    let shadowed: Vec<String> = g["unresolved"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|u| u["reason"]["stage"] == "shadowed-by-local")
        .map(|u| qn(&u["src"]))
        .collect();
    for caller in ["run", "shadow_local", "blocks", "Foo::go"] {
        assert!(
            shadowed.iter().any(|s| s == caller),
            "{caller}: {shadowed:?}"
        );
    }
}

/// C# 14 extension blocks: a member is an extension method of the block's
/// receiver, so a call through a receiver of that type binds it (step 4d),
/// a static member is reached through the type, and the receiver
/// parameter types calls in the member's body. Nothing is a constructor
/// named `extension`, and a same-named method of another class is not the
/// callee.
#[test]
fn csharp_extension_block_members_are_extension_methods() {
    let tmp = TempDir::new().unwrap();
    write(
        tmp.path(),
        "Ext.cs",
        br#"namespace N {
public static class Ext {
    extension(Widget w) {
        public void Grow() { w.Resize(2); }
    }
    extension(Widget) {
        public static Widget Make() { return null; }
    }
}
public class Widget { public void Resize(int n) { } }
public class Other { public void Resize(int n) { } public void Grow() { } }
public class User {
    public void Use(Widget w) { w.Grow(); var m = Widget.Make(); }
}
}
"#,
    );
    let out = tmp.path().join("g.json");
    cgg()
        .args(["-t", "json", "-o"])
        .arg(&out)
        .arg(tmp.path())
        .assert()
        .success();
    let g: serde_json::Value =
        serde_json::from_str(&fs::read_to_string(&out).unwrap()).unwrap();
    let qn = |id: &serde_json::Value| {
        g["callables"][id.as_str().unwrap()]["qualified_name"]
            .as_str()
            .unwrap()
            .to_string()
    };
    assert!(
        !g["callables"]
            .as_object()
            .unwrap()
            .values()
            .any(|c| c["qualified_name"].as_str().unwrap().ends_with("extension")),
        "{}",
        g["callables"]
    );
    let edges: Vec<(String, String)> = g["edges"]
        .as_array()
        .unwrap()
        .iter()
        .map(|e| (qn(&e["src"]), qn(&e["dst"])))
        .collect();
    for (s, d) in [
        ("N.User.Use", "N.Ext.Grow"),
        ("N.User.Use", "N.Ext.Make"),
        ("N.Ext.Grow", "N.Widget.Resize"),
    ] {
        assert!(
            edges.iter().any(|(a, b)| a == s && b == d),
            "{s} -> {d}: {edges:?}"
        );
    }
    for (s, d) in [
        ("N.User.Use", "N.Other.Grow"),
        ("N.Ext.Grow", "N.Other.Resize"),
    ] {
        assert!(
            !edges.iter().any(|(a, b)| a == s && b == d),
            "{s} -> {d}: {edges:?}"
        );
    }
}

/// `(caller, callee, confidence)` for every edge cgg draws over `files`.
fn owners_edges(files: &[(&str, &str)]) -> Vec<(String, String, String)> {
    let tmp = TempDir::new().unwrap();
    for (name, body) in files {
        write(tmp.path(), name, body.as_bytes());
    }
    let out = tmp.path().join("g.json");
    cgg()
        .args(["-t", "json", "-o"])
        .arg(&out)
        .arg(tmp.path())
        .assert()
        .success();
    let g: serde_json::Value =
        serde_json::from_str(&fs::read_to_string(&out).unwrap()).unwrap();
    let qn = |id: &serde_json::Value| {
        g["callables"][id.as_str().unwrap()]["qualified_name"]
            .as_str()
            .unwrap()
            .to_string()
    };
    g["edges"]
        .as_array()
        .unwrap()
        .iter()
        .map(|e| {
            (
                qn(&e["src"]),
                qn(&e["dst"]),
                e["confidence"].as_str().unwrap_or_default().to_string(),
            )
        })
        .collect()
}

fn has_edge(edges: &[(String, String, String)], s: &str, d: &str) -> bool {
    edges.iter().any(|(a, b, _)| a == s && b == d)
}

// `super.m()` whose class chain leaves the tree through a plain base name
// is a call into that base, never a same-named member of an unrelated
// class; a chain through an empty in-tree class still reaches its base.
#[test]
fn super_into_an_out_of_tree_base_binds_nothing_per_language() {
    type Case<'a> = (&'a str, &'a str, [(&'a str, &'a str); 3], &'a str);
    let cases: &[Case] = &[
        (
            "a.ts",
            "import { Component } from 'react';
class Unrelated { componentDidMount() {} hello() {} }
export class Mine extends Component {
  componentDidMount() { super.componentDidMount(); }
}
class Base { hello() {} }
class Mid extends Base {}
class Kid extends Mid { hello() { super.hello(); } }
",
            [
                ("Mine.componentDidMount", "Unrelated.componentDidMount"),
                ("Kid.hello", "Base.hello"),
                ("Kid.hello", "Unrelated.hello"),
            ],
            "ts",
        ),
        (
            "b.js",
            "const { EventEmitter } = require('events');
class Unrelated { emit() {} hello() {} }
class Mine extends EventEmitter { emit(x) { super.emit(x); } }
class Base { hello() {} }
class Mid extends Base {}
class Kid extends Mid { hello() { super.hello(); } }
",
            [
                ("Mine.emit", "Unrelated.emit"),
                ("Kid.hello", "Base.hello"),
                ("Kid.hello", "Unrelated.hello"),
            ],
            "js",
        ),
        (
            "a.dart",
            "import 'package:flutter/widgets.dart';
class Unrelated { void dispose() {} void hello() {} }
class MyState extends State<MyWidget> {
  @override
  void dispose() { super.dispose(); }
}
class Base { void hello() {} }
class Mid extends Base {}
class Kid extends Mid { void hello() { super.hello(); } }
",
            [
                ("MyState::dispose", "Unrelated::dispose"),
                ("Kid::hello", "Base::hello"),
                ("Kid::hello", "Unrelated::hello"),
            ],
            "dart",
        ),
        (
            "a.swift",
            "import UIKit
class Unrelated { func viewDidLoad() {} func hello() {} }
class MyVC: UIViewController {
    override func viewDidLoad() { super.viewDidLoad() }
}
class Base { func hello() {} }
class Mid: Base {}
class Kid: Mid { override func hello() { super.hello() } }
",
            [
                ("MyVC.viewDidLoad", "Unrelated.viewDidLoad"),
                ("Kid.hello", "Base.hello"),
                ("Kid.hello", "Unrelated.hello"),
            ],
            "swift",
        ),
        (
            "a.m",
            "#import <XCTest/XCTest.h>
@interface Unrelated : NSObject
@end
@implementation Unrelated
- (void)setUp {}
- (void)hello {}
@end
@interface MyTests : XCTestCase
@end
@implementation MyTests
- (void)setUp { [super setUp]; }
@end
@interface Base : NSObject
@end
@implementation Base
- (void)hello {}
@end
@interface Mid : Base
@end
@interface Kid : Mid
@end
@implementation Kid
- (void)hello { [super hello]; }
@end
",
            [
                ("MyTests::setUp", "Unrelated::setUp"),
                ("Kid::hello", "Base::hello"),
                ("Kid::hello", "Unrelated::hello"),
            ],
            "objc",
        ),
    ];
    for (file, src, [(s0, d0), (s1, d1), (s2, d2)], lang) in cases {
        let edges = owners_edges(&[(file, src)]);
        assert!(!has_edge(&edges, s0, d0), "{lang}: {s0} -> {d0}: {edges:?}");
        assert!(has_edge(&edges, s1, d1), "{lang}: {s1} -> {d1}: {edges:?}");
        assert!(!has_edge(&edges, s2, d2), "{lang}: {s2} -> {d2}: {edges:?}");
    }
}

// `new Box<>()` and `new Box<String>()` construct `Box`.
#[test]
fn java_generic_construction_reaches_the_constructor() {
    let edges = owners_edges(&[(
        "A.java",
        "package p;
class Box<T> { Box() {} void put(T t) {} }
class Use {
    void a() { Box<String> b = new Box<>(); b.put(\"x\"); }
    void c() { var b = new Box<String>(); b.put(\"x\"); }
}
",
    )]);
    for (s, d) in [
        ("p.Use.a", "p.Box.Box"),
        ("p.Use.c", "p.Box.Box"),
        ("p.Use.a", "p.Box.put"),
        ("p.Use.c", "p.Box.put"),
    ] {
        assert!(has_edge(&edges, s, d), "{s} -> {d}: {edges:?}");
    }
}

// A field (C#: or property) of the calling class types `this.<name>` —
// and in C# a bare name no local binds — whatever a same-named local of
// another method holds.
#[test]
fn java_and_csharp_this_fields_type_their_receivers() {
    let edges = owners_edges(&[(
        "A.java",
        "package p;
class Zq { void m() {} }
class Other { void m() {} }
class A {
    private Zq zq;
    void b() { this.zq.m(); }
    void c() { Other zq = new Other(); this.zq.m(); }
}
",
    )]);
    assert!(has_edge(&edges, "p.A.b", "p.Zq.m"), "{edges:?}");
    assert!(has_edge(&edges, "p.A.c", "p.Zq.m"), "{edges:?}");
    assert!(!has_edge(&edges, "p.A.b", "p.Other.m"), "{edges:?}");
    assert!(!has_edge(&edges, "p.A.c", "p.Other.m"), "{edges:?}");

    let edges = owners_edges(&[(
        "A.cs",
        "namespace P {
class Zq { public void M() {} }
class Other { public void M() {} }
class A {
    private Zq zq;
    public Zq Prop { get; set; }
    void Fa() { zq.M(); }
    void Fb() { this.zq.M(); }
    void Fc() { Prop.M(); }
    void Fd() { this.Prop.M(); }
    void Fe() { var zq = new Other(); this.zq.M(); }
    void Ff() { var zq = new Other(); zq.M(); }
}
}
",
    )]);
    for f in ["Fa", "Fb", "Fc", "Fd", "Fe"] {
        let s = format!("P.A.{f}");
        assert!(has_edge(&edges, &s, "P.Zq.M"), "{s}: {edges:?}");
        assert!(!has_edge(&edges, &s, "P.Other.M"), "{s}: {edges:?}");
    }
    // A local of the name hides the field.
    assert!(has_edge(&edges, "P.A.Ff", "P.Other.M"), "{edges:?}");
    assert!(!has_edge(&edges, "P.A.Ff", "P.Zq.M"), "{edges:?}");
}

// A field initializer's calls, a lambda's included, belong to the class's
// `<clinit>` / `<instance-init>` rather than to no caller.
#[test]
fn field_initializer_calls_belong_to_the_class_initializer() {
    let edges = owners_edges(&[(
        "A.java",
        "package p;
import java.util.function.BiConsumer;
class Reg { static Reg register(String n, BiConsumer<Obj, Integer> f) { return null; } }
class Obj { Obj() {} void setDebug(int x) {} }
class Holder {
    static final Reg R = Reg.register(\"x\", (o, x) -> o.setDebug(x));
    final Obj o = new Obj();
    static final int N = 3;
    void plain() { }
}
",
    )]);
    assert!(
        has_edge(&edges, "p.Holder.<clinit>", "p.Reg.register"),
        "{edges:?}"
    );
    assert!(
        has_edge(&edges, "p.Holder.<clinit>", "p.Obj.setDebug"),
        "{edges:?}"
    );
    assert!(
        has_edge(&edges, "p.Holder.<instance-init>", "p.Obj.Obj"),
        "{edges:?}"
    );

    // An interface's constants are implicitly `static final`: their
    // initializers run in the interface's `<clinit>`, never in a default
    // method beside them.
    let edges = owners_edges(&[(
        "K.java",
        "package p;
class Reg { static Reg register(String n) { return null; } static Reg other() { return null; } }
interface Keys {
    Reg A = Reg.register(\"a\");
    default Reg m() { return Reg.other(); }
    Reg B = Reg.register(\"b\");
}
",
    )]);
    assert!(
        has_edge(&edges, "p.Keys.<clinit>", "p.Reg.register"),
        "{edges:?}"
    );
    assert!(
        !has_edge(&edges, "p.Keys.<clinit>", "p.Reg.other"),
        "{edges:?}"
    );
    assert!(!has_edge(&edges, "p.Keys.m", "p.Reg.register"), "{edges:?}");

    let edges = owners_edges(&[(
        "A.cs",
        "using System;
namespace P {
class Reg { public static Reg Register(string n, Action<Obj, int> f) { return null; } }
class Obj { public Obj() {} public void SetDebug(int x) {} }
class Holder {
    static readonly Reg R = Reg.Register(\"x\", (o, x) => o.SetDebug(x));
    public Obj O { get; } = new Obj();
    const int N = 3;
    int Plain => 3;
}
}
",
    )]);
    assert!(
        has_edge(&edges, "P.Holder.<clinit>", "P.Reg.Register"),
        "{edges:?}"
    );
    assert!(
        has_edge(&edges, "P.Holder.<clinit>", "P.Obj.SetDebug"),
        "{edges:?}"
    );
    assert!(
        has_edge(&edges, "P.Holder.<instance-init>", "P.Obj.Obj"),
        "{edges:?}"
    );
}

/// Every qualified name of the callables in the `-t json` graph of
/// `files`, with repeats.
fn owners_callable_names(files: &[(&str, &str)]) -> Vec<String> {
    let tmp = TempDir::new().unwrap();
    for (name, body) in files {
        write(tmp.path(), name, body.as_bytes());
    }
    let out = tmp.path().join("g.json");
    cgg()
        .args(["-t", "json", "-o"])
        .arg(&out)
        .arg(tmp.path())
        .assert()
        .success();
    let g: serde_json::Value =
        serde_json::from_str(&fs::read_to_string(&out).unwrap()).unwrap();
    g["callables"]
        .as_object()
        .unwrap()
        .values()
        .map(|c| c["qualified_name"].as_str().unwrap().to_string())
        .collect()
}

#[test]
fn a_type_has_one_class_initializer_of_each_kind() {
    let java = "package p;
class Reg { static Reg r(String n) { return null; } Reg() {} }
class Holder {
    static final Reg A = Reg.r(\"a\");
    final Reg x = new Reg();
    static { Reg.r(\"block\"); }
    void plain() { Reg.r(\"m\"); }
    static final Reg B = Reg.r(\"b\");
    final Reg y = new Reg();
    { Reg.r(\"inst\"); }
    static final Reg C = Reg.r(\"c\");
}
";
    let names = owners_callable_names(&[("A.java", java)]);
    let count = |q: &str| names.iter().filter(|n| *n == q).count();
    // Static and instance initializers interleave here. One span per
    // kind would cross the other's, and a site in the overlap would fall
    // to the smaller span, the wrong kind. So each kind merges in runs
    // between the other kind's members: `<clinit>` A | block, B | C, and
    // `<instance-init>` x | y, {…}. The grouped type below (the usual
    // layout) merges whole.
    assert_eq!(count("p.Holder.<clinit>"), 3, "{names:?}");
    assert_eq!(count("p.Holder.<instance-init>"), 2, "{names:?}");
    let java_grouped = "package p;
class Reg { static Reg r(String n) { return null; } Reg() {} }
class Holder {
    static final Reg A = Reg.r(\"a\");
    static { Reg.r(\"block\"); }
    static final Reg B = Reg.r(\"b\");
    void plain() { Reg.r(\"m\"); }
    static final Reg C = Reg.r(\"c\");
    final Reg x = new Reg();
    final Reg y = new Reg();
    { Reg.r(\"inst\"); }
    final Reg z = new Reg();
}
";
    let names = owners_callable_names(&[("A.java", java_grouped)]);
    let count = |q: &str| names.iter().filter(|n| *n == q).count();
    assert_eq!(count("p.Holder.<clinit>"), 1, "{names:?}");
    assert_eq!(count("p.Holder.<instance-init>"), 1, "{names:?}");
    let edges = owners_edges(&[("A.java", java_grouped)]);
    assert!(
        has_edge(&edges, "p.Holder.<clinit>", "p.Reg.r"),
        "{edges:?}"
    );
    assert!(
        has_edge(&edges, "p.Holder.<instance-init>", "p.Reg.Reg"),
        "{edges:?}"
    );
    // The method between initializers keeps its own call.
    assert!(has_edge(&edges, "p.Holder.plain", "p.Reg.r"), "{edges:?}");

    let cs = "namespace P {
class Reg { public static Reg R(string n) { return null; } public Reg() {} }
class Holder {
    static readonly Reg A = Reg.R(\"a\");
    static readonly Reg B = Reg.R(\"b\");
    void Plain() { Reg.R(\"m\"); }
    static readonly Reg C = Reg.R(\"c\");
    readonly Reg x = new Reg();
    public Reg Y { get; } = new Reg();
    readonly Reg z = new Reg();
}
}
";
    let names = owners_callable_names(&[("A.cs", cs)]);
    let count = |q: &str| names.iter().filter(|n| *n == q).count();
    assert_eq!(count("P.Holder.<clinit>"), 1, "{names:?}");
    assert_eq!(count("P.Holder.<instance-init>"), 1, "{names:?}");
    let edges = owners_edges(&[("A.cs", cs)]);
    assert!(
        has_edge(&edges, "P.Holder.<clinit>", "P.Reg.R"),
        "{edges:?}"
    );
    assert!(
        has_edge(&edges, "P.Holder.<instance-init>", "P.Reg.Reg"),
        "{edges:?}"
    );
    assert!(has_edge(&edges, "P.Holder.Plain", "P.Reg.R"), "{edges:?}");

    // Negative: an expression-bodied property between two initializers is
    // no callable, so the span may not cover it and the two stay apart
    // rather than claim its call.
    let cs_split = "namespace P {
class Reg { public static Reg R(string n) { return null; } public static int K() { return 1; } }
class Holder {
    static readonly Reg A = Reg.R(\"a\");
    int Q => Reg.K();
    static readonly Reg B = Reg.R(\"b\");
}
}
";
    let edges = owners_edges(&[("A.cs", cs_split)]);
    assert!(
        !has_edge(&edges, "P.Holder.<clinit>", "P.Reg.K"),
        "{edges:?}"
    );
}
