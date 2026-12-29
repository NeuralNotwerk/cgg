//! Calls and names outside every callable, and instances a module builds.
//!
//! - A module-level call resolved across files credits its callee in
//!   `--dead-code` as a call inside a function would (C# top-level
//!   statements, a Python script, F#, Perl `.t`, Lua specs, R and Bash
//!   `source()`, a ScalaTest body), and only its callee.
//! - A module-level keyword value (`on_handoff=on_handoff`) credits the
//!   function it names, never a same-named method, and the keyword itself
//!   names nothing.
//! - A call on an instance another module builds (`import { store } from
//!   "./db"`, Python `store = Store()`, a Go package-level `var`) is a
//!   member of the instance's class, not a by-name guess.
//! - A member of a well-known outside contract (Dart `Matcher.describe`,
//!   Java `Comparable.compareTo`, Python `logging.Handler.emit`) is a
//!   root.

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

/// Every edge of a run as (src, dst, confidence).
fn edges(dir: &Path) -> BTreeSet<(String, String, String)> {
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
            )
        })
        .collect()
}

/// The dead-code report at every confidence: (roots by qualified name and
/// rule, findings by qualified name).
fn dead(dir: &Path) -> (BTreeSet<(String, String)>, BTreeSet<String>) {
    let out = cgg()
        .args([
            "--dead-code",
            "--dead-code-format",
            "json",
            "--no-graph",
            "--dead-code-confidence",
            "low",
            "--include-tests",
            "--jobs",
            "1",
        ])
        .arg(dir)
        .assert()
        .success();
    let doc: serde_json::Value =
        serde_json::from_slice(&out.get_output().stdout).expect("json report");
    let roots = doc["roots"]
        .as_array()
        .unwrap()
        .iter()
        .map(|r| {
            (
                r["qualified_name"].as_str().unwrap_or_default().to_string(),
                r["rule"].as_str().unwrap_or_default().to_string(),
            )
        })
        .collect();
    let findings = doc["findings"]
        .as_array()
        .unwrap()
        .iter()
        .map(|f| f["qualified_name"].as_str().unwrap_or_default().to_string())
        .collect();
    (roots, findings)
}

fn rooted(roots: &BTreeSet<(String, String)>, qn: &str, rule: &str) -> bool {
    roots.contains(&(qn.to_string(), rule.to_string()))
}

// ---------------------------------------------------------------------
// Module-level calls resolved across files credit their callees.

#[test]
fn csharp_top_level_statements_credit_cross_file_callees() {
    let dir = TempDir::new().unwrap();
    write(
        dir.path(),
        "Program.cs",
        "using Shop.Api;\n\
         var builder = WebApplication.CreateBuilder(args);\n\
         var app = builder.Build();\n\
         app.MapCatalogApi();\n\
         Helpers.Setup();\n\
         app.Run();\n",
    );
    write(
        dir.path(),
        "Apis.cs",
        "namespace Shop.Api;\n\
         public static class CatalogApi\n{\n\
         \x20   public static IEndpointRouteBuilder MapCatalogApi(this IEndpointRouteBuilder app) { return app; }\n\
         \x20   public static void Unused() { }\n}\n\
         public static class Helpers\n{\n\
         \x20   public static void Setup() { }\n}\n",
    );
    let (roots, findings) = dead(dir.path());
    // The statements are `Program.<Main>`, a root whose edges reach both.
    assert!(
        roots.iter().any(|(q, _)| q == "Program.<Main>"),
        "{roots:?}"
    );
    assert_eq!(
        findings.iter().map(String::as_str).collect::<Vec<_>>(),
        ["CatalogApi.Unused"]
    );
}

#[test]
fn python_script_credits_the_imported_function_only() {
    let dir = TempDir::new().unwrap();
    write(
        dir.path(),
        "lib.py",
        "def run_job():\n    return 1\n\n\
         def unused_helper():\n    return 2\n\n\
         class Other:\n    def run_job(self):\n        return 3\n",
    );
    write(
        dir.path(),
        "main.py",
        "from lib import run_job\nrun_job()\n",
    );
    let (roots, findings) = dead(dir.path());
    assert!(rooted(&roots, "lib.run_job", "toplevel:invocation"));
    // Bound to `lib.run_job`: the same-named method is not credited.
    assert!(!roots.iter().any(|(q, _)| q == "lib.Other.run_job"));
    assert!(findings.contains("lib.Other.run_job"), "{findings:?}");
    assert!(findings.contains("lib.unused_helper"), "{findings:?}");
}

