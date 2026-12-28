//! Lookups through a class hierarchy: an overload a class inherits beside
//! its own (`log("x")` in a class declaring only `log(a, b)`), a receiver
//! typed by a class that declares no member (`Mid x; x.m()` for an
//! inherited `Base.m`), a typed receiver reaching an inherited method, a
//! field a class inherits from an in-tree base, and override edges into
//! test subclasses. Each test pins both sides.

use std::collections::BTreeSet;
use std::fs;
use std::path::Path;

use assert_cmd::prelude::*;
use std::process::Command;
use tempfile::TempDir;

fn cgg() -> Command {
    Command::cargo_bin("cgg").expect("cgg binary")
}

fn write(dir: &Path, rel: &str, body: &str) {
    let p = dir.join(rel);
    if let Some(parent) = p.parent() {
        fs::create_dir_all(parent).unwrap();
    }
    fs::write(p, body).unwrap();
}

/// Every edge of a run as (src, dst, confidence, site line).
fn edges(dir: &Path) -> BTreeSet<(String, String, String, u64)> {
    let out = cgg()
        .args(["-t", "json", "--jobs", "1"])
        .arg(dir)
        .assert()
        .success();
    let doc: serde_json::Value =
        serde_json::from_slice(&out.get_output().stdout).expect("json graph");
    let name = |id: &serde_json::Value| -> String {
        doc["callables"]
            .get(id.as_str().unwrap_or_default())
            .and_then(|c| c["qualified_name"].as_str())
            .unwrap_or_default()
            .to_string()
    };
    doc["edges"]
        .as_array()
        .unwrap()
        .iter()
        .map(|e| {
            (
                name(&e["src"]),
                name(&e["dst"]),
                e["confidence"].as_str().unwrap_or_default().to_string(),
                e["site_line"].as_u64().unwrap_or_default(),
            )
        })
        .collect()
}

fn has(
    es: &BTreeSet<(String, String, String, u64)>,
    src: &str,
    dst: &str,
    conf: Option<&str>,
) -> bool {
    es.iter()
        .any(|(s, d, c, _)| s == src && d == dst && conf.is_none_or(|x| x == c))
}

fn has_at(
    es: &BTreeSet<(String, String, String, u64)>,
    src: &str,
    dst: &str,
    line: u64,
) -> bool {
    es.iter()
        .any(|(s, d, _, l)| s == src && d == dst && *l == line)
}

// ---------------------------------------------------------------------
// `member_of_calling_class` and the intra-file linker read arity
// ---------------------------------------------------------------------

/// `(dir, files, caller, own overload, inherited overload)`: the call on
/// line 4 of the child file is `log("x")` / `log("a", "b")` / `this.log("y")`.
type OverloadCase = (
    &'static str,
    &'static [(&'static str, &'static str)],
    &'static str,
    &'static str,
    &'static str,
);

const OVERLOAD_CASES: &[OverloadCase] = &[
    (
        "java",
        &[
            (
                "Base.java",
                "package p;\npublic class Base { public void log(String s) {} }\n",
            ),
            (
                "Child.java",
                "package p;\npublic class Child extends Base {\n  public void log(String a, String b) {}\n  public void run() { log(\"x\"); log(\"a\", \"b\"); this.log(\"y\"); }\n}\n",
            ),
        ],
        "p.Child.run",
        "p.Child.log",
        "p.Base.log",
    ),
    (
        "csharp",
        &[
            (
                "Base.cs",
                "namespace N { public class Base { public void Log(string s) {} } }\n",
            ),
            (
                "Child.cs",
                "namespace N { public class Child : Base {\n  public void Log(string a, string b) {}\n  public void Run() { Log(\"x\"); Log(\"a\", \"b\"); this.Log(\"y\"); }\n} }\n",
            ),
        ],
        "N.Child.Run",
        "N.Child.Log",
        "N.Base.Log",
    ),
    (
        "kotlin",
        &[
            (
                "Base.kt",
                "package p\nopen class Base { fun log(s: String) {} }\n",
            ),
            (
                "Child.kt",
                "package p\nclass Child : Base() {\n  fun log(a: String, b: String) {}\n  fun run() { log(\"x\"); log(\"a\", \"b\"); this.log(\"y\") }\n}\n",
            ),
        ],
        "p.Child.run",
        "p.Child.log",
        "p.Base.log",
    ),
    (
        "groovy",
        &[
            (
                "Base.groovy",
                "package p\nclass Base { void log(String s) {} }\n",
            ),
            (
                "Child.groovy",
                "package p\nclass Child extends Base {\n  void log(String a, String b) {}\n  void run() { log(\"x\"); log(\"a\", \"b\"); this.log(\"y\") }\n}\n",
            ),
        ],
        "p.Child.run",
        "p.Child.log",
        "p.Base.log",
    ),
    (
        "scala",
        &[
            (
                "Base.scala",
                "package p\nclass Base { def log(s: String): Unit = {} }\n",
            ),
            (
                "Child.scala",
                "package p\nclass Child extends Base {\n  def log(a: String, b: String): Unit = {}\n  def run(): Unit = { log(\"x\"); log(\"a\", \"b\"); this.log(\"y\") }\n}\n",
            ),
        ],
        "Child::run",
        "Child::log",
        "Base::log",
    ),
    (
        "swift",
        &[
            ("Base.swift", "class Base { func log(_ s: String) {} }\n"),
            (
                "Child.swift",
                "class Child: Base {\n  func log(_ a: String, _ b: String) {}\n  func run() { log(\"x\"); log(\"a\", \"b\"); self.log(\"y\") }\n}\n",
            ),
        ],
        "Child.run",
        "Child.log",
        "Base.log",
    ),
];

