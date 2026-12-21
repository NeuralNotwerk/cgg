//! A bare field name (`store.save()` for `this.store.save()`) takes the
//! field's declared type, and a parameter or local of the name, typed or
//! not (a lambda's, a loop's, a `catch`'s), hides the field. Java reads
//! its locals table for that; Kotlin's properties yield to a lambda or
//! loop variable; in C# an untyped lambda or `foreach` variable leaves
//! the field's type a guess. The other languages where a bare name
//! reaches a field are pinned on the shadowing side.

use std::collections::BTreeSet;
use std::fs;
use std::path::Path;

use assert_cmd::prelude::*;
use std::process::Command;
use tempfile::TempDir;

fn write(dir: &Path, rel: &str, body: &str) {
    let p = dir.join(rel);
    if let Some(parent) = p.parent() {
        fs::create_dir_all(parent).unwrap();
    }
    fs::write(p, body).unwrap();
}

/// Every edge of a run as (src, dst, confidence).
fn edges(dir: &Path) -> BTreeSet<(String, String, String)> {
    let out = Command::cargo_bin("cgg")
        .expect("cgg binary")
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
            )
        })
        .collect()
}

/// The last two segments of a qualified name, last first.
fn tail(qn: &str) -> Vec<&str> {
    qn.rsplit(['.', ':'])
        .filter(|s| !s.is_empty())
        .take(2)
        .collect()
}

/// The confidences of the edges from the method `caller` to `owner`'s
/// `save` (any separator, either case).
fn to(es: &BTreeSet<(String, String, String)>, caller: &str, owner: &str) -> Vec<String> {
    es.iter()
        .filter(|(s, d, _)| {
            tail(s).first() == Some(&caller)
                && tail(d)
                    .first()
                    .is_some_and(|m| m.eq_ignore_ascii_case("save"))
                && tail(d).get(1) == Some(&owner)
        })
        .map(|(_, _, c)| c.clone())
        .collect()
}

fn high(es: &BTreeSet<(String, String, String)>, caller: &str, owner: &str) -> bool {
    to(es, caller, owner).iter().any(|c| c == "high")
}

#[test]
fn java_bare_field_is_typed_unless_a_local_or_parameter_hides_it() {
    let dir = TempDir::new().unwrap();
    write(
        dir.path(),
        "app/Repo.java",
        "package app;\npublic class Repo { public void save() {} }\n",
    );
    write(
        dir.path(),
        "app/Other.java",
        "package app;\npublic class Other { public void save() {} }\n",
    );
    write(
        dir.path(),
        "app/Service.java",
        "package app;\nimport java.util.List;\npublic class Service {\n    private Repo store;\n private List<Other> others;\n    public void fieldBare() { store.save(); }\n    public void paramShadow(Other store) { store.save(); }\n    public void localShadow() { Other store = new Other(); store.save(); }\n    public void lambdaShadow() { others.forEach(store -> store.save()); }\n    public void forShadow() { for (Other store : others) { store.save(); } }\n    public void catchShadow() { try { } catch (RuntimeException store) { store.save(); } }\n    public void afterBlock() { { Other store = null; store.save(); } store.save(); }\n}\n",
    );
    let es = edges(dir.path());
    assert!(high(&es, "fieldBare", "Repo"), "{es:?}");
    assert!(to(&es, "fieldBare", "Other").is_empty(), "{es:?}");
    assert!(high(&es, "paramShadow", "Other") && high(&es, "localShadow", "Other"));
    for m in [
        "paramShadow",
        "localShadow",
        "lambdaShadow",
        "forShadow",
        "catchShadow",
    ] {
        assert!(!high(&es, m, "Repo"), "{m}: {es:?}");
    }
    // The block's local ends with its block: the field after it.
    assert!(high(&es, "afterBlock", "Repo"), "{es:?}");
}

