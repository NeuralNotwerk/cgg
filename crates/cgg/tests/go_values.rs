//! Go receivers that are values of written-out types: what a method, an
//! element, a range, a channel or a function literal's parameter gives,
//! anonymous structs, and `type A B`.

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

const STORE: &str = r##"package store

type Item struct{ name string }

func (i *Item) Ping()  {}
func (i *Item) Child() *Item { return i }

type Other struct{}

func (o *Other) Ping()        {}
func (o *Other) Child() *Other { return o }
func (o *Other) Run()         {}

type Coll struct{ items []*Item }

func (c *Coll) Copy() *Coll            { return c }
func (c *Coll) First() (*Item, error)  { return c.items[0], nil }
func (c *Coll) Two() (int, *Item)      { return 0, nil }
func (c *Coll) All() []*Item           { return c.items }
func (c *Coll) ByName() map[string]*Item { return nil }
func (c *Coll) Run()                   {}

func List() []*Item { return nil }
func Open() (*Coll, error) { return nil, nil }

var Registry = map[string]*Item{}
"##;

/// Every callee of `caller`, all of them `high`, without the confidence.
fn certain(es: &BTreeSet<String>, caller: &str) -> Vec<String> {
    callees(es, caller)
        .iter()
        .map(|e| match e.strip_suffix(" high") {
            Some(name) => name.to_string(),
            None => panic!("{caller} -> {e}"),
        })
        .collect()
}

#[test]
fn a_value_has_the_type_it_was_declared_with() {
    let app = r##"package app

import (
	"database/sql"
	"ex.com/app/store"
)

type Items []*store.Item

type server struct {
	c     *store.Coll
	items []*store.Item
	byKey map[string]*store.Item
	nested map[string][]store.Item
	ch    chan *store.Item
	in    struct {
		coll *store.Coll
	}
	db *sql.DB
	its Items
	mk func() *store.Item
}

func (s *server) methodResult() {
	x := s.c.Copy()
	x.Run()
}
func (s *server) chained() { s.c.Copy().Run() }
func (s *server) twoResults() {
	it, err := s.c.First()
	_ = err
	it.Ping()
}
func (s *server) secondResult() {
	_, it := s.c.Two()
	it.Ping()
}
func (s *server) elem(i int) { s.items[i].Ping() }
func (s *server) mapElem(k string) { s.byKey[k].Ping() }
func (s *server) commaOk(k string) {
	if it, ok := s.byKey[k]; ok {
		it.Ping()
	}
}
func (s *server) rangeField() {
	for _, it := range s.items {
		it.Ping()
	}
}
func (s *server) rangeMap() {
	for _, l := range s.nested {
		for i := range l {
			l[i].Ping()
		}
	}
}
func (s *server) rangeCall() {
	for _, it := range s.c.All() {
		it.Child().Ping()
	}
}
func (s *server) recv() {
	it := <-s.ch
	it.Ping()
	for it2 := range s.ch {
		it2.Ping()
	}
}
func (s *server) anon() { s.in.coll.Run() }
func (s *server) named() {
	for _, it := range s.its {
		it.Ping()
	}
}
func (s *server) fnField() { s.mk().Ping() }
func param(items []*store.Item, m map[string]*store.Other) {
	for _, it := range items {
		it.Ping()
	}
	m["a"].Ping()
}
func variadic(items ...*store.Item) {
	items[0].Ping()
}
func pkgList() {
	for _, it := range store.List() {
		it.Ping()
	}
	store.List()[0].Ping()
	store.Registry["x"].Ping()
}
func made() {
	xs := make([]*store.Item, 0)
	xs[0].Ping()
	ys := []store.Other{{}}
	for i := range ys {
		ys[i].Ping()
	}
	tests := []struct {
		name string
		c    *store.Coll
	}{{"a", nil}}
	for _, tt := range tests {
		tt.c.Run()
	}
}
func appended(xs []*store.Item) {
	ys := append(xs, nil)
	ys[0].Ping()
}
func assertion(v any) {
	x, ok := v.(*store.Other)
	_ = ok
	x.Ping()
}
func litParam() {
	f(func(o *store.Other) { o.Ping() })
}
func f(func(*store.Other)) {}
func (s *server) dep() {
	rows, _ := s.db.Query("x")
	rows.Ping()
	s.db.Stats().Run()
}
func typeswitch(v any) {
	switch x := v.(type) {
	case *store.Other:
		x.Ping()
	}
}
func shadow(s *server) {
	x := s.c.Copy()
	{
		x := s.c.All()
		x[0].Ping()
	}
	x.Run()
}
"##;
    let doc = graph(&[("app/app.go", app), ("store/store.go", STORE)], &[]);
    let es = edges(&doc);
    let ping = "store.Item.Ping";
    let run = "store.Coll.Run";
    let expected: &[(&str, &[&str])] = &[
        ("server.methodResult", &["store.Coll.Copy", run]),
        ("server.chained", &["store.Coll.Copy", run]),
        ("server.twoResults", &["store.Coll.First", ping]),
        ("server.secondResult", &["store.Coll.Two", ping]),
        ("server.elem", &[ping]),
        ("server.mapElem", &[ping]),
        ("server.commaOk", &[ping]),
        ("server.rangeField", &[ping]),
        ("server.rangeMap", &[ping]),
        (
            "server.rangeCall",
            &["store.Coll.All", "store.Item.Child", ping],
        ),
        ("server.recv", &[ping]),
        ("server.anon", &[run]),
        ("server.named", &[ping]),
        ("server.fnField", &[ping]),
        ("param", &[ping, "store.Other.Ping"]),
        ("variadic", &[ping]),
        ("pkgList", &[ping, "store.List"]),
        ("made", &[run, ping, "store.Other.Ping"]),
        ("appended", &[ping]),
        ("assertion", &["store.Other.Ping"]),
        ("litParam", &["app.f", "store.Other.Ping"]),
        // `database/sql`'s, never the tree's of the same name.
        ("server.dep", &[]),
        ("typeswitch", &["store.Other.Ping"]),
        ("shadow", &["store.Coll.All", "store.Coll.Copy", run, ping]),
    ];
    for (caller, want) in expected {
        let mut want: Vec<String> = want.iter().map(|s| s.to_string()).collect();
        want.sort();
        assert_eq!(certain(&es, &format!("app.{caller}")), want, "{caller}");
    }
}

