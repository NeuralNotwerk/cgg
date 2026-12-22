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

/// Every way to hide the name `$`; `CALL` is where the call goes.
const HIDING: &[(&str, &str)] = &[
    ("untyped parameter", "function u($) { CALL }"),
    ("any parameter", "function u($: any) { CALL }"),
    ("over lines", "function u($: any) {\n  CALL\n}"),
    ("unknown type", "function u($: Unknown) { CALL }"),
    ("optional", "function u($?: any) { CALL }"),
    ("destructured", "function u({ $ }: any) { CALL }"),
    ("renamed", "function u({ a: $ }: any) { CALL }"),
    ("array pattern", "function u([$]: any) { CALL }"),
    ("default", "function u($ = mk()) { CALL }"),
    ("rest", "function u(...$: any[]) { CALL }"),
    ("arrow", "const u = ($: any) => { CALL };"),
    ("bare arrow", "const u = $ => { CALL };"),
    (
        "callback",
        "function u(xs: any) { xs.forEach(($: any) => { CALL }); }",
    ),
    (
        "function expression",
        "const u = function ($: any) { CALL };",
    ),
    ("own name", "const u = function $() { CALL };"),
    ("method", "class K { u($: any) { CALL } }"),
    ("constructor", "class K { constructor($: any) { CALL } }"),
    ("object method", "const o = { u($: any) { CALL } };"),
    ("const", "function u() { const $ = mk(); CALL }"),
    ("let", "function u() { let $; CALL }"),
    ("var after", "function u() { CALL var $ = mk(); }"),
    ("const after", "function u() { { CALL const $ = mk(); } }"),
    (
        "destructured const",
        "function u() { const { $ } = mk(); CALL }",
    ),
    ("nested function", "function u() { function $() {} CALL }"),
    (
        "block function",
        "function u() { { function $() {} CALL } }",
    ),
    ("nested class", "function u() { class $ {} CALL }"),
    ("nested enum", "function u() { enum $ { a } CALL }"),
    ("catch", "function u() { try { mk(); } catch ($) { CALL } }"),
    (
        "for of",
        "function u(xs: any) { for (const $ of xs) { CALL } }",
    ),
    (
        "for in",
        "function u(xs: any) { for (const $ in xs) { CALL } }",
    ),
    ("for", "function u() { for (let $ = mk();;) { CALL } }"),
    (
        "in its block",
        "function u() { if (mk()) { const $ = 1; CALL } }",
    ),
    (
        "outer function",
        "function o($: any) { function u() { CALL } u(); }",
    ),
];

/// What declares the name without hiding it at the call.
const NOT_HIDING: &[(&str, &str)] = &[
    ("nothing", "function u() { CALL }"),
    (
        "after the block",
        "function u() { if (mk()) { const $ = 1; } CALL }",
    ),
    (
        "after a class's block",
        "function u() { { class $ {} } CALL }",
    ),
    (
        "after the loop",
        "function u(xs: any) { for (const $ of xs) {} CALL }",
    ),
    (
        "after the catch",
        "function u() { try {} catch ($) {} CALL }",
    ),
    (
        "another function",
        "function s($: any) {}\nfunction u() { CALL }",
    ),
    ("a type", "function u() { type $ = string; CALL }"),
    ("a type parameter", "function u<$>() { CALL }"),
    ("a key", "function u() { mk({ $: 1 }); CALL }"),
];

const NS: &str = "namespace N { export function f() {} \
    export class C { constructor() {} static m() {} } \
    export namespace I { export function g() {} } }\n";
const MK: &str = "function mk(x?: any): any { return null; }\n";

/// For each case, a file `body(call, case)` writes; the tree is run once.
/// Checks what each file's call binds among the targets of `calls`.
fn check_hiding(
    shared: &[(&str, String)],
    calls: &[(&str, &str)],
    hidden_name: &str,
    body: impl Fn(&str) -> String,
) {
    let dir = TempDir::new().unwrap();
    for (rel, text) in shared {
        fs::write(dir.path().join(rel), text).unwrap();
    }
    let mut want: Vec<(String, String, Edges)> = Vec::new();
    for (ci, (call, target)) in calls.iter().enumerate() {
        for (hides, cases) in [(true, HIDING), (false, NOT_HIDING)] {
            for (i, (label, case)) in cases.iter().enumerate() {
                let file = format!("case_{ci}_{hides}_{i}.ts");
                let text = case.replace('$', hidden_name).replace("CALL", call);
                fs::write(dir.path().join(&file), body(&text)).unwrap();
                let bound = if hides {
                    Edges::new()
                } else {
                    high(&[("", target)])
                };
                want.push((file, format!("{call} / {label}"), bound));
            }
        }
    }
    let out = Command::cargo_bin("cgg")
        .expect("cgg binary")
        .args(["-t", "json", "--jobs", "2"])
        .arg(dir.path())
        .assert()
        .success();
    let doc: serde_json::Value =
        serde_json::from_slice(&out.get_output().stdout).expect("json graph");
    let node = |id: &serde_json::Value| doc["callables"][id.as_str().unwrap()].clone();
    let targets: BTreeSet<&str> = calls.iter().map(|(_, t)| *t).collect();
    let mut got: std::collections::BTreeMap<String, Edges> = Default::default();
    for e in doc["edges"].as_array().unwrap() {
        let (src, dst) = (node(&e["src"]), node(&e["dst"]));
        let path = &doc["files"][src["file"].as_str().unwrap()]["path"];
        let file = path.as_str().unwrap().rsplit(['/', '\\']).next().unwrap();
        let name = dst["qualified_name"].as_str().unwrap();
        // The namespaces are all written on a file's first line.
        if targets.contains(name) && dst["start_line"] == 1 {
            got.entry(file.to_string()).or_default().insert((
                String::new(),
                name.to_string(),
                e["confidence"].as_str().unwrap().to_string(),
            ));
        }
    }
    let wrong: Vec<_> = want
        .iter()
        .filter(|(file, _, bound)| got.get(file).cloned().unwrap_or_default() != *bound)
        .map(|(file, label, _)| (label, got.get(file)))
        .collect();
    assert!(wrong.is_empty(), "{wrong:#?}");
}

