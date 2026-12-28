//! Groovy receivers typed from declarations: results, properties, elements
//! of collections, `with` blocks and method pointers; what static imports and
//! nested classes lend; and the calls of field initializers.

use std::collections::BTreeMap;
use std::fs;

use assert_cmd::prelude::*;
use std::process::Command;
use tempfile::TempDir;

/// Every caller with what it calls, as `callee:line confidence`, `::`
/// written as `.`; the line is that of the callee.
fn calls(files: &[(&str, &str)]) -> BTreeMap<String, String> {
    let dir = TempDir::new().unwrap();
    for (name, body) in files {
        fs::write(dir.path().join(name), body).unwrap();
    }
    let out = Command::cargo_bin("cgg")
        .expect("cgg binary")
        .args(["-t", "json", "--no-entry-nodes"])
        .arg(dir.path())
        .assert()
        .success();
    let doc: serde_json::Value =
        serde_json::from_slice(&out.get_output().stdout).expect("json graph");
    let name = |id: &serde_json::Value| {
        let c = &doc["callables"][id.as_str().unwrap()];
        let qn = c["qualified_name"].as_str().unwrap().replace("::", ".");
        (qn, c["start_line"].as_u64().unwrap())
    };
    let mut out: BTreeMap<String, Vec<String>> = BTreeMap::new();
    for e in doc["edges"].as_array().unwrap() {
        let ((from, _), (to, line)) = (name(&e["src"]), name(&e["dst"]));
        let conf = e["confidence"].as_str().unwrap();
        out.entry(from)
            .or_default()
            .push(format!("{to}:{line} {conf}"));
    }
    let sorted = |(k, mut v): (String, Vec<String>)| {
        v.sort();
        v.dedup();
        (k, v.join(", "))
    };
    out.into_iter().map(sorted).collect()
}

/// `caller` calls exactly these.
#[track_caller]
fn has(calls: &BTreeMap<String, String>, caller: &str, want: &str) {
    let got = calls.get(caller).map_or("", String::as_str);
    assert_eq!(got, want, "{caller}");
}

#[test]
fn results_and_properties_type_a_receiver() {
    let c = calls(&[(
        "Svc.groovy",
        r#"package a
class Svc { static Svc of() { new Svc() }
 Svc self() { this }
 def run() { 1 } }
class Decoy { def run() { 2 }  def go() {} }
class U { Svc fld; Svc getProp() { fld }
 Svc make() { fld }
 def t1() { Svc.of().run() }
 def t2() { this.make().run() }
 def t3() { make().self().run() }
 def t4(U u) { u.fld.run() }
 def t5(U u) { u.prop.run() }
 def t6(U u) { def f = u?.fld; f?.run() }
 def t7(U u) { def f = u.fld; f = new Decoy(); f.run() }
 def t8(U u) { def f; f = u.fld; f.run() }
 def t9(U u) { (u.fld ?: new Svc()).run() }
 def t10(U u) { u.with { fld.run() } }
 def t11(Object o) { o.run() }
 def t12(o) { o.go() }
}
"#,
    )]);
    has(&c, "a.U.t1", "a.Svc.of:2 high, a.Svc.run:4 high");
    has(&c, "a.U.t10", "a.Svc.run:4 high");
    has(&c, "a.U.t12", "a.Decoy.go:5 medium");
    has(&c, "a.U.t2", "a.Svc.run:4 high, a.U.make:7 high");
    has(
        &c,
        "a.U.t3",
        "a.Svc.run:4 high, a.Svc.self:3 high, a.U.make:7 high",
    );
    has(&c, "a.U.t4", "a.Svc.run:4 high");
    has(&c, "a.U.t5", "a.Svc.run:4 high");
    has(&c, "a.U.t6", "a.Svc.run:4 high");
    has(&c, "a.U.t8", "a.Svc.run:4 high");
    has(&c, "a.U.t9", "a.Svc.run:4 high");
    has(&c, "a.U.getFld", "");
    has(&c, "a.U.getProp", "");
    has(&c, "a.U.make", "");
    has(&c, "a.U.setFld", "");
    has(&c, "a.U.t11", "");
    has(&c, "a.U.t7", "a.Decoy.run:5 high");
}

