//! Java calls settled by declared types (`cgg_resolve::java_types`): chains,
//! elements of arrays and collections, lambda parameters, overloads by
//! argument type, and values of types the tree does not declare.
//!
//! Each test lists every edge of its tree, so a call that must *not* bind
//! is checked by its absence.

use assert_cmd::Command;
use std::fs;
use tempfile::TempDir;

fn run(files: &[(&str, &str)], args: &[&str]) -> (TempDir, serde_json::Value) {
    let tmp = TempDir::new().unwrap();
    for (p, body) in files {
        let path = tmp.path().join(p);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, body).unwrap();
    }
    let out = Command::cargo_bin("cgg")
        .unwrap()
        .args(["-t", "json"])
        .args(args)
        .arg(tmp.path())
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    (tmp, serde_json::from_slice(&out.stdout).unwrap())
}

/// Every edge as `caller > callee:line of its definition`, with ` ?` after
/// one that is not `high`; sorted, one per edge.
fn edges(files: &[(&str, &str)]) -> Vec<String> {
    let (_tmp, g) = run(files, &["--no-entry-nodes"]);
    let node = |id: &serde_json::Value| g["callables"][id.as_str().unwrap()].clone();
    let mut v: Vec<String> = g["edges"]
        .as_array()
        .unwrap()
        .iter()
        .map(|e| {
            let (src, dst) = (node(&e["src"]), node(&e["dst"]));
            format!(
                "{} > {}:{}{}",
                src["qualified_name"].as_str().unwrap(),
                dst["qualified_name"].as_str().unwrap(),
                dst["start_line"],
                if e["confidence"] == "high" { "" } else { " ?" }
            )
        })
        .collect();
    v.sort();
    v.dedup();
    v
}

#[track_caller]
fn check(files: &[(&str, &str)], want: &[&str]) {
    let mut want: Vec<String> = want.iter().map(|s| (*s).to_string()).collect();
    want.sort();
    assert_eq!(edges(files), want);
}

const A: (&str, &str) = (
    "p/A.java",
    "package p;
public class A {
  public void fin() {}
  public A w() { return this; }
  public B o() { return null; }
}",
);
const B: (&str, &str) = (
    "p/B.java",
    "package p;
public class B {
  public void fin() {}
}",
);

#[test]
fn chains_are_typed_by_declared_results_and_fields() {
    check(
        &[
            (
                "p/Svc.java",
                "package p;
public class Svc {
  public static Svc of() { return null; }
  public void run() {}
  Svc fld;
}",
            ),
            (
                "p/Oth.java",
                "package p;
public class Oth { public void run() {} }",
            ),
            (
                "p/U.java",
                "package p;
public class U {
  Svc fld;
  Svc make() { return null; }
  void a() { Svc.of().run(); }
  void b(U u) { u.fld.run(); }
  void c() { this.make().run(); }
  void d() { fld.fld.fld.run(); }
  void e(boolean q, Svc m, Svc n) { (q ? m : n).run(); }
}",
            ),
        ],
        &[
            "p.U.a > p.Svc.of:3",
            "p.U.a > p.Svc.run:4",
            "p.U.b > p.Svc.run:4",
            "p.U.c > p.U.make:4",
            "p.U.c > p.Svc.run:4",
            "p.U.d > p.Svc.run:4",
            "p.U.e > p.Svc.run:4",
        ],
    );
}

