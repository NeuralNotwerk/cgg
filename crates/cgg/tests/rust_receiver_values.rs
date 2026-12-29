//! Rust: what a value is decides what a call on it reaches. Route closures
//! that become entries, values of other crates' types, impls for generic
//! types, types settled by private `use`s, tuple results, unit structs,
//! macros beside functions, functions passed by path. Edges are compared
//! whole.

use std::fs;
use std::process::Command;

use assert_cmd::prelude::*;
use tempfile::TempDir;

const APP: &str = "[package]\nname = \"app\"\nversion = \"0.1.0\"\n";

/// Every edge as `src:line -> dst@start_line confidence`, sorted.
fn edges(files: &[(&str, &str)], args: &[&str]) -> Vec<String> {
    let dir = TempDir::new().unwrap();
    for (rel, body) in files {
        let p = dir.path().join(rel);
        fs::create_dir_all(p.parent().unwrap()).unwrap();
        fs::write(p, body).unwrap();
    }
    let out = Command::cargo_bin("cgg")
        .unwrap()
        .args(["-t", "json", "--jobs", "1"])
        .args(args)
        .arg(dir.path())
        .assert()
        .success();
    let doc: serde_json::Value =
        serde_json::from_slice(&out.get_output().stdout).expect("json");
    let node = |id: &serde_json::Value| &doc["callables"][id.as_str().unwrap()];
    let mut got: Vec<String> = doc["edges"]
        .as_array()
        .unwrap()
        .iter()
        .map(|e| {
            let (src, dst) = (node(&e["src"]), node(&e["dst"]));
            format!(
                "{}:{} -> {}@{} {}",
                src["qualified_name"].as_str().unwrap(),
                e["site_line"],
                dst["qualified_name"].as_str().unwrap(),
                dst["start_line"],
                e["confidence"].as_str().unwrap()
            )
        })
        .collect();
    got.sort();
    got
}

fn check(files: &[(&str, &str)], want: &[&str]) {
    let mut want: Vec<String> = want.iter().map(|s| s.to_string()).collect();
    want.sort();
    assert_eq!(edges(files, &[]), want);
}

#[test]
fn a_route_closure_is_an_entry() {
    check(
        &[
            ("Cargo.toml", APP),
            (
                "src/main.rs",
                r#"use axum::{routing::{get, post}, Router};
fn users() -> u32 { 1 }
fn save() {}
fn block() {}
fn odd(x: &u32) -> bool { *x == 1 }
fn main() {
    let _r = Router::new()
        .route("/users", get(|| async move { users() }).post(move |b| async { save() }))
        .route("/block", post({ let s = 1; move || async move { block() } }));
    let v = vec![1u32];
    v.iter().any(|x| odd(x));
}
"#,
            ),
        ],
        &[
            "<framework-entry>::network::axum::get(\"/users\"):8 -> app::main::handler_at_8_30@8 low",
            "<framework-entry>::network::axum::post(\"/users\"):8 -> app::main::handler_at_8_62@8 low",
            "<framework-entry>::network::axum::post(\"/block\"):9 -> app::main::handler_at_9@9 low",
            "app::main::handler_at_8_30:8 -> app::users@2 high",
            "app::main::handler_at_8_62:8 -> app::save@3 high",
            "app::main::handler_at_9:9 -> app::block@4 high",
            // No registrar: the closure's calls stay on its function.
            "app::main:11 -> app::odd@5 high",
        ],
    );
}

#[test]
fn a_route_closure_chained_on_a_path_is_an_entry() {
    check(
        &[
            ("Cargo.toml", APP),
            (
                "src/main.rs",
                r#"use tide::Server;
fn list() {}
fn put() {}
fn routes(mut api: Server<()>) {
    api.at("/users")
        .get(|req| async move { list() })
        .put(|req| async move { put() });
}
"#,
            ),
        ],
        &[
            "<framework-entry>::network::tide::get(\"/users\"):6 -> app::routes::handler_at_6@6 low",
            "<framework-entry>::network::tide::put(\"/users\"):7 -> app::routes::handler_at_7@7 low",
            "app::routes::handler_at_6:6 -> app::list@2 high",
            "app::routes::handler_at_7:7 -> app::put@3 high",
        ],
    );
}

