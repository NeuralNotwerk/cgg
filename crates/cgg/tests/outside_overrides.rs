//! `--dead-code` over members a library calls: a marked override of a type
//! outside the tree, and the members of an anonymous body of a tree type.

use std::collections::BTreeSet;
use std::fs;

use assert_cmd::Command;
use tempfile::TempDir;

type Files = &'static [(&'static str, &'static str)];

/// `name confidence` of every finding, by the last two name segments.
fn dead(files: Files) -> BTreeSet<String> {
    let td = TempDir::new().unwrap();
    for (rel, body) in files {
        let path = td.path().join(rel);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, body).unwrap();
    }
    let args =
        "--dead-code --dead-code-confidence low --dead-code-format json --no-graph";
    let out = Command::cargo_bin("cgg")
        .unwrap()
        .args(args.split(' '))
        .arg(td.path())
        .assert()
        .success();
    let r: serde_json::Value =
        serde_json::from_slice(&out.get_output().stdout).expect("json report");
    r["findings"]
        .as_array()
        .unwrap()
        .iter()
        .map(|f| {
            let qn = f["qualified_name"].as_str().unwrap().replace("::", ".");
            let segs: Vec<&str> = qn.split('.').collect();
            let name = segs[segs.len().saturating_sub(2)..].join(".");
            format!("{name} {}", f["confidence"].as_str().unwrap())
        })
        .collect()
}

fn has(got: &BTreeSet<String>, name: &str) -> bool {
    got.iter()
        .any(|f| f.split(' ').next().unwrap().rsplit('.').next() == Some(name))
}

/// `Hook.onZap` overrides a member of a type outside the tree and calls
/// `helper`; `Leaf.go` overrides one the tree declares and nothing calls.
const OUTSIDE: &[(&str, Files)] = &[
    (
        "java",
        &[(
            "p/A.java",
            "package p;\nimport ext.Act;\nclass Hook extends Act { @Override public void onZap() { helper(); } private void helper() {} }\nabstract class Own { abstract void go(); }\nclass Leaf extends Own { @Override void go() { inner(); } private void inner() {} }\nclass M { public static void main(String[] a) { a1(); a2(); } static void a1() {} static void a2() {} }\n",
        )],
    ),
    (
        "kotlin",
        &[(
            "a.kt",
            "package p\nimport ext.Act\nclass Hook : Act() { override fun onZap() { helper() }\n private fun helper() {} }\nabstract class Own { abstract fun go() }\nclass Leaf : Own() { override fun go() { inner() }\n private fun inner() {} }\nfun main() { a1(); a2() }\nfun a1() {}\nfun a2() {}\n",
        )],
    ),
    (
        "csharp",
        &[(
            "a.cs",
            "using Ext;\nnamespace P {\nclass Hook : Act { protected override void onZap() { helper(); } void helper() {} }\nabstract class Own { public abstract void go(); }\nclass Leaf : Own { public override void go() { inner(); } void inner() {} }\nclass M { static void Main() { a1(); a2(); } static void a1() {} static void a2() {} }\n}\n",
        )],
    ),
    (
        "swift",
        &[(
            "a.swift",
            "import Ext\nclass Hook: Act { override func onZap() { helper() }\n private func helper() {} }\nclass Own { func go() {} }\nclass Leaf: Own { override func go() { inner() }\n private func inner() {} }\nfunc a1() {}\nfunc a2() {}\nfunc a3() {}\na1()\na2()\na3()\n",
        )],
    ),
    (
        "scala",
        &[(
            "a.scala",
            "package p\nimport ext.Act\nclass Hook extends Act { override def onZap(): Unit = helper()\n private def helper(): Unit = {} }\nabstract class Own { def go(): Unit }\nclass Leaf extends Own { override def go(): Unit = inner()\n private def inner(): Unit = {} }\nobject M { def main(a: Array[String]): Unit = { a1(); a2() }\n def a1(): Unit = {}\n def a2(): Unit = {} }\n",
        )],
    ),
    (
        "dart",
        &[(
            "lib/a.dart",
            "import 'package:ext/ext.dart';\nclass Hook extends Act { @override void onZap() { helper(); } void helper() {} }\nabstract class Own { void go(); }\nclass Leaf extends Own { @override void go() { inner(); } void inner() {} }\nvoid main() { a1(); a2(); }\nvoid a1() {}\nvoid a2() {}\n",
        )],
    ),
    (
        "typescript",
        &[(
            "a.ts",
            "import { Act } from 'ext';\nclass Hook extends Act { override onZap() { this.helper(); } private helper() {} }\nabstract class Own { abstract go(): void }\nclass Leaf extends Own { override go() { this.inner(); } private inner() {} }\nfunction a1() {}\nfunction a2() {}\na1(); a2();\n",
        )],
    ),
    (
        "php",
        &[(
            "a.php",
            "<?php\nuse Ext\\Act;\nclass Hook extends Act { #[\\Override] public function onZap() { $this->helper(); } private function helper() {} }\nabstract class Own { abstract public function go(); }\nclass Leaf extends Own { #[\\Override] public function go() { $this->inner(); } private function inner() {} }\nfunction a1() {}\nfunction a2() {}\na1(); a2();\n",
        )],
    ),
];

