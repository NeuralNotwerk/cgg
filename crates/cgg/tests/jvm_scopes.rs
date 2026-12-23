//! Which class a JVM type name means where it is written: nested
//! namesakes, dotted types, copies of a class, on-demand imports, classes
//! inherited through Scala, and constants in route annotations. Every case
//! has a namesake that must not be bound.

use std::fs;
use std::process::Command;

use assert_cmd::prelude::*;
use tempfile::TempDir;

type Files<'a> = &'a [(&'a str, &'a str)];

fn graph(files: Files<'_>) -> (TempDir, serde_json::Value) {
    let tmp = TempDir::new().unwrap();
    for (rel, body) in files {
        let p = tmp.path().join(rel);
        fs::create_dir_all(p.parent().unwrap()).unwrap();
        fs::write(p, body).unwrap();
    }
    let out = Command::cargo_bin("cgg")
        .unwrap()
        .args(["-t", "json", "-q", "--jobs", "1"])
        .arg(tmp.path())
        .assert()
        .success();
    let doc = serde_json::from_slice(&out.get_output().stdout).unwrap();
    (tmp, doc)
}

/// `src -> dst (confidence)` of every edge, sorted, repeats dropped.
fn edges(files: Files<'_>) -> Vec<String> {
    let (_tmp, doc) = graph(files);
    let name = |id: &serde_json::Value| {
        let c = &doc["callables"][id.as_str().unwrap()];
        c["qualified_name"].as_str().unwrap().to_string()
    };
    let mut out: Vec<String> = doc["edges"]
        .as_array()
        .unwrap()
        .iter()
        .map(|e| {
            format!(
                "{} -> {} ({})",
                name(&e["src"]),
                name(&e["dst"]),
                e["confidence"].as_str().unwrap()
            )
        })
        .collect();
    out.sort();
    out.dedup();
    out
}

#[test]
fn a_nested_class_is_named_only_where_it_is_in_scope() {
    let java = [
        (
            "p/Outer.java",
            "package p;\npublic class Outer {\n  static class C { static int st() { return 2; } }\n\
             \x20 int in() { return C.st(); }\n}\n\
             class Other {\n  int go() { return C.st(); }\n  int q() { return Outer.C.st(); }\n}\n\
             class Sub extends Outer { int inh() { return C.st(); } }\n",
        ),
        (
            "p/C.java",
            "package p;\npublic class C { public static int st() { return 1; } }\n",
        ),
    ];
    let groovy = java.map(|(p, t)| (p.replace(".java", ".groovy"), t.replace(';', "\n")));
    let groovy: Vec<(&str, &str)> = groovy
        .iter()
        .map(|(p, t)| (p.as_str(), t.as_str()))
        .collect();
    for files in [&java[..], &groovy] {
        assert_eq!(
            edges(files),
            [
                "p.Other.go -> p.C.st (high)",
                "p.Other.q -> p.Outer.C.st (high)",
                "p.Outer.in -> p.Outer.C.st (high)",
                "p.Sub.inh -> p.Outer.C.st (high)",
            ],
            "{}",
            files[0].0
        );
    }
}

/// A segment of the qualified name further out than the owner is a package
/// or an enclosing class: the lone method below it in the file is not what
/// a receiver of that name or type calls.
#[test]
fn a_receiver_is_no_package_and_no_enclosing_class() {
    let got = edges(&[
        (
            "p/filter/Lam.java",
            "package p.filter;\nimport java.util.List;\nclass Lam {\n\
             \x20 static void optimize(List<Dim> fs, boolean m) { fs.forEach(filter -> filter.optimize(m)); }\n}\n\
             interface Sel extends Look {\n\
             \x20 static boolean nil(Sel sel) { return sel.look(0) == 1; }\n\
             \x20 class NullSel implements Sel { public int look(int i) { return 1; } }\n}\n",
        ),
        (
            "p/filter/Look.java",
            "package p.filter;\npublic interface Look { int look(int i); }\n",
        ),
        (
            "p/kt/K.kt",
            "package p.kt\nclass C { companion object Factory { fun mk(): Int = 1 } }\n\
             class D {\n  fun a(kt: Any?) { C.mk(); kt.solo() }\n  fun solo() {}\n}\n",
        ),
    ]);
    assert_eq!(
        got,
        [
            "p.filter.Sel.nil -> p.filter.Look.look (high)",
            "p.kt.D.a -> p.kt.C.mk (high)",
        ]
    );
}

/// `Outer<?>.Inner<T>` is the inner class, in a parameter as in a local.
#[test]
fn a_member_type_of_a_generic_class_is_the_member() {
    let got = edges(&[(
        "p/R.java",
        "package p;\nclass R<D> {\n  R(R<?>.B<D> b) { b.env(); }\n\
         \x20 void f() { R<D>.B<D> l = null; l.env(); }\n\
         \x20 class B<O> { void env() {} }\n}\n",
    )]);
    assert_eq!(
        got,
        ["p.R.R -> p.R.B.env (high)", "p.R.f -> p.R.B.env (high)"]
    );
}

