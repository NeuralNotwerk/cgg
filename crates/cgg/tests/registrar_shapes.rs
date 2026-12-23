//! Registrar shapes beyond a handler named in argument position: a bound
//! method (`ctl.m.bind(ctl)`), a curried registrar (`app.route("/x")(v)`),
//! an object constructed in place (`new Service()`, `&Api{}`), handlers
//! written in an options object (minted under their key path), a
//! function that forwards its callback to a registrar (a registrar
//! wrapper), PHP's `X::class`, keyed arrays and `[$this, 'm']`, and Java
//! method references.

use std::collections::BTreeSet;
use std::fs;
use std::path::Path;

use assert_cmd::Command;
use tempfile::TempDir;

fn cgg() -> Command {
    Command::cargo_bin("cgg").unwrap()
}

fn write(dir: &Path, rel: &str, body: &str) {
    let p = dir.join(rel);
    if let Some(parent) = p.parent() {
        fs::create_dir_all(parent).unwrap();
    }
    fs::write(p, body).unwrap();
}

/// Every entry edge of a run over `dir`, as `(entry node, target)`, the
/// entry node without its `<framework-entry>::` prefix.
fn entries(dir: &Path) -> BTreeSet<(String, String)> {
    let out = cgg()
        .args(["-t", "json", "--jobs", "1"])
        .arg(dir)
        .assert()
        .success();
    let g: serde_json::Value =
        serde_json::from_slice(&out.get_output().stdout).expect("json graph");
    let name = |id: &serde_json::Value| -> String {
        g["callables"]
            .get(id.as_str().unwrap_or_default())
            .and_then(|c| c["qualified_name"].as_str())
            .unwrap_or_default()
            .to_string()
    };
    g["edges"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|e| e["via"]["kind"] == "framework_entry")
        .map(|e| {
            (
                name(&e["src"]).replace("<framework-entry>::", ""),
                name(&e["dst"]),
            )
        })
        .collect()
}

/// The targets entered.
fn targets(dir: &Path) -> BTreeSet<String> {
    entries(dir).into_iter().map(|(_, t)| t).collect()
}

/// Qualified names of every dead-code finding, low confidence included.
fn dead(dir: &Path) -> BTreeSet<String> {
    let out = cgg()
        .args([
            "--dead-code",
            "--dead-code-format",
            "json",
            "--dead-code-confidence",
            "low",
            "--no-graph",
            "--jobs",
            "1",
        ])
        .arg(dir)
        .assert()
        .success();
    let doc: serde_json::Value =
        serde_json::from_slice(&out.get_output().stdout).expect("dead-code json");
    doc["findings"]
        .as_array()
        .unwrap()
        .iter()
        .map(|f| f["qualified_name"].as_str().unwrap_or_default().to_string())
        .collect()
}

fn set(items: &[&str]) -> BTreeSet<String> {
    items.iter().map(|s| s.to_string()).collect()
}

#[test]
fn a_bound_method_is_the_handler_and_a_named_function_value_is_referenced() {
    let tmp = TempDir::new().unwrap();
    write(
        tmp.path(),
        "server.js",
        "const express = require(\"express\");\n\
         const { CronJob } = require(\"cron\");\n\
         const app = express();\n\
         class Ctl {\n  list(req, res) { res.send(1); }\n  show(req, res) { res.send(2); }\n}\n\
         const ctl = new Ctl();\n\
         app.get(\"/list\", ctl.list.bind(ctl));\n\
         app.get(\"/show\", this.show.bind(this));\n\
         new CronJob(\"0 * * * *\", function hourly() { tick(); });\n\
         function tick() {}\n\
         app.listen(3000);\n",
    );
    let got = targets(tmp.path());
    assert!(got.contains("Ctl.list"), "{got:?}");
    assert!(got.contains("Ctl.show"), "{got:?}");
    // `ctl`, the object the method is bound to, is not a handler.
    assert!(!got.iter().any(|t| t == "ctl"), "{got:?}");
    let d = dead(tmp.path());
    assert!(!d.contains("hourly") && !d.contains("tick"), "{d:?}");
}

