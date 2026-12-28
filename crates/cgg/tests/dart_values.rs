//! Dart: named and primary constructors, and what a receiver read through
//! names in scope (`a.store.log`, `p.make()`, `await p.open()`) is typed as.
//!
//! * `Sub.named()` is `Sub`'s constructor, never a base's member; an
//!   instance call through an unknown receiver reaches no constructor.
//! * A primary constructor (`class const X(final Db db)`) leaves the class
//!   its name and declares its fields.
//! * A chain is typed member by member from the binding in scope at the call,
//!   a top-level name of another file or an import's prefix. An un-awaited
//!   `Future` and a type parameter stay unknown.
//! * A class of the tree named like one of `dart:core` is told apart by what
//!   the file imports, and an `extension` of an outside type is still reached.

use assert_cmd::Command;
use std::fs;
use tempfile::TempDir;

/// The callees of each caller, as `"callee confidence"`, sorted; entry
/// nodes off.
struct Calls(Vec<(String, String)>);

impl Calls {
    fn of(files: &[(&str, &str)]) -> Self {
        let tmp = TempDir::new().unwrap();
        for (p, body) in files {
            let path = tmp.path().join(p);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, body).unwrap();
        }
        let out = Command::cargo_bin("cgg")
            .unwrap()
            .args(["-t", "json", "--no-entry-nodes"])
            .arg(tmp.path())
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "{}",
            String::from_utf8_lossy(&out.stderr)
        );
        let g: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
        let name = |id: &serde_json::Value| {
            let c = &g["callables"][id.as_str().unwrap()];
            c["qualified_name"].as_str().unwrap().replace("::", ".")
        };
        let mut calls: Vec<(String, String)> = g["edges"]
            .as_array()
            .unwrap()
            .iter()
            .map(|e| {
                let confidence = e["confidence"].as_str().unwrap();
                (name(&e["src"]), format!("{} {confidence}", name(&e["dst"])))
            })
            .collect();
        calls.sort();
        Self(calls)
    }

    #[track_caller]
    fn check(&self, src: &str, want: &[&str]) {
        let got: Vec<&str> = self
            .0
            .iter()
            .filter(|(s, _)| s == src)
            .map(|(_, d)| d.as_str())
            .collect();
        assert_eq!(got, want, "callees of {src}");
    }
}

const LIB: &str = "class Db { void save() {} Log get log => Log(); final Log kept = Log(); }\n\
    class Log { void save() {} Db back() => Db(); }\n\
    class Store { static Future<Db> open() async => Db(); Future<Db> load() async => Db(); }\n\
    final db = Db();\n\
    late final Log log;\n\
    Db get current => Db();\n\
    Db mk() => Db();\n\
    final made = mk();\n\
    Future<Db> amk() async => Db();\n";

const GUESS: &[&str] = &["Db.save medium", "Log.save medium"];

#[test]
fn a_named_constructor_without_a_body_is_a_constructor() {
    let c = Calls::of(&[(
        "a.dart",
        "class Base { void named() {} void go() {} }\n\
         class Sub extends Base { final int a; Sub(this.a); Sub.named() : a = 1;\n\
           const Sub.bare(this.a); factory Sub.to() = Sub.named;\n\
           Sub.again() : this.named(); }\n\
         void one() { Sub.named(); }\n\
         void two() { const Sub.bare(1).go(); }\n\
         void three(x) { x.named(); }\n",
    )]);
    c.check("one", &["Sub.named high"]);
    c.check("two", &["Base.go high", "Sub.bare high"]);
    c.check("three", &["Base.named medium"]);
    c.check("Sub.again", &["Sub.named high"]);
}

#[test]
fn a_primary_constructor_leaves_the_class_its_name() {
    let c = Calls::of(&[
        ("lib.dart", LIB),
        (
            "a.dart",
            "import 'lib.dart';\n\
             class const X(final Db db, {int n = 1}) { void go() { db.save(); } }\n\
             class Y._(final Log log) { static Y of() => Y._(Log()); }\n\
             void one() { const X(1).go(); }\n",
        ),
    ]);
    c.check("X.go", &["Db.save high"]);
    c.check("Y.of", &["Y._ high"]);
    c.check("one", &["X.X high", "X.go high"]);
}

