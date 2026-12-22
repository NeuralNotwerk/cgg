//! Imports written in a module of a file: each binds the names of its own
//! module, never those of the module around it or beside it (Rust inline
//! `mod`, a Julia file of several modules, F# nested modules).

use assert_cmd::Command;
use std::collections::BTreeSet;
use std::fs;
use tempfile::TempDir;

const MANIFEST: &str = "[package]\nname = \"x\"\nversion = \"0.1.0\"\n\
                        [dependencies]\nrand = \"1\"\n";

fn graph(files: &[(&str, &str)], extra: &[&str]) -> serde_json::Value {
    let dir = TempDir::new().unwrap();
    for (name, body) in files {
        let p = dir.path().join(name);
        fs::create_dir_all(p.parent().unwrap()).unwrap();
        fs::write(p, body).unwrap();
    }
    let out = Command::cargo_bin("cgg")
        .unwrap()
        .arg(dir.path())
        .args(["-t", "json", "-q", "--no-entry-nodes"])
        .args(extra)
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    serde_json::from_slice(&out.stdout).unwrap()
}

/// What `src` calls, as `"callee@line confidence"`.
fn calls(doc: &serde_json::Value, src: &str) -> BTreeSet<String> {
    let node = |id: &serde_json::Value| &doc["callables"][id.as_str().unwrap()];
    doc["edges"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|e| node(&e["src"])["qualified_name"] == src)
        .map(|e| {
            let dst = node(&e["dst"]);
            format!(
                "{}@{} {}",
                dst["qualified_name"].as_str().unwrap(),
                dst["start_line"],
                e["confidence"].as_str().unwrap()
            )
        })
        .collect()
}

#[track_caller]
fn expect(doc: &serde_json::Value, src: &str, want: &[&str]) {
    let want: BTreeSet<String> = want.iter().map(|s| s.to_string()).collect();
    assert_eq!(calls(doc, src), want, "calls of {src}");
}

fn rust(lib: &str) -> serde_json::Value {
    graph(&[("Cargo.toml", MANIFEST), ("src/lib.rs", lib)], &[])
}