#[test]
fn elements_of_collections() {
    let c = calls(&[(
        "A.groovy",
        r#"package a
class Item { def run() { 1 }  Item next() { this }  String name }
class Decoy { def run() { 2 } }
class U { List<Item> list; Map<String, Item> m; Item[] arr
 def e1() { list.each { it.run() } }
 def e2() { for (x in list) x.run() }
 def e3() { list.collect { it.next() }.each { i -> i.run() } }
 def e4() { m.each { k, v -> v.run() } }
 def e5() { m.each { it.value.run() } }
 def e6() { m['a'].run() }
 def e7() { m.foo.run() }
 def e8() { list*.run() }
 def e9() { list[0].run() }
 def e10() { list.find { it.name == 'x' }.run() }
 def e11() { list.findAll { it.run() }.first().run() }
 def e12() { arr.each { it.run() } }
 def e13() { list.eachWithIndex { x, i -> x.run() } }
 def e14() { [new Item(), new Item()].each { it.run() } }
 def e15() { list.each { x -> [1,2].each { x.run(); it.run() } } }
 def e16(List raw) { raw.each { it.run() } }
 def e17() { for (Item x : list) x.run() }
 def e18() { list.sort { a, b -> a.run() <=> b.run() } }
 def e19() { list.groupBy { it.name }.each { k, v -> v.each { it.run() } } }
 def e20() { new Item().with { it.run(); run() } }
 def e21() { (1..3).each { it.run() } }
}
"#,
    )]);
    has(&c, "a.U.e1", "a.Item.run:2 high");
    has(&c, "a.U.e10", "a.Item.run:2 high");
    has(&c, "a.U.e11", "a.Item.run:2 high");
    has(&c, "a.U.e12", "a.Item.run:2 high");
    has(&c, "a.U.e13", "a.Item.run:2 high");
    has(&c, "a.U.e14", "a.Item.run:2 high");
    has(&c, "a.U.e15", "a.Item.run:2 high");
    has(&c, "a.U.e17", "a.Item.run:2 high");
    has(&c, "a.U.e18", "a.Item.run:2 high");
    has(&c, "a.U.e19", "a.Item.run:2 high");
    has(&c, "a.U.e2", "a.Item.run:2 high");
    has(&c, "a.U.e20", "a.Item.run:2 high");
    has(&c, "a.U.e3", "a.Item.next:2 high, a.Item.run:2 high");
    has(&c, "a.U.e4", "a.Item.run:2 high");
    has(&c, "a.U.e5", "a.Item.run:2 high");
    has(&c, "a.U.e6", "a.Item.run:2 high");
    has(&c, "a.U.e7", "a.Item.run:2 high");
    has(&c, "a.U.e8", "a.Item.run:2 high");
    has(&c, "a.U.e9", "a.Item.run:2 high");
    has(&c, "a.U.e16", "");
    has(&c, "a.U.e21", "");
    has(&c, "a.U.getArr", "");
    has(&c, "a.U.getList", "");
    has(&c, "a.U.getM", "");
    has(&c, "a.U.setArr", "");
    has(&c, "a.U.setList", "");
    has(&c, "a.U.setM", "");
}

#[test]
fn with_and_tap_blocks() {
    let c = calls(&[(
        "A.groovy",
        r#"package a
class Item { def run() { 1 }; def two() { } }
class Decoy { def run() { 2 }; def three() {} }
class U { def run() { 3 }; def own() {}
 def w1(Item x) { x.with { run() } }
 def w2(Item x) { x.with { own() } }
 def w3(Item x) { x.tap { run(); two() } }
 def w4(Item x) { x.with { [1].each { run() } } }
 def w5(x) { x.with { run() } }
 def w6(Item x) { x.with { three() } }
 def w7(Item x) { x.with { def o = new Object() { def q() { run() } } } }
 def w8(Item x, Decoy d) { x.with { d.with { run(); two() } } }
}
"#,
    )]);
    has(&c, "a.U.q", "a.U.run:4 medium");
    has(&c, "a.U.w1", "a.Item.run:2 high");
    has(&c, "a.U.w2", "a.U.own:4 high");
    has(&c, "a.U.w3", "a.Item.run:2 high, a.Item.two:2 high");
    has(&c, "a.U.w4", "a.Item.run:2 high");
    has(&c, "a.U.w5", "a.U.run:4 medium");
    has(&c, "a.U.w6", "a.Decoy.three:3 medium");
    has(&c, "a.U.w8", "a.Decoy.run:3 high, a.Item.two:2 high");
    has(&c, "a.U.own", "");
    has(&c, "a.U.run", "");
    has(&c, "a.U.w7", "");
}

