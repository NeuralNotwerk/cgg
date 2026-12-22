//! The registrar engine across files and languages: what detects a rule
//! (calls, configuration files, a JS/TS twin, import case), wrappers of
//! registrars, minted closure names, objects and types handed to a
//! registrar, and routes named by a constant of another file.

use std::collections::BTreeSet;
use std::fs;
use std::path::Path;

use assert_cmd::Command;
use tempfile::TempDir;

fn tree(files: &[(&str, &str)]) -> TempDir {
    let tmp = TempDir::new().unwrap();
    for (rel, body) in files {
        let p = tmp.path().join(rel);
        fs::create_dir_all(p.parent().unwrap()).unwrap();
        fs::write(p, body).unwrap();
    }
    tmp
}

/// The JSON graph and the stderr (coverage table) of a run.
fn run(dir: &Path) -> (serde_json::Value, String) {
    let out = Command::cargo_bin("cgg")
        .unwrap()
        .args(["-t", "json", "--jobs", "1"])
        .arg(dir)
        .assert()
        .success();
    let o = out.get_output();
    (
        serde_json::from_slice(&o.stdout).expect("json graph"),
        String::from_utf8_lossy(&o.stderr).into_owned(),
    )
}

/// Every entry edge as `entry -> target`, `<framework-entry>::` dropped.
fn entries(dir: &Path) -> BTreeSet<String> {
    let (g, _) = run(dir);
    let name = |id: &serde_json::Value| -> String {
        g["callables"][id.as_str().unwrap_or_default()]["qualified_name"]
            .as_str()
            .unwrap_or_default()
            .to_string()
    };
    g["edges"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|e| e["via"]["kind"] == "framework_entry")
        .map(|e| {
            format!(
                "{} -> {}",
                name(&e["src"]).replace("<framework-entry>::", ""),
                name(&e["dst"])
            )
        })
        .collect()
}

#[track_caller]
fn has(got: &BTreeSet<String>, want: &str) {
    assert!(got.contains(want), "{want}: {got:#?}");
}

#[test]
fn a_harness_word_or_a_runtime_scheme_is_no_evidence() {
    let tmp = tree(&[
        (
            "schema.ts",
            "import { z } from 'zod';\nexport const s = z.string().describe('x');\n",
        ),
        (
            "a.test.ts",
            "import { test } from 'bun:test';\ntest('a', () => {});\n",
        ),
    ]);
    let (_, err) = run(tmp.path());
    assert!(!err.contains("js-test-globals"), "{err}");
    assert!(!err.contains("bun-serve"), "{err}");
    assert!(err.contains("bun-test"), "{err}");
    // Called bare it still is; and `bun` itself is still the runtime's.
    let tmp = tree(&[
        (
            "a.test.js",
            "describe('a', () => { it('b', () => {}); });\n",
        ),
        (
            "srv.ts",
            "import { serve } from 'bun';\nexport const p = 1;\n",
        ),
    ]);
    let (_, err) = run(tmp.path());
    assert!(err.contains("js-test-globals"), "{err}");
    assert!(err.contains("bun-serve"), "{err}");
}

#[test]
fn a_config_file_of_any_language_detects_its_rule() {
    let suite = "describe('a', () => {\n  it('b', () => {});\n});\n";
    for (config, body) in [
        (".mocharc.json", "{}"),
        (".mocharc.yml", "spec: test\n"),
        (".mocharc.js", "module.exports = {};\n"),
    ] {
        let tmp = tree(&[(config, body), ("a.test.ts", suite)]);
        let got = entries(tmp.path());
        assert!(
            !got.is_empty() && got.iter().all(|e| e.starts_with("test::mocha")),
            "{config}: {got:#?}"
        );
    }
}

