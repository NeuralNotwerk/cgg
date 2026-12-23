//! Entries of Go types: methods of a type embedding a framework's type, or
//! covering an interface the framework calls, and functions written into the
//! fields of its structs.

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

#[test]
fn a_type_covering_a_listed_interface_enters_its_methods() {
    let rules = r##"
[[framework]]
id = "acmegame"
language = "go"
kind = "lifecycle"
detect = ["github.com/acme/game"]
interfaces = ["Update/0 Draw/1 Layout/2"]
"##;
    let src = r##"package play

import "github.com/acme/game"

type screen struct{}

func (s *screen) Layout(w, h int) (int, int) { return w, h }

type Game struct{ screen }

func (g *Game) Update() error           { return nil }
func (g *Game) Draw(img *game.Image)    {}
func (g *Game) Score() int              { return 0 }

type sprite struct{}

func (s *sprite) Update() error        { return nil }
func (s *sprite) Draw(img *game.Image) {}

type grid struct{}

func (g *grid) Update() error          { return nil }
func (g *grid) Draw(x, y int)          {}
func (g *grid) Layout(w, h int)        {}

func main() { game.Run(&Game{}) }
"##;
    // The same methods in a package that never sees the framework.
    let far = r##"package chart

type Chart struct{}

func (c *Chart) Update() error     { return nil }
func (c *Chart) Draw(x int)        {}
func (c *Chart) Layout(w, h int)   {}
"##;
    let files = [("play/play.go", src), ("chart/chart.go", far)];
    let es = entries(&files, rules);
    assert_eq!(
        handlers(&files, rules),
        ["play.Game.Draw", "play.Game.Update", "play.screen.Layout"],
        "{es:#?}"
    );
    assert!(es.iter().all(|e| !e.ends_with("high")), "{es:#?}");
}

#[test]
fn cobra_command_fields_enter_the_functions_they_name() {
    let cmd = r##"package cmd

import (
	"github.com/spf13/cobra"

	"ex.com/app/other"
)

type options struct{ verbose bool }

func (o *options) run(cmd *cobra.Command, args []string) error { return nil }
func (o *options) check(cmd *cobra.Command, args []string) error { return nil }

func runRoot(cmd *cobra.Command, args []string)        {}
func setup(cmd *cobra.Command, args []string)          {}
func runList(cmd *cobra.Command, args []string)        {}
func later(cmd *cobra.Command, args []string) error    { return nil }
func shadowed(cmd *cobra.Command, args []string) error { return nil }
func unrelated(cmd *cobra.Command, args []string) error { return nil }

type job struct{ RunE func(*cobra.Command, []string) error }

var root = &cobra.Command{Use: "app", Run: runRoot, PersistentPreRun: setup}

var more = []*cobra.Command{{Use: "list", Run: runList}}

func Build() *cobra.Command {
	o := &options{}
	c := &cobra.Command{Use: "go", RunE: o.run, Args: o.check, Example: unrelated}
	c.PreRunE = later
	d := cobra.Command{RunE: other.Run}
	shadowed := other.Pick()
	d.PostRunE = shadowed
	j := job{RunE: unrelated}
	j.RunE = unrelated
	return c
}
"##;
    let other = "package other\n\nimport \"github.com/spf13/cobra\"\n\n\
                 func Run(cmd *cobra.Command, args []string) error { return nil }\n\
                 func Pick() func(*cobra.Command, []string) error { return nil }\n";
    let files = [("cmd/cmd.go", cmd), ("other/other.go", other)];
    let es = entries(&files, "");
    let got: Vec<&str> = es
        .iter()
        .filter_map(|e| e.strip_prefix("cli::cobra")?.split(" -> ").nth(1))
        .collect();
    let got: BTreeSet<&str> = got.iter().filter_map(|g| g.split(' ').next()).collect();
    assert_eq!(
        got.into_iter().collect::<Vec<_>>(),
        [
            "cmd.later",
            "cmd.options.check",
            "cmd.options.run",
            "cmd.runList",
            "cmd.runRoot",
            "cmd.setup",
            "other.Run",
        ],
        "{es:#?}"
    );
}