#[test]
fn a_top_level_name_of_another_file_has_its_type() {
    let c = Calls::of(&[
        ("lib.dart", LIB),
        ("export.dart", "export 'lib.dart' hide log;\n"),
        (
            "a.dart",
            "import 'lib.dart';\n\
             void built() { db.save(); }\n\
             void typed() { log.save(); }\n\
             void getter() { current.save(); }\n\
             void result() { made.save(); }\n\
             void param(Log db) { db.save(); }\n\
             void hidden(db) { db.save(); }\n\
             class K { final db; K(this.db); void field() { db.save(); } }\n",
        ),
        (
            "b.dart",
            "import 'export.dart';\n\
             void exported() { db.save(); }\n\
             void withheld() { log.save(); }\n",
        ),
        ("c.dart", "void unseen() { db.save(); }\n"),
    ]);
    for caller in ["built", "getter", "result", "exported"] {
        c.check(caller, &["Db.save high"]);
    }
    c.check("typed", &["Log.save high"]);
    c.check("param", &["Log.save high"]);
    for caller in ["hidden", "K.field", "withheld", "unseen"] {
        c.check(caller, GUESS);
    }
}

#[test]
fn an_import_prefix_and_an_awaited_future_type_a_value() {
    let c = Calls::of(&[
        ("lib.dart", LIB),
        (
            "a.dart",
            "import 'lib.dart' as p;\n\
             void call() { final x = p.mk(); x.save(); }\n\
             void built() { final x = p.Log(); x.save(); }\n\
             void name() { p.log.save(); }\n\
             void waited() async { final x = await p.amk(); x.save(); }\n\
             void member() async { final x = await p.Store.open(); x.save(); }\n\
             void method() async { (await p.Store().load()).save(); }\n\
             void future() { final x = p.amk(); x.save(); }\n",
        ),
    ]);
    c.check("call", &["Db.save high", "mk high"]);
    c.check("built", &["Log.save high"]);
    c.check("name", &["Log.save high"]);
    c.check("waited", &["Db.save high", "amk high"]);
    c.check("member", &["Db.save high", "Store.open high"]);
    c.check("method", &["Db.save high", "Store.load high"]);
    c.check("future", &["Db.save medium", "Log.save medium", "amk high"]);
}

#[test]
fn a_chain_headed_by_a_name_in_scope_is_typed_by_its_last_member() {
    let c = Calls::of(&[
        ("lib.dart", LIB),
        (
            "a.dart",
            "import 'lib.dart';\n\
             class _Own extends Db {}\n\
             class A { final Db store = Db(); final Db? opt; A(this.opt);\n\
               void field() { store.log.save(); }\n\
               void self() { this.store.kept.save(); }\n\
               void param(Aa a) { a.store!.log.save(); }\n\
               void nullable(Aa a) { a.opt?.log.save(); }\n\
               void result(Aa a) { a.store.log.back().save(); }\n\
               void local(Aa a) { final l = a.store.log; l.save(); } }\n\
             class Aa extends A { Aa(super.opt); }\n\
             class Step { Turn next() => Turn(); }\n\
             class Turn { Step next() => Step(); }\n\
             void steps(Aa a, Step s) { s.next().next(); }\n\
             void private() { final o = _Own(); o.save(); }\n\
             void closure(Aa a) { run((a) => a.store.log.save()); }\n\
             void untyped(a) { a.store.log.save(); }\n",
        ),
    ]);
    for caller in ["A.field", "A.self", "A.param", "A.nullable", "A.local"] {
        c.check(caller, &["Log.save high"]);
    }
    c.check("A.result", &["Db.save high", "Log.back high"]);
    c.check("steps", &["Step.next high", "Turn.next high"]);
    c.check("private", &["Db.save high"]);
    // The closure's own `a`, not the parameter typed `Aa`.
    c.check("closure", &[]);
    c.check("untyped", GUESS);
}