#[test]
fn a_js_app_activates_its_typescript_route_modules() {
    let routes = "function list(req: any, res: any) {}\n\
                  export default function (router: any) { router.get('/x', list); }\n";
    let app = "const express = require('express');\nconst app = express();\n\
               app.get('/', (req, res) => res.end());\n";
    let tmp = tree(&[("app.js", app), ("routes.ts", routes)]);
    has(
        &entries(tmp.path()),
        "network::express::get('/x') -> list"
            .replace('\'', "\"")
            .as_str(),
    );
    // The twin row is no gap of its own.
    let tmp = tree(&[("app.js", app), ("util.ts", "export function f() {}\n")]);
    let (_, err) = run(tmp.path());
    assert!(!err.contains("seen, no rules express"), "{err}");
}

#[test]
fn php_namespaces_ignore_case_in_detection() {
    let tmp = tree(&[
        (
            "r.php",
            "<?php\nuse illuminate\\support\\facades\\Route;\nuse App\\Ctl;\n\
             Route::get('/x', [Ctl::class, 'show']);\n",
        ),
        (
            "Ctl.php",
            "<?php\nnamespace App;\nclass Ctl { public function show() {} }\n",
        ),
    ]);
    has(
        &entries(tmp.path()),
        "network::laravel::get(\"/x\") -> Ctl::show",
    );
}

#[test]
fn deno_serves_without_an_import_and_npm_specifiers_name_their_package() {
    let tmp = tree(&[(
        "a.ts",
        "Deno.serve((req) => h(req));\nfunction h(r: Request) { return new Response(''); }\n",
    )]);
    let got = entries(tmp.path());
    assert!(
        got.iter()
            .any(|e| e.contains("deno-http") && e.ends_with("-> handler_at_1")),
        "{got:#?}"
    );
    let tmp = tree(&[(
        "b.ts",
        "import express from 'npm:express@4';\nconst app = express();\n\
         function list(req, res) {}\napp.get('/x', list);\n",
    )]);
    has(
        &entries(tmp.path()),
        "network::express::get(\"/x\") -> list",
    );
}

#[test]
fn a_sphinx_event_is_not_a_django_signal() {
    let tmp = tree(&[
        (
            "app/hooks.py",
            "from django.db.models.signals import post_save\n\
             def saved(**k): pass\npost_save.connect(saved)\n",
        ),
        (
            "docs/ext.py",
            "def on_init(app): pass\n\
             def setup(app: Sphinx) -> None:\n    app.connect('builder-inited', on_init)\n",
        ),
        (
            "docs/conf.py",
            "def fix(app): pass\ndef setup(app):\n    app.connect('source-read', fix)\n",
        ),
        // Another toolkit's object, in a file with no Sphinx evidence.
        (
            "ui.py",
            "def shown(w): pass\nclass W:\n    def setup(self):\n        \
             self.app.connect('activate', shown)\n",
        ),
    ]);
    let got = entries(tmp.path());
    has(&got, "lifecycle::django-hooks::hooks.saved -> hooks.saved");
    has(
        &got,
        "lifecycle::sphinx-extension::connect(\"builder-inited\") -> ext.on_init",
    );
    has(&got, "lifecycle::sphinx-extension::ext.setup -> ext.setup");
    has(
        &got,
        "lifecycle::sphinx-extension::connect(\"source-read\") -> conf.fix",
    );
    assert_eq!(got.len(), 5, "{got:#?}");
}