#[test]
fn method_pointers() {
    let c = calls(&[(
        "A.groovy",
        r#"package a
class U { def work(int a) { }; def work(int a, int b) {}
 def p1() { def g = this.&work; g(1) }
 def p2() { def g = this.&work; g.call(1, 2) }
 def p3(Other o) { def g = o.&go; g() }
 def p4() { def g = { go() }; g() }
 def p5() { def g = Other.&stat; [1].each { g(it) } }
 def p6() { def g = this.&work; g = null; g(1) }
}
class Other { def go() {}; static stat(x) {} }
class Third { def g() {}; def g(int a) {} }
"#,
    )]);
    has(&c, "a.U.p1", "a.U.work:2 high");
    has(&c, "a.U.p2", "a.U.work:2 high");
    has(&c, "a.U.p3", "a.Other.go:10 high");
    has(&c, "a.U.p4", "a.Other.go:10 medium");
    has(&c, "a.U.p5", "a.Other.stat:10 high");
    has(&c, "a.U.p6", "a.U.work:2 high");
    has(&c, "a.U.work", "");
}

#[test]
fn a_static_star_import_brings_static_members() {
    let c = calls(&[
        (
            "A.groovy",
            r#"package a
import static b.B.*
class A { def f() { inst(); stat(); both(); both(1) } }
"#,
        ),
        (
            "B.groovy",
            r#"package b
class B { def inst() { }; static def stat() { }; def both() {}; static both(int x) {} }
"#,
        ),
    ]);
    has(&c, "a.A.f", "b.B.both:2 high, b.B.stat:2 high");
}

#[test]
fn a_nested_class_lends_its_outer_nothing() {
    let c = calls(&[
        (
            "J.groovy",
            r#"package a
class Join extends Plan { def exec() { metrics() } 
 static class Manager { def metrics() { } } }
class Lone { def exec() { only() } 
 static class Manager { def only() { } } }
class Lone2 { def exec() { [1].each { only2() } } 
 static class Manager { def only2() { } } }
"#,
        ),
        (
            "P.groovy",
            r#"package a
class Plan { def metrics() { } }
"#,
        ),
    ]);
    has(&c, "a.Join.exec", "a.Plan.metrics:2 high");
    has(&c, "a.Lone2.exec", "a.Lone2.Manager.only2:7 medium");
    has(&c, "a.Lone.exec", "");
}

#[test]
fn a_value_from_outside_the_tree_reaches_nothing_in_it() {
    let c = calls(&[(
        "A.groovy",
        r#"package a
import ext.lib.Node
import ext.lib.Base
class Using { def zorp() { 1 }; def kin() {} }
class Mine extends Base { def kid() { } }
class U { Node nf
 def o1(Node n) { n.parent().zorp() }
 def o2(Node n) { n.zorp() }
 def o3(Node n) { n.lookup('x').zorp() }
 def o4(Node n) { n.prop.zorp() }
 def o5(Node n) { n.parent().kid() }
 def o6() { nf.parent().zorp() }
 def o7(List<Node> ns) { ns.each { it.zorp() } }
 def o8(Node n) { n.get().zorp() }
 def o9() { 'abc'.trim().zorp() }
 def o10() { Node.make().zorp() }
 def o11(Unk n) { n.parent().zorp() }
}
"#,
    )]);
    has(&c, "a.U.o11", "a.Using.zorp:4 medium");
    has(&c, "a.U.o3", "a.Using.zorp:4 medium");
    has(&c, "a.U.o4", "a.Using.zorp:4 medium");
    has(&c, "a.U.o5", "a.Mine.kid:5 medium");
    has(&c, "a.U.o8", "a.Using.zorp:4 medium");
    has(&c, "a.U.getNf", "");
    has(&c, "a.U.o1", "");
    has(&c, "a.U.o10", "");
    has(&c, "a.U.o2", "");
    has(&c, "a.U.o6", "");
    has(&c, "a.U.o7", "");
    has(&c, "a.U.o9", "");
    has(&c, "a.U.setNf", "");
}

