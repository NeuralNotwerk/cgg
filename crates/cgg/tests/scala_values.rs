//! Types of Scala values that no declaration of theirs writes: what a
//! pattern takes apart, `type` aliases, copied chains of members, classes
//! that share a name, and values from outside the tree.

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
fn a_pattern_takes_a_value_apart() {
    let c = calls(&[(
        "A.scala",
        r#"package a
class Plan { def run(): Int = 1; def other(): Plan = this }
class Decoy { def run(): Int = 2; def other(): Int = 1 }
case class UpCast(child: Plan, n: Int)
case class Two(a: Plan, b: Decoy)
case class Gen[T](v: T)
sealed trait Ex
case class Leaf(p: Plan) extends Ex
class U {
  def p1(e: Any) = e match { case UpCast(c, _) => c.run() }
  def p2(t: (Plan, Decoy)) = t match { case (x, y) => x.run(); y.run() }
  def p3(e: Any) = e match { case Two(x, y) => x.run(); y.other() }
  def p4(o: Option[Plan]) = o match { case Some(x) => x.run(); case None => 0 }
  def p5(xs: List[(Plan, Int)]) = xs.map { case (q, i) => q.run() }
  def p6(e: Any) = e match { case Two(UpCast(z, _), d) => z.run(); d.run() }
  def p7(e: Any) = e match { case u @ UpCast(_, _) => u.child.run() }
  def p8(e: Gen[Plan]) = e match { case Gen(v) => v.run() }
  def p9() = { val (a, b) = pair(); a.run(); b.run() }
  def pair(): (Plan, Decoy) = (new Plan, new Decoy)
  def p10(e: Any) = e match { case Leaf(p) if p.run() > 1 => p.other().run() }
  def p11(xs: List[UpCast]) = for (UpCast(c, _) <- xs) yield c.run()
  def p12(xs: Seq[Plan]) = xs match { case Seq(h, _*) => h.run() }
  def p13(xs: List[Plan]) = xs match { case h :: t => h.run(); case Nil => 0 }
  def p14(u: UpCast) = { val UpCast(c, n) = u; c.run() }
  def p15(c: Decoy, e: Any) = e match { case UpCast(c, _) => c.run() }
}
"#,
    )]);
    has(&c, "U.p1", "Plan.run:2 high");
    has(&c, "U.p10", "Plan.other:2 high, Plan.run:2 high");
    has(&c, "U.p11", "Plan.run:2 high");
    has(&c, "U.p12", "Plan.run:2 high");
    has(&c, "U.p13", "Plan.run:2 high");
    has(&c, "U.p14", "Plan.run:2 high");
    has(&c, "U.p15", "Plan.run:2 high");
    has(&c, "U.p2", "Decoy.run:3 high, Plan.run:2 high");
    has(&c, "U.p3", "Decoy.other:3 high, Plan.run:2 high");
    has(&c, "U.p4", "Plan.run:2 high");
    has(&c, "U.p5", "Plan.run:2 high");
    has(&c, "U.p6", "Decoy.run:3 high, Plan.run:2 high");
    has(&c, "U.p7", "Plan.run:2 high");
    has(&c, "U.p8", "Decoy.run:3 medium, Plan.run:2 medium");
    has(
        &c,
        "U.p9",
        "Decoy.run:3 high, Plan.run:2 high, U.pair:19 high",
    );
    has(&c, "U.pair", "");
}

#[test]
fn a_case_class_of_another_file() {
    let c = calls(&[
        (
            "A.scala",
            r#"package a
class Plan { def run(): Int = 1 }
case class Up(c: Plan)
object Outer { case class In(p: Plan) }
"#,
        ),
        (
            "B.scala",
            r#"package b
class Plan { def run(): Int = 2 }
case class Up(c: Plan)
case class Lib(x: ext.lib.Plan)
case class View(p: Plan)
"#,
        ),
        (
            "C.scala",
            r#"package c
import a.Up
import b.Lib
class U {
  def s1(e: Any) = e match { case Up(c) => c.run() }
  def s2(e: Any) = e match { case Lib(c) => c.run() }
  def s3(e: Any) = e match { case a.Outer.In(c) => c.run() }
  def s4(e: Any) = e match { case b.View(c) => c.run() }
}
class Q { def s5(e: Any) = e match { case Up(c) => c.run() } }
"#,
        ),
        (
            "D.scala",
            r#"package d
import b._
class W { def s6(e: Any) = e match { case Up(c) => c.run() } }
"#,
        ),
    ]);
    has(&c, "Q.s5", "Plan.run:2 high");
    has(&c, "U.s1", "Plan.run:2 high");
    has(&c, "U.s2", "Plan.run:2 medium");
    has(&c, "U.s3", "Plan.run:2 high");
    has(&c, "U.s4", "Plan.run:2 high");
    has(&c, "W.s6", "Plan.run:2 medium");
}

