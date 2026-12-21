//! Registrations that are not routes must not become framework entries,
//! and the real routes beside them must stay.

use std::fs;
use std::path::Path;

use assert_cmd::prelude::*;
use std::process::Command;
use tempfile::TempDir;

fn write(dir: &Path, rel: &str, body: &str) {
    let p = dir.join(rel);
    if let Some(parent) = p.parent() {
        fs::create_dir_all(parent).unwrap();
    }
    fs::write(p, body).unwrap();
}

/// `family entry-qn -> target-qn` for every framework entry edge.
fn entries(dir: &Path) -> Vec<String> {
    let out = dir.join("g.json");
    Command::cargo_bin("cgg")
        .unwrap()
        .args(["-t", "json", "-o"])
        .arg(&out)
        .arg(dir)
        .assert()
        .success();
    let g: serde_json::Value =
        serde_json::from_str(&fs::read_to_string(&out).unwrap()).unwrap();
    let qn = |id: &serde_json::Value| -> String {
        g["callables"][id.as_str().unwrap()]["qualified_name"]
            .as_str()
            .unwrap_or_default()
            .to_string()
    };
    let mut v: Vec<String> = g["edges"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|e| e["via"]["kind"] == "framework_entry")
        .map(|e| {
            format!(
                "{} {} -> {}",
                e["via"]["family"].as_str().unwrap_or_default(),
                qn(&e["src"]),
                qn(&e["dst"])
            )
        })
        .filter(|s| !s.contains("::test::"))
        .collect();
    v.sort();
    v
}

fn has(v: &[String], needle: &str) -> bool {
    v.iter().any(|e| e.contains(needle))
}

#[test]
fn js_routers_yield_to_each_other() {
    let d = TempDir::new().unwrap();
    write(
        d.path(),
        "notes.js",
        "const express = require('express');\nconst app = express();\nfunction list(req, res) {}\napp.get('/list', list);\n",
    );
    write(
        d.path(),
        "r.js",
        "const restify = require('restify');\nconst server = restify.createServer();\nfunction rh(req, res) {}\nserver.get('/r', rh);\n",
    );
    write(
        d.path(),
        "k.js",
        "const Router = require('koa-router');\nconst router = new Router();\nfunction show(ctx) {}\nrouter.get('/k', show);\n",
    );
    let v = entries(d.path());
    assert!(
        has(
            &v,
            "express <framework-entry>::network::express::get(\"/list\") -> list"
        ),
        "{v:#?}"
    );
    assert!(
        has(
            &v,
            "restify <framework-entry>::network::restify::get(\"/r\") -> rh"
        ),
        "{v:#?}"
    );
    assert!(
        has(
            &v,
            "koa <framework-entry>::network::koa::get(\"/k\") -> show"
        ),
        "{v:#?}"
    );
    assert!(
        !has(&v, "koa <framework-entry>::network::koa::get(\"/list\")"),
        "{v:#?}"
    );
    assert!(
        !has(
            &v,
            "restify <framework-entry>::network::restify::get(\"/list\")"
        ),
        "{v:#?}"
    );
    assert!(
        !has(
            &v,
            "express <framework-entry>::network::express::get(\"/r\")"
        ),
        "{v:#?}"
    );
}

#[test]
fn a_class_calling_its_own_registrar_named_method_is_no_route() {
    let d = TempDir::new().unwrap();
    write(
        d.path(),
        "app.py",
        "from fastapi import FastAPI\napp = FastAPI()\n\nclass Proxy:\n    def add_route(self, p, h):\n        pass\n    def h(self):\n        pass\n    def setup(self):\n        self.add_route(\"/p\", self.h)\n\n@app.get(\"/real\")\ndef real():\n    pass\n",
    );
    let v = entries(d.path());
    assert!(has(&v, "get(\"/real\") -> app.real"), "{v:#?}");
    assert!(!has(&v, "add_route"), "{v:#?}");
}

#[test]
fn signals_urls_and_host_events_are_not_routes() {
    let d = TempDir::new().unwrap();
    write(
        d.path(),
        "w.js",
        "const { Worker } = require('bullmq');\nconst w = new Worker('q', job);\nfunction job(j) {}\nfunction done() {}\nfunction stop() {}\nw.on('completed', done);\nprocess.on('SIGTERM', stop);\n",
    );
    let v = entries(d.path());
    assert!(!has(&v, "-> done"), "{v:#?}");
    assert!(!has(&v, "-> stop"), "{v:#?}");
}

#[test]
fn rails_routes_come_only_from_route_files() {
    let d = TempDir::new().unwrap();
    write(d.path(), "config/application.rb", "require \"rails/all\"\n");
    write(
        d.path(),
        "config/routes.rb",
        "Rails.application.routes.draw do\n  resources :reports\n  get \"/about\", to: \"home#about_page\", as: :about\nend\n",
    );
    write(
        d.path(),
        "app/controllers/home_controller.rb",
        "class HomeController < ApplicationController\n  def about_page\n  end\nend\n",
    );
    write(
        d.path(),
        "app/models/report.rb",
        "class Report\n  def reports\n  end\nend\n",
    );
    write(
        d.path(),
        "lib/client.rb",
        "class Client\n  def lookup\n  end\n  def go\n    get \"/remote\", lookup\n  end\nend\n",
    );
    let v = entries(d.path());
    assert!(has(&v, "-> HomeController::about_page"), "{v:#?}");
    assert!(!has(&v, "Report::reports"), "{v:#?}");
    assert!(!has(&v, "/remote"), "{v:#?}");
}

