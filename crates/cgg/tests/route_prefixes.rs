//! Route paths: prefixes composed from nested scopes, includes and
//! mounts (`frameworks::http` joins them before matching clients), and
//! the route forms `route_of`/`capture` read (constants, `""`, path
//! builders, file-system routers).

use std::collections::BTreeSet;
use std::fs;
use std::path::Path;

use assert_cmd::prelude::*;
use std::process::Command;
use tempfile::TempDir;

struct Run {
    /// Entry node qualified names.
    entries: BTreeSet<String>,
    /// `(caller, callee)` qualified names of every `http` channel edge.
    http: BTreeSet<(String, String)>,
}

fn run(files: &[(&str, &str)]) -> Run {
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
    let entries = g["callables"]
        .as_object()
        .unwrap()
        .values()
        .filter(|c| c["synthetic_kind"] == "entry")
        .map(|c| c["qualified_name"].as_str().unwrap().to_string())
        .collect();
    let http = g["edges"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|e| e["resolver"] == "channel" && e["via"]["family"] == "http")
        .map(|e| (qn(&e["src"]), qn(&e["dst"])))
        .collect();
    Run { entries, http }
}

fn has(edges: &BTreeSet<(String, String)>, from: &str, to: &str) -> bool {
    edges
        .iter()
        .any(|(s, d)| s.ends_with(from) && d.ends_with(to))
}

/// Rails `namespace`/`scope` blocks, nested, put their paths before the
/// routes inside them; `scope module:` adds none.
#[test]
fn rails_namespaces_and_scopes_prefix_their_routes() {
    let routes = r#"Rails.application.routes.draw do
  get "/health" => "status#health"
  namespace :api do
    namespace :v1 do
      get "/widgets/:id" => "widgets#show"
      post "widgets" => "widgets#create"
    end
    scope "/legacy" do
      get "/things" => "widgets#legacy"
    end
    scope module: :internal do
      get "/ping" => "widgets#ping"
    end
  end
end
"#;
    let controller = r#"module Api
  module V1
    class WidgetsController < ApplicationController
      def show; end
      def create; end
    end
  end
  class WidgetsController < ApplicationController
    def legacy; end
  end
  module Internal
    class WidgetsController < ApplicationController
      def ping; end
    end
  end
end
"#;
    let client = r#"export async function makeWidget() { return fetch('/api/v1/widgets', { method: 'POST' }); }
export async function legacyThings() { return fetch('/api/legacy/things'); }
export async function ping() { return fetch('/api/ping'); }
export async function wrongPing() { return fetch('/api/v1/ping'); }
"#;
    let r = run(&[
        ("config/application.rb", "require \"rails/all\"\n"),
        ("config/routes.rb", routes),
        ("app/controllers/api/v1/widgets_controller.rb", controller),
        ("app/javascript/client.js", client),
    ]);
    let e = &r.http;
    assert!(has(e, "makeWidget", "WidgetsController::create"), "{e:?}");
    assert!(has(e, "legacyThings", "WidgetsController::legacy"), "{e:?}");
    assert!(
        e.iter()
            .any(|(s, d)| s == "ping" && d.ends_with("WidgetsController::ping")),
        "{e:?}"
    );
    assert!(!e.iter().any(|(s, _)| s.ends_with("wrongPing")), "{e:?}");
}

/// Phoenix `scope "/api", AppWeb do … end`, nested.
#[test]
fn phoenix_scopes_prefix_their_routes() {
    let router = r#"defmodule AppWeb.Router do
  use Phoenix.Router

  scope "/api", AppWeb do
    pipe_through :api
    scope "/admin" do
      post "/reset", UserController, :reset
    end
  end
end
"#;
    let controller = r#"defmodule AppWeb.UserController do
  use Phoenix.Controller
  def reset(conn, _params), do: conn
end
"#;
    let client = "export function reset() { return fetch('/api/admin/reset', { method: 'POST' }); }\n";
    let r = run(&[
        ("lib/app_web/router.ex", router),
        ("lib/app_web/controllers/user_controller.ex", controller),
        ("assets/js/client.js", client),
    ]);
    assert!(
        has(&r.http, "reset", "UserController::reset"),
        "{:?}",
        r.http
    );
}

