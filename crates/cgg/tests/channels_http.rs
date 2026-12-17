//! HTTP client ↔ server links (`frameworks::http`): a client request
//! reaches the route handler serving its method and path, whatever
//! library or language either side uses.

use std::collections::BTreeSet;
use std::fs;
use std::path::Path;

use assert_cmd::prelude::*;
use std::process::Command;
use tempfile::TempDir;

/// `(caller qualified name, callee qualified name)` for every `http`
/// channel edge.
fn http_edges(files: &[(&str, &str)]) -> BTreeSet<(String, String)> {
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
    let qn = |id: &serde_json::Value| -> String {
        g["callables"][id.as_str().unwrap()]["qualified_name"]
            .as_str()
            .unwrap()
            .to_string()
    };
    g["edges"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|e| e["resolver"] == "channel" && e["via"]["family"] == "http")
        .inspect(|e| {
            assert_eq!(e["via"]["kind"], "dispatch");
            assert_eq!(e["confidence"], "low");
        })
        .map(|e| (qn(&e["src"]), qn(&e["dst"])))
        .collect()
}

fn has(edges: &BTreeSet<(String, String)>, from: &str, to: &str) -> bool {
    edges
        .iter()
        .any(|(s, d)| s.ends_with(from) && d.ends_with(to))
}

const EXPRESS: &str = r#"const express = require('express');
const app = express();
const router = express.Router();

function listUsers(req, res) { res.json([]); }
function getUser(req, res) { res.json({}); }
function createUser(req, res) { res.json({}); }

router.get('/users', listUsers);
router.get('/users/:id', getUser);
router.post('/users', createUser);
app.use('/api', router);
"#;

const TS_CLIENT: &str = r#"import axios from 'axios';

const api = axios.create({ baseURL: '/api' });

export async function loadUsers() {
  return api.get('/users');
}

export async function loadUser(id: string) {
  const res = await fetch(`/api/users/${id}`);
  return res.json();
}

export async function saveUser(u: any) {
  return fetch('/api/users', { method: 'POST', body: JSON.stringify(u) });
}

export async function dropUser(id: string) {
  return axios.delete(`/api/users/${id}`);
}
"#;

#[test]
fn typescript_fetch_and_axios_reach_express_routes() {
    let e = http_edges(&[("server/app.js", EXPRESS), ("web/api.ts", TS_CLIENT)]);
    assert!(has(&e, "loadUsers", "listUsers"), "{e:?}");
    // `${id}` meets `:id`; `/api` is a mount point the router does not see.
    assert!(has(&e, "loadUser", "getUser"), "{e:?}");
    // The method comes from the options object.
    assert!(has(&e, "saveUser", "createUser"), "{e:?}");
    assert!(!has(&e, "saveUser", "listUsers"), "{e:?}");
    // No DELETE route serves `/users/:id`.
    assert!(!e.iter().any(|(s, _)| s.ends_with("dropUser")), "{e:?}");
}

const FLASK: &str = r#"from flask import Flask
app = Flask(__name__)

@app.route("/items/<int:item_id>", methods=["GET"])
def get_item(item_id):
    return {}

@app.post("/api/items")
def make_item():
    return {}
"#;

const PY_CLIENT: &str = r#"import requests

BASE = "http://localhost:5000"

def fetch_item(i):
    return requests.get(f"{BASE}/items/{i}").json()

def add_item(x):
    url = BASE + "/api/items"
    return requests.post(url, json=x)

def wrong_method(i):
    return requests.post(f"{BASE}/items/{i}")
"#;

#[test]
fn python_requests_reach_flask_routes() {
    let e = http_edges(&[("app.py", FLASK), ("client.py", PY_CLIENT)]);
    // `{i}` in an f-string meets `<int:item_id>`.
    assert!(has(&e, "client.fetch_item", "app.get_item"), "{e:?}");
    // The URL through a variable built by concatenation.
    assert!(has(&e, "client.add_item", "app.make_item"), "{e:?}");
    // A POST never reaches a GET-only route.
    assert!(!e.iter().any(|(s, _)| s.ends_with("wrong_method")), "{e:?}");
}

