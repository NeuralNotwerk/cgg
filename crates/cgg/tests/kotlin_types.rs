//! Kotlin receivers and arguments typed across files
//! (`cgg_resolve::kotlin_types`): inferred and outside values, lambdas with
//! a receiver, unnamed operands, overloads, imports, supers and companions.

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

const TYPES: (&str, &str) = (
    "p/Types.kt",
    r##"package p
class Door { fun open() {} ; fun shut() {} }
class Gate { val inner = Door() ; fun open() {} ; fun self() = this }
class Yard { val gate: Gate = Gate() ; fun make() = Gate() }
fun mkGate() = Gate()
"##,
);

/// A value is what its declaration says, across files and calls; one from
/// outside the tree reaches no function of the tree by name.
#[test]
fn an_inferred_value_reaches_its_own_method_and_an_outside_one_none() {
    let doc = graph(
        &[
            TYPES,
            (
                "q/Use.kt",
                r##"package q
import ext.lib.connect
import java.net.URL
import p.Yard
import p.mkGate
class H { val g = mkGate() ; fun prop() { g.open() } }
fun chain(y: Yard) { y.gate.open() }
fun call(y: Yard) { y.make().self().open() }
fun local() { val g = mkGate(); g.open() }
fun inner() { mkGate().inner.open() }
fun outside() { val c = connect(); c.open() }
fun outsideArg(y: Yard) { val c = connect(y); c.open() }
fun outsidePart(u: URL) { val c = u.openConnection(); c.open() }
fun narrowed() { val c = connect(); if (c is p.Gate) c.open() }
"##,
            ),
        ],
        &[],
    );
    let es = edges(&doc);
    for caller in ["q.H.prop", "q.chain", "q.call", "q.local"] {
        only(&es, caller, "open", &["p.Gate.open high"]);
    }
    only(&es, "q.inner", "open", &["p.Door.open high"]);
    only(&es, "q.outside", "open", &[]);
    only(&es, "q.outsidePart", "open", &[]);
    // It may hand back what it was given, or be checked for a class of the
    // tree: a guess either way.
    let guess = ["p.Door.open medium", "p.Gate.open medium"];
    only(&es, "q.outsideArg", "open", &guess);
    only(&es, "q.narrowed", "open", &guess);
}

/// `T.() -> R` gives the lambda's bare calls to `T`: its members, then the
/// extensions on it, before the enclosing class's.
#[test]
fn a_bare_call_in_a_lambda_is_on_the_lambdas_receiver() {
    let doc = graph(
        &[
            (
                "p/Dsl.kt",
                r##"package p
class Deps { fun api(x: Any) {} }
fun Deps.project(s: String) {}
class Project {
  fun project(s: String) {}
  fun dependencies(block: Deps.() -> Unit) {}
  fun each(block: (Deps) -> Unit) {}
}
class W { fun api(x: Any) {}
  fun z(p: Project) { p.dependencies { api(project(":x")) } }
  fun y(p: Project) { p.each { api(1) } }
  fun w(d: Deps) { d.apply { api(1) } }
}
"##,
            ),
            (
                "p/Out.kt",
                r##"package p
import android.view.View
fun View.fade() {}
class Scr { fun fade() {}
  fun on(v: View) { with(v) { fade() } }
}
"##,
            ),
        ],
        &[],
    );
    let es = edges(&doc);
    only(&es, "p.W.z", "api", &["p.Deps.api high"]);
    only(&es, "p.W.z", "project", &["p.project high"]);
    only(&es, "p.W.y", "api", &["p.W.api high"]);
    only(&es, "p.W.w", "api", &["p.Deps.api high"]);
    only(&es, "p.Scr.on", "fade", &["p.fade high"]);
}