#[test]
fn a_field_of_a_type_parameter_has_the_argument_given() {
    let c = Calls::of(&[
        ("lib.dart", LIB),
        (
            "a.dart",
            "import 'lib.dart';\n\
             class Box<Item> { Item value; Item take() => value; Box(this.value); }\n\
             void field(Box<Db> b) { b.value.save(); }\n\
             void call(Box<Db> b) { b.take().save(); }\n",
        ),
    ]);
    c.check("field", &["Db.save high"]);
    c.check(
        "call",
        &["Box.take high", "Db.save medium", "Log.save medium"],
    );
}

#[test]
fn a_class_named_like_a_built_in_is_the_one_the_file_imports() {
    let c = Calls::of(&[
        (
            "own.dart",
            "class Iterator { void step() {} }\n\
             class Walk { final Iterator it = Iterator(); }\n",
        ),
        (
            "in.dart",
            "import 'own.dart';\n\
             void inside(Walk w) { w.it.step(); }\n",
        ),
        (
            "out.dart",
            "class Seq { Iterator get it => throw 1; }\n\
             void outside(Seq s) { s.it.step(); }\n",
        ),
    ]);
    c.check("inside", &["Iterator.step high"]);
    c.check("outside", &["Iterator.step medium"]);
}

#[test]
fn an_extension_of_an_outside_type_is_still_reached() {
    let c = Calls::of(&[
        ("ext.dart", "extension on Text { void shout() {} }\n"),
        (
            "a.dart",
            "import 'package:ui/ui.dart';\nimport 'ext.dart';\n\
             class W { final Text label = Text('a'); }\n\
             void built() { const Text('a').shout(); }\n\
             void chain(W w) { w.label.shout(); }\n",
        ),
    ]);
    c.check("built", &["shout medium"]);
    c.check("chain", &["shout medium"]);
}

#[test]
fn a_call_in_an_arrow_closure_is_made_on_its_last_operand() {
    let c = Calls::of(&[
        ("lib.dart", LIB),
        (
            "a.dart",
            "import 'lib.dart';\n\
             void either(Db d, Log l) { run(() => c ? d.save() : l.save()); }\n\
             void equal(Log l) { run((x) => x == l.save()); }\n\
             void assigned(Log l) { run((x) => x.v = l.save()); }\n",
        ),
    ]);
    c.check("equal", &["Log.save high"]);
    c.check("assigned", &["Log.save high"]);
}

const TREE: &str = "class Log { void w() {} void put() {} Log on() => this; }\n\
    class Acc { final Log log = Log(); int x = 0; void put() {} void close() {}\n\
      void take(o) {} static Future<Acc> open() async => Acc(); }\n\
    class Zz { void put() {} void close() {} void w() {} }\n\
    class Base { void ini() {} }\n\
    class Foo extends Base { void init() {} Foo.of(int n); }\n\
    int f() => 1;\n";

#[test]
fn a_cascade_section_is_called_on_the_target() {
    let c = Calls::of(&[
        ("tree.dart", TREE),
        (
            "a.dart",
            "import 'tree.dart';\n\
             void plain(Acc a) { a..put()..close(); }\n\
             void nullable(Acc? a) { a?..put(); }\n\
             void built() { final x = Foo()..init()..ini(); x.init(); }\n\
             void named() { final x = Foo.of(1)..init(); x.ini(); }\n\
             void member(Acc a) { a..log.w()..log.on().put(); }\n\
             void chain(Acc a) { a.log..w()..put(); }\n\
             void nested(Acc a, Log l) { a..take(l..w()); }\n\
             void assign(Acc a) { a..x = f()..put(); }\n\
             void arrow(Acc a) { run(() => a.log..put()); }\n\
             void own(Acc a) { run((a) => a.log..put()); }\n\
             void waited() async { final x = await Acc.open()..put(); x.close(); }\n\
             void paren() { (Foo.of(1)..init()).ini(); }\n\
             void untyped(a) { a..close(); }\n\
             void outside(StringBuffer s) { s..put()..close(); }\n\
             void index(Acc a) { a..[0] = f(); }\n",
        ),
    ]);
    c.check("plain", &["Acc.close high", "Acc.put high"]);
    c.check("nullable", &["Acc.put high"]);
    c.check(
        "built",
        &["Base.ini high", "Foo.init high", "Foo.init high"],
    );
    c.check("named", &["Base.ini high", "Foo.init high", "Foo.of high"]);
    c.check("member", &["Log.on high", "Log.put high", "Log.w high"]);
    c.check("chain", &["Log.put high", "Log.w high"]);
    c.check("nested", &["Acc.take high", "Log.w high"]);
    c.check("assign", &["Acc.put high", "f high"]);
    c.check("arrow", &["Log.put high"]);
    // The closure's own `a`.
    let any = &["Acc.put medium", "Log.put medium", "Zz.put medium"];
    c.check("own", any);
    c.check(
        "waited",
        &["Acc.close high", "Acc.open high", "Acc.put high"],
    );
    c.check("paren", &["Base.ini high", "Foo.init high", "Foo.of high"]);
    c.check("untyped", &["Acc.close medium", "Zz.close medium"]);
    c.check("outside", &[]);
    c.check("index", &["f high"]);
}