const FASTAPI: &str = r#"from fastapi import FastAPI
app = FastAPI()

@app.get("/api/health")
def health():
    return {}

@app.get("/ping")
def ping():
    return {}

@app.put("/orders/{order_id}/status")
def set_status(order_id: int):
    return {}
"#;

const HTTPX_CLIENT: &str = r#"import httpx

async def check(base):
    async with httpx.AsyncClient() as client:
        await client.get(f"{base}/api/health")
        await client.get(f"{base}/ping")
        await client.put(f"{base}/orders/{42}/status", json={})
"#;

#[test]
fn python_httpx_reaches_fastapi_routes() {
    let e = http_edges(&[("api.py", FASTAPI), ("probe.py", HTTPX_CLIENT)]);
    assert!(has(&e, "probe.check", "api.health"), "{e:?}");
    assert!(has(&e, "probe.check", "api.set_status"), "{e:?}");
    // One segment after an unknown base names no route: the base may
    // be a mount the tree does not write.
    assert!(!has(&e, "probe.check", "api.ping"), "{e:?}");
}

const SPRING: &str = r#"package demo;

import org.springframework.web.bind.annotation.*;

@RestController
@RequestMapping("/accounts")
public class AccountController {
    @GetMapping("/{id}")
    public String show(@PathVariable String id) { return id; }

    @PostMapping
    public String create() { return ""; }
}
"#;

const JAVA_CLIENTS: &str = r#"package demo;

import org.springframework.cloud.openfeign.FeignClient;
import org.springframework.web.bind.annotation.*;
import org.springframework.web.client.RestTemplate;

@FeignClient(name = "accounts", path = "/accounts")
public interface AccountsClient {
    @GetMapping("/{id}")
    String fetch(@PathVariable("id") String id);
}

class Caller {
    RestTemplate rest = new RestTemplate();
    String go(String id) {
        return rest.getForObject("http://svc/accounts/" + id, String.class);
    }
    String make() {
        return rest.postForObject("http://svc/accounts", null, String.class);
    }
}
"#;

#[test]
fn java_rest_template_and_feign_reach_spring_routes() {
    let e = http_edges(&[
        ("srv/AccountController.java", SPRING),
        ("cli/AccountsClient.java", JAVA_CLIENTS),
    ]);
    // The class-level `@RequestMapping` prefixes the method's route.
    assert!(has(&e, "Caller.go", "AccountController.show"), "{e:?}");
    // `@PostMapping` with no path is the class prefix itself.
    assert!(has(&e, "Caller.make", "AccountController.create"), "{e:?}");
    // A Feign interface method is the request; it is no server.
    assert!(
        has(&e, "AccountsClient.fetch", "AccountController.show"),
        "{e:?}"
    );
    assert!(
        !e.iter().any(|(_, d)| d.ends_with("AccountsClient.fetch")),
        "{e:?}"
    );
}

const GIN: &str = r#"package main

import (
	"net/http"

	"github.com/gin-gonic/gin"
)

func listOrders(c *gin.Context) {}
func getOrder(c *gin.Context)   {}

func main() {
	r := gin.Default()
	v1 := r.Group("/api/v1")
	v1.GET("/orders", listOrders)
	v1.GET("/orders/:id", getOrder)
	r.Run()
}

func fetchOne(id string) {
	http.Get("http://localhost:8080/api/v1/orders/" + id)
}

func fetchAll() {
	req, _ := http.NewRequest(http.MethodGet, "http://localhost:8080/api/v1/orders", nil)
	_ = req
}
"#;

#[test]
fn go_net_http_reaches_gin_routes() {
    let e = http_edges(&[("main.go", GIN)]);
    assert!(has(&e, "main.fetchOne", "main.getOrder"), "{e:?}");
    assert!(has(&e, "main.fetchAll", "main.listOrders"), "{e:?}");
    // The route registrations themselves are not requests.
    assert!(!e.iter().any(|(s, _)| s.ends_with("main.main")), "{e:?}");
}