#[test]
fn a_curried_registrar_hands_over_the_outer_calls_arguments() {
    let tmp = TempDir::new().unwrap();
    write(
        tmp.path(),
        "server.js",
        "const express = require(\"express\");\n\
         const app = express();\n\
         function list(req, res) { res.send(1); }\n\
         app.get(\"/list\")(list);\n\
         app.post(\"/make\")(async (req, res) => { res.send(2); });\n",
    );
    write(
        tmp.path(),
        "app.py",
        "from flask import Flask\nfrom mcp.server.fastmcp import FastMCP\n\
         app = Flask(__name__)\nmcp = FastMCP(\"x\")\n\
         def view():\n    return \"x\"\n\
         def search(q: str) -> str:\n    return q\n\
         def unrelated():\n    return 1\n\
         app.route(\"/x\")(view)\n\
         mcp.tool()(search)\n\
         print(\"x\")(unrelated)\n",
    );
    let got = entries(tmp.path());
    let names: BTreeSet<String> = got.iter().map(|(_, t)| t.clone()).collect();
    assert!(names.contains("list"), "{got:?}");
    assert!(names.contains("handler_at_5"), "{got:?}");
    assert!(names.contains("app.view"), "{got:?}");
    assert!(names.contains("app.search"), "{got:?}");
    assert!(!names.contains("app.unrelated"), "{got:?}");
    assert!(
        got.iter()
            .any(|(e, t)| e.contains("post(\"/make\")") && t == "handler_at_5"),
        "the inner call's route: {got:?}"
    );
}

#[test]
fn an_object_constructed_in_place_enters_its_entry_methods() {
    let tmp = TempDir::new().unwrap();
    write(
        tmp.path(),
        "main.go",
        "package main\n\nimport \"net/http\"\n\n\
         type Api struct{}\n\n\
         func (a *Api) ServeHTTP(w http.ResponseWriter, r *http.Request) {}\n\n\
         func main() {\n\tmux := http.NewServeMux()\n\tmux.Handle(\"/api\", &Api{})\n}\n",
    );
    write(
        tmp.path(),
        "app.js",
        "const feathers = require(\"@feathersjs/feathers\");\n\
         const app = feathers();\n\
         class MessageService {\n  async find(p) { return []; }\n  async create(d) { return d; }\n  helper() {}\n}\n\
         class Unregistered {\n  async find(p) { return []; }\n}\n\
         app.use(\"/messages\", new MessageService());\n\
         app.use(\"users\", { async get(id) { return id; } });\n",
    );
    let got = entries(tmp.path());
    assert!(
        got.contains(&(
            "network::net-http::handle(\"/api\")".to_string(),
            "main.Api.ServeHTTP".to_string()
        )),
        "{got:?}"
    );
    let feathers: BTreeSet<String> = got
        .iter()
        .filter(|(e, _)| e.contains("::feathers::"))
        .map(|(_, t)| t.clone())
        .collect();
    // The service's own methods only: not `helper`, and not a same-named
    // method of a class no registration hands over.
    assert_eq!(
        feathers,
        set(&["MessageService.create", "MessageService.find", "users.get"]),
        "{got:?}"
    );
}

#[test]
fn options_object_handlers_are_named_by_their_key_path() {
    let tmp = TempDir::new().unwrap();
    write(
        tmp.path(),
        "server.js",
        "import { Meteor } from \"meteor/meteor\";\n\
         import { createSlice } from \"@reduxjs/toolkit\";\n\
         function helper() { return 1; }\n\
         Meteor.methods({\n  'tasks.insert'(text) { helper(); },\n  'tasks.remove': function (id) { helper(); },\n});\n\
         Meteor.publish('tasks', function () { return helper(); });\n\
         export const todos = createSlice({\n  name: 'todos',\n  initialState: [],\n  reducers: {\n    added(state, action) { helper(); },\n    removed: (state, action) => { helper(); },\n  },\n});\n",
    );
    write(
        tmp.path(),
        "bun.ts",
        "import { file } from \"bun\";\n\
         function h() { return 1; }\n\
         Bun.serve({\n  fetch(req) { return h(); },\n  websocket: { message(ws, m) { h(); } },\n});\n",
    );
    let got = targets(tmp.path());
    for want in [
        "methods.tasks.insert",
        "methods.tasks.remove",
        "serve.fetch",
        "serve.websocket.message",
    ] {
        assert!(got.contains(want), "{want}: {got:?}");
    }
    // Reducers are rooted without an entry node.
    let d = dead(tmp.path());
    assert!(
        !d.iter().any(|n| n.contains("reducers") || n == "helper"),
        "{d:?}"
    );
}

