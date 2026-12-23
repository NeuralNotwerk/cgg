//! Go receivers typed through struct fields: `s.db.Get()`, `x := s.db`,
//! promoted members, fields of another package's structs, and the
//! receivers whose methods are not the tree's.

use std::collections::BTreeSet;
use std::fs;
use std::path::Path;

use assert_cmd::prelude::*;
use std::process::Command;
use tempfile::TempDir;

/// The graph of `files` (a `go.mod` for `ex.com/app` added), with `args`.
fn graph(files: &[(&str, &str)], args: &[&str]) -> serde_json::Value {
    let dir = TempDir::new().unwrap();
    fs::write(dir.path().join("go.mod"), "module ex.com/app\n\ngo 1.22\n").unwrap();
    for (rel, body) in files {
        let p = dir.path().join(rel);
        fs::create_dir_all(p.parent().unwrap_or(Path::new("."))).unwrap();
        fs::write(p, body).unwrap();
    }
    let out = Command::cargo_bin("cgg")
        .expect("cgg binary")
        .args(["-t", "json", "--jobs", "1"])
        .args(args)
        .arg(dir.path())
        .assert()
        .success();
    serde_json::from_slice(&out.get_output().stdout).expect("json graph")
}

/// Every edge as `caller -> callee confidence`.
fn edges(doc: &serde_json::Value) -> BTreeSet<String> {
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
        .map(|e| {
            format!(
                "{} -> {} {}",
                name(&e["src"]),
                name(&e["dst"]),
                e["confidence"].as_str().unwrap_or_default()
            )
        })
        .collect()
}

/// The callees of `caller`, each with its confidence.
fn callees(es: &BTreeSet<String>, caller: &str) -> Vec<String> {
    es.iter()
        .filter_map(|e| e.strip_prefix(&format!("{caller} -> ")))
        .map(str::to_string)
        .collect()
}

/// `store` has the types; `other.T` has a method of every name called, so
/// a receiver left untyped reaches it too.
const STORE: &str = r##"package store

import "net/http"

type Base struct{}

func (b *Base) Ping() {}

type DB struct {
	*Base
	Conn *Conn
}

func (d *DB) Fetch() {}

type Conn struct{}

func (c *Conn) Dial() {}

type Box[T any] struct {
	item T
	db   *DB
}

type Saver interface{ Save() }

type Handle = DB

type Remote struct {
	*http.Client
}

var Default = &DB{}

func Open() (*DB, error) { return nil, nil }
"##;

const OTHER: &str = r##"package other

type T struct{}

func (t *T) Fetch() {}
func (t *T) Ping()  {}
func (t *T) Dial()  {}
func (t *T) Save()  {}
func (t *T) Work()  {}
func (t *T) Do()    {}
func (t *T) Query() {}
func (t *T) hook()  {}
"##;

const DEPS: &str = r##"package web

import (
	"net/http"

	"ex.com/app/store"
)

type client struct{}

func (c *client) Work() {}

type inner struct{ db *store.DB }

type Server struct {
	inner
	c      *client
	a, b   *store.DB
	box    store.Box[int]
	saver  store.Saver
	handle store.Handle
	hc     *http.Client
	remote store.Remote
	hook   func()
}
"##;

fn web(body: &str) -> BTreeSet<String> {
    let web = format!("package web\n\n{body}");
    edges(&graph(
        &[
            ("store/store.go", STORE),
            ("other/other.go", OTHER),
            ("web/deps.go", DEPS),
            ("web/web.go", &web),
        ],
        &[],
    ))
}