const ASPNET: &str = r#"using Microsoft.AspNetCore.Mvc;

namespace Shop.Controllers;

[ApiController]
[Route("api/[controller]")]
public class CatalogController : ControllerBase
{
    [HttpGet("items/{id:int}")]
    public IActionResult GetItem(int id) => Ok();
}
"#;

const CS_CLIENT: &str = r#"using System.Net.Http;

namespace Shop.Web;

public class CatalogService
{
    private readonly HttpClient _http;
    public CatalogService(HttpClient http) { _http = http; }

    public async Task<string> Item(int id)
    {
        return await _http.GetStringAsync($"api/catalog/items/{id}");
    }
}
"#;

#[test]
fn csharp_http_client_reaches_aspnet_controller() {
    let e = http_edges(&[
        ("Api/CatalogController.cs", ASPNET),
        ("Web/CatalogService.cs", CS_CLIENT),
    ]);
    // `[controller]` is the controller's name; `{id:int}` a parameter.
    assert!(
        has(&e, "CatalogService.Item", "CatalogController.GetItem"),
        "{e:?}"
    );
}

#[test]
fn ambiguous_keys_link_nothing() {
    // Two routers serve `/items/:id` under unknown mounts; a client of
    // `/api/items/{}` cannot tell which.
    let server = r#"const express = require('express');
const a = express.Router();
const b = express.Router();
function one(req, res) {}
function two(req, res) {}
a.get('/items/:id', one);
b.get('/items/:id', two);
module.exports = { a, b };
"#;
    let client = r#"export function load(id: string) {
  return fetch(`/api/items/${id}`);
}
"#;
    let e = http_edges(&[("server.js", server), ("client.ts", client)]);
    assert!(e.is_empty(), "{e:?}");
}

/// A suffix match must reach one route, and a route is one
/// registration however many targets it enters: a middleware factory
/// beside the handler (`router.get('/x', requireAuth('admin'), h)`)
/// is entered too, and the client reaches both. Two registrations of
/// the path still link nothing (`ambiguous_keys_link_nothing`).
#[test]
fn a_route_entering_a_middleware_factory_is_one_route() {
    let server = r#"const express = require('express');
const router = express.Router();
function requireAuth(role) {
  return (req, res, next) => { next(); };
}
function getItem(req, res) { res.json({}); }
router.get('/items/:id', requireAuth('admin'), getItem);
module.exports = router;
"#;
    let client = r#"export function loadItem(id: string) {
  return fetch(`${BASE}/items/${id}`);
}
"#;
    let e = http_edges(&[("server/app.js", server), ("web/client.ts", client)]);
    assert!(has(&e, "loadItem", "getItem"), "{e:?}");
    assert!(has(&e, "loadItem", "requireAuth"), "{e:?}");
    let other = r#"const express = require('express');
const r = express.Router();
function otherItem(req, res) {}
r.get('/items/:id', otherItem);
module.exports = r;
"#;
    let e = http_edges(&[
        ("server/app.js", server),
        ("server/other.js", other),
        ("web/client.ts", client),
    ]);
    assert!(e.is_empty(), "{e:?}");
}

#[test]
fn a_client_without_a_matching_server_links_nothing() {
    let e = http_edges(&[("web/api.ts", TS_CLIENT), ("app.py", FLASK)]);
    assert!(e.is_empty(), "{e:?}");
    let e = http_edges(&[("web/api.ts", TS_CLIENT)]);
    assert!(e.is_empty(), "{e:?}");
}

#[test]
fn a_test_files_own_app_serves_that_file_only() {
    let stub = r#"from fastapi import FastAPI
from fastapi.testclient import TestClient

def _make_app():
    app = FastAPI()

    @app.get("/api/models")
    def models_get():
        return []

    return app

def test_stub():
    client = TestClient(_make_app())
    client.get("/api/models")
"#;
    let other = r#"from fastapi.testclient import TestClient

def test_other(client):
    client.get("/api/models")
"#;
    let e = http_edges(&[("tests/test_stub.py", stub), ("tests/test_other.py", other)]);
    assert!(has(&e, "test_stub", "models_get"), "{e:?}");
    assert!(!has(&e, "test_other", "models_get"), "{e:?}");
}

