//! Locals typed by what binds them at the call: a nested or package-
//! qualified declared type, a copy of a typed variable, a renamed import,
//! and never another function's local of the same name (issue #44).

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

/// Issue #44: `context` in `schedule` is its own `JobContext`, not the
/// `StandardEvaluationContext context` another method declares.
#[test]
fn a_local_is_never_typed_by_another_methods_local() {
    let files = [
        (
            "demo/JobContext.java",
            r##"package demo;
import com.example.scheduling.BaseTimerContext;
public class JobContext extends BaseTimerContext {
    private String topic;
    public void setTopic(String topic) { this.topic = topic; }
}
"##,
        ),
        (
            "demo/Scheduler.java",
            r##"package demo;
import org.springframework.expression.spel.support.StandardEvaluationContext;
public class Scheduler {
    public void schedule(String orgId) {
        JobContext context = new JobContext();
        context.setTopic("jobs");
        context.setOrgId(orgId);
    }
    public Object evaluate(Object root) {
        StandardEvaluationContext context = new StandardEvaluationContext(root);
        return context.getRootObject();
    }
}
"##,
        ),
    ];
    let es = edges(&graph(&files, &[]));
    only(
        &es,
        "demo.Scheduler.schedule",
        "setTopic",
        &["demo.JobContext.setTopic high"],
    );
    for flag in ["--externals=all", "--include-external"] {
        let es = edges(&graph(&files, &[flag]));
        only(
            &es,
            "demo.Scheduler.schedule",
            "setTopic",
            &["demo.JobContext.setTopic high"],
        );
        let leaked: Vec<&String> = es
            .iter()
            .filter(|e| e.starts_with("demo.Scheduler.schedule -> "))
            .filter(|e| e.contains("StandardEvaluationContext"))
            .collect();
        assert!(leaked.is_empty(), "{flag}: {leaked:?}");
        assert!(
            es.iter().any(|e| {
                e.starts_with("demo.Scheduler.evaluate -> ")
                    && e.contains("StandardEvaluationContext")
            }),
            "{flag}: {es:#?}"
        );
    }
}

/// The same leak in the other languages with a locals table: `u`'s `x`
/// has no known type, `a`'s is a `D` and `b`'s a `Z`.
#[test]
fn an_untyped_local_is_not_typed_by_the_last_local_of_its_name() {
    for (file, body, class) in [
        (
            "C.java",
            r##"class D { void m(){} }
class Z { void m(){} }
class C {
 void a(){ D x = new D(); x.m(); }
 void u(){ var x = q.r(); x.m(); }
 void b(){ Z x = new Z(); x.m(); }
}
"##,
            "C",
        ),
        (
            "C.kt",
            r##"class D { fun m(){} }
class Z { fun m(){} }
class C {
 fun a(){ val x = D(); x.m() }
 fun u(){ val x = q.r(); x.m() }
 fun b(){ val x = Z(); x.m() }
}
"##,
            "C",
        ),
        (
            "C.groovy",
            r##"class D { void m(){} }
class Z { void m(){} }
class C {
 void a(){ D x = new D(); x.m() }
 void u(){ def x = q.r(); x.m() }
 void b(){ Z x = new Z(); x.m() }
}
"##,
            "C",
        ),
        (
            "C.cs",
            r##"class D { public void m(){} }
class Z { public void m(){} }
class C {
 void a(){ D x = new D(); x.m(); }
 void u(){ var x = q.r(); x.m(); }
 void b(){ Z x = new Z(); x.m(); }
}
"##,
            "C",
        ),
        (
            "c.py",
            r##"class D:
    def m(self): pass
class Z:
    def m(self): pass
def a():
    x = D()
    x.m()
def u():
    x = q.r()
    x.m()
def b():
    x = Z()
    x.m()
"##,
            "c",
        ),
    ] {
        let es = edges(&graph(&[(file, body)], &[]));
        let p = if class == "c" { "c." } else { "" };
        let (d, z) = (format!("{p}D.m"), format!("{p}Z.m"));
        only(&es, &format!("{class}.a"), "m", &[&format!("{d} high")]);
        only(&es, &format!("{class}.b"), "m", &[&format!("{z} high")]);
        only(
            &es,
            &format!("{class}.u"),
            "m",
            &[&format!("{d} medium"), &format!("{z} medium")],
        );
    }
}