/// A Java member taking a Groovy `Closure` cannot take the lambda, so the
/// extension's `T.() -> R` gives its receiver.
#[test]
fn a_groovy_closure_member_does_not_hide_the_lambdas_receiver() {
    let doc = graph(
        &[
            (
                "api/Project.java",
                "package api;\nimport groovy.lang.Closure;\npublic interface Project {\n  \
                 Project project(String path);\n  void dependencies(Closure c);\n}\n",
            ),
            (
                "api/Handler.java",
                "package api;\npublic interface Handler { String project(String path); }\n",
            ),
            (
                "dsl/Dsl.kt",
                "package dsl\nimport api.*\nopen class Scope(val d: Handler) : Handler by d\n\
                 fun Project.dependencies(c: Scope.() -> Unit) = Scope(TODO()).c()\n",
            ),
            (
                "u/U.kt",
                "package u\nimport api.Project\nimport dsl.*\nfun Project.go() {\n  \
                 dependencies { \"a\"(project(\":x\")) }\n}\n",
            ),
        ],
        &[],
    );
    let es = edges(&doc);
    only(&es, "u.go", "project", &["api.Handler.project high"]);
}

const NESTED: &str = r##"package p
abstract class TC {
  open inner class Iterator(val i: Int) {
    fun adv(): Iterator = Iterator(i + 1)
    fun raw(x: Int) = 1
  }
  class Entry { fun raw(x: Int) = 2 }
}
class LT : TC() { fun ret(): Iterator = Iterator(2) }
"##;

/// `x.Name(…)` constructs an inner class of `x`'s type or of its bases,
/// also when Kotlin has a `Name` of its own.
#[test]
fn an_inner_class_constructed_through_a_value_is_the_values() {
    let doc = graph(
        &[
            ("p/A.kt", NESTED),
            (
                "q/B.kt",
                r##"package q
import p.TC
import p.LT
fun a(t: TC) { val i = t.Iterator(0); i.raw(1) }
fun b(t: TC) { var i = t.Iterator(0); i = i.adv() }
fun c(l: LT) { val z = l.Iterator(1); z.raw(3) }
class H(val tc: LT) {
  fun d() { val z = tc.Iterator(0); z.raw(1) }
  fun e() { val z = this.tc.Iterator(0); z.raw(1) }
}
fun f(l: LT) { l.ret().raw(1) }
fun h(t: TC) { t.Iterator(0).raw(1) }
fun TC.g() { val z = Iterator(1); z.raw(1) }
"##,
            ),
        ],
        &[],
    );
    let es = edges(&doc);
    for f in ["q.a", "q.c", "q.H.d", "q.H.e", "q.f", "q.g", "q.h"] {
        only(&es, f, "raw", &["p.TC.Iterator.raw high"]);
    }
    only(&es, "q.b", "adv", &["p.TC.Iterator.adv high"]);
    only(&es, "q.c", "Iterator", &["p.TC.Iterator high"]);
}

/// Importing a class does not bring in what it nests: `Iterator` is still
/// Kotlin's own, and `java.io.File` a path.
#[test]
fn an_imported_class_does_not_open_its_nested_ones() {
    let doc = graph(
        &[
            ("p/A.kt", NESTED),
            (
                "q/B.kt",
                r##"package q
import p.TC
class P { fun ints(): Iterator<Int> = TODO() }
fun a(x: P) { x.ints().raw(1) }
fun b(x: P) { val z = x.ints(); z.raw(1) }
fun c() { val z = java.io.File("x"); z.raw(1) }
fun e() = runTest { Entry().apply { own(1) } }
class Entry { fun own(x: Int) {} }
"##,
            ),
            (
                "q/C.kt",
                r##"package q
import p.TC.*
class S { fun its(): Iterator = TODO() }
fun d(x: S) { x.its().raw(1) }
"##,
            ),
        ],
        &[],
    );
    let es = edges(&doc);
    for f in ["q.a", "q.b", "q.c"] {
        only(&es, f, "raw", &[]);
    }
    only(&es, "q.d", "raw", &["p.TC.Iterator.raw high"]);
    only(&es, "q.e", "own", &["q.Entry.own high"]);
}

