//! Handler factories: a call written as a route's handler
//! (`app.get("/x", makeHandler(db))`) registers what the call returns.
//! The route is an entry on the factory (or on the nested function it
//! returns by name) only when the call binds to one in-tree callable and
//! that callable returns a function written inside it; such entries
//! carry the resolver `framework-entry:handler-factory`. A factory that
//! returns anything else, a library factory and an ambiguous one are
//! never entries.

use std::collections::BTreeSet;
use std::fs;
use std::path::Path;

use assert_cmd::prelude::*;
use std::process::Command;
use tempfile::TempDir;

const FACTORY: &str = "framework-entry:handler-factory";

fn write(dir: &Path, rel: &str, body: &str) {
    let p = dir.join(rel);
    if let Some(parent) = p.parent() {
        fs::create_dir_all(parent).unwrap();
    }
    fs::write(p, body).unwrap();
}

/// Every entry edge of a run over `dir`, as `(route node, target
/// qualified name, resolver)`.
fn entries(dir: &Path) -> BTreeSet<(String, String, String)> {
    let out = Command::cargo_bin("cgg")
        .expect("cgg binary")
        .args(["-t", "json"])
        .arg(dir)
        .output()
        .expect("cgg runs");
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let g: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    let callables = &g["callables"];
    let qn = |id: &serde_json::Value| -> String {
        let id = id.as_str().unwrap();
        let node = match callables {
            serde_json::Value::Object(m) => &m[id],
            serde_json::Value::Array(a) => a.iter().find(|c| c["id"] == id).unwrap(),
            _ => panic!("callables"),
        };
        node["qualified_name"].as_str().unwrap().to_string()
    };
    g["edges"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|e| e["via"]["kind"] == "framework_entry")
        .map(|e| {
            (
                qn(&e["src"]).replace("<framework-entry>::", ""),
                qn(&e["dst"]),
                e["resolver"].as_str().unwrap().to_string(),
            )
        })
        .collect()
}

/// Targets entered through a factory.
fn factory_targets(dir: &Path) -> BTreeSet<String> {
    entries(dir)
        .into_iter()
        .filter(|(_, _, r)| r == FACTORY)
        .map(|(_, t, _)| t)
        .collect()
}

/// Every entry target, whatever the shape.
fn all_targets(dir: &Path) -> BTreeSet<String> {
    entries(dir).into_iter().map(|(_, t, _)| t).collect()
}

fn set(items: &[&str]) -> BTreeSet<String> {
    items.iter().map(|s| s.to_string()).collect()
}

#[test]
fn express_factories_enter_what_they_return() {
    let tmp = TempDir::new().unwrap();
    write(
        tmp.path(),
        "server.js",
        "const express = require(\"express\");\n\
         const { makeHandler } = require(\"./handlers\");\n\
         const app = express();\n\
         function run() {\n  return (req, res) => { res.send(exec(req.query.c)); };\n}\n\
         function auth() {\n  return function (req, res, next) { next(); };\n}\n\
         function exec(c) { return c; }\n\
         function notFactory() { return 42; }\n\
         function plain(req, res) { res.send(1); }\n\
         app.get(\"/run\", run());\n\
         app.get(\"/plain\", plain);\n\
         app.get(\"/guarded\", auth(), plain);\n\
         app.get(\"/imported\", makeHandler(\"db\"));\n\
         app.get(\"/nope\", notFactory());\n\
         app.get(\"/lib\", passport.authenticate(\"x\"));\n\
         app.listen(3000);\n",
    );
    write(
        tmp.path(),
        "handlers.js",
        "function makeHandler(db) {\n  const h = (req, res) => res.send(query(db));\n  return h;\n}\n\
         function query(db) { return db; }\n\
         module.exports = { makeHandler };\n",
    );
    let got = entries(tmp.path());
    let factories = factory_targets(tmp.path());
    // `run()` and `auth()` return closures written inline: the factory is
    // the entry. `makeHandler` returns its local `h`, its own callable,
    // which is entered beside it.
    assert_eq!(
        factories,
        set(&["run", "auth", "makeHandler", "h"]),
        "{got:#?}"
    );
    let targets = all_targets(tmp.path());
    // A factory returning a number, and a library factory, are not entries.
    assert!(!targets.contains("notFactory"), "{got:#?}");
    assert!(!targets.contains("authenticate"), "{got:#?}");
    // A handler passed by name keeps its ordinary entry.
    assert!(
        got.contains(&(
            "network::express::get(\"/plain\")".into(),
            "plain".into(),
            "framework-entry".into()
        )),
        "{got:#?}"
    );
}

