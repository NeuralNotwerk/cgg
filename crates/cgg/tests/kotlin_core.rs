//! Everyday Kotlin: same-package names, extensions, top-level values,
//! aliases, operators, accessors and callable references.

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

const LIB: (&str, &str) = (
    "p/Lib.kt",
    r##"package p
fun f() {}
private fun hidden() {}
fun W.ext() {}
class W { fun own() {} }
class V { fun ext() {} }
open class B { fun inherited() {} }
fun inherited() {}
fun over(a: Int) {}
fun over(a: Int, b: Int) {}
fun taken() {}
fun W.named() {}
fun String.shout() {}
"##,
);

/// One visible candidate, nothing that could hide it: `high`.
#[test]
fn a_same_package_name_is_certain_when_nothing_can_hide_it() {
    let doc = graph(
        &[
            LIB,
            (
                "p/Use.kt",
                r##"package p
import other.lib.taken
class K : B() {
    fun plain() { f() }
    fun member() { inherited() }
    fun lambda() { listOf(1).forEach { f() } }
}
class Open : other.lib.Base() {
    fun plain() { f() }
}
fun arity() { over(1, 2) }
fun imported() { taken() }
fun private_() { hidden() }
fun make() { W() }
fun parameter(f: () -> Unit) { f() }
"##,
            ),
        ],
        &[],
    );
    let es = edges(&doc);
    only(&es, "p.K.plain", "f", &["p.f high"]);
    only(&es, "p.K.lambda", "f", &["p.f high"]);
    // A member, inherited too, comes before the package.
    only(&es, "p.K.member", "inherited", &["p.B.inherited high"]);
    // The base outside the tree may declare `f`.
    only(&es, "p.Open.plain", "f", &["p.f medium"]);
    only(&es, "p.arity", "over", &["p.over high"]);
    only(&es, "p.make", "W", &["p.W high"]);
    // An import, a parameter and `private` take the name away.
    only(&es, "p.imported", "taken", &[]);
    only(&es, "p.parameter", "f", &[]);
    only(&es, "p.private_", "hidden", &[]);
}

/// A lambda's receiver is not shown: a member of the name somewhere in the
/// tree may be what it supplies, unless the function it is passed to says.
#[test]
fn a_lambda_leaves_a_member_of_the_name_possible() {
    let doc = graph(
        &[
            (
                "p/Lib.kt",
                "package p\nfun item() {}\nclass Dsl { fun item() {} }\nfun build(b: Dsl.() -> Unit) {}\n",
            ),
            (
                "p/Use.kt",
                "package p\nfun a() { item() }\nfun b() { build { item() } }\n\
                 fun c() { outside { item() } }\n",
            ),
        ],
        &[],
    );
    let es = edges(&doc);
    only(&es, "p.a", "item", &["p.item high"]);
    only(&es, "p.b", "item", &["p.Dsl.item high"]);
    only(&es, "p.c", "item", &["p.item medium"]);
}

/// An extension of the package is picked by the receiver's type, written,
/// inferred, a literal's or implicit; a member wins over it.
#[test]
fn a_same_package_extension_binds_on_a_typed_receiver() {
    let doc = graph(
        &[
            LIB,
            (
                "p/Use.kt",
                r##"package p
fun local() { val w = W(); w.ext() }
fun param(w: W) { w.ext() }
fun other(v: V) { v.ext() }
fun literal() { "a".shout() }
fun W.implicit() { named() }
fun W.shadow() { own() }
"##,
            ),
            (
                "q/Use.kt",
                "package q\nimport p.W\nfun unimported(w: W) { w.ext() }\n",
            ),
        ],
        &[],
    );
    let es = edges(&doc);
    only(&es, "p.local", "ext", &["p.ext high"]);
    only(&es, "p.param", "ext", &["p.ext high"]);
    only(&es, "p.other", "ext", &["p.V.ext high"]);
    only(&es, "p.literal", "shout", &["p.shout high"]);
    only(&es, "p.implicit", "named", &["p.named high"]);
    only(&es, "p.shadow", "own", &["p.W.own high"]);
    only(&es, "q.unimported", "ext", &[]);
}

