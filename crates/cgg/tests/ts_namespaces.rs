//! Calls through a TypeScript `namespace`.
//!
//! A member is named by its path (`A.B.f`) and a call binds the callable
//! its scope names: qualified (`A.B.f()`), through an alias (`import P =
//! A.B`), bare inside the namespace, through an ES import of the
//! namespace, and across script files that reopen one. A member the
//! namespace does not export is out of reach.

use std::collections::BTreeSet;
use std::fs;
use std::path::Path;
use std::process::Command;

use assert_cmd::prelude::*;
use tempfile::TempDir;

type Edges = BTreeSet<(String, String, String)>;

/// Every edge of a run over `files`, as (src, dst, confidence).
fn edges(files: &[(&str, &str)]) -> Edges {
    let dir = TempDir::new().unwrap();
    for (rel, body) in files {
        fs::write(dir.path().join(rel), body).unwrap();
    }
    edges_of(dir.path())
}

fn edges_of(dir: &Path) -> Edges {
    let out = Command::cargo_bin("cgg")
        .expect("cgg binary")
        .args(["-t", "json", "--jobs", "1"])
        .arg(dir)
        .assert()
        .success();
    let doc: serde_json::Value =
        serde_json::from_slice(&out.get_output().stdout).expect("json graph");
    let name = |id: &serde_json::Value| -> String {
        doc["callables"][id.as_str().unwrap()]["qualified_name"]
            .as_str()
            .unwrap()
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
                e["confidence"].as_str().unwrap().to_string(),
            )
        })
        .collect()
}

fn high(pairs: &[(&str, &str)]) -> Edges {
    pairs
        .iter()
        .map(|(a, b)| (a.to_string(), b.to_string(), "high".to_string()))
        .collect()
}

#[test]
fn qualified_aliased_and_bare_calls_bind_in_one_file() {
    let got = edges(&[(
        "a.ts",
        "namespace A.B {
  export function f() { hidden(); }
  function hidden() {}
  export namespace C { export function deep() { f(); } }
}
namespace A.B {
  export function again() { f(); }
  export function apart() { hidden(); }
}
import P = A.B;
function viaPath() { A.B.f(); }
function viaAlias() { P.f(); P.C.deep(); }
function unexported() { A.B.hidden(); }
function bare() { f(); }
function param(A: any) { A.B.f(); }
",
    )]);
    assert_eq!(
        got,
        high(&[
            ("A.B.f", "A.B.hidden"),
            ("A.B.C.deep", "A.B.f"),
            ("A.B.again", "A.B.f"),
            ("viaPath", "A.B.f"),
            ("viaAlias", "A.B.f"),
            ("viaAlias", "A.B.C.deep"),
        ])
    );
}

#[test]
fn every_declaration_form_binds() {
    let got = edges(&[(
        "k.ts",
        "module M { export function mf() {} export const arrow = () => mf(); }
namespace N { export namespace In { export function g() {} } }
function merged() {}
namespace merged { export function part() {} }
class Cls { static own() {} go() { Cls.extra(); } }
namespace Cls { export function extra() { Cls.own(); } }
enum E { a }
namespace E { export function parse() {} }
namespace X { export import Y = N.In; export import g2 = N.In.g; }
function u() { M.mf(); M.arrow(); N.In.g(); merged.part(); E.parse(); }
function merges() { merged(); Cls.extra(); Cls.own(); }
function aliased() { X.Y.g(); }
function aliasedMember() { X.g2(); }
",
    )]);
    assert_eq!(
        got,
        high(&[
            ("M.arrow", "M.mf"),
            ("Cls.go", "Cls.extra"),
            ("Cls.extra", "Cls.own"),
            ("u", "M.mf"),
            ("u", "M.arrow"),
            ("u", "N.In.g"),
            ("u", "merged.part"),
            ("u", "E.parse"),
            ("merges", "merged"),
            ("merges", "Cls.extra"),
            ("merges", "Cls.own"),
            ("aliased", "N.In.g"),
            ("aliasedMember", "N.In.g"),
        ])
    );
}

