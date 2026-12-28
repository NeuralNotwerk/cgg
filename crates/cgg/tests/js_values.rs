//! JS/TS names and values: names nothing binds, mixins, what a constructor
//! is given or builds, other values of a name, and modules loaded in place.

use std::collections::BTreeSet;
use std::fs;

use assert_cmd::Command;
use tempfile::TempDir;

fn run(files: &[(&str, &str)], args: &[&str]) -> serde_json::Value {
    let td = TempDir::new().unwrap();
    for (rel, body) in files {
        let p = td.path().join(rel);
        fs::create_dir_all(p.parent().unwrap()).unwrap();
        fs::write(p, body).unwrap();
    }
    let out = Command::cargo_bin("cgg")
        .unwrap()
        .args(["-t", "json", "--no-entry-nodes"])
        .args(args)
        .arg(td.path())
        .assert()
        .success();
    serde_json::from_slice(&out.get_output().stdout).expect("json graph")
}

/// `src -> dst confidence` for every edge between two functions of `files`.
fn edges(files: &[(&str, &str)]) -> BTreeSet<String> {
    let g = run(files, &[]);
    let name = |id: &serde_json::Value| {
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
            let conf = e["confidence"].as_str().unwrap();
            format!("{} -> {} {conf}", name(&e["src"]), name(&e["dst"]))
        })
        .collect()
}

fn set(rows: &[&str]) -> BTreeSet<String> {
    rows.iter().map(|r| r.to_string()).collect()
}

#[test]
fn a_name_no_import_binds_is_no_other_modules_export() {
    let got = edges(&[
        ("lib.js", "export function helper() {}\n"),
        (
            "a.js",
            "import x from 'x';\nexport function go() { helper(); }\n",
        ),
        ("t.js", "export function before() {}\n"),
        (
            "a.spec.js",
            "const y = require('y');\nfunction s() { before(() => {}); }\n",
        ),
    ]);
    assert_eq!(got, set(&[]));
}

#[test]
fn a_global_is_still_reached_by_name() {
    let to = |other: &str| {
        edges(&[
            ("g.js", other),
            (
                "a.js",
                "import x from 'x';\nexport function go() { helper(); }\n",
            ),
        ])
    };
    let want = set(&["go -> helper medium"]);
    // A script, and three ways of writing to the global object.
    assert_eq!(to("function helper() {}\n"), want);
    for write in [
        "window.helper = helper;",
        "(globalThis).helper = helper;",
        "Object.assign(global, { helper });",
    ] {
        let g = format!("import z from 'z';\nfunction helper() {{}}\n{write}\n");
        assert_eq!(to(&g), want, "{write}");
    }
}

const REST: &str = "export class Rest { stop() {} }\n";

#[test]
fn a_mixin_call_brings_its_arguments_members_and_its_own() {
    let got = edges(&[
        ("rest.ts", REST),
        ("o.ts", "export class O { stop() {} boot() {} }\n"),
        (
            "mix.ts",
            "export function Boot<T>(B: T) { return class extends B { boot() {} }; }\n",
        ),
        (
            "app.ts",
            "import { Rest } from './rest';\nimport { Boot } from './mix';\n\
             export class App extends Boot(Rest) {\n\
             run() { this.stop(); this.boot(); }\n\
             end() { super.stop(); } }\n",
        ),
    ]);
    let want = set(&[
        "App.run -> Rest.stop medium",
        "App.run -> boot medium",
        "App.end -> Rest.stop medium",
    ]);
    assert_eq!(got, want);
}

/// `App` in one file with a class that has nothing to do with it.
const BESIDE: &str = "class Unrelated { stop() {} boot() {} }\n";