/// Kotlin Multiplatform: a call names the `expect` declaration, whatever
/// number of platforms implement it.
#[test]
fn a_same_package_call_names_the_expect_declaration() {
    let doc = graph(
        &[
            (
                "common/P.kt",
                "package p\nexpect class Buf()\nexpect fun now(): Int\n",
            ),
            (
                "jvm/P.kt",
                "package p\nactual class Buf actual constructor()\nactual fun now(): Int = 1\n",
            ),
            (
                "js/P.kt",
                "package p\nactual class Buf actual constructor()\nactual fun now(): Int = 2\n",
            ),
            ("common/Use.kt", "package p\nfun a() { Buf(); now() }\n"),
        ],
        &[],
    );
    let files: Vec<_> = doc["edges"]
        .as_array()
        .unwrap()
        .iter()
        .map(|e| doc["callables"][e["dst"].as_str().unwrap()]["file"].clone())
        .collect();
    assert_eq!(files.len(), 2, "{doc:#}");
    assert_eq!(files[0], files[1]);
}

/// A top-level property types the calls on it in the files that see it:
/// its package's and those importing it. What a file binds, inherits or
/// cannot see is not that property.
#[test]
fn a_top_level_value_types_its_uses_in_other_files() {
    let doc = graph(
        &[
            (
                "p/Store.kt",
                r##"package p
import ext.lib.Client
class Db { fun save() {} }
class Zz { fun save() {} }
fun open(): Db = Db()
val store = Db()
val opened = open()
val outside = Client()
private val hidden = Db()
interface HasStore { val store: Zz }
"##,
            ),
            (
                "p/Use.kt",
                r##"package p
fun direct() { store.save() }
fun call() { opened.save() }
fun external() { outside.save() }
fun local() { val store = Zz(); store.save() }
fun param(store: Zz) { store.save() }
fun private_() { hidden.save() }
"##,
            ),
            (
                "p/Inherit.kt",
                "package p\nabstract class I : HasStore { fun go() { store.save() } }\n",
            ),
            (
                "q/Use.kt",
                "package q\nimport p.store\nfun imported() { store.save() }\n",
            ),
        ],
        &[],
    );
    let es = edges(&doc);
    only(&es, "p.direct", "save", &["p.Db.save high"]);
    only(&es, "p.call", "save", &["p.Db.save high"]);
    only(&es, "p.external", "save", &[]);
    only(&es, "p.local", "save", &["p.Zz.save high"]);
    only(&es, "p.param", "save", &["p.Zz.save high"]);
    only(&es, "q.imported", "save", &["p.Db.save high"]);
    assert!(
        !es.contains("p.private_ -> p.Db.save high")
            && !es.contains("p.I.go -> p.Db.save high"),
        "{es:#?}"
    );
}

/// A `typealias` is read where it is visible: as a declared return type,
/// a parameter's type, and never as another package's class of the name.
#[test]
fn a_typealias_means_its_own_packages_class() {
    let doc = graph(
        &[
            (
                "a/A.kt",
                r##"package a
class Foo { fun m() {} }
typealias State = Foo
typealias R = Foo
fun make(): R = Foo()
fun param(x: State) { x.m() }
fun result() { val x = make(); x.m() }
"##,
            ),
            (
                "b/B.kt",
                r##"package b
class State { fun m() {} }
fun param(x: State) { x.m() }
"##,
            ),
            (
                "c/C.kt",
                "package c\nimport a.State\nfun param(x: State) { x.m() }\n",
            ),
        ],
        &[],
    );
    let es = edges(&doc);
    only(&es, "a.param", "m", &["a.Foo.m high"]);
    only(&es, "a.result", "m", &["a.Foo.m high"]);
    only(&es, "b.param", "m", &["b.State.m high"]);
    only(&es, "c.param", "m", &["a.Foo.m high"]);
}

/// `actual typealias` is one platform's reading of an `expect class`; a
/// call names the class.
#[test]
fn an_actual_typealias_does_not_hide_the_expect_class() {
    let doc = graph(
        &[
            ("c/P.kt", "package p\nexpect class Crc() { fun up() }\n"),
            ("j/P.kt", "package p\nactual typealias Crc = ext.zip.Crc\n"),
            ("c/U.kt", "package p\nfun a() { val c = Crc(); c.up() }\n"),
        ],
        &[],
    );
    only(&edges(&doc), "p.a", "up", &["p.Crc.up high"]);
}