#[test]
fn a_type_alias_is_the_class_it_names() {
    let c = calls(&[
        (
            "A.scala",
            r#"package a
class Dataset[T] { def run(): Int = 1; def next(): Dataset[T] = this; def first(): T = ??? }
class Row { def cols(): Int = 1 }
class Decoy { def run(): Int = 2; def cols(): Int = 2; def next(): Int = 1 }
object Types { type DataFrame = Dataset[Row] }
"#,
        ),
        (
            "B.scala",
            r#"package a
import Types.DataFrame
class U {
  def a1(d: DataFrame) = d.run()
  def a2(d: DataFrame) = d.next().run()
  def a3(d: DataFrame) = d.first().cols()
  def a4(d: Types.DataFrame) = d.run()
  def mk(): DataFrame = null
  def a5() = mk().next().run()
  type Loc = Decoy
  def a6(l: Loc) = l.run()
}
"#,
        ),
        (
            "C.scala",
            r#"package pk
class V { def b1(f: Frame) = f.run(); def b2(f: Frame) = f.next().run() }
"#,
        ),
        (
            "package.scala",
            r#"package object pk { type Frame = a.Dataset[a.Row] }
"#,
        ),
    ]);
    has(&c, "U.a1", "Dataset.run:2 high");
    has(&c, "U.a2", "Dataset.next:2 high, Dataset.run:2 high");
    has(
        &c,
        "U.a3",
        "Dataset.first:2 high, Decoy.cols:4 medium, Row.cols:3 medium",
    );
    has(&c, "U.a4", "Dataset.run:2 high");
    has(
        &c,
        "U.a5",
        "Dataset.next:2 high, Dataset.run:2 high, U.mk:8 high",
    );
    has(&c, "U.a6", "Decoy.run:4 high");
    has(&c, "V.b1", "Dataset.run:2 high");
    has(&c, "V.b2", "Dataset.next:2 high, Dataset.run:2 high");
    has(&c, "U.mk", "");
}

#[test]
fn an_alias_is_read_where_it_is_in_scope() {
    let c = calls(&[(
        "A.scala",
        r#"package a
import ext.lib.Outer
class Data { def run(): Int = 1 }
class Decoy { def run(): Int = 2 }
trait X { type Self = Data; def x1(s: Self) = s.run() }
trait Y { type Self = Decoy; def y1(s: Self) = s.run() }
trait Z { type Self; def z1(s: Self) = s.run() }
class XX extends X { def x2(s: Self) = s.run() }
object P { type Pair = (Data, Decoy); type Ext = Outer; type A2 = B2; type B2 = Data; type C1 = C2; type C2 = C1 }
class U { import P._
 def u1(p: Ext) = p.run(); def u2(p: A2) = p.run(); def u3(p: C1) = p.run(); def u4(p: Pair) = p._1.run() 
 def u5(p: Option[A2]) = p match { case Some(q) => q.run() } }
trait V[T] { type R = T; def v1(r: R) = r.run() }
object Ex { type D9 = Data; implicit class DOps(d: D9) { def dops(): Int = 1 } }
class W { import Ex._; def w1(d: Data) = d.dops(); def w2(d: D9) = d.dops() }
"#,
    )]);
    has(&c, "U.u2", "Data.run:3 high");
    has(&c, "U.u4", "Data.run:3 medium, Decoy.run:4 medium");
    has(&c, "U.u5", "Data.run:3 high");
    has(&c, "W.w1", "Ex.DOps.dops:14 medium");
    has(&c, "W.w2", "Ex.DOps.dops:14 medium");
    has(&c, "X.x1", "Data.run:3 high");
    has(&c, "Y.y1", "Decoy.run:4 high");
    has(&c, "U.u1", "");
    has(&c, "U.u3", "");
    has(&c, "V.v1", "");
}