#[test]
fn field_initializers_are_callers() {
    let c = calls(&[(
        "A.groovy",
        r#"package a
class Svc { static Svc make() { new Svc() }; def go() {}; def act() {} }
class A {
  Svc s = Svc.make()
  static Svc st = Svc.make()
  def plain = 3
  def list = { args -> s.go() }
  @Lazy Svc z = new Svc()
  def m() { s.act() }
  def later = helper()
  def helper() { 1 }
  static class In { def q = Svc.make() }
  def after = Svc.make()
}
interface I { Svc K = Svc.make() }
trait T { Svc w = Svc.make() }
enum E { X(1), Y(2); Svc e = Svc.make(); E(int a) {} }
def x = Svc.make()
"#,
    )]);
    has(&c, "a.A.<clinit>", "a.Svc.make:2 high");
    has(
        &c,
        "a.A.<instance-init>",
        "a.A.helper:11 high, a.Svc.go:2 high, a.Svc.make:2 high",
    );
    has(&c, "a.A.In.<instance-init>", "a.Svc.make:2 high");
    has(&c, "a.A.m", "a.Svc.act:2 high");
    has(&c, "a.E.<instance-init>", "a.Svc.make:2 high");
    has(&c, "a.I.<clinit>", "a.Svc.make:2 high");
    has(&c, "a.T.<instance-init>", "a.Svc.make:2 high");
    has(&c, "a.A.getAfter", "");
    has(&c, "a.A.getLater", "");
    has(&c, "a.A.getList", "");
    has(&c, "a.A.getPlain", "");
    has(&c, "a.A.getS", "");
    has(&c, "a.A.getZ", "");
    has(&c, "a.A.helper", "");
    has(&c, "a.A.setAfter", "");
    has(&c, "a.A.setLater", "");
    has(&c, "a.A.setList", "");
    has(&c, "a.A.setPlain", "");
    has(&c, "a.A.setS", "");
    has(&c, "a.A.setZ", "");
}

#[test]
fn categories_and_extensions_of_an_outside_value() {
    let c = calls(&[(
        "A.groovy",
        r#"package a
import ext.lib.Node
class Cat { static shout(String s) { }; static nod(Node n) {} }
@Category(Node) class Cat2 { def cnod() { } }
class Mix { def mixed() {} }
class U {
 def e1() { use(Cat) { 'a'.trim().shout() } }
 def e2(Node n) { use(Cat) { n.parent().nod() } }
 def e3(Node n) { use(Cat2) { n.parent().cnod() } }
 def e4(Node n) { Node.mixin(Mix); n.parent().mixed() }
}
"#,
    )]);
    has(&c, "a.U.e2", "a.Cat.nod:3 medium");
    has(&c, "a.U.e3", "a.Cat2.cnod:4 medium");
    has(&c, "a.U.e4", "a.Mix.mixed:5 medium");
    has(&c, "a.U.e1", "");
}

#[test]
fn overloads_by_argument_types() {
    let c = calls(&[(
        "A.groovy",
        r#"package a
class Shape {}
class Circle extends Shape {}
class O { def f(Shape s) {}
 def f(Circle s) {}
 def f(String s) {}
 def g(int a, String b = 'x') {}
 def h(Object... xs) {}
 def k(Closure c) {}
 def k(String c) {}
 def m(Map a, String b) {}
 O me() { this } }
class U { O o
 def a(Shape s) { o.me().f(s) }
 def b(Circle s) { o.me().f(s) }
 def c() { o.me().f("a${1}") }
 def d() { o.me().g(1); o.me().g(1, 'a') }
 def e() { o.me().h(); o.me().h(1, 2) }
 def f1() { o.me().k { 1 }; o.me().k('a') }
 def g1() { o.me().m('b', x: 1) }
 def h1(x) { o.me().f(x) }
}
"#,
    )]);
    has(
        &c,
        "a.U.a",
        "a.O.f:4 medium, a.O.f:5 medium, a.O.me:12 high",
    );
    has(&c, "a.U.b", "a.O.f:5 high, a.O.me:12 high");
    has(&c, "a.U.c", "a.O.f:6 high, a.O.me:12 high");
    has(&c, "a.U.d", "a.O.g:7 high, a.O.me:12 high");
    has(&c, "a.U.e", "a.O.h:8 high, a.O.me:12 high");
    has(&c, "a.U.f1", "a.O.k:10 high, a.O.k:9 high, a.O.me:12 high");
    has(&c, "a.U.g1", "a.O.m:11 high, a.O.me:12 high");
    has(
        &c,
        "a.U.h1",
        "a.O.f:4 medium, a.O.f:5 medium, a.O.f:6 medium, a.O.me:12 high",
    );
    has(&c, "a.U.getO", "");
    has(&c, "a.U.setO", "");
}

