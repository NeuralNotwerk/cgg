//! Which class a construction (`new C(1)`, Kotlin `C(1)`) or a call through
//! a type name (`C.make()`) means: a nested or inherited member type, an
//! import, the same package, then a star import; never another package's
//! class of the name.

use std::collections::BTreeSet;
use std::fs;
use std::path::Path;

use assert_cmd::prelude::*;
use std::process::Command;
use tempfile::TempDir;

/// Every edge of `files` as `caller -> callee confidence`, the callee's file
/// in front of it when `paths`; then the unresolved names.
fn run(
    files: &[(&str, &str)],
    args: &[&str],
    paths: bool,
) -> (BTreeSet<String>, Vec<String>) {
    let dir = TempDir::new().unwrap();
    for (rel, body) in files {
        let p = dir.path().join(rel);
        fs::create_dir_all(p.parent().unwrap_or(Path::new("."))).unwrap();
        fs::write(p, body).unwrap();
    }
    let out = Command::cargo_bin("cgg")
        .expect("cgg binary")
        .args(["-t", "json", "--jobs", "1", "--no-entry-nodes"])
        .args(args)
        .arg(dir.path())
        .assert()
        .success();
    let doc: serde_json::Value =
        serde_json::from_slice(&out.get_output().stdout).expect("json graph");
    let node = |id: &serde_json::Value| &doc["callables"][id.as_str().unwrap_or("")];
    let name = |id: &serde_json::Value| node(id)["qualified_name"].as_str().unwrap_or("");
    let file = |id: &serde_json::Value| {
        let f = node(id)["file"].as_str().unwrap_or("");
        let path = doc["files"][f]["path"].as_str().unwrap_or("").to_string();
        let root = dir.path().to_string_lossy().into_owned();
        path.strip_prefix(&root)
            .unwrap_or(&path)
            .trim_start_matches('/')
            .to_string()
    };
    let edges = doc["edges"]
        .as_array()
        .unwrap()
        .iter()
        .map(|e| {
            let at = if paths {
                format!("{}:", file(&e["dst"]))
            } else {
                String::new()
            };
            format!(
                "{} -> {at}{} {}",
                name(&e["src"]),
                name(&e["dst"]),
                e["confidence"].as_str().unwrap_or("")
            )
        })
        .collect();
    let unresolved = doc["unresolved"]
        .as_array()
        .unwrap()
        .iter()
        .map(|u| u["name"].as_str().unwrap_or("").to_string())
        .collect();
    (edges, unresolved)
}

#[track_caller]
fn edges(files: &[(&str, &str)], want: &[&str]) {
    let (got, unresolved) = run(files, &[], false);
    let want: BTreeSet<String> = want.iter().map(|s| s.to_string()).collect();
    assert_eq!(got, want, "unresolved {unresolved:?}");
}

const PC: (&str, &str) = (
    "p/C.java",
    "package p;\npublic class C { public C(int a) {} public static void st() {} }\n",
);
const QC: (&str, &str) = (
    "q/C.java",
    "package q;\npublic class C { public C(int a) {} public static void st() {} }\n",
);

/// `U` of package `p`, with `imports`, constructing `C` and calling `C.st`.
fn user(imports: &str) -> String {
    format!("package p;\n{imports}class U {{ void m() {{ new C(1); C.st(); }} }}\n")
}

#[test]
fn a_java_class_of_the_same_package_needs_no_import() {
    let own = ["p.U.m -> p.C.C high", "p.U.m -> p.C.st high"];
    for imports in ["", "import java.util.List;\n", "import q.*;\n"] {
        edges(&[PC, QC, ("p/U.java", &user(imports))], &own);
    }
    edges(
        &[
            ("C.java", "class C { C(int a) {} static void st() {} }\n"),
            ("U.java", "class U { void m() { new C(1); C.st(); } }\n"),
        ],
        &["U.m -> C.C high", "U.m -> C.st high"],
    );
}

