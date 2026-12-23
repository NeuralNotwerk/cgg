//! What Rust names and locals stand for: functions declared inside
//! another, dependencies renamed in `Cargo.toml` or outside the tree,
//! modules of integration tests, values taken out of a tuple or a pattern.

use std::fs;

use assert_cmd::prelude::*;
use std::process::Command;
use tempfile::TempDir;

/// Every edge as `caller@site line -> callee@declaration line confidence`.
fn edges(files: &[(&str, &str)]) -> Vec<String> {
    let dir = TempDir::new().unwrap();
    for (rel, body) in files {
        let p = dir.path().join(rel);
        fs::create_dir_all(p.parent().unwrap()).unwrap();
        fs::write(p, body).unwrap();
    }
    let out = Command::cargo_bin("cgg")
        .expect("cgg binary")
        .args(["-t", "json", "--jobs", "1", "--no-entry-nodes"])
        .arg(dir.path())
        .assert()
        .success();
    let doc: serde_json::Value =
        serde_json::from_slice(&out.get_output().stdout).expect("json graph");
    let node = |id: &serde_json::Value| &doc["callables"][id.as_str().unwrap()];
    let mut es: Vec<String> = doc["edges"]
        .as_array()
        .unwrap()
        .iter()
        .map(|e| {
            format!(
                "{}@{} -> {}@{} {}",
                node(&e["src"])["simple_name"].as_str().unwrap(),
                e["site_line"],
                node(&e["dst"])["simple_name"].as_str().unwrap(),
                node(&e["dst"])["start_line"],
                e["confidence"].as_str().unwrap()
            )
        })
        .collect();
    es.sort();
    es
}

#[test]
fn a_nested_function_is_reached_from_its_block_only() {
    let es = edges(&[(
        "src/lib.rs",
        r##"pub struct A;
impl A {
    pub fn m(&self) {
        fn step() {}
        step();
        self.step();
    }
    fn step(&self) {}
    pub fn n(&self) {
        self.step();
        A::step(self);
    }
    pub fn k(&self) -> u8 {
        #[cfg(unix)]
        fn imp() -> u8 { 1 }
        #[cfg(not(unix))]
        fn imp() -> u8 { 2 }
        imp()
    }
}
pub fn outside() { imp(); step(); }
"##,
    )]);
    assert_eq!(
        es,
        [
            "k@18 -> imp@15 medium",
            "k@18 -> imp@17 medium",
            "m@5 -> step@4 high",
            "m@6 -> step@8 high",
            "n@10 -> step@8 high",
            "n@11 -> step@8 high",
        ]
    );
}

#[test]
fn a_renamed_dependency_is_the_crate_it_names() {
    let manifest = |name: &str, deps: &str| {
        format!("[package]\nname = \"{name}\"\nversion = \"0.1.0\"\n{deps}")
    };
    let app = manifest(
        "app",
        "[dependencies]\nfoo = { package = \"bar\", path = \"../bar\" }\n\
         outside = \"1\"\nren = { package = \"far-away\", version = \"1\" }\n",
    );
    let bar = manifest("bar", "");
    let es = edges(&[
        ("app/Cargo.toml", app.as_str()),
        ("bar/Cargo.toml", bar.as_str()),
        (
            "bar/src/lib.rs",
            "pub fn run() {}\npub mod deep { pub fn dive() {} }\n",
        ),
        (
            "app/src/lib.rs",
            "use foo::run;\nuse foo::deep;\nuse outside::f;\nuse ren::h;\nmod inner;\n\
             pub fn a() { run(); }\npub fn b() { deep::dive(); }\n\
             pub fn c() { f(); h(); }\n",
        ),
        // Of the same names, and not what the imports bring.
        (
            "app/src/inner.rs",
            "pub fn run() {}\npub fn f() {}\npub fn h() {}\n",
        ),
    ]);
    assert_eq!(es, ["a@6 -> run@1 high", "b@7 -> dive@2 high"]);
}

/// `tests/it.rs` is a crate root: `use utils::mocked;` is the module its
/// `mod utils;` declares, beside it.
#[test]
fn an_integration_test_uses_its_modules_by_path() {
    let es = edges(&[
        (
            "Cargo.toml",
            "[package]\nname = \"app\"\nversion = \"0.1.0\"\n",
        ),
        ("src/lib.rs", "pub fn from() {}\n"),
        ("tests/utils/mod.rs", "pub mod mocked;\n"),
        ("tests/utils/mocked.rs", "\npub fn from() {}\n"),
        (
            "tests/it.rs",
            "mod utils;\nuse utils::mocked;\nuse utils::mocked as m;\n\
             fn a() { mocked::from(); }\nfn b() { m::from(); }\n",
        ),
    ]);
    assert_eq!(es, ["a@4 -> from@2 high", "b@5 -> from@2 high"]);
}