#[test]
fn a_mixin_class_never_reaches_an_unrelated_class_beside_it() {
    let boot = "function Boot(B) { return class Booted extends B { boot() {} }; }\n";
    let app = "class App extends Boot(Rest) { run() { this.stop(); this.boot(); } }\n";
    let want = set(&[
        "App.run -> Rest.stop medium",
        "App.run -> Booted.boot medium",
    ]);
    let esm = [
        ("b.ts", format!("{REST}export {boot}")),
        (
            "a.ts",
            format!("import {{ Rest, Boot }} from './b';\n{app}{BESIDE}"),
        ),
    ];
    let cjs = [
        (
            "b.js",
            format!(
                "class Rest {{ stop() {{}} }}\n{boot}module.exports = {{ Rest, Boot }};\n"
            ),
        ),
        (
            "a.js",
            format!("const {{ Rest, Boot }} = require('./b');\n{app}{BESIDE}"),
        ),
    ];
    for files in [esm, cjs] {
        let files: Vec<(&str, &str)> =
            files.iter().map(|(n, t)| (*n, t.as_str())).collect();
        assert_eq!(edges(&files), want, "{}", files[0].0);
    }
}

#[test]
fn a_nested_mixin_and_a_class_below_one_reach_no_unrelated_class() {
    let a = format!(
        "import {{ Rest, Boot }} from './b';\n\
         function Timed(B) {{ return class extends B {{ time() {{}} }}; }}\n\
         class Two extends Timed(Boot(Rest)) {{\n\
         run() {{ this.time(); this.stop(); this.boot(); }} }}\n\
         class Below extends Two {{ go() {{ this.stop(); }} }}\n{BESIDE}"
    );
    let b = format!(
        "{REST}export function Boot(B) {{\n\
         return class Booted extends B {{ boot() {{}} }}; }}\n"
    );
    let want = set(&[
        "Two.run -> time medium",
        "Two.run -> Rest.stop medium",
        "Two.run -> Booted.boot medium",
        "Below.go -> Rest.stop medium",
    ]);
    assert_eq!(edges(&[("a.js", &a), ("b.js", &b)]), want);
}

#[test]
fn a_mixin_outside_the_tree_makes_no_unrelated_class_certain() {
    let a = format!(
        "import {{ Boot }} from 'pkg';\nimport {{ Rest }} from './b';\n\
         class App extends Boot(Rest) {{ run() {{ this.stop(); }} }}\n{BESIDE}"
    );
    let want = set(&["App.run -> Rest.stop medium"]);
    assert_eq!(edges(&[("a.ts", &a), ("b.ts", REST)]), want);
}

#[test]
fn a_stored_callback_wins_over_an_unrelated_method() {
    let runner = "export class Runner {\n\
                  private check: () => void;\n\
                  constructor(check: () => void) { this.check = check; }\n\
                  run() { this.check(); } }\n";
    let user = "function doCheck() {}\nnew Runner(doCheck).run();\n\
                export class Unrelated { check() {} }\n";
    let want = set(&["Runner.run -> doCheck medium"]);
    let split = format!("import {{ Runner }} from './a';\n{user}");
    assert_eq!(edges(&[("a.ts", runner), ("b.ts", &split)]), want);
    assert_eq!(edges(&[("a.ts", &format!("{runner}{user}"))]), want);
    // The class's own method keeps the call.
    let own = "class R { constructor(check) { this.check = check; }\n\
               check() {} run() { this.check(); } }\n\
               function doCheck() {}\nnew R(doCheck).run();\n";
    assert_eq!(edges(&[("a.js", own)]), set(&["R.run -> R.check high"]));
}