/// A class-based view's `get` and `post` are both entered by one
/// registration (`path('login/', LoginView.as_view())`); a `GET`
/// reaches `get` alone, a `POST` `post` alone.
#[test]
fn a_class_based_views_verb_methods_serve_their_own_method() {
    let views = r#"from django.views import View

class LoginView(View):
    def get(self, request):
        return None

    def post(self, request):
        return None
"#;
    let urls = r#"from django.urls import path
from . import views

urlpatterns = [
    path('login/', views.LoginView.as_view(), name='login'),
]
"#;
    let client = r#"import requests

def show_login():
    return requests.get('http://localhost/login/')

def do_login():
    return requests.post('http://localhost/login/', data={})
"#;
    let e = http_edges(&[
        ("app/views.py", views),
        ("app/urls.py", urls),
        ("app/__init__.py", ""),
        ("client.py", client),
    ]);
    assert!(has(&e, "show_login", "LoginView.get"), "{e:?}");
    assert!(!has(&e, "show_login", "LoginView.post"), "{e:?}");
    assert!(has(&e, "do_login", "LoginView.post"), "{e:?}");
    assert!(!has(&e, "do_login", "LoginView.get"), "{e:?}");
}

/// A resource's responders (`on_get`, `on_post`) answer one method
/// each, as a class-based view's `get` and `post` do.
#[test]
fn a_resources_responders_serve_their_own_method() {
    let app = r#"import falcon

class Images:
    def on_get(self, req, resp):
        pass

    def on_post(self, req, resp):
        pass

app = falcon.App()
app.add_route('/images', Images())
"#;
    let client = r#"import requests

def list_images():
    return requests.get('http://localhost/images')

def upload_image():
    return requests.post('http://localhost/images', data=b'')
"#;
    let e = http_edges(&[("app.py", app), ("client.py", client)]);
    assert!(has(&e, "list_images", "Images.on_get"), "{e:?}");
    assert!(!has(&e, "list_images", "Images.on_post"), "{e:?}");
    assert!(has(&e, "upload_image", "Images.on_post"), "{e:?}");
    assert!(!has(&e, "upload_image", "Images.on_get"), "{e:?}");
}

/// A handler named at a registration binds the definition visible
/// there: each test's `add_api_route("/p", protected_route)` enters its
/// own nested `protected_route`, never the first one in the file, and
/// its client reaches only that one.
#[test]
fn a_registered_name_binds_the_lexically_visible_definition() {
    let tests = r#"from fastapi import FastAPI
from fastapi.testclient import TestClient

def test_first():
    app = FastAPI()

    async def protected_route():
        return None

    app.add_api_route("/first/protected", protected_route)
    client = TestClient(app)
    client.get("/first/protected")

def test_second():
    app = FastAPI()

    async def protected_route():
        return None

    app.add_api_route("/second/protected", protected_route)
    client = TestClient(app)
    client.get("/second/protected")
"#;
    let e = http_edges(&[("tests/test_routes.py", tests)]);
    assert!(
        has(&e, "test_second", "test_second.protected_route"),
        "{e:?}"
    );
    assert!(
        !has(&e, "test_second", "test_first.protected_route"),
        "{e:?}"
    );
    assert!(has(&e, "test_first", "test_first.protected_route"), "{e:?}");
}

/// A client path longer than a route by leading segments reaches it
/// only through a mount the tree writes: `/api/topics` is not a
/// router's bare `/topics` by guess.
#[test]
fn leading_segments_need_a_written_mount() {
    let server = r#"package main

import "github.com/gin-gonic/gin"

func topics(c *gin.Context) {}

func main() {
	r := gin.Default()
	r.GET("/topics", topics)
	r.Run()
}
"#;
    let client = r#"package probe

import "net/http"

func listTopics() {
	http.Get("http://localhost:4161/api/topics")
}
"#;
    let e = http_edges(&[("server/main.go", server), ("probe/probe.go", client)]);
    assert!(e.is_empty(), "{e:?}");
}