#[test]
fn a_local_copied_from_a_chain() {
    let c = calls(&[(
        "A.scala",
        r#"package a
class Log { def write(): Int = 1 }
class Store { val log: Log = new Log; def mk(): Log = log; def self: Store = this }
class Decoy { def write(): Int = 2 }
class A { val store: Store = new Store }
class U(a: A) {
  def c1() = { val x = a.store.log; x.write() }
  def c2(b: A) = { val x = b.store.mk(); x.write() }
  def c3(b: A) = { val s = b.store; s.log.write() }
  def c4(b: A) = { val s = b.store.self; val l = s.log; l.write() }
  def c5(b: A) = { var x = b.store.log; x = null; x.write() }
  def c6(b: A) = { val x = new Decoy; { val x = b.store.log; x.write() } }
  def c7(b: A) = { lazy val x = b.store.log; x.write() }
}
"#,
    )]);
    has(&c, "A.A", "Store.Store:3 high");
    has(&c, "U.c1", "Log.write:2 high");
    has(&c, "U.c2", "Log.write:2 high, Store.mk:3 high");
    has(&c, "U.c3", "Log.write:2 high");
    has(&c, "U.c4", "Log.write:2 high, Store.self:3 high");
    has(&c, "U.c5", "Decoy.write:4 medium, Log.write:2 medium");
    has(&c, "U.c6", "Log.write:2 high");
    has(&c, "U.c7", "Log.write:2 high");
}

#[test]
fn a_copied_chain_is_read_where_it_is_written() {
    let c = calls(&[(
        "A.scala",
        r#"package a
class Log { def write(): Int = 1 }
class Decoy { def write(): Int = 2; def log: Decoy = this }
class Store { def log: Log = new Log }
class A { val store: Store = new Store }
object Glob { val store: Store = new Store }
class U {
  def d1(a: A) = { val x = a.store.log; val f = () => x.write(); f() }
  def d2(a: A) = { val x = a.store.log; def in() = x.write(); in() }
  def d3(a: A) = { val x = a.store; val a2 = new Decoy; List(1).foreach { a => x.log.write() } }
  def d4(a: A) = { val a1 = a.store; { val a = new Decoy; a1.log.write() } }
  def d5() = { val g = Glob.store; g.log.write() }
  def d6(a: A) = { val x = if (true) a.store else null; x.log.write() }
  def d7(a: A) = a match { case b => val s = b.store.log; s.write() }
  val fld = new A
  val st = fld.store
  def d8() = st.log.write()
  def d9() = { val x = x9.store.log; x.write() }
  def d10(a: A) = for { s <- List(a); l = s.store.log } yield l.write()
}
"#,
    )]);
    has(&c, "U.U", "A.A:5 high");
    has(&c, "U.d1", "Log.write:2 high, Store.log:4 high");
    has(&c, "U.d10", "Decoy.write:3 medium, Log.write:2 medium");
    has(&c, "U.d2", "Store.log:4 high, U.in:9 high");
    has(&c, "U.d3", "Log.write:2 high, Store.log:4 high");
    has(&c, "U.d4", "Log.write:2 high, Store.log:4 high");
    has(&c, "U.d5", "Log.write:2 high, Store.log:4 high");
    has(&c, "U.d6", "Decoy.write:3 medium, Log.write:2 medium");
    has(&c, "U.d7", "Log.write:2 high, Store.log:4 high");
    has(&c, "U.d8", "Decoy.write:3 medium, Log.write:2 medium");
    has(&c, "U.d9", "Decoy.write:3 medium, Log.write:2 medium");
    has(&c, "U.in", "Decoy.write:3 medium, Log.write:2 medium");
}

