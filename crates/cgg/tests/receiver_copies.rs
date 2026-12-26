//! Receivers typed from declarations and constructions, copies of one
//! qualified name, overload sets and one-line Kotlin classes.
//!
//! * An exact path (`Util.go()`) to a class copied into several
//!   directories binds the copy nearest the caller, and a tie between
//!   copies is refused — never the copy indexed last.
//! * Apex overloads like Java: a call through a typed receiver reaches the
//!   whole overload set, narrowed by the argument count.
//! * Solidity and Swift locals declared or constructed with a type
//!   (`V1 v = new V1()`, `let m = Motor()`) bind through that type, not by
//!   name (nor, in Swift, by a guess from the variable's name).
//! * Kotlin members written on one line with no separator are extracted.

use assert_cmd::Command;
use std::fs;
use tempfile::TempDir;

/// Every edge as `(caller, callee, callee file relative to the root,
/// confidence)`, entry nodes off.
fn edges(files: &[(&str, &str)]) -> Vec<(String, String, String, String)> {
    let tmp = TempDir::new().unwrap();
    for (p, body) in files {
        let path = tmp.path().join(p);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, body).unwrap();
    }
    let out = Command::cargo_bin("cgg")
        .unwrap()
        .args(["-t", "json", "--no-entry-nodes"])
        .arg(tmp.path())
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let g: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    let root = tmp.path().to_string_lossy().replace('\\', "/");
    let node = |id: &serde_json::Value| {
        let c = &g["callables"][id.as_str().unwrap()];
        let file = g["files"][c["file"].as_str().unwrap()]["path"]
            .as_str()
            .unwrap()
            .trim_start_matches(&root)
            .trim_start_matches('/')
            .to_string();
        (c["qualified_name"].as_str().unwrap().to_string(), file)
    };
    g["edges"]
        .as_array()
        .unwrap()
        .iter()
        .map(|e| {
            let (src, _) = node(&e["src"]);
            let (dst, file) = node(&e["dst"]);
            (
                src,
                dst,
                file,
                e["confidence"].as_str().unwrap().to_string(),
            )
        })
        .collect()
}

/// The callees of `src` as `(qualified name, file)`, sorted.
fn callees(e: &[(String, String, String, String)], src: &str) -> Vec<(String, String)> {
    let mut v: Vec<(String, String)> = e
        .iter()
        .filter(|(s, ..)| s == src)
        .map(|(_, d, f, _)| (d.clone(), f.clone()))
        .collect();
    v.sort();
    v
}

#[test]
fn a_path_to_copied_classes_binds_the_nearest_copy() {
    for (lang, ext, util, call) in [
        (
            "java",
            "java",
            "class Util { static void go() {} }\n",
            "class M { void m() { Util.go(); } }\n",
        ),
        (
            "kotlin",
            "kt",
            "object Util { fun go() {} }\n",
            "class M { fun m() { Util.go() } }\n",
        ),
        (
            "csharp",
            "cs",
            "class Util { public static void Go() {} }\n",
            "class M { void M1() { Util.Go(); } }\n",
        ),
    ] {
        let go = if lang == "csharp" {
            "Util.Go"
        } else {
            "Util.go"
        };
        let m = if lang == "csharp" { "M.M1" } else { "M.m" };
        // The caller beside one copy: that copy, whichever was indexed last.
        for near in ["x", "y"] {
            let u = format!("Util.{ext}");
            let caller = format!("{near}/sub/M.{ext}");
            let e = edges(&[
                (&format!("x/{u}"), util),
                (&format!("y/{u}"), util),
                (&caller, call),
            ]);
            assert_eq!(
                callees(&e, m),
                vec![(go.to_string(), format!("{near}/{u}"))],
                "{lang}: {e:#?}"
            );
        }
        // Equally far from both: never the last-indexed copy alone. Java
        // takes both at `medium`, as it does for `new Util()`.
        let u = format!("Util.{ext}");
        let e = edges(&[
            (&format!("x/{u}"), util),
            (&format!("y/{u}"), util),
            (&format!("z/M.{ext}"), call),
        ]);
        let copies = [format!("x/{u}"), format!("y/{u}")];
        let want: Vec<_> = copies
            .into_iter()
            .filter(|_| lang == "java")
            .map(|f| (go.to_string(), f))
            .collect();
        assert_eq!(callees(&e, m), want, "{lang} tie: {e:#?}");
        assert!(e.iter().all(|(.., c)| c == "medium"), "{lang} tie: {e:#?}");
    }
}