/// Where every other local of the name has one type, an untyped one is
/// guessed to have it: `medium`, never `high`.
#[test]
fn an_untyped_local_keeps_the_type_the_file_agrees_on_as_a_guess() {
    let es = edges(&graph(
        &[(
            "C.java",
            r##"class D { void m(){} }
class Z { void m(){} }
class C { 
 void a(){ D x = new D(); x.m(); }
 void u(){ var x = ext.foo(); x.m(); }
 void l(){ xs.forEach(x -> x.m()); }
 void n(){ int x = 3; x.m(); }
}
"##,
        )],
        &[],
    ));
    only(&es, "C.a", "m", &["D.m high"]);
    only(&es, "C.u", "m", &["D.m medium"]);
    only(&es, "C.l", "m", &["D.m medium"]);
}

#[test]
fn java_qualified_types_name_one_class() {
    let es = edges(&graph(
        &[
            (
                "c/C.java",
                r##"package c;
import p.A;
import java.util.*;
class C {
  A.B fld;
  A.B mk(){ return null; }
  void local(){ A.B x = mk(); x.m(); }
  void field(){ fld.m(); }
  void param(A.B x){ x.m(); }
  void efor(List<A.B> l){ for (A.B x : l) { x.m(); } }
  void twr(){ try (A.B x = mk()) { x.m(); } }
  void pat(Object o){ if (o instanceof A.B x) { x.m(); } }
  void sw(Object o){ switch (o) { case A.B x -> x.m(); default -> {} } }
  void gen(){ A.G<String> x = null; x.m(); }
  void fq(){ r.Foo x = null; x.m(); }
  void fqparam(r.Foo x){ x.m(); }
  r.Foo ff; void fqfield(){ ff.m(); }
  void fqnew(){ new r.Foo().m(); }
  void two(){ A.B x = mk(), y = mk(); y.m(); }
  void lam(List<A.B> l){ l.forEach((A.B x) -> x.m()); }
  void nw(){ var x = new A.B(); x.m(); }
}
"##,
            ),
            (
                "p/A.java",
                r##"package p;
public class A { public static class B { public void m(){} public void close(){} } public static class G<T> { public void m(){} } }
"##,
            ),
            (
                "q/A2.java",
                r##"package q;
public class A2 { public static class B { public void m(){} public void close(){} } public static class G<T> { public void m(){} } }
"##,
            ),
            (
                "r/Foo.java",
                r##"package r;
public class Foo { public void m(){} }
"##,
            ),
            (
                "s/Foo.java",
                r##"package s;
public class Foo { public void m(){} }
"##,
            ),
        ],
        &[],
    ));
    for m in [
        "local", "field", "param", "efor", "twr", "pat", "sw", "two", "lam", "nw",
    ] {
        only(&es, &format!("c.C.{m}"), "m", &["p.A.B.m high"]);
    }
    only(&es, "c.C.gen", "m", &["p.A.G.m high"]);
    for m in ["fq", "fqparam", "fqfield", "fqnew"] {
        only(&es, &format!("c.C.{m}"), "m", &["r.Foo.m high"]);
    }
}

/// `for (T x : xs)`: a type variable names no class, so `x` is untyped.
#[test]
fn a_java_type_variable_types_no_local() {
    let es = edges(&graph(
        &[(
            "a.java",
            r##"interface X { }
class P { void f(){} }
class C { <T extends X> void m(java.util.List<T> xs){ for (T s : xs) s.f(); } 
 void n(){ for (P s : xs) s.f(); } }
"##,
        )],
        &[],
    ));
    only(&es, "C.m", "f", &["P.f medium"]);
    only(&es, "C.n", "f", &["P.f high"]);
}

