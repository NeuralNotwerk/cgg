//! Scala classes seen from Java, Kotlin and Groovy, and what the Scala
//! plugin reads of a class the grammar misreads: constructor annotations,
//! backquoted names, extractor patterns, service files and Lambda handlers.

use std::collections::BTreeSet;

use crate::everyday_calls::{dead, edges};

const LIB: &str = "package p.q\n\
    class S(val n: Int) extends Base {\n  def this() = this(1)\n  def run(): Unit = {}\n  \
    def two(a: Int)(b: Int): Int = a\n  def name: String = \"\"\n  def both(): Int = 1\n}\n\
    object S { def make(): S = null; def both(): Int = 2 }\n\
    object Only extends Tr { def go(): Unit = {}; object In { def deep(): Unit = {} } }\n\
    trait Tr { def fromTr(): Unit = {} }\n\
    class Base { def base(): Unit = {} }\n\
    case class CC(x: Int)\n";

/// Another package's classes of the same names.
const OTHER: &str = "package z\nclass S { def run(): Unit = {}; def onlyZ(): Unit = {} }\n\
    object Only { def go(): Unit = {}; def deep(): Unit = {} }\n";

/// The edges whose caller starts with `from`, without it.
fn from(files: &[(&str, &str)], from: &str) -> BTreeSet<String> {
    edges(files)
        .into_iter()
        .filter_map(|e| Some(e.strip_prefix(from)?.to_string()))
        .collect()
}

fn set(want: &[&str]) -> BTreeSet<String> {
    want.iter().map(|s| (*s).to_string()).collect()
}

#[test]
fn java_calls_scala_classes_objects_and_companions() {
    let java = "package p.j;\nimport p.q.S;\nimport p.q.Only;\nimport p.q.Only$;\nimport p.q.CC;\n\
        class J {\n  S f;\n  void inst(S s) { s.run(); s.base(); s.name(); s.two(1, 2); }\n  \
        void ctor() { new S(1); }\n  void field() { f.run(); }\n  \
        void stat() { S.make(); Only.go(); Only.fromTr(); }\n  \
        void mod() { Only$.MODULE$.go(); Only.In$.MODULE$.deep(); }\n  \
        void both(S s) { s.both(); }\n  void cc() { CC.apply(1); }\n  \
        void no(S s) { s.onlyZ(); s.n(); s.two(1); s.go(); }\n}\n";
    let files = [("S.scala", LIB), ("Z.scala", OTHER), ("p/j/J.java", java)];
    assert_eq!(
        from(&files, "p.j.J."),
        set(&[
            "inst -> S.run high",
            "inst -> Base.base high",
            "inst -> S.name high",
            "inst -> S.two high",
            "ctor -> S.S high",
            "field -> S.run high",
            "stat -> S.make high",
            "stat -> Only.go high",
            "stat -> Tr.fromTr high",
            "mod -> Only.go high",
            "mod -> Only.In.deep high",
            "both -> S.both high",
            "cc -> CC.apply high",
        ])
    );
}

#[test]
fn a_scala_class_is_named_by_package_and_import() {
    let same = "package z;\nclass K { void a(S s) { s.run(); s.onlyZ(); Only.go(); } }\n";
    let out =
        "package u;\nimport org.ext.S;\nclass U { void a(S s) { s.run(); S.make(); } }\n";
    let wild = "package w;\nimport static p.q.Only.*;\nimport p.q.S;\n\
        class W extends S { W() { super(4); } void a() { go(); base(); } }\n";
    let files = [
        ("S.scala", LIB),
        ("Z.scala", OTHER),
        ("K.java", same),
        ("U.java", out),
        ("W.java", wild),
    ];
    assert_eq!(
        from(&files, "z.K.a -> "),
        set(&["S.run high", "S.onlyZ high", "Only.go high"])
    );
    assert_eq!(from(&files, "u."), set(&[]));
    assert_eq!(
        from(&files, "w.W."),
        set(&["W -> S.S high", "a -> Only.go high", "a -> Base.base high"])
    );
}