#[test]
fn a_field_types_the_call_through_it() {
    let es = web(r##"
func (s *Server) Own()       { s.c.Work() }
func (s Server) Imported()   { s.b.Fetch() }
func (s *Server) Promoted()  { s.a.Ping() }
func (s *Server) Embedded()  { s.db.Fetch(); s.inner.db.Fetch() }
func (s *Server) Deep()      { s.a.Conn.Dial() }
func (s *Server) Generic()   { s.box.db.Fetch() }
func (s *Server) Interface() { s.saver.Save() }
func (s *Server) Alias()     { s.handle.Fetch() }
func Param(srv *Server)      { srv.c.Work() }
func Local()                 { srv := &Server{}; srv.c.Work() }
func Closure(s *Server)      { go func() { s.c.Work() }() }
"##);
    for (caller, want) in [
        ("web.Server.Own", "web.client.Work high"),
        ("web.Server.Imported", "store.DB.Fetch high"),
        ("web.Server.Promoted", "store.Base.Ping high"),
        ("web.Server.Embedded", "store.DB.Fetch high"),
        ("web.Server.Deep", "store.Conn.Dial high"),
        ("web.Server.Generic", "store.DB.Fetch high"),
        ("web.Server.Interface", "store.Saver.Save high"),
        ("web.Server.Alias", "store.DB.Fetch high"),
        ("web.Param", "web.client.Work high"),
        ("web.Local", "web.client.Work high"),
        ("web.Closure", "web.client.Work high"),
    ] {
        assert_eq!(callees(&es, caller), [want], "{caller}: {es:#?}");
    }
}

#[test]
fn a_local_copied_from_a_field_has_its_type() {
    let es = web(r##"
func (s *Server) Copy()   { x := s.a; x.Fetch() }
func (s *Server) Twice()  { x := s.a; y := x; y.Conn.Dial() }
func (s *Server) Addr()   { x := &s.box; x.db.Fetch() }
func (s *Server) Hidden() { s := s.a; s.Fetch() }
func (s *Server) Block() {
	x := s.a
	if x := s.c; x != nil {
		x.Work()
	}
	x.Ping()
}
"##);
    for (caller, want) in [
        ("web.Server.Copy", &["store.DB.Fetch high"][..]),
        ("web.Server.Twice", &["store.Conn.Dial high"]),
        ("web.Server.Addr", &["store.DB.Fetch high"]),
        ("web.Server.Hidden", &["store.DB.Fetch high"]),
        (
            "web.Server.Block",
            &["store.Base.Ping high", "web.client.Work high"],
        ),
    ] {
        assert_eq!(callees(&es, caller), want, "{caller}: {es:#?}");
    }
}

#[test]
fn a_declared_var_has_its_type_whatever_its_value() {
    let es = edges(&graph(
        &[
            ("store/store.go", STORE),
            ("other/other.go", OTHER),
            ("web/deps.go", DEPS),
            (
                "web/web.go",
                r##"package web

import "ex.com/app/store"

func load(s *Server) *store.DB { return s.a }

func (s *Server) FromCall()  { var x *store.DB = load(s); x.Fetch() }
func (s *Server) FromField() { var x *store.DB = s.a; x.Fetch() }
func (s *Server) OwnType()   { var x *client = s.c; x.Work() }
func FromVar()               { store.Default.Conn.Dial() }
"##,
            ),
        ],
        &[],
    ));
    for (caller, want) in [
        (
            "web.Server.FromCall",
            &["store.DB.Fetch high", "web.load high"][..],
        ),
        ("web.Server.FromField", &["store.DB.Fetch high"]),
        ("web.Server.OwnType", &["web.client.Work high"]),
        ("web.FromVar", &["store.Conn.Dial high"]),
    ] {
        assert_eq!(callees(&es, caller), want, "{caller}: {es:#?}");
    }
}

/// A dependency's type and a function held in a field have no method of
/// the tree, whatever shares the name.
#[test]
fn a_receiver_that_is_not_the_trees_binds_nothing() {
    let files = [
        ("store/store.go", STORE),
        ("other/other.go", OTHER),
        ("web/deps.go", DEPS),
        (
            "web/web.go",
            r##"package web

import "net/http"

func (s *Server) Field()    { s.hc.Do(nil) }
func (s *Server) Copy()     { hc := s.hc; hc.Do(nil) }
func (s *Server) Promoted() { s.remote.Do(nil) }
func Chain(r *http.Request) { r.URL.Query() }
func (s *Server) Func()     { s.hook() }
"##,
        ),
    ];
    let doc = graph(&files, &[]);
    let es = edges(&doc);
    for caller in ["Server.Field", "Server.Copy", "Server.Promoted", "Chain"] {
        assert!(callees(&es, &format!("web.{caller}")).is_empty(), "{es:#?}");
    }
    assert!(callees(&es, "web.Server.Func").is_empty(), "{es:#?}");
    let hook = doc["unresolved"]
        .as_array()
        .unwrap()
        .iter()
        .find(|u| u["name"] == "hook")
        .expect("the call of a field is on record");
    assert_eq!(hook["reason"]["stage"], "shadowed-by-local");
}

/// What cgg cannot follow keeps its by-name reading, never `high`: a type
/// parameter's value, what a generic helper gives.
#[test]
fn an_unknown_link_leaves_the_receiver_untyped() {
    let es = web(r##"
type loose[T any] struct {
	m map[string]T
	x struct{ v T }
}

func (l *loose[T]) Anonymous() { l.x.v.Work() }

func (l *loose[T]) Untyped() {
	for _, v := range l.m {
		v.Work()
	}
}
"##);
    for caller in ["web.loose.Anonymous", "web.loose.Untyped"] {
        assert_eq!(
            callees(&es, caller),
            ["other.T.Work medium", "web.client.Work medium"],
            "{es:#?}"
        );
    }
}

/// The element of a map and a member of an anonymous struct are typed.
#[test]
fn an_element_and_an_anonymous_field_type_the_call() {
    let es = web(r##"
type tight struct {
	m map[string]*client
	x struct{ c *client }
}

func (l *tight) Anonymous() { l.x.c.Work() }

func (l *tight) Element() {
	for _, v := range l.m {
		v.Work()
	}
}
"##);
    for caller in ["web.tight.Anonymous", "web.tight.Element"] {
        assert_eq!(callees(&es, caller), ["web.client.Work high"], "{es:#?}");
    }
}

/// Two embedded types at one depth, and a dependency's embedded type that
/// may declare the name nearer.
#[test]
fn promotion_is_certain_only_when_nothing_can_hide_it() {
    let es = web(r##"
type left struct{}

func (left) Work() {}

type both struct {
	left
	*client
}

type mid struct{ *client }

type holder struct {
	b both
	n near
}

type near struct {
	mid
	http.Handler
}

type beside struct {
	*client
	http.Handler
}

func (b *beside) Beside() { b.Work() }
func (h *holder) Both() { h.b.Work() }
func (h *holder) Near() { h.n.Work() }
"##
    .replacen("\ntype left", "import \"net/http\"\n\ntype left", 1)
    .as_str());
    assert!(
        callees(&es, "web.holder.Both")
            .iter()
            .all(|c| c.ends_with("medium")),
        "{es:#?}"
    );
    // At one depth with it, the dependency's cannot have the name.
    assert_eq!(
        callees(&es, "web.beside.Beside"),
        ["web.client.Work high"],
        "{es:#?}"
    );
    assert_eq!(
        callees(&es, "web.holder.Near"),
        ["web.client.Work medium"],
        "{es:#?}"
    );
}
