//! A bare call of a field that holds a function (C#, Dart, Swift, Groovy,
//! Scala, C++) reaches no function of the name declared further out, a call
//! on a receiver no top-level function (Dart, Swift, Kotlin `this`), and a
//! Kotlin built-in type no class of its name in a package the file does not
//! open.

use assert_cmd::Command;
use std::collections::BTreeSet;
use std::fs;
use tempfile::TempDir;

/// Every edge between the files' callables, `caller -> callee confidence`.
fn edges(files: &[(&str, &str)]) -> BTreeSet<String> {
    let dir = TempDir::new().unwrap();
    for (name, body) in files {
        fs::write(dir.path().join(name), body).unwrap();
    }
    let out = Command::cargo_bin("cgg")
        .unwrap()
        .arg(dir.path())
        .args(["-q", "-t", "json", "--no-entry-nodes"])
        .output()
        .unwrap();
    assert!(out.status.success());
    let doc: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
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
            let (src, dst) = (name(&e["src"]), name(&e["dst"]));
            format!("{src} -> {dst} {}", e["confidence"].as_str().unwrap())
        })
        .collect()
}

fn assert_edges(files: &[(&str, &str)], want: &[&str]) {
    let want: BTreeSet<String> = want.iter().map(|s| s.to_string()).collect();
    assert_eq!(edges(files), want);
}

#[test]
fn a_csharp_delegate_member_is_what_a_bare_call_runs() {
    assert_edges(
        &[(
            "a.cs",
            "using System; using D = System.Action;
delegate void Named(int a);
class O {
  static void Hook() {} static int Go() => 1; static void Pc() {} static void Ev() {}
  static void Nm(int a) {} static void Al() {} static void Inh() {} static void Rec() {}
  class Base { protected Action Inh; }
  class A(Action Pc) : Base {
    Action Hook; Func<int> Go { get; } event Custom Ev; Named? Nm; D Al;
    void R1() { Hook(); this.Hook(); Hook?.Invoke(); Hook.Invoke(); }
    void R2() { Go(); Pc(); Ev(1); Nm(1); Al(); Inh(); }
    class In { void R3() { Hook(); } }
  }
  record R(Action Rec) { void R4() { Rec(); } }
}",
        )],
        &[],
    );
}

#[test]
fn a_csharp_member_that_is_no_delegate_is_passed_over() {
    assert_edges(
        &[(
            "a.cs",
            "using System;
class Thing {} class Action<T> {}
class O {
  static void Num() {} static void Arr() {} static void Th() {} static void Un() {}
  static void Prv() {} static void Exp() {} static void Own() {}
  interface I { System.Action Exp { get; } }
  class Base { Func<int> Prv; }
  class A : Base, I {
    int Num; Func<int>[] Arr; Thing Th; Lib.Outside Un; Func<int> I.Exp { get; }
    void R() { Num(); Arr(); Th(); Un(); Prv(); }
    void L() { void Own() {} Own(); }
  }
  class M { static void Own() {} void R() { Own(); } }
}",
        )],
        &[
            "O.A.R -> O.Num high",
            "O.A.R -> O.Arr high",
            "O.A.R -> O.Th high",
            "O.A.R -> O.Un high",
            "O.A.R -> O.Prv high",
            "O.A.L -> O.A.Own high",
            "O.M.R -> O.M.Own high",
        ],
    );
}

#[test]
fn a_csharp_member_of_another_part_or_a_base_of_two_names_counts() {
    assert_edges(
        &[
            (
                "a.cs",
                "using static Lib.Util; using L;
namespace App {
  partial class P { void R() { Go(); Other(); } }
  class U : Base { void R() { Far(); } }
  class V : M.Base { void R() { Far(); } }
}",
            ),
            (
                "b.cs",
                "namespace App { partial class P { System.Action Go; } }
namespace L { class Base { protected System.Action Far; } }
namespace M { class Base { } }
namespace Lib { static class Util {
  public static void Go() {} public static void Other() {} public static void Far() {}
} }",
            ),
        ],
        &[
            "App.P.R -> Lib.Util.Other high",
            "App.V.R -> Lib.Util.Far high",
        ],
    );
}

