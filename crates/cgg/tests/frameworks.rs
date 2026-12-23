//! Framework entry-node integration tests.
//!
//! One fixture per shape × trust kind from §3 of the design, asserting
//! that the entry node appears with the right kind and that the handler
//! is no longer flagged unreferenced.
//!
//! The single most important test in the file is
//! [`coverage_names_a_framework_it_cannot_enumerate`]. Everything else
//! checks that recognised frameworks produce the right nodes; that one
//! checks that an *un*recognised framework is named rather than silently
//! counted as zero — which is the difference between a partial map and a
//! misleading one.

use std::fs;
use std::path::Path;

use assert_cmd::prelude::*;
use std::process::Command;
use tempfile::TempDir;

fn cgg() -> Command {
    Command::cargo_bin("cgg").expect("cgg binary")
}

fn write(dir: &Path, rel: &str, body: &str) {
    let p = dir.join(rel);
    if let Some(parent) = p.parent() {
        fs::create_dir_all(parent).unwrap();
    }
    fs::write(p, body).unwrap();
}

/// Run cgg over `dir` and return (mermaid graph, stderr).
fn run(dir: &Path, extra: &[&str]) -> (String, String) {
    let out = dir.join("g.mmd");
    let mut cmd = cgg();
    cmd.args(["-o"]).arg(&out).args(extra).arg(dir);
    let assert = cmd.assert().success();
    let stderr = String::from_utf8_lossy(&assert.get_output().stderr).to_string();
    (fs::read_to_string(&out).unwrap(), stderr)
}

// ---------------------------------------------------------------------
// Shape A — a marker on the definition
// ---------------------------------------------------------------------

#[test]
fn shape_a_python_flask_route_is_a_network_entry() {
    let tmp = TempDir::new().unwrap();
    write(
        tmp.path(),
        "svc.py",
        "from flask import Flask\napp = Flask(__name__)\n\n\
         @app.route(\"/users\")\ndef list_users():\n    return _render()\n\n\
         def _render():\n    return \"ok\"\n",
    );
    let (g, err) = run(tmp.path(), &[]);
    assert!(
        g.contains("network::flask::route"),
        "expected a flask network entry node:\n{g}"
    );
    assert!(g.contains("-->|entry|"), "expected an entry edge:\n{g}");
    // Three independent signals, per §1: the sentinel prefix, the node
    // tag, and the edge label — plus a header that survives copy-paste.
    assert!(g.contains("⟨framework entry callback⟩"), "{g}");
    assert!(g.contains("%% cgg:"), "{g}");
    assert!(g.contains("SYNTHESIZED"), "{g}");
    assert!(err.contains("flask (network, 1 entry)"), "{err}");
}

#[test]
fn shape_a_java_spring_mapping_keeps_its_route() {
    let tmp = TempDir::new().unwrap();
    write(
        tmp.path(),
        "UserController.java",
        "package com.example;\n\
         import org.springframework.web.bind.annotation.GetMapping;\n\
         public class UserController {\n\
         \x20 @GetMapping(\"/users\")\n\
         \x20 public String listUsers() { return render(); }\n\
         \x20 private String render() { return \"ok\"; }\n}\n",
    );
    let (g, _) = run(tmp.path(), &[]);
    // `attribute_key` discards arguments by design; the route survives
    // only because a second accessor keeps them (open decision 1).
    assert!(
        g.contains("network::spring::GetMapping('/users')"),
        "the route must reach the node name:\n{g}"
    );
}

#[test]
fn shape_a_csharp_attribute_is_captured() {
    let tmp = TempDir::new().unwrap();
    write(
        tmp.path(),
        "Api.cs",
        "using Microsoft.AspNetCore.Mvc;\n\
         public class UsersController : ControllerBase {\n\
         \x20 [HttpGet(\"/users\")]\n\
         \x20 public string List() { return Render(); }\n\
         \x20 private string Render() { return \"ok\"; }\n}\n",
    );
    let (g, _) = run(tmp.path(), &[]);
    assert!(g.contains("network::aspnet-mvc::"), "{g}");
}

/// Classic ASP.NET MVC 5 and Web API 2 (.NET Framework): convention
/// routing makes every public instance method of a controller an action,
/// with no attribute. Constructors, `[NonAction]`, static methods,
/// non-public helpers and `Dispose` are not actions.
#[test]
fn classic_aspnet_controllers_enter_their_public_actions_only() {
    let tmp = TempDir::new().unwrap();
    write(
        tmp.path(),
        "Controllers/CatalogController.cs",
        "using System.Web.Mvc;\n\
         namespace Shop.Controllers {\n\
         public class CatalogController : Controller {\n\
         \x20 public CatalogController(ISvc s) { }\n\
         \x20 public ActionResult Index() { return View(); }\n\
         \x20 [HttpPost]\n\
         \x20 public ActionResult Create(Item i) { Normalize(i); return View(); }\n\
         \x20 [NonAction]\n\
         \x20 public void Helper() { }\n\
         \x20 public static string Format(string s) { return s; }\n\
         \x20 private void Normalize(Item i) { }\n\
         \x20 protected override void Dispose(bool d) { base.Dispose(d); }\n\
         }\n}\n",
    );
    write(
        tmp.path(),
        "Controllers/WebApi/BrandsController.cs",
        "using System.Web.Http;\n\
         namespace Shop.Controllers.WebApi {\n\
         public class BrandsController : ApiController {\n\
         \x20 public string Get() { return Names(); }\n\
         \x20 private string Names() { return \"\"; }\n\
         \x20 public void Dispose() { }\n\
         }\n}\n",
    );
    let (g, _) = run(tmp.path(), &[]);
    for entered in [
        "aspnet-mvc::Shop.Controllers.CatalogController.Index ",
        "aspnet-mvc::Shop.Controllers.CatalogController.Create ",
        "aspnet-mvc::Shop.Controllers.WebApi.BrandsController.Get ",
    ] {
        assert!(g.contains(entered), "{entered} must be an entry:\n{g}");
    }
    for skipped in [
        "CatalogController.CatalogController ",
        "CatalogController.Helper ",
        "CatalogController.Format ",
        "CatalogController.Normalize ",
        "CatalogController.Dispose ",
        "BrandsController.Names ",
        "BrandsController.Dispose ",
    ] {
        assert!(
            !g.contains(&format!("aspnet-mvc::Shop.Controllers.{skipped}"))
                && !g.contains(&format!("aspnet-mvc::Shop.Controllers.WebApi.{skipped}")),
            "{skipped} must not be an entry:\n{g}"
        );
    }
}

/// A class named `Controller` in a tree that imports no ASP.NET
/// namespace is not a framework base.
#[test]
fn a_controller_class_without_aspnet_is_not_an_entry() {
    let tmp = TempDir::new().unwrap();
    write(
        tmp.path(),
        "Plain.cs",
        "namespace Other {\n\
         public class Controller { }\n\
         public class FakeController : Controller { public void Index() { } }\n}\n",
    );
    let (g, _) = run(tmp.path(), &[]);
    assert!(!g.contains("aspnet-mvc"), "{g}");
}

/// The worked example in `skills/cgg-frameworks/SKILL.md`: user rules
/// for the three usual shapes of an in-house RPC framework.
#[test]
fn user_rules_cover_private_rpc_shapes() {
    let tmp = TempDir::new().unwrap();
    write(
        tmp.path(),
        "cgg-deadcode.toml",
        "[[framework]]\nid = \"acme-rpc-ops\"\nlanguage = \"java\"\n\
         kind = \"network\"\ndetect = [\"org.acme.rpc\"]\n\
         attributes = [\"Operation\"]\n\n\
         [[framework]]\nid = \"acme-rpc-activity\"\nlanguage = \"java\"\n\
         kind = \"network\"\ndetect = [\"org.acme.rpc\"]\n\
         base_types = [\"Abstract*Activity\"]\nmethods = [\"enact\"]\n\n\
         [[framework]]\nid = \"acme-rpc-handler\"\nlanguage = \"java\"\n\
         kind = \"network\"\ndetect = [\"org.acme.rpc\"]\n\
         base_types = [\"Handler\"]\nmethods = [\"before\", \"after\"]\n",
    );
    write(
        tmp.path(),
        "src/com/ex/GetThing.java",
        "package com.ex;\nimport org.acme.rpc.*;\n@Service\n\
         public class GetThing {\n\
         \x20 @Operation\n  public String getThing(String id) { return id; }\n\
         \x20 public String notAnOp() { return \"x\"; }\n}\n",
    );
    write(
        tmp.path(),
        "src/com/ex/PutThingActivity.java",
        "package com.ex;\nimport org.acme.rpc.*;\n\
         public class PutThingActivity extends AbstractPutThingActivity {\n\
         \x20 @Override\n  public void enact(Object in) { }\n\
         \x20 public void other() { }\n}\n",
    );
    write(
        tmp.path(),
        "src/com/ex/AuthHandler.java",
        "package com.ex;\nimport org.acme.rpc.*;\n\
         public class AuthHandler implements Handler {\n\
         \x20 public void before(Object c) { }\n\
         \x20 public void after(Object c) { }\n\
         \x20 public void unrelated() { }\n}\n",
    );
    let (g, _) = run(tmp.path(), &[]);
    for entered in [
        "network::acme-rpc-ops::com.ex.GetThing.getThing ",
        "network::acme-rpc-activity::com.ex.PutThingActivity.enact ",
        "network::acme-rpc-handler::com.ex.AuthHandler.before ",
        "network::acme-rpc-handler::com.ex.AuthHandler.after ",
    ] {
        assert!(g.contains(entered), "{entered} must be an entry:\n{g}");
    }
    for skipped in [
        "GetThing.notAnOp",
        "PutThingActivity.other",
        "AuthHandler.unrelated",
    ] {
        assert!(
            !g.contains(&format!("::com.ex.{skipped} ")),
            "{skipped}:\n{g}"
        );
    }
}

/// Tornado: the IOLoop calls a `RequestHandler`'s verb methods and
/// hooks, and a `WebSocketHandler`'s message callbacks; helpers are not
/// entries, and a same-named base outside Tornado is not one.
#[test]
fn tornado_handler_verbs_are_entries() {
    let tmp = TempDir::new().unwrap();
    write(
        tmp.path(),
        "blog.py",
        "import tornado.web\nimport tornado.websocket\n\n\
         class Base(tornado.web.RequestHandler):\n\
         \x20   def prepare(self):\n        pass\n\
         \x20   def helper(self):\n        return 1\n\n\
         class Home(Base):\n\
         \x20   def get(self):\n        self.write(self.helper())\n\n\
         class Echo(tornado.websocket.WebSocketHandler):\n\
         \x20   def on_message(self, m):\n        self.write_message(m)\n",
    );
    write(
        tmp.path(),
        "plain.py",
        "class RequestHandler:\n    pass\n\n\
         class Mine(RequestHandler):\n    def get(self):\n        return 2\n",
    );
    let (g, _) = run(tmp.path(), &[]);
    for entered in [
        "network::tornado::blog.Base.prepare ",
        "network::tornado::blog.Home.get ",
        "network::tornado::blog.Echo.on_message ",
    ] {
        assert!(g.contains(entered), "{entered}:\n{g}");
    }
    assert!(!g.contains("tornado::blog.Base.helper "), "{g}");
    assert!(!g.contains("tornado::plain.Mine.get "), "{g}");
}

/// Starlette: `Route`/`WebSocketRoute` endpoints (positional or
/// `endpoint=`, inside a `Mount` too), `HTTPEndpoint` verbs. A
/// `.route(…)` in a file that does not import Starlette (Playwright's
/// `context.route`) is not one.
#[test]
fn starlette_routes_are_entries_and_playwright_route_is_not() {
    let tmp = TempDir::new().unwrap();
    write(
        tmp.path(),
        "app.py",
        "from starlette.applications import Starlette\n\
         from starlette.endpoints import HTTPEndpoint\n\
         from starlette.routing import Mount, Route, WebSocketRoute\n\n\
         def homepage(request):\n    return 1\n\n\
         def users(request):\n    return 2\n\n\
         async def ws(websocket):\n    pass\n\n\
         class Things(HTTPEndpoint):\n\
         \x20   async def get(self, request):\n        return 3\n\n\
         def unused(request):\n    return None\n\n\
         app = Starlette(routes=[\n\
         \x20   Route(\"/\", endpoint=homepage),\n\
         \x20   Mount(\"/users\", routes=[Route(\"/list\", users)]),\n\
         \x20   WebSocketRoute(\"/ws\", ws),\n\
         \x20   Route(\"/things\", Things),\n])\n",
    );
    write(
        tmp.path(),
        "browser.py",
        "async def _route(r):\n    await r.continue_()\n\n\
         async def setup(context):\n    await context.route(\"**/*\", _route)\n",
    );
    let (g, _) = run(tmp.path(), &[]);
    for entered in [
        "network::starlette::route('/')",
        "network::starlette::route('/list')",
        "network::starlette::websocketroute('/ws')",
        "network::starlette::route('/things')",
    ] {
        assert!(g.contains(entered), "{entered}:\n{g}");
    }
    // The endpoint's `get` is entered through its route; the base's
    // route-less match merges into it.
    let things = g
        .lines()
        .find(|l| l.contains("[\"app.Things.get\"]"))
        .and_then(|l| l.trim().split('[').next())
        .expect("Things.get node")
        .to_string();
    assert!(
        g.lines()
            .any(|l| l.contains("-->|entry|")
                && l.trim_end().ends_with(&format!(" {things}"))),
        "{g}"
    );
    assert!(!g.contains("network::starlette::app.Things.get "), "{g}");
    assert!(
        !g.contains("route('**/*')"),
        "Playwright route is not Starlette:\n{g}"
    );
    assert!(!g.contains("starlette::app.unused"), "{g}");
}

/// Jupyter Server: handlers on `JupyterHandler`/`APIHandler` (whose
/// Tornado base is outside the tree) are network entries, and the
/// extension hooks the server calls by name are roots.
#[test]
fn jupyter_server_handlers_and_extension_hooks_are_entries() {
    let tmp = TempDir::new().unwrap();
    write(
        tmp.path(),
        "ext/handlers.py",
        "from jupyter_server.base.handlers import JupyterHandler\n\n\
         class Default(JupyterHandler):\n\
         \x20   def get(self):\n        self.write(self.body())\n\
         \x20   def body(self):\n        return 'x'\n",
    );
    write(
        tmp.path(),
        "ext/__init__.py",
        "from jupyter_server.extension.application import ExtensionApp\n\n\
         def _load_jupyter_server_extension(serverapp):\n    serverapp.log.info('ok')\n",
    );
    let (g, _) = run(tmp.path(), &[]);
    assert!(
        g.contains("network::jupyter-server::ext.handlers.Default.get "),
        "{g}"
    );
    assert!(
        !g.contains("jupyter-server::ext.handlers.Default.body "),
        "{g}"
    );
    let out = tmp.path().join("dead.json");
    cgg()
        .args(["--no-graph", "--dead-code", "--dead-code-format", "json"])
        .arg("--dead-code-report")
        .arg(&out)
        .arg(tmp.path())
        .assert()
        .success();
    let dead: serde_json::Value =
        serde_json::from_str(&fs::read_to_string(&out).unwrap()).unwrap();
    let findings = dead["findings"].to_string();
    assert!(
        !findings.contains("_load_jupyter_server_extension"),
        "{findings}"
    );
}

/// AngularJS 1.x: what a module registers (a controller in a DI array,
/// a component's controller, a factory, a `run` block chained off
/// `.module(…)`) is a lifecycle entry, whatever the line breaks in the
/// chain. A named function keeps its own name.
#[test]
fn angularjs_registrations_are_entries() {
    let tmp = TempDir::new().unwrap();
    write(
        tmp.path(),
        "app.js",
        "angular.module('app', []);\n\
         angular.module('app').controller('ListCtrl', ['$scope', function ListCtrl($scope) {}]);\n\
         angular.\n  module('app').\n  component('detail', {\n    controller: ['$x', function DetailController($x) {}]\n  });\n\
         angular.module('app').factory('Phone', ['$resource', function ($resource) { return 1; }]);\n\
         angular.module('app').run(function boot($rootScope) {});\n",
    );
    let (g, _) = run(tmp.path(), &[]);
    for entry in [
        "lifecycle::angularjs::controller('ListCtrl')",
        "lifecycle::angularjs::component('detail')",
        "lifecycle::angularjs::factory('Phone')",
        "lifecycle::angularjs::boot ",
    ] {
        assert!(g.contains(entry), "{entry}:\n{g}");
    }
    assert!(g.contains("DetailController"), "{g}");
}

/// The same verbs in their ordinary meanings are not registrations:
/// `arr.filter(fn)`, Angular 2+'s `Component({…})`, `runner.run(fn)`.
#[test]
fn angularjs_verbs_in_other_shapes_mint_nothing() {
    let tmp = TempDir::new().unwrap();
    write(
        tmp.path(),
        "app.js",
        "angular.module('app', []);\n\
         const xs = [1, 2].filter(x => x > 1);\n\
         function Component(o) { return o; }\n\
         Component({ providers: [{ useExisting: forwardRef(() => 1) }] });\n\
         runner.run(() => 1);\n",
    );
    let (g, _) = run(tmp.path(), &[]);
    assert!(!g.contains("angularjs::"), "{g}");
    assert!(!g.contains("handler_at_"), "no closure is minted:\n{g}");
}

#[test]
fn shape_a_php_symfony_attribute_is_captured() {
    let tmp = TempDir::new().unwrap();
    write(
        tmp.path(),
        "BlogController.php",
        "<?php\nnamespace App\\Controller;\n\
         use Symfony\\Component\\Routing\\Attribute\\Route;\n\n\
         class BlogController {\n\
         \x20   #[Route('/blog', name: 'blog_list')]\n\
         \x20   public function list() { return $this->fetch(); }\n\
         \x20   private function fetch() { return []; }\n}\n",
    );
    let (g, _) = run(tmp.path(), &[]);
    assert!(g.contains("network::symfony::Route('/blog')"), "{g}");
}

// ---------------------------------------------------------------------
// Shape B — the callable passed as a value
// ---------------------------------------------------------------------

#[test]
fn shape_b_express_named_handler_binds_to_its_route() {
    let tmp = TempDir::new().unwrap();
    write(
        tmp.path(),
        "app.js",
        "const express = require('express');\nconst app = express();\n\
         function listUsers(req, res) { res.send(render()); }\n\
         function render() { return 'ok'; }\n\
         app.get('/users', listUsers);\n",
    );
    let (g, _) = run(tmp.path(), &[]);
    assert!(g.contains("network::express::get('/users')"), "{g}");
}

#[test]
fn express_route_less_middleware_is_an_entry_only_where_express_is_imported() {
    // Issue #24: `app.use(fn)` carries no route, so only the receiver
    // (`app`, `router`, `api`) and the file's Express import vouch for it.
    let tmp = TempDir::new().unwrap();
    write(
        tmp.path(),
        "app.js",
        "const express = require('express');\nconst app = express();\n\
         const router = express.Router();\n\
         function allowMethodOverride(req, res, next) { next(); }\n\
         function auth() { return function authMiddleware(req, res, next) { next(); }; }\n\
         app.use(allowMethodOverride);\n\
         app.use(auth());\n\
         router.use(function guard(req, res, next) { next(); });\n\
         const m = new Map();\nm.get('k');\n",
    );
    write(
        tmp.path(),
        "other.js",
        "const i18n = require('i18next');\nfunction plugin() {}\n\
         const app = makeApp();\napp.use(plugin);\n",
    );
    let (g, _) = run(tmp.path(), &[]);
    assert!(g.contains("network::express::allowMethodOverride"), "{g}");
    assert!(g.contains("network::express::guard"), "{g}");
    // A factory call builds the middleware it returns: the factory is the
    // entry (shape B′, as for a routed `app.get("/x", make())`), since
    // the returned closure's calls are the factory's.
    assert!(g.contains("network::express::auth"), "{g}");
    // A file without Express: `app.use(plugin)` is i18next's.
    assert!(!g.contains("network::express::plugin"), "{g}");
}