#[test]
fn a_closure_without_the_framework_stays_on_its_function() {
    check(
        &[
            ("Cargo.toml", APP),
            (
                "src/main.rs",
                "mod cache;\nfn load() {}\nfn main() { cache::get(|| load()); }\n",
            ),
            ("src/cache.rs", "pub fn get(f: impl Fn()) { f() }\n"),
        ],
        &[
            "app::main:3 -> app::cache::get@1 high",
            "app::main:3 -> app::load@2 high",
        ],
    );
}

const KIND: &str = r#"use tree_sitter::Node;
mod using;
fn d(n: Node) { if let Some(p) = n.parent() { p.kind(); } }
fn e(n: Node) { let p = n.parent().unwrap(); p.kind(); }
fn f(n: Node) { let mut c = n.walk(); for k in n.children(&mut c) { k.kind(); } }
fn g(n: Node) { let Some(k) = n.child(0) else { return }; k.kind(); }
fn h(n: Option<Node>) { n.map(|x| x.kind()); }
fn i(n: Node) { n.parent().unwrap().kind(); }
fn own(u: using::Using) { u.kind(); }
"#;
const USING: &str = "pub struct Using;\nimpl Using { pub fn kind(&self) -> u32 { 1 } }\n";

#[test]
fn a_value_of_another_crate_reaches_no_method_by_name() {
    let toml = format!("{APP}[dependencies]\ntree-sitter = \"0.25\"\n");
    check(
        &[
            ("Cargo.toml", &toml),
            ("src/lib.rs", KIND),
            ("src/using.rs", USING),
        ],
        &["app::own:9 -> app::using::Using::kind@2 high"],
    );
}

#[test]
fn a_patched_crate_may_hand_out_a_type_of_the_tree() {
    // `outer` is not in the tree, but the crate it re-exports is.
    let ws = "[workspace]\nmembers = [\"app\", \"inner\"]\n\
              [patch.crates-io]\ninner = { path = \"inner\" }\n";
    let app = format!("{APP}[dependencies]\nouter = \"1\"\n");
    check(
        &[
            ("Cargo.toml", ws),
            ("app/Cargo.toml", &app),
            (
                "app/src/lib.rs",
                "use outer::Limb;\nfn f(l: Limb) { let m = l.next(); m.double_it(); }\n",
            ),
            (
                "inner/Cargo.toml",
                "[package]\nname = \"inner\"\nversion = \"0.1.0\"\n",
            ),
            (
                "inner/src/lib.rs",
                "pub struct Limb;\nimpl Limb { pub fn double_it(&self) {} }\n",
            ),
        ],
        &["app::f:2 -> inner::Limb::double_it@2 medium"],
    );
}

#[test]
fn a_generic_receiver_reaches_the_impl_for_its_type() {
    check(
        &[
            ("Cargo.toml", APP),
            (
                "src/lib.rs",
                r#"mod w;
use w::Writer;
fn a(v: Vec<u8>) { v.write_it(); }
fn b(s: String) { s.write_it(); }
fn d() { let v: Vec<u8> = Vec::new(); v.write_it(); }
"#,
            ),
            (
                "src/w.rs",
                r#"pub trait Writer { fn write_it(&self); }
impl Writer for Vec<u8> { fn write_it(&self) {} }
impl Writer for String { fn write_it(&self) {} }
impl Writer for [u8] { fn write_it(&self) {} }
"#,
            ),
        ],
        &[
            "app::a:3 -> app::w::<Vec<u8> as Writer>::write_it@2 high",
            "app::b:4 -> app::w::<String as Writer>::write_it@3 medium",
            "app::d:5 -> app::w::<Vec<u8> as Writer>::write_it@2 high",
        ],
    );
}

#[test]
fn a_constructor_of_a_std_type_is_not_an_impl_of_the_tree() {
    check(
        &[
            ("Cargo.toml", APP),
            (
                "src/lib.rs",
                "mod w;\nfn a(x: u32) { let y = Option::from(x); }\n",
            ),
            (
                "src/w.rs",
                "pub struct W;\nimpl From<W> for Option<W> { fn from(w: W) -> Self { None } }\n",
            ),
        ],
        &[],
    );
}

const FIELD: &str = "pub struct Field;\nimpl Field { pub fn new() -> Self { Field } pub fn sq(&self) {} }\n";
const BELOW: &str =
    "use super::Field;\nfn go() { Field::new(); }\nfn sq(f: &Field) { f.sq(); }\n";

