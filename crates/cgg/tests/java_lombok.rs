//! Lombok-generated and record-implicit members are call targets.
//!
//! `crates/cgg-lang/src/plugins/java_lombok.rs` mints them; these tests
//! pin what a reader of the graph sees: a call to a generated accessor
//! binds to a `synthetic` node, the node is never a dead-code finding,
//! and a look-alike annotation that is not Lombok's mints nothing.

use std::fs;
use std::path::Path;

use assert_cmd::prelude::*;
use serde_json::Value;
use std::process::Command;
use tempfile::TempDir;

fn write(dir: &Path, rel: &str, body: &str) {
    let p = dir.join(rel);
    fs::create_dir_all(p.parent().unwrap()).unwrap();
    fs::write(p, body).unwrap();
}

fn graph(dir: &Path) -> Value {
    let out = Command::cargo_bin("cgg")
        .unwrap()
        .args(["-t", "json"])
        .arg(dir)
        .output()
        .unwrap();
    assert!(out.status.success());
    serde_json::from_slice(&out.stdout).unwrap()
}

/// Every callable, whether the document keys them by id or lists them.
fn callables(g: &Value) -> Vec<Value> {
    match &g["callables"] {
        Value::Array(a) => a.clone(),
        Value::Object(m) => m
            .iter()
            .map(|(id, c)| {
                let mut c = c.clone();
                c["id"] = Value::String(id.clone());
                c
            })
            .collect(),
        _ => Vec::new(),
    }
}

/// (caller qn, callee qn, confidence, callee synthetic)
fn edges(g: &Value) -> Vec<(String, String, String, bool)> {
    let cs = callables(g);
    let by_id = |id: &Value| cs.iter().find(|c| c["id"] == *id).cloned();
    g["edges"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|e| {
            let s = by_id(&e["src"])?;
            let t = by_id(&e["dst"])?;
            Some((
                s["qualified_name"].as_str()?.to_string(),
                t["qualified_name"].as_str()?.to_string(),
                e["confidence"].as_str().unwrap_or("").to_string(),
                t["synthetic"].as_bool().unwrap_or(false),
            ))
        })
        .collect()
}

#[test]
fn calls_to_lombok_accessors_bind_to_synthetic_members() {
    let tmp = TempDir::new().unwrap();
    write(
        tmp.path(),
        "src/com/ex/User.java",
        "package com.ex;\nimport lombok.Builder;\nimport lombok.Data;\n\
         @Data @Builder\npublic class User {\n\
         \x20 private final String id;\n  private String name;\n  private boolean active;\n}\n",
    );
    write(
        tmp.path(),
        "src/com/ex/UserService.java",
        "package com.ex;\npublic class UserService {\n\
         \x20 public String describe(User user) {\n\
         \x20   if (user.isActive()) { return user.getName(); }\n\
         \x20   return user.getId();\n  }\n\
         \x20 public void rename(User user, String n) { user.setName(n); }\n\
         \x20 public Object make() { return User.builder(); }\n}\n",
    );
    let e = edges(&graph(tmp.path()));
    for (from, to) in [
        ("com.ex.UserService.describe", "com.ex.User.isActive"),
        ("com.ex.UserService.describe", "com.ex.User.getName"),
        ("com.ex.UserService.describe", "com.ex.User.getId"),
        ("com.ex.UserService.rename", "com.ex.User.setName"),
        ("com.ex.UserService.make", "com.ex.User.builder"),
    ] {
        assert!(
            e.iter().any(|(s, t, _, syn)| s == from && t == to && *syn),
            "{from} -> {to} missing: {e:?}"
        );
    }
}