#[test]
fn hocuspocus_extension_hooks_split_network_from_lifecycle() {
    // Issue #25: connection hooks are reached from a client; document
    // storage hooks are run by the server.
    let tmp = TempDir::new().unwrap();
    write(
        tmp.path(),
        "auth.ts",
        "import { Extension } from \"@hocuspocus/server\";\n\
         function checkToken(t: string) { return t.length > 0; }\n\
         export class AuthenticationExtension implements Extension {\n\
           async onAuthenticate(data: any) { return checkToken(data.token); }\n\
           async onStoreDocument(data: any) {}\n\
           helper() {}\n\
         }\n",
    );
    write(
        tmp.path(),
        "bold.ts",
        "import { Extension } from \"@tiptap/core\";\n\
         export class Bold implements Extension { onConnect() {} }\n",
    );
    let (g, _) = run(tmp.path(), &[]);
    assert!(
        g.contains("network::hocuspocus::AuthenticationExtension.onAuthenticate"),
        "{g}"
    );
    // Lifecycle hooks are root marks, not nodes: live with no entry node.
    assert!(!g.contains("hocuspocus-lifecycle::"), "{g}");
    let (why, _) = run(
        tmp.path(),
        &["--why-live", "AuthenticationExtension\\.onStoreDocument$"],
    );
    assert!(why.contains("FrameworkCallback"), "{why}");
    assert!(
        !g.contains("hocuspocus::AuthenticationExtension.helper"),
        "{g}"
    );
    // Another library's `Extension` is not Hocuspocus's.
    assert!(!g.contains("hocuspocus::Bold.onConnect"), "{g}");
}

#[test]
fn flask_appbuilder_expose_methods_are_network_entries() {
    // Issue #17.
    let tmp = TempDir::new().unwrap();
    write(
        tmp.path(),
        "app/views.py",
        "import flask_appbuilder\nfrom flask_appbuilder import BaseView, expose, has_access\n\
         from flask_appbuilder.actions import action\n\n\
         class Superset(BaseView):\n\
         \x20   @expose(\"/slice_json/<int:slice_id>\")\n\
         \x20   @expose(\"/slice/<int:slice_id>\")\n\
         \x20   @has_access\n\
         \x20   def slice_json(self, slice_id):\n\
         \x20       return self._load(slice_id)\n\n\
         \x20   def _load(self, slice_id):\n\
         \x20       return slice_id\n\n\
         \x20   @flask_appbuilder.expose(\"/list/\")\n\
         \x20   def list(self):\n\
         \x20       return 1\n\n\
         \x20   @action(\"muldelete\", \"Delete\", \"Really?\", \"fa-trash\")\n\
         \x20   def muldelete(self, items):\n\
         \x20       return items\n\n\
         class Other(BaseView):\n\
         \x20   @expose(\"/list/\")\n\
         \x20   def list(self):\n\
         \x20       return 2\n\n\
         def unused():\n    return 0\n",
    );
    // `expose` from elsewhere: not Flask-AppBuilder.
    write(
        tmp.path(),
        "app/plain.py",
        "from mylib import expose\n\nclass V:\n    @expose(\"/x\")\n    def x(self):\n        return 0\n",
    );
    let (g, err) = run(tmp.path(), &[]);
    assert!(err.contains("flask-appbuilder (network"), "{err}");
    let entries = |route: &str| {
        g.lines()
            .filter(|l| {
                l.contains("[\"")
                    && l.contains("::flask-appbuilder::")
                    && l.contains(route)
            })
            .count()
    };
    // Two aliases: two entry nodes on the one handler.
    assert_eq!(entries("/slice_json/"), 1, "{g}");
    assert_eq!(entries("'/slice/&lt;int"), 1, "{g}");
    assert!(g.contains("flask-appbuilder::action('muldelete')"), "{g}");
    // One path on two classes is one node with two edges: a route
    // inventory, not an installed-route list.
    assert_eq!(entries("'/list/'"), 1, "{g}");
    // Entry edges: two aliases, `/list/` on two classes, one action.
    assert_eq!(g.matches("-->|entry|").count(), 5, "{g}");
    assert!(!g.contains("flask-appbuilder::expose('/x')"), "{g}");

    let (why, _) = run(tmp.path(), &["--why-live", "Superset\\._load$"]);
    assert!(
        why.contains("flask-appbuilder") && why.contains("Superset.slice_json"),
        "{why}"
    );
    let (why, _) = run(tmp.path(), &["--why-live", "Other\\.list$"]);
    assert!(why.contains("[FrameworkCallback]"), "{why}");
    let (why, _) = run(tmp.path(), &["--why-live", "views\\.unused$"]);
    assert!(why.contains("NOT REACHED"), "{why}");
}

#[test]
fn flask_admin_expose_methods_are_network_entries() {
    let tmp = TempDir::new().unwrap();
    write(
        tmp.path(),
        "admin.py",
        "from flask_admin import BaseView, expose\nfrom flask_admin.actions import action\n\n\
         class Analytics(BaseView):\n\
         \x20   @expose(\"/\")\n\
         \x20   def index(self):\n\
         \x20       return self.render(\"a.html\")\n\n\
         \x20   @action(\"approve\", \"Approve\")\n\
         \x20   def approve(self, ids):\n\
         \x20       return ids\n",
    );
    let (g, err) = run(tmp.path(), &[]);
    assert!(err.contains("flask-admin (network, 2 entries)"), "{err}");
    assert!(g.contains("::flask-admin::expose("), "{g}");
}

#[test]
fn ktor_route_and_hook_closures_are_entries() {
    // Issue #26: the closure is the entry, not `routing`/`route` or the
    // plugin builder; helpers are reached through it.
    let tmp = TempDir::new().unwrap();
    write(
        tmp.path(),
        "App.kt",
        "package demo\n\nimport io.ktor.server.application.*\nimport io.ktor.server.routing.*\nimport io.ktor.server.response.*\n\nfun Application.module() {\n    routing {\n        get(\"/hello\") {\n            call.respondText(greet())\n        }\n        route(\"/api\") {\n            post(\"/items\") { save() }\n        }\n    }\n}\n\nval MyPlugin = createRouteScopedPlugin(\"MyPlugin\") {\n    onCallReceive { call -> convertBody() }\n    on(CallSetup) { call -> forwarded() }\n}\n\nfun greet() = \"hi\"\nfun save() {}\nfun convertBody() {}\nfun forwarded() {}\nfun unused() {}\n",
    );
    // A test client's `client.get("/hello") { … }` is a request, not a route.
    write(
        tmp.path(),
        "AppTest.kt",
        "package demo\n\nimport io.ktor.server.testing.*\nimport io.ktor.client.request.*\n\nfun testHello() = testApplication {\n    val r = client.get(\"/hello\") { header(\"X\", \"1\"); helperT() }\n}\nfun helperT() {}\n",
    );
    // No Ktor: `bus.on`, a local `get` and `forEach` are nobody's entries.
    write(
        tmp.path(),
        "other/Plain.kt",
        "package other\n\nfun setup(bus: Bus) {\n    bus.on(\"evt\") { work() }\n    get(\"/x\") { work2() }\n    listOf(1).forEach { work3() }\n}\nfun get(p: String, f: () -> Unit) = f()\nfun work() {}\nfun work2() {}\nfun work3() {}\nclass Bus { fun on(e: String, f: () -> Unit) = f() }\n",
    );
    let (g, err) = run(tmp.path(), &[]);
    assert!(err.contains("ktor (network, 4 entries)"), "{err}");
    assert!(g.contains("network::ktor::get('/hello')"), "{g}");
    assert!(g.contains("network::ktor::post('/api/items')"), "{g}");
    assert!(!g.contains("ktor::on('evt')"), "{g}");
    assert!(!g.contains("ktor::get('/x')"), "{g}");
    for (helper, via) in [
        ("greet", "handler_at_9"),
        ("convertBody", "handler_at_19"),
        ("forwarded", "handler_at_20"),
    ] {
        let (why, _) = run(tmp.path(), &["--why-live", &format!("demo\\.{helper}$")]);
        assert!(why.contains(via), "{helper}: {why}");
    }
    let (why, _) = run(tmp.path(), &["--why-live", "demo\\.unused$"]);
    assert!(why.contains("NOT REACHED"), "{why}");
    let (why, _) = run(tmp.path(), &["--why-live", "demo\\.helperT$"]);
    assert!(!why.contains("ktor"), "{why}");
}

#[test]
fn swift_nio_handler_callbacks_are_lifecycle_roots() {
    // Issue #22: a pipeline calls handlers through protocol existentials.
    let tmp = TempDir::new().unwrap();
    write(
        tmp.path(),
        "Sources/App/Glue.swift",
        "import NIOCore\n\nfinal class GlueHandler {\n    func helper() {}\n}\n\n\
         extension GlueHandler: ChannelDuplexHandler {\n    typealias InboundIn = NIOAny\n\
         \x20   func channelRead(context: ChannelHandlerContext, data: NIOAny) { helper() }\n}\n\n\
         final class Echo: ChannelInboundHandler {\n\
         \x20   func channelActive(context: ChannelHandlerContext) { greet() }\n\
         \x20   private func greet() {}\n    func unused() {}\n}\n",
    );
    // NIO's own default implementations, found by source path.
    write(
        tmp.path(),
        "Sources/NIOCore/ChannelHandler.swift",
        "public protocol ChannelHandler: AnyObject {\n    func handlerAdded(context: ChannelHandlerContext)\n}\n\n\
         extension ChannelHandler {\n    public func handlerAdded(context: ChannelHandlerContext) {}\n}\n",
    );
    // A look-alike outside NIO: no import, no NIO path.
    write(
        tmp.path(),
        "Sources/Other/Mine.swift",
        "protocol ChannelHandler { func channelRead() }\nfinal class Mine: ChannelHandler { func channelRead() {} }\n\
         extension ChannelHandler { func handlerAdded() {} }\n",
    );
    let (_, err) = run(
        tmp.path(),
        &["--dead-code", "--dead-code-confidence", "low"],
    );
    assert!(!err.contains("swift-nio (network"), "{err}");
    let (why, _) = run(tmp.path(), &["--why-live", "Echo\\.greet$"]);
    assert!(
        why.contains("Echo.channelActive [FrameworkCallback]"),
        "{why}"
    );
    let (why, _) = run(tmp.path(), &["--why-live", "GlueHandler\\.helper$"]);
    assert!(why.contains("[FrameworkCallback]"), "{why}");
    let out = tmp.path().join("d.txt");
    let mut cmd = cgg();
    cmd.args([
        "--dead-code",
        "--dead-code-confidence",
        "low",
        "--no-graph",
        "-q",
    ])
    .args(["--dead-code-report"])
    .arg(&out)
    .arg(tmp.path());
    cmd.assert().success();
    let report = std::fs::read_to_string(&out).unwrap();
    let dead: Vec<&str> = report
        .lines()
        .filter(|l| l.starts_with(".") || l.contains(": unreferenced"))
        .collect();
    let dead = dead.join("\n");
    assert!(dead.contains("Echo.unused"), "{report}");
    assert!(dead.contains("Mine.channelRead"), "{report}");
    assert!(dead.contains("Other/Mine.swift:3"), "{report}");
    assert!(!dead.contains("NIOCore/ChannelHandler.swift"), "{report}");
    assert!(!dead.contains("Echo.channelActive"), "{report}");
    assert!(!dead.contains("Echo.greet"), "{report}");
    assert!(!dead.contains("GlueHandler"), "{report}");
}

#[test]
fn http_client_calls_are_not_express_routes() {
    // R2: a client's `post("/x", body)`, a test client's `server.get`,
    // and a value under an option key are requests, not routes.
    let tmp = TempDir::new().unwrap();
    write(
        tmp.path(),
        "package.json",
        "{\"dependencies\": {\"express\": \"4\"}}\n",
    );
    write(
        tmp.path(),
        "src/server.js",
        "const express = require(\"express\");\nconst app = express();\nrequire(\"./routes\")(app);\n",
    );
    write(
        tmp.path(),
        "src/routes.js",
        "module.exports = function (app) {\n  function list(req, res) {}\n  app.get(\"/items\", list);\n};\n",
    );
    write(
        tmp.path(),
        "web/dialog.ts",
        "import { client } from \"./ApiClient\";\nfunction trim(s: string) { return s; }\n\
         export async function save(url: string, count: number) {\n\
         \x20 await client.post(\"/teams.create\", { url: trim(url) });\n\
         \x20 await client.post(\"/users.create\", { count });\n}\n",
    );
    write(
        tmp.path(),
        "test/teams.test.ts",
        "import { getTestServer } from \"./support\";\nconst server = getTestServer();\n\
         function user() {}\n\
         it(\"creates\", async () => { await server.post(\"/api/teams.create\", user); });\n",
    );
    let (g, _) = run(tmp.path(), &[]);
    assert!(g.contains("network::express::get('/items')"), "{g}");
    assert!(!g.contains("express::post('/teams.create')"), "{g}");
    assert!(!g.contains("express::post('/users.create')"), "{g}");
    assert!(!g.contains("express::post('/api/teams.create')"), "{g}");
}

#[test]
fn koa_routes_are_koa_entries_and_express_yields_in_koa_files() {
    // Issue #23: receiver-named registrars only, so supertest's
    // `request.get` is not a route; a Koa file's routes are not Express's.
    let tmp = TempDir::new().unwrap();
    write(
        tmp.path(),
        "package.json",
        "{\"dependencies\": {\"express\": \"4\", \"koa\": \"2\"}}\n",
    );
    write(
        tmp.path(),
        "api.ts",
        "import Router from \"@koa/router\";\nconst router = new Router();\n\
         function healthCheck(ctx: any) {}\n\
         router.get(\"health\", healthCheck);\n\
         router.post(\"documents.list\", async (ctx: any) => {});\n\
         export default router;\n",
    );
    write(
        tmp.path(),
        "app.ts",
        "import Koa from \"koa\";\nconst app = new Koa();\n\
         function errorHandler(ctx: any, next: any) {}\n\
         app.use(errorHandler);\n",
    );
    write(
        tmp.path(),
        "other.ts",
        "function plugin() {}\nconst app = makeApp();\napp.use(plugin);\n",
    );
    let (g, _) = run(tmp.path(), &[]);
    assert!(g.contains("network::koa::get('health')"), "{g}");
    assert!(g.contains("network::koa::post('documents.list')"), "{g}");
    assert!(g.contains("network::koa::errorHandler"), "{g}");
    assert!(!g.contains("network::express::get('health')"), "{g}");
    // No Koa import: `app.use(plugin)` is nobody's route.
    assert!(!g.contains("::plugin"), "{g}");
}

#[test]
fn shape_b_go_router_verb_matches_case_insensitively() {
    let tmp = TempDir::new().unwrap();
    write(
        tmp.path(),
        "main.go",
        "package main\n\nimport \"net/http\"\n\n\
         func handleUsers(w http.ResponseWriter, r *http.Request) { render(w) }\n\
         func render(w http.ResponseWriter) {}\n\
         func main() { http.HandleFunc(\"/users\", handleUsers) }\n",
    );
    let (g, _) = run(tmp.path(), &[]);
    assert!(g.contains("network::net-http::"), "{g}");
}

// ---------------------------------------------------------------------
// Shape C — an inline closure at the registration site
// ---------------------------------------------------------------------

#[test]
fn shape_c_anonymous_handler_still_gets_its_route_named() {
    let tmp = TempDir::new().unwrap();
    write(
        tmp.path(),
        "app.js",
        "const express = require('express');\nconst app = express();\n\
         app.post('/admin/users', (req, res) => { res.send(audit()); });\n\
         function audit() { return 'a'; }\n",
    );
    let (g, _) = run(tmp.path(), &[]);
    // The closure body was always reachable. The point of the node is
    // that `POST /admin/users` is the fact a reader wants, and
    // `handler_at_3` is not.
    assert!(g.contains("network::express::post('/admin/users')"), "{g}");
}

// 0.14.0: an MCP tool is a `tool` entry, named by what the model calls it
// (its `name`, else the function), never by its description.
#[test]
fn rmcp_tools_are_tool_entries_named_by_the_tool() {
    let tmp = TempDir::new().unwrap();
    write(
        tmp.path(),
        "src/server.rs",
        "use rmcp::{tool, tool_router};\n\
         pub struct Server;\n\
         #[tool_router]\n\
         impl Server {\n\
         \x20   #[tool(description = \"Scan the given ports\")]\n\
         \x20   fn scan_ports(&self) -> u32 { probe() }\n\
         \x20   #[tool(name = \"http_get\", description = \"Fetch a URL\")]\n\
         \x20   fn fetch(&self) -> u32 { probe() }\n\
         }\n\
         fn probe() -> u32 { 1 }\n",
    );
    let (g, err) = run(tmp.path(), &[]);
    assert!(g.contains("tool::rmcp::scan_ports"), "{g}");
    assert!(g.contains("tool::rmcp::http_get"), "{g}");
    assert!(!g.contains("Scan the given ports"), "{g}");
    assert!(!g.contains("network::rmcp"), "{g}");
    assert!(err.contains("rmcp (tool, 2 entries)"), "{err}");
    assert!(err.contains("prompt injection"), "{err}");
}

// 0.14.0 registrar capture limits: a five-argument registration
// (`server.tool(name, description, schema, annotations, handler)`), a
// registrar called through a file-level alias (`const f =
// useCopilotAction as any`), and a user rule's dotted registrar all hand
// their handler to the rule.
#[test]
fn registrar_capture_reaches_long_calls_aliases_and_dotted_user_verbs() {
    let tmp = TempDir::new().unwrap();
    write(
        tmp.path(),
        "cgg-deadcode.toml",
        "[[framework]]\nid = \"mytools\"\nlanguage = \"typescript\"\nkind = \"tool\"\n\
         detect = [\"mytools\"]\nregistrars = [\"server.tool\", \"useAction\"]\n",
    );
    write(
        tmp.path(),
        "src/server.ts",
        "import { Server, useAction } from 'mytools';\n\
         const server = new Server();\n\
         const useActionTyped = useAction as any;\n\
         server.tool('get_weather', 'Weather now', {}, { readOnly: true }, async () => probe());\n\
         useActionTyped({ name: 'open_page', handler: async () => probe() });\n\
         function probe() { return 1; }\n",
    );
    let toml = tmp.path().join("cgg-deadcode.toml");
    let (g, err) = run(tmp.path(), &["--roots", toml.to_str().unwrap()]);
    assert!(g.contains("tool::mytools::get_weather"), "{g}\n{err}");
    assert!(g.contains("tool::mytools::open_page"), "{g}\n{err}");
}

#[test]
fn shape_c_go_inline_martini_route_is_an_entry() {
    // Martini's README writes every route as an inline `func_literal`,
    // which had no node, so the rule could enumerate nothing.
    let tmp = TempDir::new().unwrap();
    write(
        tmp.path(),
        "main.go",
        "package main\n\nimport \"github.com/go-martini/martini\"\n\n\
         func main() {\n\tm := martini.Classic()\n\
         \tm.Get(\"/hello\", func() string { return greet() })\n\tm.Run()\n}\n\
         func greet() string { return \"hi\" }\n",
    );
    let (g, _) = run(tmp.path(), &[]);
    assert!(g.contains("network::martini::get('/hello')"), "{g}");
}