#[test]
fn a_dotted_type_of_the_package_is_certain() {
    let nested = "public static class X { public void m() {} }";
    let e = format!("package p;\npublic class E {{ {nested} }}\n");
    let f = format!("package p;\npublic class F {{ {nested} }}\n");
    let java = edges(&[
        ("p/E.java", &e),
        ("p/F.java", &f),
        (
            "p/U.java",
            "package p;\nclass U {\n  E.X f;\n  void a(E.X x) { x.m(); }\n  void b() { f.m(); }\n\
             \x20 void d() { E.X y = new E.X(); y.m(); }\n}\n",
        ),
    ]);
    let kotlin = edges(&[
        ("p/E.kt", "package p\nclass E { class X { fun m() {} } }\n"),
        ("p/F.kt", "package p\nclass F { class X { fun m() {} } }\n"),
        ("p/U.kt", "package p\nclass U { fun a(x: E.X) { x.m() } }\n"),
    ]);
    assert_eq!(
        java,
        [
            "p.U.a -> p.E.X.m (high)",
            "p.U.b -> p.E.X.m (high)",
            "p.U.d -> p.E.X.m (high)",
        ]
    );
    assert_eq!(kotlin, ["p.U.a -> p.E.X.m (high)"]);
}

/// `import a.*` names the types of package `a` whatever its last segment
/// is, and an anonymous class may inherit the type it writes.
#[test]
fn on_demand_imports_and_anonymous_classes_keep_their_types() {
    let got = edges(&[
        (
            "a/flows/In.java",
            "package a.flows;\npublic class In { public int id() { return 1; } }\n",
        ),
        (
            "a/Ctx.java",
            "package a;\npublic class Ctx { public static class In { public int id() { return 2; } } }\n",
        ),
        (
            "b/U.java",
            "package b;\nimport a.flows.*;\nclass U { int f(In in) { return in.id(); } }\n",
        ),
        (
            "a/Op.java",
            "package a;\npublic interface Op { void go(Rec r); interface Rec { void push(); } }\n",
        ),
        (
            "b/T.java",
            "package b;\nimport a.Op;\nclass T { Op mk() { return new Op() {\n\
             \x20 public void go(Rec r) { r.push(); }\n}; } }\n",
        ),
    ]);
    assert!(
        got.contains(&"b.U.f -> a.flows.In.id (high)".to_string()),
        "{got:#?}"
    );
    assert!(
        got.contains(&"b.T.go -> a.Op.Rec.push (high)".to_string()),
        "{got:#?}"
    );
    assert!(!got.iter().any(|e| e.contains("Ctx.In")), "{got:#?}");
}

#[test]
fn copies_of_a_class_tie_alike_for_constructions_and_static_calls() {
    let t = "package p;\npublic class T { public T(int a) {} public static T of() { return null; } }\n";
    let got = edges(&[
        ("v1/src/p/T.java", t),
        ("v2/src/p/T.java", t),
        (
            "app/src/q/A.java",
            "package q;\nimport p.T;\nclass A { void a() { new T(1); } void b() { T.of(); } }\n",
        ),
    ]);
    assert_eq!(got, ["q.A.a -> p.T.T (medium)", "q.A.b -> p.T.of (medium)"]);
    let (_tmp, doc) = graph(&[
        ("v1/src/p/T.java", t),
        ("v2/src/p/T.java", t),
        (
            "app/src/q/A.java",
            "package q;\nimport p.T;\nclass A { void a() { new T(1); } void b() { T.of(); } }\n",
        ),
    ]);
    assert_eq!(
        doc["edges"].as_array().unwrap().len(),
        4,
        "both copies, twice"
    );
}

#[test]
fn a_java_class_inherits_through_a_scala_class() {
    let got = edges(&[
        (
            "a/Results.java",
            "package a;\npublic class Results {\n  public static int ok(String s) { return 1; }\n\
             \x20 public int inst() { return 2; }\n}\n",
        ),
        (
            "a/Mid.scala",
            "package a\nabstract class Mid(x: Int) extends Results\n",
        ),
        (
            "a/Own.scala",
            "package a\nclass Own extends Results { override def inst(): Int = 4 }\n",
        ),
        (
            "b/Decoy.java",
            "package b;\npublic class Decoy {\n  public static int ok(String s) { return 9; }\n\
             \x20 public int inst() { return 9; }\n}\n",
        ),
        (
            "b/Ctl.java",
            "package b;\nimport a.Mid;\npublic class Ctl extends Mid {\n\
             \x20 int go() { return ok(\"x\"); }\n  int th() { return this.inst(); }\n}\n",
        ),
        (
            "b/Ctl2.java",
            "package b;\nimport a.Own;\npublic class Ctl2 extends Own { int over() { return inst(); } }\n",
        ),
    ]);
    assert!(
        got.contains(&"b.Ctl.go -> a.Results.ok (high)".to_string()),
        "{got:#?}"
    );
    assert!(
        got.contains(&"b.Ctl.th -> a.Results.inst (high)".to_string()),
        "{got:#?}"
    );
    assert!(!got.iter().any(|e| e.contains("Decoy")), "{got:#?}");
    // `Own` overrides it: never the overridden one.
    assert!(
        !got.contains(&"b.Ctl2.over -> a.Results.inst (high)".to_string()),
        "{got:#?}"
    );
}

