//! Everyday Kotlin: same-package names, extensions, top-level values,
//! aliases, operators, accessors and callable references.

use std::collections::BTreeSet;
use std::fs;
use std::path::Path;

use assert_cmd::prelude::*;
use std::process::Command;
use tempfile::TempDir;

/// The graph of `files`, with `args` added.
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

/// Every edge as `caller -> callee confidence`, `::` written as `.`.
fn edges(doc: &serde_json::Value) -> BTreeSet<String> {
    let name = |id: &serde_json::Value| -> String {
        doc["callables"][id.as_str().unwrap_or_default()]["qualified_name"]
            .as_str()
            .unwrap_or_default()
            .replace("::", ".")
    };
    doc["edges"]
        .as_array()
        .unwrap()
        .iter()
        .map(|e| {
            format!(
                "{} -> {} {}",
                name(&e["src"]),
                name(&e["dst"]),
                e["confidence"].as_str().unwrap_or_default()
            )
        })
        .collect()
}

/// `caller` has exactly these edges to a callee named `member`.
#[track_caller]
fn only(es: &BTreeSet<String>, caller: &str, member: &str, want: &[&str]) {
    let got: Vec<&str> = es
        .iter()
        .filter_map(|e| e.strip_prefix(&format!("{caller} -> ")))
        .filter(|e| {
            e.split(' ')
                .next()
                .is_some_and(|d| d.rsplit('.').next() == Some(member))
        })
        .collect();
    assert_eq!(got, want, "{caller}.{member}: {es:#?}");
}

const LIB: (&str, &str) = (
    "p/Lib.kt",
    r##"package p
fun f() {}
private fun hidden() {}
fun W.ext() {}
class W { fun own() {} }
class V { fun ext() {} }
open class B { fun inherited() {} }
fun inherited() {}
fun over(a: Int) {}
fun over(a: Int, b: Int) {}
fun taken() {}
fun W.named() {}
fun String.shout() {}
"##,
);

/// One visible candidate, nothing that could hide it: `high`.
#[test]
fn a_same_package_name_is_certain_when_nothing_can_hide_it() {
    let doc = graph(
        &[
            LIB,
            (
                "p/Use.kt",
                r##"package p
import other.lib.taken
class K : B() {
    fun plain() { f() }
    fun member() { inherited() }
    fun lambda() { listOf(1).forEach { f() } }
}
class Open : other.lib.Base() {
    fun plain() { f() }
}
fun arity() { over(1, 2) }
fun imported() { taken() }
fun private_() { hidden() }
fun make() { W() }
fun parameter(f: () -> Unit) { f() }
"##,
            ),
        ],
        &[],
    );
    let es = edges(&doc);
    only(&es, "p.K.plain", "f", &["p.f high"]);
    only(&es, "p.K.lambda", "f", &["p.f high"]);
    // A member, inherited too, comes before the package.
    only(&es, "p.K.member", "inherited", &["p.B.inherited high"]);
    // The base outside the tree may declare `f`.
    only(&es, "p.Open.plain", "f", &["p.f medium"]);
    only(&es, "p.arity", "over", &["p.over high"]);
    only(&es, "p.make", "W", &["p.W high"]);
    // An import, a parameter and `private` take the name away.
    only(&es, "p.imported", "taken", &[]);
    only(&es, "p.parameter", "f", &[]);
    only(&es, "p.private_", "hidden", &[]);
}

/// A lambda's receiver is not shown: a member of the name somewhere in the
/// tree may be what it supplies.
#[test]
fn a_lambda_leaves_a_member_of_the_name_possible() {
    let doc = graph(
        &[
            (
                "p/Lib.kt",
                "package p\nfun item() {}\nclass Dsl { fun item() {} }\nfun build(b: Dsl.() -> Unit) {}\n",
            ),
            (
                "p/Use.kt",
                "package p\nfun a() { item() }\nfun b() { build { item() } }\n",
            ),
        ],
        &[],
    );
    let es = edges(&doc);
    only(&es, "p.a", "item", &["p.item high"]);
    only(&es, "p.b", "item", &["p.item medium"]);
}

/// An extension of the package is picked by the receiver's type, written,
/// inferred, a literal's or implicit; a member wins over it.
#[test]
fn a_same_package_extension_binds_on_a_typed_receiver() {
    let doc = graph(
        &[
            LIB,
            (
                "p/Use.kt",
                r##"package p
fun local() { val w = W(); w.ext() }
fun param(w: W) { w.ext() }
fun other(v: V) { v.ext() }
fun literal() { "a".shout() }
fun W.implicit() { named() }
fun W.shadow() { own() }
"##,
            ),
            (
                "q/Use.kt",
                "package q\nimport p.W\nfun unimported(w: W) { w.ext() }\n",
            ),
        ],
        &[],
    );
    let es = edges(&doc);
    only(&es, "p.local", "ext", &["p.ext high"]);
    only(&es, "p.param", "ext", &["p.ext high"]);
    only(&es, "p.other", "ext", &["p.V.ext high"]);
    only(&es, "p.literal", "shout", &["p.shout high"]);
    only(&es, "p.implicit", "named", &["p.named high"]);
    only(&es, "p.shadow", "own", &["p.W.own high"]);
    only(&es, "q.unimported", "ext", &[]);
}

/// Kotlin Multiplatform: a call names the `expect` declaration, whatever
/// number of platforms implement it.
#[test]
fn a_same_package_call_names_the_expect_declaration() {
    let doc = graph(
        &[
            (
                "common/P.kt",
                "package p\nexpect class Buf()\nexpect fun now(): Int\n",
            ),
            (
                "jvm/P.kt",
                "package p\nactual class Buf actual constructor()\nactual fun now(): Int = 1\n",
            ),
            (
                "js/P.kt",
                "package p\nactual class Buf actual constructor()\nactual fun now(): Int = 2\n",
            ),
            ("common/Use.kt", "package p\nfun a() { Buf(); now() }\n"),
        ],
        &[],
    );
    let files: Vec<_> = doc["edges"]
        .as_array()
        .unwrap()
        .iter()
        .map(|e| doc["callables"][e["dst"].as_str().unwrap()]["file"].clone())
        .collect();
    assert_eq!(files.len(), 2, "{doc:#}");
    assert_eq!(files[0], files[1]);
}