#[test]
fn a_call_no_own_overload_takes_binds_the_inherited_overload() {
    for (lang, files, caller, own, inherited) in OVERLOAD_CASES {
        let dir = TempDir::new().unwrap();
        for (rel, body) in *files {
            write(dir.path(), rel, body);
        }
        let es = edges(dir.path());
        assert!(
            has(&es, caller, inherited, Some("high")),
            "{lang}: one-argument call binds the inherited overload: {es:?}"
        );
        assert!(
            has(&es, caller, own, Some("high")),
            "{lang}: two-argument call keeps the class's own overload: {es:?}"
        );
        let to_own = es
            .iter()
            .filter(|(s, d, _, _)| s == caller && d == own)
            .count();
        assert_eq!(
            to_own, 1,
            "{lang}: only the two-argument call reaches the own overload: {es:?}"
        );
    }
}

/// C++ name lookup stops at the derived class: its `log` hides every base
/// overload, so the reading is the class's own, as before.
#[test]
fn cpp_name_hiding_keeps_the_derived_overload() {
    let dir = TempDir::new().unwrap();
    write(
        dir.path(),
        "a.cpp",
        "class Base { public: void log(const char* s) {} };\nclass Child : public Base {\npublic:\n  void log(const char* a, const char* b) {}\n  void run() { log(\"a\", \"b\"); }\n};\n",
    );
    let es = edges(dir.path());
    assert!(has(&es, "Child::run", "Child::log", None), "{es:?}");
    assert!(!has(&es, "Child::run", "Base::log", None), "{es:?}");
}

/// A Kotlin bare call that no member takes and no base declares is left
/// to the rest of the lookup (a top-level function of the name), never
/// claimed by the class.
#[test]
fn kotlin_bare_call_no_member_takes_reaches_a_top_level_function() {
    let dir = TempDir::new().unwrap();
    write(dir.path(), "Util.kt", "package p\nfun log(s: String) {}\n");
    write(
        dir.path(),
        "Child.kt",
        "package p\nclass Child {\n  fun log(a: String, b: String) {}\n  fun run() { log(\"x\") }\n}\n",
    );
    let es = edges(dir.path());
    assert!(!has(&es, "p.Child.run", "p.Child.log", None), "{es:?}");
}

// ---------------------------------------------------------------------
// A receiver typed by a member-less class
// ---------------------------------------------------------------------