#[test]
fn a_constructor_functions_field_types_its_prototype() {
    let got = edges(&[(
        "a.js",
        "class A { run() {} }\nclass B { run() {} }\n\
         function E() { this.a = new A(); this.b = new A(); }\n\
         E.prototype.go = function () { this.a.run(); };\n\
         E.prototype.set = function () { this.b = new B(); };\n\
         function F() { this.f = new B(); }\n\
         F.prototype = { stop() { this.f.run(); } };\n",
    )]);
    assert_eq!(got, set(&["go -> A.run high", "stop -> B.run high"]));
    // Written twice, or read where `this` is another object: not settled.
    let got = edges(&[(
        "a.js",
        "class A { run() {} }\nclass B { run() {} }\n\
         function E() { this.b = new A(); this.a = new A(); }\n\
         E.prototype.set = function () { this.b = new B(); };\n\
         E.prototype.go = function () { this.b.run(); };\n\
         E.prototype.each = function () { [1].map(function () { this.a.run(); }); };\n",
    )]);
    assert!(got.iter().all(|e| e.ends_with("medium")), "{got:?}");
}

#[test]
fn a_callback_the_constructor_stores_is_reached() {
    let got = edges(&[
        (
            "r.ts",
            "export class Runner {\n\
             constructor(private check: () => void, { done }: any, x?: any) {\n\
             this.done = done; this.x = x; }\n\
             go() { this.check(); this.done(); this.x(); } }\n",
        ),
        (
            "a.ts",
            "import { Runner } from './r';\n\
             function doCheck() {}\nfunction onDone() {}\nfunction other() {}\n\
             export function main(other: any) {\n\
             return new Runner(doCheck, { done: onDone }, other); }\n\
             export function direct(r: Runner) { r.done(); }\n",
        ),
        (
            "s.ts",
            "import { Runner } from './r';\n\
             export class Sub extends Runner {\n\
             constructor() { super(null, { done: null }); }\n\
             own() {}\n\
             more() { this.check(); return new Runner(this.own.bind(this), {}); } }\n",
        ),
    ]);
    let want = [
        "Runner.go -> doCheck medium",
        "Runner.go -> onDone medium",
        "Runner.go -> Sub.own medium",
        "direct -> onDone medium",
        "Sub.more -> doCheck medium",
        "Sub.more -> Sub.own medium",
    ];
    for w in want {
        assert!(got.contains(w), "{w}: {got:?}");
    }
    assert!(!got.iter().any(|e| e.contains("-> other")), "{got:?}");
}

#[test]
fn a_test_double_handed_in_is_reached_from_tests_only() {
    let got = edges(&[
        (
            "r.js",
            "class Runner { constructor(c) { this.c = c; } go() { this.c(); } }\n\
             module.exports = { Runner };\n",
        ),
        (
            "r.test.js",
            "const { Runner } = require('./r');\nfunction fake() {}\n\
             function make() { return new Runner(fake); }\n",
        ),
    ]);
    assert!(!got.iter().any(|e| e.contains("-> fake")), "{got:?}");
}

#[test]
fn every_value_of_a_reassigned_name_is_reached() {
    let got = edges(&[
        ("c.js", "exports.three = function () {};\n"),
        (
            "a.js",
            "const { three } = require('./c');\nfunction one() {}\nfunction two() {}\n\
             let f = one;\nfunction set() { f = two; f = three; }\n\
             function main() { f(); }\n\
             function param(f) { f(); }\n",
        ),
    ]);
    let want = set(&[
        "main -> one medium",
        "main -> two medium",
        "main -> three medium",
    ]);
    assert_eq!(got, want);
}

#[test]
fn an_alias_of_a_namespace_or_static_member_is_that_member() {
    let got = edges(&[(
        "a.ts",
        "export namespace P { export function to() {} }\n\
         class K { static s() {} }\n\
         export const toMd = P.to;\nconst ks = K.s;\n\
         export function main() { toMd(); ks(); }\n",
    )]);
    assert_eq!(got, set(&["main -> P.to high", "main -> K.s high"]));
}

const M: &str = "export const api = { load() {} };\nexport function top() {}\n\
                 export default function def() {}\n";
/// The same names elsewhere.
const N: &str = "export const api = { load() {} };\nexport function top() {}\n";