#[test]
fn a_dart_field_of_the_class_is_nearer_than_the_librarys_functions() {
    let b = "void imported() {}";
    assert_edges(
        &[
            ("b.dart", b),
            (
                "a.dart",
                "import 'b.dart';
typedef Cb = void Function();
void hook() {} void td() {} void ini() {} void st() {} void inh() {} void plain() {}
class Base { final Cb inh; Base(this.inh); }
class A extends Base {
  final void Function() hook; Cb? td; final ini = () => 1; static Cb st = plain;
  final Cb imported;
  A(this.hook, this.imported, super.inh);
  void r1() { hook(); this.hook(); td!(); ini(); imported(); }
  static void r2() { st(); }
  void r3() { inh(); plain(); }
  void r4() { this.inh(); }
  void r5() { void hook() {} hook(); }
}
enum E { a; final Cb hook = plain; void e() { hook(); } }
mixin M { late Cb hook; void m() { hook(); } }
extension X on A { static Cb td = plain; void x() { td(); } }
extension type T(Cb hook) { void t() { hook(); } }",
            ),
        ],
        &[
            // A library's function comes before what the class inherits.
            "A::r3 -> inh high",
            "A::r3 -> plain high",
            "A::r5 -> A::hook high",
        ],
    );
}

#[test]
fn a_dart_getter_that_overrides_the_field_is_still_reached() {
    assert_edges(
        &[(
            "a.dart",
            "abstract class A { void Function() get hook; void r() { this.hook(); } }
class B extends A { @override void Function() get hook => () {}; }
abstract class C { void Function() get hook; void r() { hook(); } }",
        )],
        &["A::r -> B::hook medium"],
    );
}

#[test]
fn a_swift_property_is_what_a_bare_call_runs() {
    assert_edges(
        &[
            (
                "a.swift",
                "func act() {}
func al() {}
func comp() {}
func inh() {}
func plain() {}
func prot() {}
func tup() {}
func priv() {}
typealias Cb = () -> Void
class A: Base {
  var act: () -> Void = {}
  lazy var al: Cb = {}
  var comp: () -> Void { return {} }
  let (tup, other): (Cb, Int)
  func r1() { act(); self.act(); al(); comp(); inh(); tup() }
  func r2() { plain(); priv() }
  func r3() { func act() {}; act() }
}
struct S: P { func r() { prot() } }
",
            ),
            (
                "b.swift",
                "extension A { func r4() { act() } }
class Base { var inh: () -> Void = {}
  private var priv: () -> Void = {} }
protocol P { var prot: () -> Void { get } }
",
            ),
        ],
        &[
            "A.r2 -> plain high",
            "A.r2 -> priv high",
            "A.r3 -> A.act high",
        ],
    );
}

#[test]
fn a_swift_method_beside_the_property_is_an_overload_of_it() {
    assert_edges(
        &[(
            "a.swift",
            "func act() {}
class Base { func act(_ x: Int) {} }
class A: Base { var act: () -> Void = {}
  func r() { act(1) } }
",
        )],
        &["A.r -> Base.act high"],
    );
}

#[test]
fn a_groovy_property_comes_after_methods_and_static_imports() {
    assert_edges(
        &[
            (
                "a.groovy",
                "package q
import static q.U.lent
class A extends Base {
  Closure hook; def un; Closure both; Closure lent; private static final Closure fin = { }
  def r1() { hook(); un(); this.hook(); fin() }
  def r2() { both() }
  def r3() { lent() }
}
class B { static hook() { }
  static un() { } 
  static fin() { }
  static inh() { } }
class C extends Base { def r4() { inh() } }
",
            ),
            (
                "b.groovy",
                "package q
class U { static lent() { } }
class Base { Closure inh
  def both() { } }
",
            ),
        ],
        &["q.A.r2 -> q.Base.both high", "q.A.r3 -> q.U.lent high"],
    );
}

#[test]
fn a_groovy_closures_delegate_is_asked_before_the_property() {
    let got = edges(&[(
        "a.groovy",
        "class Spec { def module(String s) { } }
class T { def module
  def r(b) { b.build { module('a') } } }
",
    )]);
    assert!(got.contains("T.r -> Spec.module medium"), "{got:?}");
}