/// `type A B` has B's fields, and what they promote, but not B's own
/// methods; over an interface it has them.
#[test]
fn a_defined_type_has_the_fields_of_the_one_it_is_written_as() {
    let src = r##"package deft

type conn struct{}

func (c *conn) Do() {}

type other struct{}

func (c *other) Do() {}
func (c *other) Lock() {}
func (c *other) Only() {}

type mu struct{}

func (m *mu) Lock() {}

type base struct {
	mu
	c *conn
}

func (b *base) Only() {}

type derived base

func use(d *derived) {
	d.c.Do()
	d.Lock()
}

type iface interface{ Do() }
type iface2 iface

func use2(i iface2) { i.Do() }
"##;
    let es = edges(&graph(&[("deft/deft.go", src)], &[]));
    assert_eq!(certain(&es, "deft.use"), ["deft.conn.Do", "deft.mu.Lock"]);
    assert_eq!(certain(&es, "deft.use2"), ["deft.iface.Do"]);
}

/// A struct type declared inside a function promotes what it embeds.
#[test]
fn a_local_struct_type_promotes_the_fields_it_embeds() {
    let dep = r##"package dep

type Env struct{}

func (e *Env) Make() {}

type Helper struct{}

func (h *Helper) Plan() {}

type Deps struct {
	Env    *Env
	Helper *Helper
}
type Other struct{}

func (o Other) Make() {}
func (o Other) Plan() {}
"##;
    let app = r##"package app_test

import "ex.com/app/dep"

func TestX() {
	type testDeps struct {
		dep.Deps
		N int
	}
	setup := func() testDeps { return testDeps{} }
	spec := func(deps testDeps) {
		deps.Env.Make()
	}
	x := setup()
	x.Helper.Plan()
	spec(x)
}

func TestY() {
	type testDeps struct {
		dep.Deps
		M int
	}
	run := func(deps testDeps) { deps.Helper.Plan() }
	run(testDeps{})
}

type pk struct{ dep.Deps }

func z(p pk) { p.Env.Make() }
"##;
    let es = edges(&graph(
        &[("dep/dep.go", dep), ("app/app_test.go", app)],
        &[],
    ));
    assert_eq!(certain(&es, "app_test.spec"), ["dep.Env.Make"]);
    assert_eq!(certain(&es, "app_test.run"), ["dep.Helper.Plan"]);
    let x = ["app_test.setup", "app_test.spec", "dep.Helper.Plan"];
    assert_eq!(certain(&es, "app_test.TestX"), x);
}