/// An operand with no name is typed by its expression, and `==` is
/// `equals`.
#[test]
fn an_operator_on_an_unnamed_operand_is_bound() {
    let doc = graph(
        &[(
            "p/V.kt",
            r##"package p
class V {
  operator fun plus(o: V) = V()
  operator fun get(i: Int) = this
  infix fun dot(o: V) = 1
  override fun equals(other: Any?) = true
}
class D(val a: Int)
class S { fun mk() = V() }
fun sum(s: S, c: V) = s.mk() + c
fun twice(c: V) = (c + c)[0] + c
fun infixed(s: S, c: V) = s.mk() dot c
fun same(a: V, s: S) = s.mk() == a
fun differ(a: V, b: V) = a != b
fun none(a: V?) = a == null
fun identical(a: V, b: V) = a === b
fun data(a: D, b: D) = a == b
fun numbers(a: Int, b: Int) = (a + b) == 3
"##,
        )],
        &[],
    );
    let es = edges(&doc);
    only(&es, "p.sum", "plus", &["p.V.plus high"]);
    only(&es, "p.twice", "plus", &["p.V.plus high"]);
    only(&es, "p.twice", "get", &["p.V.get high"]);
    only(&es, "p.infixed", "dot", &["p.V.dot high"]);
    only(&es, "p.same", "equals", &["p.V.equals high"]);
    only(&es, "p.differ", "equals", &["p.V.equals high"]);
    for caller in ["p.none", "p.identical", "p.data", "p.numbers"] {
        only(&es, caller, "equals", &[]);
        only(&es, caller, "plus", &[]);
    }
}

/// An extension takes a value of its own type or a subtype: not one the
/// JDK declares when it is on a type of the tree, or of another library.
#[test]
fn an_extension_takes_only_what_its_receiver_type_can_hold() {
    let doc = graph(
        &[
            (
                "p/Ext.kt",
                r##"package p
import android.view.View
interface Tmpl
class T1 : Tmpl
fun Tmpl.exists() = true
fun View.hide() {}
"##,
            ),
            (
                "p/Use.kt",
                r##"package p
import android.view.View
import java.io.File
fun file(f: File) { f.exists() }
fun built() { val g = File("x"); g.exists() }
fun tmpl(t: T1) { t.exists() }
fun view(v: View) { v.hide() }
"##,
            ),
            (
                "r/Use.kt",
                r##"package r
import java.io.File
import p.hide
fun file(f: File) { f.hide() }
"##,
            ),
        ],
        &[],
    );
    let es = edges(&doc);
    only(&es, "p.file", "exists", &[]);
    only(&es, "p.built", "exists", &[]);
    only(&es, "p.tmpl", "exists", &["p.exists high"]);
    only(&es, "p.view", "hide", &["p.hide high"]);
    only(&es, "r.file", "hide", &[]);
}

/// An import whose function cannot take the arguments gives way to the
/// package's, and a member wins over an imported extension.
#[test]
fn an_import_gives_way_to_a_fitting_function_and_to_a_member() {
    let doc = graph(
        &[
            (
                "a/A.kt",
                "package a\nfun deps(x: Int) {}\nfun J.deps(x: Int) {}\n",
            ),
            (
                "a/J.java",
                "package a;\npublic class J { public void deps(int x) {} }\n",
            ),
            ("b/Own.kt", "package b\nfun deps(x: Int, y: Int) {}\n"),
            (
                "b/Use.kt",
                r##"package b
import a.J
import a.deps
fun one() { deps(1) }
fun two() { deps(1, 2) }
fun member(j: J) { j.deps(3) }
"##,
            ),
        ],
        &[],
    );
    let es = edges(&doc);
    only(&es, "b.one", "deps", &["a.deps high"]);
    only(&es, "b.two", "deps", &["b.deps high"]);
    only(&es, "b.member", "deps", &["a.J.deps high"]);
}