/// Django `include()`: a dotted urlconf module, nested, and a list
/// written in place.
#[test]
fn django_includes_prefix_the_included_urlconf() {
    let root = r#"from django.urls import path, include
urlpatterns = [
    path('api/', include('shop.urls')),
]
"#;
    let shop = r#"from django.urls import path, include
from . import views
urlpatterns = [
    path('orders/', views.orders),
    path('v2/', include([
        path('items/', views.items),
    ])),
]
"#;
    let views = r#"from django.http import JsonResponse
def orders(request): return JsonResponse({})
def items(request): return JsonResponse({})
"#;
    let client = r#"export async function loadOrders() { return fetch('/api/orders/'); }
export async function loadItems() { return fetch('/api/v2/items/'); }
"#;
    let r = run(&[
        ("proj/urls.py", root),
        ("shop/urls.py", shop),
        ("shop/views.py", views),
        ("web/client.ts", client),
    ]);
    assert!(has(&r.http, "loadOrders", "views.orders"), "{:?}", r.http);
    assert!(has(&r.http, "loadItems", "views.items"), "{:?}", r.http);
}

/// A blueprint registered on a blueprint is served under both prefixes:
/// with two parents mounting same-named children, only the full path
/// tells them apart.
#[test]
fn nested_blueprint_prefixes_compose() {
    let app = r#"from flask import Flask
from app.api import api_bp
from app.admin import admin_bp
app = Flask(__name__)
app.register_blueprint(api_bp, url_prefix='/api')
app.register_blueprint(admin_bp, url_prefix='/admin')
"#;
    let api = r#"from flask import Blueprint
from app.api.users import users_bp
api_bp = Blueprint('api', __name__)
api_bp.register_blueprint(users_bp, url_prefix='/users')
"#;
    let admin = r#"from flask import Blueprint
from app.admin.users import users_bp
admin_bp = Blueprint('admin', __name__)
admin_bp.register_blueprint(users_bp, url_prefix='/users')
"#;
    let api_users = r#"from flask import Blueprint
users_bp = Blueprint('users', __name__)
@users_bp.route('/me')
def me():
    return {}
"#;
    let admin_users = r#"from flask import Blueprint
users_bp = Blueprint('users', __name__)
@users_bp.route('/me')
def admin_me():
    return {}
"#;
    let client = "export async function whoami() { return fetch('/api/users/me'); }\n";
    let r = run(&[
        ("app/__init__.py", app),
        ("app/api/__init__.py", api),
        ("app/admin/__init__.py", admin),
        ("app/api/users.py", api_users),
        ("app/admin/users.py", admin_users),
        ("web/client.ts", client),
    ]);
    assert!(has(&r.http, "whoami", "users.me"), "{:?}", r.http);
    assert!(!has(&r.http, "whoami", "admin_me"), "{:?}", r.http);
}

/// `app.use('/api', require('./sub'))`: a router loaded in place.
#[test]
fn a_router_required_in_place_serves_under_the_mount() {
    let server = r#"const express = require('express');
const app = express();
app.use('/api', require('./sub'));
app.listen(3000);
"#;
    let sub = r#"const express = require('express');
const r = express.Router();
function subThing(req, res) {}
r.get('/thing', subThing);
module.exports = r;
"#;
    let client = "export const s = () => fetch('/api/thing');\n";
    let r = run(&[
        ("server/server.js", server),
        ("server/sub.js", sub),
        ("web/client.ts", client),
    ]);
    assert!(has(&r.http, "s", "subThing"), "{:?}", r.http);
}