/// Kotlin asks for no separator between members on one line, whatever the
/// first one ends in, and none before the brace closing a nested type.
#[test]
fn members_on_one_line_are_all_read() {
    let doc = graph(
        &[(
            "a.kt",
            r##"class C { fun f() = 1 fun g() = "a }" fun <T> k() {} }
class D(val a: Int = 1, val b: Int = 2) { fun z() = if (a == 1) a else b fun w() {} }
class A { companion object Named { fun x() {} } }
class B { object In { fun y() = 1 } fun after() {} }
fun use(c: C, d: D, b: B) { c.g(); c.k(); d.w(); A.x(); B.In.y(); b.after() }
"##,
        )],
        &[],
    );
    let es = edges(&doc);
    for m in ["C.g", "C.k", "D.w", "A.x", "B.In.y", "B.after"] {
        assert!(es.contains(&format!("use -> {m} high")), "{m}: {es:#?}");
    }
}

/// A trailing lambda is the last parameter's, and a named argument the
/// parameter's of the name: overloads the count alone keeps are told
/// apart, in the calling file and across files.
#[test]
fn a_trailing_lambda_and_named_arguments_pick_the_overload() {
    const DECLS: &str = r##"package p
class In { fun f(a: Int, b: Int = 0) {} fun f(a: String, block: () -> Unit = {}) {} }
fun g(a: Int, b: Int, block: () -> Unit = {}) {}
fun g(a: Int, block: () -> Unit = {}) {}
fun n(x: Int) {}
fun n(y: String) {}
fun both(a: Int, block: () -> Unit) {}
fun both(a: String, block: () -> Unit) {}
"##;
    let calls = r##"
fun lambda(i: In) { i.f("") { } }
fun required() { g(1) { } }
fun named() { n(y = "") }
fun neither() { both(x()) { } }
"##;
    let picked = |doc: &serde_json::Value, caller: &str| -> Vec<String> {
        doc["edges"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|e| {
                doc["callables"][e["src"].as_str().unwrap()]["qualified_name"]
                    == format!("p.{caller}")
            })
            .map(|e| {
                format!(
                    "{} {}",
                    doc["callables"][e["dst"].as_str().unwrap()]["signature_hint"]
                        .as_str()
                        .unwrap(),
                    e["confidence"].as_str().unwrap()
                )
            })
            .collect()
    };
    let same = format!("{DECLS}{calls}");
    let apart = format!("package p{calls}");
    for files in [
        vec![("p/a.kt", same.as_str())],
        vec![("p/a.kt", DECLS), ("p/b.kt", apart.as_str())],
    ] {
        let doc = graph(&files, &[]);
        for (caller, want) in [
            ("lambda", "fun f(a: String, block: () -> Unit = {}) high"),
            ("required", "fun g(a: Int, block: () -> Unit = {}) high"),
            ("named", "fun n(y: String) high"),
        ] {
            assert_eq!(picked(&doc, caller), [want], "{caller}: {doc:#}");
        }
        // Only the first argument's type tells these apart.
        assert_eq!(picked(&doc, "neither").len(), 2);
    }
}

/// A bare call reaches the members of the classes around it, an `inner`
/// class's outer ones as surely as its own, before another class's; an
/// extension reaches its receiver's generated `copy`.
#[test]
fn an_enclosing_classs_member_is_the_one_meant() {
    let doc = graph(
        &[(
            "a.kt",
            r##"package p
class Outer {
    fun help() {}
    inner class Mid { fun a() { help() }
        inner class Deep { fun b() { help() } } }
    class Nested { fun c() { make() } }
    fun d() = object : Runnable { override fun run() { help() } }
    companion object { fun make() {} }
}
class Other { fun help() {} fun make() {} }
data class S(val a: String, val b: Int = 1)
data class T(val b: Int)
fun S.withB(b: Int): S { return copy(b = b) }
fun use() { Outer.Companion.make() }
"##,
        )],
        &[],
    );
    let es = edges(&doc);
    for (caller, member, want) in [
        ("p.Outer.Mid.a", "help", "p.Outer.help high"),
        ("p.Outer.Mid.Deep.b", "help", "p.Outer.help high"),
        ("p.Outer.run", "help", "p.Outer.help high"),
        ("p.Outer.Nested.c", "make", "p.Outer.make high"),
        ("p.withB", "copy", "p.S.copy high"),
        ("p.use", "make", "p.Outer.make high"),
    ] {
        only(&es, caller, member, &[want]);
    }
}