#[test]
fn a_receiver_typed_by_an_empty_subclass_binds_the_inherited_member_high() {
    let cases: &[(&str, &str, &str, &str, &str)] = &[
        (
            "java",
            "A.java",
            "package p;\nclass Base { void m() {} }\nclass Mid extends Base {}\nclass User { void go() { Mid x = new Mid(); x.m(); } }\n",
            "p.User.go",
            "p.Base.m",
        ),
        (
            "csharp",
            "A.cs",
            "namespace N {\nclass Base { public void M() {} }\nclass Mid : Base {}\nclass U { void Go() { Mid y = new Mid(); y.M(); } }\n}\n",
            "N.U.Go",
            "N.Base.M",
        ),
        (
            "kotlin",
            "a.kt",
            "package p\nopen class Base { fun m() {} }\nopen class Mid : Base()\nclass U { fun go() { val x = Mid(); x.m() } }\n",
            "p.U.go",
            "p.Base.m",
        ),
        (
            "python",
            "a.py",
            "class Base:\n    def m(self): pass\nclass Mid(Base):\n    pass\ndef go():\n    x = Mid()\n    x.m()\n",
            "a.go",
            "a.Base.m",
        ),
        (
            "swift",
            "a.swift",
            "class Base { func m() {} }\nclass Mid: Base {}\nfunc go() { let x = Mid(); x.m() }\n",
            "go",
            "Base.m",
        ),
        (
            "typescript",
            "a.ts",
            "class Base { m() {} }\nclass Mid extends Base {}\nfunction go() { const x = new Mid(); x.m(); }\n",
            "go",
            "Base.m",
        ),
    ];
    for (lang, rel, body, caller, callee) in cases {
        let dir = TempDir::new().unwrap();
        write(dir.path(), rel, body);
        let es = edges(dir.path());
        assert!(
            has(&es, caller, callee, Some("high")),
            "{lang}: inherited through a member-less class: {es:?}"
        );
    }
}

/// Two member-less classes of one name: where the scopes say which one the
/// receiver's type is, the inherited member is certain; so it is for a type
/// read from another file's signature, which that file's scopes settle.
#[test]
fn two_empty_classes_of_one_name_are_told_apart_by_scope_alone() {
    let dir = TempDir::new().unwrap();
    write(
        dir.path(),
        "a/Base.java",
        "package a;\npublic class Base { public void m() {} }\n",
    );
    write(
        dir.path(),
        "a/Mid.java",
        "package a;\npublic class Mid extends Base {}\n",
    );
    write(
        dir.path(),
        "b/Mid.java",
        "package b;\npublic class Mid extends a.Base {}\n",
    );
    write(
        dir.path(),
        "a/User.java",
        "package a;\nclass User {\n  void go() { Mid x = new Mid(); x.m(); }\n\
         \x20 void far() { Fac.mk().m(); }\n}\n",
    );
    write(
        dir.path(),
        "a/Fac.java",
        "package a;\npublic class Fac { static Mid mk() { return null; } }\n",
    );
    let es = edges(dir.path());
    assert!(has(&es, "a.User.go", "a.Base.m", Some("high")), "{es:?}");
    assert!(has(&es, "a.User.far", "a.Base.m", Some("high")), "{es:?}");
}

// ---------------------------------------------------------------------
// A typed receiver reaching an inherited method
// ---------------------------------------------------------------------

#[test]
fn a_field_or_local_typed_by_a_subclass_reaches_the_inherited_method() {
    let dir = TempDir::new().unwrap();
    write(
        dir.path(),
        "g/Gizmo.java",
        "package g;\npublic class Gizmo {\n  public Group parent;\n  public boolean visible;\n  public boolean isVisible() {\n    if (parent == null) return visible;\n    return visible && parent.isVisible();\n  }\n  public boolean isActive() {\n    Group p = parent;\n    return p != null && p.isActive();\n  }\n}\n",
    );
    write(
        dir.path(),
        "g/Group.java",
        "package g;\npublic class Group extends Gizmo {\n  public void add(Gizmo g) {}\n}\n",
    );
    write(
        dir.path(),
        "g/Visual.java",
        "package g;\npublic class Visual extends Gizmo {\n  public boolean isVisible() { return true; }\n}\n",
    );
    let es = edges(dir.path());
    assert!(
        has_at(&es, "g.Gizmo.isVisible", "g.Gizmo.isVisible", 7),
        "field typed Group: {es:?}"
    );
    assert!(
        has_at(&es, "g.Gizmo.isActive", "g.Gizmo.isActive", 11),
        "local typed Group: {es:?}"
    );
    assert!(
        !has(&es, "g.Gizmo.isVisible", "g.Visual.isVisible", None),
        "Visual is not a Group: {es:?}"
    );
}

// ---------------------------------------------------------------------
// Inherited field types
// ---------------------------------------------------------------------

