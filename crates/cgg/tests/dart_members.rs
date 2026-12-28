//! Dart: the callables a class, an enum and a library have beside written
//! bodies, and what reaches them: constructors without a body, members of
//! enums, extension types and mixins, accessors and `external` functions of
//! the top level, awaited values and promoted types.

use std::fs;

use assert_cmd::Command;
use cgg::{RunOptions, analyze};
use tempfile::TempDir;

fn confidence(c: cgg_core::Confidence) -> String {
    format!("{c:?}").to_lowercase()
}

struct Tree(TempDir);

impl Tree {
    fn of(files: &[(&str, &str)]) -> Self {
        let td = TempDir::new().unwrap();
        for (name, body) in files {
            let path = td.path().join(name);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, body).unwrap();
        }
        Self(td)
    }

    /// `caller -> callee confidence`, sorted.
    fn edges(&self) -> Vec<String> {
        let g = analyze(&RunOptions::new(vec![self.0.path().to_path_buf()]))
            .expect("analyze")
            .graph;
        let name =
            |id: &cgg_core::CallableId| g.callables[id].qualified_name.replace("::", ".");
        let mut out: Vec<String> = g
            .edges
            .iter()
            .map(|e| {
                let to = name(&e.dst);
                format!("{} -> {to} {}", name(&e.src), confidence(e.confidence))
            })
            .collect();
        out.sort();
        out
    }

    #[track_caller]
    fn check(&self, src: &str, want: &[&str]) {
        let head = format!("{src} -> ");
        let edges = self.edges();
        let got: Vec<&str> = edges.iter().filter_map(|e| e.strip_prefix(&head)).collect();
        assert_eq!(got, want, "callees of {src}");
    }

    fn dead(&self) -> Vec<String> {
        let out = Command::cargo_bin("cgg")
            .unwrap()
            .args(["--dead-code", "--dead-code-format", "json", "--no-graph"])
            .args(["--dead-code-confidence", "low"])
            .arg(self.0.path())
            .output()
            .unwrap();
        let g: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
        let mut found: Vec<String> = g["findings"]
            .as_array()
            .unwrap()
            .iter()
            .map(|f| f["qualified_name"].as_str().unwrap().replace("::", "."))
            .collect();
        found.sort();
        found
    }
}

const CLASSES: &str = "class Foo { final int a; Foo(this.a); void go() {} }\n\
    class Bar { const Bar({this.x}); final int? x; }\n\
    class Baz(final int a);\n\
    class Fac { factory Fac(int a) = Fac2; }\n\
    class Fac2 implements Fac { Fac2(int a); }\n\
    class Sub extends Foo { Sub(super.a); }\n\
    class Qux {}\n\
    extension type Ext(int i) { void z() {} }\n\
    extension type Ex2._(int i) { Ex2(int z) : this._(z); }\n";

#[test]
fn an_unnamed_constructor_without_a_body_is_called() {
    let main = "void one() { Foo(1); new Foo(2).go(); }\n\
        void two() { const Bar(x: 1); Baz(1); Ext(1); Fac(1); Ex2(3); }\n\
        void three() { Sub(1).go(); Foo.new(1); [1].map(Foo.new); }\n\
        void four() { Qux(); }\n\
        class In { void m() { Foo(1); Sub(2); } }\n";
    let split = format!("import 'c.dart';\n{main}");
    for t in [
        Tree::of(&[("a.dart", &format!("{CLASSES}{main}"))]),
        Tree::of(&[("c.dart", CLASSES), ("a.dart", &split)]),
    ] {
        t.check("one", &["Foo.Foo high", "Foo.Foo high", "Foo.go high"]);
        t.check(
            "two",
            &[
                "Bar.Bar high",
                "Baz.Baz high",
                "Ex2.Ex2 high",
                "Ext.Ext high",
                "Fac.Fac high",
            ],
        );
        t.check("three", &["Foo.Foo high", "Foo.go high", "Sub.Sub high"]);
        // No constructor is written.
        t.check("four", &[]);
        t.check("In.m", &["Foo.Foo high", "Sub.Sub high"]);
        t.check("Fac.Fac", &["Fac2.Fac2 high"]);
        t.check("Ex2.Ex2", &["Ex2._ high"]);
    }
}