/// `get()` on the line after a property is that property's getter: its
/// expression types the property, and `--property-edges` enters it.
#[test]
fn a_getter_on_its_own_line_is_the_propertys() {
    const SRC: &str = r##"package p
class Conn { fun open() {} }
class Other { fun open() {} }
fun calc(): Conn = Conn()
class B {
    val made
        get() = Conn()
    val read: Conn
        // Computed each time.
        get() { return calc() }
    fun u() { made.open() }
}
fun reads(b: B) { b.read }
"##;
    let es = edges(&graph(&[("a.kt", SRC)], &[]));
    only(&es, "p.B.u", "open", &["p.Conn.open high"]);
    only(&es, "p.B", "calc", &["p.calc high"]);
    let es = edges(&graph(&[("a.kt", SRC)], &["--property-edges"]));
    only(&es, "p.B.read", "calc", &["p.calc high"]);
    only(&es, "p.reads", "read", &["p.B.read high"]);
}

/// `Foo()::m` names `Foo`'s `m`.
#[test]
fn a_reference_bound_to_a_construction_is_its_types() {
    let files = [(
        "a.kt",
        "class Foo { fun m() {} }\nclass Zz { fun m() {} }\nfun h(f: () -> Unit) {}\nfun c() { h(Foo()::m) }\n",
    )];
    only(&edges(&graph(&files, &[])), "c", "m", &[]);
    let es = edges(&graph(&files, &["--reference-edges"]));
    only(&es, "c", "m", &["Foo.m high"]);
}

/// An imported name no member claims is the import's, in a file that
/// declares a member of it too.
#[test]
fn an_import_wins_over_an_unrelated_member_of_the_file() {
    let doc = graph(
        &[(
            "a.kt",
            r##"package p
import ext.json.put
class M { fun put(a: Int) {} fun own() { put(1) } }
class K { fun f() { put("a", 1) } fun g() { build { put("a", 1) } } }
"##,
        )],
        &[],
    );
    let es = edges(&doc);
    only(&es, "p.K.f", "put", &[]);
    only(&es, "p.K.g", "put", &[]);
    only(&es, "p.M.own", "put", &["p.M.put high"]);
}

/// The functions called by syntax, and values of their types.
const OPS: (&str, &str) = (
    "p/Ops.kt",
    r##"package p
class P {
    operator fun plus(o: P): P = o
    operator fun div(o: String): P = this
    operator fun div(o: P): P = o
    operator fun get(i: Int): P = this
    operator fun set(i: Int, v: P) {}
    operator fun contains(i: Int): Boolean = true
    operator fun iterator(): Iterator<Int> = TODO()
    operator fun component1(): Int = 1
    operator fun invoke() {}
}
class Other {
    operator fun plus(o: Other): Other = o
    operator fun invoke() {}
}
class Lazily {
    operator fun getValue(a: Any?, b: Any?): Int = 1
    operator fun setValue(a: Any?, b: Any?, c: Int) {}
}
class UseCase { operator fun invoke(x: Int) {} }
"##,
);

#[test]
fn an_operator_calls_the_function_of_its_receivers_type() {
    let ext = (
        "q/Ext.kt",
        "package q\nimport p.P\n\
         operator fun P.minus(o: P): P = o\n\
         infix fun P.shows(o: P) {}\n\
         infix fun Int.and(o: Long): Long = o\n",
    );
    let main = (
        "p/Main.kt",
        r##"package p
import q.minus
import q.shows
import q.and
fun plus(a: P, b: P) = a + b
fun assign(a: P) { var c = a; c += a }
fun div(a: P) = a / "x"
fun minus(a: P) = a - a
fun shows(a: P) { a shows a }
fun read(a: P) = a[1]
fun write(a: P) { a[1] = a }
fun holds(a: P) = 1 in a
fun loop(a: P) { for (i in a) {} }
fun parts(a: P) { val (x) = a }
fun call(a: P) { a() }
fun numbers(a: Int, b: Int) = a + b and 3
fun unknown(a: List<P>) = a.map { it + it }
class ByD { val x by Lazily() }
class ByV { var y: Int by Lazily() }
class Host(private val load: UseCase) {
    fun bare() { load(1) }
    fun own() { this.load(1) }
}
class Both { val load = UseCase(); fun load(i: Int) {}; fun go() { load(1) } }
class Far { fun load(i: Int) {} }
"##,
    );
    let doc = graph(&[OPS, ext, main], &[]);
    let es = edges(&doc);
    only(&es, "p.plus", "plus", &["p.P.plus high"]);
    only(&es, "p.assign", "plus", &["p.P.plus high"]);
    only(&es, "p.div", "div", &["p.P.div high"]);
    only(&es, "p.minus", "minus", &["q.minus high"]);
    only(&es, "p.shows", "shows", &["q.shows high"]);
    only(&es, "p.read", "get", &["p.P.get high"]);
    only(&es, "p.write", "set", &["p.P.set high"]);
    only(&es, "p.write", "get", &[]);
    only(&es, "p.holds", "contains", &["p.P.contains high"]);
    only(&es, "p.loop", "iterator", &["p.P.iterator high"]);
    only(&es, "p.parts", "component1", &["p.P.component1 high"]);
    only(&es, "p.call", "invoke", &["p.P.invoke high"]);
    // A member of the language's own type wins over an extension.
    only(&es, "p.numbers", "and", &[]);
    // Nothing is guessed by name.
    only(&es, "p.unknown", "plus", &[]);
    only(&es, "p.ByD", "getValue", &["p.Lazily.getValue high"]);
    only(&es, "p.ByD", "setValue", &[]);
    only(&es, "p.ByV", "setValue", &["p.Lazily.setValue high"]);
    only(&es, "p.Host.bare", "invoke", &["p.UseCase.invoke high"]);
    only(&es, "p.Host.bare", "load", &[]);
    only(&es, "p.Host.own", "invoke", &["p.UseCase.invoke high"]);
    // A function of the name wins over the value.
    only(&es, "p.Both.go", "load", &["p.Both.load high"]);
    only(&es, "p.Both.go", "invoke", &[]);
    // An operator is no missed call.
    assert_eq!(doc["unresolved"].as_array().map(Vec::len), Some(0), "{doc}");
}