#[test]
fn generated_members_are_never_dead_code_findings() {
    let tmp = TempDir::new().unwrap();
    write(
        tmp.path(),
        "src/P.java",
        "import lombok.Value;\n@Value public class P { int x; String y; }\n",
    );
    write(
        tmp.path(),
        "src/R.java",
        "public record R(int a, int b) {}\n",
    );
    let out = tmp.path().join("dead.json");
    Command::cargo_bin("cgg")
        .unwrap()
        .args(["--no-graph", "--dead-code", "--dead-code-format", "json"])
        .args(["--dead-code-confidence", "low"])
        .arg("--dead-code-report")
        .arg(&out)
        .arg(tmp.path())
        .assert()
        .success();
    let report: Value = serde_json::from_str(&fs::read_to_string(&out).unwrap()).unwrap();
    let findings = report["findings"].to_string();
    for generated in ["P.getX", "P.getY", "P.toString", "R.a", "R.b", "R.R"] {
        assert!(!findings.contains(generated), "{generated}: {findings}");
    }
}

#[test]
fn a_value_annotation_from_spring_mints_nothing() {
    let tmp = TempDir::new().unwrap();
    write(
        tmp.path(),
        "src/Cfg.java",
        "import org.springframework.beans.factory.annotation.Value;\n\
         public class Cfg { @Value(\"${port}\") int port; }\n",
    );
    let g = graph(tmp.path());
    let cs = callables(&g);
    let names: Vec<&str> = cs
        .iter()
        .filter_map(|c| c["qualified_name"].as_str())
        .collect();
    assert!(names.is_empty(), "{names:?}");
}

/// The overloads of one constructor are one callee: a class with nine
/// constructors still binds `new C(…)` through an import. (Step 1c capped
/// its candidates at 8 definitions rather than 8 callees, so a ninth
/// overload — often a record's canonical constructor — dropped every call.)
#[test]
fn nine_overloads_are_one_callee_through_an_import() {
    let tmp = TempDir::new().unwrap();
    let ctors: String = (1..=9)
        .map(|k| {
            let ps: Vec<String> = (0..k).map(|i| format!("int a{i}")).collect();
            format!("    public C({}) {{ }}\n", ps.join(", "))
        })
        .collect();
    write(
        tmp.path(),
        "a/b/Cfg.java",
        &format!(
            "package a.b;\npublic class Cfg {{\n  public static class C {{\n{ctors}  }}\n}}\n"
        ),
    );
    write(
        tmp.path(),
        "a/b/Use.java",
        "package a.b;\nimport a.b.Cfg.C;\npublic class Use {\n  Object f() { return new C(1, 2, 3); }\n}\n",
    );
    let e = edges(&graph(tmp.path()));
    assert!(
        e.iter()
            .any(|(s, t, c, _)| s == "a.b.Use.f" && t == "a.b.Cfg.C.C" && c == "high"),
        "{e:?}"
    );
}

/// `static { … }` and instance `{ … }` blocks are callables the JVM runs:
/// what they call has a caller, and they are never dead themselves.
#[test]
fn initializer_blocks_are_rooted_callers() {
    let tmp = TempDir::new().unwrap();
    write(
        tmp.path(),
        "p/Boot.java",
        "package p;\npublic class Boot {\n  static { boot(); }\n  static { second(); }\n  { wire(); }\n\
         \x20 static void boot() {}\n  static void second() {}\n  void wire() {}\n  static void unused() {}\n}\n",
    );
    write(
        tmp.path(),
        "G.groovy",
        "class G {\n  static { setup() }\n  static void setup() {}\n}\n",
    );
    let e = edges(&graph(tmp.path()));
    for (from, to) in [
        ("p.Boot.<clinit>", "p.Boot.boot"),
        ("p.Boot.<clinit>", "p.Boot.second"),
        ("p.Boot.<instance-init>", "p.Boot.wire"),
        ("G.<clinit>", "G.setup"),
    ] {
        assert!(
            e.iter().any(|(s, t, _, _)| s == from && t == to),
            "{from} -> {to}: {e:?}"
        );
    }
    let out = tmp.path().join("dead.json");
    Command::cargo_bin("cgg")
        .unwrap()
        .args(["--no-graph", "--dead-code", "--dead-code-format", "json"])
        .args(["--dead-code-confidence", "low"])
        .arg("--dead-code-report")
        .arg(&out)
        .arg(tmp.path())
        .assert()
        .success();
    let report: Value = serde_json::from_str(&fs::read_to_string(&out).unwrap()).unwrap();
    let dead: Vec<&str> = report["findings"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|f| f["qualified_name"].as_str())
        .collect();
    assert_eq!(dead, ["p.Boot.unused"], "{dead:?}");
}