#[test]
fn classes_of_one_name_keep_their_own_bases() {
    let c = calls(&[
        (
            "A.scala",
            r#"package a
trait Base { def go(): Int = 1 }
class Impl extends Base
"#,
        ),
        (
            "B.scala",
            r#"package b
trait Base { def go(): Int = 2 }
class Impl extends Base
"#,
        ),
        (
            "C.scala",
            r#"package c
import a.Impl
class Holder { val i: Impl = new Impl; def mk(): Impl = i }
"#,
        ),
        (
            "D.scala",
            r#"package c
class U(a: Int) { def d1(h: Holder) = h.i.go(); def d2(h: Holder) = h.mk().go() 
  def d3(a: Int, h: Holder) = h.i.go(); def d4(a: String, i: a.Impl) = i.go() }
class U2 { def e1(h: Holder) = h.o.ot(); def e2(h: Holder) = h.mo().ot() }
"#,
        ),
    ]);
    has(&c, "U.d1", "Base.go:2 high");
    has(&c, "U.d2", "Base.go:2 high, Holder.mk:3 high");
    has(&c, "U.d3", "Base.go:2 medium");
    has(&c, "U.d4", "Base.go:2 high");
}

#[test]
fn nested_classes_of_one_name() {
    let c = calls(&[
        (
            "A.scala",
            r#"package a
object One { trait Op { def go(): Int = 1 }; case class Pr(op: Op); class Bld { def res(): Int = 1 }; def bld(): Bld = new Bld
  def r1(p: Pr) = p.op.go() }
object Two { trait Op { def go(): Int = 2 }; case class Pr(op: Op); class Bld { def res(): Int = 2 }; def bld(): Bld = new Bld }
"#,
        ),
        (
            "B.scala",
            r#"package b
import a.{One, Two}
class U { def r2(p: One.Pr) = p.op.go(); def r3() = { val b = Two.bld(); b.res() }; def r4(e: Any) = e match { case One.Pr(o) => o.go() } 
 def r5() = Two.bld().res() 
 def r6(o: One.Op) = o.go() }
"#,
        ),
    ]);
    has(&c, "One.r1", "One.Op.go:2 high");
    has(&c, "U.r2", "One.Op.go:2 medium, Two.Op.go:4 medium");
    has(&c, "U.r3", "Two.Bld.res:4 high, Two.bld:4 high");
    has(&c, "U.r4", "One.Op.go:2 high");
    has(&c, "U.r5", "Two.Bld.res:4 high, Two.bld:4 high");
    has(&c, "U.r6", "One.Op.go:2 high");
}

#[test]
fn a_parameterless_member_through_a_full_path() {
    let c = calls(&[
        (
            "A.scala",
            r#"package a.one
trait Ex { def dt: Int = 1 }
class Lit(x: Int) extends Ex { def own: Int = 1; def call(): Int = 1 }
object Lit { def apply(x: Int): Lit = new Lit(x) }
"#,
        ),
        (
            "B.scala",
            r#"package a.two
class Lit(x: Int) { def own: Int = 1; def dt: Int = 2 }
"#,
        ),
        (
            "C.scala",
            r#"package a.one
class U { def t1() = { val l = Lit(1); l.dt }; def t2() = { val l = Lit(1); l.own };  def t3() = { val l = Lit(1); l.call() } }
"#,
        ),
        (
            "D.scala",
            r#"package a.three
import a.one._
class V { def t4() = { val l = Lit(1); l.dt }; def t5() = { val l = Lit(1); l.own };  def t6(l: Lit) = { l.dt }; def t7(l: a.one.Lit) = l.dt }
"#,
        ),
    ]);
    has(&c, "Lit.apply", "Lit.Lit:3 high");
    has(&c, "U.t1", "Ex.dt:2 high, Lit.apply:4 high");
    has(&c, "U.t2", "Lit.apply:4 high, Lit.own:3 high");
    has(&c, "U.t3", "Lit.apply:4 high, Lit.call:3 high");
    has(&c, "V.t4", "Ex.dt:2 high, Lit.apply:4 high");
    has(&c, "V.t5", "Lit.apply:4 high, Lit.own:3 high");
    has(&c, "V.t6", "Ex.dt:2 high");
    has(&c, "V.t7", "Ex.dt:2 high");
}