#[test]
fn an_operator_nothing_binds_is_a_dead_code_root() {
    let doc = graph(
        &[(
            "p/A.kt",
            "package p\nprivate class P {\n    operator fun plus(o: P): P = o\n    \
             fun idle() {}\n}\n",
        )],
        &["--dead-code", "--no-graph", "--dead-code-format", "json"],
    );
    let text = doc.to_string();
    assert!(text.contains("p.P.idle"), "{text}");
    assert!(text.contains("called by syntax"), "{text}");
}

#[test]
fn a_local_function_is_reached_from_its_block_only() {
    let doc = graph(
        &[
            (
                "p/A.kt",
                r##"package p
fun helper() {}
fun outer() {
    fun inner() { helper(); inner() }
    inner()
    listOf(1).forEach { inner() }
}
fun other() { inner() }
class A {
    fun m() {
        early()
        fun step() {}
        fun sized(a: Int) {}
        step()
        sized()
        this.step()
        val o = object : R { override fun run() { step() } }
    }
    fun step() {}
    fun early() { step() }
    fun sized() {}
}
interface R { fun run() }
class B { fun n(a: A) { a.step() } }
fun local(a: A, l: List<A>) {
    fun A.tag() {}
    a.tag()
    l.map { it.tag() }
}
fun remote(a: A) { a.tag() }
"##,
            ),
            ("p/B.kt", "package p\nfun far() { inner() }\n"),
        ],
        &[],
    );
    let es = edges(&doc);
    only(&es, "p.outer", "inner", &["p.inner high"]);
    only(&es, "p.inner", "inner", &["p.inner high"]);
    only(&es, "p.inner", "helper", &["p.helper high"]);
    only(&es, "p.other", "inner", &[]);
    only(&es, "p.far", "inner", &[]);
    only(&es, "p.A.m", "step", &["p.A.step high"]);
    only(&es, "p.A.m", "sized", &["p.A.sized high"]);
    only(&es, "p.local", "tag", &["p.tag high", "p.tag medium"]);
    only(&es, "p.remote", "tag", &[]);
    // Which `step`: the local one inside the method, the member elsewhere.
    let line = |site: u64| -> Vec<u64> {
        doc["edges"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|e| e["site_line"] == site)
            .filter_map(|e| doc["callables"][e["dst"].as_str()?]["start_line"].as_u64())
            .collect()
    };
    assert_eq!(line(14), [12]);
    assert_eq!(line(15), [21]);
    assert_eq!(line(16), [19]);
    assert_eq!(line(17), [12]);
    assert_eq!(line(20), [19]);
    assert_eq!(line(24), [19]);
}

