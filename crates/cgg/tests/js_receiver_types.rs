//! What a JS/TS receiver holds: capitalised values, namespace-qualified
//! types, a class's name hidden by a value, and bases reached through
//! default, renamed and re-exported imports.

use std::collections::BTreeSet;
use std::fs;

use assert_cmd::Command;
use tempfile::TempDir;

/// `src -> dst confidence` for every edge between two functions of `files`.
fn edges(files: &[(&str, &str)]) -> BTreeSet<String> {
    let td = TempDir::new().unwrap();
    for (rel, body) in files {
        fs::write(td.path().join(rel), body).unwrap();
    }
    let out = Command::cargo_bin("cgg")
        .unwrap()
        .args(["-t", "json", "--no-entry-nodes"])
        .arg(td.path())
        .assert()
        .success();
    let g: serde_json::Value =
        serde_json::from_slice(&out.get_output().stdout).expect("json graph");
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
fn a_capitalised_value_is_typed_like_any_other() {
    let got = edges(&[(
        "a.ts",
        "export class Other { f() {} }\n\
         export class Else { f() {} }\n\
         export function param(Q: Other) { Q.f(); }\n\
         export function built() { const Q = new Other(); Q.f(); }\n\
         export function declared() { const Q: Other = mk(); Q.f(); }\n\
         declare function mk(): any;\n",
    )]);
    let want = set(&[
        "param -> Other.f high",
        "built -> Other.f high",
        "declared -> Other.f high",
    ]);
    assert_eq!(got, want);
}

#[test]
fn a_static_through_a_value_that_hides_the_class_is_not_certain() {
    let got = edges(&[(
        "a.ts",
        "export class N { static f() {} }\n\
         export function param(N: any) { N.f(); }\n\
         export function local() { const N = get(); N.f(); }\n\
         export function pattern({ N }) { N.f(); }\n\
         export function open() { N.f(); }\n",
    )]);
    let want = set(&[
        "param -> N.f medium",
        "local -> N.f medium",
        "pattern -> N.f medium",
        "open -> N.f high",
    ]);
    assert_eq!(got, want);
}

#[test]
fn a_namespace_qualified_type_names_the_namespaces_class() {
    let got = edges(&[
        (
            "a.ts",
            "namespace A { export class B { m() {} }\n\
             export namespace I { export class D { m() {} } } }\n\
             class Z { m() {} }\n\
             function local() { const x: A.B = get(); x.m(); }\n\
             function param(x: A.B) { x.m(); }\n\
             function deep() { const x: A.I.D = get(); x.m(); }\n\
             function built() { const x = new A.B(); x.m(); }\n",
        ),
        ("n.ts", "export namespace N { export class B { m() {} } }\n"),
        (
            "u.ts",
            "import { N } from './n';\n\
             function imported() { const x: N.B = get(); x.m(); }\n",
        ),
    ]);
    let want = set(&[
        "local -> A.B.m high",
        "param -> A.B.m high",
        "deep -> A.I.D.m high",
        "built -> A.B.m high",
        "imported -> N.B.m high",
    ]);
    assert_eq!(got, want);
}

/// `L.Layer` is the library's, but a value of it may be the class of the
/// tree that implements it; nothing here implements `L.Bounds`.
#[test]
fn an_outside_type_reaches_the_class_that_implements_it() {
    let got = edges(&[
        (
            "layer.ts",
            "import * as L from 'leaflet';\n\
             export class Layer implements L.Layer { paint() {} }\n\
             export class Bounds { grow() {} }\n",
        ),
        (
            "use.ts",
            "import L from 'leaflet';\n\
             export function shown() { let x: L.Layer; x.paint(); }\n\
             export function sized() { let x: L.Bounds; x.grow(); }\n",
        ),
    ]);
    assert!(got.iter().any(|e| e.starts_with("shown -> Layer.paint ")));
    assert!(!got.iter().any(|e| e.starts_with("sized ")), "{got:?}");
}

#[test]
fn a_base_is_followed_through_the_import_that_names_it() {
    let base = "export default class Base { run() {} }\n";
    let other = "export class Base2 { run() {} }\n";
    for (index, import) in [
        ("", "import Base from './base';"),
        ("", "import { default as Base } from './base';"),
        (
            "export { default as Named } from './base';\n",
            "import { Named as Base } from './index';",
        ),
        (
            "export { default } from './base';\n",
            "import Base from './index';",
        ),
    ] {
        let user = format!(
            "{import}\nexport class D extends Base {{\n\
             up() {{ super.run(); }} own() {{ this.run(); }} }}\n"
        );
        let got = edges(&[
            ("base.ts", base),
            ("other.ts", other),
            ("index.ts", index),
            ("d.ts", &user),
        ]);
        let want = set(&["D.up -> Base.run high", "D.own -> Base.run high"]);
        assert_eq!(got, want, "{import}");
    }
}

#[test]
fn a_commonjs_class_export_is_a_base() {
    let got = edges(&[
        (
            "base.js",
            "class Base { run() {} }\nmodule.exports = Base;\n",
        ),
        (
            "other.js",
            "class Other { run() {} }\nmodule.exports = Other;\n",
        ),
        (
            "d.js",
            "const B = require('./base');\n\
             class D extends B { go() { this.run(); } }\nmodule.exports = D;\n",
        ),
    ]);
    assert_eq!(got, set(&["D.go -> Base.run high"]));
}

/// A default import from a package is the package's, whatever file of the
/// tree shares its name.
#[test]
fn a_default_import_from_a_package_is_no_base_of_the_tree() {
    let got = edges(&[
        ("events.ts", "export default class Emitter { fire() {} }\n"),
        (
            "d.ts",
            "import Emitter from 'events';\n\
             export class D extends Emitter { go() { this.fire(); } }\n",
        ),
    ]);
    assert!(!got.contains("D.go -> Emitter.fire high"), "{got:?}");
}

/// `Sync.schedule` calls `super.schedule()`: an untyped task may still be
/// the base or another subclass, so both methods keep the call.
#[test]
fn an_override_calling_super_does_not_stand_in_for_the_base() {
    let got = edges(&[
        ("base.ts", "export class Base { schedule() {} }\n"),
        (
            "sync.ts",
            "import { Base } from './base';\n\
             export class Sync extends Base { schedule() { super.schedule(); } }\n",
        ),
        ("run.ts", "export function run(task) { task.schedule(); }\n"),
    ]);
    let want = set(&[
        "Sync.schedule -> Base.schedule high",
        "run -> Base.schedule medium",
        "run -> Sync.schedule medium",
    ]);
    assert_eq!(got, want);
}

#[test]
fn a_field_the_constructor_builds_is_the_class_it_names() {
    let got = edges(&[
        (
            "a.js",
            "export class A { run() {} }\nexport default class Z { run() {} }\n",
        ),
        ("o.js", "export class A2 { run() {} }\n"),
        (
            "c.js",
            "import { A } from './a';\nimport Zed from './a';\n\
             class Sub extends A {}\n\
             export class C {\n\
             a;\n\
             constructor() { this.a = new A(); this.z = new Zed(); this.s = new Sub(); }\n\
             named() { this.a.run(); } def() { this.z.run(); }\n\
             inherited() { this.s.run(); } }\n",
        ),
    ]);
    let want = set(&[
        "C.named -> A.run high",
        "C.def -> Z.run high",
        "C.inherited -> A.run high",
    ]);
    assert_eq!(got, want);
}

/// What the class cannot settle keeps the reading by name: two classes
/// assigned, a value from elsewhere, a parameter hiding the class, and a
/// class whose methods are written onto its prototype elsewhere.
#[test]
fn a_built_field_that_is_not_settled_keeps_its_by_name_reading() {
    let classes = "class Foo { run() {} }\nclass Bar { run() {} }\n";
    for ctor in [
        "constructor() { this.b = new Foo(); this.b = new Bar(); }",
        "constructor(b) { this.b = new Foo(); this.b = b; }",
        "constructor(Foo) { this.b = new Foo(); }",
        "b = make(); constructor() { this.b = new Foo(); }",
    ] {
        let c = format!("{classes}class C {{ {ctor}\n go() {{ this.b.run(); }} }}\n");
        let got = edges(&[("c.js", &c)]);
        let want = set(&["C.go -> Foo.run medium", "C.go -> Bar.run medium"]);
        assert_eq!(got, want, "{ctor}");
    }
    let got = edges(&[
        ("a.js", "function A() {}\nmodule.exports = A;\n"),
        (
            "am.js",
            "const A = require('./a');\nA.prototype.run = function () {};\n",
        ),
        (
            "c.js",
            "class C { constructor() { const A = require('./a'); this.a = new A(); }\n\
             go() { this.a.run(); } }\nmodule.exports = C;\n",
        ),
    ]);
    assert!(got.contains("C.go -> run medium"), "{got:?}");
}

/// `Foo[]` is an array, not a `Foo`, however it is written and wherever it
/// is declared. (`fetchIt` has one definition, so a receiver of unknown
/// type would reach it by name.)
#[test]
fn a_container_is_not_its_element() {
    let foo = "export class Foo { fetchIt() {} }\n";
    let sources = |ty: &str| {
        [
            format!("export function param(xs: {ty}) {{ xs.fetchIt(); }}\n"),
            format!("export function opt(xs?: {ty}) {{ xs.fetchIt(); }}\n"),
            format!("export const arrow = (xs: {ty}) => {{ xs.fetchIt(); }};\n"),
            format!(
                "export function cb(l: any) {{ l.on('x', (xs: {ty}) => {{ xs.fetchIt(); }}); }}\n"
            ),
            format!("export class C {{ xs: {ty}; m() {{ this.xs.fetchIt(); }} }}\n"),
            format!(
                "export class D {{ constructor(private xs: {ty}) {{}}\n\
                 m() {{ this.xs.fetchIt(); }} }}\n"
            ),
            format!(
                "export function local() {{ const xs: {ty} = mk(); xs.fetchIt(); }}\n"
            ),
        ]
    };
    for ty in [
        "Foo[]",
        "Foo[] | null",
        "Foo[][]",
        "Pick<Foo, 'fetchIt'>[]",
        "readonly Foo[]",
        "[Foo, number]",
        "Array<Foo>",
        "ReadonlyArray<Foo>",
        "Set<Foo>",
        "Map<string, Foo>",
        "Promise<Foo>",
    ] {
        for body in sources(ty) {
            assert_eq!(
                edges(&[("a.ts", &format!("{foo}{body}"))]),
                set(&[]),
                "{body}"
            );
            let import = format!("import {{ Foo }} from './a';\n{body}");
            assert_eq!(
                edges(&[("a.ts", foo), ("b.ts", &import)]),
                set(&[]),
                "{body}"
            );
        }
    }
    for ty in ["Foo", "Foo | null"] {
        for body in sources(ty) {
            let got = edges(&[("a.ts", &format!("{foo}{body}"))]);
            assert_eq!(got.len(), 1, "{body}: {got:?}");
            assert!(
                got.iter().all(|e| e.ends_with("-> Foo.fetchIt high")),
                "{got:?}"
            );
        }
    }
}

/// What is taken out of a container still reaches its class.
#[test]
fn an_element_of_a_container_keeps_its_edge() {
    let body = "export class Foo { fetchIt() {} }\n\
         function forOf(xs: Foo[]) { for (const x of xs) x.fetchIt(); }\n\
         function each(xs: Foo[]) { xs.forEach(x => x.fetchIt()); }\n\
         function index(xs: Foo[]) { xs[0].fetchIt(); }\n\
         function local(xs: Foo[]) { const x: Foo = xs[0]; x.fetchIt(); }\n\
         function indexed(x: Foo['a']) { x.fetchIt(); }\n\
         function mapped(xs: Map<string, Foo>) { xs.get('a').fetchIt(); }\n\
         async function bound(p: Promise<Foo>) { const x = await p; x.fetchIt(); }\n\
         class C { xs: Foo[]; m() { for (const x of this.xs) x.fetchIt(); }\n\
         n() { this.xs[0].fetchIt(); } }\n";
    let want = set(&[
        "forOf -> Foo.fetchIt medium",
        "each -> Foo.fetchIt medium",
        "index -> Foo.fetchIt medium",
        "local -> Foo.fetchIt high",
        "indexed -> Foo.fetchIt high",
        "mapped -> Foo.fetchIt medium",
        "bound -> Foo.fetchIt medium",
        "C.m -> Foo.fetchIt medium",
        "C.n -> Foo.fetchIt medium",
    ]);
    assert_eq!(edges(&[("a.ts", body)]), want);
}

/// `--externals`: an array of a library's type is no value of that type.
#[test]
fn an_array_of_a_library_type_is_not_the_library() {
    let td = TempDir::new().unwrap();
    fs::write(
        td.path().join("a.ts"),
        "import { Weekday } from 'some-lib';\n\
         class C { ws: Weekday[] = []; m() { this.ws.map(g); } }\n\
         function f(ws: Weekday[]) { ws.map(g); }\n\
         function h(w: Weekday) { w.next(); }\n\
         function g() {}\n",
    )
    .unwrap();
    let out = Command::cargo_bin("cgg")
        .unwrap()
        .args(["--externals=all", "--no-graph"])
        .arg(td.path())
        .assert()
        .success();
    let text = String::from_utf8_lossy(&out.get_output().stdout).to_string();
    assert!(text.contains("Weekday.next"), "{text}");
    assert!(!text.contains("Weekday.map"), "{text}");
}