#[test]
fn an_ambiguous_factory_is_not_entered() {
    let tmp = TempDir::new().unwrap();
    // Two in-tree `make`s, neither imported: the call binds by name only.
    write(
        tmp.path(),
        "server.js",
        "const express = require(\"express\");\nconst app = express();\n\
         app.get(\"/x\", make());\n",
    );
    write(
        tmp.path(),
        "a.js",
        "function make() { return (req, res) => res.send(1); }\n",
    );
    write(
        tmp.path(),
        "b.js",
        "function make() { return (req, res) => res.send(2); }\n",
    );
    let got = entries(tmp.path());
    assert!(factory_targets(tmp.path()).is_empty(), "{got:#?}");
}

/// A factory defined in a minified or bundled file (a line over
/// `cgg_lang::MINIFIED_LINE_BYTES`) is not read: the factory stays
/// undecided, as every other side channel skips such a file, and the
/// same factory in an ordinary file is still entered.
#[test]
fn a_factory_in_a_minified_file_is_not_read() {
    let long = format!("var pad = \"{}\";\n", "x".repeat(2100));
    let tmp = TempDir::new().unwrap();
    write(
        tmp.path(),
        "server.js",
        "const express = require(\"express\");\n\
         const { makeHandler } = require(\"./bundle.min\");\n\
         const { makeOther } = require(\"./plain\");\n\
         const app = express();\n\
         app.get(\"/bundled\", makeHandler(\"db\"));\n\
         app.get(\"/plain\", makeOther(\"db\"));\n",
    );
    write(
        tmp.path(),
        "bundle.min.js",
        &format!(
            "function makeHandler(db) {{\n  return (req, res) => res.send(db);\n}}\n\
             {long}module.exports = {{ makeHandler }};\n"
        ),
    );
    write(
        tmp.path(),
        "plain.js",
        "function makeOther(db) {\n  return (req, res) => res.send(db);\n}\n\
         module.exports = { makeOther };\n",
    );
    let got = entries(tmp.path());
    assert_eq!(factory_targets(tmp.path()), set(&["makeOther"]), "{got:#?}");
    assert!(!all_targets(tmp.path()).contains("makeHandler"), "{got:#?}");
}

/// The minified gate is the file's, whatever its language.
#[test]
fn a_python_factory_in_a_long_line_file_is_not_read() {
    let long = format!("PAD = \"{}\"\n", "x".repeat(2100));
    let tmp = TempDir::new().unwrap();
    write(
        tmp.path(),
        "app.py",
        "from flask import Flask\nfrom views import make_view\nfrom other import make_other\n\n\
         app = Flask(__name__)\n\n\
         app.add_url_rule(\"/made\", view_func=make_view(\"x\"))\n\
         app.add_url_rule(\"/other\", view_func=make_other(\"x\"))\n",
    );
    write(
        tmp.path(),
        "views.py",
        &format!("{long}def make_view(name):\n    return lambda: name\n"),
    );
    write(
        tmp.path(),
        "other.py",
        "def make_other(name):\n    return lambda: name\n",
    );
    assert_eq!(factory_targets(tmp.path()), set(&["other.make_other"]));
}