/// `files` as written, with the file names' order reversed, and with the
/// declarations after the imports reversed: the same edges each time.
#[track_caller]
fn in_any_order(files: &[(&str, &str)]) -> BTreeSet<String> {
    let es = edges(&graph(files, &[]));
    let renamed: Vec<(String, &str)> = files
        .iter()
        .enumerate()
        .map(|(i, (_, body))| (format!("f{}.kt", files.len() - i), *body))
        .collect();
    let renamed: Vec<(&str, &str)> =
        renamed.iter().map(|(n, b)| (n.as_str(), *b)).collect();
    assert_eq!(es, edges(&graph(&renamed, &[])), "file names reversed");
    let turned: Vec<(&str, String)> = files
        .iter()
        .map(|(n, body)| {
            let (head, mut decls): (Vec<&str>, Vec<&str>) = body
                .lines()
                .partition(|l| l.starts_with("package ") || l.starts_with("import "));
            decls.reverse();
            (*n, [head, decls].concat().join("\n"))
        })
        .collect();
    let turned: Vec<(&str, &str)> =
        turned.iter().map(|(n, b)| (*n, b.as_str())).collect();
    assert_eq!(es, edges(&graph(&turned, &[])), "declarations reversed");
    es
}

#[test]
fn an_import_of_one_name_opens_nothing_else_of_its_file() {
    let es = in_any_order(&[
        (
            "a.kt",
            "package a\nfun top() {}\nclass K\nfun String.ext() {}\n",
        ),
        (
            "b.kt",
            "package b\nfun top() {}\nfun dup() {}\nfun far() {}\nclass K\nclass Far\n\
             fun String.ext() {}\n",
        ),
        (
            "c.kt",
            "package a\nimport b.dup\nfun c1() { top() }\nfun c2() { dup() }\n\
             fun c3() { K() }\nfun c4() { far() }\nfun c5() { Far() }\n\
             fun c7(s: String) { s.ext() }\n\
             class E : Outside() { fun c6() { top() } }\n",
        ),
    ]);
    only(&es, "a.c1", "top", &["a.top high"]);
    only(&es, "a.c2", "dup", &["b.dup high"]);
    only(&es, "a.c3", "K", &["a.K high"]);
    only(&es, "a.c4", "far", &[]);
    only(&es, "a.c5", "Far", &[]);
    only(&es, "a.E.c6", "top", &["a.top medium"]);
    only(&es, "a.c7", "ext", &["a.ext high"]);
}

#[test]
fn a_star_import_comes_after_the_package() {
    let es = in_any_order(&[
        ("a.kt", "package a\nfun top() {}\nfun two() {}\n"),
        (
            "b.kt",
            "package b\nfun top() {}\nfun two(n: Int) {}\nclass K\n",
        ),
        ("y.kt", "package y\nclass K\n"),
        (
            "z.kt",
            "package z\nimport b.*\nfun d1() { top() }\nfun d2() { K() }\n\
             class E : Outside() { fun d3() { top() } }\n",
        ),
        (
            "o.kt",
            "package o\nimport b.*\nimport far.away.*\nfun o1() { top() }\n",
        ),
        (
            "c.kt",
            "package a\nimport b.*\nfun e1() { top() }\nfun e2() { two(1) }\n",
        ),
        (
            "x.kt",
            "package x\nimport a.top\nimport b.*\nfun g1() { top() }\n",
        ),
    ]);
    only(&es, "z.d1", "top", &["b.top high"]);
    only(&es, "z.d2", "K", &["b.K high"]);
    // `Outside` may have a member of the name, `far.away` an overload.
    only(&es, "z.E.d3", "top", &["b.top medium"]);
    only(&es, "o.o1", "top", &["b.top medium"]);
    only(&es, "a.e1", "top", &["a.top high"]);
    only(&es, "a.e2", "two", &["b.two medium"]);
    only(&es, "x.g1", "top", &["a.top high"]);
}