#[test]
fn an_override_of_an_outside_member_is_low_and_keeps_what_it_calls() {
    for (lang, files) in OUTSIDE {
        let got = dead(files);
        assert!(got.contains("Hook.onZap low"), "{lang}: {got:?}");
        assert!(!has(&got, "helper"), "{lang}: {got:?}");
    }
}

#[test]
fn an_unused_override_of_a_tree_member_stays_a_finding() {
    for (lang, files) in OUTSIDE {
        let got = dead(files);
        assert!(!got.contains("Leaf.go low"), "{lang}: {got:?}");
        assert!(
            has(&got, "inner"),
            "{lang}: what only a dead override calls is dead: {got:?}"
        );
    }
}

/// `run` calls `Job.go`; every other name is a member of an anonymous body
/// of `Job`, or a function only such a member calls.
const ANONYMOUS: &[(&str, Files)] = &[
    (
        "kotlin",
        &[(
            "a.kt",
            "interface Job { fun go() }\nfun run(j: Job) { j.go() }\nval top = object : Job { override fun go() { h1() } }\nfun h1() {}\nclass C { fun make(): Job = object : Job { override fun go() { h2() } }\n private fun h2() {} }\nfun main() { run(top); run(C().make()) }\n",
        )],
    ),
    (
        "groovy",
        &[(
            "M.groovy",
            "interface Job { void go() }\nclass M { static void run(Job j) { j.go() }\n static void h1() {}\n static void main(String[] a) { run(new Job() { void go() { h1() } }) } }\n",
        )],
    ),
    (
        "scala",
        &[(
            "a.scala",
            "trait Job { def go(): Unit }\nclass L(n: Int)\nobject M { def run(j: Job): Unit = j.go()\n def h1(): Unit = {}\n def h2(): Unit = {}\n def main(a: Array[String]): Unit = { run(new Job { def go(): Unit = h1() })\n val b = new L(1) with Job { override def go(): Unit = h2() }\n run(b) } }\n",
        )],
    ),
    (
        "php",
        &[(
            "a.php",
            "<?php\ninterface Job { public function go(); }\nfunction run(Job $j) { $j->go(); }\nfunction h1() {}\nrun(new class implements Job { public function go() { h1(); } });\n",
        )],
    ),
    (
        "typescript",
        &[(
            "a.ts",
            "interface Job { go(): void }\nfunction run(j: Job) { j.go(); }\nfunction h1() {}\nfunction h2() {}\nfunction h3() {}\nconst j: Job = { go() { h1(); } };\nfunction make(): Job { return { go() { h2(); } }; }\nconst all: Job[] = [{ go() { h3(); } }];\nrun(j); run(make()); run(all[0]);\n",
        )],
    ),
];

#[test]
fn the_members_of_an_anonymous_body_are_reached_through_its_type() {
    for (lang, files) in ANONYMOUS {
        let got = dead(files);
        for name in ["go", "h1", "h2", "h3"] {
            assert!(!has(&got, name), "{lang} {name}: {got:?}");
        }
    }
}