#[test]
fn a_function_forwarding_its_callback_to_a_registrar_registers_through_it() {
    let tmp = TempDir::new().unwrap();
    write(
        tmp.path(),
        "routes.js",
        "const express = require(\"express\");\nconst app = express();\n\
         function addRoute(path, handler) {\n  app.get(path, handler);\n}\n\
         module.exports = { addRoute, app };\n",
    );
    write(
        tmp.path(),
        "users.js",
        "const { addRoute } = require(\"./routes\");\n\
         function listUsers(req, res) { res.send([]); }\n\
         addRoute(\"/users\", listUsers);\n\
         addRoute(\"/inline\", (req, res) => res.send(1));\n",
    );
    write(
        tmp.path(),
        "server.py",
        "from flask import Flask\napp = Flask(__name__)\n\
         def add(path, view):\n    app.add_url_rule(path, view_func=view)\n\
         def expose_at(path):\n    def deco(f):\n        app.add_url_rule(path, view_func=f)\n        return f\n    return deco\n",
    );
    write(
        tmp.path(),
        "views.py",
        "from server import add, expose_at\n\
         def index():\n    return \"x\"\n\
         add(\"/\", index)\n\
         @expose_at(\"/home\")\ndef home():\n    return \"y\"\n",
    );
    write(
        tmp.path(),
        "go/router.go",
        "package main\n\nimport \"github.com/gin-gonic/gin\"\n\nvar r = gin.Default()\n\n\
         func addGet(path string, h gin.HandlerFunc) {\n\tr.GET(path, h)\n}\n",
    );
    write(
        tmp.path(),
        "go/main.go",
        "package main\n\nfunc ping(c *gin.Context) {}\n\nfunc main() {\n\taddGet(\"/ping\", ping)\n}\n",
    );
    let got = entries(tmp.path());
    for (entry, target) in [
        ("network::express::get(\"/users\")", "listUsers"),
        ("network::express::get(\"/inline\")", "handler_at_4"),
        ("network::flask::add_url_rule(\"/\")", "views.index"),
        ("network::flask::add_url_rule(\"/home\")", "views.home"),
        ("network::gin::get(\"/ping\")", "main.ping"),
    ] {
        assert!(
            got.contains(&(entry.to_string(), target.to_string())),
            "{entry} -> {target}: {got:?}"
        );
    }
}

#[test]
fn php_class_constants_keyed_arrays_and_this_pairs() {
    let tmp = TempDir::new().unwrap();
    write(
        tmp.path(),
        "routes/web.php",
        "<?php\nuse Illuminate\\Support\\Facades\\Route;\n\
         use App\\Http\\Controllers\\PhotoController;\n\
         use App\\Http\\Controllers\\ShowProfile;\n\
         Route::get('/profile', ShowProfile::class);\n\
         Route::get('/legacy', ['as' => 'legacy', 'uses' => 'PhotoController@show']);\n",
    );
    write(
        tmp.path(),
        "app/Http/Controllers/PhotoController.php",
        "<?php\nnamespace App\\Http\\Controllers;\n\
         class PhotoController {\n  public function show($id) {}\n\
         public function boot() { call_user_func([$this, 'helper']); }\n\
         private function helper() {}\n}\n",
    );
    write(
        tmp.path(),
        "app/Http/Controllers/ShowProfile.php",
        "<?php\nnamespace App\\Http\\Controllers;\nclass ShowProfile {\n  public function __invoke() {}\n}\n",
    );
    let got = targets(tmp.path());
    assert!(got.contains("ShowProfile::__invoke"), "{got:?}");
    assert!(got.contains("PhotoController::show"), "{got:?}");
    // `call_user_func` names its callable: `helper` is referenced by `boot`.
    let out = cgg()
        .args(["--reference-edges", "-t", "mermaid", "--jobs", "1"])
        .arg(tmp.path())
        .assert()
        .success();
    let g = String::from_utf8_lossy(&out.get_output().stdout).to_string();
    assert!(g.contains("PhotoController::helper"), "{g}");
    assert!(g.contains("-->|ref|"), "{g}");
}

#[test]
fn java_method_references_are_registrar_handlers() {
    let tmp = TempDir::new().unwrap();
    write(
        tmp.path(),
        "App.java",
        "import io.socket.client.Socket;\n\
         public class App {\n  Socket socket;\n  void onMsg(Object... args) {}\n\
         static void onStatic(Object... args) {}\n\
         void wire() {\n    socket.on(\"msg\", this::onMsg);\n    socket.on(\"st\", App::onStatic);\n  }\n}\n",
    );
    let got = entries(tmp.path());
    assert!(
        got.contains(&(
            "network::socket-io::on(\"st\")".to_string(),
            "App.onStatic".to_string()
        )),
        "{got:?}"
    );
    assert!(
        got.contains(&(
            "network::socket-io::on(\"msg\")".to_string(),
            "App.onMsg".to_string()
        )),
        "{got:?}"
    );
}

/// A wrapper in a minified file is not followed: its names say nothing, and
/// each caller would be read twice.
#[test]
fn a_registrar_wrapper_on_a_minified_line_is_not_followed() {
    let wrapper = "function addRoute(p, h) { app.get(p, h); }";
    let uses = "function show(req, res) {}\naddRoute('/x', show);\n";
    let head = "const express = require('express');\nconst app = express();\n";
    let routed = |pad: &str| {
        let tmp = TempDir::new().unwrap();
        write(
            tmp.path(),
            "app.js",
            &format!("{head}{pad}{wrapper}\n{uses}"),
        );
        entries(tmp.path()).iter().any(|(_, t)| t.ends_with("show"))
    };
    assert!(routed(""));
    assert!(!routed(&format!("var z='{}';", "a".repeat(3000))));
}