#[test]
fn elements_have_the_type_the_container_declares() {
    check(
        &[
            A,
            B,
            (
                "p/U.java",
                "package p;
import java.util.*;
public class U {
  void a(A[] arr) { arr[0].fin(); }
  void b(List<A> els) { els.get(0).fin(); }
  void c(Map<String, B> m) { m.get(\"x\").fin(); }
  void d(A a) { a.w().o().fin(); }
  void e(Map<String, List<A>> m) { for (var l : m.values()) for (var a : l) a.fin(); }
  void f(Map<String, B> m) { for (var e : m.entrySet()) e.getValue().fin(); }
  void g(Object o) { ((A) o).fin(); }
  void h(Optional<B> b) { b.get().fin(); }
  void i(A... xs) { xs[0].fin(); }
}",
            ),
        ],
        &[
            "p.U.a > p.A.fin:3",
            "p.U.b > p.A.fin:3",
            "p.U.c > p.B.fin:3",
            "p.U.d > p.A.w:4",
            "p.U.d > p.A.o:5",
            "p.U.d > p.B.fin:3",
            "p.U.e > p.A.fin:3",
            "p.U.f > p.B.fin:3",
            "p.U.g > p.A.fin:3",
            "p.U.h > p.B.fin:3",
            "p.U.i > p.A.fin:3",
        ],
    );
}

#[test]
fn an_unknown_element_still_fans_out() {
    check(
        &[
            A,
            B,
            (
                "p/U.java",
                "package p;
import java.util.*;
import x.y.Lib;
public class U {
  void a(List raw) { raw.get(0).fin(); }
  void b(Lib<A> lib) { lib.get().fin(); }
  void c(List<?> l) { l.get(0).fin(); }
  void d(List<String> l) { l.get(0).fin(); }
  <T> void e(List<T> l) { l.get(0).fin(); }
  <T extends A> void f(List<T> l) { l.get(0).fin(); }
}",
            ),
        ],
        &[
            "p.U.a > p.A.fin:3 ?",
            "p.U.a > p.B.fin:3 ?",
            "p.U.b > p.A.fin:3 ?",
            "p.U.b > p.B.fin:3 ?",
            "p.U.c > p.A.fin:3 ?",
            "p.U.c > p.B.fin:3 ?",
            "p.U.f > p.A.fin:3",
        ],
    );
}

#[test]
fn a_map_entry_is_not_the_trees_entry() {
    let entry = (
        "e/Entry.java",
        "package e;
public class Entry { public Object getKey() { return null; } }",
    );
    check(
        &[
            entry,
            (
                "e/U.java",
                "package e;
import java.util.Map;
public class U {
  void a(Map.Entry<String, String> x) { x.getKey(); }
  void b(Entry x) { x.getKey(); }
}",
            ),
            (
                "f/U.java",
                "package f;
import java.util.*;
public class U {
  void a(Map<String, String> m) { for (Map.Entry<String, String> x : m.entrySet()) x.getKey(); }
}",
            ),
        ],
        &["e.U.b > e.Entry.getKey:2"],
    );
}

#[test]
fn nested_types_and_names_of_the_jdk_are_read_in_scope() {
    check(
        &[
            (
                "p/Out.java",
                "package p;
public class Out {
  static class Entry { void go() {} Entry next; }
  class Iterator { Entry next() { return null; } }
  Iterator it() { return null; }
  void q() { it().next().next.go(); }
}",
            ),
            (
                "p/Z.java",
                "package p;
public class Z { void go() {} }",
            ),
            (
                "q/U.java",
                "package q;
import java.util.*;
import p.Out;
public class U {
  void a(Out o) { o.it().next().go(); }
  void b(Iterator<Out.Entry> i) { i.next().go(); }
}",
            ),
        ],
        &[
            "p.Out.q > p.Out.it:5",
            "p.Out.q > p.Out.Iterator.next:4",
            "p.Out.q > p.Out.Entry.go:3",
            "q.U.a > p.Out.it:5",
            "q.U.a > p.Out.Iterator.next:4",
            "q.U.a > p.Out.Entry.go:3",
            "q.U.b > p.Out.Entry.go:3",
        ],
    );
}

#[test]
fn lambda_parameters_have_the_element_type() {
    check(
        &[
            A,
            B,
            (
                "p/U.java",
                "package p;
import java.util.*;
import java.util.stream.*;
public class U {
  void a(List<A> l) { l.stream().filter(x -> x != null).map(x -> x.o()).forEach(y -> y.fin()); }
  void b(Optional<A> o) { o.map(A::o).ifPresent(y -> { y.fin(); }); }
  void c(Map<String, B> m) { m.forEach((k, v) -> v.fin()); }
  void d(List<A> l) { l.stream().collect(Collectors.toMap(x -> x.w(), x -> x)).keySet().forEach(x -> x.fin()); }
  void e(A[] l) { Arrays.stream(l).sorted(Comparator.comparing(x -> x.w())).findFirst().get().fin(); }
}",
            ),
        ],
        &[
            "p.U.a > p.A.o:5",
            "p.U.a > p.B.fin:3",
            "p.U.b > p.B.fin:3",
            "p.U.c > p.B.fin:3",
            "p.U.d > p.A.w:4",
            "p.U.d > p.A.fin:3",
            "p.U.e > p.A.w:4",
            "p.U.e > p.A.fin:3",
        ],
    );
}

#[test]
fn a_value_of_an_outside_type_binds_nothing_of_the_tree() {
    check(
        &[
            (
                "p/Using.java",
                "package p;
public class Using { public int zorp() { return 1; } }",
            ),
            (
                "p/U.java",
                "package p;
import org.ext.Node;
class U {
  void a(Node n) { n.parent().zorp(); }
  void b(Node n) { var x = n.parent(); x.zorp(); }
  void c(Node n) { n.kid.zorp(); }
  void d(Unk n) { n.parent().zorp(); }
}",
            ),
        ],
        &["p.U.d > p.Using.zorp:2 ?"],
    );
}

#[test]
fn generics_carry_their_arguments_through_bases_and_methods() {
    check(
        &[
            A,
            B,
            (
                "p/Box.java",
                "package p;
public class Box<T> {
  public T get() { return null; }
  static <X> Box<X> of(X x) { return null; }
}",
            ),
            (
                "p/ABox.java",
                "package p;
public class ABox extends Box<A> { }",
            ),
            (
                "p/U.java",
                "package p;
public class U {
  void a(Box<A> b) { b.get().fin(); }
  void b(ABox b) { b.get().fin(); }
  void c(B x) { Box.of(x).get().fin(); }
}",
            ),
        ],
        &[
            "p.U.a > p.Box.get:3",
            "p.U.a > p.A.fin:3",
            "p.U.b > p.Box.get:3",
            "p.U.b > p.A.fin:3",
            "p.U.c > p.Box.of:4",
            "p.U.c > p.Box.get:3",
            "p.U.c > p.B.fin:3",
        ],
    );
}

#[test]
fn overloads_are_picked_by_argument_type() {
    check(
        &[
            (
                "p/Q.java",
                "package p;
public class Q {}",
            ),
            (
                "p/R.java",
                "package p;
public class R extends Q {}",
            ),
            (
                "p/Base.java",
                "package p;
public class Base {
  public void s(String a) {}
  public void s(Q q) {}
  public void n(int a) {}
  public void n(long a) {}
}",
            ),
            (
                "p/D.java",
                "package p;
public class D extends Base {
  public void s(Q q) {}
  public void n(long a) {}
}",
            ),
            (
                "p/U.java",
                "package p;
public class U {
  void a(D d) { d.s(\"x\"); }
  void b(D d, R r) { d.s(r); }
  void c(D d) { d.n(1); }
  void e(D d) { d.n(1L); }
  void f(D d) { d.s(null); }
}",
            ),
        ],
        &[
            "p.U.a > p.Base.s:3",
            "p.U.b > p.D.s:3",
            "p.U.c > p.Base.n:5",
            "p.U.e > p.D.n:4",
            "p.U.f > p.D.s:3 ?",
            "p.U.f > p.Base.s:3 ?",
        ],
    );
}

#[test]
fn a_list_of_arguments_is_tried_after_the_fixed_ones() {
    check(
        &[
            A,
            B,
            (
                "p/L.java",
                "package p;
import java.util.List;
public class L {
  static L of() { return null; }
  L log(String m, Object... o) { return this; }
  L log(Throwable t, String m) { return this; }
  L in(A... all) { return this; }
  L in(List<A> all) { return this; }
}",
            ),
            (
                "p/U.java",
                "package p;
import java.util.*;
public class U {
  void a(String s) { L.of().log(\"x\", s); }
  void b(A x, A[] y) { L.of().in(x).in(y).in(x, x); }
  void c(A x) { L.of().in(List.of(x)); }
  void d() { L.of().in(new ArrayList<>()); }
}",
            ),
        ],
        &[
            "p.U.a > p.L.of:4",
            "p.U.a > p.L.log:5",
            "p.U.b > p.L.of:4",
            "p.U.b > p.L.in:7",
            "p.U.c > p.L.of:4",
            "p.U.c > p.L.in:8",
            "p.U.d > p.L.of:4",
            "p.U.d > p.L.in:8",
        ],
    );
}

/// An operator's result, a caught error and a type of the JDK pick the
/// overload that takes them.
#[test]
fn operators_and_errors_pick_an_overload() {
    check(
        &[
            (
                "p/L.java",
                "package p;
import org.ext.Marker;
public class L {
  static L of() { return null; }
  L log(String m, Object... o) { return this; }
  L log(Marker t, String m) { return this; }
  L log(Throwable t, String m) { return this; }
  L is(boolean c, String m) { return this; }
  L is(int c, String m) { return this; }
  L is(long c, String m) { return this; }
}",
            ),
            (
                "p/U.java",
                "package p;
import java.io.*;
public class U {
  int n; long l;
  void a(Object o) { try { } catch (IOException e) { L.of().log(e, \"x\"); } }
  void b() { L.of().log(\"x\" + n, \"y\"); }
  void c() { L.of().is(n > 0, \"y\"); }
  void d() { L.of().is(n + 1, \"y\"); }
  void e() { L.of().is(n * l, \"y\"); }
  void f(Unk u) { L.of().is(u.v() + 1, \"y\"); }
  void g() { (\"a\" + n).log(\"x\"); }
}",
            ),
        ],
        &[
            "p.U.a > p.L.log:7",
            "p.U.a > p.L.of:4",
            "p.U.b > p.L.log:5",
            "p.U.b > p.L.of:4",
            "p.U.c > p.L.is:8",
            "p.U.c > p.L.of:4",
            "p.U.d > p.L.is:9",
            "p.U.d > p.L.of:4",
            "p.U.e > p.L.is:10",
            "p.U.e > p.L.of:4",
            "p.U.f > p.L.is:10 ?",
            "p.U.f > p.L.is:8 ?",
            "p.U.f > p.L.is:9 ?",
            "p.U.f > p.L.of:4",
        ],
    );
}

/// Two source roots each hold `q.Copy`: a file of the same root names its
/// own, one of a third root the nearest, which may be the wrong one.
#[test]
fn a_copied_class_is_read_in_its_own_source_root() {
    let copy = "package q;
public class Copy { static Copy of() { return null; } void go() {} }";
    let user = "package q;
class U { void a() { Copy.of().go(); } }";
    check(
        &[
            ("m/one/q/Copy.java", copy),
            ("m/one/q/U.java", user),
            ("n/two/q/Copy.java", copy),
            (
                "m/three/r/V.java",
                "package r;
import q.Copy;
class V { void a() { Copy.of().go(); } }",
            ),
        ],
        &[
            "q.U.a > q.Copy.of:2",
            "q.U.a > q.Copy.go:2",
            "r.V.a > q.Copy.of:2 ?",
            "r.V.a > q.Copy.go:2 ?",
        ],
    );
}

#[test]
fn an_interfaces_static_method_is_not_inherited() {
    check(
        &[
            (
                "p/I.java",
                "package p;
public interface I { static I of(Object o) { return null; } }",
            ),
            (
                "p/C.java",
                "package p;
public class C implements I { static C of(String s) { return null; } void go() {} }",
            ),
            (
                "p/U.java",
                "package p;
public class U { void a(String s) { C.of(z()).go(); } }",
            ),
        ],
        &["p.U.a > p.C.of:2", "p.U.a > p.C.go:2"],
    );
}

#[test]
fn a_file_that_does_not_parse_settles_nothing_wrong() {
    check(
        &[
            A,
            B,
            (
                "p/U.java",
                "package p;
public class U {
  void a(A a) { a.w().fin(); }
  void b( { ) }
}",
            ),
        ],
        &["p.U.a > p.A.w:4", "p.U.a > p.A.fin:3"],
    );
}

/// A field of an outside type may hold the class of the tree that
/// implements it: the search by name stays, at `medium`.
#[test]
fn an_outside_type_the_tree_implements_keeps_its_guess() {
    check(
        &[
            (
                "p/Impl.java",
                "package p;
import org.ext.Port;
public class Impl implements Port { public int ping() { return 1; } public int own() { return 1; } }",
            ),
            (
                "p/U.java",
                "package p;
import org.ext.Port; import org.ext.Node;
class U {
  void a(Port n) { n.self().ping(); }
  void b(Node n) { Port p = n.port(); n.port().ping(); }
  Port f; Node g;
  void c() { this.f.ping(); }
  void d() { this.g.ping(); }
}",
            ),
        ],
        &["p.U.c > p.Impl.ping:3 ?"],
    );
}

/// The forms a local's type comes from, each in a scope of its own.
#[test]
fn locals_and_patterns_are_read_where_they_are_in_scope() {
    check(
        &[
            (
                "p/A.java",
                "package p;
public class A { void fin() {} B b() { return null; } static A[] all; A[][] grid; }",
            ),
            (
                "p/B.java",
                "package p;
public class B { void fin() {} A a() { return null; } }",
            ),
            (
                "p/U.java",
                "package p;
public class U {
  A x;
  void a(B x) { x.a().fin(); }
  void b() { { B x = null; x.a().fin(); } x.b().fin(); }
  void c() { A.all[0].fin(); }
  void d() { for (var r : x.grid) for (var c : r) c.fin(); }
  void e(boolean q, A m, A n) { (q ? m : n).fin(); }
  void f(Object o) { if (o instanceof A y) { y.b().fin(); } }
  void g(Object o) { switch (o) { case B z -> z.a().fin(); default -> {} } }
}",
            ),
        ],
        &[
            "p.U.a > p.A.fin:2",
            "p.U.a > p.B.a:2",
            "p.U.b > p.A.b:2",
            "p.U.b > p.A.fin:2",
            "p.U.b > p.B.a:2",
            "p.U.b > p.B.fin:2",
            "p.U.c > p.A.fin:2",
            "p.U.d > p.A.fin:2",
            "p.U.e > p.A.fin:2",
            "p.U.f > p.A.b:2",
            "p.U.f > p.B.fin:2",
            "p.U.g > p.A.fin:2",
            "p.U.g > p.B.a:2",
        ],
    );
}

/// `--externals` names the type and the method, not the receiver's text.
#[test]
fn externals_name_the_type_of_a_receiver_that_is_an_expression() {
    let (_t, d) = run(
        &[(
            "p/U.java",
            "package p;
import java.util.*;
class U {
  Optional<String> first(String s) { return null; }
  void a() { first(
      \"x\").isPresent(); }
  void b(Map.Entry<String, String> e) { e.getKey(); }
}",
        )],
        &[
            "--externals=all",
            "--externals-format",
            "json",
            "--no-graph",
        ],
    );
    let mut got: Vec<&str> = Vec::new();
    for l in d["libraries"].as_array().unwrap() {
        for s in l["sites"].as_array().unwrap() {
            got.push(s["symbol"].as_str().unwrap());
        }
    }
    got.sort_unstable();
    assert_eq!(got, ["Map.Entry.getKey", "Optional.isPresent"]);
}

#[test]
fn bodies_of_anonymous_classes_and_enum_constants_are_live() {
    // Each body overrides a member of the class it stands in, or one of an
    // outside type (`Iterator`), and is called through that member.
    let src = "package p;
import java.util.Iterator;
interface Filter {
  Filter X = new Filter() {
    public int check(int a) { return one(a); }
  };
  static int one(int a) { return a; }
  int check(int a);
}
enum Api {
  RED { @Override int parse() { return two(); } };
  static int two() { return 2; }
  abstract int parse();
}
abstract class Base<T> implements Iterator<T> {
  T step() { return null; }
  public boolean hasNext() { return false; }
}
class Main {
  static Iterator<String> it() {
    return new Base<String>() {
      public String next() { return step(); }
      void nobody() {}
    };
  }
  public static void main(String[] a) {
    Filter.X.check(1);
    Api.valueOf(a[0]).parse();
    for (Iterator<String> i = it(); i.hasNext();) i.next();
  }
}
";
    let tmp = TempDir::new().unwrap();
    fs::write(tmp.path().join("Main.java"), src).unwrap();
    let out = Command::cargo_bin("cgg")
        .unwrap()
        .args(["--dead-code", "--dead-code-format", "json", "--no-graph"])
        .args(["--dead-code-confidence", "low"])
        .arg(tmp.path())
        .output()
        .unwrap();
    let doc: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    let dead: Vec<&str> = doc["findings"]
        .as_array()
        .unwrap()
        .iter()
        .map(|f| f["simple_name"].as_str().unwrap())
        .collect();
    assert_eq!(dead, ["nobody"]);
}