#[test]
fn electron_ipc_handlers_are_entries_and_other_on_calls_are_not() {
    // `ipcMain.handle` / `ipcRenderer.on` are Electron's entry points,
    // reached through a qualified receiver even when it is written
    // `window.electron.ipcRenderer`. A bare `$(x).on('click')` in the
    // same app is not IPC and must not be claimed.
    let tmp = TempDir::new().unwrap();
    write(
        tmp.path(),
        "main.js",
        "const { app, ipcMain } = require('electron');\n\
         ipcMain.handle('fonts:list', async () => listFonts());\n\
         app.on('ready', () => boot());\n\
         function listFonts() { return []; }\nfunction boot() {}\n",
    );
    write(
        tmp.path(),
        "renderer.js",
        "const { shell } = require('electron');\n\
         window.electron.ipcRenderer.on('mt::saved', () => refresh());\n\
         $('#x').on('click', () => refresh());\n\
         function refresh() {}\n",
    );
    let (g, _) = run(tmp.path(), &[]);
    assert!(g.contains("electron::handle('fonts:list')"), "{g}");
    assert!(
        g.contains("lifecycle::electron-lifecycle::on('ready')"),
        "{g}"
    );
    assert!(g.contains("electron::on('mt::saved')"), "{g}");
    assert!(!g.contains("electron::on('click')"), "{g}");
}

#[test]
fn ordinary_callbacks_do_not_mint_synthesized_handlers() {
    // The gate that keeps a test suite from minting a node per block:
    // `describe('...', () => {})` has exactly the shape of a route
    // registration and is not one.
    let tmp = TempDir::new().unwrap();
    write(
        tmp.path(),
        "spec.js",
        "describe('thing', () => { it('works', () => { check(); }); });\n\
         function check() {}\n\
         const doubled = [1,2].map(x => x * 2);\n",
    );
    let (g, _) = run(tmp.path(), &[]);
    assert!(!g.contains("handler_at_"), "{g}");
}

// ---------------------------------------------------------------------
// Shape D — a base class or interface declares the contract
// ---------------------------------------------------------------------

#[test]
fn shape_d_torch_module_marks_a_root_without_minting_a_node() {
    // §8: an entry node per bucket-D method is visually useless. The
    // payoff is in the dead-code report, not in the graph.
    let tmp = TempDir::new().unwrap();
    write(
        tmp.path(),
        "model.py",
        "import torch.nn as nn\n\nclass Encoder(nn.Module):\n\
         \x20   def forward(self, x):\n        return self._project(x)\n\n\
         \x20   def _project(self, x):\n        return x\n",
    );
    let (g, err) = run(tmp.path(), &[]);
    assert!(err.contains("torch (lifecycle"), "{err}");
    assert!(
        !g.contains("<framework-entry>") && !g.contains("&lt;framework-entry&gt;"),
        "a lifecycle base type must not mint a node:\n{g}"
    );
    assert!(err.contains("1 root-marked only"), "{err}");
}

#[test]
fn shape_d_kivy_app_build_marks_a_root_without_minting_a_node() {
    let tmp = TempDir::new().unwrap();
    write(
        tmp.path(),
        "app.py",
        "from kivy.app import App\n\nclass MakeraApp(App):\n\
         \x20   def build(self):\n        return self._root()\n\n\
         \x20   def _root(self):\n        return None\n",
    );
    let (g, err) = run(tmp.path(), &[]);
    assert!(err.contains("kivy (lifecycle"), "{err}");
    assert!(
        !g.contains("<framework-entry>") && !g.contains("&lt;framework-entry&gt;"),
        "a lifecycle base type must not mint a node:\n{g}"
    );
    assert!(err.contains("root-marked only"), "{err}");
}

#[test]
fn shape_d_quartz_ijob_does_mint_a_node_because_the_entry_has_identity() {
    let tmp = TempDir::new().unwrap();
    write(
        tmp.path(),
        "Job.cs",
        "using Quartz;\npublic class CleanupJob : IJob {\n\
         \x20 public void Execute() { Purge(); }\n\
         \x20 private void Purge() {}\n}\n",
    );
    let (g, _) = run(tmp.path(), &[]);
    assert!(g.contains("schedule::quartz::"), "{g}");
}

// ---------------------------------------------------------------------
// Shape E — a string names the target
// ---------------------------------------------------------------------

#[test]
fn shape_e_rails_string_routing_reaches_the_controller_action() {
    let tmp = TempDir::new().unwrap();
    write(
        tmp.path(),
        "config/routes.rb",
        "require 'rails'\nget 'photos', to: 'photos#index'\n",
    );
    write(
        tmp.path(),
        "app/controllers/photos_controller.rb",
        "class PhotosController < ApplicationController\n\
         \x20 def index\n    render_list\n  end\n\
         \x20 def render_list; end\nend\n",
    );
    let (g, _) = run(tmp.path(), &[]);
    // Rails handlers are named methods never referenced as callables
    // anywhere — string routing is the only link that exists.
    assert!(g.contains("network::rails::get('/photos')"), "{g}");
    assert!(g.contains("PhotosController::index"), "{g}");
}

#[test]
fn shape_e_laravel_supports_both_the_string_and_the_array_form() {
    let tmp = TempDir::new().unwrap();
    write(
        tmp.path(),
        "app/Http/Controllers/UserController.php",
        "<?php\nnamespace App\\Http\\Controllers;\n\
         use Illuminate\\Routing\\Controller;\n\n\
         class UserController extends Controller {\n\
         \x20   public function index() { return $this->render(); }\n\
         \x20   private function render() { return 'ok'; }\n}\n",
    );
    write(
        tmp.path(),
        "routes/web.php",
        "<?php\nuse Illuminate\\Support\\Facades\\Route;\n\
         use App\\Http\\Controllers\\UserController;\n\n\
         Route::get('/users', [UserController::class, 'index']);\n\
         Route::post('/legacy', 'UserController@index');\n",
    );
    let (g, _) = run(tmp.path(), &[]);
    // <= L7 string form and >= L8 array form must both land.
    assert!(g.contains("network::laravel::get('/users')"), "{g}");
    assert!(g.contains("network::laravel::post('/legacy')"), "{g}");
}

// ---------------------------------------------------------------------
// Shape F — a separate unit named by path or pragma
// ---------------------------------------------------------------------

#[test]
fn shape_f_worker_module_path_rescues_a_whole_file() {
    let tmp = TempDir::new().unwrap();
    write(
        tmp.path(),
        "queue.js",
        "const { Worker } = require('worker_threads');\n\
         function enqueue() { new Worker('./jobs/resize.js'); }\n\
         module.exports = { enqueue };\n",
    );
    write(
        tmp.path(),
        "jobs/resize.js",
        "function resize(buf) { return normalize(buf); }\n\
         function normalize(buf) { return buf; }\n",
    );
    let (g, _) = run(tmp.path(), &[]);
    assert!(
        g.contains("queue::worker-threads::Worker('./jobs/resize.js')"),
        "{g}"
    );
    // The module surface, not every callable in it: `normalize` is a
    // private helper, and pointing an entry at it would misdescribe the
    // module.
    let entry_edges = g.lines().filter(|l| l.contains("-->|entry|")).count();
    assert_eq!(entry_edges, 1, "expected one entry edge, got:\n{g}");
}

#[test]
fn shape_f_cuda_kernel_is_an_entry_despite_the_unparsable_launch() {
    // §8: `tree-sitter-cpp` reads `saxpy<<<a,b>>>(x)` as nested
    // comparisons, so the launch produces no edge at all. The qualifier
    // is the evidence instead — no grammar fight.
    let tmp = TempDir::new().unwrap();
    write(
        tmp.path(),
        "k.cpp",
        "__global__ void saxpy(int n, float a) { helper(n); }\n\
         __device__ void helper(int n) {}\n",
    );
    let (g, _) = run(tmp.path(), &[]);
    assert!(g.contains("lifecycle::cuda::saxpy"), "{g}");
}

#[test]
fn shape_f_cuda_and_hip_sources_are_parsed_and_their_kernels_enter() {
    // `.cu`/`.cuh`/`.hip` are C++ with execution-space qualifiers.
    let tmp = TempDir::new().unwrap();
    write(
        tmp.path(),
        "k.cu",
        "__global__ void saxpy(int n, float a) { helper(n); }\n\
         __device__ void helper(int n) {}\n",
    );
    write(
        tmp.path(),
        "k.cuh",
        "template <typename T> __global__ void fill(T* x) {}\n\
         template <int N> __global__ __launch_bounds__(N * 32) void bounded(float* x) {}\n",
    );
    write(
        tmp.path(),
        "k.hip",
        "#include <hip/hip_runtime.h>\n\
         __global__ void hscale(float* x) { hhelper(x); }\n\
         __device__ void hhelper(float* x) {}\n",
    );
    let (g, _) = run(tmp.path(), &[]);
    assert!(g.contains("lifecycle::cuda::saxpy"), "{g}");
    assert!(g.contains("lifecycle::cuda::fill"), "{g}");
    // `__launch_bounds__` before the return type keeps its `__global__`.
    assert!(g.contains("lifecycle::cuda::bounded"), "{g}");
    assert!(g.contains("lifecycle::hip::hscale"), "{g}");
    assert!(!g.contains("lifecycle::cuda::hscale"), "{g}");
    assert!(g.contains("helper"), "{g}");
}

#[test]
fn shape_b_sycl_kernel_lambdas_enter_and_tbb_lambdas_do_not() {
    // A SYCL kernel is the lambda handed to `parallel_for`/`single_task`;
    // TBB writes the same verb.
    let tmp = TempDir::new().unwrap();
    write(
        tmp.path(),
        "norm.cpp",
        "#include \"common.hpp\"\n\
         static void norm_f32(const float* x, sycl::nd_item<3> it) { use(it.get_local_id(2)); }\n\
         void norm_sycl(sycl::queue* q, const float* x) {\n\
           q->submit([&](sycl::handler& cgh) {\n\
             cgh.parallel_for(sycl::nd_range<3>(g, b), [=](sycl::nd_item<3> it) {\n\
               norm_f32(x, it);\n\
             });\n\
           });\n\
           q->single_task<class Init>([=]() { zero(x); });\n\
         }\n",
    );
    write(
        tmp.path(),
        "tbb.cpp",
        "#include <tbb/parallel_for.h>\n\
         void scale(float* y) { tbb::parallel_for(0, 10, [&](int i) { touch(y, i); }); }\n\
         void touch(float* y, int i) {}\n",
    );
    // A verb only a root-marking rule uses (`cpp-callbacks`' `call_once`)
    // mints nothing: the lambda's call stays `ensure`'s.
    write(
        tmp.path(),
        "once.cpp",
        "#include <mutex>\n\
         void init_tables() {}\n\
         void ensure() { static std::once_flag f; std::call_once(f, [] { init_tables(); }); }\n",
    );
    // SYCL reached only through the file's own header, under an alias;
    // a function object's `operator()` is the kernel it hands over.
    write(
        tmp.path(),
        "common.hpp",
        "#include <sycl/sycl.hpp>\nnamespace s = sycl;\n",
    );
    write(
        tmp.path(),
        "vec.cpp",
        "#include \"common.hpp\"\n\
         struct Fill { float* p; void operator()() const { p[0] = 1; } };\n\
         void vec_add(s::queue& q, float* a) {\n\
           q.submit([&](s::handler& cgh) {\n\
             cgh.parallel_for<class VecAdd>(sycl::range<1>{8}, [=](s::id<1> i) { a[i] += 1; });\n\
             cgh.single_task(Fill{a});\n\
           });\n\
         }\n",
    );
    let (g, err) = run(tmp.path(), &[]);
    assert!(g.contains("lifecycle::sycl::handler_at_5"), "{g}");
    assert!(g.contains("lifecycle::sycl::handler_at_9"), "{g}");
    assert!(g.contains("lifecycle::sycl::Fill::operator()"), "{g}");
    assert!(err.contains("sycl (lifecycle, 4 entries)"), "{err}");
    // Neither the TBB lambda nor the `call_once` one is minted (line 2
    // and line 3 of their files).
    assert!(!g.contains("handler_at_2"), "{g}");
    assert!(!g.contains("handler_at_3"), "{g}");
    assert!(g.contains("scale"), "{g}");
}

// ---------------------------------------------------------------------
// Coverage honesty — the most important test in the set
// ---------------------------------------------------------------------

#[test]
fn coverage_names_a_framework_it_cannot_enumerate() {
    // A SecEng enumerating attack surface must not read "0 entries" as
    // "no attack surface". A framework cgg sees and cannot read has to
    // be NAMED.
    let tmp = TempDir::new().unwrap();
    write(
        tmp.path(),
        "page.js",
        "import Head from 'next/head';\nexport default function Page() { return null; }\n",
    );
    let (_, err) = run(tmp.path(), &[]);
    assert!(err.contains("seen, no rules"), "{err}");
    assert!(err.contains("nextjs"), "{err}");
    assert!(err.contains("entries NOT enumerated"), "{err}");
    assert!(err.contains("PARTIAL"), "{err}");
}

#[test]
fn coverage_reports_a_recognised_framework_that_matched_nothing_as_a_gap() {
    // "flask (network, 0 entries)" reads as "this app has no routes".
    let tmp = TempDir::new().unwrap();
    write(
        tmp.path(),
        "util.py",
        "from flask import Flask\n\ndef helper():\n    return 1\n",
    );
    let (_, err) = run(tmp.path(), &[]);
    assert!(!err.contains("0 entries"), "{err}");
    assert!(err.contains("no entry point matched"), "{err}");
}

#[test]
fn coverage_discloses_languages_with_no_rules_at_all() {
    // Uses a language that genuinely has NO rule in the table. Fortran
    // used to serve here and no longer can; if this ever fails because
    // the named language gained a rule, that is the fix — pick another
    // from the "no rules" line of `--framework-coverage`, do not weaken
    // the assertion.
    let tmp = TempDir::new().unwrap();
    write(tmp.path(), "m.v", "module top(input clk);\nendmodule\n");
    write(
        tmp.path(),
        "svc.py",
        "from flask import Flask\napp = Flask(__name__)\n\
         @app.route(\"/x\")\ndef x():\n    return 1\n",
    );
    let (_, err) = run(tmp.path(), &[]);
    assert!(err.contains("no framework rules"), "{err}");
    assert!(err.contains("verilog"), "{err}");
}

#[test]
fn the_taint_caveat_rides_with_every_network_entry() {
    let tmp = TempDir::new().unwrap();
    write(
        tmp.path(),
        "svc.py",
        "from flask import Flask\napp = Flask(__name__)\n\
         @app.route(\"/x\")\ndef x():\n    return 1\n",
    );
    let (_, err) = run(tmp.path(), &[]);
    assert!(err.contains("taint"), "{err}");
    assert!(err.contains("not proof of attacker-controlled"), "{err}");
}

// ---------------------------------------------------------------------
// Gating, opt-out, and the dead-code payoff
// ---------------------------------------------------------------------

#[test]
fn an_undetected_framework_contributes_nothing() {
    // Without the import gate, every decorator named `route` in every
    // codebase becomes attack surface.
    let tmp = TempDir::new().unwrap();
    write(
        tmp.path(),
        "svc.py",
        "import os\n\n@route(\"/users\")\ndef list_users():\n    return 1\n",
    );
    let (g, _) = run(tmp.path(), &[]);
    assert!(!g.contains("framework-entry"), "{g}");
}

#[test]
fn no_entry_nodes_restores_the_previous_default_graph() {
    let tmp = TempDir::new().unwrap();
    write(
        tmp.path(),
        "svc.py",
        "from flask import Flask\napp = Flask(__name__)\n\
         @app.route(\"/users\")\ndef list_users():\n    return 1\n",
    );
    let (with, _) = run(tmp.path(), &[]);
    assert!(with.contains("framework-entry"));
    let (without, err) = run(tmp.path(), &["--no-entry-nodes"]);
    assert!(!without.contains("framework-entry"), "{without}");
    assert!(!without.contains("%% cgg: <framework-entry>"), "{without}");
    assert!(!err.contains("framework coverage"), "{err}");
}

// `--no-test-entries` drops the harness node and its one-arrow-per-case
// fan, and nothing else: a framework entry in the same tree stays, and the
// dead-code report is unchanged.
#[test]
fn no_test_entries_drops_only_the_harness_nodes() {
    let tmp = TempDir::new().unwrap();
    write(
        tmp.path(),
        "svc.py",
        "from flask import Flask\napp = Flask(__name__)\n\
         @app.route(\"/users\")\ndef list_users():\n    return 1\n",
    );
    write(
        tmp.path(),
        "lib.rs",
        "pub fn add(a: u32) -> u32 { a + 1 }\n\n\
         #[tokio::test]\nasync fn adds() { assert_eq!(add(1), 2); }\n",
    );
    let (with, _) = run(tmp.path(), &[]);
    assert!(with.contains("::test::cargo-test"), "{with}");
    let (without, _) = run(tmp.path(), &["--no-test-entries"]);
    assert!(!without.contains("::test::"), "{without}");
    assert!(without.contains("/users"), "{without}");
    // The case is not orphaned in the dead-code sense: same report
    // with the harness node and without it.
    let (_, dead_with) = run(tmp.path(), &["--dead-code"]);
    let (_, dead_without) = run(tmp.path(), &["--dead-code", "--no-test-entries"]);
    let findings = |e: &str| -> Vec<String> {
        e.lines()
            .filter(|l| l.contains("adds"))
            .map(str::to_string)
            .collect()
    };
    assert_eq!(findings(&dead_with), findings(&dead_without));
}

#[test]
fn entry_nodes_remove_the_bucket_d_dead_code_cascade() {
    // The design's §5 measurement: a framework-invoked method and its
    // private helper are both reported, in both languages. One invisible
    // entry point costs two findings.
    let tmp = TempDir::new().unwrap();
    write(
        tmp.path(),
        "model.py",
        "import torch.nn as nn\n\nclass Encoder(nn.Module):\n\
         \x20   def forward(self, x):\n        return self._project(x)\n\n\
         \x20   def _project(self, x):\n        return x\n",
    );
    write(
        tmp.path(),
        "main.go",
        "package main\n\nimport \"net/http\"\n\ntype Handler struct{}\n\n\
         func (h Handler) ServeHTTP(w http.ResponseWriter, r *http.Request) { h.render(w) }\n\
         func (h Handler) render(w http.ResponseWriter) {}\n\nfunc main() {}\n",
    );

    let out = tmp.path().join("d.mmd");
    let assert = cgg()
        .args(["--dead-code", "--dead-code-confidence", "medium", "-o"])
        .arg(&out)
        .arg(tmp.path())
        .assert()
        .success();
    let err = String::from_utf8_lossy(&assert.get_output().stderr).to_string();
    assert!(
        err.contains("0 callable(s) marked unreferenced"),
        "framework-invoked methods and their helpers must not be \
         reported:\n{err}"
    );

    // And with the mechanism off, the findings come back — which is what
    // makes the claim above meaningful rather than a tautology.
    let out2 = tmp.path().join("d2.mmd");
    let assert2 = cgg()
        .args([
            "--no-entry-nodes",
            "--dead-code",
            "--dead-code-confidence",
            "medium",
            "-o",
        ])
        .arg(&out2)
        .arg(tmp.path())
        .assert()
        .success();
    let err2 = String::from_utf8_lossy(&assert2.get_output().stderr).to_string();
    assert!(
        !err2.contains("0 callable(s) marked unreferenced"),
        "expected findings without entry nodes:\n{err2}"
    );
}