/// A companion's or an object's function imported by name is that one,
/// whatever else has the name.
#[test]
fn an_imported_companion_or_object_member_is_certain() {
    let doc = graph(
        &[
            (
                "p/Sink.kt",
                r##"package p
class Sink(val n: Int) {
  fun sha() = 1
  companion object { fun sha(s: String) = Sink(1) ; fun of(vararg b: Int) = Sink(2) }
}
class Source { companion object { fun sha(s: String) = Source() } }
object Obj { fun run2(x: Int) {} }
class Named { companion object Make { fun it2() {} } }
fun Int.sha() {}
"##,
            ),
            (
                "q/Use.kt",
                r##"package q
import p.Named.Make.it2
import p.Obj.run2
import p.Sink.Companion.of
import p.Sink.Companion.sha
class T { fun a() { sha("x") ; of(1, 2, 3) ; run2(1) ; it2() } }
fun sha() {}
"##,
            ),
        ],
        &[],
    );
    let es = edges(&doc);
    only(&es, "q.T.a", "sha", &["p.Sink.sha high"]);
    only(&es, "q.T.a", "of", &["p.Sink.of high"]);
    only(&es, "q.T.a", "run2", &["p.Obj.run2 high"]);
    only(&es, "q.T.a", "it2", &["p.Named.it2 high"]);
}

/// A Java method's overloads are told apart as a Kotlin one's are.
#[test]
fn a_java_overload_is_picked_by_argument_type() {
    let doc = graph(
        &[
            (
                "p/Component.java",
                "package p;\nimport q.One;\nimport q.Two;\npublic interface Component {\n  \
                 void inject(One o);\n  void inject(Two o);\n  \
                 void inject(q.Three o);\n}\n",
            ),
            (
                "q/Use.kt",
                r##"package q
import p.Component
class App { fun component(): Component = make() }
class One { fun a(c: Any) { (c as App).component().inject(this) } }
class Two { fun a(c: Component) { c.inject(this) } }
class Three { fun a(app: App, x: Any) { app.component().inject(x) } }
"##,
            ),
        ],
        &[],
    );
    let into = |caller: &str| -> Vec<String> {
        let of = |id: &serde_json::Value| &doc["callables"][id.as_str().unwrap()];
        doc["edges"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|e| of(&e["src"])["qualified_name"] == caller)
            .filter(|e| of(&e["dst"])["simple_name"] == "inject")
            .map(|e| {
                format!(
                    "{} {}",
                    of(&e["dst"])["start_line"],
                    e["confidence"].as_str().unwrap()
                )
            })
            .collect()
    };
    assert_eq!(into("q.One.a"), ["5 high"]);
    assert_eq!(into("q.Two.a"), ["6 high"]);
    assert_eq!(into("q.Three.a").len(), 3);
}

/// An extension declared in a class's body is called on what it extends:
/// `dsl { }` is the class's own `invoke`.
#[test]
fn a_member_extension_is_no_member_of_its_class() {
    let doc = graph(
        &[
            (
                "p/Dsl.kt",
                r##"package p
class Dsl {
  operator fun String.invoke(o: Any) {}
  operator fun invoke(f: Dsl.() -> Unit) {}
}
fun mk() = Dsl()
"##,
            ),
            (
                "q/Use.kt",
                r##"package q
import p.mk
class T { fun a() { val dsl = mk() ; dsl { } } }
"##,
            ),
        ],
        &[],
    );
    let es = edges(&doc);
    only(&es, "q.T.a", "invoke", &["p.Dsl.invoke high"]);
}