#[test]
fn typescript_imported_factory() {
    let tmp = TempDir::new().unwrap();
    write(
        tmp.path(),
        "app.ts",
        "import express from \"express\";\nimport { buildHandler } from \"./build\";\n\
         const app = express();\napp.post(\"/build\", buildHandler());\nexport default app;\n",
    );
    write(
        tmp.path(),
        "build.ts",
        "export function buildHandler() {\n  return async (req: any, res: any) => { res.json(load()); };\n}\n\
         function load() { return 1; }\n",
    );
    assert_eq!(factory_targets(tmp.path()), set(&["buildHandler"]));
}

#[test]
fn python_view_factories() {
    let tmp = TempDir::new().unwrap();
    write(
        tmp.path(),
        "app.py",
        "from flask import Flask\nfrom views import make_view, make_label\n\n\
         app = Flask(__name__)\n\n\
         def local_view():\n    def view():\n        return compute()\n    return view\n\n\
         def compute():\n    return 1\n\n\
         app.add_url_rule(\"/made\", view_func=make_view(\"x\"))\n\
         app.add_url_rule(\"/local\", view_func=local_view())\n\
         app.add_url_rule(\"/label\", view_func=make_label())\n",
    );
    write(
        tmp.path(),
        "views.py",
        "def make_view(name):\n    return lambda: render(name)\n\n\
         def make_label():\n    return \"label\"\n\n\
         def render(name):\n    return name\n",
    );
    assert_eq!(
        factory_targets(tmp.path()),
        set(&["views.make_view", "app.local_view", "app.local_view.view"])
    );
    assert!(!all_targets(tmp.path()).contains("views.make_label"));
}

/// A construction handed to a router (`add_route("/x", Resource())`) is
/// no factory: the resource's responders keep their entries.
#[test]
fn a_construction_keeps_its_reading() {
    let tmp = TempDir::new().unwrap();
    write(
        tmp.path(),
        "app.py",
        "import falcon\n\n\
         class ThingsResource:\n    def __init__(self, db):\n        self.db = db\n\n\
         \x20   def on_get(self, req, resp):\n        resp.media = []\n\n\
         app = falcon.App()\napp.add_route(\"/things\", ThingsResource(None))\n",
    );
    let targets = all_targets(tmp.path());
    assert!(
        targets.contains("app.ThingsResource.on_get"),
        "{targets:#?}"
    );
    assert!(factory_targets(tmp.path()).is_empty());
}

/// A call building the route's path (`bp("/x")`) runs at setup.
#[test]
fn a_path_builder_is_not_entered() {
    let tmp = TempDir::new().unwrap();
    write(
        tmp.path(),
        "main.go",
        "package main\n\nimport \"net/http\"\n\n\
         func index(w http.ResponseWriter, r *http.Request) {}\n\n\
         func main() {\n\tbp := func(p string) string { return \"/base\" + p }\n\
         \thttp.HandleFunc(bp(\"/\"), index)\n}\n",
    );
    let targets = all_targets(tmp.path());
    assert!(targets.contains("main.index"), "{targets:#?}");
    assert!(!targets.contains("main.bp"), "{targets:#?}");
}

#[test]
fn django_as_view_is_unchanged() {
    let tmp = TempDir::new().unwrap();
    write(
        tmp.path(),
        "urls.py",
        "from django.urls import path\nfrom .views import SiteView\n\n\
         urlpatterns = [path(\"site/\", SiteView.as_view())]\n",
    );
    write(
        tmp.path(),
        "views.py",
        "from django.views import View\n\n\
         class SiteView(View):\n    def get(self, request):\n        return 1\n",
    );
    let got = entries(tmp.path());
    assert!(factory_targets(tmp.path()).is_empty(), "{got:#?}");
}

