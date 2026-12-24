//! Scala: which class a receiver is, and who makes a call written straight
//! in a class or object body.

use std::collections::BTreeSet;

use super::everyday_calls::{dead, edges};

/// `src`'s edges, as `callee confidence`.
fn from<'a>(graph: &'a BTreeSet<String>, src: &str) -> Vec<&'a str> {
    let head = format!("{src} -> ");
    graph.iter().filter_map(|e| e.strip_prefix(&head)).collect()
}

/// `callers` each reach exactly what is beside them.
fn check(files: &[(&str, &str)], callers: &[(&str, &[&str])]) {
    let g = edges(files);
    for (caller, reached) in callers {
        assert_eq!(from(&g, caller), *reached, "{caller}: {g:#?}");
    }
}

#[test]
fn a_nested_types_member_is_not_its_outer_types() {
    check(
        &[(
            "a.scala",
            "class Sel\nobject Sel {\n  class Null { def look(): Unit = {} }\n}\n\
             object Holder { object In { def make(): Int = 1 } }\n\
             class C {\n  def a(s: Sel): Unit = s.look()\n  \
             def b(): Unit = Holder.make()\n  def c(): Unit = Holder.In.make()\n}\n",
        )],
        &[
            ("C.a", &[]),
            ("C.b", &[]),
            ("C.c", &["Holder.In.make high"]),
        ],
    );
}

#[test]
fn a_bare_name_is_not_a_member_of_a_class_nested_in_the_callers() {
    check(
        &[
            (
                "J.scala",
                "package p\ncase class Join(a: Int) extends Plan {\n  val k = init()\n  \
                 def init(): Int = 1\n  def run(): Int = metrics\n  \
                 class Manager(l: Int) {\n    def metrics: Int = 2\n    \
                 def own: Int = metrics\n  }\n}\n",
            ),
            (
                "P.scala",
                "package p\nabstract class Plan { def metrics: Int = 1 }\n",
            ),
        ],
        &[
            ("Join.run", &["Plan.metrics high"]),
            ("Join.Manager.own", &["Join.Manager.metrics high"]),
        ],
    );
}

const BODIES: &str = "object H { def make(): Int = 1; def reg(f: Int => Int): Unit = {} }\n\
    class Db { def save(): Unit = {}; def lost(): Unit = {} }\n\
    object O { val x = H.make(); val db = new Db; db.save() }\n\
    class S(db: Db) { val x = H.make(); db.save(); own(); def own(): Unit = {} }\n\
    class T { val d = new Db(); d.save(); H.reg { i => H.make() } }\n\
    trait Tr { val q = H.make() }\n";

#[test]
fn a_call_in_a_body_is_made_by_the_initializer_or_the_constructor() {
    check(
        &[("a.scala", BODIES)],
        &[
            ("O.<clinit>", &["Db.save high", "H.make high"]),
            ("S.S", &["Db.save high", "H.make high", "S.own high"]),
            ("T.T", &["Db.save high", "H.make high", "H.reg high"]),
            ("Tr.Tr", &["H.make high"]),
        ],
    );
}

#[test]
fn what_a_body_calls_is_not_dead() {
    let found = dead(&[("a.scala", BODIES)]);
    for live in ["H.make", "Db.save", "H.reg", "S.own", "O.<clinit>"] {
        assert!(!found.contains_key(live), "{live}: {found:?}");
    }
    assert!(found.contains_key("Db.lost"), "{found:?}");
}

#[test]
fn a_nested_object_is_the_one_around_the_call() {
    check(
        &[(
            "a.scala",
            "package q\nclass Exec { def execute(): Int = 1 }\n\
             class Other { def execute(): Int = 1 }\n\
             class T1 {\n  object Opt extends Exec { val b = 1 }\n  \
             def t() = Opt.execute()\n  class In { def z() = Opt.execute() }\n}\n\
             class T2 { object Opt extends Other { val b = 2 }; def t() = Opt.execute() }\n",
        )],
        &[
            ("T1.t", &["Exec.execute high"]),
            ("T1.In.z", &["Exec.execute high"]),
            ("T2.t", &["Other.execute high"]),
        ],
    );
}

#[test]
fn a_bases_companion_object_is_no_base() {
    check(
        &[
            (
                "p.scala",
                "package p\ntrait Base { def run(): Unit = {} }\n\
                 object Base { def run(x: Int): Unit = {} }\n\
                 class Other { def run(): Unit = {} }\n\
                 class Kid extends Base { val k = 1 }\nobject Kid extends Other { val o = 2 }\n",
            ),
            (
                "z.scala",
                "package z\nimport p.Kid\nclass Use(m: Kid) extends Kid {\n  \
                 def a(): Unit = m.run()\n  def b(): Unit = this.run()\n  \
                 def c(): Unit = super.run()\n  def d(): Unit = run()\n}\n",
            ),
        ],
        &[
            ("Use.a", &["Base.run high"]),
            ("Use.b", &["Base.run high"]),
            ("Use.c", &["Base.run high"]),
            ("Use.d", &["Base.run high"]),
        ],
    );
}