/// A project that holds the class in both languages means its own.
#[test]
fn a_class_both_languages_declare_is_the_callers() {
    let files = [
        (
            "s/A.scala",
            "package a\nclass T(x: Int) { def m(): Unit = {} }\n",
        ),
        ("j/T.java", "package a;\nclass T { void own() {} }\n"),
        (
            "j/U.java",
            "package a;\nclass U { void u(T t) { new T(); t.own(); } }\n",
        ),
    ];
    assert_eq!(from(&files, "a.U."), set(&["u -> a.T.own high"]));
}

#[test]
fn kotlin_and_groovy_call_scala() {
    let kt = "package p.k\nimport p.q.S\nimport p.q.Only\n\
        class K(val f: S) { fun a() { S.make(); val t = S(1); t.base(); Only.go(); f.run() } }\n";
    let groovy = "package p.g\nimport p.q.S\nimport p.q.Only\n\
        class G { S f\n  void a() { S.make(); def t = new S(1); t.base(); Only.go(); f.run() } }\n";
    let want = set(&[
        "S.make high",
        "S.S high",
        "Base.base high",
        "Only.go high",
        "S.run high",
    ]);
    let files = [("S.scala", LIB), ("K.kt", kt), ("G.groovy", groovy)];
    assert_eq!(from(&files, "p.k.K.a -> "), want);
    assert_eq!(from(&files, "p.g.G.a -> "), want);
}

#[test]
fn a_scala_field_or_base_of_a_java_type_is_followed() {
    let java = "package j;\npublic class Store { public void put() {} }\n";
    let scala = "package s\nimport j.Store\nclass A(store: Store) { def f() = store.put() }\n\
        class B extends Store { def g() = put() }\n";
    let files = [("Store.java", java), ("a.scala", scala)];
    assert_eq!(from(&files, "A."), set(&["f -> j.Store.put high"]));
    assert_eq!(from(&files, "B."), set(&["g -> j.Store.put medium"]));
}

/// `@Inject()` before the parameter list neither takes the parameters nor
/// breaks the class where a second list follows.
#[test]
fn constructor_annotations_keep_the_class_whole() {
    let src = "package p\nimport jakarta.inject.Inject\n\
        class Db { def q(): Unit = {} }\nclass Db2 { def q(): Unit = {} }\n\
        class C @Inject() (db: Db)(implicit x: Int) { def f(): Unit = db.q() }\n\
        class D @Since(\"1.0\") (\n  @Since(\"1.0\") val db: Db2) { def f(): Unit = db.q() }\n\
        class E(db: Db) { def f(): Unit = db.q() }\n";
    let files = [("a.scala", src)];
    assert_eq!(
        edges(&files),
        set(&["C.f -> Db.q high", "D.f -> Db2.q high", "E.f -> Db.q high"])
    );
    // The injector calls `C`'s constructor; nothing calls the others.
    let d = dead(&files);
    assert!(!d.contains_key("C.C"), "{d:?}");
    assert!(d.contains_key("D.D") && d.contains_key("E.E"), "{d:?}");
}

/// A body the grammar cannot read (an XML literal) leaves the members of
/// the class around it theirs.
#[test]
fn members_of_a_class_broken_apart_keep_their_owner() {
    let src = "package p\nclass Db { def q(): Unit = {} }\n\
        class Page(db: Db) extends Base {\n  def a(): Unit = { db.q(); b() }\n  \
        def x() = {\n    <a href=\"x\" xml:lang=\"en\">{ go }<b-c d=\"1\"/></a>\n  }\n  \
        def b(): Unit = base()\n}\nclass Base { def base(): Unit = {} }\n\
        object Last { def z(p: Page): Unit = p.b() }\n";
    let e = edges(&[("a.scala", src)]);
    for want in [
        "Page.a -> Db.q high",
        "Page.a -> Page.b high",
        "Last.z -> Page.b high",
    ] {
        assert!(e.contains(want), "{want}: {e:?}");
    }
    assert!(
        e.iter().any(|x| x.starts_with("Page.b -> Base.base")),
        "{e:?}"
    );
}