/// A member that cannot take the call leaves it to an extension, and a
/// member extension leaves it to the class's own method.
#[test]
fn a_member_and_an_extension_of_one_name_are_told_apart() {
    let doc = graph(
        &[
            (
                "p/Stats.kt",
                r##"package p
class Up
class Stats {
  val up = Up()
  fun update(all: String) {}
  fun line(): String = ""
  private fun Up.update(id: Long) {}
}
class Holder { val stats: Stats = Stats() }
"##,
            ),
            (
                "q/Use.kt",
                r##"package q
import p.Holder
import p.Stats
fun Stats.line(n: Long): String = ""
fun a(s: Stats) { s.update("x") }
fun b(h: Holder, n: Long) { h.stats.line(n) }
fun c(h: Holder) { h.stats.line() }
"##,
            ),
        ],
        &[],
    );
    let es: Vec<(String, u64)> = doc["edges"]
        .as_array()
        .unwrap()
        .iter()
        .map(|e| {
            let of = |k: &str| &doc["callables"][e[k].as_str().unwrap()];
            (
                format!("{} {}", of("src")["simple_name"], of("dst")["simple_name"]),
                of("dst")["start_line"].as_u64().unwrap(),
            )
        })
        .filter(|(n, _)| !n.contains("tats") && !n.contains("Up"))
        .collect();
    let to = |n: &str| -> Vec<u64> {
        es.iter().filter(|(e, _)| e == n).map(|(_, l)| *l).collect()
    };
    assert_eq!(to("\"a\" \"update\""), [5]);
    assert_eq!(to("\"b\" \"line\""), [4]);
    assert_eq!(to("\"c\" \"line\""), [6]);
}

/// `= apply { }` hands back the instance, so a builder's chain is typed to
/// its end; a class with a copy per platform is read by the site's own.
#[test]
fn builder_chains_and_platform_copies_are_typed() {
    let doc = graph(
        &[
            (
                "p/H.kt",
                r##"package p
class H internal constructor(b: Builder) {
  class Builder(internal var client: Boolean) {
    internal var n = 1
    fun socket(n: Int) = apply { this.n = n }
    fun build(): H = H(this)
  }
}
"##,
            ),
            (
                "q/Use.kt",
                r##"package q
import p.H
fun a() { val h = H
  .Builder(client = true)
  .socket(1)
  .build() }
"##,
            ),
            ("c/S.kt", "package s\nexpect class S\n"),
            (
                "jvm/S.kt",
                "package s\nimport java.util.zip.Inflater\n\
                 actual class S(val z: Inflater) { fun r() { z.end() } }\n",
            ),
            (
                "nat/S.kt",
                "package s\nactual class S(val z: Z) { fun r2() { z.p.end() } }\n\
                 class Z { val p: P = P() }\nclass P { fun end() {} }\n",
            ),
        ],
        &[],
    );
    let es = edges(&doc);
    only(&es, "q.a", "socket", &["p.H.Builder.socket high"]);
    only(&es, "q.a", "build", &["p.H.Builder.build high"]);
    only(&es, "s.S.r2", "end", &["s.P.end high"]);
    only(&es, "s.S.r", "end", &[]);
}

/// An `object`'s properties are the object's, whether or not it runs code
/// of its own when first used (`Obj.<clinit>`): a receiver in it and
/// outside it, and a value of a function type hiding an outer function.
#[test]
fn an_objects_properties_are_values_of_the_object() {
    let doc = graph(
        &[
            TYPES,
            (
                "q/Use.kt",
                r##"package q
import p.Gate
import p.Yard
object Runs {
  val gate = Gate()
  private val door by lazy { Yard().make().inner }
  val hook: () -> Unit = {}
  init { gate.open() ; door.shut() }
  fun a() { gate.open() ; door.shut() }
  fun b() { hook() }
}
object Idle { val plain: Gate? = null ; fun c() { plain?.open() } }
class T {
  object In { val hook: () -> Unit = {} }
  fun d() { Runs.gate.open() ; Idle.plain!!.open() }
  fun e() { hook() }
}
"##,
            ),
            ("q/Hook.kt", "package q\nfun hook() {}\n"),
        ],
        &[],
    );
    let es = edges(&doc);
    for caller in ["q.Runs.<clinit>", "q.Runs.a", "q.Idle.c", "q.T.d"] {
        only(&es, caller, "open", &["p.Gate.open high"]);
    }
    only(&es, "q.Runs.<clinit>", "shut", &["p.Door.shut high"]);
    only(&es, "q.Runs.a", "shut", &["p.Door.shut high"]);
    only(&es, "q.Runs.b", "hook", &[]);
    only(&es, "q.T.e", "hook", &["q.hook high"]);
}

