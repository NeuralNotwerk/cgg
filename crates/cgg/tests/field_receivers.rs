//! Issue #18 R1: a method call through a class field whose declared type
//! names one class binds that class's method only, at `high`, whether the
//! field is written bare (`realm.doImport()`) or through the instance
//! (`this.realm`, `self.realm`, `this->realm`, `$this->realm`). A local or
//! parameter of the calling method with the field's name still wins.

use assert_cmd::Command;
use std::fs;
use tempfile::TempDir;

/// Every edge of the run as `(caller, callee, confidence)`, by qualified
/// name.
fn edges(file: &str, body: &str) -> Vec<(String, String, String)> {
    let tmp = TempDir::new().unwrap();
    fs::write(tmp.path().join(file), body).unwrap();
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
                e["confidence"].as_str().unwrap().to_string(),
            )
        })
        .collect()
}

/// The callees of `src` with their confidence, sorted.
fn from(edges: &[(String, String, String)], src: &str) -> Vec<(String, String)> {
    let mut v: Vec<(String, String)> = edges
        .iter()
        .filter(|(s, _, _)| s == src)
        .map(|(_, d, c)| (d.clone(), c.clone()))
        .collect();
    v.sort();
    v
}

/// The shared assertions: `bare` and `through` (the field written bare and
/// through the instance) reach only `svc` at `high`; `param` (a
/// parameter named like the field, of another type) reaches only `other`;
/// `local` (a local named like the field, of another type), when given,
/// is not read as the field.
#[allow(clippy::too_many_arguments)]
fn check(
    file: &str,
    body: &str,
    svc: &str,
    other: &str,
    bare: &str,
    through: &str,
    param: &str,
    local: Option<&str>,
) {
    let e = edges(file, body);
    let high = |d: &str| vec![(d.to_string(), "high".to_string())];
    assert_eq!(from(&e, bare), high(svc), "bare field: {e:#?}");
    assert_eq!(
        from(&e, through),
        high(svc),
        "field through the instance: {e:#?}"
    );
    let p = from(&e, param);
    assert_eq!(p.len(), 1, "parameter shadows the field: {e:#?}");
    assert_eq!(p[0].0, other, "parameter shadows the field: {e:#?}");
    if let Some(local) = local {
        let l = from(&e, local);
        assert!(
            l.iter().any(|(d, _)| d == other) && l != high(svc),
            "local shadows the field: {e:#?}"
        );
    }
}

#[test]
fn dart_field_receiver_binds_its_declared_type() {
    check(
        "a.dart",
        "class Svc { void doImport(String s) {} }\n\
         class Other { void doImport(String s) {} }\n\
         class Runner {\n\
           final Svc realm;\n\
           Runner(this.realm);\n\
           void run(String x) { realm.doImport(x); }\n\
           void viaThis(String x) { this.realm.doImport(x); }\n\
           void viaParam(Other realm) { realm.doImport(\"p\"); }\n\
           void viaLocal() { var realm = Other(); realm.doImport(\"l\"); }\n\
         }\n",
        "Svc::doImport",
        "Other::doImport",
        "Runner::run",
        "Runner::viaThis",
        "Runner::viaParam",
        Some("Runner::viaLocal"),
    );
}

#[test]
fn groovy_field_receiver_binds_its_declared_type() {
    check(
        "A.groovy",
        "class Svc { void doImport(String s) {} }\n\
         class Other { void doImport(String s) {} }\n\
         class Runner {\n\
           private final Svc realm\n\
           Runner(Svc r) { realm = r }\n\
           void run(String x) { realm.doImport(x) }\n\
           void viaThis(String x) { this.realm.doImport(x) }\n\
           void viaParam(Other realm) { realm.doImport(\"p\") }\n\
           void viaLocal() { def realm = new Other(); realm.doImport(\"l\") }\n\
         }\n",
        "Svc.doImport",
        "Other.doImport",
        "Runner.run",
        "Runner.viaThis",
        "Runner.viaParam",
        Some("Runner.viaLocal"),
    );
}

#[test]
fn scala_field_receiver_binds_its_declared_type() {
    check(
        "A.scala",
        "class Svc { def doImport(s: String): Unit = {} }\n\
         class Other { def doImport(s: String): Unit = {} }\n\
         class Runner(other: Other) {\n\
           private val realm: Svc = null\n\
           def run(x: String): Unit = { realm.doImport(x) }\n\
           def viaThis(x: String): Unit = { this.realm.doImport(x) }\n\
           def viaParam(realm: Other): Unit = { realm.doImport(\"p\") }\n\
           def viaLocal(): Unit = { val realm = new Other(); realm.doImport(\"l\") }\n\
         }\n",
        "Svc::doImport",
        "Other::doImport",
        "Runner::run",
        "Runner::viaThis",
        "Runner::viaParam",
        Some("Runner::viaLocal"),
    );
}

#[test]
fn swift_field_receiver_binds_its_declared_type() {
    check(
        "A.swift",
        "class Svc { func doImport(_ s: String) {} }\n\
         class Other { func doImport(_ s: String) {} }\n\
         class Runner {\n\
           let realm: Svc\n\
           init(r: Svc) { realm = r }\n\
           func run(_ x: String) { realm.doImport(x) }\n\
           func viaSelf(_ x: String) { self.realm.doImport(x) }\n\
           func viaParam(realm: Other) { realm.doImport(\"p\") }\n\
           func viaLocal() { let realm = Other(); realm.doImport(\"l\") }\n\
         }\n",
        "Svc.doImport",
        "Other.doImport",
        "Runner.run",
        "Runner.viaSelf",
        "Runner.viaParam",
        Some("Runner.viaLocal"),
    );
}

#[test]
fn cpp_field_receiver_binds_its_declared_type() {
    check(
        "a.cpp",
        "class Svc { public: void doImport(int s) {} };\n\
         class Other { public: void doImport(int s) {} };\n\
         class Runner {\n\
           Svc realm;\n\
         public:\n\
           void run(int x) { realm.doImport(x); }\n\
           void viaThis(int x) { this->realm.doImport(x); }\n\
           void viaParam(Other realm) { realm.doImport(1); }\n\
           void viaLocal() { auto realm = Other(); realm.doImport(2); }\n\
         };\n",
        "Svc::doImport",
        "Other::doImport",
        "Runner::run",
        "Runner::viaThis",
        "Runner::viaParam",
        Some("Runner::viaLocal"),
    );
}

#[test]
fn php_field_receiver_binds_its_declared_type() {
    // PHP reaches a property only through `$this->`; a promoted
    // constructor parameter declares one too. A bare `$realm` is the
    // parameter.
    check(
        "A.php",
        "<?php\n\
         class Svc { public function doImport($s) {} }\n\
         class Other { public function doImport($s) {} }\n\
         class Runner {\n\
           private Svc $realm;\n\
           public function __construct(private Svc $promoted) {}\n\
           public function run($x) { $this->realm->doImport($x); }\n\
           public function viaPromoted($x) { $this->promoted->doImport($x); }\n\
           public function viaParam(Other $realm) { $realm->doImport(1); }\n\
         }\n",
        "Svc::doImport",
        "Other::doImport",
        "Runner::run",
        "Runner::viaPromoted",
        "Runner::viaParam",
        None,
    );
}
