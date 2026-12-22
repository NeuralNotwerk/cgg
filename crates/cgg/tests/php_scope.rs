//! PHP name lookup: braced and repeated namespaces in one file, classes
//! with no method of their own, constructed locals, copies told apart by
//! namespace, and what the PHP engine calls itself.

use assert_cmd::Command;
use std::fs;
use std::path::Path;

fn write(dir: &Path, name: &str, body: &str) {
    let p = dir.join(name);
    if let Some(parent) = p.parent() {
        fs::create_dir_all(parent).unwrap();
    }
    fs::write(p, body).unwrap();
}

/// `src -> dst@FILE:LINE confidence`, sorted.
fn edges(dir: &Path) -> Vec<String> {
    let r = Command::cargo_bin("cgg")
        .unwrap()
        .arg(dir)
        .args(["-t", "json", "-q", "--jobs", "1"])
        .output()
        .unwrap();
    assert!(r.status.success(), "{}", String::from_utf8_lossy(&r.stderr));
    let doc: serde_json::Value = serde_json::from_slice(&r.stdout).unwrap();
    let callables = doc["callables"].as_object().unwrap();
    let mut out: Vec<String> = doc["edges"]
        .as_array()
        .unwrap()
        .iter()
        .map(|e| {
            let c = |k: &str| &callables[e[k].as_str().unwrap()];
            let file = doc["files"][c("dst")["file"].as_str().unwrap_or("")]["path"]
                .as_str()
                .unwrap_or("")
                .rsplit('/')
                .next()
                .unwrap_or("")
                .to_string();
            format!(
                "{} -> {}@{file}:{} {}",
                c("src")["qualified_name"].as_str().unwrap(),
                c("dst")["qualified_name"].as_str().unwrap(),
                c("dst")["start_line"],
                e["confidence"].as_str().unwrap(),
            )
        })
        .collect();
    out.sort();
    out.dedup();
    out
}

#[test]
fn braced_namespaces_in_one_file_resolve_their_imports() {
    let tmp = tempfile::TempDir::new().unwrap();
    write(
        tmp.path(),
        "a.php",
        r"<?php
namespace A {
  function f() {}
  class K { static function s() {} }
}
namespace {
  function f() {}
  function top() { f(); A\f(); }
}
namespace M {
  use function A\f;
  use A\K;
  function c1() { f(); }
  function c2() { \A\f(); }
  function c3() { K::s(); }
}
namespace N {
  function c4() { f(); }
}
",
    );
    assert_eq!(
        edges(tmp.path()),
        [
            "c1 -> f@a.php:3 high",
            "c2 -> f@a.php:3 high",
            "c3 -> K::s@a.php:4 high",
            // No `use` in `N`: the global function, never `A`'s.
            "c4 -> f@a.php:7 high",
            "top -> f@a.php:3 high",
            "top -> f@a.php:7 high",
        ]
    );
}

#[test]
fn same_named_classes_of_two_namespaces_in_one_file_stay_apart() {
    let tmp = tempfile::TempDir::new().unwrap();
    write(
        tmp.path(),
        "a.php",
        r"<?php
namespace A;
class K {
  function run() { $this->h(); }
  function h() {}
}
namespace B;
use A\{K as Base, function g as ag};
class K extends Base {
  function h() {}
  function go() { $this->h(); parent::h(); }
}
function f() {}
function c() { namespace\f(); g(); }
namespace C;
function g() {}
",
    );
    assert_eq!(
        edges(tmp.path()),
        [
            "K::go -> K::h@a.php:10 high",
            "K::go -> K::h@a.php:5 high",
            "K::run -> K::h@a.php:5 high",
            // `g()` in `B` is neither `C`'s function nor a global one.
            "c -> f@a.php:13 high",
        ]
    );
}