#[test]
fn script_languages_credit_sourced_and_imported_callees() {
    let dir = TempDir::new().unwrap();
    // R `source()`.
    write(
        dir.path(),
        "r/lib.R",
        "helper <- function(x) x + 1\nunused <- function(x) x\n",
    );
    write(dir.path(), "r/main.R", "source(\"lib.R\")\nhelper(1)\n");
    // Bash `source`.
    write(
        dir.path(),
        "sh/lib.sh",
        "sh_helper() { echo 1; }\nsh_unused() { echo 2; }\n",
    );
    write(
        dir.path(),
        "sh/main.sh",
        "#!/bin/bash\nsource ./lib.sh\nsh_helper\n",
    );
    // Perl `.t`: an imported sub and a package-qualified one.
    write(
        dir.path(),
        "pl/lib/My/Util.pm",
        "package My::Util;\nsub helper { return 1; }\nsub qualified { return 3; }\n\
         sub unused { return 2; }\n1;\n",
    );
    write(
        dir.path(),
        "pl/t/util.t",
        "use Test::More;\nuse My::Util qw(helper);\nok(helper(), 'works');\n\
         ok(My::Util::qualified(), 'q');\ndone_testing;\n",
    );
    // F# Expecto: a module-level value calling another module's function.
    write(
        dir.path(),
        "fs/Lib.fs",
        "module Lib\nlet add a b = a + b\nlet unused x = x\n",
    );
    write(
        dir.path(),
        "fs/Tests.fs",
        "module Tests\nopen Expecto\nopen Lib\n[<Tests>]\nlet tests =\n  testList \"lib\" [\n    \
         testCase \"add\" <| fun _ -> Expect.equal (add 1 2) 3 \"sum\"\n  ]\nlet r = add 2 3\n",
    );
    // ScalaTest: a test body is its class's constructor.
    write(
        dir.path(),
        "scala/Util.scala",
        "package app\nobject Util {\n  def helper(): Int = 1\n  def unused(): Int = 2\n}\n",
    );
    write(
        dir.path(),
        "scala/UtilSpec.scala",
        "package app\nimport org.scalatest.funsuite.AnyFunSuite\n\
         class UtilSpec extends AnyFunSuite {\n  test(\"helper\") {\n    assert(Util.helper() == 1)\n  }\n}\n",
    );
    let (roots, findings) = dead(dir.path());
    for qn in [
        "helper",
        "sh_helper",
        "My::Util::helper",
        "My::Util::qualified",
        "Lib.add",
    ] {
        assert!(rooted(&roots, qn, "toplevel:invocation"), "{qn}: {roots:?}");
    }
    assert!(
        rooted(&roots, "UtilSpec::UtilSpec", "builtin:lifecycle"),
        "{roots:?}"
    );
    assert!(!findings.contains("Util::helper"), "{findings:?}");
    for qn in [
        "unused",
        "sh_unused",
        "My::Util::unused",
        "Lib.unused",
        "Util::unused",
    ] {
        assert!(findings.contains(qn), "{qn}: {findings:?}");
    }
}

#[test]
fn perl_package_qualified_call_binds_inside_a_sub_too() {
    let dir = TempDir::new().unwrap();
    write(
        dir.path(),
        "lib/My/Util.pm",
        "package My::Util;\nsub helper { return 1; }\n1;\n",
    );
    write(
        dir.path(),
        "app.pl",
        "sub run { My::Util::helper(); }\nrun();\n",
    );
    let es = edges(dir.path());
    assert!(
        es.contains(&("run".into(), "My::Util::helper".into(), "high".into())),
        "{es:?}"
    );
}

// ---------------------------------------------------------------------
// Keyword values at module level.