#[test]
fn a_value_from_outside_the_tree_reaches_nothing_in_it() {
    let c = calls(&[(
        "A.scala",
        r#"package a
import ext.lib.{Node, Base}
class Using { def zorp(): Int = 1 }
class Mine extends Base { def kid(): Int = 1 }
class U(nf: Node) {
 def o1(n: Node) = n.parent().zorp()
 def o2(n: Node) = n.zorp()
 def o3(n: Node) = n.lookup("x").zorp()
 def o4(n: Node) = n.prop.zorp()
 def o5(n: Node) = n.parent().kid()
 def o6() = nf.parent().zorp()
 def o7(ns: List[Node]) = ns.foreach(_.zorp())
 def o8(ns: List[Node]) = ns.map(x => x.zorp())
 def o9() = "abc".trim().zorp()
 def o10() = Node.make().zorp()
 def o11(n: Unk) = n.parent().zorp()
 def o12(n: Node) = { val p = n.parent(); p.zorp() }
 def o13(n: Node) = n.parent().kid
 def o14(n: Node) = List(1).head.zorp()
 def o15(n: java.io.File) = n.getParentFile().zorp()
}
"#,
    )]);
    has(&c, "U.o11", "Using.zorp:3 medium");
    has(&c, "U.o15", "Using.zorp:3 medium");
    has(&c, "U.o3", "Using.zorp:3 medium");
    has(&c, "U.o5", "Mine.kid:4 medium");
    has(&c, "U.o8", "Using.zorp:3 medium");
    has(&c, "U.o1", "");
    has(&c, "U.o10", "");
    has(&c, "U.o12", "");
    has(&c, "U.o13", "");
    has(&c, "U.o14", "");
    has(&c, "U.o2", "");
    has(&c, "U.o4", "");
    has(&c, "U.o6", "");
    has(&c, "U.o7", "");
    has(&c, "U.o9", "");
}

#[test]
fn an_outside_value_that_may_be_the_trees() {
    let c = calls(&[
        (
            "A.scala",
            r#"package a
import ext.lib.{Node, Base, Box, Conf}
import ext.other.Thing
class Payload { def zorp(): Int = 1 }
class Impl extends Base { def kid(): Int = 1 }
class Ifc extends Thing { def oth(): Int = 1 }
class Plain extends Unknown9 { def unk(): Int = 1 }
class R extends Runnable { def rr(): Int = 1 }
class U {
 def o1(b: Box[Payload]) = b.first().zorp()
 def o2(b: Conf) = b.getValue().zorp()
 def o3(b: Node) = b.get().zorp()
 def o4(b: Node) = b.parent().kid()
 def o5(b: Node) = b.parent().oth()
 def o6(b: Node) = b.parent().unk()
 def o7(b: Node) = b.parent().rr()
 def o8(b: Node) = b.make[Payload]().zorp()
 def o9(b: Node) = { val Node = 1; b.parent().zorp() }
 def o10(b: Node) = b.parent().zorp
}
"#,
        ),
        (
            "B.scala",
            r#"package a
import ext.lib.{Publisher, Sub}
import ext.lib.Lifecycle
class FP[T](delegate: Publisher[T]) extends Publisher[T] { override def subscribe(s: Sub[T]): Unit = delegate.subscribe(s) }
class MP[T](delegate: Publisher[T]) extends Publisher[T] { override def subscribe(s: Sub[T]): Unit = { delegate.subscribe(new Sub[T] { def x() = 1 }) } }
abstract class BB { def upd(): Int = 1 }
class HH { def h(scope: Lifecycle.Will[BB]) = scope.backend.upd() 
 def h2(scope: Lifecycle.Wont) = scope.backend.upd() }
class NN { def q1[T](p: Publisher[T]) = p.subscribe(null)
 def q2[T](ps: Seq[Publisher[T]]) = for (p <- ps) p.subscribe(null)
 def q3[T](ps: Seq[Publisher[T]]) = ps.foreach { p => p.subscribe(null) } 
 def q4[T](ps: Seq[Publisher[T]]) = ps.foreach { case p => p.subscribe(null) } 
 def q5() = { val p: Publisher[Int] = null; p.subscribe(null) } }
"#,
        ),
    ]);
    has(&c, "FP.subscribe", "MP.subscribe:5 medium");
    has(&c, "HH.h", "BB.upd:6 medium");
    has(&c, "MP.subscribe", "FP.subscribe:4 medium");
    has(&c, "NN.q3", "FP.subscribe:4 medium, MP.subscribe:5 medium");
    has(&c, "U.o1", "Payload.zorp:4 medium");
    has(&c, "U.o2", "Payload.zorp:4 medium");
    has(&c, "U.o3", "Payload.zorp:4 medium");
    has(&c, "U.o4", "Impl.kid:5 medium");
    has(&c, "U.o6", "Plain.unk:7 medium");
    has(&c, "U.o8", "Payload.zorp:4 medium");
    has(&c, "HH.h2", "");
    has(&c, "NN.q1", "");
    has(&c, "NN.q2", "");
    has(&c, "NN.q4", "");
    has(&c, "NN.q5", "");
    has(&c, "U.o10", "");
    has(&c, "U.o5", "");
    has(&c, "U.o7", "");
    has(&c, "U.o9", "");
}