/// `super.f()` walks the class's own bases by path.
#[test]
fn super_reaches_an_inherited_method_through_an_import() {
    let doc = graph(
        &[
            (
                "a/Base.kt",
                r##"package a
open class Base { open fun start() {} }
open class Mid : Base()
interface I { fun start() }
"##,
            ),
            (
                "c/Base.kt",
                "package c\nopen class Mid { open fun start() {} }\n",
            ),
            (
                "b/Leaf.kt",
                r##"package b
import a.I
import a.Mid
class Leaf : Mid() { override fun start() { super.start() } }
class Two : Mid(), I { fun k() { super.start() } }
"##,
            ),
        ],
        &[],
    );
    let es = edges(&doc);
    only(&es, "b.Leaf.start", "start", &["a.Base.start high"]);
    let two: Vec<_> = es.iter().filter(|e| e.starts_with("b.Two.k -> ")).collect();
    assert!(two.iter().all(|e| !e.ends_with("high")), "{two:?}");
}

/// A named companion's members are its class's, by any path to it, and a
/// nested class that is not `inner` sees them.
#[test]
fn a_named_companion_is_a_path_to_its_class() {
    let doc = graph(
        &[
            (
                "p/Outer.kt",
                r##"package p
class Outer { companion object Named { fun m() {} } }
"##,
            ),
            (
                "q/Use.kt",
                r##"package q
import p.Outer
import p.Outer.Named
fun path() { Outer.Named.m() }
fun name() { Named.m() }
fun short() { Outer.m() }
class Other { fun m() {} }
"##,
            ),
            (
                "p/Nest.kt",
                r##"package p
open class Base { companion object { fun k() {} } ; fun i() {} }
class Host : Base() {
  class Nest { fun a() { k() } ; fun b() { i() } }
}
"##,
            ),
        ],
        &[],
    );
    let es = edges(&doc);
    for caller in ["q.path", "q.name", "q.short"] {
        only(&es, caller, "m", &["p.Outer.m high"]);
    }
    only(&es, "p.Host.Nest.a", "k", &["p.Base.k high"]);
}

/// Positional arguments pick among overloads by their types; one of an
/// unknown type rules out nothing.
#[test]
fn positional_arguments_pick_the_overload() {
    let doc = graph(
        &[(
            "p/Over.kt",
            r##"package p
class Handler
class Sub1
fun f(x: Int) {}
fun f(h: () -> Unit) {}
fun g(x: Long) {}
fun g(s: String) {}
fun u(x: Int) {}
fun u(s: String) {}
class K { fun on(n: Int) {} ; fun on(h: Handler) {} }
fun lit() { f(1) }
fun named() { val handler = { }; f(handler) }
fun long() { g(1) }
fun member(k: K, h: Handler) { k.on(h) }
fun unknown(x: Any) { u(mystery()) }
"##,
        )],
        &[],
    );
    // Overloads share a name: tell them by where they are declared.
    let line = |caller: &str| -> Vec<(u64, String)> {
        let c = &doc["callables"];
        let mut out: Vec<(u64, String)> = doc["edges"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|e| c[e["src"].as_str().unwrap()]["qualified_name"] == caller)
            .map(|e| {
                (
                    c[e["dst"].as_str().unwrap()]["start_line"]
                        .as_u64()
                        .unwrap(),
                    e["confidence"].as_str().unwrap().to_string(),
                )
            })
            .collect();
        out.sort();
        out
    };
    let high = |n: u64| vec![(n, "high".to_string())];
    assert_eq!(line("p.lit"), high(4));
    assert_eq!(line("p.named"), high(5));
    assert_eq!(line("p.long"), high(6));
    assert_eq!(line("p.member"), high(10));
    let medium = |n: u64| (n, "medium".to_string());
    assert_eq!(line("p.unknown"), vec![medium(8), medium(9)]);
}