#[test]
fn a_construction_of_a_class_without_a_constructor_says_so() {
    let tmp = TempDir::new().unwrap();
    let src = tmp.path().join("src");
    fs::create_dir_all(src.join("p")).unwrap();
    for (f, t) in [
        (
            "module-info.java",
            "module m { provides p.Svc with p.Impl; }\n",
        ),
        (
            "p/Svc.java",
            "package p;\npublic interface Svc { void run(); }\n",
        ),
        (
            "p/Impl.java",
            "package p;\npublic class Impl implements Svc { public void run() {} }\n",
        ),
    ] {
        fs::write(src.join(f), t).unwrap();
    }
    let metrics = tmp.path().join("audit.json");
    Command::cargo_bin("cgg")
        .unwrap()
        .args(["-q", "--metrics"])
        .arg(&metrics)
        .arg(&src)
        .assert()
        .success();
    let audit = fs::read_to_string(metrics).unwrap();
    assert!(audit.contains("class-without-explicit-init"), "{audit}");
}

/// The route each handler is entered by, `None` when it is named by the
/// handler.
fn routes(files: Files<'_>) -> Vec<String> {
    edges(files)
        .into_iter()
        .filter_map(|e| {
            let (src, dst) = e.split_once(" -> ")?;
            let route = src.strip_prefix("<framework-entry>::network::spring::")?;
            let own = dst.split(' ').next()?.rsplit('.').next()?;
            Some(format!("{own} {route}"))
        })
        .collect::<std::collections::BTreeSet<_>>()
        .into_iter()
        .collect()
}

#[test]
fn a_route_annotation_reads_constants_of_other_files() {
    let java = routes(&[
        (
            "c/Paths.java",
            "package c;\npublic final class Paths {\n  public static final String USERS = \"/users\";\n\
             \x20 public static final String BASE = \"/api\";\n\
             \x20 public static final String V = BASE + \"/v1\";\n\
             \x20 public static class In { public static final String BASE = \"/in\"; }\n}\n",
        ),
        (
            "d/Paths.java",
            "package d;\npublic final class Paths { public static final String BASE = \"/wrong\"; }\n",
        ),
        (
            "w/Ctl.java",
            "package w;\nimport c.Paths;\nimport static c.Paths.BASE;\n\
             import org.springframework.web.bind.annotation.*;\n\
             @RestController\n@RequestMapping(Paths.USERS)\npublic class Ctl {\n\
             \x20 static final String LOC = \"/loc\";\n\
             \x20 @GetMapping(Paths.BASE) public void a() {}\n\
             \x20 @GetMapping(Paths.BASE + \"/x\") public void b() {}\n\
             \x20 @GetMapping(BASE) public void c() {}\n\
             \x20 @GetMapping(LOC + \"/y\") public void d() {}\n\
             \x20 @PostMapping(value = Paths.V) public void e() {}\n\
             \x20 @GetMapping({Paths.In.BASE, \"/lit\"}) public void f() {}\n\
             \x20 @GetMapping(Gone.BASE + \"/z\") public void g() {}\n\
             \x20 @GetMapping(\"/lit\") public void h() {}\n}\n",
        ),
    ]);
    assert_eq!(
        java,
        [
            "a GetMapping(\"/users/api\")",
            "b GetMapping(\"/users/api/x\")",
            "c GetMapping(\"/users/api\")",
            "d GetMapping(\"/users/loc/y\")",
            "e PostMapping(\"/users/api/v1\")",
            "f GetMapping(\"/users/in\")",
            "g w.Ctl.g",
            "h GetMapping(\"/users/lit\")",
        ]
    );
    let kotlin = routes(&[
        (
            "c/Paths.kt",
            "package c\nobject Paths {\n  const val USERS = \"/users\"\n  const val BASE: String = \"/api\"\n}\n",
        ),
        (
            "w/Ctl.kt",
            "package w\nimport c.Paths\nimport org.springframework.web.bind.annotation.*\n\
             @RestController\n@RequestMapping(Paths.USERS)\nclass Ctl {\n\
             \x20 @GetMapping(Paths.BASE + \"/x\") fun a() {}\n}\n",
        ),
    ]);
    assert_eq!(kotlin, ["a GetMapping(\"/users/api/x\")"]);
}