#[test]
fn extensions_of_an_outside_value() {
    let c = calls(&[
        (
            "A.scala",
            r#"package a
import ext.lib.Node
object Imp { implicit class RichNode(n: Node) { def shout(): Int = 1 }
 implicit def conv(n: Node): Conv = new Conv
 class Conv { def viaConv(): Int = 1 } }
trait Syn { implicit class AnyOps[A](a: A) { def ops(): Int = 1 } }
class Ops2 { def ops2(): Int = 1 }
trait Syn2 { implicit def toOps2[A](a: A): Ops2 = new Ops2 }
"#,
        ),
        (
            "B.scala",
            r#"package a
import ext.lib.Node
import Imp._
class U extends Syn with Syn2 { def e1(n: Node) = n.shout(); def e2(n: Node) = n.parent().shout()
 def e3(n: Node) = n.parent().viaConv(); def e4(n: Node) = n.parent().ops(); def e5(n: Node) = n.parent().ops2() }
"#,
        ),
    ]);
    has(&c, "U.e2", "Imp.RichNode.shout:3 medium");
    has(&c, "U.e3", "Imp.Conv.viaConv:5 medium");
    has(&c, "U.e4", "Syn.AnyOps.ops:6 medium");
    has(&c, "U.e5", "Ops2.ops2:7 medium");
    has(&c, "U.e1", "");
}