#[test]
fn laravel_lone_strings_are_routes_not_handlers() {
    let d = TempDir::new().unwrap();
    write(
        d.path(),
        "routes/web.php",
        "<?php\nuse Illuminate\\Support\\Facades\\Route;\nRoute::get('/home', 'HomeController@index');\n",
    );
    write(
        d.path(),
        "app/Http/Controllers/HomeController.php",
        "<?php\nnamespace App\\Http\\Controllers;\nclass HomeController extends Controller {\n  public function index() {}\n}\n",
    );
    write(
        d.path(),
        "app/Models/Tier.php",
        "<?php\nnamespace App\\Models;\nuse Illuminate\\Support\\Facades\\Cache;\nclass Tier {\n  public function config() { return Cache::get('config'); }\n}\n",
    );
    let v = entries(d.path());
    assert!(has(&v, "-> HomeController::index"), "{v:#?}");
    assert!(!has(&v, "Tier::config"), "{v:#?}");
}

#[test]
fn a_wrapper_forwarding_to_the_framework_still_registers() {
    let d = TempDir::new().unwrap();
    write(
        d.path(),
        "api.py",
        "from fastapi import FastAPI\n\nclass Api:\n    def __init__(self, app: FastAPI):\n        self.app = app\n        self.add_api_route(\"/v1/run\", self.run)\n    def add_api_route(self, path, endpoint, **kw):\n        return self.app.add_api_route(path, endpoint, **kw)\n    def run(self):\n        pass\n",
    );
    let v = entries(d.path());
    assert!(
        has(&v, "add_api_route(\"/v1/run\") -> api.Api.run"),
        "{v:#?}"
    );
}

#[test]
fn rails_hash_rocket_route_names_its_action() {
    let d = TempDir::new().unwrap();
    write(d.path(), "config/application.rb", "require \"rails/all\"\n");
    write(
        d.path(),
        "config/routes.rb",
        "Rails.application.routes.draw do\n  get \"/hidden\" => \"home#hidden\"\n  get \"/top\" => \"home#top\", :as => \"top\"\nend\n",
    );
    write(
        d.path(),
        "app/controllers/home_controller.rb",
        "class HomeController < ApplicationController\n  before_action :login, only: [:hidden, :top]\n  def hidden\n  end\n  def top\n  end\n  private\n  def login\n  end\nend\n",
    );
    let v = entries(d.path());
    assert!(
        has(&v, "get(\"/hidden\") -> HomeController::hidden"),
        "{v:#?}"
    );
    assert!(has(&v, "get(\"/top\") -> HomeController::top"), "{v:#?}");
}

#[test]
fn rails_lone_action_strings_bind_a_unique_controller_action() {
    let d = TempDir::new().unwrap();
    write(d.path(), "config/application.rb", "require \"rails/all\"\n");
    write(
        d.path(),
        "config/routes.rb",
        "Rails.application.routes.draw do\n  root \"home#index\"\n  scope 'report' do\n  end\n  resource :mfa do\n    get 'recovery'\n    get 'reset', as: 'report'\n  end\nend\n",
    );
    write(
        d.path(),
        "app/controllers/home_controller.rb",
        "class HomeController < ApplicationController\n  def index\n  end\nend\n",
    );
    write(
        d.path(),
        "app/controllers/mfas_controller.rb",
        "class MfasController < ApplicationController\n  def recovery\n  end\n  private\n  def report\n  end\nend\n",
    );
    let v = entries(d.path());
    assert!(
        has(&v, "root(\"home#index\") -> HomeController::index"),
        "{v:#?}"
    );
    assert!(
        has(&v, "get(\"recovery\") -> MfasController::recovery"),
        "{v:#?}"
    );
    assert!(!has(&v, "scope("), "{v:#?}");
    assert!(!has(&v, "-> MfasController::report"), "{v:#?}");
}

#[test]
fn a_receiver_lambdas_bare_verb_is_not_the_classs_own_member() {
    let d = TempDir::new().unwrap();
    write(
        d.path(),
        "Server.kt",
        "import io.ktor.server.routing.*\nimport io.ktor.server.application.*\n\nclass Server {\n  fun handle(x: Int): Int = x\n  fun start(app: Application) {\n    app.routing {\n      route(\"{...}\") {\n        handle {\n          call.respond(404)\n        }\n      }\n    }\n  }\n}\n",
    );
    let v = entries(d.path());
    assert!(v.iter().any(|e| e.contains("ktor")), "{v:#?}");
}

#[test]
fn a_grape_api_class_detects_grape_without_entering_its_helpers() {
    let d = TempDir::new().unwrap();
    write(
        d.path(),
        "app/api/abilities.rb",
        "module API\n  class Abilities < Grape::API\n    helpers do\n      def current_user\n      end\n    end\n    namespace :abilities do\n      post \"/x\" do\n        current_user\n      end\n    end\n  end\nend\n",
    );
    let v = entries(d.path());
    assert!(
        has(
            &v,
            "grape::post(\"/abilities/x\") -> API::Abilities::handler_at_8"
        ),
        "{v:#?}"
    );
    assert!(!has(&v, "current_user"), "{v:#?}");
}