#[test]
fn a_user_rule_covers_a_framework_cgg_does_not_ship() {
    // The coverage table's gap list is only actionable if a user can act
    // on it without waiting for a release.
    let tmp = TempDir::new().unwrap();
    write(
        tmp.path(),
        "cgg-deadcode.toml",
        "[[framework]]\nid = \"myfw\"\nlanguage = \"python\"\nkind = \"network\"\n\
         detect = [\"myfw\"]\nattributes = [\"endpoint\"]\n",
    );
    write(
        tmp.path(),
        "svc.py",
        "import myfw\n\n@myfw.endpoint(\"/z\")\ndef handle():\n    return 1\n",
    );
    // No `--roots`: discovery starts from the analyzed path, so a
    // project's rules apply wherever the run was launched from.
    let (g, err) = run(tmp.path(), &[]);
    assert!(g.contains("network::myfw::endpoint('/z')"), "{g}\n{err}");
}

#[test]
fn a_misspelled_key_in_a_user_rule_is_an_error() {
    // REGRESSION: `atributes` was silently ignored, so the rule matched
    // nothing and the run looked healthy.
    let tmp = TempDir::new().unwrap();
    write(
        tmp.path(),
        "cgg-deadcode.toml",
        "[[framework]]\nid = \"myfw\"\nlanguage = \"python\"\nkind = \"network\"\n\
         detect = [\"myfw\"]\natributes = [\"endpoint\"]\n",
    );
    write(tmp.path(), "svc.py", "def handle():\n    return 1\n");
    let out = cgg().arg("--dead-code").arg(tmp.path()).assert().failure();
    let err = String::from_utf8_lossy(&out.get_output().stderr).to_string();
    assert!(err.contains("atributes"), "{err}");
}

#[test]
fn the_attack_surface_query_from_the_docs_actually_works() {
    let tmp = TempDir::new().unwrap();
    write(
        tmp.path(),
        "svc.py",
        "from flask import Flask\nimport torch.nn as nn\napp = Flask(__name__)\n\n\
         @app.route(\"/users\")\ndef list_users():\n    return _render()\n\n\
         def _render():\n    return \"ok\"\n\n\
         class Encoder(nn.Module):\n    def forward(self, x):\n        return x\n",
    );
    let out = tmp.path().join("q.mmd");
    cgg()
        .args(["--filter", "<framework-entry>::network::", "-n", "3", "-o"])
        .arg(&out)
        .arg(tmp.path())
        .assert()
        .success();
    let g = fs::read_to_string(&out).unwrap();
    assert!(
        g.contains("list_users"),
        "the handler must be selected:\n{g}"
    );
    assert!(g.contains("_render"), "and its blast radius:\n{g}");
    assert!(
        !g.contains("Encoder"),
        "lifecycle entries are not attack surface:\n{g}"
    );
}

// ---------------------------------------------------------------------
// Trust boundaries that are not frameworks at all
// ---------------------------------------------------------------------

#[test]
fn solidity_visibility_is_the_trust_boundary() {
    // Solidity has no framework to detect: `public`/`external` mean any
    // address on the chain can call the function, and that is the whole
    // attack surface of a contract.
    let tmp = TempDir::new().unwrap();
    write(
        tmp.path(),
        "Vault.sol",
        "contract Vault {\n\
         \x20   function deposit() public payable { _credit(); }\n\
         \x20   function _credit() internal { }\n\
         \x20   function drain() external { }\n\
         \x20   function peek() private view returns (uint) { return 1; }\n\
         }\n",
    );
    let (graph, err) = run(tmp.path(), &["--framework-coverage"]);
    assert!(err.contains("solidity-public"), "{err}");
    assert!(
        graph.contains("::public::solidity-public::deposit"),
        "{graph}"
    );
    assert!(
        graph.contains("::public::solidity-public::drain"),
        "{graph}"
    );
    // The whole point of reading visibility is that these are excluded
    // as *entries*. `_credit` still appears as an ordinary callable —
    // `deposit` really does call it — so the assertion has to be about
    // the entry-node prefix, not about the name appearing at all.
    assert!(
        !graph.contains("::public::solidity-public::_credit"),
        "internal is not attack surface: {graph}"
    );
    assert!(
        !graph.contains("::public::solidity-public::peek"),
        "{graph}"
    );
}

#[test]
fn rust_ffi_exports_are_entries_from_outside_the_tree() {
    let tmp = TempDir::new().unwrap();
    write(
        tmp.path(),
        "Cargo.toml",
        "[package]\nname = \"x\"\nversion = \"0.1.0\"\n",
    );
    write(
        tmp.path(),
        "src/lib.rs",
        "#[no_mangle]\npub extern \"C\" fn c_entry() -> i32 { inner() }\n\
         fn inner() -> i32 { 1 }\n",
    );
    let (graph, _) = run(tmp.path(), &["--framework-coverage"]);
    assert!(graph.contains("::ffi::ffi-export::"), "{graph}");
    assert!(graph.contains("c_entry"), "{graph}");
}

// ---------------------------------------------------------------------
// A registrar handed a *type* rather than a callable
// ---------------------------------------------------------------------

#[test]
fn django_as_view_binds_to_the_classes_http_methods() {
    // Django's dominant modern idiom. The value reference resolves to
    // `as_view`, which is not a handler and binds to nothing — the entry
    // is every method of the class the rule calls an entry point.
    let tmp = TempDir::new().unwrap();
    write(
        tmp.path(),
        "urls.py",
        "from django.urls import path\nfrom . import views\n\n\
         urlpatterns = [path('detail/', views.SiteView.as_view(), name='d')]\n",
    );
    write(
        tmp.path(),
        "views.py",
        "class SiteView:\n    def get(self, request):\n        return 1\n",
    );
    let (graph, _) = run(tmp.path(), &["--framework-coverage"]);
    assert!(
        graph.contains("::network::django::path('detail/')"),
        "{graph}"
    );
}

#[test]
fn drf_router_register_binds_the_viewsets_actions() {
    let tmp = TempDir::new().unwrap();
    write(
        tmp.path(),
        "urls.py",
        "from django.urls import path\n\
         from rest_framework.routers import DefaultRouter\nfrom . import views\n\n\
         router = DefaultRouter()\nrouter.register(r'sites', views.SiteViewSet)\n",
    );
    write(
        tmp.path(),
        "views.py",
        "class SiteViewSet:\n    def list(self, request):\n        return 1\n\
         \x20   def create(self, request):\n        return 2\n",
    );
    let (graph, _) = run(tmp.path(), &["--framework-coverage"]);
    assert!(
        graph.contains("::network::django::register('sites')"),
        "{graph}"
    );
}

// ---------------------------------------------------------------------
// Descriptor → implementation, across languages
// ---------------------------------------------------------------------

#[test]
fn a_proto_rpc_links_to_its_go_implementation() {
    // Neither file references the other: the .proto names no Go symbol,
    // and the Go file's link to the service runs through generated code
    // that is usually not committed.
    let tmp = TempDir::new().unwrap();
    write(
        tmp.path(),
        "svc.proto",
        "syntax = \"proto3\";\nservice Greeter {\n  rpc SayHello (Req) returns (Resp);\n}\n\
         message Req { string name = 1; }\nmessage Resp { string msg = 1; }\n",
    );
    write(tmp.path(), "go.mod", "module demo\ngo 1.21\n");
    write(
        tmp.path(),
        "server.go",
        "package main\n\ntype GreeterServer struct{}\n\n\
         func (s *GreeterServer) SayHello(r *Req) *Resp { return nil }\n",
    );
    let (graph, _) = run(tmp.path(), &[]);
    assert!(
        graph.contains("desc"),
        "descriptor edge must be tagged: {graph}"
    );
    assert!(graph.contains("SayHello"), "{graph}");
}

#[test]
fn a_bare_method_name_does_not_link_a_descriptor() {
    // `Get` appears in every codebase. Without the owner naming the
    // service this would manufacture an edge into unrelated code.
    let tmp = TempDir::new().unwrap();
    write(
        tmp.path(),
        "svc.proto",
        "syntax = \"proto3\";\nservice Greeter {\n  rpc Get (Req) returns (Resp);\n}\n\
         message Req { string a = 1; }\nmessage Resp { string b = 1; }\n",
    );
    write(tmp.path(), "go.mod", "module demo\ngo 1.21\n");
    write(
        tmp.path(),
        "cache.go",
        "package main\n\ntype Store struct{}\n\nfunc (s *Store) Get() int { return 1 }\n",
    );
    let (graph, _) = run(tmp.path(), &[]);
    assert!(
        !graph.contains("|desc|"),
        "no owner match, no edge: {graph}"
    );
}

// ---------------------------------------------------------------------
// AWS Lambda — six languages, and the one framework whose entry point is
// conventionally named *outside* the source tree
// ---------------------------------------------------------------------
//
// Lambda is the case the framework feature exists for. Nothing in a
// handler's own file calls it, so before these rules every Lambda
// codebase reported its entire handler module as dead. Each runtime
// names the handler differently, which is why this is six rules rather
// than one.

#[test]
fn aws_lambda_go_start_binds_the_handler_value() {
    let tmp = TempDir::new().unwrap();
    write(tmp.path(), "go.mod", "module demo\ngo 1.21\n");
    write(
        tmp.path(),
        "main.go",
        "package main\n\nimport (\n\t\"context\"\n\t\
         \"github.com/aws/aws-lambda-go/lambda\"\n)\n\n\
         func work(s string) string { return s }\n\n\
         func HandleRequest(ctx context.Context, e string) (string, error) {\n\
         \treturn work(e), nil\n}\n\n\
         func main() { lambda.Start(HandleRequest) }\n",
    );
    let (g, _) = run(tmp.path(), &[]);
    assert!(
        g.contains("aws-lambda-go::main.HandleRequest"),
        "lambda.Start's argument is the entry point:\n{g}"
    );
}

#[test]
fn aws_lambda_python_handler_convention_and_powertools_routes() {
    let tmp = TempDir::new().unwrap();
    write(
        tmp.path(),
        "app.py",
        "from aws_lambda_powertools.event_handler import APIGatewayRestResolver\n\
         app = APIGatewayRestResolver()\n\n\
         def load(uid):\n    return uid\n\n\
         @app.get(\"/users\")\ndef get_user(uid):\n    return load(uid)\n\n\
         def lambda_handler(event, context):\n    return app.resolve(event, context)\n",
    );
    let (g, _) = run(tmp.path(), &[]);
    // Shape A: the resolver route. (Mermaid HTML-escapes `<`/`>`, so the
    // fixture uses a path parameter-free route to keep the assertion
    // about the rule rather than about escaping.)
    assert!(
        g.contains("aws-lambda-powertools::get('/users')"),
        "powertools route should be an entry:\n{g}"
    );
    // The handler itself, by convention rather than by any marker.
    assert!(
        g.contains("aws-lambda::app.lambda_handler"),
        "lambda_handler is the conventional entry point:\n{g}"
    );
}

#[test]
fn a_lambda_handler_outside_a_lambda_project_is_not_an_entry() {
    // The detection gate is what makes a name convention safe. Without
    // an aws-lambda import this is just a function with a common name.
    let tmp = TempDir::new().unwrap();
    write(
        tmp.path(),
        "app.py",
        "import json\n\ndef helper(e):\n    return e\n\n\
         def lambda_handler(event, context):\n    return helper(event)\n",
    );
    let (g, _) = run(tmp.path(), &[]);
    assert!(
        !g.contains("framework-entry"),
        "no aws import, no claim:\n{g}"
    );
}

#[test]
fn aws_lambda_java_request_handler_is_a_declared_contract() {
    // The generic parameters matter: `RequestHandler<String, String>`
    // was truncated by the base-type splitter, so Java — the runtime
    // where the entry point is an actual interface — produced nothing.
    let tmp = TempDir::new().unwrap();
    write(
        tmp.path(),
        "Handler.java",
        "package com.example;\n\
         import com.amazonaws.services.lambda.runtime.Context;\n\
         import com.amazonaws.services.lambda.runtime.RequestHandler;\n\n\
         public class Handler implements RequestHandler<String, String> {\n\
         \tprivate String norm(String s) { return s.trim(); }\n\
         \tpublic String handleRequest(String in, Context ctx) { return norm(in); }\n}\n",
    );
    let (g, _) = run(tmp.path(), &[]);
    assert!(
        g.contains("aws-lambda::com.example.Handler.handleRequest"),
        "handleRequest on a RequestHandler impl is the entry:\n{g}"
    );
}

#[test]
fn aws_cdk_binds_a_handler_string_to_a_function_in_another_file() {
    // The point of the CDK rule. The handler has no AWS import of its
    // own and nothing calls it — the only thing naming it is a string
    // in the infrastructure code.
    let tmp = TempDir::new().unwrap();
    write(
        tmp.path(),
        "src/app.py",
        "def validate(e):\n    return True\n\n\
         def lambda_handler(event, context):\n    return validate(event)\n",
    );
    write(
        tmp.path(),
        "infra/stack.py",
        "from aws_cdk import Stack, aws_lambda as _lambda\n\
         from constructs import Construct\n\n\
         class ApiStack(Stack):\n\
         \tdef __init__(self, scope, cid):\n\
         \t\t_lambda.Function(self, \"Api\",\n\
         \t\t\thandler=\"app.lambda_handler\",\n\
         \t\t\tcode=_lambda.Code.from_asset(\"src\"))\n",
    );
    let (g, _) = run(tmp.path(), &[]);
    assert!(
        g.contains("aws-cdk::function('Api')"),
        "the CDK construct should mint an entry:\n{g}"
    );
    // And it must point at the real handler, not merely exist.
    assert!(
        g.contains("app.lambda_handler"),
        "the entry must bind the function the string names:\n{g}"
    );
}

#[test]
fn aws_cdk_typescript_binds_a_handler_from_an_options_object() {
    // TypeScript CDK puts the handler in an options object rather than
    // a keyword argument, and TS callables are not module-qualified —
    // so this resolves through the file-stem index instead.
    let tmp = TempDir::new().unwrap();
    write(
        tmp.path(),
        "src/orders.ts",
        "function validate(e: any) { return !!e; }\n\
         export const processOrder = async (event: any) => validate(event);\n",
    );
    write(
        tmp.path(),
        "infra/stack.ts",
        "import * as cdk from \"aws-cdk-lib\";\n\
         import * as lambda from \"aws-cdk-lib/aws-lambda\";\n\n\
         export class S extends cdk.Stack {\n\
         \tconstructor(scope: any, id: string) {\n\
         \t\tsuper(scope, id);\n\
         \t\tnew lambda.Function(this, \"Orders\", {\n\
         \t\t\thandler: \"orders.processOrder\",\n\
         \t\t\tcode: lambda.Code.fromAsset(\"src\"),\n\t\t});\n\t}\n}\n",
    );
    let (g, _) = run(tmp.path(), &[]);
    assert!(
        g.contains("aws-cdk::function('Orders')") && g.contains("processOrder"),
        "TS CDK options-object handler should bind:\n{g}"
    );
}

// ---------------------------------------------------------------------
// The other clouds
// ---------------------------------------------------------------------
//
// Same problem as Lambda — nothing in a handler's own file calls it —
// solved by each platform differently. Before 0.6.8 Google Cloud
// Functions had no rule in any language, and Azure, Cloudflare and Deno
// detected their framework while enumerating nothing from it.

#[test]
fn gcp_functions_binds_every_runtime_shape() {
    // One library across six runtimes, three registration mechanisms.
    let tmp = TempDir::new().unwrap();
    write(
        tmp.path(),
        "main.py",
        "import functions_framework\n\ndef _r(x):\n    return x\n\n\
         @functions_framework.http\ndef hello_http(request):\n    return _r(request)\n",
    );
    write(
        tmp.path(),
        "index.js",
        "const functions = require('@google-cloud/functions-framework');\n\
         function build(x) { return x; }\n\
         functions.http('helloJs', (req, res) => build(req));\n",
    );
    write(
        tmp.path(),
        "Fn.java",
        "package com.example;\nimport com.google.cloud.functions.HttpFunction;\n\
         public class Fn implements HttpFunction {\n  private String r(String s){return s;}\n\
         \x20 public void service(Object req, Object res) { r(\"ok\"); }\n}\n",
    );
    let (g, _) = run(tmp.path(), &[]);
    assert!(
        g.contains("gcp-functions::main.hello_http"),
        "python decorator:\n{g}"
    );
    assert!(
        g.contains("gcp-functions::http('helloJs')"),
        "js registrar:\n{g}"
    );
    assert!(
        g.contains("gcp-functions::com.example.Fn.service"),
        "java contract:\n{g}"
    );
}

#[test]
fn azure_functions_binds_the_attribute_and_the_options_object() {
    // The v4 JavaScript model puts the handler in an options object,
    // which argument-position scanning missed entirely.
    let tmp = TempDir::new().unwrap();
    write(
        tmp.path(),
        "Fn.cs",
        "using Microsoft.Azure.Functions.Worker;\npublic class F {\n  private string R(string s) => s;\n\
         \x20 [Function(\"HttpTrigger\")]\n  public string Run(object req) => R(\"ok\");\n}\n",
    );
    write(
        tmp.path(),
        "index.js",
        "const { app } = require('@azure/functions');\nfunction build(x){return x;}\n\
         app.http('httpExample', { handler: async (req, ctx) => build(req) });\n",
    );
    let (g, _) = run(tmp.path(), &[]);
    assert!(
        g.contains("azure-functions::Function('HttpTrigger')"),
        "C# attribute:\n{g}"
    );
    assert!(
        g.contains("azure-functions::http('httpExample')"),
        "v4 options object:\n{g}"
    );
}

#[test]
fn cloudflare_worker_module_handlers_are_entries() {
    let tmp = TempDir::new().unwrap();
    write(
        tmp.path(),
        "worker.ts",
        "import type { ExecutionContext } from '@cloudflare/workers-types';\n\
         function route(p: string) { return p; }\n\
         export default {\n  async fetch(request: Request): Promise<Response> {\n\
         \x20   return new Response(route('/'));\n  },\n\
         \x20 async scheduled(event: unknown) { route('cron'); },\n};\n",
    );
    let (g, _) = run(tmp.path(), &[]);
    assert!(
        g.contains("cloudflare-workers::fetch"),
        "module-worker fetch:\n{g}"
    );
    assert!(
        g.contains("cloudflare-workers::scheduled"),
        "cron handler:\n{g}"
    );
}

#[test]
fn firebase_python_triggers_are_entries() {
    let tmp = TempDir::new().unwrap();
    write(
        tmp.path(),
        "main.py",
        "from firebase_functions import https_fn\n\ndef _b(x):\n    return x\n\n\
         @https_fn.on_request()\ndef api(req):\n    return _b(req)\n",
    );
    let (g, _) = run(tmp.path(), &[]);
    assert!(
        g.contains("firebase-functions::main.api"),
        "decorated trigger:\n{g}"
    );
}

/// An inline handler with no route string still binds.
///
/// The registration-shape gate required a leading string literal until
/// 0.6.8, which cost three platforms outright: `Deno.serve((req) => …)`,
/// Firebase's `onRequest((req, res) => …)` and Express middleware
/// `app.use(fn)` all carry a handler and no route. The string was never
/// what made the gate safe — the caller's verb gate is, and `describe`,
/// `it`, `map` and `then` are registrar verbs in no rule. Measured on
/// the corpus, removing it added 1.4% more nodes on Ghost and cost no
/// wall clock.
#[test]
fn a_closure_with_no_route_string_still_registers() {
    let tmp = TempDir::new().unwrap();
    write(
        tmp.path(),
        "main.ts",
        "import { serveDir } from \"jsr:@std/http/file-server\";\n\
         function build(p: string) { return p; }\n\
         Deno.serve((req: Request) => new Response(build(req.url)));\n",
    );
    let (g, _) = run(tmp.path(), &[]);
    assert!(
        g.contains("deno-http::handler_at_"),
        "an inline handler is still a registration:\n{g}"
    );
}