/// C#'s analogue: a static constructor runs on the type's first use.
#[test]
fn a_csharp_static_constructor_is_a_root() {
    let tmp = TempDir::new().unwrap();
    write(
        tmp.path(),
        "Cfg.cs",
        "namespace N { public class Cfg {\n  static Cfg() { Load(); }\n  static void Load() {}\n  static void Unused() {}\n} }\n",
    );
    let out = tmp.path().join("dead.json");
    Command::cargo_bin("cgg")
        .unwrap()
        .args(["--no-graph", "--dead-code", "--dead-code-format", "json"])
        .args(["--dead-code-confidence", "low"])
        .arg("--dead-code-report")
        .arg(&out)
        .arg(tmp.path())
        .assert()
        .success();
    let report: Value = serde_json::from_str(&fs::read_to_string(&out).unwrap()).unwrap();
    let dead: Vec<&str> = report["findings"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|f| f["qualified_name"].as_str())
        .collect();
    assert_eq!(dead, ["N.Cfg.Unused"], "{dead:?}");
}

/// `lombok.config` defaults name the generated members: fluent accessors
/// and a stripped field prefix from the root config, `noIsPrefix` from a
/// nearer one; a config below a `config.stopBubbling` file does not see
/// the files above it.
#[test]
fn lombok_config_names_generated_members() {
    let tmp = TempDir::new().unwrap();
    write(
        tmp.path(),
        "lombok.config",
        "lombok.accessors.prefix += m_\nlombok.getter.noIsPrefix = true\n",
    );
    write(
        tmp.path(),
        "src/com/ex/Acct.java",
        "package com.ex;\nimport lombok.Getter;\n@Getter public class Acct { private String m_owner; private boolean m_active; private int skipped; }\n",
    );
    write(
        tmp.path(),
        "src/com/ex/Use.java",
        "package com.ex;\npublic class Use {\n  public Object go(Acct a) { a.getActive(); return a.getOwner(); }\n}\n",
    );
    write(
        tmp.path(),
        "iso/lombok.config",
        "config.stopBubbling = true\nlombok.accessors.fluent = true\n",
    );
    write(
        tmp.path(),
        "iso/com/ex/Pt.java",
        "package com.ex;\nimport lombok.Getter;\n@Getter public class Pt { private int m_x; public int use() { return m_x(); } }\n",
    );
    let g = graph(tmp.path());
    let names: Vec<String> = callables(&g)
        .iter()
        .map(|c| c["qualified_name"].as_str().unwrap_or("").to_string())
        .collect();
    for want in [
        "com.ex.Acct.getOwner",
        "com.ex.Acct.getActive",
        "com.ex.Pt.m_x",
    ] {
        assert!(
            names.contains(&want.to_string()),
            "{want} missing: {names:?}"
        );
    }
    // noIsPrefix: `getActive`, not `isActive`; a field without the
    // configured prefix gets no accessor, as in Lombok.
    for gone in ["com.ex.Acct.isActive", "com.ex.Acct.getSkipped"] {
        assert!(!names.contains(&gone.to_string()), "{gone}: {names:?}");
    }
    let e = edges(&g);
    assert!(
        e.iter()
            .any(|(s, d, ..)| s == "com.ex.Use.go" && d == "com.ex.Acct.getOwner"),
        "{e:?}"
    );
}