#[test]
fn an_accessor_is_on_the_line_of_its_property() {
    let c = calls(&[(
        "A.groovy",
        r#"package a
class S { static S mk() { new S() } }
class U {
  int zero

  S one = S.mk()
  int two

  S three = S.mk()
  def go() { getOne(); getTwo(); getThree(); getZero() }
}
"#,
    )]);
    has(&c, "a.U.<instance-init>", "a.S.mk:2 high");
    has(
        &c,
        "a.U.go",
        "a.U.getOne:6 high, a.U.getThree:9 high, a.U.getTwo:7 high, a.U.getZero:4 high",
    );
    has(&c, "a.U.getOne", "");
    has(&c, "a.U.getThree", "");
    has(&c, "a.U.getTwo", "");
    has(&c, "a.U.getZero", "");
    has(&c, "a.U.setOne", "");
    has(&c, "a.U.setThree", "");
    has(&c, "a.U.setTwo", "");
    has(&c, "a.U.setZero", "");
}

#[test]
fn a_local_without_a_type_has_that_of_the_value_it_holds() {
    let c = calls(&[(
        "A.groovy",
        r#"package a
class A { A me() { this }; def run() {} }
class B { def run() {} }
class U {
  static un() { }
  def straight() { def x = new A(); x = new B(); x.run() }
  def around() { def x = new A(); x.run(); x = new B(); x.run() }
  def later() { def x; x = new B(); x.run() }
  def viaVar() { var x = new A(); x = new B(); x.run() }
  def element(List<A> xs) { def x = xs[0]; x = new B(); x.run() }
  def same() { def x = new A(); x = new A(); x.run() }
  def toNull() { def x = new A(); x = null; x.run() }
  def fromNull(boolean c) { def x = null; if (c) x = new A(); x.run() }
  def chained() { def x = new A(); x = x.me(); x.run() }
  def written() { A x = new A(); x = un(); x.run() }
  def lent() { def x = new A(); x.with { run() }; x = new B(); x.with { run() } }
  def each() { def x = [new A()]; x = [new B()]; for (y in x) y.run() }
  def copied() { def x = new A(); def y = x; x = new B(); y.run() }
  def pointer() { def x = new A().&run; x = new B().&run; x() }
}
"#,
    )]);
    has(&c, "a.U.around", "a.A.run:2 high, a.B.run:3 high");
    has(&c, "a.U.chained", "a.A.me:2 high, a.A.run:2 high");
    has(&c, "a.U.copied", "a.A.run:2 high");
    has(&c, "a.U.each", "a.B.run:3 high");
    has(&c, "a.U.element", "a.B.run:3 high");
    has(&c, "a.U.fromNull", "a.A.run:2 high");
    has(&c, "a.U.later", "a.B.run:3 high");
    has(&c, "a.U.lent", "a.A.run:2 high, a.B.run:3 high");
    has(&c, "a.U.pointer", "a.B.run:3 high");
    has(&c, "a.U.same", "a.A.run:2 high");
    has(&c, "a.U.straight", "a.B.run:3 high");
    has(&c, "a.U.toNull", "a.A.run:2 high");
    has(&c, "a.U.viaVar", "a.B.run:3 high");
    has(&c, "a.U.written", "a.A.run:2 high, a.U.un:5 high");
    has(&c, "a.A.me", "");
    has(&c, "a.A.run", "");
    has(&c, "a.U.un", "");
}