#[test]
fn an_imported_path_to_copied_classes_binds_the_nearest_copy() {
    let util = |body: &str| {
        format!("package p; public class Util {{ public static void go() {{{body}}} }}\n")
    };
    let call = "package q; import p.Util; class M { void m() { Util.go(); } }\n";
    for (near, far) in [("x", "y"), ("y", "x")] {
        let e = edges(&[
            (&format!("{near}/p/Util.java"), &util("")),
            (&format!("{far}/p/Util.java"), &util(" ")),
            (&format!("{near}/q/M.java"), call),
        ]);
        assert_eq!(
            callees(&e, "q.M.m"),
            vec![("p.Util.go".to_string(), format!("{near}/p/Util.java"))],
            "{e:#?}"
        );
    }
    let e = edges(&[
        ("x/p/Util.java", &util("")),
        ("y/p/Util.java", &util(" ")),
        ("z/q/M.java", call),
    ]);
    assert_eq!(
        callees(&e, "q.M.m"),
        ["x", "y"].map(|d| ("p.Util.go".to_string(), format!("{d}/p/Util.java"))),
        "tie: {e:#?}"
    );
    assert!(e.iter().all(|(.., c)| c == "medium"), "tie: {e:#?}");
}

#[test]
fn apex_typed_receiver_reaches_the_overload_set_by_arity() {
    let e = edges(&[
        (
            "A.cls",
            "public class A {\n    public void f(Integer x) {}\n    public void f(String s) {}\n    public void f(Integer x, Integer y) {}\n}\n",
        ),
        (
            "M.cls",
            "public class M {\n    public void go(A a, Object v) { a.f(v); }\n    public void two(A a) { a.f(1, 2); }\n}\n",
        ),
    ]);
    let lines = |src: &str| e.iter().filter(|(s, d, ..)| s == src && d == "A.f").count();
    // One argument: both one-parameter overloads, never just one of them.
    assert_eq!(lines("M.go"), 2, "{e:#?}");
    // Two arguments: the two-parameter overload alone.
    assert_eq!(lines("M.two"), 1, "{e:#?}");
}

#[test]
fn solidity_declared_locals_and_state_variables_type_their_receiver() {
    let e = edges(&[(
        "A.sol",
        "pragma solidity ^0.8.0;\n\
         contract V1 { function dep() external {} }\n\
         contract V2 { function dep() external {} }\n\
         contract W {\n\
             V2 held;\n\
             function a() public { V1 v = new V1(); v.dep(); }\n\
             function b() public { held.dep(); }\n\
             function c() public { V2 v = new V2(); v.dep(); }\n\
         }\n",
    )]);
    let one = |d: &str| vec![(d.to_string(), "A.sol".to_string())];
    assert_eq!(callees(&e, "W.a"), one("V1.dep"), "{e:#?}");
    assert_eq!(callees(&e, "W.b"), one("V2.dep"), "{e:#?}");
    assert_eq!(callees(&e, "W.c"), one("V2.dep"), "{e:#?}");
}

#[test]
fn solidity_typed_receiver_reads_the_overload_its_arguments_fit() {
    let e = edges(&[(
        "A.sol",
        "pragma solidity ^0.8.0;\n\
         interface IP { function f(uint a) external; function f(uint a, uint b) external; }\n\
         contract Q { function f(uint a) external {} }\n\
         contract W { function a(address x) public { IP p = IP(x); p.f(1); } }\n",
    )]);
    let to_ip = e
        .iter()
        .filter(|(s, d, ..)| s == "W.a" && d == "IP.f")
        .count();
    assert_eq!(to_ip, 1, "{e:#?}");
    assert!(
        !e.iter().any(|(s, d, ..)| s == "W.a" && d == "Q.f"),
        "{e:#?}"
    );
}