/// Routes registered in a group's closure are served under the group's
/// path, nested groups joined: a client of the whole path reaches the
/// handler, one naming only the route's own segment does not.
#[test]
fn closure_groups_are_joined_to_their_routes() {
    let server = r#"package routes

import "gopkg.in/macaron.v1"

func listNotifications(ctx *macaron.Context) {}

func Register(m *macaron.Macaron) {
	m.Group("/api/v1", func() {
		m.Group("/repos", func() {
			m.Get("/notifications", listNotifications)
		})
	})
}
"#;
    let go_client = r#"package probe

import "net/http"

func poll() {
	http.Get("http://localhost:3000/api/v1/repos/notifications")
}
"#;
    let js_client = r#"export async function refresh() {
  return fetch(`${AppSubUrl}/notifications`);
}
"#;
    let e = http_edges(&[
        ("routes/routes.go", server),
        ("probe/probe.go", go_client),
        ("web/notify.js", js_client),
    ]);
    assert!(has(&e, "poll", "listNotifications"), "{e:?}");
    assert!(!e.iter().any(|(s, _)| s.ends_with("refresh")), "{e:?}");
}

/// A router mounted by another file (`app.use('/api', usersRouter)`,
/// the router `require`d from it) serves its routes under the mount.
#[test]
fn a_router_mounted_from_another_file_serves_under_the_mount() {
    let routes = r#"const express = require('express');
const router = express.Router();
function createUser(req, res) { res.json({}); }
router.post('/users', createUser);
module.exports = router;
"#;
    let app = r#"const express = require('express');
const usersRouter = require('./routes/users');
const app = express();
app.use('/api', usersRouter);
"#;
    let client = r#"export function save(u: any) {
  return fetch('/api/users', { method: 'POST', body: JSON.stringify(u) });
}
"#;
    let e = http_edges(&[
        ("server/routes/users.js", routes),
        ("server/app.js", app),
        ("web/save.ts", client),
    ]);
    assert!(has(&e, "save", "createUser"), "{e:?}");
}

/// Laravel prefix groups, written around a closure or loading a routes
/// file, and an ASP.NET Core `MapGroup` held in a variable, serve their
/// routes under the prefix.
#[test]
fn prefix_groups_of_other_frameworks_are_joined() {
    let provider = r#"<?php
namespace App\Providers;

use Illuminate\Support\Facades\Route;

class RouteServiceProvider
{
    public function boot()
    {
        Route::prefix('api')->middleware('api')->group(base_path('routes/api.php'));
    }
}
"#;
    let api = r#"<?php
use Illuminate\Support\Facades\Route;
use App\Http\Controllers\OrderController;

Route::get('orders', [OrderController::class, 'index']);
Route::prefix('admin')->group(function () {
    Route::get('stats', [OrderController::class, 'stats']);
});
"#;
    let controller = r#"<?php
namespace App\Http\Controllers;

class OrderController extends Controller
{
    public function index() {}
    public function stats() {}
}
"#;
    let client = r#"export async function load() {
  await fetch('/api/orders');
  await fetch('/api/admin/stats');
}
"#;
    let e = http_edges(&[
        ("app/Providers/RouteServiceProvider.php", provider),
        ("routes/api.php", api),
        ("app/Http/Controllers/OrderController.php", controller),
        ("resources/js/load.ts", client),
    ]);
    assert!(has(&e, "load", "OrderController::index"), "{e:?}");
    assert!(has(&e, "load", "OrderController::stats"), "{e:?}");

    let program = r#"using Microsoft.AspNetCore.Builder;

var builder = WebApplication.CreateBuilder(args);
var app = builder.Build();
var todos = app.MapGroup("/todos");
todos.MapGet("/{id}", GetTodo);
app.Run();

static IResult GetTodo(int id) => Results.Ok();
"#;
    let ts = r#"export function one(id: string) {
  return fetch(`/todos/${id}`);
}
"#;
    let e = http_edges(&[("Program.cs", program), ("web/todos.ts", ts)]);
    assert!(has(&e, "one", "GetTodo"), "{e:?}");
}

