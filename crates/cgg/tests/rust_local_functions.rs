//! Rust functions declared inside another function: visible by bare name
//! in their block only, whatever type the function around them belongs to.

use std::fs;

use assert_cmd::prelude::*;
use std::process::Command;
use tempfile::TempDir;

/// Every edge as `caller@site line -> callee@declaration line confidence`.
fn edges(files: &[(&str, &str)]) -> Vec<String> {
    let dir = TempDir::new().unwrap();
    for (rel, body) in files {
        let p = dir.path().join(rel);
        fs::create_dir_all(p.parent().unwrap()).unwrap();
        fs::write(p, body).unwrap();
    }
    let out = Command::cargo_bin("cgg")
        .expect("cgg binary")
        .args(["-t", "json", "--jobs", "1", "--no-entry-nodes"])
        .arg(dir.path())
        .assert()
        .success();
    let doc: serde_json::Value =
        serde_json::from_slice(&out.get_output().stdout).expect("json graph");
    let node = |id: &serde_json::Value| &doc["callables"][id.as_str().unwrap()];
    let mut es: Vec<String> = doc["edges"]
        .as_array()
        .unwrap()
        .iter()
        .map(|e| {
            format!(
                "{}@{} -> {}@{} {}",
                node(&e["src"])["simple_name"].as_str().unwrap(),
                e["site_line"],
                node(&e["dst"])["simple_name"].as_str().unwrap(),
                node(&e["dst"])["start_line"],
                e["confidence"].as_str().unwrap()
            )
        })
        .collect();
    es.sort();
    es
}

#[test]
fn a_nested_function_is_reached_from_its_block_only() {
    let es = edges(&[(
        "src/lib.rs",
        r##"pub struct A;
impl A {
    pub fn m(&self) {
        fn step() {}
        step();
        self.step();
    }
    fn step(&self) {}
    pub fn n(&self) {
        self.step();
        A::step(self);
    }
    pub fn k(&self) -> u8 {
        #[cfg(unix)]
        fn imp() -> u8 { 1 }
        #[cfg(not(unix))]
        fn imp() -> u8 { 2 }
        imp()
    }
}
pub fn outside() { imp(); step(); }
"##,
    )]);
    assert_eq!(
        es,
        [
            "k@18 -> imp@15 medium",
            "k@18 -> imp@17 medium",
            "m@5 -> step@4 high",
            "m@6 -> step@8 high",
            "n@10 -> step@8 high",
            "n@11 -> step@8 high",
        ]
    );
}