/// No code can construct an interface, an annotation or an enum.
#[test]
fn a_kotlin_type_without_a_constructor_is_no_dead_constructor() {
    let doc = graph_dead(&[(
        "p/M.kt",
        r##"package p
interface Port { fun go() }
annotation class Mark
enum class Colour { RED }
class Unused
fun main() {}
"##,
    )]);
    assert!(doc.contains("p.Unused"), "{doc}");
    for t in ["p.Port\"", "p.Mark", "p.Colour"] {
        assert!(!doc.contains(t), "{t}: {doc}");
    }
}

/// The names `--dead-code` reports, as JSON strings.
fn graph_dead(files: &[(&str, &str)]) -> String {
    let doc = graph(
        files,
        &["--dead-code", "--dead-code-format", "json", "--no-graph"],
    );
    let mut out = String::new();
    for f in doc["findings"].as_array().expect("findings") {
        out.push_str(&f["qualified_name"].to_string());
        out.push('\n');
    }
    out
}

/// A bare call sees the members of the classes around it and what they
/// inherit, not those of a class nested in one.
#[test]
fn a_bare_call_reaches_no_member_of_a_nested_class() {
    let doc = graph(
        &[
            (
                "a/Join.kt",
                r##"package a
class Join(val a: Int) : Plan() {
  val first = own()
  init { shared() }
  fun exec() = metrics()
  fun lost() = only()
  fun own() = 1
  class Manager { fun metrics() = 2 ; fun only() = 3 ; fun up() = shared() }
  object Reg { fun only() = 4 }
  inner class In { fun out() = own() }
  companion object { fun shared() = 5 }
}
"##,
            ),
            (
                "a/Plan.kt",
                "package a\nopen class Plan { fun metrics() = 1 }\n",
            ),
        ],
        &[],
    );
    let es = edges(&doc);
    only(&es, "a.Join.exec", "metrics", &["a.Plan.metrics high"]);
    only(&es, "a.Join.lost", "only", &[]);
    only(&es, "a.Join", "own", &["a.Join.own high"]);
    only(&es, "a.Join", "shared", &["a.Join.shared high"]);
    only(&es, "a.Join.Manager.up", "shared", &["a.Join.shared high"]);
    only(&es, "a.Join.In.out", "own", &["a.Join.own high"]);
}

/// A property of a function type is what a bare call of its name calls,
/// before a function declared further out; a method of the class, a
/// property of another type and one out of scope hide nothing.
#[test]
fn a_property_of_a_function_type_hides_an_outer_function() {
    let doc = graph(
        &[(
            "c/A.kt",
            r##"package c
typealias Handler = suspend (Int) -> Unit
class A(val hook: () -> Unit) { fun run() { hook() } }
class B(hook: () -> Unit) { init { hook() } ; fun late() { hook() } }
class C { var hook: ((Int) -> Unit)? = null ; fun run() { hook(1) } }
class D(val hook: Handler) { suspend fun run() { launch { hook(1) } } }
open class E(val hook: () -> Unit)
class F : E({}) { fun run() { hook() } }
class G(val hook: () -> Unit) {
  inner class In { fun run() { hook() } }
  class Nested { fun run() { hook() } }
}
class H(val poke: () -> Unit) { fun poke() {} ; fun run() { poke() } }
class I(val hook: List<() -> Unit>) { fun run() { hook() } }
class J { fun run() { hook() } }
fun A.ext() { hook() }
fun hook() {}
"##,
        )],
        &[],
    );
    let es = edges(&doc);
    for caller in [
        "c.A.run",
        "c.B",
        "c.C.run",
        "c.D.run",
        "c.F.run",
        "c.G.In.run",
        "c.ext",
    ] {
        only(&es, caller, "hook", &[]);
    }
    for caller in ["c.G.Nested.run", "c.I.run", "c.B.late"] {
        only(&es, caller, "hook", &["c.hook high"]);
    }
    only(&es, "c.H.run", "poke", &["c.H.poke high"]);
    only(&es, "c.J.run", "hook", &["c.hook high"]);
}