#[test]
fn an_echo_field_enters_the_function_assigned_to_it() {
    let src = r##"package web

import "github.com/labstack/echo/v4"

type Server struct{ e *echo.Echo }

func onError(err error, c echo.Context)     {}
func (s *Server) fail(err error, c echo.Context) {}
func byParam(err error, c echo.Context)     {}
func realIP(r any) string                   { return "" }
func other(err error, c echo.Context)       {}

type holder struct{ HTTPErrorHandler func(error, echo.Context) }

func New() *Server {
	e := echo.New()
	e.HTTPErrorHandler = onError
	s := &Server{e: e}
	s.e.HTTPErrorHandler = s.fail
	h := &holder{}
	h.HTTPErrorHandler = other
	return s
}

func Configure(e *echo.Echo) { e.HTTPErrorHandler, e.IPExtractor = byParam, realIP }
"##;
    assert_eq!(
        handlers(&[("web/web.go", src)], ""),
        [
            "web.Server.fail",
            "web.byParam",
            "web.onError",
            "web.realIP"
        ]
    );
}

/// The entries whose rule starts with `kind`, without the confidence.
fn of_kind(files: &[(&str, &str)], kind: &str) -> Vec<String> {
    entries(files, "")
        .iter()
        .filter_map(|e| e.strip_prefix(kind)?.rsplit_once(' '))
        .map(|(e, _)| e.to_string())
        .collect()
}

/// A literal written into a field the framework calls is the framework's
/// to call, and so is what a wrapper there is handed. The same field of
/// another type is not.
#[test]
fn a_handler_field_enters_its_closures_and_wrapped_functions() {
    let src = r##"package app

import (
	"github.com/labstack/echo/v4"
	"github.com/spf13/cobra"
)

type opts struct{ n int }

func (o *opts) run() error { return nil }

func serve(o *opts) error { return nil }
func helper()             {}
func runNamed(cmd *cobra.Command, args []string) error { return nil }
func wrapped(cmd *cobra.Command, args []string) error  { return nil }
func check(cmd *cobra.Command, args []string) error    { return nil }

func wrap(f func(*cobra.Command, []string) error) func(*cobra.Command, []string) error {
	return f
}

func newCmd() *cobra.Command {
	o := &opts{}
	helper()
	cmd := &cobra.Command{
		Use: "serve",
		RunE: func(cmd *cobra.Command, args []string) error {
			return serve(o)
		},
		PreRun: func(cmd *cobra.Command, args []string) { helper() },
		Args:   cobra.MatchAll(cobra.ExactArgs(1), check),
	}
	cmd.PostRunE = func(cmd *cobra.Command, args []string) error { return o.run() }
	return cmd
}

func newCmd2() *cobra.Command {
	return &cobra.Command{Use: "w", RunE: wrap(wrapped)}
}
func newCmd3() *cobra.Command {
	return &cobra.Command{Use: "w", RunE: wrap(func(cmd *cobra.Command, args []string) error { helper(); return nil })}
}

var root = &cobra.Command{Use: "r", RunE: runNamed}
var root2 = &cobra.Command{Use: "r2", Run: func(cmd *cobra.Command, args []string) { helper() }}

type other struct{ RunE func() }

func notCobra() other { return other{RunE: func() { helper() }} }

func web(e *echo.Echo) {
	e.GET("/x", func(c echo.Context) error { helper(); return nil })
	e.HTTPErrorHandler = func(err error, c echo.Context) { helper() }
}
"##;
    let files = [("app/app.go", src)];
    let line = |what: &str| src.lines().position(|l| l.contains(what)).unwrap() + 1;
    let at = |what: &str| format!("app.handler_at_{}", line(what));
    let mut want = vec![
        "app.check".to_string(),
        "app.runNamed".into(),
        "app.wrapped".into(),
        at("RunE: func(cmd"),
        at("PreRun: func"),
        at("PostRunE = func"),
        at("RunE: wrap(func"),
        at("var root2"),
        at("e.GET("),
        at("e.HTTPErrorHandler"),
    ];
    want.sort();
    assert_eq!(handlers(&files, ""), want);
}