/// A test file registering a route at a computed path
/// (`app.add_api_route(path, boom)`) serves something the linker cannot
/// read: its literal routes answer only clients in the test that
/// registers them, never a helper elsewhere that may call the computed one.
#[test]
fn a_test_server_with_a_computed_route_answers_nothing_by_guess() {
    let tests = r#"from fastapi import FastAPI
from fastapi.testclient import TestClient

def _build_app(path="/boom"):
    app = FastAPI()

    async def boom():
        return None

    app.add_api_route(path, boom, methods=["GET"])
    return app

def _get():
    return TestClient(_build_app()).get("/boom")

def test_literal():
    app = FastAPI()

    async def boom():
        return None

    app.add_api_route("/boom", boom, methods=["GET"])
    TestClient(app).get("/boom")
"#;
    let e = http_edges(&[("tests/test_handlers.py", tests)]);
    assert!(!has(&e, "_get", "boom"), "{e:?}");
    assert!(has(&e, "test_literal", "test_literal.boom"), "{e:?}");
}

/// A router built with its own prefix (`APIRouter(prefix="/api/models")`)
/// and mounted by another file under another (`include_router(r,
/// prefix="/v2")`), and a NestJS application-wide prefix with URI
/// versioning, are joined to their routes.
#[test]
fn router_prefixes_and_global_prefixes_are_joined() {
    let models = r#"from fastapi import APIRouter

router = APIRouter(prefix="/api/models", tags=["models"])

@router.get("")
def list_models():
    return []
"#;
    let app = r#"from fastapi import FastAPI
from app.routers import models

app = FastAPI()
app.include_router(models.router, prefix="/v2")
"#;
    let client = r#"import httpx

def fetch_models(base):
    return httpx.get(f"{base}/api/models")

def fetch_v2(base):
    return httpx.get("http://localhost:8000/v2/api/models")
"#;
    let e = http_edges(&[
        ("app/routers/models.py", models),
        ("app/main.py", app),
        ("probe.py", client),
    ]);
    assert!(has(&e, "fetch_models", "list_models"), "{e:?}");
    assert!(has(&e, "fetch_v2", "list_models"), "{e:?}");

    let main = r#"import { NestFactory } from '@nestjs/core';
import { VersioningType } from '@nestjs/common';
import { AppModule } from './app.module';

async function bootstrap() {
  const app = await NestFactory.create(AppModule);
  app.enableVersioning({ defaultVersion: '1', type: VersioningType.URI });
  app.setGlobalPrefix('api');
  await app.listen(3000);
}
bootstrap();
"#;
    let controller = r#"import { Controller, Get } from '@nestjs/common';

@Controller('platform')
export class PlatformController {
  @Get()
  public getPlatforms() {
    return [];
  }
}
"#;
    let web = r#"export function platforms(http: any) {
  return http.get('/api/v1/platform');
}
"#;
    let e = http_edges(&[
        ("apps/api/src/main.ts", main),
        ("apps/api/src/platform/platform.controller.ts", controller),
        ("apps/client/src/data.ts", web),
    ]);
    assert!(has(&e, "platforms", "getPlatforms"), "{e:?}");
}

/// Routes under a group whose path is computed (`r.Group(conf.BaseUri(
/// "/api/v1"))`) have no path the linker knows: no client reaches them by
/// a guess at one.
#[test]
fn routes_under_a_computed_group_are_not_guessed() {
    let server = r#"package server

import "github.com/gin-gonic/gin"

func register(r *gin.Engine, conf Config) {
	api := r.Group(conf.BaseUri("/api/v1"))
	api.GET("/albums", listAlbums)
}

func listAlbums(c *gin.Context) {}
"#;
    let client = r#"package server

import "net/http"

func probe() {
	http.Get("http://localhost/api/v1/albums")
}
"#;
    let e = http_edges(&[("server/routes.go", server), ("server/probe.go", client)]);
    assert!(e.is_empty(), "{e:?}");
}