/// Cloudflare's legacy service-worker form binds when the worker is
/// detectable at all.
#[test]
fn cloudflare_legacy_addeventlistener_binds() {
    let tmp = TempDir::new().unwrap();
    write(
        tmp.path(),
        "index.js",
        "import { WorkerEntrypoint } from 'cloudflare:workers';\n\
         async function handleRequest(request) { return new Response('hi'); }\n\
         addEventListener('fetch', event => { event.respondWith(handleRequest(event.request)); });\n",
    );
    let (g, _) = run(tmp.path(), &[]);
    assert!(
        g.contains("cloudflare-workers::addeventlistener('fetch')"),
        "the event name is the identity:\n{g}"
    );
}

// ---------------------------------------------------------------------
// Every (platform, language) pair that claims to enumerate
// ---------------------------------------------------------------------
//
// Table-driven because the matrix is the point. cgg's claim is
// *equivalency* — that a Ruby Lambda is as well served as a Python one
// — and a claim like that is only worth what its worst-covered cell is.
// Before this table 13 of 45 pairs had a test and the rest had been
// checked by hand once, which is not the same thing.
//
// Each row is the smallest source that carries the platform's real
// registration shape, plus the substring the entry node must contain.
struct CloudCase {
    name: &'static str,
    file: &'static str,
    src: &'static str,
    expect: &'static str,
}

const CLOUD_CASES: &[CloudCase] = &[
    // ---- AWS Lambda ----
    CloudCase {
        name: "aws-lambda/ruby",
        file: "handler.rb",
        src: "require 'aws-sdk-s3'\ndef norm(s)\n  s\nend\ndef lambda_handler(event:, context:)\n  norm(event)\nend\n",
        expect: "aws-lambda::lambda_handler",
    },
    CloudCase {
        name: "aws-lambda/php",
        file: "handler.php",
        src: "<?php\nuse Bref\\Event\\Handler;\nclass MyHandler implements Handler {\n  private function r($s) { return $s; }\n  public function handle($e, $c) { return $this->r($e); }\n}\n",
        expect: "aws-lambda::MyHandler::handle",
    },
    CloudCase {
        name: "aws-lambda/kotlin",
        file: "H.kt",
        src: "package com.example\nimport com.amazonaws.services.lambda.runtime.RequestHandler\nclass H : RequestHandler<String, String> {\n  private fun n(s: String) = s\n  override fun handleRequest(i: String, c: Any): String = n(i)\n}\n",
        expect: "aws-lambda::com.example.H.handleRequest",
    },
    CloudCase {
        name: "aws-lambda/scala",
        file: "H.scala",
        src: "package com.example\nimport com.amazonaws.services.lambda.runtime.RequestHandler\nclass H extends RequestHandler[String, String] {\n  private def n(s: String): String = s\n  def handleRequest(i: String, c: Any): String = n(i)\n}\n",
        expect: "aws-lambda::",
    },
    CloudCase {
        name: "aws-lambda/groovy",
        file: "H.groovy",
        src: "package com.example\nimport com.amazonaws.services.lambda.runtime.RequestHandler\nclass H implements RequestHandler<String, String> {\n  private String n(String s) { s }\n  String handleRequest(String i, Object c) { n(i) }\n}\n",
        expect: "aws-lambda::",
    },
    CloudCase {
        name: "aws-lambda/swift",
        file: "H.swift",
        src: "import AWSLambdaRuntime\nstruct H: LambdaHandler {\n  func r(_ s: String) -> String { return s }\n  func handle(_ e: String, context: LambdaContext) async throws -> String { return r(e) }\n}\n",
        expect: "aws-lambda::",
    },
    CloudCase {
        name: "aws-lambda/cpp",
        file: "main.cpp",
        src: "#include <aws/lambda-runtime/runtime.h>\nusing namespace aws::lambda_runtime;\ninvocation_response r(invocation_request const& q);\ninvocation_response my_handler(invocation_request const& q) { return r(q); }\nint main() { run_handler(my_handler); return 0; }\n",
        expect: "aws-lambda::my_handler",
    },
    CloudCase {
        name: "aws-lambda/javascript",
        file: "index.js",
        src: "const { Logger } = require('@aws-lambda-powertools/logger');\nfunction v(e) { return !!e; }\nexports.handler = async (event) => v(event);\n",
        expect: "aws-lambda::handler",
    },
    CloudCase {
        name: "aws-lambda/csharp",
        file: "F.cs",
        src: "using Amazon.Lambda.Core;\npublic class F {\n  private string R(string s) => s;\n  public string FunctionHandler(string i, ILambdaContext c) => R(i);\n}\n",
        expect: "aws-lambda::F.FunctionHandler",
    },
    CloudCase {
        name: "lambda-runtime/rust",
        file: "main.rs",
        src: "use lambda_runtime::{service_fn, LambdaEvent, Error};\nfn p(v: &str) -> usize { v.len() }\nasync fn handler(e: LambdaEvent<String>) -> Result<usize, Error> { Ok(p(\"x\")) }\n#[tokio::main]\nasync fn main() -> Result<(), Error> { lambda_runtime::run(service_fn(handler)).await }\n",
        expect: "lambda-runtime::",
    },
    // ---- Google Cloud Functions ----
    CloudCase {
        name: "gcp-functions/ruby",
        file: "app.rb",
        src: "require \"functions_framework\"\ndef b(x)\n  x\nend\nFunctionsFramework.http \"hello\" do |request|\n  b(request)\nend\n",
        expect: "gcp-functions::http('hello')",
    },
    CloudCase {
        name: "gcp-functions/php",
        file: "index.php",
        src: "<?php\nuse Google\\CloudFunctions\\FunctionsFramework;\nfunction b($x) { return $x; }\nfunction helloHttp($r) { return b($r); }\nFunctionsFramework::http('helloHttp', 'helloHttp');\n",
        expect: "gcp-functions::",
    },
    CloudCase {
        name: "gcp-functions/go",
        file: "fn.go",
        src: "package fn\nimport \"github.com/GoogleCloudPlatform/functions-framework-go/functions\"\nfunc render() {}\nfunc HelloHTTP() { render() }\nfunc init() { functions.HTTP(\"HelloHTTP\", HelloHTTP) }\n",
        expect: "gcp-functions::http('HelloHTTP')",
    },
    CloudCase {
        name: "gcp-functions/csharp",
        file: "F.cs",
        src: "using Google.Cloud.Functions.Framework;\npublic class F : IHttpFunction {\n  private string R() => \"x\";\n  public System.Threading.Tasks.Task HandleAsync(object ctx) { R(); return null; }\n}\n",
        expect: "gcp-functions::F.HandleAsync",
    },
    // ---- Azure Functions ----
    CloudCase {
        name: "azure-functions/java",
        file: "F.java",
        src: "package com.example;\nimport com.microsoft.azure.functions.annotation.FunctionName;\npublic class F {\n  private String r(String s) { return s; }\n  @FunctionName(\"HttpExample\")\n  public String run(String req) { return r(req); }\n}\n",
        expect: "azure-functions::FunctionName('HttpExample')",
    },
    CloudCase {
        name: "azure-functions/python",
        file: "function_app.py",
        src: "import azure.functions as func\napp = func.FunctionApp()\ndef _l(n):\n    return n\n@app.route(route=\"items\")\ndef get_items(req):\n    return _l(req)\n",
        expect: "azure-functions::route('items')",
    },
    CloudCase {
        name: "azure-functions/typescript",
        file: "index.ts",
        src: "import { app } from '@azure/functions';\nfunction b(x: unknown) { return x; }\napp.http('httpExample', { handler: async (req: unknown) => b(req) });\n",
        expect: "azure-functions::http('httpExample')",
    },
    CloudCase {
        name: "azure-functions/fsharp",
        file: "Fn.fs",
        src: "module Fn\nopen Microsoft.Azure.Functions.Worker\nlet render (s: string) = s\n[<Function(\"HttpTrigger\")>]\nlet run (req: string) = render req\n",
        expect: "azure-functions::Function('HttpTrigger')",
    },
    // ---- Firebase ----
    CloudCase {
        name: "firebase-functions/javascript",
        file: "index.js",
        src: "const functions = require('firebase-functions');\nfunction b(x) { return x; }\nfunction apiHandler(req, res) { res.send(b(req)); }\nexports.api = functions.https.onRequest(apiHandler);\n",
        expect: "firebase-functions::",
    },
    // ---- Cloudflare ----
    CloudCase {
        name: "cloudflare-workers/rust",
        file: "lib.rs",
        src: "use worker::*;\nfn build(p: &str) -> String { p.to_string() }\n#[event(fetch)]\nasync fn main(req: Request) -> Result<Response> { Response::ok(build(\"/\")) }\n",
        expect: "cloudflare-workers::",
    },
    // ---- Deno ----
    CloudCase {
        name: "deno-http/javascript",
        file: "main.js",
        src: "import { serveDir } from \"jsr:@std/http/file-server\";\nfunction b(p) { return p; }\nfunction handler(req) { return b(req.url); }\nDeno.serve(handler);\n",
        expect: "deno-http::handler",
    },
    // The JVM clones and the TypeScript variants: same contract as
    // their Java/JavaScript siblings, different language id.
    CloudCase {
        name: "azure-functions/kotlin",
        file: "F.kt",
        src: "package com.example\nimport com.microsoft.azure.functions.annotation.FunctionName\nclass F {\n  private fun r(s: String) = s\n  @FunctionName(\"HttpExample\")\n  fun run(req: String): String = r(req)\n}\n",
        expect: "azure-functions::",
    },
    CloudCase {
        name: "azure-functions/scala",
        file: "F.scala",
        src: "package com.example\nimport com.microsoft.azure.functions.annotation.FunctionName\nclass F {\n  private def r(s: String): String = s\n  @FunctionName(\"HttpExample\")\n  def run(req: String): String = r(req)\n}\n",
        expect: "azure-functions::",
    },
    CloudCase {
        name: "azure-functions/groovy",
        file: "F.groovy",
        src: "package com.example\nimport com.microsoft.azure.functions.annotation.FunctionName\nclass F {\n  private String r(String s) { s }\n  @FunctionName(\"HttpExample\")\n  String run(String req) { r(req) }\n}\n",
        expect: "azure-functions::",
    },
    CloudCase {
        name: "gcp-functions/kotlin",
        file: "F.kt",
        src: "package com.example\nimport com.google.cloud.functions.HttpFunction\nclass F : HttpFunction {\n  private fun r(s: String) = s\n  override fun service(req: Any, res: Any) { r(\"ok\") }\n}\n",
        expect: "gcp-functions::",
    },
    CloudCase {
        name: "gcp-functions/scala",
        file: "F.scala",
        src: "package com.example\nimport com.google.cloud.functions.HttpFunction\nclass F extends HttpFunction {\n  private def r(s: String): String = s\n  def service(req: Any, res: Any): Unit = { r(\"ok\") }\n}\n",
        expect: "gcp-functions::",
    },
    CloudCase {
        name: "gcp-functions/groovy",
        file: "F.groovy",
        src: "package com.example\nimport com.google.cloud.functions.HttpFunction\nclass F implements HttpFunction {\n  private String r(String s) { s }\n  void service(Object req, Object res) { r(\"ok\") }\n}\n",
        expect: "gcp-functions::",
    },
    CloudCase {
        name: "gcp-functions/typescript",
        file: "index.ts",
        src: "import * as functions from '@google-cloud/functions-framework';\nfunction build(x: unknown) { return x; }\nfunctions.http('helloTs', (req: unknown, res: unknown) => build(req));\n",
        expect: "gcp-functions::http('helloTs')",
    },
    CloudCase {
        name: "aws-lambda/typescript",
        file: "handler.ts",
        src: "import { APIGatewayProxyHandler } from 'aws-lambda';\nfunction v(e: unknown) { return !!e; }\nexport const handler: APIGatewayProxyHandler = async (event) => { v(event); return { statusCode: 200, body: '' }; };\n",
        expect: "aws-lambda::handler",
    },
    CloudCase {
        name: "firebase-functions/typescript",
        file: "index.ts",
        src: "import * as functions from 'firebase-functions';\nfunction b(x: unknown) { return x; }\nfunction apiHandler(req: unknown, res: any) { res.send(b(req)); }\nexport const api = functions.https.onRequest(apiHandler);\n",
        expect: "firebase-functions::",
    },
];

#[test]
fn every_cloud_platform_and_language_pair_enumerates() {
    let mut failures: Vec<String> = Vec::new();
    for case in CLOUD_CASES {
        let tmp = TempDir::new().unwrap();
        write(tmp.path(), case.file, case.src);
        let (g, _) = run(tmp.path(), &[]);
        if !g.contains(case.expect) {
            failures.push(format!(
                "{}: expected an entry containing {:?}\n{}",
                case.name, case.expect, g
            ));
        }
    }
    assert!(
        failures.is_empty(),
        "{} of {} cloud pairs did not enumerate:\n\n{}",
        failures.len(),
        CLOUD_CASES.len(),
        failures.join("\n---\n")
    );
}

// ---------------------------------------------------------------------
// Engine and extraction (0.14.0, packet A2)
// ---------------------------------------------------------------------

#[test]
fn an_attribute_over_512_bytes_still_marks_its_entry() {
    // REGRESSION: attribute text over 512 bytes was dropped whole, so a
    // Spring AI `@Tool` with a long description lost its marker and read
    // dead at `high` with a rule naming it.
    let tmp = TempDir::new().unwrap();
    let prose = "Return the weather. ".repeat(40);
    write(
        tmp.path(),
        "src/Tools.java",
        &format!(
            "import org.springframework.ai.tool.annotation.Tool;\n\
             public class Tools {{\n\
             \x20   @Tool(description = \"short one\")\n\
             \x20   String shortTool(String c) {{ return c; }}\n\
             \x20   @Tool(description = \"{prose}\")\n\
             \x20   String longTool(String c) {{ return c; }}\n}}\n"
        ),
    );
    write(
        tmp.path(),
        "rules.toml",
        "[[framework]]\nid = \"t-spring-ai\"\nlanguage = \"java\"\nkind = \"network\"\n\
         detect = [\"org.springframework.ai\"]\nattributes = [\"Tool\"]\nnode = true\n",
    );
    let rules = tmp.path().join("rules.toml");
    let (g, _) = run(tmp.path(), &["--roots", rules.to_str().unwrap()]);
    assert_eq!(
        g.matches("network::t-spring-ai::").count(),
        2,
        "both tools are entries:\n{g}"
    );
}

/// One `[[framework]]` row naming a base type and its entry methods.
fn base_rule(id: &str, lang: &str, detect: &str, base: &str, methods: &str) -> String {
    format!(
        "[[framework]]\nid = \"{id}\"\nlanguage = \"{lang}\"\nkind = \"network\"\n\
         detect = [\"{detect}\"]\nbase_types = [\"{base}\"]\nmethods = [\"{methods}\"]\n\
         node = true\n\n"
    )
}

#[test]
fn base_types_the_plugins_used_to_lose_reach_their_rules() {
    // REGRESSION, one case per language:
    // - TypeScript: an object type argument made `Agent<Env, {…}>` no
    //   type name;
    // - C#: a primary constructor's base arguments did the same;
    // - Ruby: a bodiless intermediate class carried no base, so the
    //   chain `WeatherTool < ApplicationTool < RubyLLM::Tool` ended;
    // - PHP: a base written through a `use … as` alias never matched a
    //   rule naming the class's full name.
    let tmp = TempDir::new().unwrap();
    write(
        tmp.path(),
        "a.ts",
        "import { Agent } from \"agents\";\n\
         export class MyAgent extends Agent<Env, { n: number; f: () => void }> {\n\
         \x20 onRequest(r: Request) { return r; }\n}\n",
    );
    write(
        tmp.path(),
        "X.cs",
        "using Microsoft.Agents.AI.Workflows;\nnamespace N {\n\
         \x20 class X(string s) : Executor<Msg>(\"id\") {\n\
         \x20   public void HandleAsync(Msg m) { }\n  }\n}\n",
    );
    write(
        tmp.path(),
        "tools.rb",
        "require \"ruby_llm\"\nclass ApplicationTool < RubyLLM::Tool\nend\n\
         class WeatherTool < ApplicationTool\n  def execute(city:)\n    city\n  end\nend\n",
    );
    write(
        tmp.path(),
        "Tool.php",
        "<?php\nnamespace App;\nuse NeuronAI\\Tools\\Tool as BaseTool;\n\
         class Weather extends BaseTool {\n  public function __invoke($city) { return $city; }\n}\n",
    );
    let rules = [
        base_rule("t-agents", "typescript", "agents", "Agent", "onRequest"),
        base_rule(
            "t-maf",
            "csharp",
            "Microsoft.Agents.AI",
            "Executor",
            "HandleAsync",
        ),
        base_rule("t-rubyllm", "ruby", "ruby_llm", "RubyLLM::Tool", "execute"),
        base_rule(
            "t-neuron",
            "php",
            "NeuronAI",
            "NeuronAI\\\\Tools\\\\Tool",
            "__invoke",
        ),
    ]
    .concat();
    write(tmp.path(), "rules.toml", &rules);
    let path = tmp.path().join("rules.toml");
    let (g, _) = run(tmp.path(), &["--roots", path.to_str().unwrap()]);
    for id in ["t-agents", "t-maf", "t-rubyllm", "t-neuron"] {
        assert!(
            g.contains(&format!("network::{id}")),
            "{id} has an entry:\n{g}"
        );
    }
}

#[test]
fn a_keyword_slot_registrar_takes_only_that_slot() {
    // `create_react_agent(m, tools=[t], prompt=p)`: a plain registrar
    // made `my_prompt` a tool; `create_react_agent:tools` takes only what
    // is passed under `tools`, and a second row can give `prompt` its own
    // kind.
    let tmp = TempDir::new().unwrap();
    write(
        tmp.path(),
        "app.py",
        "from langgraph.prebuilt import create_react_agent\n\n\
         def search(q):\n    return q\n\n\
         def my_prompt(state):\n    return \"be nice\"\n\n\
         def build():\n    return create_react_agent(\"m\", tools=[search], prompt=my_prompt)\n",
    );
    write(
        tmp.path(),
        "rules.toml",
        "[[framework]]\nid = \"t-lg\"\nlanguage = \"python\"\nkind = \"network\"\n\
         detect = [\"langgraph\"]\nregistrars = [\"create_react_agent:tools\"]\nnode = true\n\n\
         [[framework]]\nid = \"t-lg-hooks\"\nlanguage = \"python\"\nkind = \"lifecycle\"\n\
         detect = [\"langgraph\"]\nregistrars = [\"create_react_agent:prompt\"]\nnode = true\n",
    );
    let rules = tmp.path().join("rules.toml");
    let out = tmp.path().join("g.json");
    cgg()
        .args(["-t", "json", "-o"])
        .arg(&out)
        .args(["--roots", rules.to_str().unwrap()])
        .arg(tmp.path())
        .assert()
        .success();
    let g: serde_json::Value =
        serde_json::from_str(&fs::read_to_string(&out).unwrap()).unwrap();
    let names: std::collections::HashMap<String, String> = g["callables"]
        .as_object()
        .unwrap()
        .iter()
        .map(|(id, c)| {
            (
                id.clone(),
                c["qualified_name"].as_str().unwrap_or("").to_string(),
            )
        })
        .collect();
    let mut entries: Vec<(String, String)> = g["edges"]
        .as_array()
        .unwrap()
        .iter()
        // Only the two rules under test: the built-in `langgraph-python`
        // rows enter these functions too.
        .filter(|e| names[e["src"].as_str().unwrap()].contains("::t-lg"))
        .map(|e| {
            let from = &names[e["src"].as_str().unwrap()];
            let kind = if from.contains("::network::") {
                "network"
            } else {
                "lifecycle"
            };
            (kind.to_string(), names[e["dst"].as_str().unwrap()].clone())
        })
        .collect();
    entries.sort();
    assert_eq!(
        entries,
        vec![
            ("lifecycle".to_string(), "app.my_prompt".to_string()),
            ("network".to_string(), "app.search".to_string()),
        ],
        "{g:#}"
    );
}

