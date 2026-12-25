//! Everyday Groovy calls: bare names by scope, locals typed by closures,
//! loops and casts, static imports, extensions, `@Delegate` fields and
//! Jenkins shared-library steps.

use std::fs;
use std::path::Path;

use assert_cmd::prelude::*;
use std::process::Command;
use tempfile::TempDir;

/// The edges of `files`, one `caller:line -> callee:line confidence` each,
/// are `want` and no others.
#[track_caller]
fn edges(files: &[(&str, &str)], want: &[&str]) {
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
    let doc: serde_json::Value =
        serde_json::from_slice(&out.get_output().stdout).expect("json graph");
    let node = |id: &serde_json::Value| &doc["callables"][id.as_str().unwrap_or("")];
    let mut got: Vec<String> = doc["edges"]
        .as_array()
        .unwrap()
        .iter()
        .map(|e| {
            format!(
                "{}:{} -> {}:{} {}",
                node(&e["src"])["qualified_name"].as_str().unwrap_or(""),
                e["site_line"],
                node(&e["dst"])["qualified_name"].as_str().unwrap_or(""),
                node(&e["dst"])["start_line"],
                e["confidence"].as_str().unwrap_or("")
            )
        })
        .collect();
    got.sort();
    let mut want: Vec<String> = want.iter().map(|w| w.to_string()).collect();
    want.sort();
    assert_eq!(got, want);
}

/// The calling class's own member, or its base's, and never a namesake of a
/// class beside it. In a closure the delegate may answer instead.
#[test]
fn a_bare_call_is_the_calling_classs_member() {
    edges(
        &[
            (
                "a/A.groovy",
                "package a
class Base { def shared() { 1 } }
class Un {
  def shared() { 1 }
  def own() { 1 }
  static class In { def own() { 1 } }
}
class Kid extends Base {
  def go() { shared(); own() }
  def each() { [1].each { shared() } }
  def own() { 1 }
}
",
            ),
            (
                "b/B.groovy",
                "package b
import a.Base
class Far extends Base {
  def go() { shared(); own() }
}
",
            ),
        ],
        &[
            "a.Kid.each:10 -> a.Base.shared:2 medium",
            "a.Kid.go:9 -> a.Base.shared:2 high",
            "a.Kid.go:9 -> a.Kid.own:11 high",
            "b.Far.go:4 -> a.Base.shared:2 high",
        ],
    );
}

/// `super.m()` is the base's member, but in an anonymous class or a trait
/// another type may stand between.
#[test]
fn a_super_call_is_certain_in_a_class() {
    edges(
        &[(
            "a/A.groovy",
            "package a
class Base { def go() { 1 } }
class Kid extends Base { def go() { super.go() } }
trait T1 { def on() { 1 } }
trait T2 extends T1 { def on() { super.on() } }
",
        )],
        &[
            "a.Kid.go:3 -> a.Base.go:2 high",
            "a.T2.on:5 -> a.T1.on:4 medium",
        ],
    );
}

/// The types a closure's parameters, a loop, a `catch`, a multiple
/// assignment and a cast write.
#[test]
fn written_types_reach_their_variables() {
    edges(
        &[(
            "a/A.groovy",
            "package a
class Svc { def run() { 1 } }
class Other { def run() { 2 } }
class Bad extends Exception { def run() { 3 } }
class U {
  def m(o, list) {
    list.each { Svc s -> s.run() }
    for (Svc s in list) { s.run() }
    try { 1 } catch (Bad e) { e.run() }
    def (Svc a, Other b) = [1, 2]
    a.run()
    b.run()
    def c = o as Svc
    c.run()
    def d = (Other) o
    d.run()
  }
}
",
        )],
        &[
            "a.U.m:11 -> a.Svc.run:2 high",
            "a.U.m:12 -> a.Other.run:3 high",
            "a.U.m:14 -> a.Svc.run:2 high",
            "a.U.m:16 -> a.Other.run:3 high",
            "a.U.m:7 -> a.Svc.run:2 high",
            "a.U.m:8 -> a.Svc.run:2 high",
            "a.U.m:9 -> a.Bad.run:4 high",
        ],
    );
}

/// `import static b.B.dup` brings in `dup` alone, `import static Util.f`
/// names a class of the file's own package.
#[test]
fn a_static_import_brings_in_one_name() {
    edges(
        &[
            (
                "b/B.groovy",
                "package b
class B {
  static dup() { 1 }
  static other() { 2 }
  def inst() { 3 }
}
class B2 { static third() { 4 } }
",
            ),
            (
                "a/A.groovy",
                "package a
import static b.B.dup
import static Util.f
class A {
  def m() { dup(); f() }
  def n() { other(); inst(); third() }
}
",
            ),
            (
                "a/Util.groovy",
                "package a
class Util { static f() { 1 } }
",
            ),
        ],
        &["a.A.m:5 -> a.Util.f:2 high", "a.A.m:5 -> b.B.dup:3 high"],
    );
}