#[test]
fn a_java_import_names_the_class() {
    let q = ["p.U.m -> q.C.C high", "p.U.m -> q.C.st high"];
    edges(&[PC, QC, ("p/U.java", &user("import q.C;\n"))], &q);
    edges(&[QC, ("p/U.java", &user("import q.*;\n"))], &q);
    // Outside the tree, named or not.
    edges(&[PC, ("p/U.java", &user("import ext.C;\n"))], &[]);
    edges(&[QC, ("p/U.java", &user("import ext.*;\n"))], &[]);
}

#[test]
fn a_java_member_type_comes_first() {
    let outer = (
        "p/Outer.java",
        "package p;\npublic class Outer {\n public static class C { public C(int a) {} public static void st() {} }\n void n() { new C(1); C.st(); } }\n",
    );
    edges(
        &[
            PC,
            outer,
            (
                "p/U.java",
                "package p;\nclass U { void m() { new Outer.C(1); Outer.C.st(); } }\n",
            ),
            (
                "r/V.java",
                "package r;\nimport p.Outer;\nclass V { void m() { new Outer.C(1); new p.C(1); } }\n",
            ),
            (
                "r/W.java",
                "package r;\nimport p.C;\nclass W extends p.Outer { void m() { new C(1); C.st(); } }\n",
            ),
            (
                "r/X.java",
                "package r;\nimport static p.Outer.C;\nclass X { void m() { new C(1); } }\n",
            ),
        ],
        &[
            "p.Outer.n -> p.Outer.C.C high",
            "p.Outer.n -> p.Outer.C.st high",
            "p.U.m -> p.Outer.C.C high",
            "p.U.m -> p.Outer.C.st high",
            "r.V.m -> p.Outer.C.C high",
            "r.V.m -> p.C.C high",
            "r.W.m -> p.Outer.C.C high",
            "r.W.m -> p.Outer.C.st high",
            "r.X.m -> p.Outer.C.C high",
        ],
    );
}

/// A class nested beside the caller, in the same file, is not in scope.
#[test]
fn a_nested_class_of_the_same_file_is_not_in_scope() {
    edges(
        &[
            PC,
            (
                "p/U.java",
                "package p;\nclass Outer { static class C { C(int a) {} } }\nclass U { void m() { new C(1); } }\nclass V extends Outer { void m() { new C(1); } }\nclass W { void m() { class L { L(int a) {} } new L(1); } }\n",
            ),
        ],
        &[
            "p.U.m -> p.C.C high",
            "p.V.m -> p.Outer.C.C high",
            "p.W.m -> p.W.L.L high",
        ],
    );
    edges(
        &[
            ("p/C.kt", "package p\nclass C(a: Int)\n"),
            (
                "p/U.kt",
                "package p\nclass Outer {\n    class C(a: Int)\n    fun n() {\n        C(1)\n    }\n}\nclass U {\n    fun m() {\n        C(1)\n    }\n}\n",
            ),
        ],
        &["p.Outer.n -> p.Outer.C high", "p.U.m -> p.C high"],
    );
}

/// Two source roots declare `p.C`: the one in the caller's own root, else
/// the nearest or, where none is nearer, both.
#[test]
fn a_copy_in_the_callers_source_root_is_certain() {
    let c = "package p;\nclass C { C(int a) {} static void st() {} }\n";
    let u = user("");
    let (got, _) = run(
        &[
            ("a/main/p/C.java", c),
            ("b/main/p/C.java", c),
            ("a/main/p/U.java", &u),
            ("a/test/p/T.java", &u.replace("class U", "class T")),
            ("c/main/p/V.java", &u.replace("class U", "class V")),
        ],
        &[],
        true,
    );
    let want: BTreeSet<String> = [
        "p.U.m -> a/main/p/C.java:p.C.C high",
        "p.U.m -> a/main/p/C.java:p.C.st high",
        "p.T.m -> a/main/p/C.java:p.C.C medium",
        "p.T.m -> a/main/p/C.java:p.C.st medium",
        "p.V.m -> a/main/p/C.java:p.C.C medium",
        "p.V.m -> a/main/p/C.java:p.C.st medium",
        "p.V.m -> b/main/p/C.java:p.C.C medium",
        "p.V.m -> b/main/p/C.java:p.C.st medium",
    ]
    .iter()
    .map(|s| s.to_string())
    .collect();
    assert_eq!(got, want);
}