#[test]
fn a_field_a_class_inherits_types_its_calls() {
    // (lang, file, body, caller, callee): `Other.find` is a same-named
    // decoy the untyped reading would also reach.
    let cases: &[(&str, &str, &str, &str, &str)] = &[
        (
            "csharp",
            "A.cs",
            "namespace N {\npublic class Svc { public void Find() {} }\npublic class Other { public void Find() {} }\npublic class BaseRes { protected Svc svc; }\npublic class Res : BaseRes { void Get() { this.svc.Find(); } }\n}\n",
            "N.Res.Get",
            "N.Svc.Find",
        ),
        (
            "dart",
            "a.dart",
            "class Svc { void find() {} }\nclass Other { void find() {} }\nclass BaseRes { Svc svc = Svc(); }\nclass Res extends BaseRes { void get() { svc.find(); } }\n",
            "Res::get",
            "Svc::find",
        ),
        (
            "groovy",
            "A.groovy",
            "package p\nclass Svc { void find() {} }\nclass Other { void find() {} }\nclass BaseRes { protected Svc svc }\nclass Res extends BaseRes { void get() { this.svc.find() } }\n",
            "p.Res.get",
            "p.Svc.find",
        ),
        (
            "kotlin",
            "a.kt",
            "package p\nclass Svc { fun find() {} }\nclass Other { fun find() {} }\nopen class BaseRes { protected val svc: Svc = Svc() }\nclass Res : BaseRes() { fun get() { svc.find() } }\n",
            "p.Res.get",
            "p.Svc.find",
        ),
        (
            "php",
            "a.php",
            "<?php\nclass Svc { public function find() {} }\nclass Other { public function find() {} }\nclass BaseRes { protected Svc $svc; }\nclass Res extends BaseRes { public function get() { $this->svc->find(); } }\n",
            "Res::get",
            "Svc::find",
        ),
        (
            "python",
            "a.py",
            "class Svc:\n    def find(self): pass\nclass Other:\n    def find(self): pass\nclass BaseRes:\n    def __init__(self):\n        self.svc = Svc()\nclass Res(BaseRes):\n    def get(self):\n        self.svc.find()\n",
            "a.Res.get",
            "a.Svc.find",
        ),
        (
            "scala",
            "a.scala",
            "package p\nclass Svc { def find(): Unit = {} }\nclass Other { def find(): Unit = {} }\nclass BaseRes { protected val svc: Svc = new Svc() }\nclass Res extends BaseRes { def get(): Unit = { this.svc.find() } }\n",
            "Res::get",
            "Svc::find",
        ),
        (
            "swift",
            "a.swift",
            "class Svc { func find() {} }\nclass Other { func find() {} }\nclass BaseRes { var svc: Svc = Svc() }\nclass Res: BaseRes { func get() { self.svc.find() } }\n",
            "Res.get",
            "Svc.find",
        ),
        (
            "typescript",
            "a.ts",
            "class Svc { find() {} }\nclass Other { find() {} }\nclass BaseRes { protected svc: Svc = new Svc(); }\nclass Res extends BaseRes { get() { this.svc.find(); } }\n",
            "Res.get",
            "Svc.find",
        ),
    ];
    for (lang, rel, body, caller, callee) in cases {
        let dir = TempDir::new().unwrap();
        write(dir.path(), rel, body);
        let es = edges(dir.path());
        assert!(
            has(&es, caller, callee, Some("high")),
            "{lang}: inherited field types the call: {es:?}"
        );
        let decoy = callee.replace("Svc", "Other");
        assert!(
            !has(&es, caller, &decoy, None),
            "{lang}: not the same-named decoy: {es:?}"
        );
    }
}

/// Java across files: `this.f` and a bare `f` no local or parameter binds
/// both read the inherited field's declaration (`high`).
#[test]
fn java_inherited_field_through_this_and_bare() {
    let dir = TempDir::new().unwrap();
    write(
        dir.path(),
        "r/BaseResource.java",
        "package r;\npublic class BaseResource {\n  protected DatasetService datasetService;\n}\n",
    );
    write(
        dir.path(),
        "r/DatasetService.java",
        "package r;\npublic class DatasetService extends DelegatingDao {}\n",
    );
    write(
        dir.path(),
        "r/DelegatingDao.java",
        "package r;\npublic class DelegatingDao { public void find() {} }\n",
    );
    write(
        dir.path(),
        "r/OtherDao.java",
        "package r;\npublic class OtherDao { public void find() {} }\n",
    );
    write(
        dir.path(),
        "r/DatasetResource.java",
        "package r;\npublic class DatasetResource extends BaseResource {\n  public void get() { datasetService.find(); }\n  public void get2() { this.datasetService.find(); }\n}\n",
    );
    let es = edges(dir.path());
    assert!(
        has(
            &es,
            "r.DatasetResource.get2",
            "r.DelegatingDao.find",
            Some("high")
        ),
        "this.field: {es:?}"
    );
    assert!(
        has(
            &es,
            "r.DatasetResource.get",
            "r.DelegatingDao.find",
            Some("high")
        ),
        "bare field: {es:?}"
    );
    for caller in ["r.DatasetResource.get", "r.DatasetResource.get2"] {
        assert!(
            !has(&es, caller, "r.OtherDao.find", None),
            "typed, not by name: {es:?}"
        );
    }
}