/// Two closures on one line, in each plugin that mints them: each has its
/// own name and its own entry, and one alone on its line keeps the short
/// form.
#[test]
fn closures_sharing_a_line_have_names_of_their_own() {
    for (files, short, columns) in [
        (
            &[(
                "a.test.js",
                "describe('a', () => { it('b', () => {}); });\nit('c', () => {});\n",
            )][..],
            "handler_at_2",
            &["handler_at_1_15", "handler_at_1_31"][..],
        ),
        (
            &[(
                "m.go",
                "package main\nimport \"github.com/gin-gonic/gin\"\nfunc main() {\n\tr := gin.Default()\n\
                 \tr.GET(\"/a\", func(c *gin.Context) {}); r.GET(\"/b\", func(c *gin.Context) {})\n\
                 \tr.GET(\"/c\", func(c *gin.Context) {})\n}\n",
            )],
            "main.handler_at_6",
            &["main.handler_at_5_14", "main.handler_at_5_52"],
        ),
        (
            &[(
                "r.php",
                "<?php\nuse Illuminate\\Support\\Facades\\Route;\n\
                 Route::get('/a', function () {}); Route::get('/b', fn () => 1);\n\
                 Route::get('/c', function () {});\n",
            )],
            "handler_at_4",
            &["handler_at_3_18", "handler_at_3_52"],
        ),
        (
            &[(
                "a.rb",
                "require 'sinatra'\nget('/a') { 1 }; get('/b') { 2 }\nget('/c') { 3 }\n",
            )],
            "handler_at_3",
            &["handler_at_2_11", "handler_at_2_28"],
        ),
        (
            &[(
                "c.clj",
                "(ns app.c (:require [compojure.core :refer [GET defroutes]]))\n\
                 (defroutes r (GET \"/a\" [] (str 1)) (GET \"/b\" [] (str 2)))\n",
            )],
            "",
            &["handler_at_2_27", "handler_at_2_49"],
        ),
    ] {
        let tmp = tree(files);
        let (g, _) = run(tmp.path());
        let names: Vec<&str> = g["callables"]
            .as_object()
            .unwrap()
            .values()
            .filter_map(|c| c["qualified_name"].as_str())
            .filter(|n| n.contains("handler_at"))
            .collect();
        for want in columns.iter().chain([&short]) {
            assert!(names.iter().any(|n| n.ends_with(want)), "{want}: {names:?}");
        }
        let distinct: BTreeSet<&&str> = names.iter().collect();
        assert_eq!(distinct.len(), names.len(), "{names:?}");
        let got = entries(tmp.path());
        for want in columns {
            assert!(got.iter().any(|e| e.ends_with(want)), "{want}: {got:#?}");
        }
    }
}

/// A data helper handing its payload to an HTTP client is no registrar
/// wrapper, whatever web framework its callers import.
#[test]
fn a_helper_around_an_http_client_registers_nothing() {
    let js = |import: &str, app: &str| {
        format!(
            "{import}\nimport {{ save, saveTwo }} from './api';\nconst app = {app};\n\
             function payload() {{}}\nfunction payload2() {{}}\nfunction home(q, s) {{}}\n\
             app.get('/home', home);\nsave('/a', payload);\nsaveTwo('/b', payload2);\n"
        )
    };
    let api = "import axios from 'axios';\nconst http = axios.create({});\n\
               export function save(url, data) { return axios.post(url, data); }\n\
               export function saveTwo(url, data) { return http.post(url, data); }\n";
    for (import, app) in [
        ("import express from 'express';", "express()"),
        ("import fastify from 'fastify';", "fastify()"),
        ("import { Hono } from 'hono';", "new Hono()"),
    ] {
        let tmp = tree(&[("api.js", api), ("app.js", &js(import, app))]);
        let got = entries(tmp.path());
        assert_eq!(got.len(), 1, "{import}: {got:#?}");
    }
    let tmp = tree(&[
        (
            "api.go",
            "package main\nimport \"github.com/go-resty/resty/v2\"\nvar client = resty.New()\n\
             func save(url string, onDone DoneFunc) { client.Post(url, onDone) }\n",
        ),
        (
            "m.go",
            "package main\nimport \"github.com/gin-gonic/gin\"\ntype DoneFunc func(c *gin.Context)\n\
             func done(c *gin.Context) {}\nfunc home(c *gin.Context) {}\n\
             func main() {\n\tr := gin.Default()\n\tr.GET(\"/home\", home)\n\tsave(\"/a\", done)\n}\n",
        ),
    ]);
    let got = entries(tmp.path());
    assert_eq!(got.len(), 1, "{got:#?}");
}

