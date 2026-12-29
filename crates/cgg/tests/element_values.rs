//! Dart and Swift: what a value read out of a collection is, what a field of
//! an outside type binds, and the calls Dart writes without naming a class:
//! field initializers, aliases, `.make()` and conditional imports.

use std::fs;

use assert_cmd::Command;
use tempfile::TempDir;

struct Calls {
    dir: TempDir,
    edges: Vec<String>,
}

impl Calls {
    fn of(files: &[(&str, &str)]) -> Self {
        let dir = TempDir::new().unwrap();
        for (name, body) in files {
            fs::write(dir.path().join(name), body).unwrap();
        }
        let out = Command::cargo_bin("cgg")
            .unwrap()
            .args(["-t", "json", "--no-entry-nodes"])
            .arg(dir.path())
            .output()
            .unwrap();
        let g: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
        let name = |id: &serde_json::Value| {
            let c = &g["callables"][id.as_str().unwrap()];
            c["qualified_name"].as_str().unwrap().replace("::", ".")
        };
        let mut edges: Vec<String> = g["edges"]
            .as_array()
            .unwrap()
            .iter()
            .map(|e| {
                let how = e["confidence"].as_str().unwrap();
                format!("{} -> {} {how}", name(&e["src"]), name(&e["dst"]))
            })
            .collect();
        edges.sort();
        Self { dir, edges }
    }

    #[track_caller]
    fn check(&self, src: &str, want: &[&str]) {
        let head = format!("{src} -> ");
        let of = self.edges.iter().filter_map(|e| e.strip_prefix(&head));
        let got: Vec<&str> = of.collect();
        assert_eq!(got, want, "callees of {src}");
    }

    fn dead(&self) -> Vec<String> {
        let out = Command::cargo_bin("cgg")
            .unwrap()
            .args(["--dead-code", "--dead-code-format", "json", "--no-graph"])
            .args(["--dead-code-confidence", "low"])
            .arg(self.dir.path())
            .output()
            .unwrap();
        let g: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
        let found = g["findings"].as_array().unwrap().iter();
        found
            .map(|f| f["qualified_name"].as_str().unwrap().replace("::", "."))
            .collect()
    }
}

/// Two classes with a method of one name.
const DART: &str = "class A { A(int a); A.nm(); static A mk() => A.nm(); void run() {} }\n\
    class U { void run() {} }\n\
    class Box { List<A> items = []; Map<String, A> named = {}; }\n";

#[test]
fn dart_elements_have_the_type_of_the_collection() {
    let c = Calls::of(&[
        ("lib.dart", DART),
        (
            "a.dart",
            "import 'lib.dart';\n\
             void index(List<A> xs) { xs[0].run(); }\n\
             void first(Box b) { b.items.first.run(); }\n\
             void loop(Box b) { for (final x in b.items) { x.run(); } }\n\
             void closure(List<A> xs) { xs.forEach((x) => x.run()); }\n\
             void kept(List<A> xs) { xs.where((x) => true).toList().last.run(); }\n\
             void value(Box b) { b.named['k']?.run(); }\n\
             void entries(Box b) { for (final e in b.named.entries) { e.value.run(); } }\n\
             void local() { final xs = [A(1)]; xs.single.run(); }\n\
             Future<void> later(Future<List<A>> f) async { (await f).first.run(); }\n\
             void untyped(List<dynamic> xs) { xs.first.run(); }\n",
        ),
    ]);
    for one in [
        "index", "first", "loop", "closure", "kept", "value", "entries", "later",
    ] {
        c.check(one, &["A.run high"]);
    }
    c.check("local", &["A.A high", "A.run high"]);
    c.check("untyped", &["A.run medium", "U.run medium"]);
}

#[test]
fn a_dart_class_named_like_a_collection_is_its_own() {
    let c = Calls::of(&[(
        "a.dart",
        "class A { void run() {} }\n\
         class U { void run() {} }\n\
         class Queue<T> { U get first => U(); }\n\
         void f(Queue<A> q) { q.first.run(); }\n",
    )]);
    assert!(
        !c.edges.iter().any(|e| e == "f -> A.run high"),
        "{:?}",
        c.edges
    );
}

