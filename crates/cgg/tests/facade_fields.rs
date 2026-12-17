//! Rust: the facade/delegatee narrowing keeps a delegatee whose type the
//! facade's struct holds as a field: `Store::start` forwarding to
//! `self.inner.start()` is a newtype wrapper, and a receiver cgg cannot
//! type may hold either. A facade that only constructs the delegatee
//! locally still takes the delegatee's edge off, and so does every
//! other language's facade, field or not (deferred: there the exemption
//! added as many wrong candidates as right ones).

use assert_cmd::Command;
use std::fs;
use tempfile::TempDir;

fn callees(file: &str, body: &str, src: &str) -> Vec<String> {
    let tmp = TempDir::new().unwrap();
    fs::write(tmp.path().join(file), body).unwrap();
    let out = Command::cargo_bin("cgg")
        .unwrap()
        .args(["-t", "json", "--no-entry-nodes"])
        .arg(tmp.path())
        .output()
        .unwrap();
    assert!(out.status.success());
    let g: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    let c = &g["callables"];
    let qn = |id: &serde_json::Value| {
        c[id.as_str().unwrap()]["qualified_name"]
            .as_str()
            .unwrap()
            .to_string()
    };
    let mut v: Vec<String> = g["edges"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|e| qn(&e["src"]) == src)
        .map(|e| qn(&e["dst"]))
        .collect();
    v.sort();
    v
}

#[test]
fn rust_field_wrapper_keeps_the_delegatee() {
    let got = callees(
        "lib.rs",
        r#"
pub struct Core { n: u32 }
impl Core { pub fn start(&self) -> bool { true } }
pub struct Store { inner: Core }
impl Store { pub fn start(&self) -> bool { self.inner.start() } }
pub struct Holder;
pub fn check(h: Holder) { let x = h.get(); x.start(); }
"#,
        "crate::check",
    );
    assert_eq!(got, vec!["crate::Core::start", "crate::Store::start"]);
}

#[test]
fn rust_local_construction_is_still_a_facade() {
    let got = callees(
        "lib.rs",
        r#"
pub struct Core { n: u32 }
impl Core { pub fn go(&self) {} }
pub struct Facade;
impl Facade { pub fn go(&self) { let c = Core { n: 1 }; c.go(); } }
pub struct Holder;
pub fn check(h: Holder) { let x = h.get(); x.go(); }
"#,
        "crate::check",
    );
    assert_eq!(got, vec!["crate::Facade::go"]);
}

#[test]
fn typescript_field_wrapper_still_drops_the_delegatee() {
    let got = callees(
        "m.ts",
        r#"
class Core2 { start(): number { return 1; } }
class Store2 {
  private inner: Core2 = new Core2();
  start(): number { return this.inner.start(); }
}
function check2(store: any) { store.start(); }
"#,
        "check2",
    );
    assert_eq!(got, vec!["Store2.start"]);
}
