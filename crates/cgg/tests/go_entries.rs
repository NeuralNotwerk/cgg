//! Entries of Go types: methods of a type embedding a framework's type.

use std::collections::BTreeSet;
use std::fs;
use std::path::Path;

use assert_cmd::prelude::*;
use std::process::Command;
use tempfile::TempDir;

/// The entry edges of `files` (a `go.mod` for `ex.com/app` added) under
/// the user rules `rules`, as `entry -> handler confidence`.
fn entries(files: &[(&str, &str)], rules: &str) -> BTreeSet<String> {
    let dir = TempDir::new().unwrap();
    let write = |rel: &str, body: &str| {
        let p = dir.path().join(rel);
        fs::create_dir_all(p.parent().unwrap_or(Path::new("."))).unwrap();
        fs::write(p, body).unwrap();
    };
    write("rules.toml", rules);
    write("src/go.mod", "module ex.com/app\n\ngo 1.22\n");
    for (rel, body) in files {
        write(&format!("src/{rel}"), body);
    }
    let out = Command::cargo_bin("cgg")
        .expect("cgg binary")
        .args(["-t", "json", "--jobs", "1", "--roots"])
        .arg(dir.path().join("rules.toml"))
        .arg(dir.path().join("src"))
        .assert()
        .success();
    let doc: serde_json::Value =
        serde_json::from_slice(&out.get_output().stdout).expect("json graph");
    let name = |id: &serde_json::Value| {
        doc["callables"][id.as_str().unwrap_or_default()]["qualified_name"]
            .as_str()
            .unwrap_or_default()
            .to_string()
    };
    doc["edges"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|e| {
            let src = name(&e["src"]);
            let entry = src.strip_prefix("<framework-entry>::")?.to_string();
            Some(format!(
                "{entry} -> {} {}",
                name(&e["dst"]),
                e["confidence"].as_str().unwrap_or_default()
            ))
        })
        .collect()
}

/// The handlers alone.
fn handlers(files: &[(&str, &str)], rules: &str) -> Vec<String> {
    entries(files, rules)
        .iter()
        .filter_map(|e| e.split(" -> ").nth(1)?.split(' ').next())
        .map(str::to_string)
        .collect::<BTreeSet<_>>()
        .into_iter()
        .collect()
}

const MVC: &str = r##"
[[framework]]
id = "acmemvc"
language = "go"
kind = "network"
detect = ["github.com/acme/web"]
base_types = ["Controller"]
"##;

#[test]
fn a_base_type_matches_the_receivers_embedded_types() {
    let users = r##"package users

import web "github.com/acme/web/v2/server"

type Base struct{ web.Controller }

func (b *Base) Prepare() {}

type UserController struct {
	Base
	name string
}

func (c *UserController) Get()  {}
func (c *UserController) load() {}

type PointerController struct{ *web.Controller }

func (c PointerController) Post() {}

type Plain struct{ c web.Controller }

func (p *Plain) Get() {}
"##;
    // A `Controller` of the tree is not the framework's, even in a file
    // importing it, nor is a `Base` of another package.
    let other = r##"package jobs

import _ "github.com/acme/web/v2/server"

type Controller struct{}

type Base struct{}

type Worker struct {
	Controller
	Base
}

func (w *Worker) Run() {}
"##;
    assert_eq!(
        handlers(&[("users/users.go", users), ("jobs/jobs.go", other)], MVC),
        [
            "users.Base.Prepare",
            "users.PointerController.Post",
            "users.UserController.Get",
        ]
    );
}

#[test]
fn methods_limits_which_methods_of_a_base_type_enter() {
    let src = "package a\n\nimport \"github.com/acme/web\"\n\n\
               type C struct{ web.Controller }\n\n\
               func (c *C) Get() {}\nfunc (c *C) Helper() {}\n";
    let rules = format!("{MVC}methods = [\"Get\"]\n");
    assert_eq!(handlers(&[("a/a.go", src)], &rules), ["a.C.Get"]);
}

/// A pattern names generated code, which the tree itself may hold; the
/// generated type's own stubs are not entries.
#[test]
fn a_pattern_takes_a_generated_base_of_the_tree() {
    let rules = r##"
[[framework]]
id = "acmerpc"
language = "go"
kind = "network"
detect = ["github.com/acme/rpc"]
base_types = ["Unimplemented*Server"]
"##;
    let pb = r##"package pb

import "github.com/acme/rpc"

type GreeterServer interface {
	Hello(rpc.Context) error
	mustEmbedUnimplementedGreeterServer()
}

type UnimplementedGreeterServer struct{}

func (UnimplementedGreeterServer) Hello(rpc.Context) error { return nil }
"##;
    let server = r##"package server

import "ex.com/app/pb"

type greeter struct{ pb.UnimplementedGreeterServer }

func (g *greeter) Hello(ctx any) error { return g.check() }
func (g *greeter) check() error        { return nil }
"##;
    assert_eq!(
        handlers(&[("pb/g.go", pb), ("server/s.go", server)], rules),
        ["server.greeter.Hello"]
    );
}