#[test]
fn kotlin_property_yields_to_a_lambda_or_loop_variable() {
    let dir = TempDir::new().unwrap();
    write(
        dir.path(),
        "app/All.kt",
        "package app\nclass Repo { fun save() {} }\nclass Other { fun save() {} }\n    class Service {\n    private val store: Repo = Repo()\n    private val others: List<Other> = listOf()\n    fun fieldBare() { store.save() }\n    fun lambdaShadow() { others.forEach { store -> store.save() } }\n    fun forShadow() { for (store in others) { store.save() } }\n}\n",
    );
    let es = edges(dir.path());
    assert!(high(&es, "fieldBare", "Repo"), "{es:?}");
    for m in ["lambdaShadow", "forShadow"] {
        assert!(!high(&es, m, "Repo"), "{m}: {es:?}");
    }
}

/// The languages whose bare names already reached a field: the field's
/// type wins at a bare site, and never where a local or parameter of the
/// name is in scope.
#[test]
fn other_languages_bare_field_and_shadows() {
    let cases: &[(&str, &str)] = &[
        (
            "All.cs",
            "namespace App {\npublic class Repo { public void save() {} }\npublic class Other { public void save() {} }\n    public class Service {\n private Repo store;\n private System.Collections.Generic.List<Other> others;\n    public void fieldBare() { store.save(); }\n    public void paramShadow(Other store) { store.save(); }\n    public void lambdaShadow() { others.ForEach(store => store.save()); }\n    public void forShadow() { foreach (var store in others) { store.save(); } }\n}\n}\n",
        ),
        (
            "All.scala",
            "package app\nclass Repo { def save(): Unit = {} }\nclass Other { def save(): Unit = {} }\n    class Service {\n  private val store: Repo = new Repo()\n  private val others: List[Other] = List()\n    def fieldBare(): Unit = { store.save() }\n    def paramShadow(store: Other): Unit = { store.save() }\n    def lambdaShadow(): Unit = { others.foreach(store => store.save()) }\n}\n",
        ),
        (
            "All.groovy",
            "package app\nclass Repo { void save() {} }\nclass Other { void save() {} }\n    class Service {\n    private Repo store\n    List<Other> others\n    void fieldBare() { store.save() }\n    void paramShadow(Other store) { store.save() }\n    void lambdaShadow() { others.each { store -> store.save() } }\n}\n",
        ),
        (
            "all.dart",
            "class Repo { void save() {} }\nclass Other { void save() {} }\n    class Service {\n  final Repo store = Repo();\n  final List<Other> others = [];\n    void fieldBare() { store.save(); }\n    void paramShadow(Other store) { store.save(); }\n    void lambdaShadow() { others.forEach((store) => store.save()); }\n}\n",
        ),
        (
            "All.swift",
            "class Repo { func save() {} }\nclass Other { func save() {} }\n    class Service {\n    let store: Repo = Repo()\n    var others: [Other] = []\n    func fieldBare() { store.save() }\n    func paramShadow(store: Other) { store.save() }\n    func lambdaShadow() { others.forEach { store in store.save() } }\n}\n",
        ),
        (
            "all.cpp",
            "class Repo { public: void save() {} };\nclass Other { public: void save() {} };\n    class Service {\n    Repo store;\npublic:\n    void fieldBare() { store.save(); }\n    void paramShadow(Other store) { store.save(); }\n    void lambdaShadow() { auto f = [](Other store) { store.save(); }; }\n};\n",
        ),
    ];
    for (file, src) in cases {
        let dir = TempDir::new().unwrap();
        write(dir.path(), file, src);
        let es = edges(dir.path());
        assert!(high(&es, "fieldBare", "Repo"), "{file}: {es:?}");
        assert!(high(&es, "paramShadow", "Other"), "{file}: {es:?}");
        for m in ["paramShadow", "lambdaShadow", "forShadow"] {
            assert!(!high(&es, m, "Repo"), "{file} {m}: {es:?}");
        }
    }
}