#[test]
fn a_kotlin_built_in_type_is_no_class_of_a_package_not_opened() {
    let q = "package q
class Result { fun ok() {}
  companion object { fun make() {} } }
class Pair { fun swap() {} }
class Regex { fun scan() {} }
class Mine { fun go() {} }
fun own(r: Result) { r.ok() }
";
    assert_edges(
        &[
            ("q.kt", q),
            (
                "r.kt",
                "package r
fun a(r: Result<Int>, x: Regex) { r.ok(); x.scan() }
fun b() { val p = Pair(1, 2); p.swap(); Result.make() }
class H(val res: Result<Int>) { fun c() { res.ok() } }
",
            ),
            (
                "s.kt",
                "package s
import q.Result
import q.Regex as Rx
fun a(r: Result, x: Rx) { r.ok(); x.scan(); Result.make() }
",
            ),
            (
                "t.kt",
                "package t
import q.*
fun a(r: Result, p: Pair) { r.ok(); p.swap() }
",
            ),
            (
                "u.kt",
                "package u
class Outer { class Result { fun ok() {} }
  fun a(r: Result) { r.ok() } }
",
            ),
        ],
        &[
            "q.own -> q.Result.ok high",
            "s.a -> q.Result.ok high",
            "s.a -> q.Regex.scan high",
            "s.a -> q.Result.make high",
            "t.a -> q.Result.ok high",
            "t.a -> q.Pair.swap high",
            "u.Outer.a -> u.Outer.Result.ok high",
        ],
    );
}

#[test]
fn a_cpp_data_member_is_what_a_bare_call_runs() {
    let held = "#include <functional>
void hook() {} void far() {}
struct Base { std::function<void()> hook; };
struct A { void (*hook)(int), (*far)(int); void m() { hook(1); far(1); this->hook(1); }
  void out(); struct In { void in() { hook(1); } }; };
void A::out() { hook(1); [&] { hook(1); }(); }
struct B : Base { void m() { hook(); } };
template <class T> struct TB { T hook; void m() { hook(); } };
template <class T> struct D : TB<T> { void m() { this->hook(); } };
struct U { union { void (*hook)(); int x; }; void m() { hook(); } };
";
    for file in ["a.cpp", "a.mm"] {
        assert_edges(&[(file, held)], &[]);
    }
}

#[test]
fn a_cpp_call_that_is_not_the_data_members_keeps_its_function() {
    assert_edges(
        &[(
            "a.cpp",
            "#include <functional>
void hook() {}
namespace far { void hook() {} }
struct A { std::function<void()> hook; void q() { ::hook(); }
  void u() { using far::hook; hook(); } };
template <class T> struct TB { std::function<void()> hook; };
template <class T> struct D : TB<T> { void m() { hook(); } };
struct Out : Unknown { void m() { hook(); } };
struct Other { void m() { hook(); } };
void plain(A& a) { hook(); }
",
        )],
        &[
            "A::q -> hook high",
            "A::u -> far::hook high",
            "D::m -> hook high",
            "Out::m -> hook high",
            "Other::m -> hook high",
            "plain -> hook high",
        ],
    );
}

#[test]
fn a_scala_value_is_what_a_bare_call_runs() {
    assert_edges(
        &[(
            "a.scala",
            "package p
object Top {
  def go(): Unit = {}
  trait TV { val go: () => Unit }
  trait Mid extends TV
  class A { val go = () => () ; def r() = go() ; class In { def i() = go() } }
  class B(go: () => Unit) { def r() = go() }
  class C extends Mid { def r() = go() }
  class PV(val go: () => Unit)
  class D extends PV(null) { def r() = go() }
  class E { self: TV => def r() = go() }
  object F { lazy val go = () => () ; def r() = go() }
  trait Conc { def go: () => Unit = null }
  class G(override val go: () => Unit) extends Conc { def r() = go() }
}
",
        )],
        &[],
    );
}

#[test]
fn a_scala_call_out_of_the_values_reach_keeps_its_method() {
    assert_edges(
        &[(
            "a.scala",
            "package p
object Top {
  def go(): Unit = {}
  class PB(go: () => Unit)
  class A extends PB(null) { def r() = go() }
  class Q { private val go = () => () }
  class B extends Q { def r() = go() }
  class C { def r() = go() }
  object C { val go = () => () }
  class D { val go = () => () ; def r() = { import Top.go ; go() } }
  class E extends Lib { def r() = go() }
  class F { def go(): Unit = {} ; def r() = go() }
  trait Has { val go: () => Unit }
  def g() = new Has(go()) { val go = () => () }
  trait Many { def go[A](a: A): Unit = {} }
  class H(go: Seq[Int]) extends Many { def r() = go(1) ; def s() = go.size }
  trait Decl { def name: String ; def go: Int }
  object Decl { val other = 1 }
  class I(val name: String, val go: Int) extends Decl { def r = name + go }
}
",
        )],
        &[
            "Top::A::r -> Top::go high",
            "Top::B::r -> Top::go high",
            "Top::C::r -> Top::go high",
            "Top::D::r -> Top::go high",
            "Top::E::r -> Top::go high",
            "Top::F::r -> Top::F::go high",
            "Top::H::r -> Top::Many::go high",
            "Top::I::r -> Top::Decl::go high",
            "Top::I::r -> Top::Decl::name high",
            "Top::g -> Top::go high",
        ],
    );
}