/// A field the class declares itself hides the inherited one, and a base
/// two classes share the name of contributes nothing.
#[test]
fn own_fields_win_and_ambiguous_bases_contribute_nothing() {
    let dir = TempDir::new().unwrap();
    write(
        dir.path(),
        "A.cs",
        "namespace N {\npublic class Svc { public void Find() {} }\npublic class Other { public void Find() {} }\npublic class BaseRes { protected Svc svc; }\npublic class Res : BaseRes { private new Other svc; void Get() { this.svc.Find(); } }\n}\n",
    );
    let es = edges(dir.path());
    assert!(
        has(&es, "N.Res.Get", "N.Other.Find", Some("high")),
        "{es:?}"
    );
    assert!(!has(&es, "N.Res.Get", "N.Svc.Find", None), "{es:?}");

    let dir = TempDir::new().unwrap();
    write(
        dir.path(),
        "a/Svc.java",
        "package a;\npublic class Svc { public void find() {} }\n",
    );
    write(
        dir.path(),
        "a/Other.java",
        "package a;\npublic class Other { public void find() {} }\n",
    );
    write(
        dir.path(),
        "a/BaseRes.java",
        "package a;\npublic class BaseRes { protected Svc svc; void a() {} }\n",
    );
    write(
        dir.path(),
        "b/BaseRes.java",
        "package b;\npublic class BaseRes { protected a.Other svc; void b() {} }\n",
    );
    write(
        dir.path(),
        "a/Res.java",
        "package a;\npublic class Res extends BaseRes { void get() { this.svc.find(); } }\n",
    );
    let es = edges(dir.path());
    // `BaseRes` is the one of the package `a`.
    assert!(has(&es, "a.Res.get", "a.Svc.find", Some("high")), "{es:?}");
    assert!(!has(&es, "a.Res.get", "a.Other.find", None), "{es:?}");
}

// ---------------------------------------------------------------------
// Override edges into test subclasses
// ---------------------------------------------------------------------

#[test]
fn override_edges_into_test_subclasses_only_from_test_callers() {
    let dir = TempDir::new().unwrap();
    write(
        dir.path(),
        "src/main/java/p/Svc.java",
        "package p;\npublic class Svc {\n  protected void hook() {}\n  public void run() { hook(); this.hook(); }\n}\n",
    );
    write(
        dir.path(),
        "src/main/java/p/Prod.java",
        "package p;\npublic class Prod extends Svc { @Override protected void hook() {} }\n",
    );
    write(
        dir.path(),
        "src/test/java/p/SvcTest.java",
        "package p;\npublic class SvcTest {\n  static class Fake extends Svc { @Override protected void hook() {} }\n  public void testRun() { new Fake().run(); }\n}\n",
    );
    write(
        dir.path(),
        "src/test/java/p/BaseTest.java",
        "package p;\npublic class BaseTest {\n  protected void setUp() {}\n  public void runAll() { setUp(); }\n}\n",
    );
    write(
        dir.path(),
        "src/test/java/p/ChildTest.java",
        "package p;\npublic class ChildTest extends BaseTest { @Override protected void setUp() {} }\n",
    );
    let es = edges(dir.path());
    assert!(
        has(&es, "p.Svc.run", "p.Prod.hook", Some("medium")),
        "a production override stays: {es:?}"
    );
    assert!(
        !has(&es, "p.Svc.run", "p.SvcTest.Fake.hook", None),
        "no production edge into a test double: {es:?}"
    );
    assert!(
        has(&es, "p.BaseTest.runAll", "p.ChildTest.setUp", None),
        "a test caller keeps its test overrides: {es:?}"
    );
}

/// With only a test subclass overriding, the production call is certain.
#[test]
fn a_test_only_override_does_not_lower_a_production_call() {
    let dir = TempDir::new().unwrap();
    write(
        dir.path(),
        "src/main/java/p/Svc.java",
        "package p;\npublic class Svc {\n  protected void hook() {}\n  public void run() { hook(); }\n}\n",
    );
    write(
        dir.path(),
        "src/test/java/p/SvcTest.java",
        "package p;\npublic class SvcTest {\n  static class Fake extends Svc { @Override protected void hook() {} }\n}\n",
    );
    let es = edges(dir.path());
    assert!(has(&es, "p.Svc.run", "p.Svc.hook", Some("high")), "{es:?}");
}
