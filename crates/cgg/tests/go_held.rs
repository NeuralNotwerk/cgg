//! Go: methods a dependency may call through an interface, having been
//! given a value of their type, under `--dead-code`.

use std::collections::BTreeMap;
use std::fs;

use assert_cmd::prelude::*;
use std::process::Command;
use tempfile::TempDir;

/// The findings of a package of these files, by name: how sure, and what
/// holds the value.
fn dead(files: &[(&str, &str)]) -> BTreeMap<String, (String, Option<String>)> {
    let dir = TempDir::new().unwrap();
    fs::write(dir.path().join("go.mod"), "module ex.com/app\n\ngo 1.22\n").unwrap();
    for (name, body) in files {
        fs::write(dir.path().join(name), body).unwrap();
    }
    let out = Command::cargo_bin("cgg")
        .expect("cgg binary")
        .args(["--dead-code", "--dead-code-format", "json", "--no-graph"])
        .args(["--dead-code-confidence", "low"])
        .arg(dir.path())
        .assert()
        .success();
    let doc: serde_json::Value =
        serde_json::from_slice(&out.get_output().stdout).expect("json");
    let text = |v: &serde_json::Value| v.as_str().unwrap_or_default().to_string();
    doc["findings"]
        .as_array()
        .unwrap()
        .iter()
        .map(|f| {
            let mut by = f["evidence"].as_array().into_iter().flatten();
            let by = by.find_map(|e| e["object"].as_str().map(String::from));
            (text(&f["qualified_name"]), (text(&f["confidence"]), by))
        })
        .collect()
}

const HEAD: &str = r##"package main

import (
	"encoding/json"
	"fmt"

	"ext.org/enc"
	"ext.org/svc"
)

"##;

fn check(body: &str, want: &[(&str, &str, Option<&str>)]) {
    let found = dead(&[("main.go", &format!("{HEAD}{body}"))]);
    for (name, conf, by) in want {
        let got = found.get(&format!("main.{name}"));
        let got = got.map(|(c, b)| (c.as_str(), b.as_deref()));
        assert_eq!(got, Some((*conf, *by)), "{name}: {found:?}");
    }
}

#[test]
fn a_value_given_to_a_dependency_may_have_its_methods_called() {
    let body = r##"
type program struct{}
func (p *program) Start() { p.boot() }
func (p *program) stop()  {}
func (p *program) boot()  {}
type encoder struct{}
func (e *encoder) Encode() {}
var _ enc.Encoder = (*encoder)(nil)
type handler struct{}
func (h *handler) Serve() {}
type server struct{ h enc.Handler }
type lone struct{}
func (l lone) Start() {}
type own struct{}
func (o own) Do() {}
func use(o own) {}
func main() {
	svc.Run(&program{})
	_ = server{h: &handler{}}
	use(own{})
}
"##;
    check(
        body,
        &[
            ("program.Start", "low", Some("ext.org/svc.Run")),
            ("program.stop", "medium", None),
            ("encoder.Encode", "low", Some("ext.org/enc.Encoder")),
            ("handler.Serve", "low", Some("ext.org/enc.Handler")),
            // Never given to anything outside the tree.
            ("lone.Start", "medium", None),
            ("own.Do", "medium", None),
        ],
    );
    // What such a method calls runs when it does.
    let found = dead(&[("main.go", &format!("{HEAD}{body}"))]);
    assert!(!found.contains_key("main.program.boot"), "{found:?}");
}

#[test]
fn what_prints_or_encodes_a_value_calls_only_the_known_methods() {
    check(
        r##"
type inner struct{}
func (i inner) String() string { return "" }
type shown struct{ in inner }
func (s shown) String() string { return "" }
func (s shown) Other()         {}
type quiet struct{}
func (q quiet) String() string { return "" }
func main() {
	fmt.Println(shown{})
	json.Marshal(shown{})
}
"##,
        &[
            ("shown.String", "low", Some("encoding/json.Marshal")),
            ("shown.Other", "medium", None),
            ("inner.String", "low", Some("encoding/json.Marshal")),
            ("quiet.String", "medium", None),
        ],
    );
}

#[test]
fn the_types_one_holder_takes_share_what_it_calls() {
    check(
        r##"
type a struct{}
func (a) Serve() {}
func (a) Extra() {}
type b struct{}
func (b) Serve() {}
type row struct{ Name string }
func (r row) Render() {}
func (r row) GetName() string { return r.Name }
func main() {
	svc.Add(a{})
	svc.Add(b{})
	svc.Create(row{})
}
"##,
        &[
            ("a.Serve", "low", Some("ext.org/svc.Add")),
            ("b.Serve", "low", Some("ext.org/svc.Add")),
            // `b` has no such method: no interface both meet names it.
            ("a.Extra", "medium", None),
            // Data handed to a store is not called back.
            ("row.Render", "medium", None),
            ("row.GetName", "medium", None),
        ],
    );
}