#[test]
fn options_object_handlers_are_inline_handlers() {
    // Method shorthand (plain, async, generator), a handler behind one
    // wrapping call, and handlers one level down (a nested object, an
    // array of objects, a shorthand property naming a function) were no
    // handlers, and shorthand read dead with a rule naming `tool`.
    let tmp = TempDir::new().unwrap();
    write(
        tmp.path(),
        "agent.ts",
        "import { tool } from \"ai\";\n\
         function a() { return 1; }\nfunction b() { return 2; }\nfunction c() { return 3; }\n\
         function d() { return 4; }\nfunction e() { return 5; }\nfunction onStart() { return 6; }\n\
         function wrap(f: any) { return f; }\n\
         export const t1 = tool({ description: \"x\", async execute() { return a(); } });\n\
         export const t2 = tool({ async *execute() { yield b(); } });\n\
         export const t3 = tool({ execute: wrap(async () => c()) });\n\
         export const t4 = tool({ lifecycle: { onEnd: () => d() } });\n\
         export const t5 = tool({ functions: [{ func: () => e() }] });\n\
         export const t6 = tool({ lifecycle: { onStart } });\n",
    );
    write(
        tmp.path(),
        "rules.toml",
        "[[framework]]\nid = \"t-ai\"\nlanguage = \"typescript\"\nkind = \"network\"\n\
         detect = [\"ai\"]\nregistrars = [\"tool\"]\nnode = true\n",
    );
    let rules = tmp.path().join("rules.toml");
    let (g, _) = run(tmp.path(), &["--roots", rules.to_str().unwrap()]);
    assert_eq!(
        g.matches("network::t-ai::").count(),
        6,
        "one entry per handler:\n{g}"
    );
    let report = tmp.path().join("dead.json");
    cgg()
        .arg(tmp.path())
        .args(["--roots", rules.to_str().unwrap()])
        .args(["--dead-code", "--dead-code-confidence", "low"])
        .args(["--dead-code-format", "json", "--dead-code-report"])
        .arg(&report)
        .assert()
        .success();
    let v: serde_json::Value =
        serde_json::from_str(&fs::read_to_string(&report).unwrap()).unwrap();
    let dead: Vec<&str> = v["findings"]
        .as_array()
        .unwrap()
        .iter()
        .map(|f| f["qualified_name"].as_str().unwrap())
        .collect();
    assert!(
        dead.is_empty(),
        "every handler and its callees are live: {dead:?}"
    );
}

/// Dead-code findings (qualified names) of a run over `dir`.
fn dead_findings(dir: &Path, extra: &[&str]) -> Vec<String> {
    let report = dir.join("dead.json");
    cgg()
        .arg(dir)
        .args(["--dead-code", "--dead-code-confidence", "low"])
        .args(["--dead-code-format", "json", "--dead-code-report"])
        .arg(&report)
        .args(extra)
        .assert()
        .success();
    let v: serde_json::Value =
        serde_json::from_str(&fs::read_to_string(&report).unwrap()).unwrap();
    v["findings"]
        .as_array()
        .unwrap()
        .iter()
        .map(|f| f["qualified_name"].as_str().unwrap().to_string())
        .collect()
}

#[test]
fn a_minted_closure_no_rule_claims_keeps_its_callees_live() {
    // REGRESSION: an inline closure handed to a registrar verb is minted
    // as `handler_at_<line>` whether or not a rule claims it. Unclaimed,
    // nothing reached it, and its callees read dead: written inline they
    // belonged to the enclosing function (or the top level). One case
    // per language that mints them.
    let tmp = TempDir::new().unwrap();
    let d = tmp.path();
    write(
        d,
        "a.js",
        "function helperJs() { return 1; }\nexport function setup(bus) {\n\
         \x20 bus.get(\"/y\", () => helperJs());\n}\nsetup({});\n\
         app.post(\"/z\", () => helperJs2());\nfunction helperJs2() { return 2; }\n",
    );
    write(
        d,
        "main.go",
        "package main\n\nfunc renderGo() string { return \"x\" }\n\n\
         func setup(m *Mux) {\n\tm.Get(\"/\", func() string {\n\t\treturn renderGo()\n\t})\n}\n\n\
         func main() { setup(nil) }\n",
    );
    write(
        d,
        "app.rb",
        "def helper_rb\n  1\nend\n\ndef boot_rb\n  2\nend\n\nboot_rb()\n\n\
         get \"/x\" do\n  helper_rb\nend\n",
    );
    write(
        d,
        "main.swift",
        "func greetSw(_ n: String) -> String { n }\nfunc bootSw() {}\nbootSw()\n\
         Lambda.run { (c, n: String, cb) in\n  greetSw(n)\n}\n",
    );
    write(
        d,
        "app.clj",
        "(ns app)\n(defn home-page [] \"hi\")\n(defn routes [] (GET \"/\" [] (home-page)))\n(routes)\n",
    );
    write(
        d,
        "router.ex",
        "defmodule MyApp.Router do\n  def helper_ex, do: :ok\n  def boot_ex, do: :ok\n\n\
         \x20 boot_ex()\n\n  get \"/health\" do\n    helper_ex()\n  end\nend\n",
    );
    let dead = dead_findings(d, &[]);
    assert!(dead.is_empty(), "every helper is live: {dead:?}");
}

#[test]
fn a_minted_closure_sees_the_enclosing_functions_parameter_types() {
    // REGRESSION: a minted closure was its own scope for type
    // propagation, so the enclosing function's typed parameter `files`
    // was unknown inside it and the call bound by name at `medium`.
    let tmp = TempDir::new().unwrap();
    write(
        tmp.path(),
        "main.go",
        "package main\n\ntype Files struct{}\n\nfunc (f *Files) CreateVersion() {}\n\n\
         type Other struct{}\n\nfunc (o *Other) CreateVersion() {}\n\n\
         func setup(m *Mux, files *Files) {\n\tm.Get(\"/\", func() string {\n\
         \t\tfiles.CreateVersion()\n\t\treturn \"\"\n\t})\n}\n",
    );
    write(
        tmp.path(),
        "a.ts",
        "class Files { createVersion() {} }\nclass Other { createVersion() {} }\n\
         export function setup(app, files: Files) {\n  app.get(\"/\", () => { files.createVersion(); });\n}\n",
    );
    let out = tmp.path().join("g.json");
    cgg()
        .args(["-t", "json", "-o"])
        .arg(&out)
        .arg(tmp.path())
        .assert()
        .success();
    let g: serde_json::Value =
        serde_json::from_str(&fs::read_to_string(&out).unwrap()).unwrap();
    let qn = |id: &serde_json::Value| {
        g["callables"][id.as_str().unwrap()]["qualified_name"]
            .as_str()
            .unwrap()
            .to_string()
    };
    let mut got: Vec<(String, String)> = g["edges"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|e| qn(&e["src"]).contains("handler_at_"))
        .map(|e| (qn(&e["dst"]), e["confidence"].as_str().unwrap().to_string()))
        .collect();
    got.sort();
    assert_eq!(
        got,
        vec![
            ("Files.createVersion".to_string(), "high".to_string()),
            ("main.Files.CreateVersion".to_string(), "high".to_string()),
        ]
    );
}

// ---------------------------------------------------------------------
// 0.14.0 rows: Elixir, Erlang, Haskell, OCaml and Solidity
// ---------------------------------------------------------------------
//
// One case per new rule: the smallest source carrying the framework's
// real shape, and the coverage line it must produce. A count, not a
// substring of the graph: `node: false` rules mint no node to look for.
struct RowCase {
    name: &'static str,
    files: &'static [(&'static str, &'static str)],
    expect: &'static str,
}

const ROW_CASES: &[RowCase] = &[
    RowCase {
        name: "oban",
        files: &[(
            "lib/w.ex",
            "defmodule MyApp.W do\n  use Oban.Worker\n  def perform(_job), do: helper()\n  def backoff(_a), do: 5\n  defp helper, do: :ok\nend\n",
        )],
        expect: "oban (queue, 2 entries)",
    },
    RowCase {
        name: "ecto-migration",
        files: &[(
            "priv/repo/migrations/20200101_add.exs",
            "defmodule MyApp.Repo.Migrations.Add do\n  use Ecto.Migration\n  def up do\n    create table(:x)\n  end\n  def down do\n    drop table(:x)\n  end\nend\n",
        )],
        expect: "ecto-migration (lifecycle, 2 entries)",
    },
    RowCase {
        name: "ecto-type",
        files: &[(
            "lib/t.ex",
            "defmodule MyApp.T do\n  use Ecto.Type\n  def type, do: :string\n  def cast(x), do: {:ok, x}\n  def load(x), do: {:ok, x}\n  def dump(x), do: {:ok, x}\nend\n",
        )],
        expect: "ecto-type (lifecycle, 4 entries)",
    },
    RowCase {
        name: "broadway",
        files: &[(
            "lib/p.ex",
            "defmodule MyApp.P do\n  use Broadway\n  def handle_message(_p, m, _c), do: m\n  def handle_batch(_b, ms, _i, _c), do: ms\nend\n",
        )],
        expect: "broadway (queue, 2 entries)",
    },
    RowCase {
        name: "genstage",
        files: &[(
            "lib/s.ex",
            "defmodule MyApp.S do\n  use GenStage\n  def handle_demand(d, s), do: {:noreply, [d], s}\n  def handle_events(e, _f, s), do: {:noreply, e, s}\nend\n",
        )],
        expect: "genstage (lifecycle, 2 entries)",
    },
    RowCase {
        name: "plug/handle_errors",
        files: &[(
            "lib/r.ex",
            "defmodule MyApp.Router do\n  use Plug.ErrorHandler\n  def handle_errors(conn, _e), do: conn\nend\n",
        )],
        expect: "plug (network, 1 entry)",
    },
    RowCase {
        name: "rebar3-provider",
        files: &[(
            "src/p.erl",
            "-module(p).\n-behaviour(provider).\n-export([init/1, do/1, format_error/1]).\ninit(S) -> {ok, S}.\ndo(S) -> {ok, S}.\nformat_error(R) -> R.\n",
        )],
        expect: "rebar3-provider (cli, 2 entries)",
    },
    RowCase {
        name: "quickcheck",
        files: &[(
            "src/A.hs",
            "module A where\nimport Test.QuickCheck\nprop_rev xs = reverse (reverse xs) == (xs :: [Int])\nhelper = 1\nrunTests = $quickCheckAll\n",
        )],
        expect: "quickcheck (test, 1 entry)",
    },
    RowCase {
        name: "hedgehog",
        files: &[(
            "test/B.hs",
            "module B where\nimport Hedgehog\nprop_x = property success\nhprop_y = property success\ntests = checkParallel $$(discover)\n",
        )],
        expect: "hedgehog (test, 2 entries)",
    },
    RowCase {
        name: "ihp",
        files: &[
            (
                "Web/Controller/Posts.hs",
                "module Web.Controller.Posts where\nimport IHP.ControllerPrelude\ninstance Controller PostsController where\n    beforeAction = ensureIsUser\n    action PostsAction = render IndexView\nhelperUnused x = x\n",
            ),
            (
                "Web/View/Posts/Index.hs",
                "module Web.View.Posts.Index where\nimport IHP.ViewPrelude\ninstance View IndexView where\n    html IndexView = [hsx|<h1>Posts</h1>|]\n",
            ),
        ],
        expect: "ihp (network, 3 entries)",
    },
    RowCase {
        name: "yesod",
        files: &[(
            "src/Main.hs",
            "module Main where\nimport Yesod\ngetHomeR = defaultLayout mempty\npostUserR = undefined\nhandleStaticR = undefined\nsdistR = 1\ngetter = 2\nmain = warp 3000 App\n",
        )],
        expect: "yesod (network, 3 entries)",
    },
    RowCase {
        name: "mirage",
        files: &[
            (
                "config.ml",
                "open Mirage\nlet main = main \"Unikernel.Main\" (stackv4v6 @-> job)\nlet () = register \"hello\" [ main $ generic_stackv4v6 default_network ]\n",
            ),
            (
                "unikernel.ml",
                "module Main (S : Tcpip.Stack.V4V6) = struct\n  let helper x = x + 1\n  let start s = ignore (helper 1); ignore s; Lwt.return_unit\nend\n",
            ),
        ],
        expect: "mirage (lifecycle, 1 entry)",
    },
    RowCase {
        name: "chainlink",
        files: &[(
            "C.sol",
            "import {CCIPReceiver} from \"@chainlink/contracts-ccip/src/v0.8/ccip/applications/CCIPReceiver.sol\";\n\
             contract C is CCIPReceiver {\n  function _ccipReceive(bytes memory m) internal override { _apply(m); }\n  function _apply(bytes memory m) internal {}\n}\n",
        )],
        expect: "chainlink (network, 1 entry)",
    },
];

#[test]
fn every_new_functional_and_contract_row_enumerates() {
    let mut failures: Vec<String> = Vec::new();
    for case in ROW_CASES {
        let tmp = TempDir::new().unwrap();
        for (file, src) in case.files {
            write(tmp.path(), file, src);
        }
        let (_, err) = run(tmp.path(), &["--framework-coverage"]);
        if !err.contains(case.expect) {
            failures.push(format!(
                "{}: expected {:?}\n{}",
                case.name, case.expect, err
            ));
        }
    }
    assert!(
        failures.is_empty(),
        "{} of {} rows did not enumerate:\n\n{}",
        failures.len(),
        ROW_CASES.len(),
        failures.join("\n---\n")
    );
}

/// Run `--dead-code` at medium confidence and return the reported
/// unreferenced count line.
fn dead_count(dir: &Path) -> String {
    let out = dir.join("d.mmd");
    let assert = cgg()
        .args(["--dead-code", "--dead-code-confidence", "medium", "-o"])
        .arg(&out)
        .arg(dir)
        .assert()
        .success();
    String::from_utf8_lossy(&assert.get_output().stderr).to_string()
}

/// BACKLOG P1: a Solidity base's call to its `virtual` hook runs the
/// most-derived override, so the override and what it calls are live.
#[test]
fn a_solidity_override_of_an_in_tree_virtual_hook_is_live() {
    let tmp = TempDir::new().unwrap();
    write(
        tmp.path(),
        "Base.sol",
        "pragma solidity ^0.8.20;\n\
         abstract contract Base {\n  function run() external { _hook(); }\n  function _hook() internal virtual {}\n}\n\
         contract Impl is Base {\n  function _hook() internal override { _work(); }\n  function _work() internal {}\n}\n",
    );
    let err = dead_count(tmp.path());
    assert!(err.contains("0 callable(s) marked unreferenced"), "{err}");
}

/// BACKLOG P1: `fun ?MODULE:f/N`, `{?MODULE, f, A}` (a hook appends its
/// own arguments, so `A` is not `f`'s arity), `{?MODULE, f}` and an
/// `argparse` `handler => {?MODULE, f}` name this module's functions.
#[test]
fn erlang_module_macro_callbacks_are_live() {
    let tmp = TempDir::new().unwrap();
    write(
        tmp.path(),
        "src/hk.erl",
        "-module(hk).\n-export([start/0, on_pub/2, on_conn/2, on_fun/2, cli/0, do_list/1]).\n\
         start() ->\n    emqx_hooks:add('message.publish', {?MODULE, on_pub, []}, 10),\n\
         \x20   emqx_hooks:add('client.connect', {?MODULE, on_conn}, 10),\n\
         \x20   telemetry:attach(<<\"id\">>, [a], fun ?MODULE:on_fun/2, #{}),\n    cli().\n\
         on_pub(_, _) -> ok.\non_conn(_, _) -> ok.\non_fun(_, _) -> ok.\n\
         cli() -> #{commands => #{\"list\" => #{handler => {?MODULE, do_list}}}}.\n\
         do_list(_) -> ok.\n",
    );
    let err = dead_count(tmp.path());
    assert!(err.contains("0 callable(s) marked unreferenced"), "{err}");
}

/// BACKLOG P1: a proto rpc is a root, so the implementation the
/// descriptor linker finds (through a declared base here) and its
/// callees are live.
#[test]
fn a_proto_rpc_keeps_its_implementation_live() {
    let tmp = TempDir::new().unwrap();
    write(
        tmp.path(),
        "proto/svc.proto",
        "syntax = \"proto3\";\nservice Suggestion {\n  rpc GetSuggestions (Req) returns (Resp);\n}\n\
         message Req { string a = 1; }\nmessage Resp { string b = 1; }\n",
    );
    write(
        tmp.path(),
        "svc/hyperopt.py",
        "import grpc\nfrom pkg import api_pb2_grpc\n\n\
         class HyperoptService(api_pb2_grpc.SuggestionServicer):\n\
         \x20   def GetSuggestions(self, request, context):\n        return _plan(request)\n\n\
         def _plan(r):\n    return r\n",
    );
    let err = dead_count(tmp.path());
    assert!(err.contains("0 callable(s) marked unreferenced"), "{err}");
}

/// BACKLOG P1 (connexion): an `operationId` under
/// `x-openapi-router-controller` names its Python handler, which is live.
#[test]
fn a_connexion_operation_id_keeps_its_handler_live() {
    let tmp = TempDir::new().unwrap();
    write(
        tmp.path(),
        "openapi.yaml",
        "openapi: 3.0.0\ninfo:\n  title: t\n  version: '1'\npaths:\n  /items:\n\
         \x20   get:\n      x-openapi-router-controller: app.api\n      operationId: list_items\n\
         \x20     responses:\n        '200':\n          description: ok\n",
    );
    write(
        tmp.path(),
        "app/api.py",
        "def list_items():\n    return _load()\n\n\ndef _load():\n    return []\n",
    );
    write(tmp.path(), "app/__init__.py", "");
    let err = dead_count(tmp.path());
    assert!(err.contains("0 callable(s) marked unreferenced"), "{err}");
}

/// BACKLOG P1 (agent / Elixir): `use Mod, opts` detects `Mod`, and the
/// contract rows match a module's callbacks only where the module `use`s
/// the contract or declares its `@behaviour`: a `run/1` elsewhere is not
/// a Mix task, a `load/1` elsewhere not an Ecto type.
#[test]
fn elixir_contract_rows_match_the_modules_that_use_the_contract() {
    let tmp = TempDir::new().unwrap();
    write(
        tmp.path(),
        "lib/w.ex",
        "defmodule MyApp.Mailer do\n  use Oban.Worker, queue: :mail, max_attempts: 3\n  def perform(_job), do: :ok\nend\n",
    );
    write(
        tmp.path(),
        "lib/t.ex",
        "defmodule MyApp.Money do\n  @behaviour Ecto.Type\n  def type, do: :integer\n  def load(x), do: {:ok, x}\nend\n",
    );
    write(
        tmp.path(),
        "lib/mix/tasks/seed.ex",
        "defmodule Mix.Tasks.Seed do\n  use Mix.Task\n  def run(_args), do: :ok\nend\n",
    );
    write(
        tmp.path(),
        "lib/other.ex",
        "defmodule MyApp.Runner do\n  def run(x), do: x\n  def load(x), do: x\n  def perform(x), do: x\nend\n",
    );
    let (g, err) = run(tmp.path(), &["--framework-coverage"]);
    assert!(err.contains("oban (queue, 1 entry)"), "{err}");
    assert!(err.contains("ecto-type (lifecycle, 2 entries)"), "{err}");
    assert!(err.contains("mix-task (cli, 1 entry)"), "{err}");
    // The counts above already exclude `MyApp.Runner`; and no entry
    // node names it.
    assert!(
        !g.lines()
            .any(|l| l.contains("<framework-entry>") && l.contains("MyApp.Runner")),
        "{g}"
    );
}