#[test]
fn qualified_types_in_the_other_languages() {
    let es = edges(&graph(
        &[(
            "a.kt",
            r##"package a
class A { class B { fun m() {} 
 fun q(): B = this } 
}
class Z { class B { fun m() {} 
 fun q(): B = this } 
}
class T {
  fun t1() {
    val s = A.B()
    s.m()
  }
  fun t2() {
    var s = A.B()
    s = s.q()
    s.m()
  }
  fun t3(s: A.B) { s.m() }
  fun t4() { val s: A.B = zz(); s.m() }
}
"##,
        )],
        &[],
    ));
    for t in ["t1", "t2", "t3", "t4"] {
        only(&es, &format!("a.T.{t}"), "m", &["a.A.B.m medium"]);
    }
    let es = edges(&graph(
        &[(
            "a.groovy",
            r##"class A { static class B { void m(){} } }
class Z { void m(){} }
class C { A.B mk(){ null }
 void c(){ A.B x = mk(); x.m() }
 void p(A.B x){ x.m() } }
"##,
        )],
        &[],
    ));
    only(&es, "C.c", "m", &["A.B.m high"]);
    only(&es, "C.p", "m", &["A.B.m high"]);
    let es = edges(&graph(
        &[(
            "b.cs",
            r##"using P;
class C { void A(){ foreach (A.B x in l) x.M(); }
 void I(object o){ if (o is A.B y) y.M(); }
 void Ct(){ try{}catch(A.B e){ e.M(); } }
 void Us(){ using (A.B u = q) { u.M(); } }
 void O(){ f(out A.B w); w.M(); }
 void G(){ A.G<int> g = q; g.M(); } }
namespace P { class A { public class B { public void M(){} } public class G<T> { public void M(){} } } class A2 { public class B { public void M(){} } } }
"##,
        )],
        &[],
    ));
    for t in ["A", "I", "Ct", "Us", "O"] {
        only(&es, &format!("C.{t}"), "M", &["P.A.B.M medium"]);
    }
    let es = edges(&graph(
        &[(
            "a.py",
            r##"class A:
    class B:
        def m(self): pass
class Z:
    def m(self): pass
def mk() -> A.B: ...
def c():
    x: A.B = mk2()
    x.m()
def p(x: A.B):
    x.m()
"##,
        )],
        &[],
    ));
    only(&es, "a.c", "m", &["a.A.B.m high"]);
    let es = edges(&graph(
        &[
            (
                "go.mod",
                r##"module ex.com/m
"##,
            ),
            (
                "a/a.go",
                r##"package a
type B struct{}
func (b *B) M() {}
"##,
            ),
            (
                "z/z.go",
                r##"package z
type B struct{}
func (b *B) M() {}
"##,
            ),
            (
                "c/c.go",
                r##"package c
import "ex.com/m/a"
func mk() any { return nil }
func C() { var x *a.B = nil; x.M() }
func P(x *a.B) { x.M() }
"##,
            ),
        ],
        &[],
    ));
    only(&es, "c.C", "M", &["a.B.M high"]);
}

/// `new Utils()` of a script file: its functions carry no class.
#[test]
fn a_groovy_script_instance_still_reaches_the_scripts_functions() {
    let es = edges(&graph(
        &[
            ("src/p/Utils.groovy", "package p\ndef stash(x) { x }\n"),
            (
                "src/p/C.groovy",
                "package p\nclass C { void c(){ def u = new Utils(); u.stash(1) } }\n",
            ),
        ],
        &[],
    ));
    only(&es, "p.C.c", "stash", &["p.stash medium"]);
}