/// A static method on a `String` first parameter may extend a `String`
/// receiver; one on another type does not.
#[test]
fn an_extension_binds_a_receiver_of_its_type() {
    edges(
        &[
            (
                "a/Ext.groovy",
                "package a
class Ext {
  static shout(String self) { 1 }
  static twice(Integer self) { 1 }
}
",
            ),
            (
                "b/U.groovy",
                "package b
class U { def m(String s) { s.shout(); s.twice() } }
",
            ),
        ],
        &["b.U.m:2 -> a.Ext.shout:3 medium"],
    );
}

/// `Map.Entry` is the JDK's, whatever `Entry` the tree has.
#[test]
fn a_nested_jdk_type_is_no_class_of_the_tree() {
    edges(
        &[(
            "a/A.groovy",
            "package a
class Entry { def grab() { 1 } }
class U {
  def m(Map.Entry e) { e.grab() }
  def n(Entry e) { e.grab() }
}
",
        )],
        &["a.U.n:5 -> a.Entry.grab:2 high"],
    );
}

/// A step is `vars/<name>.groovy`'s `call`, of the caller's own library,
/// and a function of the script hides it.
#[test]
fn a_jenkins_step_is_its_scripts_call() {
    edges(
        &[
            (
                "one/vars/build.groovy",
                "def call(Map m) { helper(); notify() }
def helper() { 1 }
",
            ),
            (
                "one/vars/notify.groovy",
                "def call() { 1 }
",
            ),
            (
                "one/vars/quiet.groovy",
                "def call() { notify() }
def notify() { 1 }
",
            ),
            (
                "one/src/org/P.groovy",
                "package org
class P { def helper() { 2 } }
",
            ),
            (
                "two/vars/deploy.groovy",
                "def call() { build(); helper() }
",
            ),
            (
                "two/vars/other.groovy",
                "def call() { deploy() }
",
            ),
        ],
        &[
            "call:1 -> call:1 high",
            "call:1 -> call:1 high",
            "call:1 -> helper:2 high",
            "call:1 -> notify:2 high",
        ],
    );
}

/// The members of a `@Delegate` field and of a trait's `@SelfType` are the
/// class's too, its heirs' included.
#[test]
fn a_delegate_field_lends_its_members() {
    edges(
        &[(
            "a/A.groovy",
            "package a
class EngBase { def deep() { 1 } }
class Eng extends EngBase { def start(x) { 1 } }
class Rival {
  def start(x) { 1 }
  def deep() { 2 }
}
class Car {
  @Delegate private final Eng e = new Eng()
  def go() { start(1) }
}
@groovy.transform.SelfType(Eng) trait Tun { def t() { start(1) } }
class Fast extends Car { def z() { deep() } }
class U { def m(Car c) { c.start(1); c.nope() } }
",
        )],
        &[
            "a.Car.go:10 -> a.Eng.start:3 medium",
            "a.Fast.z:13 -> a.EngBase.deep:2 medium",
            "a.Tun.t:12 -> a.Eng.start:3 medium",
            "a.U.m:14 -> a.Eng.start:3 medium",
        ],
    );
}

/// Two traits of one name: the file's import tells which is implemented.
#[test]
fn an_inherited_member_is_the_imported_bases() {
    let fix = |p: &str| {
        format!(
            "package {p}
trait Fix {{ def cap() {{ 1 }} }}
"
        )
    };
    edges(
        &[
            ("w/F.groovy", &fix("w")),
            ("x/F.groovy", &fix("x")),
            (
                "z/T.groovy",
                "package z
import x.Fix
class T implements Fix { def m() { cap() } }
",
            ),
        ],
        &["z.T.m:3 -> x.Fix.cap:2 medium"],
    );
}

/// A field reaches a class through a base that declares no member.
#[test]
fn a_field_is_inherited_through_an_empty_class() {
    edges(
        &[(
            "a/A.groovy",
            "package a
class Svc { def run() { 1 } }
class Other { def run() { 1 } }
class Root { Svc s }
class Mid extends Root { }
class Leaf extends Mid { def go() { s.run() } }
",
        )],
        &["a.Leaf.go:6 -> a.Svc.run:2 high"],
    );
}
