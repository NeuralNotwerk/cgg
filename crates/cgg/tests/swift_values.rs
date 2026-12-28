//! Swift values and the types they have: top-level code, literals, member
//! chains, values from outside, raw identifiers, and declarations a syntax
//! error cuts off from their type.

use std::collections::BTreeSet;
use std::fs;
use std::path::Path;

use assert_cmd::prelude::*;
use std::process::Command;
use tempfile::TempDir;

/// The JSON graph of `files`.
fn graph(files: &[(&str, &str)]) -> serde_json::Value {
    let dir = TempDir::new().unwrap();
    for (rel, body) in files {
        let p = dir.path().join(rel);
        fs::create_dir_all(p.parent().unwrap_or(Path::new("."))).unwrap();
        fs::write(p, body).unwrap();
    }
    let out = Command::cargo_bin("cgg")
        .expect("cgg binary")
        .args(["-t", "json", "--jobs", "1", "--no-entry-nodes"])
        .arg(dir.path())
        .assert()
        .success();
    serde_json::from_slice(&out.get_output().stdout).expect("json graph")
}

/// The edges of `files`, `caller -> callee confidence`.
fn edges(files: &[(&str, &str)]) -> BTreeSet<String> {
    let doc = graph(files);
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

/// Only a type's own members name it without a receiver.
#[test]
fn code_outside_every_type_names_no_member() {
    let es = edges(&[
        (
            "a.swift",
            "class K { func dup() {} }\nfunc useAll() { dup() }\n",
        ),
        ("b.swift", "func dup() {}\n"),
    ]);
    only(&es, "useAll", &["dup medium"]);
    let es = edges(&[(
        "a.swift",
        "class K { func dup() {}\n func own() { dup() } }\nfunc useAll() { dup() }\n",
    )]);
    only(&es, "K.own", &["K.dup high"]);
    only(&es, "useAll", &[]);
    // Nor in a file with imports, or a member of another file.
    let es = edges(&[
        (
            "a.swift",
            "import Ext\nclass K { func dup() {}\n func own() { dup() } }\n\
             func useAll() { dup() }\nfunc far() { other(); K() }\n\
             extension Out { func ext() { dup() } }\n",
        ),
        (
            "b.swift",
            "import Ext\nclass M { func other() {} }\nfunc sure() { free() }\n\
             func free() {}\n",
        ),
    ]);
    only(&es, "K.own", &["K.dup high"]);
    only(&es, "useAll", &[]);
    only(&es, "far", &[]);
    only(&es, "sure", &["free high"]);
}

#[test]
fn a_literal_has_its_type() {
    let es = edges(&[(
        "a.swift",
        "extension String { func e1() {} }\nextension Int { func e2() {} }\n\
         class Other { func e1() {}\n func e2() {} }\n\
         func f() { \"x\".e1() }\nfunc g() { 3.e2() }\n",
    )]);
    only(&es, "f", &["String.e1 high"]);
    only(&es, "g", &["Int.e2 high"]);
}

#[test]
fn a_view_controller_has_the_methods_of_its_superclass() {
    let es = edges(&[(
        "a.swift",
        "extension UIView { func pin() {} }\nclass Other { func pin() {} }\n\
         func f(b: UIButton) { b.pin() }\n",
    )]);
    only(&es, "f", &["UIView.pin medium"]);
}

/// `n.parent()` of a dependency's type is not of the tree, unless the tree
/// extends or derives from what it does not show.
#[test]
fn a_value_from_outside_names_no_method() {
    let of = |more: &str| {
        edges(&[(
            "a.swift",
            &format!(
                "import Ext\n{more}\n\
                 func called(n: Node) {{ n.parent().zorp() }}\n\
                 func held(n: Node) {{ n.child.zorp() }}\n\
                 func given(n: Node) {{ n.make(Using()).zorp() }}\n"
            ),
        )])
    };
    let es = of("class Using { func zorp() {} }");
    only(&es, "called", &[]);
    only(&es, "held", &[]);
    only(&es, "given", &["Using.zorp medium"]);
    let es = of("extension Node { func zorp() {} }");
    only(&es, "called", &["Node.zorp medium"]);
    let es = of("class Sub: Node { func zorp() {} }");
    only(&es, "called", &["Sub.zorp medium"]);
}

#[test]
fn a_raw_identifier_may_hold_spaces() {
    let es = edges(&[(
        "a.swift",
        "struct Suite {\n  @Test func `adds two numbers`() async throws { helper() }\n\
         \x20 @Test func `a (b)`() { helper() }\n  func helper() {}\n}\n",
    )]);
    only(&es, "Suite.`adds two numbers`", &["Suite.helper high"]);
    only(&es, "Suite.`a (b)`", &["Suite.helper high"]);
}

/// The grammar gives up on the class at a construct it does not know; the
/// methods after it are the class's.
#[test]
fn methods_after_a_syntax_error_keep_their_type() {
    let es = edges(&[
        (
            "a.swift",
            "class Store {\n  func broken() { let x = @#%^ ) }\n\
             \x20 func refresh() {}\n  func load() { self.refresh() }\n}\n",
        ),
        ("b.swift", "func use(s: Store) { s.refresh() }\n"),
    ]);
    only(&es, "Store.load", &["Store.refresh high"]);
    only(&es, "use", &["Store.refresh high"]);
}

/// An extension in another file is a part of its type, also where a syntax
/// error leaves its methods outside it.
#[test]
fn a_type_with_an_extension_in_another_file_is_one_type() {
    let exec = "struct Exec { let c: Int\n struct Out { func m() {} }\n\
                func execute(_ a: Int) async {} }\n";
    let vm = "class VM { private let executor: Exec\n\
              init() { self.executor = Exec(c: 1) }\n\
              func f() async { await self.executor.execute(1) } }\n\
              func g() async { await Exec(c: 1).execute(2) }\n";
    let part = "extension Exec {\n  func bad() { let x = = ( ) 3 @@ }\n\
                \x20 func late() {}\n}\n";
    let files = [("a.swift", exec), ("b.swift", vm), ("a+part.swift", part)];
    let es = edges(&files);
    only(&es, "g", &["Exec.execute high"]);
    only(&es, "VM.f", &["Exec.execute high"]);
    // Another type of the name leaves it open.
    let mut two = files.to_vec();
    two[2] = ("c.swift", "struct Exec { func late() {} }\n");
    let es = edges(&two);
    only(&es, "g", &["Exec.execute medium"]);
}

/// `Task.resume` calls `Request.resume`: that says nothing of which of them
/// a value of no known type is.
#[test]
fn a_type_that_holds_another_does_not_stand_for_it() {
    let es = edges(&[
        ("a.swift", "class Request {\n func resume() {}\n}\n"),
        ("a+b.swift", "extension Request {\n func more() {}\n}\n"),
        (
            "c.swift",
            "struct Task {\n let request: Request\n\
             \x20func resume() { request.resume() }\n}\n",
        ),
        ("d.swift", "func t() {\n let r = make()\n r.resume()\n}\n"),
    ]);
    only(&es, "Task.resume", &["Request.resume high"]);
    only(&es, "t", &["Request.resume medium", "Task.resume medium"]);
}

/// A raw identifier may hold a quote or a backslash; a backtick in a string
/// starts none.
#[test]
fn a_raw_identifier_with_a_quote_names_a_function() {
    let es = edges(&[(
        "a.swift",
        "class T {\n  func `say \"hi\" now`() { helper() }\n\
         \x20 func `back \\\\ slash`() { helper() }\n\
         \x20 func `plain two`() { helper() }\n}\n\
         func helper() {}\n\
         func c(t: T) { t.`say \"hi\" now`(); t.`plain two`() }\n\
         func s() { print(\"func `\", \"`\"); helper() }\n",
    )]);
    only(&es, "T.`say \"hi\" now`", &["helper high"]);
    only(&es, "T.`back \\\\ slash`", &["helper high"]);
    only(&es, "s", &["helper high"]);
    let calls = ["T.`plain two` high", "T.`say \"hi\" now` high"];
    only(&es, "c", &calls);
}