#[test]
fn an_extension_takes_only_a_receiver_of_its_type() {
    let ext = "fun Int.onInt() {}\nfun Number.onNumber() {}\nfun CharSequence.onChars() {}\n\
               fun Iterable<Int>.onIter() {}\nfun Any.onAny() {}\nfun Any?.onAnyN() {}\n\
               fun <T> T.onT() {}\nfun <T : Number> T.onBound() {}\n\
               fun String?.onNull() {}\nfun W.onW() {}\nfun Base.onBase() {}\n\
               fun Other.onOther() {}\nfun List<Int>.contains(n: String) {}\n\
               fun Outside.onOut() {}\nfun Outside.onInt() {}\n\
               open class Base\nclass W : Base()\nclass Other\n";
    let uses = "fun s1(s: String) { s.onInt(); s.onNumber(); s.onChars(); s.onIter(); s.onW() }\n\
                fun s2(s: String) { s.onAny(); s.onAnyN(); s.onT(); s.onBound(); s.onNull(); s.onOut() }\n\
                fun n1(n: Int) { n.onInt(); n.onNumber(); n.onChars(); n.onAny(); n.onBound() }\n\
                fun n2(n: Int?) { n?.onInt() }\n\
                fun l1(l: List<Int>) { l.onIter(); l.onInt(); l.contains(\"\") }\n\
                fun m1(m: MutableList<Int>) { m.onIter() }\n\
                fun w1(w: W) { w.onW(); w.onBase(); w.onOther(); w.onInt(); w.onT(); w.onOut() }\n\
                fun w2(b: Base) { b.onW(); b.onOther() }\n\
                fun x1(x: Any) { if (x is Int) x.onInt() }\n\
                fun u1(u: Outside) { u.onAny() }\n";
    let check = |es: &BTreeSet<String>, p: &str| {
        let on = |caller: &str, member: &str, band: &str| {
            let want = format!("p.{member} {band}");
            let want: &[&str] = if band.is_empty() { &[] } else { &[&want] };
            only(es, &format!("{p}.{caller}"), member, want);
        };
        for (caller, member, band) in [
            ("s1", "onInt", ""),
            ("s1", "onNumber", ""),
            ("s1", "onChars", "high"),
            ("s1", "onIter", ""),
            ("s1", "onW", ""),
            ("s2", "onAny", "high"),
            ("s2", "onAnyN", "high"),
            ("s2", "onT", "high"),
            ("s2", "onBound", ""),
            ("s2", "onNull", "high"),
            ("s2", "onOut", ""),
            ("w1", "onOut", ""),
            ("n1", "onInt", "high"),
            ("n1", "onNumber", "high"),
            ("n1", "onChars", ""),
            ("n1", "onAny", "high"),
            ("n1", "onBound", "high"),
            ("n2", "onInt", "high"),
            ("l1", "onIter", "high"),
            // A list may be an `Outside` too.
            ("l1", "onInt", "medium"),
            ("l1", "contains", "medium"),
            ("m1", "onIter", "high"),
            ("w1", "onW", "high"),
            ("w1", "onBase", "high"),
            ("w1", "onOther", ""),
            ("w1", "onInt", ""),
            ("w1", "onT", "high"),
            // `if (b is W) b.onW()` is legal, and cgg does not read checks.
            ("w2", "onW", "medium"),
            ("w2", "onOther", ""),
            ("x1", "onInt", "medium"),
        ] {
            on(caller, member, band);
        }
    };
    let decl = format!("package p\n{ext}");
    let same = format!("package p\n{uses}");
    check(&in_any_order(&[("a.kt", &decl), ("b.kt", &same)]), "p");
    let one = format!("package p\n{ext}{uses}");
    check(&in_any_order(&[("a.kt", &one)]), "p");
}

#[test]
fn the_nearest_scope_with_an_extension_for_the_type_wins() {
    let es = in_any_order(&[
        ("a.kt", "package a\nfun Any.ext() {}\n"),
        ("b.kt", "package b\nfun String.ext() {}\nfun Int.far() {}\n"),
        (
            "c.kt",
            "package a\nimport b.*\nfun f(s: String) { s.ext() }\n",
        ),
        (
            "d.kt",
            "package d\nimport b.ext\nfun f(s: String, n: Int) { s.ext() }\n\
             fun g(n: Int) { n.ext(); n.far() }\n",
        ),
    ]);
    only(&es, "a.f", "ext", &["a.ext high"]);
    only(&es, "d.f", "ext", &["b.ext high"]);
    only(&es, "d.g", "ext", &[]);
    only(&es, "d.g", "far", &[]);
}

#[test]
fn an_import_names_a_member_of_an_object_that_did_not_parse() {
    // The object's body is misread, so its functions are the package's.
    let es = edges(&graph(
        &[
            ("a.kt", "package p\nfun menu() {}\n"),
            ("b.kt", "package q\nimport p.Obj.menu\nfun f() { menu() }\n"),
            ("c.kt", "package r\nimport p.other\nfun g() { menu() }\n"),
        ],
        &[],
    ));
    only(&es, "q.f", "menu", &["p.menu medium"]);
    only(&es, "r.g", "menu", &[]);
}