#[test]
fn a_private_use_settles_the_type_below_it() {
    check(
        &[
            ("Cargo.toml", APP),
            ("src/lib.rs", "mod arith;\nmod zz;\n"),
            (
                "src/arith.rs",
                "mod field;\nmod x;\nuse self::field::Field;\n",
            ),
            ("src/arith/field.rs", FIELD),
            ("src/arith/x.rs", BELOW),
            ("src/zz.rs", FIELD),
        ],
        &[
            "app::arith::x::go:2 -> app::arith::field::Field::new@2 high",
            "app::arith::x::sq:3 -> app::arith::field::Field::sq@2 high",
        ],
    );
}

#[test]
fn two_private_uses_of_one_name_settle_nothing() {
    let got = edges(
        &[
            ("Cargo.toml", APP),
            ("src/lib.rs", "mod arith;\n"),
            (
                "src/arith.rs",
                "mod a;\nmod b;\nmod x;\n#[cfg(unix)]\nuse self::a::Field;\n\
                 #[cfg(not(unix))]\nuse self::b::Field;\n",
            ),
            ("src/arith/a.rs", FIELD),
            ("src/arith/b.rs", FIELD),
            ("src/arith/x.rs", BELOW),
        ],
        &[],
    );
    assert!(!got.is_empty());
    assert!(got.iter().all(|e| e.ends_with(" medium")), "{got:#?}");
}

#[test]
fn a_macro_and_a_function_of_one_name_are_told_apart() {
    check(
        &[
            ("Cargo.toml", APP),
            ("src/lib.rs", "#[macro_use]\nmod r;\nmod u;\n"),
            (
                "src/r.rs",
                r#"pub fn reply(x: u32) {}
#[macro_export]
macro_rules! reply { ($x:expr) => { $x }; }
fn local() {
    reply(1);
    reply!(1);
}
"#,
            ),
            (
                "src/u.rs",
                "use crate::r::reply;\nfn f() { reply(1); }\nfn m() { reply!(1); }\n",
            ),
        ],
        &[
            "app::r::local:5 -> app::r::reply@1 high",
            "app::r::local:6 -> app::r::reply@3 high",
            "app::u::f:2 -> app::r::reply@1 high",
            "app::u::m:3 -> app::r::reply@3 high",
        ],
    );
}

#[test]
fn a_procedural_macro_is_the_function_that_writes_it() {
    let got = edges(
        &[
            ("Cargo.toml", "[workspace]\nmembers = [\"app\", \"mac\"]\n"),
            (
                "app/Cargo.toml",
                &format!("{APP}[dependencies]\nmac = {{ path = \"../mac\" }}\n"),
            ),
            (
                "app/src/lib.rs",
                "use mac::schema;\nfn f() { schema!(1); }\n",
            ),
            (
                "mac/Cargo.toml",
                "[package]\nname = \"mac\"\nversion = \"0.1.0\"\n[lib]\nproc-macro = true\n",
            ),
            (
                "mac/src/lib.rs",
                "use proc_macro::TokenStream;\n#[proc_macro]\n\
                 pub fn schema(i: TokenStream) -> TokenStream { i }\n",
            ),
        ],
        &["--no-entry-nodes"],
    );
    assert_eq!(got.len(), 1, "{got:#?}");
    assert!(got[0].starts_with("app::f:2 -> mac::schema@"), "{got:#?}");
}

#[test]
fn tuple_results_and_unit_structs_are_typed() {
    check(
        &[
            ("Cargo.toml", APP),
            (
                "src/lib.rs",
                r#"mod t;
use t::{pair, res, A, B};
fn a() { let (x, y) = pair(); x.run(); y.run(); }
fn b() { let b = B; b.run(); }
fn d() -> Result<(), ()> { let (x, y) = res()?; x.run(); y.run(); Ok(()) }
fn e() { let (_, y) = t::res().unwrap(); y.run(); }
fn g() { let (x, y) = A::two(); x.run(); y.run(); }
"#,
            ),
            (
                "src/t.rs",
                r#"pub struct A; pub struct B; pub struct C;
impl A { pub fn run(&self) {} pub fn two() -> (Self, B) { (A, B) } }
impl B { pub fn run(&self) {} }
impl C { pub fn run(&self) {} }
pub fn pair() -> (A, B) { (A, B) }
pub fn res() -> Result<(A, B), ()> { Ok((A, B)) }
"#,
            ),
        ],
        &[
            "app::a:3 -> app::t::pair@5 high",
            "app::a:3 -> app::t::A::run@2 high",
            "app::a:3 -> app::t::B::run@3 high",
            "app::b:4 -> app::t::B::run@3 high",
            "app::d:5 -> app::t::res@6 high",
            "app::d:5 -> app::t::A::run@2 high",
            "app::d:5 -> app::t::B::run@3 high",
            "app::e:6 -> app::t::res@6 high",
            "app::e:6 -> app::t::B::run@3 high",
            "app::g:7 -> app::t::A::two@2 high",
            "app::g:7 -> app::t::A::run@2 high",
            "app::g:7 -> app::t::B::run@3 high",
        ],
    );
}