#[test]
fn a_pattern_runs_the_extractor_it_names() {
    let a = "package p\nobject Num { def unapply(s: String): Option[Int] = None }\n\
        object Seqs { def unapplySeq(s: String): Option[Seq[Int]] = None }\n\
        object -> { def unapply(s: String): Option[(Int, Int)] = None }\n\
        object Dead { def unapply(s: String): Option[Int] = None }\n\
        case class CC(x: Int)\n\
        class M { def m(s: Any) = s match { case Num(1) => 1; case Seqs(a, _*) => a\n  \
        case 1 -> Num(j) => j; case CC(x) => x } }\n";
    let b =
        "package z\nimport p.Num\nclass N { def n(s: Any) = { val Num(k) = s; k } }\n";
    let c = "package y\nimport org.ext.Num\nclass O { def o(s: Any) = s match { case Num(1) => 1 } }\n";
    let files = [("a.scala", a), ("b.scala", b), ("c.scala", c)];
    assert_eq!(
        edges(&files),
        set(&[
            "M.m -> Num.unapply high",
            "M.m -> Seqs.unapplySeq high",
            "M.m -> ->.unapply high",
            "N.n -> Num.unapply high",
        ])
    );
    let d = dead(&files);
    assert!(d.contains_key("Dead.unapply"), "{d:?}");
    assert!(!d.contains_key("Num.unapply"), "{d:?}");
}

/// Quotes a name does not need are no part of it, so an import, a
/// definition and a call agree, whichever writes them.
#[test]
fn backquoted_names_match_unquoted_ones() {
    let a =
        "package p.`type`\nobject Fac { def `make`(): Int = 1; def `val`: Int = 1 }\n";
    let b = "package z\nimport p.`type`.Fac\nimport org.ext.`X-Y`\n\
        object XY { def of(): Int = 1 }\n\
        class B { def b() = { Fac.make(); Fac.`val`; `X-Y`.of() } }\n";
    let java = "import p.type.Fac;\nclass J { void j() { Fac.make(); } }\n";
    let files = [("a.scala", a), ("b.scala", b), ("J.java", java)];
    assert_eq!(
        edges(&files),
        set(&[
            "B.b -> Fac.make high",
            "B.b -> Fac.val high",
            "J.j -> Fac.make high"
        ])
    );
}

#[test]
fn a_service_file_roots_a_scala_provider() {
    let scala = "package a\nclass Impl() extends com.ext.Plugin\n\
        class Two(x: Int) extends com.ext.Plugin { def this() = this(1) }\n\
        class Unlisted() extends com.ext.Plugin\n";
    let d = dead(&[
        (
            "META-INF/services/com.ext.Plugin",
            "a.Impl\na.Two\nb.Unlisted\n",
        ),
        ("a.scala", scala),
    ]);
    assert_eq!(d.keys().collect::<Vec<_>>(), ["Unlisted.Unlisted"]);
}

#[test]
fn a_sam_template_names_a_scala_handler() {
    let function = |name: &str, handler: &str| {
        format!(
            "  {name}:\n    Type: AWS::Serverless::Function\n    Properties:\n      \
             Handler: {handler}\n      Runtime: java21\n"
        )
    };
    let template = format!(
        "Transform: AWS::Serverless-2016-10-31\nResources:\n{}{}",
        function("F", "p.A::go"),
        function("G", "p.B")
    );
    let d = dead(&[
        ("template.yaml", &template),
        (
            "a.scala",
            "package p\nclass A { def go(s: String): String = s }\n\
             class B { def handleRequest(s: String): String = s }\n",
        ),
        (
            "z.scala",
            "package z\nclass A { def go(s: String): Int = 1 }\n",
        ),
    ]);
    assert_eq!(d.into_keys().collect::<Vec<_>>(), ["A.go"]);
}