#[test]
fn a_rust_use_in_a_test_module_leaves_the_file_alone() {
    let g = rust(
        "pub mod other { pub fn helper() {} }
pub fn helper() {}
pub fn top() { helper(); }
#[cfg(test)]
mod tests { use super::other::helper; #[test] fn t() { helper(); } }
",
    );
    expect(&g, "x::top", &["x::helper@2 high"]);
    expect(&g, "x::tests::t", &["x::other::helper@1 high"]);
}

#[test]
fn each_rust_inline_module_binds_its_own_use() {
    let g = rust(
        "pub mod util { pub fn f() {} }
pub mod other { pub fn f() {} }
mod m { use super::util::f; pub fn c() { f(); } }
mod n { use crate::other::f; pub fn c() { f(); } }
pub fn top() { f(); }
pub fn f() {}
mod k { use rand::f; pub fn c() { f(); } }
mod g { use super::util::*; pub fn c() { f(); } }
mod r { use super::util::f as z; pub fn c() { z(); } }
mod s { pub mod child { pub fn f() {} } use self::child::f; pub fn c() { f(); } }
mod u { pub mod child { pub fn f() {} } use child::f; pub fn c() { f(); } }
",
    );
    expect(&g, "x::m::c", &["x::util::f@1 high"]);
    expect(&g, "x::n::c", &["x::other::f@2 high"]);
    expect(&g, "x::top", &["x::f@6 high"]);
    expect(&g, "x::k::c", &[]);
    expect(&g, "x::g::c", &["x::util::f@1 high"]);
    expect(&g, "x::r::c", &["x::util::f@1 high"]);
    expect(&g, "x::s::c", &["x::s::child::f@10 high"]);
    expect(&g, "x::u::c", &["x::u::child::f@11 high"]);
}

#[test]
fn rust_inline_modules_import_from_other_files() {
    let g = graph(
        &[
            ("Cargo.toml", MANIFEST),
            (
                "src/lib.rs",
                "pub mod util;
pub mod other;
use util::load;
mod m { use crate::util::f; pub fn c() { f(); } }
mod n { use crate::other::f; pub fn c() { f(); } }
mod t { use super::*; fn c() { load(); } }
pub mod prelude { pub use crate::other::f as pf; }
mod p { use super::prelude::pf; fn c() { pf(); } }
",
            ),
            ("src/util.rs", "pub fn f() {}\npub fn load() {}\n"),
            ("src/other.rs", "pub fn f() {}\n"),
        ],
        &[],
    );
    expect(&g, "x::m::c", &["x::util::f@1 high"]);
    expect(&g, "x::n::c", &["x::other::f@1 high"]);
    expect(&g, "x::t::c", &["x::util::load@2 high"]);
    expect(&g, "x::p::c", &["x::other::f@1 high"]);
}

#[test]
fn a_rust_module_sees_its_own_items_then_its_globs() {
    let g = rust(
        "pub mod a { pub fn help() {} pub fn go() { help(); } }
pub mod b { pub fn help() {} pub fn go() { help(); } }
pub fn help() {}
pub fn only() {}
use b::help as renamed;
mod tests {
    use super::*;
    fn help() {}
    fn t() { help(); only(); renamed(); super::help(); }
    mod sub { use super::*; fn t2() { help(); only(); super::super::help(); } }
    mod bare { fn t3() { only(); } }
}
",
    );
    expect(&g, "x::a::go", &["x::a::help@1 high"]);
    expect(&g, "x::b::go", &["x::b::help@2 high"]);
    expect(
        &g,
        "x::tests::t",
        &[
            "x::tests::help@8 high",
            "x::only@4 high",
            "x::b::help@2 high",
            "x::help@3 high",
        ],
    );
    expect(
        &g,
        "x::tests::sub::t2",
        &["x::tests::help@8 high", "x::only@4 high", "x::help@3 high"],
    );
    // No `use`: rustc rejects the name, so nothing of the file is meant.
    expect(&g, "x::tests::bare::t3", &[]);
}

#[test]
fn a_rust_relative_path_is_read_from_the_calling_module() {
    let g = graph(
        &[
            ("Cargo.toml", MANIFEST),
            ("src/lib.rs", "mod foo;\nfn step() {}\n"),
            ("src/foo/mod.rs", "fn step() {}\nmod bar;\n"),
            (
                "src/foo/bar.rs",
                "fn step() {}
fn a() { super::step(); }
fn b() { super::super::step(); }
fn c() { crate::step(); }
struct S;
impl S { fn m() { super::step(); self::step(); } }
",
            ),
        ],
        &[],
    );
    expect(&g, "x::foo::bar::a", &["x::foo::step@1 high"]);
    expect(&g, "x::foo::bar::b", &["x::step@2 high"]);
    expect(&g, "x::foo::bar::c", &["x::step@2 high"]);
    expect(
        &g,
        "x::foo::bar::S::m",
        &["x::foo::step@1 high", "x::foo::bar::step@1 high"],
    );
}

#[test]
fn rust_cfg_twins_are_bound_together() {
    let g = graph(
        &[
            ("Cargo.toml", MANIFEST),
            (
                "src/lib.rs",
                "mod p;\nuse p::lt;\nfn a() { lt(); }\n\
                 mod t { use super::p::lt; fn b() { lt(); } }\n",
            ),
            (
                "src/p.rs",
                "#[cfg(unix)]\npub fn lt() {}\n#[cfg(windows)]\npub fn lt() {}\n",
            ),
        ],
        &[],
    );
    let both = ["x::p::lt@2 medium", "x::p::lt@4 medium"];
    expect(&g, "x::a", &both);
    expect(&g, "x::t::b", &both);
}

#[test]
fn a_rust_function_nested_in_a_method_is_called_bare_there() {
    let g = rust(
        "struct Q;
impl Q { fn m(&self) { fn nested() {} nested(); } }
fn other() { struct R; impl Drop for R { fn drop(&mut self) {} } drop(R); }
mod tests {}
",
    );
    expect(&g, "x::Q::m", &["x::Q::nested@2 high"]);
    // `std::mem::drop`, never the method of an `impl` in the body.
    expect(&g, "x::other", &[]);
}

#[test]
fn a_reexported_attribute_macro_is_no_call_target() {
    let g = graph(
        &[
            (
                "m/Cargo.toml",
                "[package]\nname = \"m\"\nversion = \"0.1.0\"\n",
            ),
            (
                "m/src/lib.rs",
                "#[proc_macro_attribute]\npub fn web_get(a: T, b: T) -> T { b }\n",
            ),
            (
                "w/Cargo.toml",
                "[package]\nname = \"w\"\nversion = \"0.1.0\"\n",
            ),
            ("w/src/lib.rs", "pub mod web;\nfn c() { web::get(); }\n"),
            ("w/src/web.rs", "pub use m::web_get as get;\n"),
        ],
        &[],
    );
    expect(&g, "w::c", &[]);
}

#[test]
fn a_rust_import_beats_a_same_named_type_the_crate_reexports() {
    let g = graph(
        &[
            (
                "a/Cargo.toml",
                "[package]\nname = \"a\"\nversion = \"0.1.0\"\n",
            ),
            ("a/src/lib.rs", "pub mod client;\n"),
            (
                "a/src/client/mod.rs",
                "mod cfg;\npub use self::cfg::{Cc, Dd};\n",
            ),
            (
                "a/src/client/cfg.rs",
                "pub struct Cc;\nimpl Cc { pub(super) fn new(x: u8) -> Self { Cc } }\n\
                 pub struct Dd;\nimpl Dd { pub fn new() -> Self { Dd } }\n",
            ),
            (
                "a/tests/c.rs",
                "use b::sch::Cc;\nfn t() { Cc::new(); }\n\
                 fn u() { use b::sch::Cc; Cc::new(); }\n\
                 fn v() { use tokio::x::Cc as Out; use tokio::x::Dd; Out::new(); Dd::new(); }\n",
            ),
            (
                "b/Cargo.toml",
                "[package]\nname = \"b\"\nversion = \"0.1.0\"\n",
            ),
            ("b/src/lib.rs", "pub mod sch;\n"),
            (
                "b/src/sch/mod.rs",
                "pub struct Cc;\nimpl Cc { pub fn new() -> Self { Cc } }\n",
            ),
        ],
        &[],
    );
    expect(&g, "a::tests::c::t", &["b::sch::Cc::new@2 high"]);
    expect(&g, "a::tests::c::u", &["b::sch::Cc::new@2 high"]);
    expect(&g, "a::tests::c::v", &[]);
}

#[test]
fn a_julia_using_is_its_modules_own() {
    let g = graph(
        &[(
            "a.jl",
            "module Top
module A
export f
f() = 1
end
module B
export f
f() = 2
end
module M
using ..A
c1() = f()
end
module N
using ..B: f
c2() = f()
end
end
",
        )],
        &[],
    );
    expect(&g, "Top.M.c1", &["Top.A.f@4 high"]);
    expect(&g, "Top.N.c2", &["Top.B.f@8 high"]);
}

#[test]
fn an_fsharp_open_decides_which_module_supplies_a_name() {
    let g = graph(
        &[(
            "a.fs",
            "module Top
let g () = ()
module A =
    let f () = ()
    let g () = ()
    let own () = g ()
module B =
    let f () = ()
module M =
    open A
    let c1 () = f ()
module N =
    open B
    let c2 () = f ()
    let c3 () = g ()
open A
let after () = g ()
",
        )],
        &[],
    );
    expect(&g, "Top.M.c1", &["Top.A.f@4 high"]);
    expect(&g, "Top.N.c2", &["Top.B.f@8 high"]);
    expect(&g, "Top.N.c3", &["Top.g@2 high"]);
    expect(&g, "Top.A.own", &["Top.A.g@5 high"]);
    expect(&g, "Top.after", &["Top.A.g@5 high"]);
}

#[test]
fn a_test_only_import_does_not_make_a_function_dead() {
    let dir = TempDir::new().unwrap();
    fs::create_dir_all(dir.path().join("src")).unwrap();
    fs::write(dir.path().join("Cargo.toml"), MANIFEST).unwrap();
    fs::write(
        dir.path().join("src/main.rs"),
        "mod other { pub fn helper() {} }
fn helper() {}
fn main() { helper(); }
#[cfg(test)]
mod tests { use super::other::helper; #[test] fn t() { helper(); } }
",
    )
    .unwrap();
    let out = Command::cargo_bin("cgg")
        .unwrap()
        .arg(dir.path())
        .args([
            "--dead-code",
            "--dead-code-format",
            "json",
            "--no-graph",
            "-q",
        ])
        .output()
        .unwrap();
    let text = String::from_utf8(out.stdout).unwrap();
    assert!(!text.contains("\"x::helper\""), "{text}");
}