#[test]
fn go_handler_factories() {
    let tmp = TempDir::new().unwrap();
    write(
        tmp.path(),
        "main.go",
        "package main\n\nimport \"net/http\"\n\n\
         type server struct {\n\tdb  string\n\tmux *http.ServeMux\n}\n\n\
         func makeHandler(db string) http.HandlerFunc {\n\
         \treturn func(w http.ResponseWriter, r *http.Request) { lookup(db) }\n}\n\n\
         func (s *server) handleIndex() http.HandlerFunc {\n\
         \th := func(w http.ResponseWriter, r *http.Request) { lookup(s.db) }\n\treturn h\n}\n\n\
         func (s *server) routes() {\n\ts.mux.HandleFunc(\"/index\", s.handleIndex())\n}\n\n\
         type obj struct{}\n\n\
         func (o *obj) ServeHTTP(w http.ResponseWriter, r *http.Request) {}\n\n\
         func newObj() *obj { return &obj{} }\n\n\
         func lookup(db string) string { return db }\n\n\
         func main() {\n\
         \thttp.HandleFunc(\"/made\", makeHandler(\"db\"))\n\
         \thttp.Handle(\"/obj\", newObj())\n\
         \thttp.ListenAndServe(\":8080\", nil)\n}\n",
    );
    // `newObj()` returns a value whose `ServeHTTP` is entered by its own
    // rule; the factory returning a struct is not an entry.
    assert_eq!(
        factory_targets(tmp.path()),
        set(&["main.makeHandler", "main.server.handleIndex", "main.h"])
    );
    assert!(!all_targets(tmp.path()).contains("main.newObj"));
}

/// Macaron's `bindIgnErr(Form{})` returns the binding library's handler:
/// it runs at setup and is never an entry.
#[test]
fn go_library_factory_is_not_entered() {
    let tmp = TempDir::new().unwrap();
    write(
        tmp.path(),
        "routes.go",
        "package routes\n\nimport (\n\t\"gopkg.in/macaron.v1\"\n\t\"github.com/go-macaron/binding\"\n)\n\n\
         type Form struct{}\n\n\
         func bindIgnErr(obj interface{}) macaron.Handler {\n\treturn binding.BindIgnErr(obj)\n}\n\n\
         func SignUp(ctx *macaron.Context) {}\n\n\
         func Register(m *macaron.Macaron) {\n\tm.Post(\"/user/sign_up\", bindIgnErr(Form{}), SignUp)\n}\n",
    );
    let targets = all_targets(tmp.path());
    assert!(targets.contains("routes.SignUp"), "{targets:#?}");
    assert!(!targets.contains("routes.bindIgnErr"), "{targets:#?}");
    assert!(factory_targets(tmp.path()).is_empty());
}

/// A factory returning another in-tree factory's call (`HandleX()`
/// returning `actionHandlerFactory(…)`) is followed through the call it
/// returns; one returning a library's call is not entered, however deep.
#[test]
fn chained_factories() {
    let tmp = TempDir::new().unwrap();
    write(
        tmp.path(),
        "main.go",
        "package main\n\nimport (\n\t\"net/http\"\n\t\"github.com/lib/mw\"\n)\n\n\
         type ctrl struct{}\n\n\
         func actionHandlerFactory(ref string) http.HandlerFunc {\n\
         \treturn func(w http.ResponseWriter, r *http.Request) { run(ref) }\n}\n\n\
         func (c *ctrl) HandleEnsure() http.HandlerFunc {\n\treturn actionHandlerFactory(\"ensure\")\n}\n\n\
         func libMiddleware() http.HandlerFunc {\n\treturn mw.New()\n}\n\n\
         func (c *ctrl) HandleLib() http.HandlerFunc {\n\treturn libMiddleware()\n}\n\n\
         func run(ref string) {}\n\n\
         func (c *ctrl) routes() {\n\
         \thttp.HandleFunc(\"/ensure\", c.HandleEnsure())\n\
         \thttp.HandleFunc(\"/lib\", c.HandleLib())\n}\n",
    );
    write(
        tmp.path(),
        "upload.js",
        "const express = require('express');\nconst multer = require('multer');\n\
         const single = (name) => function singleUpload(req, res, next) { next(); };\n\
         const themeZip = name => single(name);\n\
         const libUpload = name => multer().single(name);\n\
         function wrapLib(name) { return libUpload(name); }\n\
         const app = express();\n\
         app.post('/themes', themeZip('file'), (req, res) => res.send(1));\n\
         app.post('/lib', wrapLib('file'), (req, res) => res.send(1));\n",
    );
    let got = factory_targets(tmp.path());
    assert!(got.contains("main.ctrl.HandleEnsure"), "{got:#?}");
    assert!(got.contains("themeZip"), "{got:#?}");
    for not in [
        "main.ctrl.HandleLib",
        "main.libMiddleware",
        "wrapLib",
        "libUpload",
    ] {
        assert!(!got.contains(not), "{not}: {got:#?}");
        assert!(!all_targets(tmp.path()).contains(not), "{not}");
    }
}