#[test]
fn a_typed_receiver_has_the_traits_implemented_for_it() {
    let got = edges(
        &[
            ("Cargo.toml", APP),
            (
                "src/lib.rs",
                r#"mod t;
use t::{board, token, Hooks, Yank};
fn a() { let (b, _) = board(); b.lock_pin(); }
fn y() { let (t, _) = token(); t.yank_it(); }
"#,
            ),
            (
                "src/t.rs",
                r#"pub struct Board; pub struct Token;
pub trait Hooks { fn lock_pin(&self) {} }
impl Hooks for Board {}
pub trait Yank { fn yank_it(&self); }
impl<T: Clone> Yank for T { fn yank_it(&self) {} }
impl Token { pub fn id(&self) {} }
pub fn board() -> (Board, u32) { (Board, 1) }
pub fn token() -> (Token, u32) { (Token, 1) }
"#,
            ),
        ],
        &[],
    );
    let to = |caller: &str, callee: &str| {
        got.iter()
            .any(|e| e.starts_with(caller) && e.contains(callee))
    };
    assert!(to("app::a:3", "app::t::Hooks::lock_pin@2"), "{got:#?}");
    assert!(to("app::y:4", "app::t::<T as Yank>::yank_it@5"), "{got:#?}");
}

#[test]
fn a_function_passed_by_path_is_the_one_the_path_names() {
    let files = [
        ("Cargo.toml", "[workspace]\nmembers = [\"app\", \"core\"]\n"),
        (
            "app/Cargo.toml",
            &format!("{APP}[dependencies]\nmy_core = {{ path = \"../core\" }}\n"),
        ),
        (
            "app/src/lib.rs",
            "fn f(v: &mut [u32]) { v.iter_mut().for_each(my_core::objs::settle); }\n",
        ),
        (
            "core/Cargo.toml",
            "[package]\nname = \"my_core\"\nversion = \"0.1.0\"\n",
        ),
        ("core/src/lib.rs", "pub mod objs;\npub mod other;\n"),
        (
            "core/src/objs.rs",
            r#"pub struct S;
impl S {
    pub fn settle(&self) {}
    pub fn each(v: &[S]) { v.iter().for_each(Self::settle); }
}
pub fn settle(x: &mut u32) {}
"#,
        ),
        (
            "core/src/other.rs",
            "pub fn settle(x: &mut u32) {}\n\
             fn go(v: &mut [u32]) { v.iter_mut().for_each(crate::objs::settle); }\n\
             fn here(v: &mut [u32]) { v.iter_mut().for_each(settle); }\n",
        ),
    ];
    assert_eq!(edges(&files, &[]), Vec::<String>::new());
    assert_eq!(
        edges(&files, &["--reference-edges"]),
        [
            "app::f:1 -> my_core::objs::settle@6 medium",
            "my_core::objs::S::each:4 -> my_core::objs::S::settle@3 medium",
            "my_core::other::go:2 -> my_core::objs::settle@6 medium",
            "my_core::other::here:3 -> my_core::other::settle@1 medium",
        ]
    );
}

#[test]
fn extern_crate_is_evidence_of_the_framework() {
    let toml = format!("{APP}[dependencies]\nrocket = \"0.5\"\n");
    let main = "extern crate rocket;\n#[get(\"/x\")]\nfn x() {}\n";
    let got = edges(&[("Cargo.toml", &toml), ("src/main.rs", main)], &[]);
    assert_eq!(got.len(), 1, "{got:#?}");
    assert!(
        got[0].contains("rocket::get") && got[0].contains("app::x@"),
        "{got:#?}"
    );
    // `extern crate self as rocket;` names the crate itself.
    let own = main.replace("crate rocket", "crate self as rocket");
    check(&[("Cargo.toml", APP), ("src/main.rs", &own)], &[]);
}

