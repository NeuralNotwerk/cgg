//! Rust framework markers: tonic services under a bare `#[async_trait]`,
//! Rocket's launch, fairings and guards, module and NIF exports, test and
//! bench shapes, and evidence read from paths rather than `use`. Entries
//! and dead findings are compared whole.

use std::collections::BTreeSet;
use std::fs;
use std::process::Command;

use assert_cmd::prelude::*;
use tempfile::TempDir;

fn json(dir: &TempDir, args: &[&str]) -> serde_json::Value {
    let out = Command::cargo_bin("cgg")
        .unwrap()
        .args(args)
        .args(["--jobs", "1"])
        .arg(dir.path())
        .assert()
        .success();
    serde_json::from_slice(&out.get_output().stdout).expect("json")
}

/// Write `files`, then compare every framework entry (`rule -> target`)
/// and every dead-code finding, tests included, with what is expected.
fn check(files: &[(&str, &str)], entries: &[&str], dead: &[&str]) {
    let dir = TempDir::new().unwrap();
    for (rel, body) in files {
        let p = dir.path().join(rel);
        fs::create_dir_all(p.parent().unwrap()).unwrap();
        fs::write(p, body).unwrap();
    }
    let doc = json(&dir, &["-t", "json"]);
    let name = |id: &serde_json::Value| {
        doc["callables"][id.as_str().unwrap()]["qualified_name"]
            .as_str()
            .unwrap()
            .to_string()
    };
    let got: BTreeSet<String> = doc["edges"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|e| {
            let src = name(&e["src"]);
            let entry = src.strip_prefix("<framework-entry>::")?;
            assert_eq!(e["confidence"], "low", "{src}");
            Some(format!("{entry} -> {}", name(&e["dst"])))
        })
        .collect();
    let want: BTreeSet<String> = entries.iter().map(|s| s.to_string()).collect();
    assert_eq!(got, want, "entries");
    let doc = json(
        &dir,
        &[
            "--dead-code",
            "--no-graph",
            "--dead-code-format",
            "json",
            "--dead-code-confidence",
            "low",
            "--include-tests",
        ],
    );
    let got: BTreeSet<String> = doc["findings"]
        .as_array()
        .unwrap()
        .iter()
        .map(|f| f["qualified_name"].as_str().unwrap().to_string())
        .collect();
    let want: BTreeSet<String> = dead.iter().map(|s| s.to_string()).collect();
    assert_eq!(got, want, "dead findings");
}

/// A service method takes a `Request<…>` and returns a `Response<…>`;
/// another `#[async_trait]` impl in the same file is not one.
#[test]
fn tonic_services_enter_however_async_trait_is_written() {
    check(
        &[
            (
                "Cargo.toml",
                r##"[package]
name = "rs_tonic"
version = "0.1.0"
edition = "2021"
[dependencies]
tonic = "*"
async-trait = "*"
"##,
            ),
            (
                "src/main.rs",
                r##"mod other;
use tonic::{Request, Response, Status};
pub struct G; pub struct H; pub struct L; pub struct Q;
fn t1() {} fn t2() {} fn t3() {}
#[tonic::async_trait]
impl Greeter for G { async fn say_hello(&self, r: Request<HelloRequest>) -> Result<Response<HelloReply>, Status> { t1(); todo!() } }
#[async_trait]
impl pb::points_server::Points for H { async fn upsert(&self, r: Request<X>) -> Result<Response<Y>, Status> { t2(); todo!() } }
#[async_trait]
impl Storage for L { async fn load(&self, key: &str) -> Result<Vec<u8>, std::io::Error> { t3(); todo!() } }
pub trait Local { fn a(&self); }
#[tonic::async_trait]
impl Interceptor for Q { async fn intercept_it(&self) -> u32 { 1 } }
impl H { fn dead_inherent(&self) {} }
fn main() { }
"##,
            ),
            (
                "src/other.rs",
                r##"use async_trait::async_trait;
pub struct R;
#[async_trait]
impl Repo for R { async fn fetch(&self) -> u32 { 1 } }
"##,
            ),
        ],
        &[
            "network::tonic::rs_tonic::<G as Greeter>::say_hello -> rs_tonic::<G as Greeter>::say_hello",
            "network::tonic::rs_tonic::<H as pb::points_server::Points>::upsert -> rs_tonic::<H as pb::points_server::Points>::upsert",
        ],
        &[
            "rs_tonic::<L as Storage>::load",
            "rs_tonic::<Q as Interceptor>::intercept_it",
            "rs_tonic::H::dead_inherent",
            "rs_tonic::Local::a",
            "rs_tonic::other::<R as Repo>::fetch",
            "rs_tonic::t3",
        ],
    );
}