#[test]
fn a_construction_reaches_the_class_its_import_names() {
    let t = Tree::of(&[
        (
            "b.dart",
            "class Foo { Foo(int a); }\nclass Hid { Hid(int a); }\n",
        ),
        (
            "c.dart",
            "class Foo { const Foo(int a); void mark() {} }\nclass Hid { Hid(int a); }\n",
        ),
        (
            "a.dart",
            "import 'b.dart' as p;\nimport 'c.dart' hide Hid;\n\
             void f() { p.Foo(1); }\nvoid g() { Foo(2).mark(); }\nvoid h() { Hid(1); }\n",
        ),
    ]);
    t.check("f", &["Foo.Foo high"]);
    t.check("g", &["Foo.Foo high", "Foo.mark high"]);
    t.check("h", &[]);
}

/// A constructor written but never entered is a finding; one a superclass
/// clause, an annotation or a tear-off enters is not.
#[test]
fn a_constructor_entered_without_a_call_is_not_dead() {
    let t = Tree::of(&[(
        "a.dart",
        "class Base { Base(this.a); final a; }\n\
         class Ann { const Ann(this.x); final x; }\n\
         class T1 { T1(); T1.n(); }\n\
         class Unused { Unused(); }\n\
         @Ann(1) class Sub extends Base { Sub(super.a); }\n\
         void main() { Sub(1); f(T1.new); f(T1.n); }\n\
         void f(g) {}\n",
    )]);
    assert_eq!(t.dead(), ["Unused.Unused"]);
}

#[test]
fn a_bare_call_reaches_the_mixin_applied_last() {
    let mixins = "mixin SM { void req() {} void only() {} }\nmixin O1 { void req() {} }\n\
        class Zed { void req() {} void only() {} }\n";
    let main = "class N {}\n\
        class R extends N with SM { void a() { req(); this.req(); only(); } }\n\
        class R2 extends R { void b() { req(); } }\n\
        class R3 extends N with SM, O1 { void c() { req(); } }\n\
        class R4 extends N with O1, SM { void d() { super.req(); } }\n";
    let split = format!("import 'm.dart';\n{main}");
    for t in [
        Tree::of(&[("a.dart", &format!("{mixins}{main}"))]),
        Tree::of(&[("m.dart", mixins), ("a.dart", &split)]),
    ] {
        t.check("R.a", &["SM.only high", "SM.req high", "SM.req high"]);
        t.check("R2.b", &["SM.req high"]);
        t.check("R3.c", &["O1.req high"]);
        t.check("R4.d", &["SM.req high"]);
    }
}

/// A name no base gives is the library's function, or an outside base's.
#[test]
fn a_bare_call_no_base_declares_is_no_other_class_member() {
    let t = Tree::of(&[
        (
            "u.dart",
            "void util() {}\nclass Fake { void setState(f) {} void zz() {} }\n",
        ),
        (
            "a.dart",
            "import 'package:flutter/widgets.dart';\nimport 'u.dart';\n\
             class S extends State<W> { void go() { setState(() {}); util(); zz(); } }\n",
        ),
    ]);
    t.check("S.go", &["util high"]);
}

#[test]
fn a_member_of_an_enum_or_extension_type_has_its_owner() {
    let t = Tree::of(&[(
        "a.dart",
        "class Other { void start() {} }\n\
         enum Color { red, blue; void start() {} static Color parse(String s) => red;\n\
           void self() { start(); } }\n\
         extension type Dom(Object o) { void start() {} }\n\
         void f(Stopwatch sw) { sw.start(); Stopwatch()..start(); }\n\
         void g(Color c, Dom d) { c.start(); d.start(); }\n\
         void h() { Color.parse('x'); Color.red.start(); }\n",
    )]);
    t.check("f", &[]);
    t.check("g", &["Color.start high", "Dom.start high"]);
    t.check("h", &["Color.parse high", "Color.start high"]);
    t.check("Color.self", &["Color.start high"]);
}

/// Of an extension's members, an outside type has those of its own
/// extensions alone.
#[test]
fn an_extension_member_needs_the_type_it_extends() {
    let t = Tree::of(&[(
        "a.dart",
        "import 'package:x/w.dart';\n\
         class Own {}\nclass Sub extends Own {}\n\
         extension A on Own { void ea() {} }\n\
         extension C on String { void ec() {} }\n\
         extension D<T> on T { void ed() {} }\n\
         void own() { Sub().ea(); }\n\
         void outside(Stopwatch k, String s) { k.ea(); s.ea(); k.ec(); }\n\
         void any(Stopwatch k) { k.ed(); }\n\
         void text(String s) { s.ec(); }\n",
    )]);
    t.check("own", &["ea medium"]);
    t.check("outside", &[]);
    t.check("any", &["ed medium"]);
    t.check("text", &["ec medium"]);
}