/// A wrapper method registers its callers' callbacks, called on the
/// instance itself, on a typed variable, or from a derived class; the
/// same name on another class does not.
#[test]
fn wrapper_methods_register_what_their_callers_pass() {
    let tmp = tree(&[
        (
            "g/m.go",
            "package main\nimport \"net/http\"\ntype Server struct{ mux *http.ServeMux }\n\
             func (s *Server) addRoute(p string, h http.HandlerFunc) { s.mux.HandleFunc(p, h) }\n\
             func (s *Server) list(w http.ResponseWriter, r *http.Request) {}\n\
             func (s *Server) more(w http.ResponseWriter, r *http.Request) {}\n\
             func (s *Server) routes() { s.addRoute(\"/list\", s.list) }\n\
             func boot() { srv := &Server{}; srv.addRoute(\"/more\", srv.more) }\n\
             type Table struct{}\nfunc (t *Table) addRoute(p string, h http.HandlerFunc) {}\n\
             func row(w http.ResponseWriter, r *http.Request) {}\n\
             func fill() { t := &Table{}; t.addRoute(\"/row\", row) }\n",
        ),
        (
            "p/site.py",
            "from flask import Flask\nclass Site:\n    def __init__(self):\n        \
             self.app = Flask(__name__)\n    def add(self, path, fn):\n        \
             self.app.add_url_rule(path, view_func=fn)\n",
        ),
        (
            "p/main.py",
            "from site import Site\ndef about(): pass\nclass Blog(Site):\n    \
             def posts(self): pass\n    def setup(self):\n        \
             self.add('/posts', self.posts)\ns = Site()\ns.add('/about', about)\n",
        ),
        (
            "t/srv.ts",
            "import express, { Express } from 'express';\nexport class Srv {\n  \
             private app: Express = express();\n  \
             addRoute(p: string, h: any) { this.app.get(p, h); }\n  \
             field = (p: string, h: any) => { this.app.get(p, h); };\n}\n",
        ),
        (
            "t/main.ts",
            "import { Srv } from './srv';\nclass Kid extends Srv {\n  news(q: any) {}\n  \
             init() { this.addRoute('/news', this.news); }\n}\nconst k = new Srv();\n\
             function two(q: any) {}\nfunction three(q: any) {}\n\
             k.addRoute('/two', two);\nk.field('/three', three);\n",
        ),
    ]);
    let got = entries(tmp.path());
    for want in [
        "net-http::handlefunc(\"/list\") -> main.Server.list",
        "net-http::handlefunc(\"/more\") -> main.Server.more",
        "flask::add_url_rule(\"/posts\") -> main.Blog.posts",
        "flask::add_url_rule(\"/about\") -> main.about",
        "express::get(\"/news\") -> Kid.news",
        "express::get(\"/two\") -> two",
        "express::get(\"/three\") -> three",
    ] {
        assert!(got.iter().any(|e| e.ends_with(want)), "{want}: {got:#?}");
    }
    assert!(!got.iter().any(|e| e.contains("/row")), "{got:#?}");
}

/// A wrapper of a wrapper, each in its own file: the outermost caller's
/// file names no framework at all, and the evidence is the innermost
/// wrapper's.
#[test]
fn a_wrapper_of_a_wrapper_registers_from_a_file_without_the_framework() {
    let tmp = tree(&[
        (
            "g/tools/base.go",
            "package tools\nimport (\n\t\"github.com/mark3labs/mcp-go/mcp\"\n\
             \t\"github.com/mark3labs/mcp-go/server\"\n)\nvar srv *server.MCPServer\n\
             func addTool(t mcp.Tool, h server.ToolHandlerFunc) { srv.AddTool(t, h) }\n",
        ),
        (
            "g/tools/mid.go",
            "package tools\nfunc register(name string, h ToolHandlerFunc) { addTool(tool(name), h) }\n",
        ),
        (
            "g/tools/use.go",
            "package tools\nfunc ping() string { return \"\" }\n\
             func init() { register(\"ping\", ping) }\n",
        ),
        (
            "p/one.py",
            "from flask import Flask\napp = Flask(__name__)\n\
             def one(path, fn):\n    app.add_url_rule(path, view_func=fn)\n",
        ),
        (
            "p/two.py",
            "from one import one\ndef two(path, fn):\n    one(path, fn)\n",
        ),
        (
            "p/three.py",
            "from two import two\ndef view(): pass\ntwo('/v', view)\n",
        ),
        (
            "t/one.js",
            "import express from 'express';\nconst app = express();\n\
             export function one(path, fn) { app.get(path, fn); }\n",
        ),
        (
            "t/two.js",
            "import { one } from './one';\nexport const two = (path, fn) => one(path, fn);\n",
        ),
        (
            "t/three.js",
            "import { two } from './two';\nfunction page(q, s) {}\ntwo('/page', page);\n",
        ),
    ]);
    let got = entries(tmp.path());
    for want in [
        "-> tools.ping",
        "flask::add_url_rule(\"/v\") -> three.view",
        "express::get(\"/page\") -> page",
    ] {
        assert!(got.iter().any(|e| e.ends_with(want)), "{want}: {got:#?}");
    }
}