/// A route named by a constant of the file, and the empty route of a
/// group (its own path).
#[test]
fn constant_and_empty_routes_have_paths() {
    let server = r#"package main

import "github.com/gin-gonic/gin"

const usersPath = "/users"

func listUsers(c *gin.Context) {}
func rootUsers(c *gin.Context) {}

func main() {
	r := gin.Default()
	api := r.Group("/api")
	api.GET(usersPath, listUsers)
	v := r.Group("/v2/users")
	v.GET("", rootUsers)
	r.Run()
}
"#;
    let client = r#"export const a = () => fetch('/api/users');
export const b = () => fetch('/v2/users');
"#;
    let r = run(&[("main.go", server), ("web/client.ts", client)]);
    assert!(
        r.entries
            .contains("<framework-entry>::network::gin::get(\"/api/users\")"),
        "{:?}",
        r.entries
    );
    assert!(has(&r.http, "a", "listUsers"), "{:?}", r.http);
    assert!(has(&r.http, "b", "rootUsers"), "{:?}", r.http);
}

/// actix-web `web::resource("/x")` names the path of the handlers
/// chained on it, and `web::post().to(h)` the method.
#[test]
fn actix_resources_name_their_handlers_routes() {
    let server = r#"use actix_web::{web, App, HttpServer, HttpResponse};
async fn index() -> HttpResponse { HttpResponse::Ok().finish() }
async fn create_post() -> HttpResponse { HttpResponse::Ok().finish() }
async fn get_post() -> HttpResponse { HttpResponse::Ok().finish() }
#[actix_web::main]
async fn main() -> std::io::Result<()> {
    HttpServer::new(|| {
        App::new()
            .service(web::resource("/index").to(index))
            .service(web::resource("/posts").route(web::post().to(create_post)))
            .route("/posts/{id}", web::get().to(get_post))
    })
    .bind(("127.0.0.1", 8080))?
    .run()
    .await
}
"#;
    let client = r#"export const i = () => fetch('/index');
export const p = () => fetch('/posts', { method: 'POST' });
export const g = (id: string) => fetch(`/posts/${id}`, { method: 'DELETE' });
"#;
    let r = run(&[
        (
            "Cargo.toml",
            "[package]\nname = \"a\"\n[dependencies]\nactix-web = \"4\"\n",
        ),
        ("src/main.rs", server),
        ("web/client.ts", client),
    ]);
    assert!(
        r.entries
            .contains("<framework-entry>::network::actix-web::to(\"/index\")"),
        "{:?}",
        r.entries
    );
    assert!(has(&r.http, "i", "index"), "{:?}", r.http);
    assert!(has(&r.http, "p", "create_post"), "{:?}", r.http);
    // `get_post` serves GET only.
    assert!(!has(&r.http, "g", "get_post"), "{:?}", r.http);
}

/// chi routes registered without a method verb (`Handle`, `Method`,
/// `MethodFunc`) are read, an `http.HandlerFunc(f)` conversion being `f`.
#[test]
fn chi_method_and_handle_routes_are_read() {
    let server = r#"package main

import (
	"net/http"
	"github.com/go-chi/chi/v5"
)

func files(w http.ResponseWriter, r *http.Request) {}
func both(w http.ResponseWriter, r *http.Request) {}
func mf(w http.ResponseWriter, r *http.Request) {}

func main() {
	r := chi.NewRouter()
	r.Handle("/files/*", http.HandlerFunc(files))
	r.Method("GET", "/both", http.HandlerFunc(both))
	r.MethodFunc("POST", "/mf", mf)
	http.ListenAndServe(":3000", r)
}
"#;
    let client = r#"export const b = () => fetch('/both');
export const m = () => fetch('/mf', { method: 'POST' });
"#;
    let r = run(&[("main.go", server), ("web/c.ts", client)]);
    for want in [
        "<framework-entry>::network::chi::handle(\"/files/*\")",
        "<framework-entry>::network::chi::method(\"/both\")",
        "<framework-entry>::network::chi::methodfunc(\"/mf\")",
    ] {
        assert!(r.entries.contains(want), "{want}: {:?}", r.entries);
    }
    assert!(
        !r.entries.iter().any(|e| e.contains("handlerfunc")),
        "{:?}",
        r.entries
    );
    assert!(has(&r.http, "b", "both"), "{:?}", r.http);
    assert!(has(&r.http, "m", "mf"), "{:?}", r.http);
}

