//! C++ classes end to end: which headers are C++, base chains through
//! classes with no member, unqualified lookup in a member body, and
//! constructions written as declarations.

use assert_cmd::cargo::cargo_bin_cmd;
use serde_json::Value;
use tempfile::TempDir;

fn graph(files: &[(&str, &str)]) -> Value {
    let dir = TempDir::new().unwrap();
    for (name, src) in files {
        std::fs::write(dir.path().join(name), src).unwrap();
    }
    let out = cargo_bin_cmd!("cgg")
        .args(["-t", "json"])
        .arg(dir.path())
        .output()
        .unwrap();
    assert!(out.status.success(), "{out:?}");
    serde_json::from_slice(&out.stdout).unwrap()
}

/// `src -> dst confidence`, sorted.
fn edges(files: &[(&str, &str)]) -> Vec<String> {
    let g = graph(files);
    let qn = |id: &Value| {
        g["callables"][id.as_str().unwrap()]["qualified_name"]
            .as_str()
            .unwrap()
            .to_string()
    };
    let mut v: Vec<String> = g["edges"]
        .as_array()
        .unwrap()
        .iter()
        .map(|e| {
            format!(
                "{} -> {} {}",
                qn(&e["src"]),
                qn(&e["dst"]),
                e["confidence"].as_str().unwrap()
            )
        })
        .collect();
    v.sort();
    v
}

#[test]
fn a_header_of_structs_with_inline_methods_is_cpp() {
    let user = ("b.cpp", "#include \"a.h\"\nvoid c(){ P p; p.wait(); }\n");
    for h in [
        "struct P { void wait(){} };\n",
        "class P { public: void wait(){} };\n",
        "#ifndef A\n#define A\nstruct P { void wait(){} int n; };\n#endif\n",
    ] {
        assert_eq!(edges(&[("a.h", h), user]), ["c -> P::wait high"], "{h}");
    }
}

#[test]
fn a_base_chain_passes_through_classes_with_no_member() {
    let e = edges(&[(
        "a.cpp",
        r#"
struct Base { void run(){} };
struct Mid : Base {};
struct Leaf : Mid { void c(){ run(); } };
struct Zz { void run(){} };
void f() { Leaf l; l.run(); Mid m; m.run(); }
"#,
    )]);
    assert_eq!(
        e,
        [
            "Leaf::c -> Base::run high",
            "f -> Base::run high",
            "f -> Base::run high",
        ]
    );
    // A macro in the class head, a template base, virtual and second bases,
    // a namespace.
    let e = edges(&[
        (
            "a.h",
            r#"
namespace n {
struct Other { void no(){} };
struct Base { void run(){} };
template <class T> struct Tpl : public Other, public virtual Base {};
class MY_EXPORT Mid final : public Tpl<int> {};
}
struct Zz { void run(){} };
"#,
        ),
        (
            "b.cpp",
            "#include \"a.h\"\nvoid f() { n::Mid m; m.run(); }\n",
        ),
    ]);
    assert_eq!(e, ["f -> n::Base::run high"]);
}

#[test]
fn a_second_class_of_the_name_keeps_a_typed_receiver_uncertain() {
    let files = |other: &str| {
        edges(&[
            (
                "a.h",
                "namespace a { struct Ref { bool ok(){ return true; } }; }\n",
            ),
            ("b.h", other),
            (
                "c.cpp",
                "#include \"a.h\"\n#include \"b.h\"\nvoid f(a::Ref r){ r.ok(); }\n",
            ),
        ])
    };
    assert_eq!(files("struct Q {};\n"), ["f -> a::Ref::ok high"]);
    assert_eq!(
        files("namespace b { struct Ref {}; }\n"),
        ["f -> a::Ref::ok medium"]
    );
}

#[test]
fn a_bare_call_binds_as_unqualified_lookup_does() {
    let base = "#pragma once\nnamespace z { struct Base { void run(int us=0); }; }\n";
    let body = "#include \"base.h\"\nvoid z::Base::run(int us){}\n";
    // A member the class inherits from another file hides an unrelated
    // member and a free function of the caller's own file.
    let e = edges(&[
        ("base.h", base),
        ("base.cpp", body),
        (
            "a.cpp",
            r#"
#include "base.h"
struct Zz { void run(){} };
static void run(){}
struct Leaf : z::Base { void c(){ run(); } };
void out(){ run(); }
"#,
        ),
    ]);
    assert_eq!(e, ["Leaf::c -> z::Base::run high", "out -> run medium"]);
    // The base's member is one candidate of thirteen, more than the cap,
    // until the scopes are walked: the class, its bases, the class around.
    let many: String = (0..12)
        .map(|i| format!("struct B{i} {{ void run(){{}} }};\n"))
        .collect();
    let many = format!("#pragma once\n{many}");
    let e = edges(&[
        ("base.h", base),
        ("base.cpp", body),
        ("many.h", many.as_str()),
        (
            "a.cpp",
            r#"
#include "base.h"
#include "many.h"
struct Mid : z::Base {};
struct Leaf : Mid { void c(); struct In { void d(); }; };
void Leaf::c(){ run(); }
void Leaf::In::d(){ run(); }
"#,
        ),
    ]);
    assert_eq!(
        e,
        [
            "Leaf::In::d -> z::Base::run high",
            "Leaf::c -> z::Base::run high",
        ]
    );
}