/// Each of two routers in one file owns what is registered through it.
#[test]
fn two_go_routers_of_one_file_keep_their_own_routes() {
    let src = r##"package app

import (
	"github.com/gin-gonic/gin"
	"github.com/labstack/echo/v4"
	"github.com/go-chi/chi/v5"
	"net/http"
)

func ginH(c *gin.Context)          {}
func ginG(c *gin.Context)          {}
func echoH(c echo.Context) error   { return nil }
func echoG(c echo.Context) error   { return nil }
func chiH(w http.ResponseWriter, r *http.Request) {}
func stdH(w http.ResponseWriter, r *http.Request) {}

type app struct {
	e *echo.Echo
	g *gin.Engine
}

func setup() {
	r := gin.Default()
	r.GET("/gin", ginH)
	g := r.Group("/g")
	g.GET("/gg", ginG)
	e := echo.New()
	e.GET("/echo", echoH)
	eg := e.Group("/eg")
	eg.GET("/x", echoG)
	c := chi.NewRouter()
	c.Get("/chi", chiH)
	m := http.NewServeMux()
	m.HandleFunc("/std", stdH)
}

func (a *app) routes() {
	a.e.GET("/field", echoH)
	a.g.GET("/gfield", ginH)
}
func param(e *echo.Group, g gin.IRouter) {
	e.POST("/p", echoH)
	g.POST("/q", ginH)
	e.POST("/inline", func(c echo.Context) error { return nil })
}
"##;
    assert_eq!(
        of_kind(&[("app/app.go", src)], "network::"),
        [
            r#"chi::get("/chi") -> app.chiH"#,
            r#"echo::get("/echo") -> app.echoH"#,
            r#"echo::get("/eg/x") -> app.echoG"#,
            r#"echo::get("/field") -> app.echoH"#,
            r#"echo::post("/inline") -> app.handler_at_44"#,
            r#"echo::post("/p") -> app.echoH"#,
            r#"gin::get("/g/gg") -> app.ginG"#,
            r#"gin::get("/gfield") -> app.ginH"#,
            r#"gin::get("/gin") -> app.ginH"#,
            r#"gin::post("/q") -> app.ginH"#,
            r#"net-http::handlefunc("/std") -> app.stdH"#,
        ]
    );
}

/// A group's prefix is for the routes registered through it, whatever
/// else its line holds.
#[test]
fn a_go_group_prefixes_only_its_own_routes() {
    let src = r##"package app

import "github.com/gin-gonic/gin"

func ha(c *gin.Context) {}
func hb(c *gin.Context) {}
func hc(c *gin.Context) {}

func one() {
	r := gin.New()
	r.GET("/a", ha); g := r.Group("/v1"); g.GET("/b", hb)
	g.GET("/c", hc)
}

func two(r *gin.Engine) { r.GET("/x", ha); v2 := r.Group("/v2"); { v2.GET("/y", hb) } }
"##;
    assert_eq!(
        of_kind(&[("app/app.go", src)], "network::gin::"),
        [
            r#"get("/a") -> app.ha"#,
            r#"get("/v1/b") -> app.hb"#,
            r#"get("/v1/c") -> app.hc"#,
            r#"get("/v2/y") -> app.hb"#,
            r#"get("/x") -> app.ha"#,
        ]
    );
}

/// `r.MethodFunc("GET", "/x", func…)`: the route is the path.
#[test]
fn a_leading_method_is_not_an_inline_closures_route() {
    let src = r##"package app

import (
	"net/http"

	"github.com/go-chi/chi/v5"
)

func ha(w http.ResponseWriter, r *http.Request) {}
func hb(w http.ResponseWriter, r *http.Request) {}

func chiRoutes() {
	r := chi.NewRouter()
	r.Method("GET", "/named", http.HandlerFunc(ha))
	r.MethodFunc("POST", "/named2", hb)
	r.MethodFunc("GET", "/inline", func(w http.ResponseWriter, r *http.Request) {
		ha(w, r)
	})
	r.Get("/plain", func(w http.ResponseWriter, r *http.Request) { hb(w, r) })
}
"##;
    assert_eq!(
        of_kind(&[("app/app.go", src)], "network::chi::"),
        [
            r#"get("/plain") -> app.handler_at_19"#,
            r#"method("/named") -> app.ha"#,
            r#"methodfunc("/inline") -> app.handler_at_16"#,
            r#"methodfunc("/named2") -> app.hb"#,
        ]
    );
}

/// cron calls the `Next` of a schedule handed to it; a job's is its own.
#[test]
fn cron_enters_the_next_of_a_custom_schedule() {
    let src = r##"package app

import (
	"time"

	"github.com/robfig/cron/v3"
)

type Sch struct{}

func (Sch) Next(t time.Time) time.Time { return t }

type J struct{}

func (J) Run() {}

type J2 struct{}

func (J2) Run()                       {}
func (J2) Next(t time.Time) time.Time { return t }

type Sch2 struct{}

func (*Sch2) Next(t time.Time) time.Time { return t }

func other() {}

func setup() {
	c := cron.New()
	c.Schedule(Sch{}, J{})
	c.Schedule(&Sch2{}, cron.FuncJob(other))
	c.AddJob("@daily", J2{})
}
"##;
    assert_eq!(
        handlers(&[("app/app.go", src)], ""),
        [
            "app.J.Run",
            "app.J2.Run",
            "app.Sch.Next",
            "app.Sch2.Next",
            "app.other"
        ]
    );
}