#[test]
fn a_kotlin_call_on_this_reaches_no_top_level_function() {
    assert_edges(
        &[(
            "a.kt",
            "fun hook() {}
class A { val hook: () -> Unit = {}
  fun r() { this.hook() }
  fun l() { \"\".apply { this@A.hook() } }
}
class E { fun m() { this.ee(); this.hook(); this.own() } ; fun own() {} ; fun b() { hook() } }
fun E.ee() {}
",
        )],
        &["E.m -> ee medium", "E.m -> E.own high", "E.b -> hook high"],
    );
}

#[test]
fn a_receiver_reaches_no_top_level_dart_or_swift_function() {
    assert_edges(
        &[
            (
                "a.dart",
                "import 'b.dart' as b;
void onTap() {}
class S { dynamic w; void t() { w.onTap(); this.onTap(); w?.x.onTap(); }
  void bare() { onTap(); } void lib() { b.top(); } }
",
            ),
            ("b.dart", "void top() {}\n"),
            (
                "a.swift",
                "func onTap() {}
extension Int { func ex() {} }
class S2 { var w: Any
  func t() { w.onTap(); self.onTap(); foo.bar().onTap() }
  func bare() { onTap() }
  func ext(x: Int) { x.ex() } }
",
            ),
        ],
        &[
            "S::bare -> onTap high",
            "S::lib -> top high",
            "S2.bare -> onTap high",
            "S2.ext -> Int.ex high",
        ],
    );
}

/// The parser loses the type around an error, and its methods then read as
/// functions of the file's own level: calls on a receiver still reach them.
#[test]
fn a_method_whose_type_a_syntax_error_hides_is_still_reached() {
    let got = edges(&[
        (
            "a.swift",
            "actor Store: Base {
  func load() { self.refresh() }
  func refresh() async throws {
    do {
    } catch E.a, E.b {
  ) async throws {
    }
      }
    }
    if !done {
      let t = make(
  }
}
",
        ),
        ("b.swift", "func use() { let s = make(); s.refresh() }\n"),
    ]);
    let want = ["load -> refresh high", "use -> refresh medium"];
    assert_eq!(got.iter().map(String::as_str).collect::<Vec<_>>(), want);
}

#[test]
fn a_scala_value_leads_to_the_declaration_of_another_file_it_implements() {
    assert_edges(
        &[
            (
                "t.scala",
                "package p
trait Has[T] { def client: T ; def full: Int = 1 }
object Has { def make = 1 }
",
            ),
            (
                "c.scala",
                "package p
class C(val client: Int, override val full: Int) extends Base with Has[Int] {
  def r() = client + full
}
",
            ),
        ],
        &["C::r -> Has::client high"],
    );
}

/// `Mid` is one of two types, so what the class inherits is not known.
#[test]
fn a_scala_value_past_a_base_of_several_types_keeps_the_declaration() {
    assert_edges(
        &[
            ("t.scala", "package t\ntrait Tree { def children: Int }\n"),
            (
                "m.scala",
                "package m\nimport t.Tree\ntrait Mid extends Tree\n",
            ),
            ("n.scala", "package n\ntrait Mid\n"),
            (
                "c.scala",
                "package c
import m._
class C(val children: Int) extends Mid { def r() = children }
",
            ),
        ],
        &["C::r -> Tree::children high"],
    );
}

#[test]
fn a_scala_method_with_an_empty_list_is_an_overload_of_the_value() {
    assert_edges(
        &[(
            "c.scala",
            "class B { def cols() = 1 ; def fun(): Int = 1 }
class C(cols: Int, fun: Int => Int) extends B {
  def r() = cols()
  def s() = fun(1) + cols
}
",
        )],
        &["C::r -> B::cols high"],
    );
}
