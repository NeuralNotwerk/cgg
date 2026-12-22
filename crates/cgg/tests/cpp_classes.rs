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
