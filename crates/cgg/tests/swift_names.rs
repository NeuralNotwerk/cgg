//! Swift names between files: a module's functions, qualified bases, member
//! chains, extension methods, property initializers and type aliases.

use std::collections::BTreeSet;
use std::fs;
use std::path::Path;

use assert_cmd::prelude::*;
use std::process::Command;
use tempfile::TempDir;

/// The JSON graph of `files`, with `args` added.
fn graph(files: &[(&str, &str)], args: &[&str]) -> serde_json::Value {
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
    serde_json::from_slice(&out.get_output().stdout).expect("json graph")
}

/// The edges of `files`, `caller -> callee confidence`.
fn edges(files: &[(&str, &str)]) -> BTreeSet<String> {
    let doc = graph(files, &[]);
    let name = |id: &serde_json::Value| {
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
            let confidence = e["confidence"].as_str().unwrap();
            format!("{} -> {} {confidence}", name(&e["src"]), name(&e["dst"]))
        })
        .collect()
}

/// `caller` has exactly the edges `want`.
#[track_caller]
fn only(es: &BTreeSet<String>, caller: &str, want: &[&str]) {
    let head = format!("{caller} -> ");
    let got: Vec<&str> = es.iter().filter_map(|e| e.strip_prefix(&head)).collect();
    assert_eq!(got, want, "{caller}: {es:#?}");
}

const PACKAGE: &str = r#"
import PackageDescription
let package = Package(name: "P", targets: [
  .target(name: "Core"),
  .target(name: "Other"),
  .executableTarget(name: "App", dependencies: ["Core"]),
  .testTarget(name: "AppTests", dependencies: ["App"]),
])
"#;

/// A function is in scope in its module, `public` ones where the module is
/// imported, and `private` ones in their file.
#[test]
fn bare_calls_reach_the_modules_functions() {
    let es = edges(&[
        ("Package.swift", PACKAGE),
        (
            "Sources/Core/a.swift",
            "func helper() {}\npublic func pub() {}\nprivate func hidden() {}\n\
             fileprivate func hidden2() {}\nfunc dup() {}\n",
        ),
        (
            "Sources/Core/b.swift",
            "func inCore() {\n helper()\n pub()\n hidden()\n hidden2()\n dup()\n}\n",
        ),
        (
            "Sources/Other/c.swift",
            "func dup() {}\nfunc onlyOther() {}\n\
             func inOther() {\n dup()\n helper()\n pub()\n}\n",
        ),
        (
            "Sources/App/d.swift",
            "import Core\nfunc inApp() {\n helper()\n pub()\n dup()\n onlyOther()\n}\n",
        ),
        (
            "Tests/AppTests/t.swift",
            "@testable import App\nfunc inTest() { inApp() }\n",
        ),
    ]);
    only(&es, "inCore", &["dup high", "helper high", "pub high"]);
    only(&es, "inOther", &["dup high"]);
    only(&es, "inApp", &["pub high"]);
    only(&es, "inTest", &["inApp high"]);
}

/// Which `dup` a call means follows the module, not the name.
#[test]
fn same_named_functions_of_two_targets_stay_apart() {
    let doc = graph(
        &[
            ("Package.swift", PACKAGE),
            ("Sources/Core/a.swift", "func dup() {}\n"),
            ("Sources/Core/b.swift", "func inCore() { dup() }\n"),
            ("Sources/Other/a.swift", "func dup() {}\n"),
        ],
        &[],
    );
    let edges = doc["edges"].as_array().unwrap();
    assert_eq!(edges.len(), 1, "{edges:#?}");
    let dst = &doc["callables"][edges[0]["dst"].as_str().unwrap()];
    let file = doc["files"]
        .as_object()
        .unwrap()
        .get(dst["file"].as_str().unwrap());
    let file = file.unwrap().to_string();
    assert!(file.contains("Core"), "{file}");
}

/// With no manifest the module is unknown: a guess, and still never another
/// file's `private` function.
#[test]
fn a_file_of_no_package_is_a_guess() {
    let es = edges(&[
        ("A.swift", "func helper() {}\nprivate func hid() {}\n"),
        ("B.swift", "func u() {\n helper()\n hid()\n}\n"),
    ]);
    only(&es, "u", &["helper medium"]);
}

