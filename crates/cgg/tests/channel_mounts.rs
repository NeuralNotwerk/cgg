//! Client requests joined to routes through prefixes the source computes
//! (`frameworks::http`): constants of the file or of another, routers
//! handed to a mount, plugins, route attributes of the project's own; and
//! what must not be joined.

use std::collections::BTreeSet;
use std::fs;
use std::path::Path;

use assert_cmd::prelude::*;
use std::process::Command;
use tempfile::TempDir;

/// `caller -> callee` (last name segments) of every HTTP link, a `?` in
/// front of one that is a choice between handlers, and the entry routes.
fn links(files: &[(&str, &str)]) -> (BTreeSet<String>, BTreeSet<String>) {
    let tmp = TempDir::new().unwrap();
    for (rel, body) in files {
        let p = tmp.path().join(rel);
        fs::create_dir_all(p.parent().unwrap_or(Path::new("."))).unwrap();
        fs::write(p, body).unwrap();
    }
    let out = tmp.path().join("g.json");
    Command::cargo_bin("cgg")
        .unwrap()
        .args(["--jobs", "1", "-q", "-t", "json", "-o"])
        .arg(&out)
        .arg(tmp.path())
        .assert()
        .success();
    let g: serde_json::Value =
        serde_json::from_str(&fs::read_to_string(&out).unwrap()).unwrap();
    let node = |id: &serde_json::Value| &g["callables"][id.as_str().unwrap()];
    let name = |id| node(id)["simple_name"].as_str().unwrap().to_string();
    let mut http = BTreeSet::new();
    for e in g["edges"].as_array().unwrap() {
        if e["resolver"] == "channel" && e["via"]["family"] == "http" {
            assert_eq!(e["confidence"], "low");
            let mark = if e["uncertain"] == "candidates" {
                "?"
            } else {
                ""
            };
            http.insert(format!("{mark}{} -> {}", name(&e["src"]), name(&e["dst"])));
        }
    }
    let entries = g["callables"]
        .as_object()
        .unwrap()
        .values()
        .filter(|c| c["synthetic_kind"] == "entry")
        .filter_map(|c| c["qualified_name"].as_str()?.splitn(4, "::").nth(3))
        .map(str::to_string)
        .collect();
    (http, entries)
}

#[track_caller]
fn check(files: &[(&str, &str)], want: &[&str]) -> BTreeSet<String> {
    let (http, entries) = links(files);
    let want: BTreeSet<String> = want.iter().map(|w| (*w).to_string()).collect();
    assert_eq!(http, want, "entries: {entries:#?}");
    entries
}

const EXPRESS_USERS: &str = "const express = require('express');
const router = express.Router();
function list(req, res) {}
function one(req, res) {}
function me(req, res) {}
function make(req, res) {}
router.get('/', list);
router.post('/', make);
router.get('/me', me);
router.get('/:id', one);
module.exports = router;
";

/// Constants of the file and of another build the prefix, a router mounted
/// on a router composes; `/users/me` is not `/users/:id`; a method reaches
/// its own handler; a prefix from the environment gives no exact link; and
/// another host's URL gives none at all.
#[test]
fn express_mounts_built_from_constants() {
    let entries = check(
        &[
            ("users.js", EXPRESS_USERS),
            (
                "adm.js",
                "const express = require('express');
const router = express.Router();
function kill(req, res) {}
router.post('/kill', kill);
module.exports = router;
",
            ),
            (
                "unk.js",
                "const express = require('express');
const router = express.Router();
function zap(req, res) {}
router.post('/zap', zap);
module.exports = router;
",
            ),
            (
                "cfg.js",
                "const PREFIX = '/root';\nmodule.exports = { PREFIX };\n",
            ),
            (
                "server.js",
                "const express = require('express');
const users = require('./users');
const { PREFIX } = require('./cfg');
const BASE = '/api';
const app = express();
const v1 = express.Router();
v1.use('/users', users);
app.use(`${BASE}/v1`, v1);
app.use(PREFIX + '/adm', require('./adm'));
app.use(process.env.P + '/unk', require('./unk'));
",
            ),
            (
                "c.js",
                "export const c1 = () => fetch('/api/v1/users');
export const c2 = () => fetch('/api/v1/users/me');
export const c3 = (id) => fetch(`/api/v1/users/${id}`);
export const c4 = () => fetch('/root/adm/kill', {method: 'POST'});
export const c5 = () => fetch('/ctx/unk/zap', {method: 'POST'});
export const c6 = () => fetch('/zap', {method: 'POST'});
export const c7 = () => fetch('https://api.other.com/api/v1/users/me');
export const c8 = () => fetch('/api/v1/users', {method: 'POST'});
",
            ),
        ],
        &[
            "c1 -> list",
            "c2 -> me",
            "c3 -> one",
            "c4 -> kill",
            "c5 -> zap",
            "c8 -> make",
        ],
    );
    assert!(
        entries.contains("get(\"/api/v1/users/:id\")"),
        "{entries:#?}"
    );
    // Its mount is not written: named as registered.
    assert!(entries.contains("post(\"/zap\")"), "{entries:#?}");
}