#[test]
fn gwt_rows() {
    let tmp = TempDir::new().unwrap();
    write(
        tmp.path(),
        "client/App.java",
        "package com.example.client;\n\
         import com.google.gwt.core.client.EntryPoint;\n\
         import com.google.gwt.event.dom.client.ClickEvent;\n\
         import com.google.gwt.event.dom.client.ClickHandler;\n\
         import com.google.gwt.uibinder.client.UiHandler;\n\
         import com.google.gwt.user.client.rpc.AsyncCallback;\n\
         public class App implements EntryPoint {\n\
         \x20 public void onModuleLoad() { start(); }\n\
         \x20 void start() {\n\
         \x20   button.addClickHandler(new ClickHandler() { public void onClick(ClickEvent e) { go(); } });\n\
         \x20   svc.greet(\"x\", new AsyncCallback<String>() {\n\
         \x20     public void onSuccess(String s) { show(s); }\n\
         \x20     public void onFailure(Throwable t) { }\n\
         \x20   });\n\
         \x20 }\n\
         \x20 @UiHandler(\"send\") void onSend(ClickEvent e) { go(); }\n\
         \x20 void go() {}\n\
         \x20 void show(String s) {}\n\
         \x20 void unused() {}\n\
         }\n",
    );
    write(
        tmp.path(),
        "server/BaseServlet.java",
        "package com.example.server;\n\
         import com.google.gwt.user.server.rpc.RemoteServiceServlet;\n\
         public abstract class BaseServlet extends RemoteServiceServlet { }\n",
    );
    write(
        tmp.path(),
        "server/GreetingServiceImpl.java",
        "package com.example.server;\n\
         public class GreetingServiceImpl extends BaseServlet implements GreetingService {\n\
         \x20 public String greet(String name) { return helper(name); }\n\
         \x20 private String helper(String n) { return n; }\n\
         \x20 public static String util() { return \"\"; }\n\
         }\n",
    );
    // No GWT import: the `on*` and `execute` names mean nothing here.
    write(
        tmp.path(),
        "Plain.java",
        "package com.example;\n\
         public class Plain implements Handler { public void onEvent() {} public void execute() {} }\n",
    );
    let (g, err) = run(tmp.path(), &["--dead-code"]);
    assert!(err.contains("gwt (lifecycle, 4 entries)"), "{err}");
    assert!(err.contains("gwt-rpc (network, 1 entry)"), "{err}");
    assert!(err.contains("gwt-uibinder (ui, 1 entry)"), "{err}");
    assert!(g.contains("ui::gwt-uibinder::UiHandler('send')"), "{g}");
    assert!(
        g.contains("network::gwt-rpc::com.example.server.GreetingServiceImpl.greet "),
        "{g}"
    );
    assert!(
        !g.contains("gwt-rpc::com.example.server.GreetingServiceImpl.util"),
        "{g}"
    );
    let dead = fs::read_to_string(tmp.path().join("g.mmd.deadcode.txt")).unwrap();
    for live in [
        "App.onModuleLoad",
        "App.go",
        "App.show",
        "GreetingServiceImpl.helper",
    ] {
        assert!(!dead.contains(live), "{live} reported dead:\n{dead}");
    }
    assert!(dead.contains("App.unused"), "{dead}");
}

/// P1-3: classes `web.xml` and Spring XML name are entries — a servlet's
/// handlers routed by its URL patterns (through an in-tree base), a
/// filter's `doFilter`, a listener's callbacks, an interceptor's
/// `preHandle`, a bean's constructor, init/destroy methods and property
/// setters; a class the XML does not name stays dead.
#[test]
fn xml_declared_servlets_filters_and_beans() {
    let tmp = TempDir::new().unwrap();
    write(
        tmp.path(),
        "src/main/webapp/WEB-INF/web.xml",
        "<web-app>\n\
         <servlet><servlet-name>hi</servlet-name><servlet-class>com.x.Hi</servlet-class></servlet>\n\
         <servlet-mapping><servlet-name>hi</servlet-name><url-pattern>/hi/*</url-pattern></servlet-mapping>\n\
         <filter><filter-name>f</filter-name><filter-class>com.x.Auth</filter-class></filter>\n\
         <filter-mapping><filter-name>f</filter-name><url-pattern>/*</url-pattern></filter-mapping>\n\
         <listener><listener-class>com.x.Boot</listener-class></listener>\n\
         </web-app>\n",
    );
    write(
        tmp.path(),
        "src/main/resources/app-context.xml",
        "<beans xmlns=\"http://www.springframework.org/schema/beans\">\n\
         <bean id=\"svc\" class=\"com.x.Svc\" init-method=\"start\">\n\
         \x20 <property name=\"repo\" ref=\"repo\"/>\n\
         </bean>\n\
         <mvc:interceptors><mvc:interceptor><mvc:mapping path=\"/admin/**\"/><bean class=\"com.x.Guard\"/></mvc:interceptor></mvc:interceptors>\n\
         </beans>\n",
    );
    let java = |name: &str, body: &str| {
        (
            format!("src/main/java/com/x/{name}.java"),
            format!("package com.x;\n{body}\n"),
        )
    };
    for (p, b) in [
        java(
            "Base",
            "public abstract class Base extends javax.servlet.http.HttpServlet {\n  protected void doGet(Object q, Object r) { }\n}",
        ),
        java("Hi", "public class Hi extends Base { }"),
        java(
            "Auth",
            "public class Auth implements javax.servlet.Filter {\n  public void doFilter(Object a, Object b, Object c) { }\n}",
        ),
        java(
            "Boot",
            "public class Boot implements javax.servlet.ServletContextListener {\n  public void contextInitialized(Object e) { }\n}",
        ),
        java(
            "Svc",
            "public class Svc {\n  public Svc() { }\n  public void start() { }\n  public void setRepo(Object r) { }\n  public void unused() { }\n}",
        ),
        java(
            "Guard",
            "public class Guard {\n  public boolean preHandle(Object a, Object b, Object c) { return true; }\n}",
        ),
    ] {
        write(tmp.path(), &p, &b);
    }
    let (_, err) = run(tmp.path(), &["--dead-code"]);
    assert!(err.contains("web-xml"), "{err}");
    let (json, _) = run(tmp.path(), &["-t", "json"]);
    let g: serde_json::Value = serde_json::from_str(&json).unwrap();
    let c = g["callables"].as_object().unwrap();
    let qn = |id: &serde_json::Value| {
        c[id.as_str().unwrap()]["qualified_name"]
            .as_str()
            .unwrap()
            .to_string()
    };
    let entries: Vec<(String, String)> = g["edges"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|e| qn(&e["src"]).starts_with("<framework-entry>"))
        .map(|e| (qn(&e["src"]), qn(&e["dst"])))
        .collect();
    let has = |src: &str, dst: &str| entries.iter().any(|(s, d)| s == src && d == dst);
    assert!(
        has(
            "<framework-entry>::network::web-xml::/hi/*",
            "com.x.Base.doGet"
        ),
        "{entries:#?}"
    );
    assert!(
        has(
            "<framework-entry>::network::web-xml::/*",
            "com.x.Auth.doFilter"
        ),
        "{entries:#?}"
    );
    assert!(
        has(
            "<framework-entry>::lifecycle::web-xml::Boot",
            "com.x.Boot.contextInitialized"
        ),
        "{entries:#?}"
    );
    assert!(
        has(
            "<framework-entry>::network::spring-xml::/admin/**",
            "com.x.Guard.preHandle"
        ),
        "{entries:#?}"
    );
    // Beans are root marks: no node, but never dead.
    let out = cgg()
        .arg(tmp.path())
        .args([
            "--dead-code",
            "--dead-code-format",
            "json",
            "--no-graph",
            "-o",
        ])
        .arg(tmp.path().join("g.json"))
        .output()
        .unwrap();
    assert!(out.status.success());
    let report = fs::read_to_string(tmp.path().join("g.json.deadcode.json")).unwrap();
    let r: serde_json::Value = serde_json::from_str(&report).unwrap();
    let dead: Vec<String> = r["findings"]
        .as_array()
        .unwrap()
        .iter()
        .map(|f| f["qualified_name"].as_str().unwrap_or("").to_string())
        .collect();
    for live in ["com.x.Svc.start", "com.x.Svc.setRepo", "com.x.Svc.Svc"] {
        assert!(
            !dead.iter().any(|d| d == live),
            "{live} reported dead: {dead:?}"
        );
    }
    assert!(dead.iter().any(|d| d == "com.x.Svc.unused"), "{dead:?}");
}

/// Every `entry` edge of a mermaid graph as (entry label, target name).
fn mermaid_entries(g: &str) -> Vec<(String, String)> {
    let mut names = std::collections::HashMap::new();
    for line in g.lines() {
        let l = line.trim();
        if let Some((id, rest)) = l.split_once("[\"") {
            let name = rest
                .trim_end_matches("\"]")
                .split(" ⟨")
                .next()
                .unwrap_or("");
            names.insert(
                id.to_string(),
                name.replace("&lt;", "<").replace("&gt;", ">"),
            );
        }
    }
    g.lines()
        .filter_map(|l| l.trim().split_once(" -->|entry| "))
        .map(|(a, b)| (names[a].clone(), names[b.trim()].clone()))
        .collect()
}

#[test]
fn serverless_cli_plugins_enter_their_constructor_and_hooks() {
    // Issue #19: the plugin manager constructs each plugin a manifest
    // lists, then calls the methods its hook map names.
    let tmp = TempDir::new().unwrap();
    write(
        tmp.path(),
        "serverless.yml",
        "service: demo\nprovider:\n  name: aws\nplugins:\n  - ./plugins/check\n  - local-one\n",
    );
    write(
        tmp.path(),
        "plugins/check/index.js",
        "class Check {\n  constructor(serverless) {\n    this.hooks = {\n\
         \x20     'before:deploy:deploy': this.check.bind(this),\n\
         \x20     'deploy:finalize': this.done,\n    };\n  }\n\
         \x20 check() { return this.helper(); }\n  helper() { return 1; }\n\
         \x20 done() { return 2; }\n  unused() { return 3; }\n}\nmodule.exports = Check;\n",
    );
    write(
        tmp.path(),
        ".serverless_plugins/local-one.js",
        "class LocalOne {\n  constructor() {\n    this.hooks = { 'package:initialize': this.start };\n  }\n\
         \x20 start() {}\n}\nmodule.exports = LocalOne;\n",
    );
    // Not listed by any manifest: its constructor is not an entry.
    write(
        tmp.path(),
        "plugins/other/index.js",
        "class Other {\n  constructor() {\n    this.hooks = { 'deploy:deploy': this.go };\n  }\n  go() {}\n}\nmodule.exports = Other;\n",
    );
    let (g, err) = run(tmp.path(), &[]);
    assert!(
        err.contains("serverless-plugin (lifecycle, 2 entries)"),
        "{err}"
    );
    assert!(g.contains("Check.constructor"), "{g}");
    let (why, _) = run(tmp.path(), &["--why-live", "Check\\.helper$"]);
    assert!(
        why.contains("serverless-plugin") && why.contains("Check.check"),
        "{why}"
    );
    let (why, _) = run(tmp.path(), &["--why-live", "Check\\.done$"]);
    assert!(why.contains("serverless-plugin"), "{why}");
    let (why, _) = run(tmp.path(), &["--why-live", "LocalOne\\.start$"]);
    assert!(why.contains("serverless-plugin"), "{why}");
    let (why, _) = run(tmp.path(), &["--why-live", "Check\\.unused$"]);
    assert!(why.contains("NOT REACHED"), "{why}");
    let (why, _) = run(tmp.path(), &["--why-live", "Other\\.go$"]);
    assert!(!why.contains("serverless-plugin"), "{why}");
}

#[test]
fn macaron_handlers_are_entries_and_factories_are_not() {
    // Issue #16: handler values are entries; a call written as an
    // argument is a factory run at setup; a qualified handler binds its
    // own package's definition; Combo chains inherit the route; a
    // Group's closure is a builder, its tail arguments middleware.
    let tmp = TempDir::new().unwrap();
    write(tmp.path(), "go.mod", "module example.com/app\n\ngo 1.20\n");
    write(
        tmp.path(),
        "user/user.go",
        "package user\n\nfunc SignIn(ctx interface{}) {}\nfunc Settings(ctx interface{}) {}\n\
         func Profile(ctx interface{}) {}\nfunc Missing(ctx interface{}) {}\n",
    );
    write(
        tmp.path(),
        "admin/admin.go",
        "package admin\n\nfunc SignIn(ctx interface{}) {}\nfunc Dashboard(ctx interface{}) {}\n",
    );
    write(
        tmp.path(),
        "routes/routes.go",
        "package routes\n\nimport (\n\t\"gitea.com/macaron/macaron\"\n\t\"github.com/go-macaron/binding\"\n\n\t\"example.com/app/admin\"\n\
         \tuserSetting \"example.com/app/user\"\n)\n\ntype Form struct{}\n\n\
         func bindForm(f Form) macaron.Handler { return func() {} }\n\
         func bindLib(f Form) macaron.Handler { return binding.Bind(f) }\n\
         func reqSignIn(ctx interface{}) {}\n\n\
         func Register(m *macaron.Macaron) {\n\
         \tm.Use(macaron.Logger())\n\
         \tm.Use(reqSignIn)\n\
         \tm.Get(\"/\", func(ctx interface{}) {})\n\
         \tm.Post(\"/login\", bindForm(Form{}), userSetting.SignIn)\n\
         \tm.Post(\"/admin/login\", bindLib(Form{}), admin.SignIn)\n\
         \tm.Combo(\"/settings\", reqSignIn).Get(userSetting.Settings).\n\
         \t\tPost(bindForm(Form{}), userSetting.Profile)\n\
         \tm.Group(\"/admin\", func() {\n\
         \t\tm.Get(\"\", admin.Dashboard)\n\
         \t}, reqSignIn)\n\
         \tm.NotFound(userSetting.Missing)\n\
         }\n",
    );
    write(
        tmp.path(),
        "other/other.go",
        "package other\n\nfunc Run(c interface{ Get(string, func()) }) { c.Get(\"/x\", Run2) }\nfunc Run2() {}\n",
    );
    let (g, _) = run(tmp.path(), &[]);
    let e = mermaid_entries(&g);
    let has = |route: &str, target: &str| {
        e.iter()
            .any(|(a, b)| a.ends_with(&format!("macaron::{route}")) && b == target)
    };
    assert!(has("post('/login')", "user.SignIn"), "{e:?}");
    assert!(has("post('/admin/login')", "admin.SignIn"), "{e:?}");
    assert!(has("get('/settings')", "user.Settings"), "{e:?}");
    assert!(has("post('/settings')", "user.Profile"), "{e:?}");
    assert!(has("get('/')", "routes.handler_at_20"), "{e:?}");
    assert!(e.iter().any(|(_, b)| b == "admin.Dashboard"), "{e:?}");
    assert!(e.iter().any(|(_, b)| b == "user.Missing"), "{e:?}");
    assert!(e.iter().any(|(_, b)| b == "routes.reqSignIn"), "{e:?}");
    // An in-tree factory returning a closure serves the route through
    // it (`cgg_resolve::factories`); one returning the binding
    // library's handler runs once at setup and is not an entry.
    assert!(has("post('/login')", "routes.bindForm"), "{e:?}");
    assert!(has("post('/settings')", "routes.bindForm"), "{e:?}");
    assert!(!e.iter().any(|(_, b)| b == "routes.bindLib"), "{e:?}");
    // The group's builder closure and a file without Macaron.
    assert!(!e.iter().any(|(_, b)| b == "routes.handler_at_25"), "{e:?}");
    assert!(!e.iter().any(|(_, b)| b == "other.Run2"), "{e:?}");
}

/// Edges into each callable of a `-t json` graph: `qualified name -> callers`.
fn json_callers(
    dir: &Path,
) -> (
    serde_json::Value,
    std::collections::BTreeMap<String, Vec<String>>,
) {
    let out = dir.join("g.json");
    cgg()
        .args(["--jobs", "1", "-q", "-t", "json", "-o"])
        .arg(&out)
        .arg(dir)
        .assert()
        .success();
    let g: serde_json::Value =
        serde_json::from_str(&fs::read_to_string(&out).unwrap()).unwrap();
    let qn = |id: &serde_json::Value| -> String {
        g["callables"][id.as_str().unwrap()]["qualified_name"]
            .as_str()
            .unwrap()
            .to_string()
    };
    let mut callers: std::collections::BTreeMap<String, Vec<String>> = Default::default();
    for e in g["edges"].as_array().unwrap() {
        callers
            .entry(qn(&e["dst"]))
            .or_default()
            .push(qn(&e["src"]));
    }
    (g, callers)
}

// NestJS runs middleware, guards, interceptors, pipes and filters around
// every route, registered by `forRoutes`, `@UseGuards` and `APP_*`
// providers. Each is an entry; a plain function handed to
// `consumer.apply(…)` too.
#[test]
fn nestjs_request_pipeline_members_are_entries() {
    let tmp = TempDir::new().unwrap();
    write(
        tmp.path(),
        "src/app.module.ts",
        "import { Module, NestModule, MiddlewareConsumer, RequestMethod } from \"@nestjs/common\";\n\
         import { AuthMiddleware } from \"./auth.middleware\";\n\
         import { corsValidate } from \"./cors.middleware\";\n\
         @Module({})\n\
         export class AppModule implements NestModule {\n\
           configure(consumer: MiddlewareConsumer): void {\n\
             consumer.apply(AuthMiddleware).forRoutes({ path: \"*\", method: RequestMethod.ALL });\n\
             consumer.apply(corsValidate).forRoutes({ path: \"*\", method: RequestMethod.GET });\n\
           }\n\
         }\n",
    );
    write(
        tmp.path(),
        "src/auth.middleware.ts",
        "import { Injectable, NestMiddleware, CanActivate, ExecutionContext } from \"@nestjs/common\";\n\
         @Injectable()\n\
         export class AuthMiddleware implements NestMiddleware {\n\
           use(req: any, res: any, next: () => void) { next(); }\n\
         }\n\
         @Injectable()\n\
         export class RolesGuard implements CanActivate {\n\
           canActivate(ctx: ExecutionContext): boolean { return true; }\n\
         }\n",
    );
    write(
        tmp.path(),
        "src/cors.middleware.ts",
        "export function corsValidate(req: any, res: any, next: () => void) { next(); }\n",
    );
    // A function's own `.apply(this, args)` is not a registration.
    write(
        tmp.path(),
        "src/util.ts",
        "import { Injectable } from \"@nestjs/common\";\n\
         export function inner(a: number) { return a; }\n\
         export function wrap(xs: number[]) { return inner.apply(null, xs); }\n",
    );
    let (_, callers) = json_callers(tmp.path());
    let entered = |qn: &str| {
        callers
            .get(qn)
            .is_some_and(|c| c.iter().any(|s| s.contains("network::nestjs-middleware")))
    };
    assert!(entered("AuthMiddleware.use"), "{callers:#?}");
    assert!(entered("RolesGuard.canActivate"), "{callers:#?}");
    assert!(entered("corsValidate"), "{callers:#?}");
    assert!(!entered("inner"), "{callers:#?}");
}