#[test]
fn a_module_level_keyword_value_credits_the_function_not_a_method() {
    let dir = TempDir::new().unwrap();
    write(
        dir.path(),
        "main.py",
        "from mylib import handoff\n\n\
         class MyAgentHooks:\n    def on_handoff(self, ctx):\n        return 0\n\n\
         def on_handoff(ctx):\n    return 1\n\n\
         h = handoff(agent=None, on_handoff=on_handoff)\n",
    );
    let (roots, findings) = dead(dir.path());
    assert!(
        rooted(&roots, "main.on_handoff", "toplevel:invocation"),
        "{roots:?}"
    );
    assert!(
        !roots
            .iter()
            .any(|(q, _)| q == "main.MyAgentHooks.on_handoff"),
        "{roots:?}"
    );
    assert!(
        findings.contains("main.MyAgentHooks.on_handoff"),
        "{findings:?}"
    );
}

// ---------------------------------------------------------------------
// Instances built by another module.

#[test]
fn typescript_imported_instance_is_a_typed_lookup() {
    let dir = TempDir::new().unwrap();
    write(
        dir.path(),
        "db.ts",
        "export class Store {\n  get(k: string) { return k; }\n}\nexport const store = new Store();\n",
    );
    write(
        dir.path(),
        "cache.ts",
        "export class Cache {\n  get(k: string) { return k; }\n}\n",
    );
    write(
        dir.path(),
        "app.ts",
        "import { store } from \"./db\";\nimport * as db from \"./db\";\n\
         export function handler() {\n  store.get(\"x\");\n}\n\
         export function other() {\n  db.store.get(\"y\");\n}\n",
    );
    let es = edges(dir.path());
    assert!(
        es.contains(&("handler".into(), "Store.get".into(), "high".into())),
        "{es:?}"
    );
    assert!(
        es.contains(&("other".into(), "Store.get".into(), "high".into())),
        "{es:?}"
    );
    assert!(!es.iter().any(|(_, d, _)| d == "Cache.get"), "{es:?}");
}

#[test]
fn python_imported_instance_is_a_typed_lookup() {
    let dir = TempDir::new().unwrap();
    write(
        dir.path(),
        "db.py",
        "class Store:\n    def get(self, k):\n        return k\n\n\
         class Cache:\n    def get(self, k):\n        return k\n\nstore = Store()\n",
    );
    write(
        dir.path(),
        "app.py",
        "from db import store\nimport db\n\n\
         def handler():\n    store.get(\"x\")\n\n\
         def other():\n    db.store.get(\"y\")\n",
    );
    let es = edges(dir.path());
    assert!(
        es.contains(&("app.handler".into(), "db.Store.get".into(), "high".into())),
        "{es:?}"
    );
    assert!(
        es.contains(&("app.other".into(), "db.Store.get".into(), "high".into())),
        "{es:?}"
    );
    assert!(!es.iter().any(|(_, d, _)| d == "db.Cache.get"), "{es:?}");
    // A test that writes the module's name again makes it a guess.
    write(
        dir.path(),
        "tests/test_db.py",
        "import db\n\nclass Fake:\n    def get(self, k):\n        return k\n\n\
         def test_it():\n    db.store = Fake()\n",
    );
    let es = edges(dir.path());
    for caller in ["app.handler", "app.other"] {
        let conf = |c: &str| (caller.into(), "db.Store.get".into(), c.into());
        assert!(es.contains(&conf("medium")), "{es:?}");
        assert!(!es.contains(&conf("high")), "{es:?}");
    }
}

#[test]
fn go_package_level_var_of_another_package_is_typed() {
    let dir = TempDir::new().unwrap();
    write(dir.path(), "go.mod", "module example.com/m\ngo 1.21\n");
    write(
        dir.path(),
        "db/db.go",
        "package db\n\ntype Store struct{}\n\n\
         func (s *Store) Get(k string) string { return k }\n\n\
         func NewStore() *Store { return &Store{} }\n\n\
         var Default = NewStore()\nvar Other = &Store{}\n",
    );
    write(
        dir.path(),
        "db/cache.go",
        "package db\n\ntype Cache struct{}\n\nfunc (c *Cache) Get(k string) string { return k }\n",
    );
    write(
        dir.path(),
        "app/app.go",
        "package app\n\nimport \"example.com/m/db\"\n\n\
         func Handler() string {\n\tdb.Other.Get(\"y\")\n\treturn db.Default.Get(\"x\")\n}\n",
    );
    let es = edges(dir.path());
    assert!(
        es.contains(&("app.Handler".into(), "db.Store.Get".into(), "high".into())),
        "{es:?}"
    );
    assert!(!es.iter().any(|(_, d, _)| d == "db.Cache.Get"), "{es:?}");
}