#[test]
fn java_constructor_forms() {
    // Overloads by argument count.
    edges(
        &[
            (
                "p/C.java",
                "package p;\nclass C { C() {} C(int a) {} C(String s) {} C(int a, int b) {} }\n",
            ),
            (
                "p/U.java",
                "package p;\nclass U { void a() { new C(); }\n void b() { new C(1); }\n void c() { new C(1, 2); } }\n",
            ),
        ],
        &[
            "p.U.a -> p.C.C high",
            "p.U.b -> p.C.C medium",
            "p.U.c -> p.C.C high",
        ],
    );
    // An anonymous body, and `this(…)` and `super(…)`.
    edges(
        &[
            (
                "p/C.java",
                "package p;\nclass C<T> { C(int a) {} void go() {} }\n",
            ),
            (
                "p/U.java",
                "package p;\nclass U extends C<String> { U() { this(1); }\n U(int a) { super(a); }\n void m() { new C<>(1) { void on() {} }; } }\n",
            ),
        ],
        &[
            "p.U.U -> p.U.U high",
            "p.U.U -> p.C.C high",
            "p.U.m -> p.C.C high",
        ],
    );
    // A method named like a class is not its construction.
    edges(
        &[
            (
                "p/F.java",
                "package p;\npublic class F { public static F.T T(int a) { return new T(a); }\n public static class T { public T(int a) {} } }\n",
            ),
            (
                "q/U.java",
                "package q;\nimport static p.F.T;\nclass U { void m() { T(1); }\n void n() { new T(1); } }\n",
            ),
        ],
        &[
            "p.F.T -> p.F.T.T high",
            "q.U.m -> p.F.T high",
            "q.U.n -> p.F.T.T high",
        ],
    );
    // `outer.new Inner()` names no class of the scopes around it.
    edges(
        &[
            QC,
            (
                "p/U.java",
                "package p;\nclass Outer { class C { C(int a) {} } }\nclass U { void m(Outer o) { o.new C(1); } }\n",
            ),
        ],
        &["p.U.m -> p.Outer.C.C high"],
    );
    // No constructor is written: no edge, and the one record of the site.
    let bare = ("p/C.java", "package p;\nclass C { void x() {} }\n");
    let u = (
        "p/U.java",
        "package p;\nclass U { void m() { new C(); } }\n",
    );
    let (got, unresolved) = run(&[bare, u], &[], false);
    assert!(
        got.is_empty() && unresolved == ["C"],
        "{got:?} {unresolved:?}"
    );
    edges(&[bare, QC, u], &[]);
    // `C::new`.
    let (got, _) = run(
        &[
            PC,
            (
                "p/U.java",
                "package p;\nclass U { void m(java.util.stream.IntStream s) { s.mapToObj(C::new); } }\n",
            ),
        ],
        &["--reference-edges"],
        false,
    );
    assert!(
        got.iter().any(|e| e.starts_with("p.U.m -> p.C.C")),
        "{got:?}"
    );
}