/// A test target without a `path:` may hold files right under `Tests/`: the
/// directories there are no modules.
#[test]
fn directories_of_a_lone_test_target_are_no_modules() {
    let es = edges(&[
        (
            "Package.swift",
            "import PackageDescription\nlet package = Package(name: \"P\", targets: [\n\
             .executableTarget(name: \"App\", path: \"Sources\"),\n\
             .testTarget(name: \"AppTests\"),\n])\n",
        ),
        ("Tests/Helpers/g.swift", "func login() {}\n"),
        ("Tests/Controllers/t.swift", "func t() { login() }\n"),
    ]);
    only(&es, "t", &["login high"]);
}

/// A member of the calling type hides a function of the name.
#[test]
fn a_member_hides_the_modules_function() {
    let es = edges(&[
        ("Package.swift", PACKAGE),
        (
            "Sources/Core/a.swift",
            "func dup() {}\nclass K { func dup() {} }\n",
        ),
        (
            "Sources/Core/b.swift",
            "extension K { func m() { dup() } }\n",
        ),
        (
            "Sources/Core/c.swift",
            "class Sub: K { func n() { dup() } }\n",
        ),
    ]);
    only(&es, "K.m", &["K.dup high"]);
    only(&es, "Sub.n", &["K.dup medium"]);
    // The library may declare another `send` of a type the tree extends.
    let es = edges(&[
        (
            "a.swift",
            "import Net\nextension Conn { func send(x: Int) {} }\n",
        ),
        (
            "b.swift",
            "import Net\nextension Conn { func m() { send(y: 1) } }\n",
        ),
    ]);
    only(&es, "Conn.m", &["Conn.send medium"]);
}

/// `Ext.Widget` is not the tree's `Widget`; `Outer.Inner` is the tree's.
#[test]
fn a_qualified_base_of_another_module_is_outside() {
    let es = edges(&[(
        "a.swift",
        "import Ext\nclass Widget {\n func draw() {}\n func hook() {}\n}\n\
         class Base: Ext.Widget {\n func go() {\n  self.draw()\n  super.hook()\n }\n}\n\
         class Own: Widget {\n func go() {\n  self.draw()\n  super.hook()\n }\n}\n\
         struct Outer { class Inner { func im() {} } }\n\
         class Nested: Outer.Inner { func go() { self.im() } }\n",
    )]);
    only(&es, "Base.go", &[]);
    only(&es, "Own.go", &["Widget.draw high", "Widget.hook high"]);
    only(&es, "Nested.go", &["Outer.Inner.im high"]);
}

/// A chain starting at a parameter, a field or a call is read member by
/// member.
#[test]
fn a_member_chain_is_typed_from_its_head() {
    let types = "class Log { func put() {} }\nclass Fake { func put() {} }\n\
                 class Store {\n let log = Log()\n let any = make()\n\
                 func mk() -> Log { log }\n}\n";
    for receiver in [
        "a.store.log",
        "self.store.log",
        "store.log",
        "a?.store.log",
        "a.store.mk()",
        "a!.store.mk()",
    ] {
        let body = format!(
            "class A {{\n let store = Store()\n func go(a: A) {{\n  {receiver}.put()\n }}\n}}\n"
        );
        let es = edges(&[("types.swift", types), ("a.swift", &body)]);
        let puts: Vec<&String> = es.iter().filter(|e| e.contains(".put ")).collect();
        assert_eq!(puts, ["A.go -> Log.put high"], "{receiver}");
    }
    // `any` has no known type: by name, as before.
    let es = edges(&[
        ("types.swift", types),
        ("a.swift", "import B\nfunc go(s: Store) { s.any.put() }\n"),
    ]);
    only(&es, "go", &["Fake.put medium", "Log.put medium"]);
}

/// An extension's method is its type's, and an extended protocol's reaches
/// the types that adopt it.
#[test]
fn extension_methods_follow_the_receivers_type() {
    let es = edges(&[
        (
            "ext.swift",
            "extension Int { func e1() {} }\nextension String { func e2() {} }\n\
             extension Collection { func e5() {} }\nextension [St] { func e6() {} }\n\
             struct St {}\nclass Base {}\nextension Base { func e8() {} }\n\
             class Q: Base {}\n",
        ),
        (
            "use.swift",
            "import Foundation\nfunc str(s: String) {\n s.e1()\n s.e2()\n s.e5()\n s.e6()\n}\n\
             func arr(xs: [St], d: Data) {\n xs.e1()\n xs.e5()\n xs.e6()\n d.e6()\n}\n\
             func own(q: Q, st: St) {\n q.e8()\n q.e1()\n st.e8()\n}\n\
             class H {\n let st = St()\n func field() { st.e8() }\n}\n",
        ),
    ]);
    only(&es, "str", &["Collection.e5 medium", "String.e2 high"]);
    only(&es, "arr", &["Collection.e5 medium", "[St].e6 medium"]);
    only(&es, "own", &["Base.e8 high"]);
    only(&es, "H.field", &[]);
}