#[test]
fn a_java_or_kotlin_copy_has_the_type_of_what_it_copies() {
    let es = edges(&graph(
        &[(
            "A.java",
            r##"class D { void m(){} }
class Z { void m(){} }
class P { protected D inh; }
class C extends P { D d; Z z;
 void a(){ var x = this.d; x.m(); }
 void b(){ final var x = d; x.m(); }
 void i(){ var x = this.inh; x.m(); }
 void j(){ var x = inh; x.m(); }
 void sh(){ var d = this.z; d.m(); }
 void pc(D p){ var x = p; x.m(); }
 void lc(){ D p = null; var x = p; x.m(); }
}
"##,
        )],
        &[],
    ));
    for m in ["a", "b", "i", "j", "pc", "lc"] {
        only(&es, &format!("C.{m}"), "m", &["D.m high"]);
    }
    only(&es, "C.sh", "m", &["Z.m high"]);
    let es = edges(&graph(
        &[(
            "A.kt",
            r##"class D { fun m(){} }
class Z { fun m(){} }
open class P { protected var inh: D? = null }
class C(var d: D?, val z: Z) : P() {
 private var e: D? = null
 fun a(){ val x = this.d!!; x.m() }
 fun b(){ val d = d; d?.m() }
 fun c(){ var x = this.d; x?.m() }
 fun e1(){ val e = e ?: return; e.m() }
 fun i(){ val x = this.inh!!; x.m() }
 fun j(){ val x = inh ?: return; x.m() }
 fun p(q: D?){ val x = q ?: return; x.m() }
 fun s(){ val d = this.z; d.m() }
 fun o(){ val x = other(); x.m() }
 fun k(){ val x = d ?: throw IllegalStateException(); x.m() }
}
"##,
        )],
        &[],
    ));
    for m in ["a", "b", "c", "e1", "i", "j", "p", "k"] {
        only(&es, &format!("C.{m}"), "m", &["D.m high"]);
    }
    only(&es, "C.s", "m", &["Z.m high"]);
    // Near miss: a call's result is no copy.
    only(&es, "C.o", "m", &["D.m medium", "Z.m medium"]);
}

#[test]
fn a_copy_in_the_other_languages() {
    for (file, body, callers, want) in [
        (
            "a.cs",
            r##"class D { public void M(){} }
class Z { public void M(){} }
class C { D _d; void A(){ var x = this._d; x.M(); } void B(){ var x = _d; x.M(); } void Pp(D p){ var x = p; x.M(); } }
"##,
            &["C.A", "C.B", "C.Pp"][..],
            "D.M high",
        ),
        (
            "a.swift",
            r##"class D { func m(){} }
class Z { func m(){} }
class C { var d: D?
 var e: D = D()
 func a(){ let x = self.e; x.m() }
 func b(){ guard let d = d else { return }; d.m() }
 func c(){ if let x = self.d { x.m() } }
 func c2(){ if let d { d.m() } }
 func f(){ let x = self.d!; x.m() } }
"##,
            &["C.a", "C.b", "C.c", "C.c2", "C.f"][..],
            "D.m high",
        ),
        (
            "a.ts",
            r##"class D { m(){} }
class Z { m(){} }
class C { private d: D; e?: D;
 a(){ const x = this.d; x.m(); }
 b(){ const { d } = this; d.m(); }
 c(){ const x = this.e!; x.m(); }
 p(q: D){ const x = q; x.m(); } }
"##,
            &["C.a", "C.b", "C.c", "C.p"][..],
            "D.m high",
        ),
        (
            "a.php",
            r##"<?php
class D { function m(){} }
class Z { function m(){} }
class C { private D $d; function a(){ $x = $this->d; $x->m(); } function p(D $q){ $x = $q; $x->m(); } }
"##,
            &["C.a", "C.p"][..],
            "D.m high",
        ),
        (
            "a.py",
            r##"class D:
    def m(self): pass
class Z:
    def m(self): pass
class C:
    def __init__(self, d: D):
        self.d = d
        self.e = D()
    def a(self):
        x = self.d
        x.m()
    def b(self):
        x = self.e
        x.m()
"##,
            &["a.C.b"][..],
            "a.D.m high",
        ),
        (
            "a.groovy",
            r##"class D { void m(){} }
class Z { void m(){} }
class C { D d
 void c(){ def x = this.d; x.m() }
 void b(){ def x = d
 x.m() } }
"##,
            &["C.b", "C.c"][..],
            "D.m medium",
        ),
    ] {
        let es = edges(&graph(&[(file, body)], &[]));
        for c in callers {
            let m = want.split(' ').next().and_then(|d| d.rsplit('.').next());
            only(&es, c, m.unwrap(), &[want]);
        }
    }
}

