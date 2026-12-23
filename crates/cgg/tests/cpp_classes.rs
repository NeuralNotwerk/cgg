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
    assert_eq!(e, ["Leaf::c -> z::Base::run high", "out -> run high"]);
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
    // No argument has a type that could bring in another's (`int`).
    assert_eq!(
        calls("#include \"r.h\"\nnamespace b { struct K { void m(){ run(1); } }; }\n"),
        ["b::K::m -> b::run high"]
    );
    assert_eq!(
        calls("#include \"r.h\"\nusing namespace c;\nvoid f(){ run(1); }\n"),
        ["f -> c::run high"]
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

/// The edges of `uses` with `decls` above it in the same file, and with
/// `decls` in a header it includes: the two must agree.
fn both_ways(decls: &str, uses: &str) -> Vec<String> {
    let same = edges(&[("a.cpp", &format!("{decls}\n{uses}\n"))]);
    let header = format!("#pragma once\n{decls}\n");
    let split = format!("#include \"a.hpp\"\n{uses}\n");
    let cross = edges(&[("a.hpp", header.as_str()), ("a.cpp", split.as_str())]);
    assert_eq!(same, cross, "same file against header: {decls} {uses}");
    same
}

#[test]
fn a_leading_scope_operator_names_the_global_scope() {
    let decls = "void f(){} namespace A { void f(){} void g(){} }\n\
        namespace x { namespace A { void g(){} } struct B { void f(){} void time(){} }; }";
    // Never the member, a namespace's function or a guess for an external.
    let e = both_ways(
        decls,
        "namespace x { struct K : B { void a(){ ::f(); } void b(){ ::time(0); }\n\
         void c(){ ::A::g(); } }; void d(){ ::f(); ::A::g(); ::A::h(); } }",
    );
    assert_eq!(
        e,
        [
            "x::K::a -> f high",
            "x::K::c -> A::g high",
            "x::d -> A::g high",
            "x::d -> f high",
        ]
    );
    // Declared in a header, defined in another file.
    let e = edges(&[
        (
            "a.h",
            "void hid();\nnamespace x { struct B { void hid(); }; struct K : B { void go(); }; }\n",
        ),
        (
            "b.cpp",
            "#include \"a.h\"\nvoid hid(){}\nnamespace x { void B::hid(){} }\n",
        ),
        (
            "a.cpp",
            "#include \"a.h\"\nnamespace x { void K::go(){ hid(); ::hid(); } }\n",
        ),
    ]);
    assert_eq!(e, ["x::K::go -> hid high", "x::K::go -> x::B::hid high"]);
    // A file-level `using` puts a name there too.
    let e = both_ways(
        "namespace A { void f(){} } namespace B { void g(){} void f(){} }",
        "using A::f; using namespace B; void t(){ ::f(); ::g(); }",
    );
    assert_eq!(e, ["t -> A::f high", "t -> B::g high"]);
}

#[test]
fn a_bare_call_finds_the_same_name_in_one_file_as_across_files() {
    // Through a base's base, and over a global function; `this->` too.
    let e = both_ways(
        "void f(){} struct Base { void f(){} }; struct Mid : Base {};",
        "struct D : Mid { void a(){ f(); } void b(){ this->f(); } void c(){ Base::f(); } };\n\
         struct D1 : Base { void a(){ f(); } };",
    );
    assert_eq!(
        e,
        [
            "D1::a -> Base::f high",
            "D::a -> Base::f high",
            "D::b -> Base::f high",
            "D::c -> Base::f high",
        ]
    );
    // The innermost namespace; a member is no candidate of a free function.
    let e = both_ways(
        "void f(){} namespace n1 { void f(){} } struct T { void f(){} };",
        "namespace n1 { void a(){ f(); } namespace n2 { void b(){ f(); } }\n\
         struct S { void c(){ f(); } }; }\nvoid g(){ f(); }",
    );
    assert_eq!(
        e,
        [
            "g -> f high",
            "n1::S::c -> n1::f high",
            "n1::a -> n1::f high",
            "n1::n2::b -> n1::f high",
        ]
    );
    // A nearer name in the header hides one of the calling file.
    let e = edges(&[
        ("a.hpp", "namespace n { void f(){} }\n"),
        (
            "a.cpp",
            "#include \"a.hpp\"\nvoid f(){}\nnamespace n { void g(){ f(); } }\nvoid h(){ f(); }\n",
        ),
    ]);
    assert_eq!(e, ["h -> f high", "n::g -> n::f high"]);
    // An argument's type can bring in another namespace's function.
    let e = both_ways(
        "namespace a { struct X {}; void f(X x){} } namespace b { void f(int i){} void k(int i){} } void k(int i){}",
        "namespace b { void g(int v){ f(v); k(v); } }",
    );
    assert_eq!(e, ["b::g -> b::f medium", "b::g -> b::k high"]);
}

#[test]
fn a_using_counts_where_it_is_written() {
    let decls =
        "namespace A { void f(){} void g(){} } namespace B { void f(){} void h(){} }";
    let e = both_ways(
        decls,
        "namespace M { using A::f; void c(){ f(); } }\n\
         namespace K { using namespace B; void c(){ f(); } }\n\
         void block(){ { using A::f; f(); } using namespace B; h(); }\n\
         void dir(){ using namespace B; f(); }\n\
         void top(){ f(); }",
    );
    assert_eq!(
        e,
        [
            "K::c -> B::f high",
            "M::c -> A::f high",
            "block -> A::f high",
            "block -> B::h high",
            "dir -> B::f high",
        ]
    );
    // At file level, and nested or inline namespaces behind a directive.
    let e = both_ways(
        "namespace A { namespace in { void f(){} } inline namespace v1 { void g(){} } } namespace B { void f(){} }",
        "using namespace A::in; using namespace A; void t(){ f(); g(); }",
    );
    assert_eq!(e, ["t -> A::in::f high", "t -> A::v1::g high"]);
    // The scope's own function comes before what a directive opens.
    let e = both_ways(
        decls,
        "namespace M { using namespace B; void f(){} void c(){ f(); } }",
    );
    assert_eq!(e, ["M::c -> M::f high"]);
    // Two directives give two candidates: no certainty.
    for uses in [
        "namespace M { using namespace A; using namespace B; void c(){ f(); } }",
        "using namespace A; using namespace B; void c(){ f(); }",
    ] {
        for src in [
            vec![("a.cpp", format!("{decls}\n{uses}\n"))],
            vec![
                ("a.hpp", format!("{decls}\n")),
                ("a.cpp", format!("#include \"a.hpp\"\n{uses}\n")),
            ],
        ] {
            let files: Vec<(&str, &str)> =
                src.iter().map(|(n, s)| (*n, s.as_str())).collect();
            assert!(!edges(&files).iter().any(|e| e.contains("high")), "{src:?}");
        }
    }
    // In a class, `using Base::f;` joins the base's to the class's own.
    let e = both_ways(
        "struct Base { void f(int i){} }; struct Z { void f(int i){} };",
        "struct D : Base { using Base::f; void f(){} void c(){ f(1); } };",
    );
    assert!(e.iter().any(|x| x.starts_with("D::c -> Base::f")), "{e:?}");
    // A header's `using` in the namespace the caller is in.
    let e = edges(&[
        (
            "a.hpp",
            "namespace A { void f(){} } namespace B { void f(){} } namespace M { using A::f; }\n",
        ),
        (
            "a.cpp",
            "#include \"a.hpp\"\nnamespace M { void c(){ f(); } }\n",
        ),
    ]);
    assert_eq!(e, ["M::c -> A::f high"]);
}

#[test]
fn a_namespace_alias_names_its_target() {
    let e = both_ways(
        "namespace A { namespace B { void f(){} } } namespace C { void f(){} }",
        "namespace X = A::B; void t(){ X::f(); ::X::f(); }\n\
         void u(){ namespace Y = C; Y::f(); }",
    );
    assert_eq!(
        e,
        ["t -> A::B::f high", "t -> A::B::f high", "u -> C::f high"]
    );
}

#[test]
fn a_member_defined_outside_its_class_is_one_of_its_overloads() {
    // One defined in the class, one after it under the template's name:
    // the argument count tells them apart, or both are kept.
    let e = both_ways(
        "",
        "template <class T> struct E { void seed(int a,int b){} void seed(T a); \
         void go(){ seed(1); } void to(){ this->seed(1, 2); } };\n\
         template <class T> void E<T>::seed(T a){}",
    );
    assert_eq!(e, ["E::go -> E<T>::seed high", "E::to -> E::seed high"]);
    // The namespace is left off where a `using namespace` opens it.
    let e = edges(&[
        (
            "s.h",
            "namespace n { struct S { void on(int v = 0); void go(); }; }\n",
        ),
        (
            "s.cpp",
            "#include \"s.h\"\nusing namespace n;\nvoid S::on(int v){}\nvoid S::go(){ on(1); }\n",
        ),
    ]);
    assert_eq!(e.len(), 1, "{e:?}");
    assert!(e[0].ends_with("S::on high"), "{e:?}");
}

#[test]
fn a_comment_s_full_stop_is_no_member_access() {
    let e = edges(&[(
        "a.cpp",
        "struct A { void h(){} void a(){\n// Reset it.\nh(); } };\nstruct B { void h(){} };\n",
    )]);
    assert_eq!(e, ["A::a -> A::h high"]);
}

#[test]
fn a_using_of_a_function_outside_the_tree_hides_members() {
    let e = both_ways(
        "struct O { void swap(int a,int b){} };",
        "struct P : O { void go(){ using std::swap; swap(1, 2); } void to(){ swap(1, 2); } };",
    );
    assert_eq!(e, ["P::to -> O::swap high"]);
    // An argument's type may still find a free one.
    let e = both_ways(
        "namespace n { struct X {}; void swap(X& a,X& b){} }",
        "void go(n::X& a, n::X& b){ using std::swap; swap(a, b); }",
    );
    assert_eq!(e, ["go -> n::swap medium"]);
}

#[test]
fn this_reaches_its_class_when_the_tree_lacks_the_declaration() {
    // `S` is declared in a header that is not there; `Impl` is another.
    let e = edges(&[(
        "a.cpp",
        "struct Impl { int os(){ return 1; } };\nint S::os(){ return 2; }\nint S::go(){ return this->os() + os(); }\n",
    )]);
    assert_eq!(e, ["S::go -> S::os high", "S::go -> S::os high"]);
}

/// `s.look()` on a `Sel` is no member of the class nested in `Sel`; a
/// template's member is still the owner's.
#[test]
fn a_nested_classs_member_is_not_the_outer_classs() {
    let es = edges(&[(
        "a.cpp",
        "class Sel { public: class Null { public: void look() {} }; };\n\
         template <class T> class Vec { public: void push(T t) {} };\n\
         void f(Sel s) { s.look(); }\n\
         void g(Vec<int> v) { v.push(1); }\n",
    )]);
    assert_eq!(es, ["f -> Sel::Null::look medium", "g -> Vec::push high"]);
    // A member declared in the class and defined outside it is both nodes.
    let es = edges(&[(
        "r.cpp",
        "namespace { template <class P> struct Impl { bool go(int a); };\n\
         template <class P> bool Impl<P>::go(int a) { return true; } }\n\
         template <class P> bool top(int a) { return Impl<P>().go(a); }\n",
    )]);
    let tops: Vec<_> = es.iter().filter(|e| e.starts_with("top")).collect();
    assert!(tops.iter().any(|e| e.contains("Impl<P>::go")), "{es:?}");
    // `this->Pool::Job::run()` is the base's, not the caller's own.
    let es = edges(&[
        (
            "pool.h",
            "class Pool { public: class Job { public: void run() {} }; };\n",
        ),
        (
            "moc.cpp",
            "#include \"pool.h\"\n\
             class Moc { class Job : public Pool::Job { void run() { this->Pool::Job::run(); } }; };\n",
        ),
    ]);
    assert_eq!(es, ["Moc::Job::run -> Pool::Job::run high"]);
}