#[test]
fn a_lambda_is_no_groovy_closure() {
    let es = edges(&graph(
        &[
            (
                "Proj.java",
                "package api;\nimport groovy.lang.Closure;\npublic interface Proj {\n\
                 \x20 void deps(Closure c);\n  void run2(Runnable r);\n}\n",
            ),
            (
                "Ext.kt",
                "package dsl\nimport api.Proj\nclass Scope\n\
                 fun Proj.deps(configuration: Scope.() -> Unit) {}\n",
            ),
            (
                "u.kt",
                "package u\nimport api.Proj\nimport dsl.deps\n\
                 fun Proj.setup() { deps { } }\n\
                 fun g(p: Proj) { p.deps { } }\nfun h(p: Proj) { p.run2 { } }\n",
            ),
        ],
        &[],
    ));
    only(&es, "u.setup", "deps", &["dsl.deps high"]);
    only(&es, "u.g", "deps", &["dsl.deps high"]);
    only(&es, "u.h", "run2", &["api.Proj.run2 high"]);
}

/// A header whose modifiers and annotations the grammar reads as an
/// expression still opens the type its members belong to.
#[test]
fn members_belong_to_the_type_whose_header_misparses() {
    let head = |h: &str| {
        let src = format!("package h\n{h} {{\n  fun m() {{ k() }}\n  fun k() {{}}\n}}\n");
        edges(&graph(&[("h/H.kt", &src)], &[]))
    };
    for h in [
        "class T",
        "internal abstract class T",
        "internal sealed class T",
        "public open class T",
        "private sealed interface T",
        "data object T",
        "@Serializable\nsealed interface T<A>",
        "public actual open class T",
        "public expect open class T internal constructor(data: ByteArray) : Comparable<T>",
    ] {
        assert!(
            head(h).contains("h.T.m -> h.T.k high"),
            "{h}: {:?}",
            head(h)
        );
    }
    // The words read past keep their meaning.
    let doc = graph(
        &[(
            "h/H.kt",
            "package h\ninternal abstract class T {\n  fun m() {}\n}\n\
             private inline fun g() {\n  f()\n}\nfun f() {}\n",
        )],
        &[],
    );
    let es = edges(&doc);
    assert!(es.contains("h.g -> h.f high"), "{es:?}");
    let g = doc["callables"]
        .as_object()
        .unwrap()
        .values()
        .find(|c| c["qualified_name"] == "h.g")
        .unwrap()
        .clone();
    assert!(
        g["signature_hint"]
            .as_str()
            .unwrap_or_default()
            .contains("private inline"),
        "{g:#}"
    );
}

/// A property's or `init` block's call belongs to the object; the types
/// the object's properties have in its functions do not change with it.
#[test]
fn an_objects_own_code_calls() {
    let es = edges(&graph(
        &[(
            "o/O.kt",
            "package o\nobject O {\n  private val h = make()\n  init { setup() }\n\
             \x20 fun m() { h.go() }\n}\nobject Q {\n  fun n() {}\n}\n\
             class C {\n  companion object {\n    val x = make()\n  }\n}\n\
             class Helper { fun go() {} }\nfun make(): Helper = Helper()\nfun setup() {}\n",
        )],
        &[],
    ));
    only(&es, "o.O.<clinit>", "make", &["o.make high"]);
    only(&es, "o.O.<clinit>", "setup", &["o.setup high"]);
    only(&es, "o.O.m", "go", &["o.Helper.go high"]);
    only(&es, "o.C", "make", &["o.make high"]);
}

/// The initializer spans the object without being a scope: a nested
/// class's member is not in reach of it, and the object's own functions
/// are told from a nested class's.
#[test]
fn an_objects_initializer_is_no_scope() {
    let es = edges(&graph(
        &[(
            "o/O.kt",
            "package o\nobject O {\n  val a = rem()\n  val b = both()\n\
             \x20 class T {\n    fun rem(n: Long = 0): Long { return 0 }\n    fun both() {}\n\
             \x20   fun run(): Int {\n      val rem = rem(1)\n\
             \x20     return if (rem(1) <= 0) 2 else 3\n    }\n  }\n\
             \x20 private fun both() {}\n}\n",
        )],
        &[],
    ));
    only(&es, "o.O.<clinit>", "rem", &[]);
    only(&es, "o.O.<clinit>", "both", &["o.O.both high"]);
    only(&es, "o.O.T.run", "rem", &["o.O.T.rem high"]);
}