/// One path under two mounts, and two servers serving one path.
#[test]
fn one_path_under_two_mounts_and_two_servers() {
    let server = |mount: &str, handler: &str| {
        format!(
            "const express = require('express');
const app = express();
const router = express.Router();
const BASE = '{mount}';
function {handler}(req, res) {{}}
router.get('/items/all', {handler});
app.use(BASE + '/v1', router);
"
        )
    };
    let (a, b) = (server("/a", "ha"), server("/b", "hb"));
    let client = "export const ca = () => fetch('/a/v1/items/all');
export const cb = () => fetch('/b/v1/items/all');
export const cx = () => fetch(`${window.api}/items/all`);
";
    check(
        &[("one/s.js", &a), ("two/s.js", &b), ("web/c.js", client)],
        &["ca -> ha", "cb -> hb"],
    );
    let b = server("/a", "hb");
    check(
        &[("one/s.js", &a), ("two/s.js", &b), ("web/c.js", client)],
        &["?ca -> ha", "?ca -> hb"],
    );
}

/// The constant a client's URL starts at tells two routes apart, and a
/// base that is another service's host links nothing.
#[test]
fn a_clients_base_constant_is_read() {
    let server = "const express = require('express');
const app = express();
function a1(req, res) {}
function a2(req, res) {}
function b1(req, res) {}
app.get('/audit/agent/:id', a1);
app.get('/audit/verify/agent/:id', a2);
function x(req, res) {}
app.get('/audit/:a/x/:b', x);
app.get('/spaces', b1);
";
    check(
        &[
            ("server.js", server),
            (
                "a.ts",
                "const BASE = '/audit/verify';
const API: string = process.env.API || 'http://localhost:80';
const OTHER = 'https://api.other.com';
export function c1(id: string) { return fetch(`${BASE}/agent/${id}`); }
export function c2() { return fetch(`${API}/spaces`); }
export function c3(id: string) { return fetch(`${OTHER}/audit/agent/${id}`); }
export function c5(id: string) { return fetch(AGENT + id); }
export function c6(id: string) { return fetch(AUDIT + '/' + id + '/x/' + id); }
export function c7(id: string) { return fetch(AUDITS + id + '/x/' + id); }
const AGENT = '/audit/agent/';
const AUDITS = '/audit/';
const AUDIT = '/audit';
export function c4(BASE: string, id: string) { return fetch(`${BASE}/agent/${id}`); }
",
            ),
        ],
        &["c1 -> a2", "c2 -> b1", "c5 -> a1", "c6 -> x", "c7 -> x"],
    );
}

#[test]
fn koa_fastify_and_hapi_plugins_serve_under_their_prefix() {
    let entries = check(
        &[
            (
                "server.js",
                "const Koa = require('koa');
const Router = require('koa-router');
const mount = require('koa-mount');
const router = new Router();
function login(ctx) { ctx.body = 1; }
router.post('/login', login);
const app = new Koa();
app.use(mount('/api', router.routes()));
",
            ),
            (
                "c.js",
                "export function c1() { return fetch('/api/login', {method:'POST'}); }\n",
            ),
        ],
        &["c1 -> login"],
    );
    assert!(entries.contains("post(\"/api/login\")"), "{entries:#?}");
    check(
        &[
            (
                "server.js",
                "const Fastify = require('fastify');
const fastify = Fastify();
const V = '/v1';
async function who(req, reply) {}
async function listUsers(req, reply) {}
async function users(app, opts) {
  app.get('/list', listUsers);
}
async function v1(app, opts) {
  app.get('/who', who);
  app.register(users, { prefix: '/users' });
}
fastify.register(v1, { prefix: '/api' + V });
",
            ),
            (
                "c.js",
                "export const c1 = () => fetch('/api/v1/who');
export const c2 = () => fetch('/api/v1/users/list');
export const c3 = () => fetch('/who');
",
            ),
        ],
        &["c1 -> who", "c2 -> listUsers"],
    );
    check(
        &[
            (
                "server.js",
                "const Hapi = require('@hapi/hapi');
const server = Hapi.server({});
server.register([{ plugin: require('./notes'), routes: { prefix: '/v2' } }]);
",
            ),
            (
                "notes.js",
                "const Hapi = require('@hapi/hapi');
function getNotes(request, h) { return 1; }
module.exports = { name: 'n', register: async function (server) {
  server.route({ method: 'GET', path: '/notes', handler: getNotes });
} };
",
            ),
            ("c.js", "export const c1 = () => fetch('/v2/notes');\n"),
        ],
        &["c1 -> getNotes"],
    );
}

#[test]
fn python_prefixes_through_constants() {
    check(
        &[
            (
                "app.py",
                "from flask import Flask, Blueprint
v = 'v1'
bp = Blueprint('users', __name__, url_prefix=f'/{v}/users')
unk = Blueprint('unk', __name__)
@bp.route('/list')
def list_users():
    return []
@unk.route('/x/zap', methods=['POST'])
def zap():
    return 1
@unk.route('/zip', methods=['POST'])
def zip_it():
    return 1
app = Flask(__name__)
app.register_blueprint(unk, url_prefix=app.config['U'])
app.register_blueprint(bp)
",
            ),
            (
                "c.py",
                "import requests
def c1(): return requests.get('http://localhost/v1/users/list')
def c2(): return requests.post('http://localhost/pre/x/zap')
def c3(): return requests.post('http://localhost/zip')
",
            ),
        ],
        &["c1 -> list_users", "c2 -> zap"],
    );
    check(
        &[
            (
                "main.py",
                "from fastapi import FastAPI
from app.settings import API_V2
from app import users, items
app = FastAPI()
app.include_router(items.router, prefix=API_V2 + '/items')
",
            ),
            (
                "app/items.py",
                "from fastapi import APIRouter
router = APIRouter()
@router.get('/{id}')
def item(id): return 1
",
            ),
            ("app/users.py", ""),
            ("app/__init__.py", ""),
            ("app/settings.py", "API_V2 = '/api/v2'\n"),
            (
                "c.py",
                "import httpx
def c1(i): return httpx.get(f'http://localhost/api/v2/items/{i}')
",
            ),
        ],
        &["c1 -> item"],
    );
}