#[test]
fn a_pattern_whose_parts_are_not_declared_says_nothing() {
    let c = calls(&[(
        "A.scala",
        r#"package a
class Plan { def run(): Int = 1 }
class Decoy { def run(): Int = 2 }
case class Up(c: Plan)
class Hand(val h: Plan)
object Hand { def unapply(h: Hand): Option[Decoy] = None }
case class Own(c: Plan)
object Own { def unapply(x: String): Option[Decoy] = None }
case class Many(xs: Plan*)
case class Fn(f: () => Plan, g: Option[Plan])
case class Named(p: Plan = new Plan, q: Decoy)
class U {
  def n1(e: Any) = e match { case Hand(d) => d.run() }
  def n2(e: Any) = e match { case Own(d) => d.run() }
  def n3(e: Any) = e match { case Many(d) => d.run() }
  def n4(e: Any) = e match { case Fn(f, g) => g.run() }
  def n5(e: Any) = e match { case Up(c) => val d = new Decoy; { val c = d; c.run() } }
  def n6(e: Any) = e match { case Named(p, q) => q.run() }
  def n7[T](t: (T, Plan)) = t match { case (a, b) => b.run() }
  def n8(t: (Plan, Decoy)) = { val t = other(); t match { case (a, b) => a.run() } }
  def other() = (new Decoy, new Decoy)
  def n9(m: Map[String, Plan]) = m.foreach { case (k, v) => v.run() }
  def n10(m: Map[Decoy, Plan]) = for ((k, v) <- m) { k.run(); v.run() }
  def n11(e: Either[Plan, Decoy]) = e match { case Left(l) => l.run(); case Right(r) => r.run() }
  def n12(e: Any) = e match { case Up(c) => List(1).map(c => c.run()) }
  def n13(e: Any) = e match { case x: Plan => x.run(); case x: Decoy => x.run() }
  def n14(xs: List[Plan]) = xs.map { case p if p.run() > 0 => p.run() }
  def n15(e: Any) = e match { case Up(Plan2) => 1; case Up(c) | Up(c) => c.run() }
  def n16(xs: List[(Plan, Decoy)]) = xs.map(_._1).map { case (a, b) => a.run() }
  def n17(xs: Option[(Plan, Decoy)]) = xs match { case Some((a, b)) => a.run(); b.run() }
  def n18(a: Plan, b: Decoy) = (a, b) match { case (x, y) => x.run(); y.run() }
  def n19(a: Plan, b: Decoy) = (b, a) match { case (a, b) => a.run() }
}
class U2 {
  def m1(t: (Plan, Int)) = { val (t, u) = other(); t match { case (a, b) => a.run() } }
  def m2[Plan](t: (Plan, Int)) = t match { case (a, b) => a.run() }
  def gen[T](x: T): (T, Decoy) = (x, null)
  def m3() = gen(new Plan) match { case (a, b) => b.run() }
  def m4(xs: List[Plan]) = { val f = xs; f match { case h :: _ => h.run() } }
  def m5(p: Plan, xs: List[Decoy]) = for { q <- xs; (p, r) <- other2(q) } yield p.run()
  def other2(d: Decoy): List[(Decoy, Plan)] = Nil
  val held: Option[Decoy] = None
  def m6() = held match { case Some(d) => d.run(); case _ => 0 }
  def m7(o: Option[Plan]) = for (p <- o) yield p.run()
}
"#,
    )]);
    has(
        &c,
        "U.n1",
        "Decoy.run:3 medium, Hand.unapply:6 high, Plan.run:2 medium",
    );
    has(&c, "U.n10", "Decoy.run:3 high, Plan.run:2 high");
    has(&c, "U.n11", "Decoy.run:3 high, Plan.run:2 high");
    has(&c, "U.n12", "Decoy.run:3 medium, Plan.run:2 medium");
    has(&c, "U.n13", "Decoy.run:3 high, Plan.run:2 high");
    has(&c, "U.n14", "Plan.run:2 high");
    has(&c, "U.n15", "Decoy.run:3 medium, Plan.run:2 medium");
    has(&c, "U.n16", "Decoy.run:3 medium, Plan.run:2 medium");
    has(&c, "U.n17", "Decoy.run:3 high, Plan.run:2 high");
    has(&c, "U.n18", "Decoy.run:3 high, Plan.run:2 high");
    has(&c, "U.n19", "Decoy.run:3 high");
    has(
        &c,
        "U.n2",
        "Decoy.run:3 medium, Own.unapply:8 high, Plan.run:2 medium",
    );
    has(&c, "U.n3", "Decoy.run:3 medium, Plan.run:2 medium");
    has(&c, "U.n5", "Decoy.run:3 high");
    has(&c, "U.n6", "Decoy.run:3 high");
    has(&c, "U.n7", "Plan.run:2 high");
    has(
        &c,
        "U.n8",
        "Decoy.run:3 medium, Plan.run:2 medium, U.other:21 high",
    );
    has(&c, "U.n9", "Plan.run:2 high");
    has(&c, "U2.m1", "Decoy.run:3 medium, Plan.run:2 medium");
    has(&c, "U2.m2", "Decoy.run:3 medium, Plan.run:2 medium");
    has(
        &c,
        "U2.m3",
        "Decoy.run:3 medium, Plan.run:2 medium, U2.gen:37 high",
    );
    has(&c, "U2.m4", "Decoy.run:3 medium, Plan.run:2 medium");
    has(&c, "U2.m5", "Decoy.run:3 high, U2.other2:41 high");
    has(&c, "U2.m6", "Decoy.run:3 high");
    has(&c, "U2.m7", "Plan.run:2 high");
    has(&c, "U.n4", "");
    has(&c, "U.other", "");
}