#[test]
fn an_awaited_value_is_what_its_future_holds() {
    let lib = "class Other { void put() {} void y() {} }\n\
        class X { void y() {} }\n\
        class Base { X x = X(); Future<Store> later = Store.open(); }\n\
        class Store { void put() {} static Future<Store> open() async => Store(); }\n";
    let main = "class D extends Base { Future<Store> f; D(this.f);\n\
          void t() { super.x.y(); }\n\
          Future<void> g() async { (await f).put(); final q = await later; q.put(); } }\n\
        Future<void> one() async { (await Store.open()).put(); }\n\
        Future<void> two(Future<Store> p) async { (await p).put(); final z = await p; z.put(); }\n\
        void three(Future<Store> p) { p.put(); }\n";
    let split = format!("import 'l.dart';\n{main}");
    for t in [
        Tree::of(&[("a.dart", &format!("{lib}{main}"))]),
        Tree::of(&[("l.dart", lib), ("a.dart", &split)]),
    ] {
        t.check("D.t", &["X.y high"]);
        t.check("D.g", &["Store.put high", "Store.put high"]);
        t.check("one", &["Store.open high", "Store.put high"]);
        t.check("two", &["Store.put high", "Store.put high"]);
        // Not awaited: a `Future` has no `put`.
        t.check("three", &[]);
    }
}

#[test]
fn a_type_test_promotes_a_variable() {
    let t = Tree::of(&[(
        "a.dart",
        "class Tab { void base() {} }\n\
         class Foo extends Tab { void go() {} }\nclass Bar extends Tab { void go() {} }\n\
         void a(Tab t) { if (t is! Foo) return; t.go(); }\n\
         void b(Tab t) { if (t is Foo && t.x) t.go(); else t.base(); }\n\
         void c(Tab t) { t is Foo ? t.go() : t.base(); }\n\
         void d(Object o) { if (o case Foo f) f.go(); }\n\
         void e(Object o) { switch (o) { case Foo f: f.go(); case Bar(): o.go(); } }\n\
         void f(Tab t) { while (t is Foo) { t.go(); } }\n\
         void g(Tab t) { if (t is Foo || t is Bar) { t.go(); } }\n\
         void h(Tab t) { if (t is Foo) { t = Bar(); t.go(); } }\n\
         void i(Tab t) { if (t is Foo) {} t.go(); }\n",
    )]);
    t.check("a", &["Foo.go high"]);
    t.check("b", &["Foo.go high", "Tab.base high"]);
    t.check("c", &["Foo.go high", "Tab.base high"]);
    t.check("d", &["Foo.go high"]);
    t.check("e", &["Bar.go high", "Foo.go high"]);
    t.check("f", &["Foo.go high"]);
    for none in ["g", "h", "i"] {
        t.check(none, &[]);
    }
}

#[test]
fn top_level_accessors_and_external_functions_are_callables() {
    let t = Tree::of(&[
        (
            "a.dart",
            "class S { void put() {} }\nclass S2 { void put() {} }\n\
             int helper() => 1;\nvoid effect(S s) {}\nS _s = S();\n\
             S get store { helper(); return _s; }\n\
             set store(S v) { effect(v); }\n\
             int get unused => helper();\n\
             external int add(int a, int b);\n\
             void main() { store.put(); add(1, 2); store = S(); }\n",
        ),
        (
            "b.dart",
            "import 'a.dart' as p;\nvoid q() { p.store.put(); p.add(1, 2); }\n",
        ),
    ]);
    t.check("store", &["effect high", "helper high"]);
    t.check("main", &["S.put high", "add high"]);
    t.check("q", &["S.put high", "add high"]);
    // A read enters the getter and an assignment the setter.
    assert_eq!(t.dead(), ["S2.put", "q", "unused"]);
}

#[test]
fn a_dot_shorthand_is_read_by_the_type_around_it() {
    let t = Tree::of(&[(
        "a.dart",
        "enum Color { red; static Color of(int i) => red; }\n\
         class P { P.named(int a); static P mk() => P.named(1); static P of(int i) => mk(); }\n\
         void f() { P p = .named(1); P q = .mk(); Color c = .of(1); }\n\
         P g() => .named(2);\n",
    )]);
    t.check("f", &["Color.of high", "P.mk high", "P.named high"]);
    t.check("g", &["P.named high"]);
}