#[test]
fn integration_test_modules_are_named_by_their_directory() {
    let es = edges(&[
        (
            "Cargo.toml",
            "[package]\nname = \"app\"\nversion = \"0.1.0\"\n",
        ),
        ("src/lib.rs", "pub fn lib() {}\n"),
        ("tests/common/mod.rs", "pub mod sub;\npub fn setup() {}\n"),
        ("tests/common/sub.rs", "pub fn deep() { super::setup(); }\n"),
        ("tests/a/main.rs", "mod util;\nfn ta() { util::u(); }\n"),
        ("tests/a/util.rs", "pub fn u() {}\n"),
        ("tests/b/main.rs", "mod util;\nfn tb() { util::u(); }\n"),
        ("tests/b/util.rs", "\npub fn u() {}\n"),
        (
            "tests/it.rs",
            "mod common;\nfn t() {\n    common::setup();\n    common::sub::deep();\n}\n",
        ),
    ]);
    assert_eq!(
        es,
        [
            "deep@1 -> setup@2 high",
            "t@3 -> setup@2 high",
            "t@4 -> deep@1 high",
            "ta@2 -> u@1 high",
            "tb@2 -> u@2 high",
        ]
    );
}

#[test]
fn a_local_taken_out_of_a_tuple_or_a_pattern_is_typed() {
    let es = edges(&[(
        "src/lib.rs",
        r##"pub struct A;
pub struct B;
pub struct C;
impl A { pub fn find(&self) -> Option<B> { None } fn both(&self) -> (B, C) { (B, C) } }
impl B { pub fn new() -> B { B } pub fn go(&self) {} pub fn next(&self) -> Option<C> { None } }
impl C { pub fn go(&self) {} pub fn last(&self) -> Option<A> { None } }
pub fn nested(a: &A) {
    let x = a.find();
    if let Some(y) = x {
        let z = y.next();
        if let Some(w) = z {
            w.go();
            let q = w.last();
            if let Some(r) = q { r.find(); }
        }
    }
}
pub fn chain(a: A) {
    let (b, mut c) = a.both();
    b.go();
    c.go();
}
pub fn each() {
    let (b, _) = (B::new(), 1);
    b.go();
}
pub fn written() {
    let (_, c): (B, C) = todo!();
    c.go();
}
pub fn annotated() {
    let Some(c): Option<C> = todo!() else { return };
    c.go();
}
"##,
    )]);
    let want = [
        "nested@12 -> go@6 high",
        "nested@14 -> find@4 high",
        "chain@20 -> go@5 high",
        "chain@21 -> go@6 high",
        "each@25 -> go@5 high",
        "written@29 -> go@6 high",
        "annotated@33 -> go@6 high",
    ];
    for w in want {
        assert!(es.iter().any(|e| e == w), "{w}: {es:#?}");
    }
    let go = es.iter().filter(|e| e.contains("-> go@")).count();
    assert_eq!(go, 6, "{es:#?}");
}

#[test]
fn a_bare_name_of_another_module_needs_a_use() {
    let mut files = vec![
        (
            "Cargo.toml",
            "[package]\nname = \"app\"\nversion = \"0.1.0\"\n",
        ),
        ("src/lib.rs", "mod a; mod b; mod d; mod e; mod h;\n"),
        ("src/a.rs", "pub fn top() {}\n"),
        (
            "src/b.rs",
            "pub fn dup() {}\npub fn top() {}\npub fn far() {}\n",
        ),
        // The glob brings `b`'s; `a::top` is not in scope.
        ("src/d.rs", "use crate::b::*;\nfn d() { top(); }\n"),
        // An import of one name opens nothing else of its module.
        (
            "src/e.rs",
            "use crate::b::dup;\nfn e1() { dup(); }\nfn e2() { top(); far(); }\n",
        ),
        (
            "src/h.rs",
            "use crate::b::*;\nuse crate::a::top;\nfn h() { top(); }\n",
        ),
    ];
    for _ in 0..2 {
        assert_eq!(
            edges(&files),
            [
                "d@2 -> top@2 medium",
                "e1@2 -> dup@1 high",
                "h@3 -> top@1 high"
            ]
        );
        files.reverse();
    }
}

#[test]
fn a_builtin_receiver_has_no_other_types_method() {
    let es = edges(&[
        (
            "Cargo.toml",
            "[package]\nname = \"app\"\nversion = \"0.1.0\"\n",
        ),
        (
            "src/x.rs",
            "pub struct Word;\npub trait E { fn e1(&self); }\n\
             impl E for i32 { fn e1(&self) {} }\n\
             impl Word { pub fn go(&self) {} }\n\
             pub trait G { fn g1(&self) {} }\nimpl<T> G for T {}\n",
        ),
        (
            "src/lib.rs",
            "mod x;\nuse x::*;\npub fn s(s: String, r: &str) { s.e1(); r.e1(); }\n\
             pub fn n(n: i32) { n.e1(); }\npub fn g(n: u8) { n.go(); }\n\
             pub fn u() { let v = make(); v.go(); }\npub fn t(n: u8) { n.g1(); }\n",
        ),
    ]);
    assert_eq!(
        es,
        [
            "n@4 -> e1@3 medium",
            "t@7 -> g1@5 medium",
            "u@6 -> go@4 medium"
        ]
    );
}