/// What a function, method or field of another file hands out is another
/// crate's too when its declaration says so.
#[test]
fn an_outside_value_from_another_file_reaches_no_method_by_name() {
    const MANIFEST: &str = "[package]\nname = \"app\"\nversion = \"0.1.0\"\n[dependencies]\ntree-sitter = \"1\"\n";
    let files = [
        ("Cargo.toml", MANIFEST),
        (
            "src/lib.rs",
            r#"mod ty;
use ty::{Holder, find, own};
pub struct Using;
impl Using { pub fn kind(&self) -> u32 { 1 } }
fn a() { find().kind(); let n = ty::find(); n.kind(); }
fn b(h: &Holder) { h.n.kind(); let n = h.get(); n.kind(); }
fn c() { for n in ty::all() { n.kind(); } let mut s = vec![ty::find()]; }
fn d(n: tree_sitter::Node) { let mut s = vec![n]; while let Some(n) = s.pop() { n.kind(); } }
fn e() { let u = own(); u.kind(); }
fn f(h: &Holder) { h.u.kind(); }
fn g<Holder: Has>(h: Holder) { h.get().kind(); }
fn i(h: Unknown) { h.get().kind(); }
"#,
        ),
        (
            "src/ty.rs",
            r#"use tree_sitter::Node;
use crate::Using;
pub struct Holder { pub n: Node<'static>, pub u: Using }
impl Holder { pub fn get(&self) -> Node<'static> { todo!() } }
pub fn find() -> Node<'static> { todo!() }
pub fn all() -> Vec<Node<'static>> { todo!() }
pub fn own() -> Using { Using }
"#,
        ),
    ];
    let got = edges(&files, &[]);
    let lines: Vec<&str> = got
        .iter()
        .filter(|e| e.contains("Using::kind"))
        .map(|e| e.split(" -> ").next().unwrap())
        .collect();
    assert_eq!(
        lines,
        ["app::e:9", "app::f:10", "app::g:11", "app::i:12"],
        "{got:?}"
    );
}

/// A trait implemented for a standard map is reached through an imported or a
/// spelled-out map type; another crate's map of that shape is not it.
#[test]
fn a_map_has_the_traits_implemented_for_it() {
    let files = [
        ("Cargo.toml", APP),
        (
            "src/lib.rs",
            r#"use std::collections::HashMap;
pub trait Gc { fn gc(&self); fn insert(&self, k: u8, v: u8); }
impl<K, V> Gc for HashMap<K, V> { fn gc(&self) {} fn insert(&self, k: u8, v: u8) {} }
impl<T> Gc for Vec<T> { fn gc(&self) {} fn insert(&self, k: u8, v: u8) {} }
struct S { m: HashMap<u8, u8>, b: std::collections::BTreeMap<u8, u8>, x: other::HashMap<u8, u8> }
impl S {
    fn a(&self) { self.m.gc(); }
    fn b(&self) { self.b.gc(); }
    fn c(&self) { self.m.insert(1, 2); }
    fn d(&self) { self.x.gc(); }
}
fn e(m: &std::collections::HashMap<u8, u8>) { m.gc(); }
"#,
        ),
    ];
    check(
        &files,
        &[
            "app::S::a:7 -> app::<HashMap<K, V> as Gc>::gc@3 medium",
            "app::e:12 -> app::<HashMap<K, V> as Gc>::gc@3 medium",
        ],
    );
}

/// `std::cell::Cell` is not the tree's own `Cell<T>`, whose trait impls stay
/// its own.
#[test]
fn a_standard_type_is_not_the_trees_type_of_its_name() {
    let files = [
        ("Cargo.toml", APP),
        (
            "src/lib.rs",
            r#"mod own;
use std::cell::Cell;
pub trait Peek { fn peek(&self); }
struct S { c: Cell<u8>, o: own::Cell<u8>, p: std::cell::Cell<u8> }
impl S {
    fn a(&self) { self.c.peek(); }
    fn b(&self) { self.o.peek(); }
    fn c(&self) { self.p.peek(); }
}
"#,
        ),
        (
            "src/own.rs",
            r#"use crate::Peek;
pub struct Cell<T> { v: T }
impl<T> Peek for Cell<T> { fn peek(&self) {} }
"#,
        ),
    ];
    let got = edges(&files, &[]);
    let from = |f: &str| got.iter().any(|e| e.starts_with(f) && e.contains("peek"));
    assert!(!from("app::S::a") && !from("app::S::c"), "{got:?}");
    assert!(from("app::S::b"), "{got:?}");
}