/// `import a.b.f as g` binds `g` to `a.b.f`, and not `f`; another
/// package's `f`, `C1` and even a class named like the alias stay apart.
#[test]
fn a_kotlin_import_alias_is_what_it_imports() {
    let es = edges(&graph(
        &[
            (
                "a.kt",
                r##"package a.b
fun f() {}
class C1 {
 fun m(){}
 companion object {
 fun s(){}
 }
}
object O { fun om(){} }
fun String.ext() {}
enum class En { X }
"##,
            ),
            (
                "b.kt",
                r##"package c
import a.b.f as g
import a.b.C1 as C2
import a.b.O as P
import a.b.O.om as pm
import a.b.ext as gx
import ext.lib.h as hh
fun c1() { g() }
fun c2() { val c = C2(); c.m() }
fun c3() { C2.s() }
fun c4(c: C2) { c.m() }
fun c5() { P.om() }
fun c6() { pm() }
fun c7() { "a".gx() }
fun c8() { hh() }
class K { val c: C2 = C2()
 fun c9() { c.m() } }
class S : C2() { fun q() { m() } }
"##,
            ),
            (
                "z.kt",
                r##"package z
fun f() {}
class C1 {
 fun m(){}
 companion object {
 fun s(){}
 }
}
object O { fun om(){} }
fun String.ext() {}
fun Int.gx() {}
class C2 { fun m(){} }
"##,
            ),
        ],
        &[],
    ));
    only(&es, "c.c1", "f", &["a.b.f high"]);
    only(&es, "c.c2", "C1", &["a.b.C1 high"]);
    only(&es, "c.c2", "m", &["a.b.C1.m high"]);
    only(&es, "c.c3", "s", &["a.b.C1.s high"]);
    only(&es, "c.c4", "m", &["a.b.C1.m high"]);
    only(&es, "c.c5", "om", &["a.b.O.om high"]);
    only(&es, "c.c6", "om", &["a.b.O.om high"]);
    only(&es, "c.c7", "ext", &["a.b.ext high"]);
    only(&es, "c.K.c9", "m", &["a.b.C1.m high"]);
}

#[test]
fn a_groovy_import_alias_is_what_it_imports() {
    let es = edges(&graph(
        &[
            (
                "a/F.groovy",
                r##"package a
class F { static void s(){}
 void m(){} }
"##,
            ),
            (
                "z/F.groovy",
                r##"package z
class F { static void s(){}
 void m(){} }
"##,
            ),
            (
                "b.groovy",
                r##"import a.F as G
import static a.F.s as t
class K { void c1(){ G.s() }
 void c2(){ def x = new G(); x.m() }
 void c3(G g){ g.m() }
 void c4(){ t() } }
"##,
            ),
        ],
        &[],
    ));
    only(&es, "K.c1", "s", &["a.F.s high"]);
    only(&es, "K.c2", "m", &["a.F.m high"]);
    only(&es, "K.c3", "m", &["a.F.m high"]);
    only(&es, "K.c4", "s", &["a.F.s high"]);
}

/// `use crate::a::f as g` beside an inline `mod z { pub fn g() }`: the
/// alias, not the module's own `g`.
#[test]
fn a_rust_use_alias_beats_another_inline_modules_item() {
    let es = edges(&graph(
        &[
            (
                "Cargo.toml",
                r##"[package]
name="k"
version="0.1.0"
"##,
            ),
            (
                "src/lib.rs",
                r##"pub mod a { pub fn f(){} pub struct E; impl E { pub fn m(&self){} pub fn s() -> E { E } } }
pub mod z { pub fn g(){} pub struct H; impl H { pub fn m(&self){} pub fn s() -> H { H } } }
use crate::a::{f as g, E as H};
pub fn c1(){ g(); }
pub fn c2(){ let x = H::s(); x.m(); }
pub fn c3(h: H){ h.m(); }
"##,
            ),
        ],
        &[],
    ));
    only(&es, "k.c1", "f", &["k.a.f high"]);
    only(&es, "k.c1", "g", &[]);
    only(&es, "k.c2", "s", &["k.a.E.s high"]);
    only(&es, "k.c2", "m", &["k.a.E.m high"]);
    only(&es, "k.c3", "m", &["k.a.E.m high"]);
}