#[test]
fn swift_elements_have_the_type_of_the_collection() {
    let c = Calls::of(&[
        (
            "lib.swift",
            "class A { func run() {} }\nclass U { func run() {} }\n\
             class Box { var items: [A] = []; var named: [String: A] = [:] }\n",
        ),
        (
            "a.swift",
            "func index(xs: [A]) { xs[0].run() }\n\
             func first(b: Box) { b.items.first?.run() }\n\
             func loop(b: Box) { for x in b.items { x.run() } }\n\
             func short(xs: Array<A>) { xs.forEach { $0.run() } }\n\
             func named(xs: Set<A>) { xs.forEach { x in x.run() } }\n\
             func sorted(xs: [A]) { xs.filter { _ in true }.last!.run() }\n\
             func value(b: Box) { b.named[\"k\"]?.run() }\n\
             func pairs(b: Box) { for (_, x) in b.named { x.run() } }\n\
             func numbered(xs: [A]) { for (_, x) in xs.enumerated() { x.run() } }\n\
             func bound(xs: [A]) { if let x = xs.first { x.run() } }\n\
             func untyped(xs: [Any]) { (xs[0] as! U).run() }\n",
        ),
    ]);
    for one in [
        "index", "first", "loop", "short", "named", "sorted", "value", "pairs",
        "numbered", "bound",
    ] {
        c.check(one, &["A.run high"]);
    }
    c.check("untyped", &["U.run high"]);
}

#[test]
fn a_dart_field_initializer_calls() {
    let c = Calls::of(&[(
        "a.dart",
        "class A { A(int a); }\n\
         A make() => A(1);\n\
         class F { final a = A(1); static final b = make(); late final c = make(); }\n\
         enum E { one(make()); const E(A a); }\n\
         class P([final A a = const A(1)]);\n",
    )]);
    c.check("F.<instance-init>", &["A.A high", "make high"]);
    c.check("F.<clinit>", &["make high"]);
    c.check("E.<clinit>", &["make high"]);
    c.check("P.P", &["A.A high"]);
    let dead = c.dead();
    assert!(!dead.iter().any(|d| d.contains("init>")), "{dead:?}");
}

#[test]
fn a_dart_alias_constructs_its_class() {
    let c = Calls::of(&[
        ("lib.dart", DART),
        (
            "names.dart",
            "import 'lib.dart';\n\
             mixin M { void mix() {} }\n\
             typedef Al = A;\ntypedef Fn = void Function(int);\n\
             class App = U with M;\n",
        ),
        (
            "a.dart",
            "import 'names.dart';\n\
             void one() { Al(1); }\n\
             void two() { Al.nm(); }\n\
             void three(Al a) { a.run(); }\n\
             void four(App a) { a.run(); a.mix(); }\n\
             class Q extends Al { Q() : super(1); }\n",
        ),
        // Another class of the name elsewhere.
        ("other.dart", "class A { A(int a); void run() {} }\n"),
    ]);
    c.check("one", &["A.A high"]);
    c.check("two", &["A.nm high"]);
    c.check("three", &["A.run high"]);
    c.check("four", &["M.mix high", "U.run high"]);
    c.check("Q.Q", &["A.A high"]);
}

#[test]
fn a_dart_primary_constructor_with_a_body_is_a_callable() {
    let c = Calls::of(&[(
        "a.dart",
        "void log() {}\n\
         class Y(final int a) { this { log(); } void go() {} }\n\
         void one() { Y(1).go(); }\n",
    )]);
    c.check("Y.Y", &["log high"]);
    c.check("one", &["Y.Y high", "Y.go high"]);
}