#[test]
fn a_value_given_on_one_path_leaves_both_types() {
    let c = calls(&[(
        "A.groovy",
        r#"package a
class A { A me() { this }; def run() {} }
class B { def run() {} }
class U {
  static un() { }
  def inIf(boolean c) { def x = new A(); if (c) { x = new B() }; x.run() }
  def inElse(boolean c) { def x; if (c) { x = new A() } else { x = new B() }; x.run() }
  def bothSame(boolean c) { def x; if (c) { x = new A() } else { x = new A() }; x.run() }
  def inClosure() { def x = new A(); [1].each { x = new B() }; x.run() }
  def readInClosure() { def x = new A(); def k = { x.run() }; x = new B(); k() }
  def inLoop() { def x = new A(); while (true) { x.run(); x = new B() } }
  def inTry() { def x = new A(); try { x = new B() } finally { }; x.run() }
  def inArgument() { def x = new A(); un(x = new B()); x.run() }
  def unknown() { def x = new A(); x = un(); x.run() }
  def unknownInIf(boolean c) { def x = new A(); if (c) { x = un() }; x.run() }
  def plus() { def x = new A(); x += 1; x.run() }
  def many() { def x = new A(); def y; (x, y) = un(); x.run() }
}
"#,
    )]);
    has(&c, "a.U.bothSame", "a.A.run:2 high");
    has(&c, "a.U.inArgument", "a.A.run:2 medium, a.B.run:3 medium");
    has(&c, "a.U.inClosure", "a.A.run:2 medium, a.B.run:3 medium");
    has(&c, "a.U.inElse", "a.A.run:2 medium, a.B.run:3 medium");
    has(&c, "a.U.inIf", "a.A.run:2 medium, a.B.run:3 medium");
    has(&c, "a.U.inLoop", "a.A.run:2 medium, a.B.run:3 medium");
    has(&c, "a.U.inTry", "a.A.run:2 medium, a.B.run:3 medium");
    has(&c, "a.U.many", "a.A.run:2 medium, a.U.un:5 high");
    has(
        &c,
        "a.U.readInClosure",
        "a.A.run:2 medium, a.B.run:3 medium",
    );
    has(&c, "a.U.unknown", "a.U.un:5 high");
    has(&c, "a.U.unknownInIf", "a.A.run:2 medium, a.U.un:5 high");
    has(&c, "a.A.me", "");
    has(&c, "a.A.run", "");
    has(&c, "a.U.plus", "");
    has(&c, "a.U.un", "");
}

#[test]
fn a_reassigned_local_keeps_a_type_all_its_values_have() {
    let c = calls(&[(
        "A.groovy",
        r#"package a
class N { N next; N nx() { this }; def run() {}; void m(a) {}; void m(a, b) {}; void o(a) {} }
class B { def run() {} }
class U {
  def follow(N s) { def n = s; while (n) { n.run(); n = n.next } }
  def called() { def n = new N(); while (n) { n = n.nx(); n.run() } }
  def head(N s) { def n = s; while ((n = n.nx()) != null) { n.run() } }
  def counted() { for (def n = new N(); n; n = n.nx()) { n.run() } }
  def swap() { def x = new N(); def y = new B(); while (x) { x.run(); def t = x; x = y; y = t } }
  def shadow() { def x = new N(); un { def y = 1; y = 2 }; x.run() }
  def caught() { try { un() } catch (e) { e = new B(); e.run() } }
  def spread(xs) { N s = new N(); s.m(*xs); s.o(*xs) }
}
"#,
    )]);
    has(&c, "a.U.called", "a.N.nx:2 high, a.N.run:2 high");
    has(&c, "a.U.caught", "a.B.run:3 high");
    has(&c, "a.U.counted", "a.N.nx:2 high, a.N.run:2 high");
    has(&c, "a.U.follow", "a.N.run:2 high");
    has(&c, "a.U.head", "a.N.nx:2 high, a.N.run:2 high");
    has(&c, "a.U.shadow", "a.N.run:2 high");
    has(&c, "a.U.spread", "a.N.m:2 medium, a.N.o:2 high");
    has(&c, "a.U.swap", "a.N.run:2 medium");
}

#[test]
fn a_reassigned_local_leaves_that_of_another_method() {
    let c = calls(&[(
        "A.groovy",
        r#"package a
class A { def run() {} }
class B { def run() {} }
class C { def run() {} }
class U {
  static un() { }
  def typed() { def x = new C(); x.run() }
  def given() { def x = Lib.find(1); x = un(); x }
  def read() { def x = Lib.find(2); x.run() }
}
"#,
    )]);
    has(&c, "a.U.given", "a.U.un:6 high");
    has(&c, "a.U.read", "a.C.run:4 medium");
    has(&c, "a.U.typed", "a.C.run:4 high");
    has(&c, "a.A.run", "");
    has(&c, "a.U.un", "");
}