#[test]
fn php_laravel_factory() {
    let tmp = TempDir::new().unwrap();
    write(
        tmp.path(),
        "routes/web.php",
        "<?php\nuse Illuminate\\Support\\Facades\\Route;\n\n\
         function makeHandler($db) {\n    return function ($request) use ($db) { return lookup($db); };\n}\n\
         function lookup($db) { return $db; }\n\
         function notFactory() { return 'x'; }\n\n\
         Route::get('/made', makeHandler('db'));\n\
         Route::get('/nope', notFactory());\n",
    );
    assert_eq!(factory_targets(tmp.path()), set(&["makeHandler"]));
    assert!(!all_targets(tmp.path()).contains("notFactory"));
}

#[test]
fn csharp_minimal_api_factory() {
    let tmp = TempDir::new().unwrap();
    write(
        tmp.path(),
        "Program.cs",
        "using Microsoft.AspNetCore.Builder;\nusing Microsoft.AspNetCore.Http;\n\n\
         var app = WebApplication.Create(args);\n\
         app.MapGet(\"/made\", Handlers.Make(\"db\"));\n\
         app.MapGet(\"/nope\", Handlers.Plain());\n\
         app.Run();\n\n\
         static class Handlers {\n\
         \x20   public static RequestDelegate Make(string db) => ctx => Lookup(db);\n\
         \x20   public static string Plain() { return \"x\"; }\n\
         \x20   static System.Threading.Tasks.Task Lookup(string db) => System.Threading.Tasks.Task.CompletedTask;\n}\n",
    );
    assert_eq!(factory_targets(tmp.path()), set(&["Handlers.Make"]));
    assert!(!all_targets(tmp.path()).contains("Handlers.Plain"));
}

#[test]
fn rust_axum_factory() {
    let tmp = TempDir::new().unwrap();
    write(
        tmp.path(),
        "src/main.rs",
        "use axum::{routing::get, Router};\n\n\
         fn make_handler(db: String) -> impl Fn() -> String + Clone {\n    move || lookup(&db)\n}\n\n\
         fn not_factory() -> String {\n    String::new()\n}\n\n\
         fn lookup(db: &str) -> String {\n    db.to_string()\n}\n\n\
         fn app() -> Router {\n    Router::new()\n        .route(\"/made\", get(make_handler(\"db\".into())))\n\
         \x20       .route(\"/nope\", get(not_factory()))\n}\n\n\
         fn main() {\n    let _ = app();\n}\n",
    );
    write(
        tmp.path(),
        "Cargo.toml",
        "[package]\nname = \"svc\"\nversion = \"0.1.0\"\nedition = \"2021\"\n\n[dependencies]\naxum = \"0.7\"\n",
    );
    assert_eq!(factory_targets(tmp.path()), set(&["svc::make_handler"]));
    assert!(!all_targets(tmp.path()).contains("svc::not_factory"));
}

#[test]
fn perl_dancer2_factory() {
    let tmp = TempDir::new().unwrap();
    write(
        tmp.path(),
        "app.pl",
        "use Dancer2;\n\n\
         sub make_handler {\n    my $db = shift;\n    return sub { lookup($db) };\n}\n\
         sub lookup { return shift; }\n\
         sub not_factory { return 'x'; }\n\n\
         get '/made' => make_handler('db');\n\
         get '/nope' => not_factory();\n\ndance;\n",
    );
    assert_eq!(factory_targets(tmp.path()), set(&["make_handler"]));
    assert!(!all_targets(tmp.path()).contains("not_factory"));
}