#[test]
fn an_imported_namespace_binds_its_exports_only() {
    let got = edges(&[
        (
            "a.ts",
            "export namespace A {
  export function f() {}
  function priv() {}
  export namespace B {
    export function g() {}
    export class K { constructor() {} static s() {} run() {} }
  }
}
export class U { constructor() {} go() {} }
export namespace U { export function of() {} }
",
        ),
        (
            "b.ts",
            "import { A, U } from './a';
import { A as Z } from './a';
import * as m from './a';
import Q = A.B;
export function named() { A.f(); A.B.g(); }
export function renamed() { Z.f(); }
export function star() { m.A.f(); new m.A.B.K(); }
export function classes(k: A.B.K) { new A.B.K(); A.B.K.s(); k.run(); }
export function alias() { Q.g(); new Q.K(); }
export function merged(u: U) { new U(); U.of(); u.go(); }
export function none() { A.priv(); m.A.priv(); A.missing(); }
",
        ),
    ]);
    assert_eq!(
        got,
        high(&[
            ("named", "A.f"),
            ("named", "A.B.g"),
            ("renamed", "A.f"),
            ("star", "A.f"),
            ("star", "A.B.K.constructor"),
            ("classes", "A.B.K.constructor"),
            ("classes", "A.B.K.s"),
            ("classes", "A.B.K.run"),
            ("alias", "A.B.g"),
            ("alias", "A.B.K.constructor"),
            ("merged", "U.constructor"),
            ("merged", "U.of"),
            ("merged", "U.go"),
        ])
    );
}

#[test]
fn script_files_share_a_namespace_and_modules_do_not() {
    let util = "namespace App.Util {
  export function f() {}
  function priv() {}
  export class S { constructor() {} static mk() {} }
}
";
    let user = "namespace App.Util { export function g() { f(); priv(); } }
namespace App { export function h() { Util.f(); new Util.S(); } }
function top() { App.Util.f(); App.Util.S.mk(); App.Util.priv(); }
";
    assert_eq!(
        edges(&[("a.ts", util), ("b.ts", user)]),
        high(&[
            ("App.Util.g", "App.Util.f"),
            ("App.h", "App.Util.f"),
            ("App.h", "App.Util.S.constructor"),
            ("top", "App.Util.f"),
            ("top", "App.Util.S.mk"),
        ])
    );
    // The same block in a module is that file's own.
    let module = format!("export const x = 1;\n{util}");
    let bound = edges(&[("a.ts", &module), ("b.ts", user)]);
    assert!(
        bound
            .iter()
            .all(|(_, dst, c)| c != "high" || dst != "App.Util.f"),
        "{bound:?}"
    );
}

#[test]
fn a_type_is_the_class_of_the_namespace_in_scope() {
    let got = edges(&[(
        "c.ts",
        "namespace A { export class S { run() {} } export function use(s: S) { s.run(); } }
namespace B { export class S { run() {} } export function use(s: S) { s.run(); } }
function out(a: A.S) { a.run(); }
",
    )]);
    assert_eq!(
        got,
        high(&[
            ("A.use", "A.S.run"),
            ("B.use", "B.S.run"),
            ("out", "A.S.run"),
        ])
    );
}

/// A name the namespace gives a value, or only an object in it declares,
/// is no function of it, and the file's own function keeps its calls.
#[test]
fn values_and_object_methods_are_not_members() {
    let got = edges(&[(
        "n.ts",
        "namespace A {
  export const util = { f() {} };
  export function real() {}
  export function inner(n: number) { function real() {} real(); }
}
function f() {}
function real() {}
function u() { A.f(); real(); }
",
    )]);
    let to = |src: &str| -> Vec<(&str, &str)> {
        got.iter()
            .filter(|(s, _, _)| s == src)
            .map(|(_, d, c)| (d.as_str(), c.as_str()))
            .collect()
    };
    assert_eq!(to("u"), vec![("real", "high")]);
    assert_eq!(to("A.inner"), vec![("A.real", "high")]);
}

/// A `declare namespace` names code written elsewhere: it has no body to
/// bind, and hides nothing.
#[test]
fn an_ambient_namespace_binds_nothing_of_its_own() {
    let got = edges(&[(
        "d.ts",
        "declare namespace D { function amb(): void; }
function amb() {}
function u() { D.amb(); }
",
    )]);
    assert!(got.is_empty(), "{got:?}");
}