#[test]
fn a_module_loaded_in_place_binds_its_names() {
    for load in ["await import('./m')", "require('./m')"] {
        let body = format!(
            "async function named() {{ const m = {load}; m.top(); m.api.load(); }}\n\
             async function picked() {{ const {{ top, default: d }} = {load}; top(); d(); }}\n\
             async function inline() {{ ({load}).api['load'](); }}\n\
             function d() {{}}\n"
        );
        let body = body.replace("(require('./m'))", "require('./m')");
        let got = edges(&[("m.js", M), ("n.js", N), ("a.js", &body)]);
        let want = set(&[
            "named -> top high",
            "named -> api.load high",
            "picked -> top high",
            "picked -> def high",
            "inline -> api.load high",
        ]);
        assert_eq!(got, want, "{load}");
    }
}

#[test]
fn each_function_sees_the_module_it_loads() {
    let mut files: Vec<(String, String)> = (0..3)
        .map(|i| {
            (
                format!("m{i}.js"),
                format!("export function go() {{ f{i}(); }}\nfunction f{i}() {{}}\n"),
            )
        })
        .collect();
    // More than are read one view each.
    let body: String = (0..3000)
        .map(|i| {
            format!(
                "async function c{i}() {{ const {{ go }} = await import('./m{}'); go(); }}\n",
                i % 3
            )
        })
        .collect();
    files.push(("a.js".to_string(), body));
    let files: Vec<(&str, &str)> = files
        .iter()
        .map(|(a, b)| (a.as_str(), b.as_str()))
        .collect();
    let g = run(&files, &[]);
    let of = |id: &serde_json::Value| &g["callables"][id.as_str().unwrap()];
    let mut calls = 0;
    for e in g["edges"].as_array().unwrap() {
        let (src, dst) = (of(&e["src"]), of(&e["dst"]));
        let Some(i) = src["qualified_name"].as_str().unwrap().strip_prefix('c') else {
            continue;
        };
        let file = g["files"][dst["file"].as_str().unwrap()]["path"].as_str();
        let i: usize = i.parse().unwrap();
        let want = format!("m{}.js", i % 3);
        assert!(file.unwrap().ends_with(&want), "c{i}");
        assert_eq!(e["confidence"], "high", "c{i}");
        calls += 1;
    }
    assert_eq!(calls, 3000);
}

#[test]
fn a_default_base_through_a_path_alias_is_settled() {
    let got = edges(&[
        ("lib/base.ts", "export default class Base { stop() {} }\n"),
        ("o.ts", "export class O { stop() {} }\n"),
        (
            "app.ts",
            "import Base from '#lib/base';\n\
             class App extends Base { run() { this.stop(); } }\n",
        ),
    ]);
    assert_eq!(got, set(&["App.run -> Base.stop high"]));
}

#[test]
fn a_same_named_class_is_no_override() {
    let got = edges(&[
        (
            "a.ts",
            "export class Base { go() { this.step(); } step() {} }\n",
        ),
        (
            "b.ts",
            "class Base { step() {} }\nexport class D extends Base { step() {} }\n",
        ),
    ]);
    assert_eq!(got, set(&["Base.go -> Base.step high"]));
}

#[test]
fn an_accessor_the_code_reads_is_not_reported_dead() {
    let files = [(
        "a.ts",
        "export class Box { get size() { return 1; } set size(v) {}\n\
         get unread() { return 1; } }\n\
         export function main(b: Box) { b.size = b.size + 1; }\n",
    )];
    let td = TempDir::new().unwrap();
    fs::write(td.path().join(files[0].0), files[0].1).unwrap();
    let out = Command::cargo_bin("cgg")
        .unwrap()
        .args([
            "--dead-code",
            "--no-graph",
            "--dead-code-confidence",
            "low",
            "--dead-code-format",
            "json",
        ])
        .arg(td.path())
        .assert()
        .success();
    let text = String::from_utf8_lossy(&out.get_output().stdout).to_string();
    assert!(text.contains("Box.unread"), "{text}");
    assert!(!text.contains("Box.size"), "{text}");
}