#[test]
fn ruby_rails_rack_factory() {
    let tmp = TempDir::new().unwrap();
    // A Rails app requires the framework; route files alone are shared
    // with other Rack frameworks.
    write(
        tmp.path(),
        "config/application.rb",
        "require \"rails/all\"\n",
    );
    write(
        tmp.path(),
        "config/routes.rb",
        "Rails.application.routes.draw do\n  get '/made', to: make_app('db')\nend\n\n\
         def make_app(db)\n  ->(env) { [200, {}, [lookup(db)]] }\nend\n\n\
         def lookup(db)\n  db\nend\n",
    );
    assert_eq!(factory_targets(tmp.path()), set(&["make_app"]));
}

#[test]
fn swift_and_java_listener_factories() {
    let tmp = TempDir::new().unwrap();
    write(
        tmp.path(),
        "Chat.swift",
        "import SocketIO\n\n\
         func makeHandler(room: String) -> NormalCallback {\n    return { data, ack in relay(room) }\n}\n\
         func relay(_ room: String) {}\n\
         func wire(socket: SocketIOClient) {\n    socket.on(\"message\", callback: makeHandler(room: \"lobby\"))\n}\n",
    );
    write(
        tmp.path(),
        "Chat.java",
        "import io.socket.client.Socket;\nimport io.socket.emitter.Emitter;\n\n\
         class Chat {\n\
         \x20   Emitter.Listener makeListener(String room) {\n        return args -> relay(room);\n    }\n\
         \x20   void relay(String room) {}\n\
         \x20   void wire(Socket socket) {\n        socket.on(\"message\", makeListener(\"lobby\"));\n    }\n}\n",
    );
    assert_eq!(
        factory_targets(tmp.path()),
        set(&["makeHandler", "Chat.makeListener"])
    );
}

#[test]
fn julia_genie_factory() {
    let tmp = TempDir::new().unwrap();
    write(
        tmp.path(),
        "app.jl",
        "using Genie, Genie.Router\n\n\
         function make_handler(db)\n    return () -> lookup(db)\nend\n\n\
         function not_factory()\n    return \"x\"\nend\n\n\
         lookup(db) = db\n\n\
         route(\"/made\", make_handler(\"db\"))\n\
         route(\"/nope\", not_factory())\n",
    );
    assert_eq!(factory_targets(tmp.path()), set(&["make_handler"]));
    assert!(!all_targets(tmp.path()).contains("not_factory"));
}

#[test]
fn cpp_factory_through_a_user_rule() {
    let tmp = TempDir::new().unwrap();
    write(
        tmp.path(),
        "cgg-deadcode.toml",
        "[[framework]]\nid = \"acme-http\"\nlanguage = \"cpp\"\nkind = \"network\"\n\
         detect = [\"acme/http.h\"]\nregistrars = [\"Get\"]\n",
    );
    write(tmp.path(), "acme/http.h", "// stub\n");
    write(
        tmp.path(),
        "server.cpp",
        "#include \"acme/http.h\"\n#include <functional>\n\n\
         std::function<void(const Req&, Res&)> make_handler(int db) {\n\
         \x20   return [db](const Req& q, Res& r) { lookup(db); };\n}\n\
         int lookup(int db) { return db; }\n\
         int not_factory() { return 1; }\n\n\
         void routes(Server& svr) {\n    svr.Get(\"/made\", make_handler(1));\n\
         \x20   svr.Get(\"/nope\", not_factory());\n}\n",
    );
    assert_eq!(factory_targets(tmp.path()), set(&["make_handler"]));
    assert!(!all_targets(tmp.path()).contains("not_factory"));
}