#[test]
fn a_dart_dot_shorthand_has_the_type_expected_there() {
    let c = Calls::of(&[
        (
            "lib.dart",
            "class C { C(); C.nm(int a); static C parse() => C(); }\n\
             class K { C c; K(this.c, {C? e}); void pm(C c) {} }\n\
             void paint(C a, {C? d}) {}\n",
        ),
        (
            "a.dart",
            "import 'lib.dart';\n\
             void place() { paint(.parse()); }\n\
             void label() { paint(.new(), d: .nm(1)); }\n\
             void field() { K(.parse()); }\n\
             void method(K k) { k.pm(.parse()); }\n\
             void assigned(K k) { k.c = .parse(); }\n\
             void same(C c) { if (c == .parse()) {} }\n\
             void listed() { final List<C> xs = [.parse()]; }\n\
             void unknown(dynamic d) { d.go(.parse()); }\n",
        ),
        (
            "b.dart",
            "import 'lib.dart' as l;\nvoid prefixed() { l.paint(.parse()); }\n",
        ),
        ("other.dart", "class Z { static Z parse() => Z(); }\n"),
    ]);
    c.check("place", &["C.parse high", "paint high"]);
    c.check("label", &["C.C high", "C.nm high", "paint high"]);
    c.check("field", &["C.parse high", "K.K high"]);
    c.check("method", &["C.parse high", "K.pm high"]);
    c.check("assigned", &["C.parse high"]);
    c.check("same", &["C.parse high"]);
    c.check("listed", &["C.parse high"]);
    c.check("unknown", &[]);
    c.check("prefixed", &["C.parse high", "paint high"]);
}

#[test]
fn each_side_of_a_dart_conditional_import_is_called() {
    let side = "class Impl { void start() {} }\nvoid boot() {}\n";
    let c = Calls::of(&[
        ("stub.dart", side),
        ("web.dart", side),
        ("io.dart", side),
        (
            "a.dart",
            "import 'stub.dart' if (dart.library.js_interop) 'web.dart'\n\
             \x20   if (dart.library.io) 'io.dart' show boot;\n\
             void main() { boot(); }\n",
        ),
    ]);
    c.check("main", &["boot medium", "boot medium", "boot medium"]);
    assert!(!c.dead().contains(&"boot".to_string()));
}

#[test]
fn a_value_of_an_outside_type_has_no_method_of_the_tree() {
    let c = Calls::of(&[
        (
            "lib.swift",
            "class Using { func zorp() {} }\n\
             extension Node { func own() {}; var mine: Using { Using() } }\n",
        ),
        (
            "a.swift",
            "import One\nimport Two\n\
             class H { let n: Node; let h: Host<Using>; let u: Using\n\
             \x20 func field() { n.zorp() }\n\
             \x20 func added() { n.own() }\n\
             \x20 func member() { let k = n.kid; k.zorp() }\n\
             \x20 func result() { let k = n.kid(1); k.zorp() }\n\
             \x20 func given() { let k = n.pick(u); k.zorp() }\n\
             \x20 func holds() { let k = h.root; k.zorp() }\n\
             \x20 func ours() { let k = n.mine; k.zorp() }\n\
             }\n\
             func call(f: () -> Node) { f().zorp() }\n\
             func open<T: Fetcher>(x: T) { x.output.zorp() }\n",
        ),
        ("b.swift", "class I: H { func inherited() { n.zorp() } }\n"),
    ]);
    for none in ["H.field", "H.member", "H.result", "call", "I.inherited"] {
        c.check(none, &[]);
    }
    c.check("H.added", &["Node.own high"]);
    for unknown in ["H.given", "H.holds", "H.ours", "open"] {
        c.check(unknown, &["Using.zorp medium"]);
    }
}

#[test]
fn a_dart_field_of_an_outside_type_binds_only_an_override() {
    let c = Calls::of(&[(
        "a.dart",
        "import 'package:one/one.dart';\nimport 'package:two/two.dart';\n\
         class Using { void zorp() {} }\n\
         class Imp extends Widgetish { @override void die() {} }\n\
         class H { final Node n; H(this.n);\n\
         void a() { n.zorp(); }\nvoid b() { n.die(); } }\n\
         class I extends H { I(super.n); void c() { n.zorp(); } }\n",
    )]);
    c.check("H.a", &[]);
    c.check("H.b", &["Imp.die medium"]);
    c.check("I.c", &[]);
}

#[test]
fn a_swift_protocol_without_members_passes_its_bases_on() {
    let c = Calls::of(&[(
        "a.swift",
        "protocol Re { func retry() }\nprotocol Ic: Re {}\n\
         class Direct: Re { func retry() {} }\n\
         class Through: Ic { func retry() {} }\n\
         class Other { func retry() {} }\n\
         func go(rs: [Re]) { rs[0].retry() }\n",
    )]);
    c.check("go", &["Re.retry high"]);
    assert_eq!(c.dead(), ["Other.retry", "go"]);
}