/// An object handed to a registrar enters the methods the framework calls
/// on it, under rules whose rows name none; a type argument is one too.
#[test]
fn constructed_handler_objects_enter_their_methods() {
    let tmp = tree(&[
        (
            "g/m.go",
            "package main\nimport (\n\t\"github.com/gorilla/mux\"\n\
             \t\"github.com/robfig/cron/v3\"\n\t\"github.com/aws/aws-lambda-go/lambda\"\n\
             \t\"go.temporal.io/sdk/worker\"\n\t\"x/orders\"\n)\n\
             type Files struct{}\nfunc (f *Files) ServeHTTP(w W, r *R) {}\n\
             func (f *Files) Close() {}\n\
             type Sweep struct{}\nfunc (s Sweep) Run() {}\n\
             type Fn struct{}\nfunc (f *Fn) Invoke(c C, b []byte) ([]byte, error) { return b, nil }\n\
             func main() {\n\tr := mux.NewRouter()\n\tr.Handle(\"/files\", &Files{})\n\
             \tc := cron.New()\n\tc.AddJob(\"@daily\", Sweep{})\n\
             \tlambda.StartHandler(&Fn{})\n\tw := worker.New(nil, \"q\", o)\n\
             \tw.RegisterActivity(&orders.Activities{})\n}\n",
        ),
        (
            "g/orders/a.go",
            "package orders\ntype Activities struct{}\n\
             func (a *Activities) Charge(c C) error { return a.audit() }\n\
             func (a *Activities) audit() error { return nil }\n",
        ),
        (
            "g/users/a.go",
            "package users\ntype Activities struct{}\nfunc (a *Activities) Mail(c C) error { return nil }\n",
        ),
        (
            "j/A.java",
            "import io.socket.client.Socket;\n\
             import org.springframework.ai.tool.function.FunctionToolCallback;\n\
             class Chat implements Emitter.Listener { public void call(Object... a) {} void log() {} }\n\
             class Weather { public String apply(String q) { return q; } }\n\
             class A { void go(Socket socket) {\n  socket.on(\"chat\", new Chat());\n  \
             FunctionToolCallback.builder(\"weather\", new Weather()).build(); } }\n",
        ),
        (
            "c/v1/Program.cs",
            "using Microsoft.AspNetCore.SignalR;\nvar app = WebApplication.CreateBuilder(args).Build();\n\
             app.MapHub<ChatHub>(\"/chat\");\napp.MapGrpcService<Greeter>();\n",
        ),
        (
            "c/v1/Hubs.cs",
            "using Microsoft.AspNetCore.SignalR;\n\
             public class ChatHub : Shared.AppHub { public void Send(string m) { Log(); } private void Log() {} }\n\
             public class Greeter : IGreeter { public string SayHello(string n) { return n; } }\n",
        ),
        (
            "c/v2/Hubs.cs",
            "public class ChatHub : Shared.AppHub { public void Other(string m) {} }\n",
        ),
        ("c/v1/G.cs", "using Grpc.AspNetCore;\nclass G {}\n"),
    ]);
    let got = entries(tmp.path());
    for want in [
        "gorilla-mux::handle(\"/files\") -> main.Files.ServeHTTP",
        "robfig-cron::addjob(\"@daily\") -> main.Sweep.Run",
        "-> main.Fn.Invoke",
        "-> orders.Activities.Charge",
        "socket-io::on(\"chat\") -> Chat.call",
        "-> Weather.apply",
        "signalr::maphub(\"/chat\") -> ChatHub.Send",
        "-> Greeter.SayHello",
    ] {
        assert!(got.iter().any(|e| e.ends_with(want)), "{want}: {got:#?}");
    }
    assert_eq!(got.len(), 8, "{got:#?}");
}