#[test]
fn lua_busted_case_factory() {
    let tmp = TempDir::new().unwrap();
    write(
        tmp.path(),
        "spec/thing_spec.lua",
        "local function double(n) return n * 2 end\n\
         local function make_case(n)\n  return function()\n    assert.are.equal(n, double(n) / 2)\n  end\nend\n\
         describe(\"thing\", function()\n  it(\"doubles\", make_case(2))\nend)\n",
    );
    assert_eq!(factory_targets(tmp.path()), set(&["make_case"]));
}

#[test]
fn no_entry_nodes_reads_no_factories() {
    let tmp = TempDir::new().unwrap();
    write(
        tmp.path(),
        "server.js",
        "const express = require(\"express\");\nconst app = express();\n\
         function run() { return (req, res) => res.send(1); }\n\
         app.get(\"/run\", run());\n",
    );
    let out = Command::cargo_bin("cgg")
        .unwrap()
        .args(["-t", "json", "--no-entry-nodes"])
        .arg(tmp.path())
        .output()
        .unwrap();
    assert!(out.status.success());
    let text = String::from_utf8_lossy(&out.stdout);
    assert!(!text.contains(FACTORY), "{text}");
}

/// A factory's qualifier (`auth` of `auth.routes()`) is a value, the
/// module or object the factory is read through — never a callable of
/// that name, wherever the tree declares one.
#[test]
fn a_factory_qualifier_is_never_a_handler_by_name() {
    let tmp = TempDir::new().unwrap();
    write(
        tmp.path(),
        "server.js",
        "const express = require(\"express\");\n\
         const auth = require(\"./auth\");\n\
         const router = express.Router();\n\
         router.use(\"/\", auth.routes());\n\
         module.exports = router;\n",
    );
    write(
        tmp.path(),
        "auth.js",
        "function routes() {\n  return function (req, res) { res.send(\"x\"); };\n}\n\
         module.exports = { routes };\n",
    );
    write(
        tmp.path(),
        "other.js",
        "export function auth(req) {\n  return req.user;\n}\n",
    );
    write(
        tmp.path(),
        "app.py",
        "from flask import Flask\nimport views\n\napp = Flask(__name__)\n\
         app.add_url_rule(\"/v\", view_func=views.make())\n",
    );
    write(
        tmp.path(),
        "views.py",
        "def make():\n    def inner():\n        return 1\n    return inner\n",
    );
    write(tmp.path(), "misc.py", "def views():\n    return 2\n");
    let got = entries(tmp.path());
    let targets = all_targets(tmp.path());
    assert!(targets.contains("routes"), "{got:#?}");
    assert!(!targets.contains("auth"), "{got:#?}");
    assert!(!targets.contains("misc.views"), "{got:#?}");
}

/// `this.m.bind(this)` handed to a registrar hands over `m`: the bound
/// method is the handler, as before the qualifier rule above.
#[test]
fn a_bound_method_handed_to_a_registrar_is_the_handler() {
    let tmp = TempDir::new().unwrap();
    write(
        tmp.path(),
        "server.js",
        "const express = require(\"express\");\n\
         const app = express();\n\
         class Api {\n  mount() {\n    app.get(\"/x\", this.list.bind(this));\n  }\n\
         \x20 list(req, res) {\n    res.send(\"x\");\n  }\n}\n\
         module.exports = Api;\n",
    );
    let got = entries(tmp.path());
    let targets = all_targets(tmp.path());
    assert!(targets.contains("Api.list"), "{got:#?}");
}