/// Near misses: a JavaScript `let` or a twice-written PHP variable may hold another
/// value by the call, and a local with a written type is that type's.
#[test]
fn a_variable_that_may_change_is_no_copy() {
    let es = edges(&graph(
        &[
            (
                "a.js",
                "class D { m(){} }\nclass Z { m(){} }\nclass C { constructor(){ this.d = new D(); }\n a(){ let x = this.d; x = q(); x.m(); } }\n",
            ),
            (
                "b.php",
                "<?php\nclass E { function n(){} }\nclass Y { function n(){} }\nclass F { private E $d; function a(){ $x = $this->d; $x = q(); $x->n(); } }\n",
            ),
            (
                "G.java",
                "class H { void k(){} }\nclass I extends H { void k(){} }\nclass G { I d; void a(){ H x = this.d; x.k(); } }\n",
            ),
        ],
        &[],
    ));
    assert!(!es.contains("C.a -> D.m high"), "{es:#?}");
    assert!(!es.contains("F.a -> E.n high"), "{es:#?}");
    only(&es, "G.a", "k", &["H.k high"]);
}

/// The externals report reads the same scopes: `u`'s `x` has no known
/// type, so its call is no call of the library `a`'s `x` comes from.
#[test]
fn externals_do_not_read_another_functions_local() {
    for (file, body) in [
        (
            "A.java",
            "import org.ext.Foo;\nclass A { void a(){ Foo x = new Foo(); x.bar(); }\n void u(){ var x = q.r(); x.baz(); } }\n",
        ),
        (
            "a.kt",
            "import org.ext.Foo\nclass A { fun a(){ val x = Foo(); x.bar() }\n fun u(){ val x = q.r(); x.baz() } }\n",
        ),
        (
            "a.cs",
            "using Ext.Lib;\nclass A { void a(){ Foo x = new Foo(); x.bar(); }\n void u(){ var x = q.r(); x.baz(); } }\n",
        ),
        (
            "a.groovy",
            "import org.ext.Foo\nclass A { void a(){ Foo x = new Foo(); x.bar() }\n void u(){ def x = q.r(); x.baz() } }\n",
        ),
        (
            "a.py",
            "from ext.lib import Foo\ndef a():\n    x = Foo()\n    x.bar()\ndef u():\n    x = q.r()\n    x.baz()\n",
        ),
        (
            "a.ts",
            "import { Foo } from \"ext-lib\";\nfunction a(){ const x = new Foo(); x.bar(); }\nfunction u(){ const x = q.r(); x.baz(); }\n",
        ),
    ] {
        let es = edges(&graph(&[(file, body)], &["--externals=all"]));
        let has = |s: &str| es.iter().any(|e| e.contains(s));
        assert!(has("Foo.bar "), "{file}: {es:#?}");
        assert!(!has("Foo.baz "), "{file}: {es:#?}");
    }
}

