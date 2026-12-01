//! Whether a call is external depends only on the names its own language
//! family defines: a TypeScript call of `Input` imported from a package is
//! external even when a Java class in the same tree is called `Input`.

use std::fs;
use std::path::Path;

use assert_cmd::prelude::*;
use std::process::Command;
use tempfile::TempDir;

fn write(dir: &Path, rel: &str, body: &str) {
    let p = dir.join(rel);
    fs::create_dir_all(p.parent().unwrap()).unwrap();
    fs::write(p, body).unwrap();
}

fn unresolved_names(dir: &Path) -> Vec<String> {
    let out = Command::cargo_bin("cgg")
        .unwrap()
        .args(["-t", "json"])
        .arg(dir)
        .output()
        .unwrap();
    assert!(out.status.success());
    let g: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    g["unresolved"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|u| u["name"].as_str().map(str::to_string))
        .collect()
}

#[test]
fn another_languages_definition_does_not_make_a_call_known() {
    let tmp = TempDir::new().unwrap();
    write(
        tmp.path(),
        "web/widget.ts",
        "import { Input } from '@angular/core';\nexport class W {\n  @Input() name: string;\n  f() { return Input(); }\n}\n",
    );
    let alone = unresolved_names(tmp.path());
    write(
        tmp.path(),
        "srv/Input.java",
        "package srv;\npublic class Input {\n  public Input() {}\n}\n",
    );
    let mixed = unresolved_names(tmp.path());
    let count = |v: &[String]| v.iter().filter(|n| *n == "Input").count();
    assert_eq!(
        count(&alone),
        count(&mixed),
        "alone {alone:?}\nmixed {mixed:?}"
    );
}