/// A type of the tree sharing a standard type's name is the tree's.
#[test]
fn a_tree_type_named_like_a_standard_one_is_itself() {
    let es = edges(&[
        (
            "t.swift",
            "class Data { func own() {} }\nextension Collection { func e() {} }\n",
        ),
        ("u.swift", "func f(d: Data) {\n d.own()\n d.e()\n}\n"),
    ]);
    only(&es, "f", &["Data.own high"]);
}

/// A property's value runs in the type's initializer.
#[test]
fn property_initializers_have_a_caller() {
    let es = edges(&[(
        "a.swift",
        "func make() -> Int { 1 }\nclass S {\n static let x = make()\n\
         let y = make()\n func mid() {}\n lazy var z = make()\n\
         func go() { mid() }\n}\nenum E { static let q = make() }\n",
    )]);
    only(&es, "S.<clinit>", &["make high"]);
    only(&es, "S.<instance-init>", &["make high"]);
    only(&es, "E.<clinit>", &["make high"]);
    // The span of the merged initializer hides nothing between its values.
    only(&es, "S.go", &["S.mid high"]);
}

#[test]
fn a_type_alias_constructs_what_it_names() {
    let es = edges(&[(
        "a.swift",
        "class F {\n init() {}\n func m() {}\n}\ntypealias G = F\n\
         struct N {\n typealias L = F\n func g() { L().m() }\n}\n\
         func f() { G() }\nfunc h() { L() }\n",
    )]);
    only(&es, "f", &["F.init medium"]);
    only(&es, "N.g", &["F.init medium", "F.m high"]);
    // `L` is `N`'s own.
    only(&es, "h", &[]);
}

#[test]
fn property_attributes_are_recorded() {
    let doc = graph(
        &[(
            "a.swift",
            "class V {\n @objc var foo: Int { 1 }\n func g() { _ = self.foo }\n}\n",
        )],
        &["--property-edges"],
    );
    let foo = doc["callables"]
        .as_object()
        .unwrap()
        .values()
        .find(|c| c["qualified_name"] == "V.foo")
        .expect("the getter");
    assert!(foo["attributes"].to_string().contains("objc"), "{foo}");
}

/// `done?(x)` runs the closure an optional holds; no function can be called
/// so, but an optional requirement of another object can.
#[test]
fn a_call_through_an_optional_reaches_no_function() {
    let types = "class M {\n var done: ((Int) -> Void)?\n func done(_ x: Int) {}\n\
                 }\nclass Opt { func hit() {} }\n\
                 @objc protocol Del { @objc optional func moved(_ x: Int) }\n\
                 func done(_ x: Int) {}\n";
    let users = "extension M {\n func bare() { done?(1) }\n\
                 func own() { self.done?(1) }\n func weak() { self?.done?(1) }\n\
                 func forced() {\n  done!(1)\n  self.done!(1)\n }\n\
                 func trailing() { done? { 1 } }\n\
                 func spaced() { self\n   .done?(\n   1) }\n\
                 func plain() { done(1) }\n func chain() { self?.done(1) }\n}\n\
                 class K {\n var opt: Opt?\n func hits() { opt?.hit() }\n\
                 func held() {\n  let go = opt?.hit\n  go?()\n }\n}\n\
                 func told(d: Del) { d.moved?(1) }\n";
    let one = format!("{types}{users}");
    for files in [
        &[("a.swift", one.as_str())][..],
        &[("a.swift", types), ("b.swift", users)][..],
    ] {
        let es = edges(files);
        for f in ["bare", "own", "weak", "forced", "trailing", "spaced"] {
            only(&es, &format!("M.{f}"), &[]);
        }
        only(&es, "M.plain", &["M.done high"]);
        only(&es, "M.chain", &["M.done high"]);
        only(&es, "K.hits", &["Opt.hit high"]);
        only(&es, "K.held", &["Opt.hit high"]);
        only(&es, "told", &["Del.moved high"]);
    }
}
