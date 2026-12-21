//! The facade/delegatee narrowing and its exemptions. Rust keeps a
//! delegatee whose type the facade's struct holds as a field:
//! `Store::start` forwarding to `self.inner.start()` is a newtype
//! wrapper, and a receiver cgg cannot type may hold either. A facade that
//! only constructs the delegatee locally still takes the delegatee's edge
//! off. Elsewhere a held field keeps the delegatee only when the receiver
//! names the delegatee's side (the field, or its class) and not the
//! facade's; and a delegatee reached through `super` stays when another
//! class inherits it unchanged (a Dart mixin used twice) and the receiver
//! names the delegatee's class or that heir.

use assert_cmd::Command;
use std::fs;
use tempfile::TempDir;

fn callees(file: &str, body: &str, src: &str) -> Vec<String> {
    callees_in(&[(file, body)], src)
        .into_iter()
        .map(|(d, _)| d)
        .collect()
}

/// Every callee of `src` with the edge's confidence, over several files.
fn callees_in(files: &[(&str, &str)], src: &str) -> Vec<(String, String)> {
    let tmp = TempDir::new().unwrap();
    for (file, body) in files {
        fs::write(tmp.path().join(file), body).unwrap();
    }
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
    let mut v: Vec<(String, String)> = g["edges"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|e| qn(&e["src"]) == src)
        .map(|e| {
            (
                qn(&e["dst"]),
                e["confidence"].as_str().unwrap_or_default().to_string(),
            )
        })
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

const TS_REPO: &str = r#"
export class Repository { save(item: number) { return item; } }
"#;

const TS_SERVICE: &str = r#"
import { Repository } from "./repo";
export class UserService {
  private repo: Repository;
  constructor(repo: Repository) { this.repo = repo; }
  save(item: number) { return this.repo.save(item); }
}
"#;

fn ts_callees(use_body: &str, src: &str) -> Vec<(String, String)> {
    callees_in(
        &[
            ("repo.ts", TS_REPO),
            ("service.ts", TS_SERVICE),
            ("use.ts", use_body),
        ],
        src,
    )
}

fn pair(d: &str, c: &str) -> (String, String) {
    (d.to_string(), c.to_string())
}

#[test]
fn typescript_receiver_naming_the_held_class_keeps_the_delegatee() {
    let got = ts_callees(
        "export function handle(repository: any) { repository.save(1); }\n",
        "handle",
    );
    assert!(got.contains(&pair("Repository.save", "medium")), "{got:?}");
    assert!(got.contains(&pair("UserService.save", "medium")), "{got:?}");
}

#[test]
fn typescript_receiver_named_like_the_field_keeps_the_delegatee() {
    let got = ts_callees(
        r#"
export class OrderService {
  constructor(private store: any) {}
  save(item: number) { return this.store.repo.save(item); }
}
"#,
        "OrderService.save",
    );
    assert!(got.contains(&pair("Repository.save", "medium")), "{got:?}");
}

#[test]
fn typescript_receiver_naming_neither_side_still_drops_the_delegatee() {
    let got = ts_callees(
        "export function serve(service: any) { service.save(1); }\n",
        "serve",
    );
    assert!(!got.iter().any(|(d, _)| d == "Repository.save"), "{got:?}");
    assert!(got.contains(&pair("UserService.save", "medium")), "{got:?}");
}

/// A wrapper named like the receiver keeps the narrowing: `gesture.up()`
/// runs `TestGesture.up`, not the pointer it holds; `pointer.up()` may
/// run either.
#[test]
fn typescript_receiver_naming_the_facade_drops_the_held_delegatee() {
    let body = r#"
export class TestPointer { up() { return 1; } }
export class TestGesture {
  private _pointer: TestPointer;
  constructor() { this._pointer = new TestPointer(); }
  up() { return this._pointer.up(); }
}
export function g(gesture: any) { gesture.up(); }
export function p(pointer: any) { pointer.up(); }
"#;
    let g = callees_in(&[("g.ts", body)], "g");
    assert_eq!(g, vec![pair("TestGesture.up", "medium")]);
    let p = callees_in(&[("g.ts", body)], "p");
    assert!(p.contains(&pair("TestPointer.up", "medium")), "{p:?}");
}

#[test]
fn python_annotated_field_keeps_the_delegatee_for_a_named_receiver() {
    let files = [
        (
            "repo.py",
            "class Repository:\n    def save(self, item):\n        return item\n",
        ),
        (
            "service.py",
            "from repo import Repository\n\nclass UserService:\n    def __init__(self, repo: Repository):\n        self.repo: Repository = repo\n\n    def save(self, item):\n        return self.repo.save(item)\n",
        ),
        (
            "use.py",
            "def handle(repository, item):\n    repository.save(item)\n\n\ndef serve(service, item):\n    service.save(item)\n",
        ),
    ];
    // The facade's own delegation stays certain.
    let own = callees_in(&files, "service.UserService.save");
    assert_eq!(own, vec![pair("repo.Repository.save", "high")]);
    let h = callees_in(&files, "use.handle");
    assert!(h.contains(&pair("repo.Repository.save", "medium")), "{h:?}");
    let s = callees_in(&files, "use.serve");
    assert!(!s.iter().any(|(d, _)| d == "repo.Repository.save"), "{s:?}");
}

/// Dart: `Animator.dispose` calls `super.dispose()` on its mixin; `Clock`
/// mixes the same mixin in without overriding, so an untyped
/// `clock.dispose()` may run the mixin's body. A receiver naming neither
/// side, and a mixin only `Only` uses, stay narrowed.
#[test]
fn dart_mixin_used_unchanged_elsewhere_keeps_the_delegatee() {
    let body = r#"
mixin Ticker {
  void dispose() {
    print('t');
  }
}

class Base {}

class Animator extends Base with Ticker {
  @override
  void dispose() {
    super.dispose();
  }
}

class Clock extends Base with Ticker {}

void close(dynamic clock) {
  clock.dispose();
}

void drop(dynamic thing) {
  thing.dispose();
}

mixin Solo {
  void shut() {}
}

class Only with Solo {
  @override
  void shut() {
    super.shut();
  }
}

void stop(dynamic mySolo) {
  mySolo.shut();
}
"#;
    let close = callees_in(&[("m.dart", body)], "close");
    assert!(
        close.contains(&pair("Ticker::dispose", "medium")),
        "{close:?}"
    );
    assert!(
        close.contains(&pair("Animator::dispose", "medium")),
        "{close:?}"
    );
    let drop = callees_in(&[("m.dart", body)], "drop");
    assert_eq!(drop, vec![pair("Animator::dispose", "medium")]);
    let stop = callees_in(&[("m.dart", body)], "stop");
    assert_eq!(stop, vec![pair("Only::shut", "medium")]);
}