#[test]
fn a_bare_call_takes_the_function_of_the_innermost_namespace() {
    let h = "#pragma once\nnamespace a { void run(int); }\nnamespace b { void run(int); }\nnamespace c { void run(int); }\n";
    let defs = "#include \"r.h\"\nnamespace a { void run(int){} }\nnamespace b { void run(int){} }\nnamespace c { void run(int){} }\n";
    let calls = |src: &str| edges(&[("r.h", h), ("r.cpp", defs), ("m.cpp", src)]);
    // An argument's type may still bring in another namespace's function.
    assert_eq!(
        calls("#include \"r.h\"\nnamespace b { struct K { void m(){ run(1); } }; }\n"),
        ["b::K::m -> b::run medium"]
    );
    assert_eq!(
        calls("#include \"r.h\"\nusing namespace c;\nvoid f(){ run(1); }\n"),
        ["f -> c::run medium"]
    );
}

#[test]
fn an_overload_defined_outside_its_class_is_the_class_s_member() {
    let e = edges(&[
        (
            "s.h",
            "struct S { void put(int a); void put(int a,int b); void go(); };\n",
        ),
        (
            "s.cpp",
            "#include \"s.h\"\nvoid S::put(int a){}\nvoid S::put(int a,int b){}\nvoid S::go(){ put(1); }\n",
        ),
    ]);
    assert_eq!(e, ["S::go -> S::put high"]);
}

#[test]
fn a_member_of_an_unrelated_class_is_not_a_bare_call_s_target() {
    let h = "#pragma once\nstruct Hal { int millis(){ return 0; } };\n";
    let calls = |src: &str| edges(&[("hal.h", h), ("a.cpp", src)]);
    // Every base is in the tree: nothing brings `Hal::millis` into scope.
    assert!(
        calls(
            "#include \"hal.h\"\nstruct B {};\nstruct M : B { void go(){ millis(); } };\n"
        )
        .is_empty()
    );
    // A base the tree lacks could.
    assert_eq!(
        calls("#include \"hal.h\"\nstruct M : Lib { void go(){ millis(); } };\n"),
        ["M::go -> Hal::millis medium"]
    );
    // `R::go` is a member of `N::R`, for all that there is a `::R`.
    let r =
        "#pragma once\nnamespace N { struct R { void go(); int get(){ return 0; } }; }\n";
    let found = edges(&[
        ("r.h", r),
        ("o.cpp", "struct R { void other(){} };\n"),
        (
            "a.cpp",
            "#include \"r.h\"\nusing namespace N;\nvoid R::go() { get(); }\n",
        ),
    ]);
    assert!(
        found.iter().any(|e| e.contains("go -> N::R::get")),
        "{found:?}"
    );
}

#[test]
fn a_declaration_of_a_class_object_calls_its_constructor() {
    let h = r#"
#pragma once
#include <initializer_list>
namespace n {
struct T { T(){} T(int a, int b){} T(const T&) = delete; };
struct lower { lower(int){} };
struct None { int a; };
struct List { List(std::initializer_list<int>){} };
template<class X> struct Box { Box(X){} };
}
using Rect = n::Box<float>;
namespace m { struct T { T(){} }; }
"#;
    let calls = |body: &str| {
        let src = format!("#include \"t.h\"\n{body}\n");
        edges(&[("t.h", h), ("a.cpp", src.as_str())])
    };
    for (body, want) in [
        ("namespace n { void f(){ T x; } }", "n::f -> n::T::T high"),
        (
            "namespace n { void f(){ T x(1, 2); } }",
            "n::f -> n::T::T high",
        ),
        (
            "namespace n { void f(int a,int b){ T x(a, b); } }",
            "n::f -> n::T::T high",
        ),
        (
            "namespace n { void f(){ T x{1, 2}; } }",
            "n::f -> n::T::T high",
        ),
        (
            "namespace n { void f(){ static T x; } }",
            "n::f -> n::T::T high",
        ),
        (
            "namespace n { void f(){ lower x(3); } }",
            "n::f -> n::lower::lower high",
        ),
        (
            "namespace n { void f(){ List x{1, 2}; } }",
            "n::f -> n::List::List medium",
        ),
        (
            "namespace n { void f(){ Box<int> x(1); } }",
            "n::f -> n::Box::Box high",
        ),
        ("void f(){ m::T x; }", "f -> m::T::T high"),
        ("void f(){ Rect x(1.0f); }", "f -> n::Box::Box high"),
        // `new` picks its class and overload the same way.
        ("namespace n { void f(){ new T; } }", "n::f -> n::T::T high"),
        (
            "namespace n { void f(){ new lower(1); } }",
            "n::f -> n::lower::lower high",
        ),
    ] {
        assert_eq!(calls(body), [want], "{body}");
    }
    for body in [
        "namespace n { void f(){ T y(); } }",
        "namespace n { void f(T* p){ T* q; T& r = *p; extern T e; T* a[3]; } }",
        "namespace n { void f(){ None z; None y{1}; } }",
        "namespace n { template<class T> void f(){ T x; } }",
        "namespace n { void f(){ T g(int); T h(size_t); } }",
        "namespace n { struct Holder { T t; }; }",
        "void f(){ int x; unsigned y(3); auto z = 1; }",
    ] {
        assert!(calls(body).is_empty(), "{body}: {:?}", calls(body));
    }
}