/// A handler argument named like a function but bound to a parameter or
/// local in scope (`handleSettings(store)` handing over a variable
/// `store`) is that value, never the function: the route's entry does
/// not reach it.
#[test]
fn a_registered_value_bound_to_a_local_is_not_a_function() {
    let tmp = TempDir::new().unwrap();
    fs::write(
        tmp.path().join("server.go"),
        r#"package api

import "github.com/gin-gonic/gin"

type cache struct{}

func (c *cache) store(k string) {}

func register(r *gin.Engine, store Store) {
	r.GET("/settings", auth(store), handleSettings(store))
}

func auth(s Store) gin.HandlerFunc { return nil }
func handleSettings(s Store) gin.HandlerFunc { return nil }
"#,
    )
    .unwrap();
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
    let qn = |id: &serde_json::Value| -> String {
        g["callables"][id.as_str().unwrap()]["qualified_name"]
            .as_str()
            .unwrap()
            .to_string()
    };
    let entry_targets: Vec<String> = g["edges"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|e| qn(&e["src"]).starts_with("<framework-entry>"))
        .map(|e| qn(&e["dst"]))
        .collect();
    assert!(
        !entry_targets.iter().any(|t| t.ends_with("store")),
        "{entry_targets:?}"
    );
}

/// A prefix named by a module constant (`APIRouter(prefix=SCIM_PREFIX)`)
/// and a router of a prefixed router (`router.include_router(users_router)`
/// under `APIRouter(prefix="/admin")`) are joined, so two `…/users/{}`
/// routes are told apart by the client's full path; a regex match's
/// `.group(1)` is no route group.
#[test]
fn constant_prefixes_and_nested_routers_are_joined() {
    let scim = r#"import re
from fastapi import APIRouter

SCIM_PREFIX = "/scim/v2"

router = APIRouter(prefix=SCIM_PREFIX, tags=["scim"])

def parse(value):
    m = re.match(r"(\d+)", value)
    n = m.group(1)
    return n

@router.get("/Users/{resource_id}")
def get_scim_user(resource_id: str):
    return {}
"#;
    let users = r#"from fastapi import APIRouter

router = APIRouter(prefix="/users")

@router.get("/{user_id}")
def get_admin_user(user_id: str):
    return {}
"#;
    let admin = r#"from fastapi import APIRouter
from app.admin.users import router as users_router

router = APIRouter(prefix="/admin")
router.include_router(users_router)
"#;
    let client = r#"import httpx

def fetch_scim(base, rid):
    return httpx.get(f"{base}/scim/v2/Users/{rid}")

def fetch_admin(base, uid):
    return httpx.get(f"{base}/api/admin/users/{uid}")
"#;
    let e = http_edges(&[
        ("app/scim.py", scim),
        ("app/admin/users.py", users),
        ("app/admin/__init__.py", admin),
        ("probe.py", client),
    ]);
    assert!(has(&e, "fetch_scim", "get_scim_user"), "{e:?}");
    assert!(!has(&e, "fetch_scim", "get_admin_user"), "{e:?}");
    assert!(has(&e, "fetch_admin", "get_admin_user"), "{e:?}");
    assert!(!has(&e, "fetch_admin", "get_scim_user"), "{e:?}");
}

/// Two tests of one file each register `/more` on their own app: a
/// client in either reaches its own test's handler.
#[test]
fn a_tests_client_prefers_the_routes_its_own_test_registers() {
    let tests = r#"import flask

def test_dispatching(app, client):
    @app.route("/more", methods=["GET", "POST"])
    def more():
        return "x"

    client.post("/more")

def test_mapping(app, client):
    def more():
        return "y"

    app.add_url_rule("/more", "more", more)
    client.get("/more")
"#;
    let e = http_edges(&[("tests/test_basic.py", tests)]);
    assert!(
        has(&e, "test_dispatching", "test_dispatching.more"),
        "{e:?}"
    );
    assert!(has(&e, "test_mapping", "test_mapping.more"), "{e:?}");
    assert!(!has(&e, "test_dispatching", "test_mapping.more"), "{e:?}");
}