#[test]
fn super_reaches_the_trait_mixed_in_last_and_a_base_of_the_same_name() {
    check(
        &[
            (
                "a.scala",
                "package a\nclass Root { def go(): Unit = {} }\n\
                 trait Left extends Root { override def go(): Unit = {} }\n\
                 trait Right extends Root { override def go(): Unit = {} }\n\
                 class Leaf extends Left with Right { override def go(): Unit = super.go() }\n",
            ),
            (
                "b.scala",
                "package b\nclass Writer { def put(): Unit = {} }\n",
            ),
            (
                "c.scala",
                "package c\nclass Writer extends b.Writer { override def put(): Unit = super.put() }\n",
            ),
        ],
        &[
            ("Leaf.go", &["Right.go medium"]),
            ("Writer.put", &["Writer.put high"]),
        ],
    );
}

#[test]
fn super_is_certain_only_where_every_base_is_known() {
    check(
        &[(
            "a.scala",
            "package a\nimport ext.lib.Outside\n\
             class Base(x: Int) { def go(): Unit = {} }\n\
             class Known(x: Int) extends Base(x) { def a(): Unit = super.go() }\n\
             class Mixed extends Base(1) with Outside { def b(): Unit = super.go() }\n\
             trait Late extends Base { def c(): Unit = super.go() }\n",
        )],
        &[
            ("Known.Known", &["Base.Base high"]),
            ("Known.a", &["Base.go high"]),
            ("Mixed.b", &["Base.go medium"]),
            // The class it is mixed into decides.
            ("Late.c", &["Base.go medium"]),
        ],
    );
}

#[test]
fn a_chain_is_typed_member_by_member() {
    let decls = "class Log { def put(): Unit = {} }\n\
        class Store { val log = new Log; def cur: Log = log }\n\
        class App { val store = new Store }\n\
        class X1 { def put(): Unit = {} }\nclass X2 { def put(): Unit = {} }\n";
    check(
        &[
            ("a.scala", decls),
            (
                "b.scala",
                "class Use(app: App) {\n  def f(a: App): Unit = a.store.log.put()\n  \
                 def g(): Unit = app.store.log.put()\n  def i(): Unit = app.store.cur.put()\n}\n",
            ),
        ],
        &[
            ("Use.f", &["Log.put high"]),
            ("Use.g", &["Log.put high"]),
            ("Use.i", &["Log.put high", "Store.cur high"]),
        ],
    );
}

#[test]
fn a_chain_may_start_at_a_package() {
    check(
        &[
            (
                "p/config.scala",
                "package p\nclass Db { def get(): Int = 1 }\nobject Config { val db = new Db }\n",
            ),
            (
                "o/other.scala",
                "package o\nclass Zed { def get(): Int = 1 }\nclass Yak { def get(): Int = 1 }\n",
            ),
            (
                "u/use.scala",
                "package u\nobject Use { def f() = p.Config.db.get() }\n",
            ),
        ],
        &[("Use.f", &["Db.get high"])],
    );
}

#[test]
fn a_constructor_pattern_types_its_variable_an_extractor_does_not() {
    let g = edges(&[(
        "a.scala",
        "trait Expr { def go(): Unit = {} }\n\
         case class Up(child: Expr) extends Expr { override def go(): Unit = {} }\n\
         case class Lit(v: Int) extends Expr { override def go(): Unit = {} }\n\
         object Attr { def unapply(e: Expr): Option[Int] = None }\n\
         object M {\n  def f(e: Expr): Unit = e match { case u @ Up(c) => u.go() }\n  \
         def g(e: Any): Unit = e match { case (t: Lit, _) => t.go() }\n  \
         def h(e: Any): Unit = e match { case Some(l @ Lit(_)) => l.go() }\n  \
         def x(e: Expr): Unit = e match { case a @ Attr(_) => a.go() }\n}\n",
    )]);
    assert_eq!(from(&g, "M.f"), ["Up.go high"], "{g:#?}");
    assert_eq!(from(&g, "M.g"), ["Lit.go high"], "{g:#?}");
    assert_eq!(from(&g, "M.h"), ["Lit.go high"], "{g:#?}");
    // The extractor runs; what `a` is stays unknown.
    assert!(
        from(&g, "M.x").iter().all(|e| !e.ends_with("go high")),
        "{g:#?}"
    );
}

const EXTENSIONS: &str = "package p\ntrait Shape\n\
    class Sq extends Shape { def own(): Int = 2 }\nclass Other\n\
    object Ext {\n  \
    implicit class ShapeOps[T <: Shape](private val s: T) extends AnyVal {\n    \
    def area(): Int = 1\n    def own(): Int = 9\n  }\n  \
    implicit class AnyOps[A](a: A) { def tapped(): Int = 1 }\n  \
    implicit class IntOps(v: Int) { def tens(): Int = 1 }\n  \
    implicit class LongOps(v: Long) { def wide(): Int = 1 }\n}\n";