#[test]
fn a_literal_reaches_the_extensions_of_its_type() {
    let c = Calls::of(&[
        (
            "ext.dart",
            "extension on String { void t() {} void s() {} }\n\
             extension on int { void i() {} }\n\
             extension on num { void n() {} }\n\
             extension on List<int> { void l() {} }\n\
             extension G<T> on Iterable<T> { void it() {} }\n\
             extension H<T> on T { void any() {} }\n\
             extension on Object? { void ob() {} }\n\
             extension on Map<String, int> { void m() {} }\n\
             extension on Widget { void t() {} void w() {} }\n\
             enum En { a; void t() {} }\n\
             class List { void t() {} void own() {} }\n",
        ),
        (
            "a.dart",
            "import 'ext.dart';\n\
             void string() { 'a'.t(); ('a' 'b$c').s(); r'x'.any(); \"\".ob(); }\n\
             void number() { 1.n(); 0xF.i(); 1.5.n(); 1.5.i(); true.any(); }\n\
             void list() { [1].l(); <int>[].it(); }\n\
             void braces() { {'a': 2}.m(); {}.m(); {1}.it(); {1}.m(); <int>{}.it(); }\n\
             void cascade() { 'a'..t()..s(); }\n\
             void other() { 'a'.w(); 1.t(); const [].own(); [].t(); {...x}.m(); }\n",
        ),
    ]);
    c.check(
        "string",
        &["any medium", "ob medium", "s medium", "t medium"],
    );
    c.check(
        "number",
        &["any medium", "i medium", "n medium", "n medium"],
    );
    c.check("list", &["it medium", "l medium"]);
    c.check(
        "braces",
        &["it medium", "it medium", "m medium", "m medium"],
    );
    c.check("cascade", &["s medium", "t medium"]);
    c.check("other", &[]);
}

#[test]
fn an_entry_point_pragma_is_a_dead_code_root() {
    let tmp = TempDir::new().unwrap();
    fs::write(
        tmp.path().join("a.dart"),
        "@pragma('vm:entry-point')\nvoid overlay() { used(); }\nvoid used() {}\n\
         @pragma('vm:prefer-inline')\nvoid idle() {}\n\
         class C { @pragma(\"vm:entry-point\", \"call\") static void hook() {} }\n",
    )
    .unwrap();
    let out = Command::cargo_bin("cgg")
        .unwrap()
        .args(["--dead-code", "--dead-code-format", "json", "--no-graph"])
        .arg(tmp.path())
        .output()
        .unwrap();
    let text = String::from_utf8_lossy(&out.stdout);
    let report: serde_json::Value = serde_json::from_str(&text).unwrap();
    let dead: Vec<&str> = report["findings"]
        .as_array()
        .unwrap()
        .iter()
        .map(|f| f["qualified_name"].as_str().unwrap())
        .collect();
    assert_eq!(dead, ["idle"]);
}