/// A `@Delegate` field gives its class the delegate type's public methods,
/// supertypes included, except those it declares or `excludes` names.
#[test]
fn delegate_fields_expand_into_members() {
    let tmp = TempDir::new().unwrap();
    write(
        tmp.path(),
        "src/com/ex/Store.java",
        "package com.ex;\npublic interface Store extends Base {\n  void put(String k);\n  String get(String k);\n}\n",
    );
    write(
        tmp.path(),
        "src/com/ex/Base.java",
        "package com.ex;\npublic interface Base { void close(); }\n",
    );
    write(
        tmp.path(),
        "src/com/ex/Hidden.java",
        "package com.ex;\npublic interface Hidden { String get(String k); }\n",
    );
    write(
        tmp.path(),
        "src/com/ex/Cache.java",
        "package com.ex;\nimport lombok.experimental.Delegate;\n\
         public class Cache {\n  @Delegate(excludes = Hidden.class) private final Store store = null;\n  public void put(String k) { }\n}\n",
    );
    write(
        tmp.path(),
        "src/com/ex/App.java",
        "package com.ex;\npublic class App {\n  public void run(Cache c) { c.close(); }\n}\n",
    );
    let g = graph(tmp.path());
    let synth: Vec<String> = callables(&g)
        .iter()
        .filter(|c| {
            c["attributes"]
                .to_string()
                .contains("derive:lombok.Delegate")
        })
        .map(|c| c["qualified_name"].as_str().unwrap_or("").to_string())
        .collect();
    assert_eq!(synth, vec!["com.ex.Cache.close".to_string()], "{synth:?}");
    let e = edges(&g);
    assert!(
        e.iter().any(|(s, d, _, syn)| s == "com.ex.App.run"
            && d == "com.ex.Cache.close"
            && *syn),
        "{e:?}"
    );
    // The generated body forwards to the delegate's method.
    assert!(
        e.iter().any(|(s, d, c, _)| s == "com.ex.Cache.close"
            && d == "com.ex.Base.close"
            && c == "high"),
        "{e:?}"
    );
}

/// A delegate method the field's type overloads at the same arity is
/// forwarded to each overload at `medium`, and the edge says why.
#[test]
fn delegate_to_same_arity_overloads_names_its_cause() {
    let tmp = TempDir::new().unwrap();
    write(
        tmp.path(),
        "src/com/ex/Store.java",
        "package com.ex;\npublic class Store {\n  public void put(String k) { }\n  public void put(int k) { }\n}\n",
    );
    write(
        tmp.path(),
        "src/com/ex/Cache.java",
        "package com.ex;\nimport lombok.experimental.Delegate;\n\
         public class Cache {\n  @Delegate private final Store store = null;\n}\n",
    );
    let g = graph(tmp.path());
    let cs = callables(&g);
    let qn = |id: &Value| {
        cs.iter()
            .find(|c| c["id"] == *id)
            .and_then(|c| c["qualified_name"].as_str())
            .unwrap_or("")
            .to_string()
    };
    let forwards: Vec<(String, String)> = g["edges"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|e| {
            qn(&e["src"]) == "com.ex.Cache.put" && qn(&e["dst"]) == "com.ex.Store.put"
        })
        .map(|e| {
            (
                e["confidence"].as_str().unwrap_or("").to_string(),
                e["uncertain"].as_str().unwrap_or("").to_string(),
            )
        })
        .collect();
    assert!(!forwards.is_empty(), "no forwarding edge");
    assert!(
        forwards
            .iter()
            .all(|(c, u)| c == "medium" && u == "overloads"),
        "{forwards:?}"
    );
}

/// A delegate type with more methods than the field has bytes still
/// gives the class every one of them.
#[test]
fn delegate_members_are_never_cut_off() {
    let tmp = TempDir::new().unwrap();
    let methods: String = (0..80).map(|i| format!("  void m{i}();\n")).collect();
    write(
        tmp.path(),
        "src/com/ex/Big.java",
        &format!("package com.ex;\npublic interface Big {{\n{methods}}}\n"),
    );
    write(
        tmp.path(),
        "src/com/ex/W.java",
        "package com.ex;\nimport lombok.experimental.Delegate;\n\
         public class W {\n  @Delegate Big b;\n  public void own() { }\n}\n",
    );
    let g = graph(tmp.path());
    let n = callables(&g)
        .iter()
        .filter(|c| {
            c["attributes"]
                .to_string()
                .contains("derive:lombok.Delegate")
        })
        .count();
    assert_eq!(n, 80);
}