/// A factory returning a method of its own receiver as a value (`return
/// ctrl.handleX`, the method in another file of the package) is entered
/// with that method, whose code serves the route. One returning a
/// method of another value, or a field, is not entered.
#[test]
fn go_factory_returning_its_own_method() {
    let tmp = TempDir::new().unwrap();
    write(
        tmp.path(),
        "v1/ctrl.go",
        "package v1\n\nimport \"net/http\"\n\n\
         type Ctrl struct {\n\tother *Other\n\tfn    http.HandlerFunc\n}\n\n\
         func (ctrl *Ctrl) HandleGet() http.HandlerFunc {\n\treturn ctrl.handleAttachment\n}\n\n\
         func (ctrl *Ctrl) HandleOther() http.HandlerFunc {\n\treturn ctrl.other.handleAttachment\n}\n\n\
         func (ctrl *Ctrl) HandleField() http.HandlerFunc {\n\treturn ctrl.fn\n}\n",
    );
    write(
        tmp.path(),
        "v1/attach.go",
        "package v1\n\nimport \"net/http\"\n\n\
         type Other struct{}\n\n\
         func (o *Other) handleAttachment(w http.ResponseWriter, r *http.Request) {}\n\n\
         func (ctrl *Ctrl) handleAttachment(w http.ResponseWriter, r *http.Request) {}\n",
    );
    write(
        tmp.path(),
        "routes.go",
        "package main\n\nimport (\n\t\"net/http\"\n\t\"example.com/app/v1\"\n)\n\n\
         func routes(c *v1.Ctrl) {\n\
         \thttp.HandleFunc(\"/a\", c.HandleGet())\n\
         \thttp.HandleFunc(\"/b\", c.HandleOther())\n\
         \thttp.HandleFunc(\"/c\", c.HandleField())\n}\n",
    );
    let targets = factory_targets(tmp.path());
    assert!(targets.contains("v1.Ctrl.handleAttachment"), "{targets:#?}");
    assert!(
        !targets.contains("v1.Other.handleAttachment"),
        "{targets:#?}"
    );
    assert!(!targets.contains("v1.Ctrl.HandleOther"), "{targets:#?}");
    assert!(!targets.contains("v1.Ctrl.HandleField"), "{targets:#?}");
}

/// `this.handle` and `this.handle.bind(this)` in a JavaScript class, and
/// `self.dispatch` in a Python class, serve the route with that method.
#[test]
fn class_factories_returning_their_own_method() {
    let tmp = TempDir::new().unwrap();
    write(
        tmp.path(),
        "app.js",
        "const express = require('express');\nconst app = express();\n\n\
         class Items {\n\
         \x20 list(req, res) { res.json([]); }\n\
         \x20 show(req, res) { res.json({}); }\n\
         \x20 listHandler() { return this.list; }\n\
         \x20 showHandler() { return this.show.bind(this); }\n\
         \x20 cacheHandler() { return this.cache; }\n}\n\n\
         const items = new Items();\n\
         app.get('/items', items.listHandler());\n\
         app.get('/items/:id', items.showHandler());\n\
         app.get('/cache', items.cacheHandler());\n",
    );
    let targets = factory_targets(tmp.path());
    for t in ["Items.list", "Items.show"] {
        assert!(targets.contains(t), "{t}: {targets:#?}");
    }
    assert!(!targets.contains("Items.cacheHandler"), "{targets:#?}");
}

/// A factory returning the call of another it imported under a name of
/// its own (`const make = require('./guard')`) is followed into it.
#[test]
fn a_factory_returning_a_renamed_import() {
    let tmp = TempDir::new().unwrap();
    write(
        tmp.path(),
        "guard.js",
        "module.exports = TokenGuard;\n\
         function TokenGuard(o) {\n\
         \x20 async function handler(req, res, next) { next(); }\n\
         \x20 return handler;\n}\n",
    );
    write(
        tmp.path(),
        "count.js",
        "module.exports = Count;\nfunction Count(o) { return 1; }\n",
    );
    write(
        tmp.path(),
        "session.js",
        "const make = require('./guard');\nconst count = require('./count');\n\
         module.exports.guard = () => { return make({ a: 1 }); };\n\
         module.exports.total = () => { return count({ a: 1 }); };\n",
    );
    write(
        tmp.path(),
        "app.js",
        "const express = require('express');\nconst app = express();\n\
         app.use('/a', require('./session').guard());\n\
         app.use('/b', require('./session').total());\n",
    );
    let targets = factory_targets(tmp.path());
    assert!(targets.contains("guard"), "{targets:#?}");
    assert!(!targets.contains("total"), "{targets:#?}");
}