// `synthetic` marks every node cgg minted; `synthetic_kind` tells a
// minted closure (real code, real span) from a sentinel standing for
// something outside the tree (span 0).
#[test]
fn synthetic_kind_tells_minted_code_from_sentinels() {
    let tmp = TempDir::new().unwrap();
    write(
        tmp.path(),
        "svc.ts",
        "export class Service {\n  load(id: string): string { return id; }\n}\n",
    );
    write(
        tmp.path(),
        "svc.test.ts",
        "import { Service } from \"./svc\";\n\
         describe(\"Service\", () => {\n\
           test(\"loads\", () => {\n\
             new Service().load(\"id\");\n\
             JSON.stringify({});\n\
           });\n\
         });\n",
    );
    let out = tmp.path().join("g.json");
    cgg()
        .args(["--jobs", "1", "-q", "-t", "json", "--include-stdlib", "-o"])
        .arg(&out)
        .arg(tmp.path())
        .assert()
        .success();
    let g: serde_json::Value =
        serde_json::from_str(&fs::read_to_string(&out).unwrap()).unwrap();
    let mut kinds = std::collections::BTreeSet::new();
    for c in g["callables"].as_object().unwrap().values() {
        let synthetic = c["synthetic"].as_bool().unwrap_or(false);
        let kind = c["synthetic_kind"].as_str();
        assert_eq!(synthetic, kind.is_some(), "{c}");
        let Some(kind) = kind else { continue };
        kinds.insert(kind.to_string());
        let qn = c["qualified_name"].as_str().unwrap();
        let line = c["start_line"].as_u64().unwrap();
        match kind {
            "closure" => assert!(qn.contains("handler_at_") && line > 0, "{c}"),
            "entry" | "exit" => assert!(qn.starts_with('<') && line == 0, "{c}"),
            other => panic!("unexpected kind {other}: {c}"),
        }
    }
    assert!(
        kinds.contains("closure") && kinds.contains("entry"),
        "{kinds:?}"
    );
}

// ---------------------------------------------------------------------
// A registrar written through another library's import
// ---------------------------------------------------------------------

/// `router.get("/x", h)` through a `router` imported from an HTTP client
/// library is that library's call, not an Express route, even in a tree
/// that uses Express; through an in-tree module (which may re-export the
/// app's router) it stays a route.
#[test]
fn a_registrar_through_another_librarys_import_is_not_the_rules() {
    let tmp = TempDir::new().unwrap();
    write(
        tmp.path(),
        "server.js",
        "import express from 'express';\nconst app = express();\n\
         function home(req, res) { res.send('x'); }\n\
         app.get('/home', home);\nexport const router = express.Router();\n",
    );
    write(
        tmp.path(),
        "page.js",
        "import { router } from '@inertiajs/react';\n\
         function onDone(page) { return page; }\n\
         router.get('/dashboard', onDone);\n",
    );
    write(
        tmp.path(),
        "routes.js",
        "import { router } from './server';\n\
         function list(req, res) { res.send('l'); }\n\
         router.get('/list', list);\n",
    );
    let (g, err) = run(tmp.path(), &[]);
    assert!(g.contains("express::get('/home')"), "{g}");
    assert!(g.contains("express::get('/list')"), "{g}");
    assert!(!g.contains("'/dashboard'"), "{g}");
    assert!(err.contains("express (network, 2 entries)"), "{err}");
}

/// Node's core servers: `http.createServer(listener)` (and `https`,
/// `http2`, `net`) enters the listener, named or written in place; a
/// bare `createServer` counts in a file importing the module, and
/// another library's `createServer` (Vite, restify) is not the rule's.
#[test]
fn node_core_servers_enter_their_listeners() {
    let tmp = TempDir::new().unwrap();
    write(
        tmp.path(),
        "a.js",
        "const http = require('http');\nconst net = require('net');\n\
         const restify = require('restify');\n\
         function onRequest(req, res) { res.end('x'); }\n\
         function onSocket(sock) { sock.end(); }\n\
         function notHandler(opts) { return opts; }\n\
         http.createServer(onRequest).listen(8080);\n\
         net.createServer(onSocket);\n\
         http.createServer((req, res) => {\n  res.end('inline');\n});\n\
         const api = restify.createServer({ name: 'x', formatter: notHandler });\n",
    );
    write(
        tmp.path(),
        "b.ts",
        "import { createServer } from 'node:http';\n\
         function handle(req: any, res: any) { res.end('b'); }\n\
         createServer(handle).listen(3000);\n",
    );
    write(
        tmp.path(),
        "c.js",
        "import { createServer } from 'vite';\n\
         function plugin() { return {}; }\n\
         createServer({ configure: plugin });\n",
    );
    let (g, err) = run(tmp.path(), &[]);
    assert!(
        err.contains("node-http/javascript (network, 3 entries)"),
        "{err}"
    );
    assert!(
        err.contains("node-http/typescript (network, 1 entry)"),
        "{err}"
    );
    for want in [
        "node-http::onRequest",
        "node-http::onSocket",
        "node-http::handler_at_",
        "node-http::handle ",
    ] {
        assert!(g.contains(want), "{want}:\n{g}");
    }
    assert!(!g.contains("notHandler ⟨"), "{g}");
    assert!(!g.contains("node-http::plugin"), "{g}");
}

/// koa-route's `app.use(route.get("/pets/:id", show))` is a Koa route;
/// Express and restify, which yield to it, do not take it, and an Express
/// `router.route("/x")` object's `.get(h)` is not one.
#[test]
fn koa_route_verbs_are_koa_routes() {
    let tmp = TempDir::new().unwrap();
    write(
        tmp.path(),
        "server.js",
        "const Koa = require('koa');\n\
         const route = require('koa-route');\n\
         const app = new Koa();\n\
         function show(ctx, id) { ctx.body = id; }\n\
         function list(ctx) { ctx.body = []; }\n\
         app.use(route.get('/pets/:id', show));\n\
         app.use(route.post('/pets', list));\n\
         app.listen(3000);\n",
    );
    write(
        tmp.path(),
        "web.js",
        "const express = require('express');\n\
         const router = express.Router();\n\
         function page(req, res) { res.end(); }\n\
         const route = router.route('/page');\n\
         route.get(page);\n\
         module.exports = router;\n",
    );
    // restify, used elsewhere in the project, takes neither them nor a
    // koa-router route.
    write(
        tmp.path(),
        "items.js",
        "const Router = require('koa-router');\n\
         const router = new Router();\n\
         function items(ctx) { ctx.body = []; }\n\
         router.get('/items', items);\n\
         module.exports = router;\n",
    );
    write(
        tmp.path(),
        "api.js",
        "const restify = require('restify');\n\
         const server = restify.createServer();\n\
         function ping(req, res, next) { res.send('pong'); next(); }\n\
         server.get('/ping', ping);\n",
    );
    let (g, err) = run(tmp.path(), &[]);
    assert!(err.contains("koa (network, 3 entries)"), "{err}");
    assert!(g.contains("koa::get('/items')"), "{g}");
    assert!(g.contains("restify::get('/ping')"), "{g}");
    assert!(!g.contains("restify::get('/pets/:id')"), "{g}");
    assert!(!g.contains("restify::get('/items')"), "{g}");
    assert!(g.contains("koa::get('/pets/:id')"), "{g}");
    assert!(g.contains("koa::post('/pets')"), "{g}");
    assert!(!g.contains("express::get('/pets/:id')"), "{g}");
    assert!(
        !g.contains("koa::server.page") && !g.contains("koa::web.page"),
        "{g}"
    );
}

/// Dead-code findings of a run over `dir`, as `(qualified name,
/// confidence, evidence kinds)`.
fn dead_findings_with_evidence(dir: &Path) -> Vec<(String, String, Vec<String>)> {
    let report = dir.join("dead.json");
    cgg()
        .arg(dir)
        .args(["--dead-code", "--dead-code-confidence", "low"])
        .args(["--dead-code-format", "json", "--dead-code-report"])
        .arg(&report)
        .assert()
        .success();
    let v: serde_json::Value =
        serde_json::from_str(&fs::read_to_string(&report).unwrap()).unwrap();
    v["findings"]
        .as_array()
        .unwrap()
        .iter()
        .map(|f| {
            (
                f["qualified_name"].as_str().unwrap().to_string(),
                f["confidence"].as_str().unwrap().to_string(),
                f["evidence"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .filter_map(|e| e["kind"].as_str().map(str::to_string))
                    .collect(),
            )
        })
        .collect()
}

/// A method carrying an annotation imported from a framework the run
/// detected, which no rule recognises (`@Hook` beside langchain4j's
/// recognised `@Tool`), is called reflectively by that framework: its
/// finding names the annotation and never reads `high`. Java, Kotlin,
/// Scala, Groovy and C#. Near misses keep their reading: a language
/// marker (`@Deprecated`, `[Obsolete]`), an inert library annotation
/// (`@Nullable`), an annotation of a package no detected framework owns,
/// a wildcard import, and a C# attribute class the tree declares.
#[test]
fn an_unrecognised_annotation_of_a_detected_framework_caps_a_finding() {
    let tmp = TempDir::new().unwrap();
    let d = tmp.path();
    write(
        d,
        "src/app/Agent.java",
        "package app;\nimport dev.langchain4j.agent.tool.Tool;\n\
         import dev.langchain4j.agent.tool.Hook;\nimport jakarta.annotation.Nullable;\n\
         import com.acme.Marker;\n\
         public class Agent {\n\
         \x20 @Tool(\"w\") public String weather() { return \"\"; }\n\
         \x20 @Hook private void onEvent() {}\n\
         \x20 @Nullable private String plain() { return null; }\n\
         \x20 @Deprecated private void old() {}\n\
         \x20 @Marker private void marked() {}\n}\n",
    );
    write(
        d,
        "src/app/Wild.java",
        "package app;\nimport dev.langchain4j.agent.tool.*;\n\
         public class Wild {\n\x20 @Hook private void wild() {}\n}\n",
    );
    write(
        d,
        "src/app/K.kt",
        "package app\nimport dev.langchain4j.agent.tool.Tool\nimport dev.langchain4j.agent.tool.Hook\n\
         class K {\n  @Tool(\"t\") fun t(): String = \"\"\n  @Hook private fun kHook() {}\n}\n",
    );
    write(
        d,
        "src/app/S.scala",
        "package app\nimport dev.langchain4j.agent.tool.Tool\nimport dev.langchain4j.agent.tool.Hook\n\
         class S {\n  @Tool(\"t\") def st(): String = \"\"\n  @Hook private def sHook(): Unit = {}\n}\n",
    );
    write(
        d,
        "src/gradle/H.groovy",
        "package app\nimport org.gradle.api.tasks.Internal\nimport org.gradle.api.tasks.TaskAction\n\
         class H extends org.gradle.api.DefaultTask {\n  @TaskAction void run() {}\n\
         \x20 @Internal private String hidden() { \"\" }\n}\n",
    );
    write(
        d,
        "Tools.cs",
        "using System;\nusing ModelContextProtocol.Server;\nnamespace App {\n\
         [McpServerToolType]\npublic class Tools {\n\
         \x20 [McpServerTool] public static string Weather() => \"\";\n\
         \x20 [McpServerPromptLike] private static string Prompt() => \"\";\n\
         \x20 [Obsolete] private static string Old() => \"\";\n\
         \x20 [Local] private static string Mine() => \"\";\n}\n\
         public class LocalAttribute : Attribute {}\n}\n",
    );
    // Two outside namespaces could each hold `[Route]`, one of them the
    // framework's, so it caps; `System` (interop's `DllImport`) is the
    // platform's and does not.
    write(
        d,
        "Mixed.cs",
        "using System;\nusing System.Runtime.InteropServices;\nusing ModelContextProtocol.Server;\n\
         using Other.Lib;\nnamespace App {\npublic class Mixed {\n\
         \x20 [Route] private static string Routed() => \"\";\n\
         \x20 [DllImport(\"x\")] private static extern int Native();\n}\n}\n",
    );
    // No outside namespace is a detected framework's.
    write(
        d,
        "Foreign.cs",
        "using Other.Lib;\nusing Another.Lib;\nnamespace App {\npublic class F {\n\
         \x20 [Mark] private static string Foreign() => \"\";\n}\n}\n",
    );
    // The one outside namespace is the framework's, but `DllImport` is
    // the platform's own interop attribute.
    write(
        d,
        "Interop.cs",
        "using System.Runtime.InteropServices;\nusing ModelContextProtocol.Server;\n\
         namespace App {\npublic class Interop {\n\
         \x20 [DllImport(\"x\")] private static extern int Imported();\n}\n}\n",
    );
    let found = dead_findings_with_evidence(d);
    let get = |qn: &str| {
        found
            .iter()
            .find(|(q, _, _)| q.ends_with(qn))
            .unwrap_or_else(|| panic!("no finding {qn}: {found:?}"))
    };
    for qn in ["onEvent", "kHook", "sHook", "hidden", "Prompt", "Routed"] {
        let (_, conf, ev) = get(qn);
        assert_ne!(conf, "high", "{qn}: {found:?}");
        assert!(
            ev.iter().any(|e| e == "unrecognised-framework-annotation"),
            "{qn}: {found:?}"
        );
    }
    for qn in [
        "plain", "old", "marked", "wild", "Old", "Mine", "Native", "Foreign",
    ] {
        let (_, _, ev) = get(qn);
        assert!(
            !ev.iter().any(|e| e == "unrecognised-framework-annotation"),
            "{qn}: {found:?}"
        );
    }
}

/// JAXB calls the factory methods of an `@XmlRegistry` class, and the
/// method an `@XmlType`'s `factoryMethod` names (on `factoryClass`, else
/// on the annotated class), reflectively: none is dead. A method of no
/// such class, and a member the annotation does not name, still are.
/// Java and Kotlin.
#[test]
fn jaxb_registry_and_xmltype_factories_are_roots() {
    let tmp = TempDir::new().unwrap();
    let d = tmp.path();
    write(
        d,
        "src/app/ObjectFactory.java",
        "package app;\nimport javax.xml.bind.annotation.XmlRegistry;\n@XmlRegistry\n\
         public class ObjectFactory {\n  public User newUser() { return null; }\n\
         \x20 public Group createGroup() { return null; }\n}\n",
    );
    write(
        d,
        "src/app/User.java",
        "package app;\nimport javax.xml.bind.annotation.XmlType;\n\
         @XmlType(name = \"user\", factoryClass = ObjectFactory.class, factoryMethod = \"newUser\")\n\
         public interface User {}\n",
    );
    write(
        d,
        "src/app/Group.java",
        "package app;\nimport jakarta.xml.bind.annotation.XmlType;\n\
         @XmlType(factoryMethod = \"make\")\npublic class Group {\n\
         \x20 private static Group make() { return new Group(); }\n\
         \x20 private static Group unused() { return null; }\n}\n",
    );
    write(
        d,
        "src/app/Plain.java",
        "package app;\npublic class Plain {\n  private Plain newThing() { return null; }\n}\n",
    );
    write(
        d,
        "src/app/Kf.kt",
        "package app\nimport jakarta.xml.bind.annotation.XmlRegistry\n@XmlRegistry\n\
         class Kf {\n  fun newK(): String = \"\"\n}\n",
    );
    let dead = dead_findings(d, &[]);
    for live in ["newUser", "createGroup", "make", "newK"] {
        assert!(
            !dead.iter().any(|q| q.ends_with(&format!(".{live}"))),
            "{live} is a JAXB factory: {dead:?}"
        );
    }
    for gone in ["app.Group.unused", "app.Plain.newThing"] {
        assert!(dead.iter().any(|q| q == gone), "{gone}: {dead:?}");
    }
}

/// Ambient declarations describe code implemented elsewhere: everything
/// in a `.d.ts` or `.pyi` file and a signature inside a `declare
/// module`/`declare global` block of a `.ts` file (a plain interface's
/// signature is still a finding). None is reported dead; each is counted as withheld under
/// `ambient-declaration`. Code beside them is still reported.
#[test]
fn ambient_declarations_are_withheld_not_reported() {
    let tmp = TempDir::new().unwrap();
    let d = tmp.path();
    write(d, "env.d.ts", "interface Env { get(k: string): string; }\n");
    write(
        d,
        "main.ts",
        "declare module \"lib\" { interface Lib { libCall(): void; } }\n\
         declare global { interface Window { hook(): void; } }\n\
         interface Local { plain(): void; }\nfunction unusedHelper() { return 1; }\n\
         export function main() { return 2; }\nmain();\n",
    );
    write(d, "stub.pyi", "def typed(x: int) -> int: ...\n");
    write(d, "real.py", "def _orphan():\n    return 1\n");
    let report = d.join("dead.json");
    cgg()
        .arg(d)
        .args(["--dead-code", "--dead-code-confidence", "low"])
        .args(["--dead-code-format", "json", "--dead-code-report"])
        .arg(&report)
        .assert()
        .success();
    let v: serde_json::Value =
        serde_json::from_str(&fs::read_to_string(&report).unwrap()).unwrap();
    let mut found: Vec<&str> = v["findings"]
        .as_array()
        .unwrap()
        .iter()
        .map(|f| f["qualified_name"].as_str().unwrap())
        .collect();
    found.sort();
    assert_eq!(found, vec!["Local.plain", "real._orphan", "unusedHelper"]);
    let withheld: Vec<(String, u64)> = v["summary"]["withheld"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|w| w["reason"] == "ambient-declaration")
        .map(|w| {
            (
                w["language"].as_str().unwrap().to_string(),
                w["would_have_reported"].as_u64().unwrap(),
            )
        })
        .collect();
    assert_eq!(
        withheld,
        vec![("python".to_string(), 1), ("typescript".to_string(), 3)]
    );
}

/// A language's reported `max_confidence` is the cap its findings get
/// (Kotlin's dispatch-model cap reads `medium`, not `high`); a withheld
/// only-used-by-tests row says why in its own words; and the run summary
/// counts calls outside the graph split into unresolved and external.
#[test]
fn capability_caps_and_withheld_labels_say_what_applies() {
    let tmp = TempDir::new().unwrap();
    let d = tmp.path();
    write(
        d,
        "src/main/kotlin/app/A.kt",
        "package app\nclass A {\n  private fun unused() {}\n}\nfun main() { println(\"x\") }\n",
    );
    write(
        d,
        "src/app.py",
        "import requests\n\ndef helper():\n    return 1\n\ndef main():\n    requests.get('x')\n\n\
         if __name__ == '__main__':\n    main()\n",
    );
    write(
        d,
        "tests/test_app.py",
        "from src.app import helper\n\ndef test_helper():\n    assert helper() == 1\n",
    );
    let report = d.join("dead.json");
    let out = cgg()
        .arg(d)
        .args([
            "--dead-code",
            "--dead-code-format",
            "json",
            "--dead-code-report",
        ])
        .arg(&report)
        .output()
        .unwrap();
    assert!(out.status.success());
    let stderr = String::from_utf8_lossy(&out.stderr);
    let v: serde_json::Value =
        serde_json::from_str(&fs::read_to_string(&report).unwrap()).unwrap();
    let kotlin = v["capabilities"]
        .as_array()
        .unwrap()
        .iter()
        .find(|c| c["language"] == "kotlin")
        .unwrap();
    assert_eq!(kotlin["max_confidence"], "medium", "{kotlin}");
    let reasons: Vec<&str> = v["summary"]["withheld"]
        .as_array()
        .map(|w| w.iter().filter_map(|r| r["reason"].as_str()).collect())
        .unwrap_or_default();
    assert!(reasons.contains(&"tests-not-requested"), "{reasons:?}");

    let text = cgg()
        .arg(d)
        .args(["--dead-code", "--no-graph"])
        .output()
        .unwrap();
    let all = String::from_utf8_lossy(&text.stdout).to_string()
        + &String::from_utf8_lossy(&text.stderr);
    assert!(all.contains("test-only; pass --include-tests"), "{all}");
    assert!(!all.contains("signal not extracted"), "{all}");
    assert!(
        stderr.contains("call(s) outside the graph (")
            && stderr.contains(" external) across "),
        "{stderr}"
    );
}