#[test]
fn rocket_launch_fairings_and_guards_are_live() {
    check(
        &[
            (
                "Cargo.toml",
                r##"[package]
name = "rs_rocket"
version = "0.1.0"
edition = "2021"
[dependencies]
rocket = "*"
"##,
            ),
            (
                "src/main.rs",
                r##"#[macro_use] extern crate rocket;
use rocket::fairing::{Fairing, Info, Kind};
use rocket::request::{self, FromRequest, Request};
fn r1() {} fn r2() {} fn r3() {}
#[get("/")] fn index() -> &'static str { r1(); "x" }
#[launch]
fn rocket() -> _ { r2(); rocket::build().mount("/", routes![index]) }
struct F;
#[rocket::async_trait]
impl Fairing for F { fn info(&self) -> Info { todo!() } async fn on_request(&self, r: &mut Request<'_>, d: &mut Data<'_>) { r3(); } }
impl F { fn dead_f(&self) {} }
struct U;
#[rocket::async_trait]
impl<'r> FromRequest<'r> for U { type Error = (); async fn from_request(r: &'r Request<'_>) -> request::Outcome<Self, ()> { todo!() } }
#[rocket::async_trait]
impl<'r> FromData<'r> for U { async fn from_data(r: &'r Request<'_>, d: Data<'r>) -> D { todo!() } }
impl<'a> FromParam<'a> for U { fn from_param(p: &'a str) -> Result<Self, ()> { todo!() } }
#[catch(404)] fn nf() {}
"##,
            ),
        ],
        &[
            "lifecycle::rocket-launch::rs_rocket::rocket -> rs_rocket::rocket",
            "network::rocket::get(\"/\") -> rs_rocket::index",
            "network::rocket::rs_rocket::nf -> rs_rocket::nf",
        ],
        &["rs_rocket::F::dead_f"],
    );
}

#[test]
fn module_nif_and_constructor_markers_enter() {
    check(
        &[
            (
                "Cargo.toml",
                r##"[package]
name = "rs_ffi"
version = "0.1.0"
edition = "2021"
[dependencies]
pyo3 = "*"
rustler = "*"
neon = "*"
mlua = "*"
ctor = "*"
"##,
            ),
            (
                "src/lib.rs",
                r##"use pyo3::prelude::*;
use proc_macro::TokenStream;
#[pymodule]
fn mymod(m: &Bound<'_, PyModule>) -> PyResult<()> { p1(); Ok(()) }
fn p1() {}
#[pymodule]
mod m2 { use super::*; #[pymodule_init] fn init(m: &Bound<'_, PyModule>) -> PyResult<()> { Ok(()) } fn dead_in_mod() {} #[pyfunction] fn pf() {} }
#[rustler::nif]
fn add(a: i64, b: i64) -> i64 { a + b }
#[rustler::nif(schedule = "DirtyCpu")]
fn slow(a: i64) -> i64 { a }
#[neon::export]
fn nx(a: f64) -> f64 { a }
#[neon::main]
fn nmain(mut cx: ModuleContext) -> NeonResult<()> { Ok(()) }
#[mlua::lua_module]
fn my_lua(lua: &Lua) -> LuaResult<LuaTable> { todo!() }
#[proc_macro]
pub fn pm(i: TokenStream) -> TokenStream { i }
#[proc_macro_derive(Foo, attributes(foo))]
pub fn pd(i: TokenStream) -> TokenStream { i }
#[proc_macro_attribute]
pub fn pa(a: TokenStream, i: TokenStream) -> TokenStream { i }
#[ctor::ctor]
fn startup() { p1(); }
#[ctor::dtor]
unsafe fn shutdown() {}
fn dead_plain() {}
"##,
            ),
        ],
        &[
            "ffi::ffi-export::rs_ffi::m2::init -> rs_ffi::m2::init",
            "ffi::ffi-export::rs_ffi::m2::pf -> rs_ffi::m2::pf",
            "ffi::ffi-export::rs_ffi::mymod -> rs_ffi::mymod",
            "ffi::ffi-export::rs_ffi::nmain -> rs_ffi::nmain",
            "ffi::ffi-export::rs_ffi::nx -> rs_ffi::nx",
            "ffi::ffi-export::rs_ffi::pa -> rs_ffi::pa",
            "ffi::ffi-export::rs_ffi::pd -> rs_ffi::pd",
            "ffi::ffi-export::rs_ffi::pm -> rs_ffi::pm",
            "ffi::mlua::rs_ffi::my_lua -> rs_ffi::my_lua",
            "ffi::rustler::nif(\"DirtyCpu\") -> rs_ffi::slow",
            "ffi::rustler::rs_ffi::add -> rs_ffi::add",
            "lifecycle::ctor::rs_ffi::shutdown -> rs_ffi::shutdown",
            "lifecycle::ctor::rs_ffi::startup -> rs_ffi::startup",
        ],
        &["rs_ffi::dead_plain", "rs_ffi::m2::dead_in_mod"],
    );
}

/// `#[tauri::command]`, `#[shuttle_runtime::main]` and
/// `#[cortex_m_rt::entry]` in files with no `use`.
#[test]
fn a_path_is_evidence_without_a_use() {
    check(
        &[
            (
                "Cargo.toml",
                r##"[package]
name = "rs_scoped"
version = "0.1.0"
edition = "2021"
[dependencies]
tauri = "*"
shuttle-runtime = "*"
cortex-m-rt = "*"
"##,
            ),
            (
                "src/b.rs",
                r##"#[cortex_m_rt::entry]
fn start() -> ! { loop {} }
"##,
            ),
            (
                "src/main.rs",
                r##"#[tauri::command]
fn greet(name: &str) -> String { name.into() }
#[shuttle_runtime::main]
async fn main() -> shuttle_axum::ShuttleAxum { todo!() }
fn dead_s() {}
"##,
            ),
        ],
        &[
            "lifecycle::embedded-rt::rs_scoped::b::start -> rs_scoped::b::start",
            "lifecycle::shuttle::rs_scoped::main -> rs_scoped::main",
            "network::tauri::rs_scoped::greet -> rs_scoped::greet",
        ],
        &["rs_scoped::dead_s"],
    );
}

#[test]
fn interrupt_handlers_enter_through_a_hal_reexport() {
    check(
        &[
            (
                "Cargo.toml",
                r##"[package]
name = "rs_emb"
version = "0.1.0"
edition = "2021"
[dependencies]
cortex-m-rt = "*"
"##,
            ),
            (
                "src/main.rs",
                r##"use stm32f4xx_hal::{pac::interrupt, prelude::*};
#[interrupt]
fn TIM2() {}
#[exception]
fn SysTick() {}
#[pre_init]
unsafe fn before() {}
fn dead_e() {}
"##,
            ),
        ],
        &[
            "lifecycle::embedded-interrupt::rs_emb::SysTick -> rs_emb::SysTick",
            "lifecycle::embedded-interrupt::rs_emb::TIM2 -> rs_emb::TIM2",
            "lifecycle::embedded-interrupt::rs_emb::before -> rs_emb::before",
        ],
        &["rs_emb::dead_e"],
    );
}

#[test]
fn proptest_fixture_and_callgrind_shapes() {
    check(
        &[
            (
                "Cargo.toml",
                r##"[package]
name = "rs_harness"
version = "0.1.0"
edition = "2021"
[dependencies]
rstest = "*"
test-strategy = "*"
iai-callgrind = "*"
"##,
            ),
            (
                "src/lib.rs",
                r##"use iai_callgrind::{library_benchmark, library_benchmark_group, main};
#[library_benchmark]
#[bench::short(10)]
fn bench_it(n: u64) -> u64 { work(n) }
fn work(n: u64) -> u64 { n }
#[fixture]
fn prod_fixture() -> u32 { 1 }
library_benchmark_group!(name = g; benchmarks = bench_it);
main!(library_benchmark_groups = g);
"##,
            ),
            (
                "tests/a.rs",
                r##"use rstest::{fixture, rstest};
use test_strategy::proptest;
#[fixture]
fn conn() -> u32 { mk() }
fn mk() -> u32 { 1 }
#[rstest]
fn uses(conn: u32) { }
#[proptest]
fn prop(x: u32) { }
fn dead_t() {}
"##,
            ),
        ],
        &[
            "test::cargo-bench -> rs_harness::bench_it",
            "test::cargo-test -> rs_harness::tests::a::prop",
            "test::cargo-test -> rs_harness::tests::a::uses",
        ],
        &[
            "rs_harness::tests::a::dead_t",
            "rs_harness::tests::a::mk",
            "rs_harness::work",
        ],
    );
}

/// The same macro names from another crate, and traits the tree declares
/// under Rocket's and tonic's names.
#[test]
fn another_crate_s_markers_and_traits_enter_nothing() {
    check(
        &[
            (
                "Cargo.toml",
                r##"[package]
name = "rs_look"
version = "0.1.0"
edition = "2021"
[dependencies]
"##,
            ),
            (
                "src/main.rs",
                r##"use my_macros::{launch, nif, fixture, command, ctor, export, main, interrupt, proptest, lua_module};
#[launch] fn a_launch() {}
#[nif] fn a_nif() {}
#[fixture] fn a_fixture() {}
#[command] fn a_command() {}
#[ctor] fn a_ctor() {}
#[export] fn a_export() {}
#[interrupt] fn a_interrupt() {}
#[proptest] fn a_proptest() {}
#[lua_module] fn a_lua() {}
trait Fairing { fn on_request(&self); fn on_response(&self) {} }
struct S; impl Fairing for S { fn on_request(&self) {} }
trait FromRequest { fn from_request(); }
impl FromRequest for S { fn from_request() {} }
#[async_trait] impl Points for S { async fn upsert(&self, r: Req<X>) -> Result<Res<Y>, Err> { todo!() } }
fn main() {}
"##,
            ),
        ],
        &[
            "lifecycle::embedded-interrupt::rs_look::a_interrupt -> rs_look::a_interrupt",
            "test::cargo-test -> rs_look::a_proptest",
        ],
        &[
            "rs_look::<S as Fairing>::on_request",
            "rs_look::<S as FromRequest>::from_request",
            "rs_look::<S as Points>::upsert",
            "rs_look::Fairing::on_request",
            "rs_look::Fairing::on_response",
            "rs_look::FromRequest::from_request",
            "rs_look::a_ctor",
            "rs_look::a_export",
            "rs_look::a_launch",
            "rs_look::a_lua",
            "rs_look::a_nif",
        ],
    );
}

/// `#[interrupt]` from the tree's own proc-macro crate.
#[test]
fn an_attribute_macro_the_tree_defines_is_its_own() {
    check(
        &[
            (
                "Cargo.toml",
                r##"[package]
name = "own"
version = "0.1.0"
edition = "2021"
[dependencies]
mac = { path = "mac" }
"##,
            ),
            (
                "mac/Cargo.toml",
                r##"[package]
name = "mac"
version = "0.1.0"
edition = "2021"
[lib]
proc-macro = true
"##,
            ),
            (
                "mac/src/lib.rs",
                r##"use proc_macro::TokenStream;
#[proc_macro_attribute]
pub fn interrupt(a: TokenStream, i: TokenStream) -> TokenStream { i }
"##,
            ),
            (
                "src/main.rs",
                r##"use mac::interrupt;
#[interrupt]
fn not_an_isr() {}
fn main() {}
"##,
            ),
        ],
        &["ffi::ffi-export::mac::interrupt -> mac::interrupt"],
        &["own::not_an_isr"],
    );
}

/// An expansion's `use` once indexed the file's inline modules from a list
/// of its own and panicked.
#[test]
fn a_macro_expanding_to_a_use_inside_an_inline_module_is_read() {
    check(
        &[(
            "src/main.rs",
            r#"mod a {
    macro_rules! gen { () => { use std::fmt::Debug; pub fn made() {} }; }
    gen!();
}
fn main() { a::made(); }
"#,
        )],
        &[],
        &[],
    );
}