#[test]
fn kotlin_and_groovy_read_the_same_order() {
    let k = |p: &str| {
        format!(
            "package {p}\nclass C(a: Int) {{\n    companion object {{\n        fun st() {{}}\n    }}\n}}\n"
        )
    };
    let ku = |i: &str| {
        format!(
            "package p\n{i}class U {{\n    fun m() {{\n        C(1)\n        C.st()\n    }}\n}}\n"
        )
    };
    let g = |p: &str| {
        format!("package {p}\nclass C {{ C(int a) {{}}\n static void st() {{}} }}\n")
    };
    let gu = |i: &str| {
        format!("package p\n{i}class U {{ void m() {{ new C(1); C.st() }} }}\n")
    };
    for (ext, ctor, c, u) in [
        (
            "kt",
            "",
            &k as &dyn Fn(&str) -> String,
            &ku as &dyn Fn(&str) -> String,
        ),
        ("groovy", ".C", &g, &gu),
    ] {
        let (pc, qc, pu) = (
            format!("p/C.{ext}"),
            format!("q/C.{ext}"),
            format!("p/U.{ext}"),
        );
        for (imports, q, want) in [
            ("", false, "p"),
            ("import java.util.UUID\n", false, "p"),
            ("import q.*\n", true, "p"),
            ("import q.C\n", true, "q"),
            ("import ext.C\n", false, ""),
        ] {
            let (pt, qt, ut) = (c("p"), c("q"), u(imports));
            let mut files = vec![(pc.as_str(), pt.as_str()), (pu.as_str(), ut.as_str())];
            if q {
                files.push((qc.as_str(), qt.as_str()));
            }
            let made = format!("p.U.m -> {want}.C{ctor} high");
            let called = format!("p.U.m -> {want}.C.st high");
            let want: Vec<&str> = if want.is_empty() {
                Vec::new()
            } else {
                vec![&made, &called]
            };
            edges(&files, &want);
        }
    }
    // Kotlin: a nested class, and secondary constructors only.
    edges(
        &[
            (
                "p/O.kt",
                "package p\nclass O {\n    class C(a: Int)\n    fun n() { C(1) }\n}\nclass C {\n    constructor(a: Int) {}\n    constructor(a: Int, b: Int) {}\n}\n",
            ),
            (
                "p/U.kt",
                "package p\nclass U {\n    fun m() {\n        C(1)\n    }\n    fun n() {\n        O.C(1)\n    }\n}\n",
            ),
        ],
        &[
            "p.O.n -> p.O.C high",
            "p.U.m -> p.C high",
            "p.U.n -> p.O.C high",
        ],
    );
}

/// A Spock feature's name holds dots; its class is still the spec.
#[test]
fn a_spock_feature_reads_its_specs_scopes() {
    edges(
        &[
            (
                "p/G.groovy",
                "package p\nclass G { static int go(int a) { a } }\n",
            ),
            (
                "p/GSpec.groovy",
                "package p\nclass GSpec extends spock.lang.Specification {\n    void 'G.go returns 1. always'() {\n        expect:\n        G.go(1) == 1\n    }\n}\n",
            ),
        ],
        &["p.GSpec.G.go returns 1. always -> p.G.go high"],
    );
}

/// A Kotlin Multiplatform class: the platform's own `actual` beside the
/// caller, else the `expect` declaration.
#[test]
fn a_kotlin_expect_class_is_constructed_once() {
    let (got, _) = run(
        &[
            (
                "src/commonMain/p/B.kt",
                "package p\nexpect class B(a: Int)\n",
            ),
            (
                "src/jvmMain/p/B.kt",
                "package p\nactual class B actual constructor(a: Int)\n",
            ),
            (
                "src/jsMain/p/B.kt",
                "package p\nactual class B actual constructor(a: Int)\n",
            ),
            ("src/jvmMain/p/J.kt", "package p\nfun j() {\n    B(1)\n}\n"),
            (
                "src/commonTest/p/T.kt",
                "package p\nfun t() {\n    B(1)\n}\n",
            ),
        ],
        &[],
        true,
    );
    for want in [
        "p.t -> src/commonMain/p/B.kt:p.B high",
        "p.j -> src/jvmMain/p/B.kt:p.B high",
    ] {
        assert!(got.contains(want), "{got:#?}");
    }
    assert_eq!(
        got.iter()
            .filter(|e| e.starts_with("p.t ") || e.starts_with("p.j "))
            .count(),
        2,
        "{got:#?}"
    );
}