const QUALIFIED: &[(&str, &str)] = &[
    ("N.f();", "N.f"),
    ("N.I.g();", "N.I.g"),
    ("new N.C();", "N.C.constructor"),
    ("N.C.m();", "N.C.m"),
];

#[test]
fn a_value_hides_a_namespace_of_its_file() {
    check_hiding(&[], QUALIFIED, "N", |t| format!("export {NS}{MK}{t}\n"));
}

#[test]
fn a_value_hides_an_imported_namespace() {
    let ns = [("a.ts", format!("export {NS}"))];
    check_hiding(&ns, QUALIFIED, "N", |t| {
        format!("import {{ N }} from './a';\n{MK}{t}\n")
    });
    let star: Vec<(String, &str)> = QUALIFIED
        .iter()
        .map(|(c, t)| (c.replace("N.", "m.N."), *t))
        .collect();
    let star: Vec<(&str, &str)> = star.iter().map(|(c, t)| (c.as_str(), *t)).collect();
    check_hiding(&ns, &star, "m", |t| {
        format!("import * as m from './a';\n{MK}{t}\n")
    });
}

#[test]
fn a_value_hides_a_global_and_an_enclosing_namespace() {
    check_hiding(&[("a.ts", NS.to_string())], QUALIFIED, "N", |t| {
        format!("{MK}{t}\n")
    });
    let inside: Vec<(&str, String)> = QUALIFIED
        .iter()
        .map(|(c, t)| (*c, format!("Z.{t}")))
        .collect();
    let inside: Vec<(&str, &str)> =
        inside.iter().map(|(c, t)| (*c, t.as_str())).collect();
    check_hiding(&[], &inside, "N", |t| {
        format!("export namespace Z {{ export {NS}{MK}{t}\n}}\n")
    });
}

#[test]
fn a_value_hides_a_bare_member() {
    let bare = [("f();", "Z.f")];
    check_hiding(&[], &bare, "f", |t| {
        format!("export namespace Z {{ export function f() {{}}\n{MK}{t}\n}}\n")
    });
    check_hiding(&[], &bare, "f", |t| {
        format!(
            "export namespace Z {{ export function f() {{}} }}\n\
             export namespace Z {{\n{MK}{t}\n}}\n"
        )
    });
    let global = [(
        "a.ts",
        "namespace Z { export function f() {} }\n".to_string(),
    )];
    check_hiding(&global, &bare, "f", |t| {
        format!("namespace Z {{\n{MK}{t}\n}}\n")
    });
}

/// The value's own type answers the call, though the name is capitalised;
/// a value hides no type; a decorator on a parameter is outside its scope.
#[test]
fn a_hiding_value_is_read_by_its_type() {
    let got = edges(&[(
        "t.ts",
        "export namespace N {
  export function f() {}
  export class C { run() {} }
  export function dec(x: any): any {}
}
class Other { f() {} }
class Third { f() {} }
export function param(N: Other) { N.f(); }
export function built() { const N = new Other(); N.f(); }
export function typed(N: N.C) { N.run(); }
export function beside(N: any, c: N.C) { c.run(); }
class D { m(@N.dec(1) N: Other) { N.f(); } }
",
    )]);
    assert_eq!(
        got,
        high(&[
            ("param", "Other.f"),
            ("built", "Other.f"),
            ("typed", "N.C.run"),
            ("beside", "N.C.run"),
            ("D.m", "N.dec"),
            ("D.m", "Other.f"),
        ])
    );
}

/// An import of the name is the import, not a script file's namespace, and
/// a JavaScript caller is held to the same scopes.
#[test]
fn an_import_and_a_javascript_local_hide_a_namespace() {
    let got = edges(&[
        ("g.ts", "namespace N { export function f() {} }\n"),
        (
            "o.ts",
            "export namespace N { export function other() {} }\n",
        ),
        (
            "i.ts",
            "import { N } from './o';\nexport function u() { N.other(); N.f(); }\n",
        ),
        (
            "s.js",
            "import { N } from './o';
function plain() { N.other(); }
const arrow = N => { N.other(); };
function nested() { function N() {} N.other(); }
",
        ),
    ]);
    assert_eq!(got, high(&[("u", "N.other"), ("plain", "N.other")]));
}

/// A method of a call's result is made through no name: a parameter called
/// (`bind(x).to()`) says nothing of what the result holds, so the reading
/// by name stays, a guess.
#[test]
fn a_method_of_a_hidden_functions_result_keeps_its_reading() {
    let got = edges(&[
        ("a.ts", "export namespace N { export function toIt() {} }\n"),
        (
            "b.ts",
            "export function u(bind: any) { bind(1).toIt(); }
export function direct(bind: any) { bind.toIt(); }
",
        ),
    ]);
    assert_eq!(
        got,
        BTreeSet::from([("u".into(), "N.toIt".into(), "medium".into())])
    );
}