#[test]
fn go_groups_through_constants() {
    let client = "package main
import \"net/http\"
func c1() { http.Get(\"http://localhost/api/v1/users\") }
func c2() { http.Post(\"http://localhost/api/v1/adm/kill\", \"x\", nil) }
func c4() { http.Post(\"http://localhost/zap\", \"x\", nil) }
";
    let entries = check(
        &[
            ("go.mod", "module x\n"),
            ("c.go", client),
            (
                "main.go",
                "package main
import (\"github.com/gin-gonic/gin\"; \"x/conf\")
const apiBase = \"/api\"
func users(c *gin.Context) {}
func kill(c *gin.Context) {}
func zap(c *gin.Context) {}
func main() {
\tr := gin.Default()
\ta := r.Group(apiBase + \"/v1\")
\ta.GET(\"/users\", users)
\tb := a.Group(\"/adm\")
\tb.POST(\"/kill\", kill)
\tc := r.Group(conf.Ctx)
\tc.POST(\"/zap\", zap)
}
",
            ),
        ],
        &["c1 -> users", "c2 -> kill"],
    );
    assert!(
        entries.contains("post(\"/api/v1/adm/kill\")"),
        "{entries:#?}"
    );
    check(
        &[
            ("go.mod", "module x\n"),
            ("c.go", client),
            (
                "main.go",
                "package main
import (\"net/http\"; \"github.com/gorilla/mux\")
func users(w http.ResponseWriter, r *http.Request) {}
func main() {
\tr := mux.NewRouter()
\ts := r.PathPrefix(\"/api/v1\").Subrouter()
\ts.HandleFunc(\"/users\", users).Methods(\"GET\")
}
",
            ),
        ],
        &["c1 -> users"],
    );
}

#[test]
fn rust_nests_and_scopes() {
    check(
        &[
            (
                "Cargo.toml",
                "[package]\nname = \"x\"\n[dependencies]\naxum = \"0.7\"\n",
            ),
            (
                "src/main.rs",
                "use axum::{routing::get, Router};
mod deals;
async fn users() {}
async fn plain() {}
fn main() {
    let api = Router::new().route(\"/users\", get(users));
    let app = Router::new()
        .route(\"/plain\", get(plain))
        .nest(\"/api\", api)
        .nest(\"/deals\", deals::router());
}
",
            ),
            (
                "src/deals.rs",
                "use axum::{routing::get, Router};
async fn deals() {}
pub fn router() -> Router { Router::new().route(\"/list\", get(deals)) }
",
            ),
            (
                "src/c.rs",
                "async fn c1() { reqwest::get(\"http://localhost/api/users\").await; }
async fn c2() { reqwest::get(\"http://localhost/deals/list\").await; }
async fn c3() { reqwest::get(\"http://localhost/plain\").await; }
async fn c4() { reqwest::get(\"http://localhost/users\").await; }
use reqwest;
",
            ),
        ],
        &["c1 -> users", "c2 -> deals", "c3 -> plain"],
    );
    let entries = check(
        &[
            (
                "Cargo.toml",
                "[package]\nname = \"x\"\n[dependencies]\nactix-web = \"4\"\n",
            ),
            (
                "src/main.rs",
                "use actix_web::{get, web, App};
#[get(\"/{id}\")]
async fn todo(id: web::Path<i32>) -> String { String::new() }
fn main() {
    // The scope's own path.
    App::new().service(web::scope(\"/api\").service(
        web::scope(\"/todos\")
            .wrap(1)
            .service(todo),
    ));
}
async fn c1() { reqwest::get(\"http://localhost/api/todos/4\").await; }
use reqwest;
",
            ),
        ],
        &["c1 -> todo"],
    );
    assert!(entries.contains("get(\"/api/todos/{id}\")"), "{entries:#?}");
}

#[test]
fn ktor_routes_nest() {
    check(
        &[(
            "App.kt",
            "package p
import io.ktor.server.routing.*
import io.ktor.server.application.*
import io.ktor.client.*
import io.ktor.client.request.*
fun list() {}
const val API = \"/api\"
fun Application.m() {
    routing {
        route(API + \"/v1\") {
            route(\"/users\") {
                get(\"/list\") { list() }
            }
        }
    }
}
suspend fun c1(client: HttpClient) { client.get(\"http://localhost/api/v1/users/list\") }
suspend fun c2(client: HttpClient) { client.get(\"http://localhost/list\") }
",
        )],
        &["c1 -> handler_at_12"],
    );
}

/// `[ApiV1]`, a `RouteAttribute` of the project's own.
#[test]
fn csharp_route_attributes_of_the_project() {
    check(
        &[
            (
                "Attr.cs",
                "using Microsoft.AspNetCore.Mvc;
namespace N {
  public class ApiV1Attribute : RouteAttribute {
    private const string ApiBase = \"api/v1/[controller]\";
    public ApiV1Attribute() : base(ApiBase) {}
  }
}
",
            ),
            (
                "C.cs",
                "using Microsoft.AspNetCore.Mvc;
namespace N {
  [ApiV1]
  [ApiController]
  public class IdentityController : ControllerBase {
    [HttpGet(\"claims\")]
    public string Claims() { return \"\"; }
  }
}
",
            ),
            (
                "Client.cs",
                "using System.Net.Http;
namespace N {
  class Cl {
    HttpClient client;
    void C1() { client.GetAsync(\"/api/v1/Identity/claims\"); }
    void C2() { client.GetAsync(\"/claims\"); }
  }
}
",
            ),
        ],
        &["C1 -> Claims"],
    );
}

/// The group's options hold a nested array before the prefix.
#[test]
fn laravel_group_options_are_read_whole() {
    let entries = check(
        &[
            (
                "routes/api.php",
                "<?php
use Illuminate\\Support\\Facades\\Route;
use App\\UserController;
Route::group(['middleware' => ['auth:sanctum', 'x'], 'prefix' => 'v1'], function () {
    // The team's users.
    Route::get('/users', [UserController::class, 'index']);
});
",
            ),
            (
                "app/Prov.php",
                "<?php
use Illuminate\\Support\\Facades\\Route;
class Prov { function boot() { Route::middleware('api')->prefix('api')->group(base_path('routes/api.php')); } }
",
            ),
            (
                "app/UserController.php",
                "<?php
namespace App;
class UserController { public function index() {} }
",
            ),
            (
                "tests/C.php",
                "<?php
use Illuminate\\Foundation\\Testing\\TestCase;
class CTest extends TestCase {
  function c1() { $this->getJson('/api/v1/users'); }
  function c2() { $this->getJson('/api/users'); }
}
",
            ),
        ],
        &["c1 -> index"],
    );
    assert!(entries.contains("get(\"/api/v1/users\")"), "{entries:#?}");
}

/// Rails takes a format on the last segment and serves an optional scope
/// with and without it; its request specs are clients.
#[test]
fn rails_formats_optional_scopes_and_request_specs() {
    check(
        &[
            ("config/application.rb", "require \"rails/all\"\n"),
            (
                "config/routes.rb",
                "Rails.application.routes.draw do
  get \"/users/:id/card\", to: \"users#card\"
  post \"/users/kill\", to: \"users#kill\"
  scope \"(:locale)\" do
    get \"/about/us\", to: \"users#about\"
  end
end
",
            ),
            (
                "app/controllers/users_controller.rb",
                "class UsersController < ApplicationController
  def card; end
  def kill; end
  def about; end
end
",
            ),
            (
                "spec/a_spec.rb",
                "require \"rails_helper\"
def a; get \"/users/3/card.json\", headers: {}; end
def b; post \"/users/kill\"; end
def c; get \"/about/us\"; end
def d; get \"/users/kill\"; end
",
            ),
            (
                "app/javascript/c.js",
                "export const c1 = (id) => fetch(`/users/${id}/card.json`);\n",
            ),
        ],
        &["a -> card", "b -> kill", "c -> about", "c1 -> card"],
    );
}

/// Two methods of one class serving one path are one route to choose
/// from; a client's proxy interface serves nothing.
#[test]
fn jax_rs_overloads_and_proxy_interfaces() {
    check(
        &[
            (
                "A.java",
                "package p;
import jakarta.ws.rs.*;
@Path(\"/agents\")
class Agents {
  @GET @Path(\"/{id}/version\") public String version(String id) { return \"\"; }
  @POST @Path(\"/{id}/start\") public String start(String id) { return \"\"; }
  @POST @Path(\"/{id}/start\") public String startWith(String id, String b) { return \"\"; }
}
",
            ),
            (
                "Proxy.java",
                "package p;
import jakarta.ws.rs.*;
interface VersionProxy { @GET @Path(\"/{id}/version\") String proxied(String id); }
",
            ),
            (
                "c.ts",
                "export function c1(api: string, id: string) { return fetch(`${api}/agents/${id}/start`, {method: 'POST'}); }
export function c2(id: string) { return fetch(`/agents/${id}/version`); }
",
            ),
        ],
        &["?c1 -> start", "?c1 -> startWith", "c2 -> version"],
    );
}

/// A composed annotation carrying the prefix, and one built from a
/// constant of the class.
#[test]
fn spring_prefixes_through_annotations_and_constants() {
    check(
        &[
            (
                "ApiV1.java",
                "package p;
import org.springframework.web.bind.annotation.*;
@RestController
@RequestMapping(\"/api/v1\")
public @interface ApiV1 {}
",
            ),
            (
                "U.java",
                "package p;
import org.springframework.web.bind.annotation.*;
@ApiV1
public class UserController {
  @GetMapping(\"/users\") public String users() { return \"\"; }
}
",
            ),
            (
                "K.java",
                "package p;
import org.springframework.web.bind.annotation.*;
@RestController
@RequestMapping(K.BASE + \"/keys\")
public class K {
  static final String BASE = \"/k\";
  @GetMapping(\"/all\") public String keys() { return \"\"; }
}
",
            ),
            (
                "c.ts",
                "export function c1() { return fetch('/api/v1/users'); }
export function c2() { return fetch('/k/keys/all'); }
export function c3() { return fetch('/users'); }
",
            ),
        ],
        &["c1 -> users", "c2 -> keys"],
    );
}

/// A FastAPI router with its own prefix, mounted under another, is served
/// under both: in one file or two, through a router between them, and at the
/// router's own path when it is mounted at several places.
#[test]
fn a_routers_own_prefix_is_kept_under_its_mount() {
    let entries = check(
        &[
            (
                "main.py",
                "from fastapi import FastAPI, APIRouter
from app import users
from app.api import api
app = FastAPI()
app.include_router(users.router, prefix=\"/api/v1\")
app.include_router(api, prefix=\"/n\")
u = APIRouter(prefix=\"/u\")
@u.get(\"/me\")
def me(): ...
inner = APIRouter()
inner.include_router(u)
app.include_router(inner, prefix=\"/in\")
tw = APIRouter(prefix=\"/tw\")
@tw.get(\"/x\")
def twice(): ...
app.include_router(tw, prefix=\"/a\")
app.include_router(tw, prefix=\"/b\")
bare = APIRouter(prefix=\"/bare\")
@bare.get(\"/x\")
def bared(): ...
app.include_router(bare)
app.include_router(bare, prefix=\"/v1\")
only = APIRouter(prefix=\"/only\")
@only.get(\"/x\")
def onlyx(): ...
app.include_router(only)
unk = APIRouter(prefix=\"/unk\")
@unk.get(\"/x\")
def unkx(): ...
app.include_router(unk, prefix=settings.P)
",
            ),
            ("app/__init__.py", ""),
            (
                "app/api.py",
                "from fastapi import APIRouter
from app import deep
api = APIRouter()
api.include_router(deep.router)
",
            ),
            (
                "app/deep.py",
                "from fastapi import APIRouter
router = APIRouter(prefix=\"/deep\")
@router.get(\"/me\")
def dme(): ...
",
            ),
            (
                "app/users.py",
                "from fastapi import APIRouter
router = APIRouter(prefix=\"/users\")
@router.get(\"/me\")
def ume(): ...
",
            ),
        ],
        &[],
    );
    for route in [
        r#"get("/in/u/me")"#,
        r#"get("/api/v1/users/me")"#,
        r#"get("/n/deep/me")"#,
        r#"get("/a/tw/x")"#,
        r#"get("/b/tw/x")"#,
        r#"get("/v1/bare/x")"#,
        r#"get("/only/x")"#,
    ] {
        assert!(entries.contains(route), "{route}: {entries:#?}");
    }
    check(
        &[
            (
                "main.py",
                "from fastapi import FastAPI, APIRouter
app = FastAPI()
u = APIRouter(prefix=\"/users\")
@u.get(\"/me\")
def me(): ...
app.include_router(u, prefix=\"/a\")
app.include_router(u, prefix=\"/b\")
",
            ),
            (
                "c.py",
                "import httpx
def c1(): return httpx.get('http://localhost/a/users/me')
def c2(): return httpx.get('http://localhost/b/users/me')
def c3(): return httpx.get('http://localhost/me')
def c4(): return httpx.get('http://localhost/a/me')
",
            ),
        ],
        &["c1 -> me", "c2 -> me"],
    );
}

/// Flask: the prefix given at registration stands in for the blueprint's
/// own; a parent blueprint's is joined to it.
#[test]
fn a_registered_blueprints_prefix_replaces_its_own() {
    let entries = check(
        &[
            (
                "main.py",
                "from flask import Flask, Blueprint
from app.users import users
from app.kept import kept
app = Flask(__name__)
a = Blueprint(\"a\", __name__, url_prefix=\"/own\")
@a.route(\"/me\")
def replaced(): ...
app.register_blueprint(a, url_prefix=\"/mnt\")
b = Blueprint(\"b\", __name__, url_prefix=\"/own2\")
@b.route(\"/me\")
def ownonly(): ...
app.register_blueprint(b)
p = Blueprint(\"p\", __name__, url_prefix=\"/parent\")
c = Blueprint(\"c\", __name__, url_prefix=\"/child\")
@c.route(\"/me\")
def nested(): ...
p.register_blueprint(c)
app.register_blueprint(p)
app.register_blueprint(users, url_prefix=\"/m\")
app.register_blueprint(kept)
",
            ),
            ("app/__init__.py", ""),
            (
                "app/kept.py",
                "from flask import Blueprint
kept = Blueprint(\"kept\", __name__, url_prefix=\"/kept\")
@kept.route(\"/me\")
def xkept(): ...
",
            ),
            (
                "app/users.py",
                "from flask import Blueprint
users = Blueprint(\"users\", __name__, url_prefix=\"/own\")
@users.route(\"/me\")
def xreplaced(): ...
",
            ),
        ],
        &[],
    );
    for route in [
        r#"route("/mnt/me")"#,
        r#"route("/own2/me")"#,
        r#"route("/parent/child/me")"#,
        r#"route("/m/me")"#,
        r#"route("/kept/me")"#,
    ] {
        assert!(entries.contains(route), "{route}: {entries:#?}");
    }
}

#[test]
fn hono_and_koa_router_prefixes_are_kept_under_mounts() {
    let entries = check(
        &[(
            "s.ts",
            "import { Hono } from 'hono';
const app = new Hono().basePath('/api');
const sub = new Hono().basePath('/users');
function me(c: any) {}
function top(c: any) {}
sub.get('/me', me);
app.get('/top', top);
app.route('/v1', sub);
export default app;
",
        )],
        &[],
    );
    assert!(
        entries.contains(r#"get("/api/v1/users/me")"#),
        "{entries:#?}"
    );
    assert!(entries.contains(r#"get("/api/top")"#), "{entries:#?}");
    let entries = check(
        &[(
            "s.js",
            "const Koa = require('koa');
const Router = require('koa-router');
const app = new Koa();
const api = new Router({ prefix: '/api' });
const router = new Router({ prefix: '/users' });
function me(ctx) {}
function top(ctx) {}
router.get('/me', me);
api.get('/top', top);
api.use('/v1', router.routes(), router.allowedMethods());
app.use(api.routes());
",
        )],
        &[],
    );
    assert!(
        entries.contains(r#"get("/api/v1/users/me")"#),
        "{entries:#?}"
    );
    assert!(entries.contains(r#"get("/api/top")"#), "{entries:#?}");
}

/// `r.use(x.routes())` mounts at no path, and `x.prefix('/p')` sets one.
#[test]
fn a_koa_router_mounted_at_no_path_keeps_both_prefixes() {
    let entries = check(
        &[(
            "s.js",
            "const Koa = require('koa');
const Router = require('koa-router');
const app = new Koa();
const router = new Router({ prefix: '/r' });
const api = new Router();
api.prefix('/a');
function x(ctx) {}
api.get('/x', x);
router.use(api.routes());
app.use(router.routes());
",
        )],
        &[],
    );
    assert!(entries.contains("get(\"/r/a/x\")"), "{entries:#?}");
}

/// Groups in groups, nests in nests and scopes in scopes.
#[test]
fn nested_groups_compose() {
    let entries = check(
        &[(
            "s.js",
            "const Fastify = require('fastify');
const fastify = Fastify();
async function me(req, r) {}
async function users(app) { 
  app.get('/me', me);
}
async function v1(app) {
  app.register(users, { prefix: '/users' });
}
async function api(app) {
  app.register(v1, { prefix: '/v1' });
}
fastify.register(api, { prefix: '/api' });
",
        )],
        &[],
    );
    assert!(
        entries.contains(r#"get("/api/v1/users/me")"#),
        "{entries:#?}"
    );
    let entries = check(
        &[
            (
                "Cargo.toml",
                "[package]
name=\"x\"
[dependencies]
axum=\"0.7\"
",
            ),
            (
                "src/main.rs",
                "use axum::{routing::get, Router};
async fn me() {}
async fn h() {}
fn leaf() -> Router {
    Router::new().route(\"/h\", get(h))
}
fn main() {
    let users = Router::new().route(\"/me\", get(me));
    let v1 = Router::new().nest(\"/users\", users).nest(\"/leaf\", leaf());
    let app = Router::new().nest(\"/api\", v1);
}
",
            ),
        ],
        &[],
    );
    assert!(entries.contains(r#"get("/api/users/me")"#), "{entries:#?}");
    assert!(entries.contains(r#"get("/api/leaf/h")"#), "{entries:#?}");
    let entries = check(
        &[(
            "src/main.rs",
            "use actix_web::{web, App, HttpServer};
async fn me() -> String { String::new() }
async fn top() -> String { String::new() }
fn cfg(c: &mut web::ServiceConfig) {
    c.service(web::scope(\"/users\").route(\"/me\", web::get().to(me)));
}
fn main() {
    App::new().service(
        web::scope(\"/api\")
            .route(\"/top\", web::get().to(top))
            .service(web::scope(\"/v1\").configure(cfg)),
    );
}
",
        )],
        &[],
    );
    assert!(
        entries.contains(r#"to("/api/v1/users/me")"#),
        "{entries:#?}"
    );
    assert!(entries.contains(r#"to("/api/top")"#), "{entries:#?}");
    let entries = check(
        &[(
            "gin.go",
            "package main
import \"github.com/gin-gonic/gin\"
func me(c *gin.Context) {}
func main() {
	r := gin.Default()
	api := r.Group(\"/api\")
	v1 := api.Group(\"/v1\")
	u := v1.Group(\"/users\")
	{
		u.GET(\"/me\", me)
	}
}
",
        )],
        &[],
    );
    assert!(
        entries.contains(r#"get("/api/v1/users/me")"#),
        "{entries:#?}"
    );
    let entries = check(
        &[(
            "echo.go",
            "package main
import \"github.com/labstack/echo/v4\"
func me(c echo.Context) error { return nil }
func main() {
	e := echo.New()
	api := e.Group(\"/api\")
	v1 := api.Group(\"/v1\")
	v1.GET(\"/me\", me)
}
",
        )],
        &[],
    );
    assert!(entries.contains(r#"get("/api/v1/me")"#), "{entries:#?}");
    let entries = check(
        &[
            (
                "manage.py",
                "import django
",
            ),
            (
                "api/urls.py",
                "from django.urls import path, include
urlpatterns = [path(\"users/\", include(\"users.urls\"))]
",
            ),
            (
                "proj/urls.py",
                "from django.urls import path, include
urlpatterns = [path(\"api/\", include(\"api.urls\"))]
",
            ),
            (
                "users/urls.py",
                "from django.urls import path
from users import views
urlpatterns = [path(\"me/\", views.me)]
",
            ),
            (
                "users/views.py",
                "def me(request): ...
",
            ),
        ],
        &[],
    );
    assert!(
        entries.contains(r#"path("/api/users/me/")"#),
        "{entries:#?}"
    );
}

/// A helper's `router` parameter is not the import a file renames, and a
/// router mounted bare on one with its own prefix is served under it.
#[test]
fn a_renamed_import_is_not_the_parameter_of_the_same_name() {
    let entries = check(
        &[
            (
                "main.py",
                "from fastapi import APIRouter, FastAPI
from app.admin.router import router as admin_router
def scoped(app, router):
    app.include_router(router)
    app.include_router(router, prefix=\"/w/{w}\")
def create():
    app = FastAPI()
    app.include_router(admin_router)
",
            ),
            ("app/__init__.py", ""),
            ("app/admin/__init__.py", ""),
            (
                "app/admin/router.py",
                "from fastapi import APIRouter
from app.admin.tiers import router as tiers_router
router = APIRouter(prefix=\"/admin\")
router.include_router(tiers_router)
",
            ),
            (
                "tests/test_tiers.py",
                "from fastapi import FastAPI
from app.admin.tiers import router
def test_tier():
    app = FastAPI()
    app.include_router(router)
",
            ),
            (
                "app/admin/tiers.py",
                "from fastapi import APIRouter
router = APIRouter(prefix=\"/tiers\")
@router.get(\"/x\")
def tier(): ...
",
            ),
        ],
        &[],
    );
    assert!(entries.contains("get(\"/admin/tiers/x\")"), "{entries:#?}");
}

/// `scoped(app, users_router)`, where `scoped` mounts its parameter.
#[test]
fn a_helper_that_mounts_its_parameter_mounts_what_it_is_given() {
    let entries = check(
        &[
            (
                "main.py",
                "from fastapi import APIRouter, FastAPI
from app.users import router as users_router
from app.items import router as items_router
def scoped(app: FastAPI, router: APIRouter) -> None:
    app.include_router(router, include_in_schema=False)
    app.include_router(
        router,
        prefix=\"/w/{w}\",
    )
def create():
    app = FastAPI()
    scoped(app, users_router)
    app.include_router(items_router)
",
            ),
            ("app/__init__.py", ""),
            (
                "app/users.py",
                "from fastapi import APIRouter
router = APIRouter(prefix=\"/users\")
@router.get(\"/me\")
def me(): ...
",
            ),
            (
                "app/items.py",
                "from fastapi import APIRouter
router = APIRouter(prefix=\"/items\")
@router.get(\"/all\")
def items(): ...
",
            ),
            (
                "c.py",
                "import httpx
def c1(): return httpx.get('http://localhost/w/3/users/me')
def c2(): return httpx.get('http://localhost/users/me')
def c3(): return httpx.get('http://localhost/items/all')
def c4(): return httpx.get('http://localhost/me')
",
            ),
        ],
        &["c1 -> me", "c2 -> me", "c3 -> items"],
    );
    assert!(
        entries.contains(r#"get("/w/{w}/users/me")"#),
        "{entries:#?}"
    );
    assert!(entries.contains(r#"get("/items/all")"#), "{entries:#?}");
}

/// Two routers of one file, one of them mounted under a prefix: the other
/// keeps its own path, followed through a router between them too.
#[test]
fn a_mount_of_one_router_leaves_its_neighbour_alone() {
    let entries = check(
        &[
            (
                "main.py",
                "from fastapi import FastAPI
from app.secrets import router as secrets_router
from app.secrets import org_router as org_secrets_router
from app import plain
app = FastAPI()
app.include_router(secrets_router, prefix=\"/w/{w}\")
app.include_router(org_secrets_router)
app.include_router(plain.one, prefix=\"/one\")
app.include_router(plain.two, prefix=\"/two\")
",
            ),
            ("app/__init__.py", ""),
            (
                "app/secrets.py",
                "from fastapi import APIRouter
router = APIRouter(prefix=\"/secrets\")
org_router = APIRouter(prefix=\"/org\")
@router.get(\"/a\")
def a(): ...
@org_router.get(\"/b\")
def b(): ...
",
            ),
            (
                "app/plain.py",
                "from fastapi import APIRouter
one = APIRouter()
two = APIRouter()
@one.get(\"/x\")
def x1(): ...
@two.get(\"/x\")
def x2(): ...
",
            ),
            (
                "c.py",
                "import httpx
def c1(): return httpx.get('http://localhost/w/3/secrets/a')
def c2(): return httpx.get('http://localhost/org/b')
def c4(): return httpx.get('http://localhost/one/x')
def c5(): return httpx.get('http://localhost/two/x')
",
            ),
        ],
        &["c1 -> a", "c2 -> b", "c4 -> x1", "c5 -> x2"],
    );
    for route in [
        r#"get("/w/{w}/secrets/a")"#,
        r#"get("/org/b")"#,
        r#"get("/one/x")"#,
        r#"get("/two/x")"#,
    ] {
        assert!(entries.contains(route), "{route}: {entries:#?}");
    }
}

/// A Python router other files mount at two prefixes has a route under
/// each; a test's own mount is no place of the program's.
#[test]
fn a_python_router_mounted_twice_has_a_route_under_each_prefix() {
    let routes = "from fastapi import APIRouter
router = APIRouter(prefix=\"/items\")
@router.get(\"/list\")
def lst(): ...
";
    let entries = check(
        &[
            ("routes.py", routes),
            (
                "main.py",
                "from fastapi import FastAPI
from routes import router
app = FastAPI()
app.include_router(router, prefix=\"/v1\")
app.include_router(router, prefix=\"/v2\")
",
            ),
            (
                "tests/test_routes.py",
                "from fastapi import FastAPI
from routes import router
app = FastAPI()
app.include_router(router, prefix=\"/scratch\")
",
            ),
        ],
        &[],
    );
    let want: BTreeSet<String> = [r#"get("/v1/items/list")"#, r#"get("/v2/items/list")"#]
        .map(str::to_string)
        .into();
    assert_eq!(entries, want);
}

/// A place the tree does not write hides none of those it does.
#[test]
fn a_python_router_keeps_its_written_places_beside_an_unknown_one() {
    let entries = check(
        &[
            (
                "routes.py",
                "from fastapi import APIRouter
router = APIRouter(prefix=\"/items\")
@router.get(\"/list\")
def lst(): ...
",
            ),
            (
                "main.py",
                "from fastapi import FastAPI
from conf import settings
from routes import router
app = FastAPI()
app.include_router(router, prefix=\"/v1\")
app.include_router(router, prefix=\"/v2\")
app.include_router(router, prefix=settings.prefix)
",
            ),
        ],
        &[],
    );
    let want: BTreeSet<String> = [r#"get("/v1/items/list")"#, r#"get("/v2/items/list")"#]
        .map(str::to_string)
        .into();
    assert_eq!(entries, want);
}

/// FastAPI joins a router's prefix and a route's path as text.
#[test]
fn a_fastapi_path_with_no_slash_is_joined_as_text() {
    let entries = check(
        &[
            (
                "m.py",
                "from fastapi import APIRouter
r = APIRouter(prefix=\"/skills\")
@r.post(\":upload\")
def upload(): ...
",
            ),
            (
                "main.py",
                "from fastapi import FastAPI
from m import r
app = FastAPI()
app.include_router(r, prefix=\"/api\")
",
            ),
            (
                "c.py",
                "import httpx
def c1(): return httpx.post('http://localhost/api/skills:upload')
def c2(): return httpx.post('http://localhost/api/skills/upload')
",
            ),
        ],
        &["c1 -> upload"],
    );
    assert!(
        entries.contains(r#"post("/api/skills:upload")"#),
        "{entries:#?}"
    );
}

/// The base of a Python client's URL is read from the file that declares it.
#[test]
fn a_python_clients_base_is_read_from_the_file_it_imports() {
    check(
        &[
            (
                "base.py",
                "BASE_URL = \"http://localhost:8000/api\"
OTHER = \"https://api.example.com/api\"
",
            ),
            (
                "c.py",
                "import requests
import base
from base import BASE_URL, OTHER as ELSEWHERE
def c1(): requests.get(f\"{BASE_URL}/users\")
def c2(): requests.get(BASE_URL + \"/users\")
def c3(): requests.get(f\"{base.BASE_URL}/users\")
def c4(): requests.get(f\"{ELSEWHERE}/users\")
def c5(BASE_URL): requests.get(f\"{BASE_URL}/users\")
",
            ),
            (
                "s.py",
                "from flask import Flask
app = Flask(__name__)
@app.get(\"/api/users\")
def users(): ...
",
            ),
        ],
        &["c1 -> users", "c2 -> users", "c3 -> users"],
    );
}

/// A helper of another file mounts what each call hands it.
#[test]
fn a_mounting_helper_is_followed_from_the_files_that_import_it() {
    let router = |name: &str| {
        format!(
            "from fastapi import APIRouter
router = APIRouter()
@router.get(\"/{name}\")
def {name}(): ...
"
        )
    };
    let entries = check(
        &[
            (
                "app/setup.py",
                "def mount(app, r):
    app.include_router(r, prefix=\"/v1\")
",
            ),
            ("app/__init__.py", ""),
            ("app/users.py", &router("users")),
            ("app/items.py", &router("items")),
            ("app/plain.py", &router("plain")),
            (
                "main.py",
                "from fastapi import FastAPI
from app.setup import mount as attach
from app import setup, plain
from app.users import router
from app.items import router as items_router
app = FastAPI()
attach(app, router)
setup.mount(app, r=items_router)
app.include_router(plain.router)
",
            ),
        ],
        &[],
    );
    let want: BTreeSet<String> = [
        r#"get("/v1/users")"#,
        r#"get("/v1/items")"#,
        r#"get("/plain")"#,
    ]
    .map(str::to_string)
    .into();
    assert_eq!(entries, want);
}

/// A Python marker listing several methods serves those and no other.
#[test]
fn a_python_route_listing_methods_serves_those() {
    check(
        &[
            (
                "v.py",
                "from flask_appbuilder import BaseView, expose
class V(BaseView):
    @expose(\"/api/multi\", methods=[\"GET\", \"POST\"])
    def multi(self): ...
    @expose(\"/api/pair\", methods=(\"PUT\", \"DELETE\"))
    def pair(self): ...
    @expose(\"/api/computed\", methods=[\"GET\", EXTRA])
    def computed(self): ...
",
            ),
            (
                "c.py",
                "import requests
B = \"http://localhost\"
def c1(): requests.get(B + \"/api/multi\")
def c2(): requests.post(B + \"/api/multi\")
def c3(): requests.delete(B + \"/api/multi\")
def c4(): requests.delete(B + \"/api/pair\")
def c5(): requests.get(B + \"/api/pair\")
def c6(): requests.delete(B + \"/api/computed\")
def c7(m): requests.request(m, B + \"/api/multi\")
",
            ),
        ],
        &[
            "c1 -> multi",
            "c2 -> multi",
            "c4 -> pair",
            "c6 -> computed",
            "c7 -> multi",
        ],
    );
}