/// A body whose type nothing calls through is still dead.
#[test]
fn an_anonymous_body_nothing_calls_is_a_finding() {
    let got = dead(&[(
        "a.kt",
        "interface Job { fun go() }\ninterface Other { fun go() }\nfun run(o: Other) { o.go() }\nval top = object : Job { override fun go() { h1() } }\nfun h1() {}\nfun main() { run(object : Other { override fun go() {} }); println(top) }\n",
    )]);
    assert!(has(&got, "h1"), "{got:?}");
}

/// A Kotlin class implements a Java interface: the call through the
/// interface reaches it, an uncalled member stays dead, and a namesake
/// interface the file does not import has no part in it.
#[test]
fn an_override_of_another_jvm_languages_member_follows_its_declaration() {
    let got = dead(&[
        (
            "a/Api.java",
            "package a;\npublic interface Api { void run(); void idle(); }\n",
        ),
        (
            "z/Api.java",
            "package z;\npublic interface Api { void run(); void idle(); }\n",
        ),
        (
            "a/M.java",
            "package a;\npublic class M { static void go(Api x) { x.run(); } public static void main(String[] a) { go(null); } }\n",
        ),
        (
            "z/N.java",
            "package z;\npublic class N { public static void main(String[] a) { Api x = null; x.idle(); } }\n",
        ),
        (
            "b/K.kt",
            "package b\nimport a.Api\nclass K : Api { override fun run() { kr() }\n private fun kr() {}\n override fun idle() { ki() }\n private fun ki() {} }\n",
        ),
    ]);
    assert!(!has(&got, "kr"), "{got:?}");
    assert!(got.contains("K.idle medium") && has(&got, "ki"), "{got:?}");
}

/// A type outside the tree with an unrelated namesake in it.
#[test]
fn a_namesake_in_the_tree_is_not_the_outside_base() {
    let got = dead(&[
        (
            "a.kt",
            "package p\nimport ext.Callback\nfun main() { enqueue(object : Callback { override fun onOk() { h1() } }) }\nfun enqueue(c: Any) {}\nfun h1() {}\n",
        ),
        ("b.kt", "package q\nclass Callback(val x: Int)\n"),
    ]);
    assert!(got.contains("p.onOk low") && !has(&got, "h1"), "{got:?}");
}

/// A Groovy property the tree declares has the accessor an override
/// replaces; the outside base above it proves nothing.
#[test]
fn an_accessor_of_a_tree_property_is_no_outside_override() {
    let got = dead(&[(
        "a.groovy",
        "import ext.Base\nabstract class X extends Base { String title }\nclass Y extends X { @Override String getTitle() { 'y' }\n @Override void hook() {} }\nnew Y()\n",
    )]);
    assert!(got.contains("Y.getTitle medium"), "{got:?}");
    assert!(got.contains("Y.hook low"), "{got:?}");
}

/// Dart: `==` is `Object`'s, as `hashCode` is.
#[test]
fn darts_equality_operator_is_no_finding() {
    let got = dead(&[(
        "lib/a.dart",
        "class P { @override bool operator ==(Object o) => same(o); bool same(Object o) => true; void unused() {} }\nvoid main() { P(); }\n",
    )]);
    assert_eq!(got, BTreeSet::from(["P.unused medium".to_string()]));
}

/// An outside override that dead code calls too is still one: `low`, and its
/// proof of liveness starts at itself.
#[test]
fn a_dead_caller_does_not_hide_an_outside_override() {
    let got = dead(&[(
        "p/A.java",
        "package p;\nimport ext.Act;\nclass Hook extends Act { @Override public void onZap() { helper(); } private void helper() {} void old() { onZap(); } }\nclass M { public static void main(String[] a) { a1(); a2(); } static void a1() {} static void a2() {} }\n",
    )]);
    assert!(got.contains("Hook.onZap low"), "{got:?}");
    assert!(!has(&got, "helper") && has(&got, "old"), "{got:?}");
}