#[test]
fn an_extension_takes_only_receivers_of_its_type() {
    check(
        &[
            ("a.scala", EXTENSIONS),
            (
                "b.scala",
                "package p\nimport Ext._\nclass U(f: Sq, o: Other) {\n  \
                 val w: Other = null\n  def sq() = f.area()\n  def own() = f.own()\n  \
                 def other() = o.area()\n  def field() = this.w.area()\n  \
                 def any() = o.tapped()\n  def made() = new Sq().area()\n  \
                 def text(s: String) = s.tens()\n  def num(n: Int) = n.tens()\n  \
                 def widened(n: Int) = n.wide()\n  def narrowed(n: Long) = n.tens()\n  \
                 def unknown(s: String) = { val z = outside(s); z.tens() }\n}\n",
            ),
        ],
        &[
            ("U.sq", &["Ext.ShapeOps.area medium"]),
            ("U.own", &["Sq.own high"]),
            ("U.other", &[]),
            ("U.field", &[]),
            ("U.any", &["Ext.AnyOps.tapped medium"]),
            ("U.text", &[]),
            ("U.num", &["Ext.IntOps.tens medium"]),
            ("U.widened", &["Ext.LongOps.wide medium"]),
            ("U.narrowed", &[]),
            // A value of no known type keeps the reading by name.
            ("U.unknown", &["Ext.IntOps.tens medium"]),
        ],
    );
}

#[test]
fn an_extension_clause_and_an_implicit_conversion_say_their_type_too() {
    check(
        &[
            (
                "a.scala",
                "package p\nclass Q\nextension (q: Q) def f2(): Int = 1\n\
                 class Rdd[T]\nclass PairOps[K](self: Rdd[K]) { def keyed(): Int = 1 }\n\
                 object Rdd { implicit def toPairs[K](rdd: Rdd[K]): PairOps[K] = new PairOps(rdd) }\n",
            ),
            (
                "b.scala",
                "package p\nclass U(r: Rdd[Int], q: Q) {\n  def a() = r.keyed()\n  \
                 def b() = q.keyed()\n  def c() = q.f2()\n  def d() = r.f2()\n}\n",
            ),
        ],
        &[
            ("U.a", &["PairOps.keyed medium"]),
            ("U.b", &[]),
            ("U.c", &["f2 medium"]),
            ("U.d", &[]),
        ],
    );
}

#[test]
fn an_in_tree_type_named_like_a_built_in_is_the_trees() {
    check(
        &[
            (
                "a.scala",
                "package p\nclass Symbol { def look(): Int = 1 }\n\
                 class Hub { def copyTo(): Unit = {} }\n\
                 object E { implicit class SymOps(s: Symbol) { def ext(): Int = 1 } }\n",
            ),
            (
                "b.scala",
                "package p\nimport E._\nclass U(s: Symbol, hs: Array[Hub]) {\n  \
                 def a() = s.look()\n  def b() = s.ext()\n  def c() = hs.copyTo()\n}\n",
            ),
        ],
        &[
            ("U.a", &["Symbol.look high"]),
            ("U.b", &["E.SymOps.ext medium"]),
            ("U.c", &[]),
        ],
    );
}

#[test]
fn an_object_brought_by_a_wildcard_import_is_applied() {
    let page = "package v\nobject Page { def apply(a: Int): Int = a }\n";
    check(
        &[
            ("v.scala", page),
            (
                "r.scala",
                "package r\nimport v._\nclass C { val x = Page(1); def f() = Page(2) }\n",
            ),
        ],
        &[("C.C", &["Page.apply high"]), ("C.f", &["Page.apply high"])],
    );
    // An inherited `def` of the name comes first.
    let base = "package r\ntrait T { def Page(a: Int): Int = a }\n";
    let kid = "package r\nimport v._\nclass C extends T { def f() = Page(2) }\n";
    check(
        &[("v.scala", page), ("t.scala", base), ("r.scala", kid)],
        &[("C.f", &["T.Page high"])],
    );
    // A type of the name in the calling package, and two wildcard imports
    // that each bring one, leave the call alone.
    for (extra, imports) in [
        ("package r\ncase class Page(a: Int)\n", "import v._"),
        (
            "package w\nobject Page { def apply(a: Int): Int = a }\n",
            "import v._, w._",
        ),
    ] {
        let use_it = format!("package r\n{imports}\nclass C {{ def f() = Page(2) }}\n");
        let g = edges(&[("v.scala", page), ("x.scala", extra), ("r.scala", &use_it)]);
        assert!(
            from(&g, "C.f").iter().all(|e| *e != "Page.apply high"),
            "{g:#?}"
        );
    }
}
