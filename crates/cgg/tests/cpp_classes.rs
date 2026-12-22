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