#[test]
fn swift_constructed_and_annotated_locals_type_their_receiver() {
    let e = edges(&[
        (
            "a.swift",
            "class Engine { func start() {} }\nclass Motor { func start() {} }\n",
        ),
        (
            "b.swift",
            "class Engine2 {}\n\
             func viaCtor() {\n    let engine = Motor()\n    engine.start()\n}\n\
             func viaInit() {\n    let x = Motor.init()\n    x.start()\n}\n\
             func viaAnnotation() {\n    let x: Engine = make()\n    x.start()\n}\n",
        ),
        (
            "c.swift",
            "class Engine { func stop() {} }\n\
             func local() {\n    let engine = Motor()\n    engine.start()\n}\n",
        ),
    ]);
    let one = |d: &str, f: &str| vec![(d.to_string(), f.to_string())];
    assert_eq!(
        callees(&e, "viaCtor"),
        one("Motor.start", "a.swift"),
        "{e:#?}"
    );
    assert_eq!(
        callees(&e, "viaInit"),
        one("Motor.start", "a.swift"),
        "{e:#?}"
    );
    assert_eq!(
        callees(&e, "viaAnnotation"),
        one("Engine.start", "a.swift"),
        "{e:#?}"
    );
    // The file declares an `Engine`: the construction, not the variable's
    // name, types `engine`.
    assert_eq!(
        callees(&e, "local"),
        one("Motor.start", "a.swift"),
        "{e:#?}"
    );
}

#[test]
fn kotlin_members_on_one_line_without_separators_are_extracted() {
    let tmp = TempDir::new().unwrap();
    fs::write(
        tmp.path().join("A.kt"),
        "class A { fun f(x: Int) {} fun f(s: String) {} override fun toString(): String { return \"\" } fun g() { f(1) } }\n\
         class B { var x: Int = 0\n  get() { return 1 } private set }\n",
    )
    .unwrap();
    let out = Command::cargo_bin("cgg")
        .unwrap()
        .args(["-t", "json", "--no-entry-nodes"])
        .arg(tmp.path())
        .output()
        .unwrap();
    let g: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    let mut qns: Vec<&str> = g["callables"]
        .as_object()
        .unwrap()
        .values()
        .map(|c| c["qualified_name"].as_str().unwrap())
        .collect();
    qns.sort();
    for want in ["A.f", "A.g", "A.toString"] {
        assert!(qns.contains(&want), "{want} missing: {qns:?}");
    }
    assert_eq!(qns.iter().filter(|q| **q == "A.f").count(), 2, "{qns:?}");
    let e = edges(&[("A.kt", "class A { fun f(x: Int) {} fun g() { f(1) } }\n")]);
    assert_eq!(
        callees(&e, "A.g"),
        vec![("A.f".to_string(), "A.kt".to_string())],
        "{e:#?}"
    );
}

#[test]
fn kotlin_expect_declaration_takes_a_call_its_platform_copies_tie_on() {
    let e = edges(&[
        (
            "m/src/commonMain/kotlin/u/Console.kt",
            "package u\nexpect object Console {\n  fun log(message: String)\n}\n",
        ),
        (
            "m/src/jvmMain/kotlin/u/Console.jvm.kt",
            "package u\nactual object Console {\n  actual fun log(message: String) {}\n}\n",
        ),
        (
            "m/src/iosMain/kotlin/u/Console.ios.kt",
            "package u\nactual object Console {\n  actual fun log(message: String) {}\n}\n",
        ),
        (
            "app/src/main/kotlin/a/App.kt",
            "package a\nimport u.Console\nclass App {\n  fun run() { Console.log(\"x\") }\n}\n",
        ),
    ]);
    let hits: Vec<_> = e
        .iter()
        .filter(|(s, d, ..)| s.ends_with("App.run") && d.ends_with("Console.log"))
        .collect();
    assert_eq!(hits.len(), 1, "{e:#?}");
    assert!(format!("{:?}", hits[0]).contains("commonMain"), "{e:#?}");
}