/// A copy named like the member it reads (`e = self.e`) is a local of the
/// member's type, whatever another method's local of the name holds
/// (`m2`), until it is given another value (`m3`). Java, Kotlin, C# and
/// Swift give the local a declared type, which a later value keeps.
/// Go types no field selector, so its copies stay untyped.
#[test]
fn a_copy_named_like_its_member() {
    let cases: &[(&str, &str, &str, &str, &[&str])] = &[
        (
            "m.py",
            "class A:\n    def run(self): pass\nclass B:\n    def run(self): pass\nclass C:\n    def __init__(self):\n        self.e = A()\n    def m1(self):\n        e = self.e\n        e.run()\n    def m2(self):\n        e = B()\n        e.run()\n    def m3(self):\n        e = self.e\n        e = B()\n        e.run()\n",
            "m.C",
            "m.A.run high",
            &["m.B.run high"],
        ),
        (
            "m.ts",
            "class A { run() {} } class B { run() {} }\nclass C { e = new A();\n m1() { const e = this.e; e.run(); }\n m2(e: B) { e.run(); }\n m3() { let e = this.e; e = new B(); e.run(); }\n m4() { let e = this.e; e.run(); } }\n",
            "C",
            "A.run high",
            &["A.run medium", "B.run medium"],
        ),
        (
            "M.java",
            "class A { void run() {} } class B extends A { void run() {} }\nclass C { A e = new A();\n void m1() { var e = this.e; e.run(); }\n void m2(B e) { e.run(); } }\n",
            "C",
            "A.run high",
            &[],
        ),
        (
            "m.kt",
            "package m\nclass A { fun run() {} }\nclass B { fun run() {} }\nclass C(val e: A) {\n fun m1() { val e = this.e; e.run() }\n fun m2(e: B) { e.run() } }\n",
            "m.C",
            "m.A.run high",
            &[],
        ),
        (
            "m.groovy",
            "class A { void run() {} }\nclass B { void run() {} }\nclass C { A e\n void m1() { def e = this.e; e.run() }\n void m2(B e) { e.run() }\n void m3() { def e = this.e; e = new B(); e.run() } }\n",
            "C",
            "A.run medium",
            &[],
        ),
        (
            "m.cs",
            "class A { public void run() {} } class B { public void run() {} }\nclass C { A e = new A();\n void m1() { var e = this.e; e.run(); }\n void m2(B e) { e.run(); } }\n",
            "C",
            "A.run high",
            &[],
        ),
        (
            "m.swift",
            "class A { func run() {} }\nclass B { func run() {} }\nclass C { let e: A = A()\n func m1() { let e = self.e; e.run() }\n func m2(e: B) { e.run() } }\n",
            "C",
            "A.run high",
            &[],
        ),
        (
            "m.php",
            "<?php\nclass A { function run() {} } class B { function run() {} }\nclass C { private A $e;\n function m1() { $e = $this->e; $e->run(); }\n function m2(B $e) { $e->run(); }\n function m3() { $e = $this->e; $e = new B(); $e->run(); } }\n",
            "C",
            "A.run high",
            &[],
        ),
        (
            "src/lib.rs",
            "pub struct A; impl A { fn run(&self) {} }\npub struct B; impl B { fn run(&self) {} }\npub struct C { e: A }\nimpl C { fn m1(self) { let e = self.e; e.run(); }\n fn m2(&self, e: B) { e.run(); }\n fn m3(self) { let e = self.e; let e = B {}; e.run(); } }\n",
            "crate.C",
            "crate.A.run high",
            &["crate.B.run high"],
        ),
    ];
    for (file, src, class, m1, m3) in cases {
        let es = edges(&graph(&[(file, src)], &[]));
        let b = m1.replace("A.run", "B.run").replace("medium", "high");
        only(&es, &format!("{class}.m1"), "run", &[m1]);
        only(&es, &format!("{class}.m2"), "run", &[&b]);
        if !m3.is_empty() {
            only(&es, &format!("{class}.m3"), "run", m3);
        }
        assert!(
            !es.iter()
                .any(|e| e.starts_with(&format!("{class}.m3 "))
                    && e.ends_with("A.run high")),
            "{file}: {es:#?}"
        );
    }
}

/// `const load = this.load; load()` calls the member, never the file's
/// function of that name; the languages where a bare name already means
/// the member are above.
#[test]
fn a_member_read_under_its_own_name_calls_the_member() {
    for (file, src, caller, want) in [
        (
            "m.js",
            "function load() {}\nclass C { load() {}\n g() { const load = this.load; load(); } }\n",
            "C.g",
            "C.load high",
        ),
        (
            "m.ts",
            "function load() {}\nclass C { load() {}\n g() { const load = this.load; load(); } }\n",
            "C.g",
            "C.load high",
        ),
        (
            "m.py",
            "def load(): pass\nclass C:\n    def load(self): pass\n    def g(self):\n        load = self.load\n        load()\n",
            "m.C.g",
            "m.C.load high",
        ),
        // Another object's member is another name for a module's function.
        (
            "n.js",
            "function load() {}\nfunction g(M) { const load = M.load; load(); }\n",
            "g",
            "load high",
        ),
    ] {
        let es = edges(&graph(&[(file, src)], &[]));
        only(&es, caller, "load", &[want]);
    }
}