#[test]
fn an_instance_of_a_dependency_stays_external() {
    let dir = TempDir::new().unwrap();
    write(
        dir.path(),
        "db.ts",
        "import Redis from \"ioredis\";\nexport const redis = new Redis();\n",
    );
    write(
        dir.path(),
        "cache.ts",
        "export class Cache {\n  get(k: string) { return k; }\n}\n",
    );
    write(
        dir.path(),
        "app.ts",
        "import { redis } from \"./db\";\nexport function handler() {\n  redis.get(\"x\");\n}\n",
    );
    let es = edges(dir.path());
    assert!(!es.iter().any(|(_, d, _)| d == "Cache.get"), "{es:?}");
}

// ---------------------------------------------------------------------
// Well-known outside contracts.

#[test]
fn members_of_outside_contracts_are_roots() {
    let dir = TempDir::new().unwrap();
    write(
        dir.path(),
        "dart/lib/m.dart",
        "import 'package:matcher/matcher.dart';\n\
         class IsEven extends Matcher {\n  @override\n  Description describe(Description d) => d;\n\
         \x20 @override\n  bool matches(dynamic item, Map state) => true;\n  void helperUnused() {}\n}\n\
         class Version implements Comparable<Version> {\n  @override\n  int compareTo(Version o) => 0;\n}\n",
    );
    write(
        dir.path(),
        "py/log.py",
        "import logging, ast\n\
         class MyHandler(logging.Handler):\n    def emit(self, record):\n        pass\n\
         \x20   def unused(self):\n        pass\n\
         class V(ast.NodeVisitor):\n    def visit_Call(self, node):\n        pass\n",
    );
    write(
        dir.path(),
        "java/V.java",
        "public class V implements Comparable<V> {\n  public int compareTo(V o) { return 0; }\n\
         \x20 public void unusedJ() {}\n}\n",
    );
    let (roots, findings) = dead(dir.path());
    for qn in [
        "IsEven::describe",
        "IsEven::matches",
        "Version::compareTo",
        "log.MyHandler.emit",
        "log.V.visit_Call",
        "V.compareTo",
    ] {
        assert!(
            rooted(&roots, qn, "builtin:outside-contract"),
            "{qn}: {roots:?}"
        );
    }
    for qn in ["IsEven::helperUnused", "log.MyHandler.unused", "V.unusedJ"] {
        assert!(findings.contains(qn), "{qn}: {findings:?}");
    }
}

#[test]
fn a_contract_the_tree_declares_is_not_an_outside_contract() {
    let dir = TempDir::new().unwrap();
    // The tree declares its own `Matcher` with `describe`: its overrides
    // are reached through that declaration, not rooted by the table.
    write(
        dir.path(),
        "lib/m.dart",
        "abstract class Matcher {\n  String describe();\n}\n\
         class IsEven extends Matcher {\n  @override\n  String describe() => 'even';\n}\n",
    );
    let (roots, _) = dead(dir.path());
    assert!(
        !rooted(&roots, "IsEven::describe", "builtin:outside-contract"),
        "{roots:?}"
    );
}

/// `ERL_NIF_INIT(m, f, on_load, …)` below two bodies of `on_load`, one per
/// `#if` branch, uses both, whatever other files of the tree name theirs.
#[test]
fn a_top_level_c_use_reaches_each_branch_of_its_own_file() {
    let src = "\
#ifndef ENABLE
static int on_load(E* env) { return 1; }
#else
static int on_load(E* env);
static void used(void);
static int on_load(E* env) { used(); return 0; }
static void used(void) {}
#endif
ERL_NIF_INIT(m, f, on_load, NULL, NULL, NULL)
";
    for files in [&["a.c"][..], &["a.c", "b.c"]] {
        let tmp = TempDir::new().unwrap();
        for f in files {
            write(tmp.path(), f, src);
        }
        let out = cgg()
            .args(["--dead-code", "--dead-code-format", "json", "--no-graph"])
            .args(["--dead-code-confidence", "low", "--jobs", "1"])
            .arg(tmp.path())
            .assert()
            .success();
        let doc: serde_json::Value =
            serde_json::from_slice(&out.get_output().stdout).expect("json report");
        assert_eq!(
            doc["findings"].as_array().unwrap().len(),
            0,
            "{files:?}: {doc}"
        );
    }
}