/// A declared type is the class in scope of its name, or Kotlin's own when
/// none is: a class nested elsewhere is neither.
#[test]
fn a_built_in_type_is_no_nested_class_of_its_name() {
    let doc = graph(
        &[
            (
                "a/T.kt",
                r##"package a
class T {
  class Iterator { fun raw() {} }
  class Result { fun raw() {} }
  class Entry { fun raw() {} }
  fun own(i: Iterator, r: Result, e: Entry) { i.raw() ; r.raw() ; e.raw() }
}
class U { fun path(e: T.Entry) { e.raw() } }
open class V { class Result { fun raw() {} } }
class W : V() { fun inherited(r: Result) { r.raw() } }
"##,
            ),
            (
                "b/F.kt",
                r##"package b
fun i(x: Iterator<Int>) { x.raw() }
fun r(x: Result<Int>?) { x!!.raw() }
fun e(x: Map.Entry<Int, Int>) { x.raw() }
class P(val held: Iterator<Int>) { fun q() { held.raw() } }
"##,
            ),
            (
                "c/I.kt",
                r##"package c
import a.T.Result
import a.T.*
fun named(r: Result) { r.raw() }
fun star(i: Iterator) { i.raw() }
"##,
            ),
        ],
        &[],
    );
    let es = edges(&doc);
    only(
        &es,
        "a.T.own",
        "raw",
        &[
            "a.T.Entry.raw high",
            "a.T.Iterator.raw high",
            "a.T.Result.raw high",
        ],
    );
    only(&es, "a.U.path", "raw", &["a.T.Entry.raw high"]);
    only(&es, "a.W.inherited", "raw", &["a.V.Result.raw high"]);
    only(&es, "c.named", "raw", &["a.T.Result.raw high"]);
    only(&es, "c.star", "raw", &["a.T.Iterator.raw high"]);
    for caller in ["b.i", "b.r", "b.e", "b.P.q"] {
        only(&es, caller, "raw", &[]);
    }
}

/// `class Mid : Base()` and `object : Base() {}` call the constructor of
/// `Base`; an `object` in a class body is not the class's own call.
#[test]
fn a_superclass_written_with_arguments_is_constructed() {
    let files: &[(&str, &str)] = &[
        (
            "a/Base.kt",
            r##"package a
open class Base(val n: Int)
open class Anon<T>
open class Top
sealed class State { object Load : State() ; class Bad : State() }
interface Port
"##,
        ),
        (
            "b/Mid.kt",
            r##"package b
import a.Anon
import a.Port
import a.State
import a.Top
class Base : a.Base(size()), Port
fun size() = 1
fun main() { Base() ; State.Bad() ; object : Anon<Int>() {} }
object O : Top()
"##,
        ),
    ];
    let es = edges(&graph(files, &[]));
    only(&es, "b.Base", "Base", &["a.Base high"]);
    only(&es, "b.main", "Anon", &["a.Anon high"]);
    only(&es, "a.State.Bad", "State", &["a.State high"]);
    only(&es, "a.State", "State", &[]);
    let dead = graph_dead(files);
    for t in ["a.Base", "a.Anon", "a.Top", "a.State\""] {
        assert!(!dead.contains(t), "{t}: {dead}");
    }
}