/// A route written as a constant of another file is that constant's
/// value, for every language whose registrar arguments are captured.
#[test]
fn a_route_constant_of_another_file_is_read() {
    for (files, want) in [
        (
            &[
                (
                    "routes/routes.go",
                    "package routes\nconst (\n\tUsers = \"/users\"\n\tPosts string = \"/posts\"\n)\n",
                ),
                (
                    "other/routes.go",
                    "package other\nconst Users = \"/wrong\"\n",
                ),
                ("local.go", "package main\nconst Local = \"/local\"\n"),
                (
                    "main.go",
                    "package main\nimport (\n\t\"github.com/gin-gonic/gin\"\n\t\"x/routes\"\n)\n\
                     func users(c *gin.Context) {}\nfunc local(c *gin.Context) {}\nfunc main() {\n\
                     \tr := gin.Default()\n\tr.GET(routes.Users, users)\n\tr.GET(Local, local)\n\
                     \tr.POST(routes.Posts, func(c *gin.Context) {})\n}\n",
                ),
            ][..],
            &[
                "gin::get(\"/users\") -> main.users",
                "gin::get(\"/local\") -> main.local",
                "gin::post(\"/posts\") -> main.handler_at_12",
            ][..],
        ),
        (
            &[
                (
                    "paths.js",
                    "export const USERS = '/users';\nexport const ROUTES = { posts: '/posts' };\n\
                     export const API = 'https://x.test/a';\n",
                ),
                (
                    "app.js",
                    "import express from 'express';\nimport { USERS as U, ROUTES, API } from './paths';\n\
                     import * as P from './paths';\nconst app = express();\nfunction users(q, s) {}\n\
                     function posts(q, s) {}\nfunction again(q, s) {}\nfunction api(q, s) {}\n\
                     app.get(U, users);\napp.get(ROUTES.posts, posts);\napp.post(P.USERS, again);\n\
                     app.get(API, api);\n",
                ),
            ],
            &[
                "express::get(\"/users\") -> users",
                "express::get(\"/posts\") -> posts",
                "express::post(\"/users\") -> again",
            ],
        ),
        (
            &[
                ("app/__init__.py", ""),
                ("app/paths.py", "USERS = \"/users\"\nPOSTS = \"/posts\"\n"),
                (
                    "app/main.py",
                    "from flask import Flask\nfrom app import paths\nfrom app.paths import POSTS\n\
                     app = Flask(__name__)\ndef users(): pass\ndef posts(): pass\n\
                     app.add_url_rule(paths.USERS, view_func=users)\n\
                     app.add_url_rule(POSTS, view_func=posts)\n",
                ),
            ],
            &[
                "flask::add_url_rule(\"/users\") -> app.main.users",
                "flask::add_url_rule(\"/posts\") -> app.main.posts",
            ],
        ),
        (
            &[
                ("src/paths.rs", "pub const USERS: &str = \"/users\";\n"),
                (
                    "src/main.rs",
                    "mod paths;\nuse axum::{Router, routing::get};\nasync fn users() {}\n\
                     async fn add() {}\nfn main() { let app = Router::new()\n\
                     .route(paths::USERS, get(users).post(add)); }\n",
                ),
            ],
            &[
                "axum::get(\"/users\") -> crate::users",
                "axum::post(\"/users\") -> crate::add",
            ],
        ),
        (
            &[
                (
                    "Paths.cs",
                    "public static class Paths { public const string Users = \"/users\"; }\n",
                ),
                (
                    "Program.cs",
                    "using Microsoft.AspNetCore.Builder;\n\
                     var app = WebApplication.CreateBuilder(args).Build();\n\
                     app.MapGet(Paths.Users, H.Users);\n\
                     static class H { public static string Users() => \"\"; }\n",
                ),
            ],
            &["aspnet-minimal::mapget(\"/users\") -> H.Users"],
        ),
        (
            &[
                (
                    "Paths.php",
                    "<?php\nnamespace App;\nclass Paths { const USERS = '/users'; }\n",
                ),
                (
                    "web.php",
                    "<?php\nuse Illuminate\\Support\\Facades\\Route;\nuse App\\Paths;\n\
                     class UserController { public function index() {} }\n\
                     Route::get(Paths::USERS, [UserController::class, 'index']);\n",
                ),
            ],
            &["laravel::get(\"/users\") -> UserController::index"],
        ),
    ] {
        let tmp = tree(files);
        let got = entries(tmp.path());
        for w in want {
            assert!(got.iter().any(|e| e.ends_with(w)), "{w}: {got:#?}");
        }
        assert_eq!(got.len(), want.len(), "{got:#?}");
    }
}