/// Socket.IO connection middleware (`io.use(fn)`) is an entry; Express's
/// `app.use(fn)` in the same file is not Socket.IO's.
#[test]
fn socket_io_middleware_is_an_entry() {
    let server = r#"const { Server } = require('socket.io');
const io = new Server(3000);
function authenticate(socket, next) { next(); }
function logger(req, res, next) { next(); }
io.use(authenticate);
app.use(logger);
"#;
    let r = run(&[("server.js", server)]);
    assert!(
        r.entries
            .contains("<framework-entry>::network::socket-io::authenticate"),
        "{:?}",
        r.entries
    );
    assert!(
        !r.entries.iter().any(|e| e.contains("socket-io::logger")),
        "{:?}",
        r.entries
    );
}

/// File-system routers: a Next.js route handler and a SvelteKit
/// `+server` module serve their method at their path, which clients
/// reach; a Remix module's flat-route name is its path.
#[test]
fn file_routed_handlers_serve_their_paths() {
    let next_route = r#"import { NextResponse } from 'next/server';
export async function GET(req: Request) { return NextResponse.json({}); }
export async function DELETE(req: Request) { return NextResponse.json({}); }
"#;
    let next_client = r#"export async function loadUser(id: string) { return fetch(`/api/users/${id}`); }
export async function dropUser(id: string) { return fetch(`/api/users/${id}`, { method: 'DELETE' }); }
"#;
    let r = run(&[
        ("next.config.js", "module.exports = {};\n"),
        ("app/api/users/[id]/route.ts", next_route),
        ("components/user.ts", next_client),
    ]);
    assert!(has(&r.http, "loadUser", "GET"), "{:?}", r.http);
    assert!(has(&r.http, "dropUser", "DELETE"), "{:?}", r.http);
    assert!(!has(&r.http, "loadUser", "DELETE"), "{:?}", r.http);

    let sk_route = r#"import { json } from '@sveltejs/kit';
export async function GET({ params }) { return json({}); }
"#;
    let sk_client =
        "export async function item(id: string) { return fetch(`/api/items/${id}`); }\n";
    let r = run(&[
        ("svelte.config.js", "export default {};\n"),
        ("src/routes/api/items/[id]/+server.ts", sk_route),
        (
            "src/hooks.server.ts",
            "export async function handle({ event, resolve }) { return resolve(event); }\n",
        ),
        ("src/lib/api.ts", sk_client),
    ]);
    assert!(has(&r.http, "item", "GET"), "{:?}", r.http);
    assert!(
        r.entries
            .contains("<framework-entry>::network::sveltekit::handle /"),
        "{:?}",
        r.entries
    );

    // An Astro endpoint's whole file name is its route.
    let r = run(&[
        ("astro.config.mjs", "export default {};\n"),
        (
            "src/pages/robots.txt.ts",
            "import type { APIRoute } from 'astro';\nexport const GET: APIRoute = () => new Response('');\n",
        ),
    ]);
    assert!(
        r.entries
            .contains("<framework-entry>::network::astro::GET /robots.txt"),
        "{:?}",
        r.entries
    );

    let remix = r#"import { json } from '@remix-run/node';
export async function loader({ params }) { return json({}); }
export default function User() { return null; }
"#;
    let r = run(&[("app/routes/users.$id_.edit.tsx", remix)]);
    assert!(
        r.entries
            .contains("<framework-entry>::network::remix::/users/$id/edit"),
        "{:?}",
        r.entries
    );
}