#[test]
fn tide_routes_enter_their_handlers() {
    let tmp = tree(&[(
        "src/main.rs",
        "use tide::Request;\nasync fn list(r: Request<()>) -> tide::Result { todo!() }\n\
         async fn add(r: Request<()>) -> tide::Result { todo!() }\n\
         async fn main() -> tide::Result<()> {\n    let mut app = tide::new();\n    \
         app.at(\"/items\").get(list).post(add);\n    Ok(())\n}\n",
    )]);
    let got = entries(tmp.path());
    has(&got, "network::tide::get(\"/items\") -> crate::list");
    has(&got, "network::tide::post(\"/items\") -> crate::add");
    assert_eq!(got.len(), 2, "{got:#?}");
}

/// Every call of a chain starts at one byte: `.subscribe(cb)` after a
/// wrapper method's call is no call of the wrapper, and mints nothing.
#[test]
fn a_call_chained_on_a_wrapper_method_registers_nothing() {
    let tmp = tree(&[
        (
            "svc.ts",
            "export class DataService {\n  constructor(private http: HttpClient) {}\n  \
             putThing(d: any) { return this.http.put('/x', d); }\n}\n",
        ),
        (
            "page.ts",
            "import { DataService } from './svc';\nfunction done() {}\nexport class Page {\n  \
             constructor(private svc: DataService) {}\n  save(d: any) {\n    \
             this.svc.putThing(d).subscribe(() => {\n      done();\n    });\n  }\n}\n",
        ),
    ]);
    let out = Command::new(env!("CARGO_BIN_EXE_cgg"))
        .arg(tmp.path())
        .args(["-t", "json"])
        .output()
        .unwrap();
    let text = String::from_utf8_lossy(&out.stdout);
    assert!(!text.contains("handler_at_"), "{text}");
    assert!(text.contains("Page.save"), "{text}");
}

/// A method over a map's `delete` is no wrapper of a router's: a callback
/// handed to a same-named method belongs to its enclosing function.
#[test]
fn a_wrapper_of_a_non_router_verb_mints_nothing() {
    let store = |import: &str, field: &str| {
        format!(
            "{import}export class Store {{\n  replace(k, f) {{ return this.{field}.delete(k, f); }}\n}}\n\
             function done() {{}}\nexport function clean(x) {{\n  const s = new Store();\n  \
             return s.replace(/a/, () => {{ done(); }});\n}}\n"
        )
    };
    let text = |body: &str| {
        let tmp = tree(&[("m.js", body)]);
        serde_json::to_string(&run(tmp.path()).0).unwrap()
    };
    assert!(!text(&store("", "map")).contains("handler_at_"));
    // Through a router, by its name or by the file's import, it is one.
    assert!(text(&store("", "router")).contains("handler_at_"));
    assert!(
        text(&store("import express from 'express';\n", "r")).contains("handler_at_")
    );
}
