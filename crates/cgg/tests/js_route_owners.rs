//! JS/TS framework forms read from more than the call: which router a
//! registration belongs to, a routes file mounted at several places, a
//! worker module named by a computed path, and the functions a tool calls
//! by convention.

use std::collections::BTreeSet;
use std::fs;
use std::path::Path;
use std::process::Command;

use assert_cmd::prelude::*;
use tempfile::TempDir;

use crate::everyday_calls::dead;

/// `caller -> callee` of every edge, an entry node without its trust kind.
fn edges(files: &[(&str, &str)]) -> BTreeSet<String> {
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
    let name = |id: &serde_json::Value| {
        let n = g["callables"][id.as_str().unwrap()]["qualified_name"]
            .as_str()
            .unwrap();
        n.strip_prefix("<framework-entry>::")
            .and_then(|r| r.split_once("::"))
            .map_or(n, |(_, r)| r)
            .to_string()
    };
    g["edges"]
        .as_array()
        .unwrap()
        .iter()
        .map(|e| format!("{} -> {}", name(&e["src"]), name(&e["dst"])))
        .collect()
}

#[track_caller]
fn holds(got: &BTreeSet<String>, want: &[&str]) {
    for w in want {
        assert!(got.contains(*w), "{w}: {got:#?}");
    }
}

/// The entry edges of `got` (their source is `framework::…`).
fn entries<'a>(got: &'a BTreeSet<String>, framework: &str) -> Vec<&'a str> {
    got.iter()
        .map(String::as_str)
        .filter(|e| e.starts_with(&format!("{framework}::")))
        .collect()
}

#[test]
fn a_route_is_its_receivers_frameworks() {
    let got = edges(&[(
        "app.js",
        "const fastify = require('fastify')();\nconst express = require('express');\n\
         const { Hono } = require('hono');\nconst app = express();\nconst hono = new Hono();\n\
         app.get('/e', eh);\nfastify.get('/f', fh);\nhono.get('/h', hh);\n\
         function a(app = express()) { app.get('/ta', ta); }\n\
         function eh(q, s) {}\nfunction fh(q, s) {}\nfunction hh(c) {}\nfunction ta(q, s) {}\n",
    )]);
    assert_eq!(
        entries(&got, "express"),
        ["express::get(\"/e\") -> eh", "express::get(\"/ta\") -> ta"]
    );
    assert_eq!(entries(&got, "fastify"), ["fastify::get(\"/f\") -> fh"]);
    assert_eq!(entries(&got, "hono"), ["hono::get(\"/h\") -> hh"]);
    // Two parameters of one name, each typed by its own framework.
    let got = edges(&[(
        "app.ts",
        "import { Express } from 'express';\nimport { Hono } from 'hono';\n\
         export function a(app: Express) { app.get('/a', ah); }\n\
         export function b(app: Hono) { app.get('/b', bh); }\n\
         function ah(q, s) {}\nfunction bh(c) {}\n",
    )]);
    assert_eq!(entries(&got, "express"), ["express::get(\"/a\") -> ah"]);
    assert_eq!(entries(&got, "hono"), ["hono::get(\"/b\") -> bh"]);
}

#[test]
fn a_koa_router_of_any_name_registers() {
    let got = edges(&[(
        "r.js",
        "const Router = require('@koa/router');\nconst users = new Router({ prefix: '/users' });\n\
         const cache = new Map();\nusers.get('/list', list);\ncache.get('/no', no);\n\
         function list(ctx) {}\nfunction no() {}\n",
    )]);
    assert_eq!(
        entries(&got, "koa"),
        ["koa::get(\"/users/list\") -> list"],
        "{got:#?}"
    );
}

#[test]
fn bare_h3_routes_are_entered() {
    let got = edges(&[(
        "app.ts",
        "import { createApp, createRouter, defineEventHandler } from 'h3';\n\
         const app = createApp();\nconst router = createRouter();\n\
         router.get('/items', defineEventHandler(() => items()));\nrouter.post('/items', create);\n\
         app.use(router);\nconst m = new Map();\nm.get('/no', create);\n\
         function items() {}\nconst create = defineEventHandler(function make() {});\n",
    )]);
    holds(
        &got,
        &[
            "h3::get(\"/items\") -> handler_at_4",
            "handler_at_4 -> items",
        ],
    );
    assert!(!got.iter().any(|e| e.contains("/no")), "{got:#?}");
}

#[test]
fn every_mount_of_a_routes_file_names_its_routes() {
    let got = edges(&[
        (
            "users.js",
            "const router = require('express').Router();\nrouter.get('/list', list);\n\
             function list(q, s) {}\nmodule.exports = router;\n",
        ),
        (
            "app.js",
            "const express = require('express');\nconst users = require('./users');\n\
             const app = express();\napp.use('/v1/users', users);\napp.use('/v2/users', users);\n",
        ),
        (
            "client.js",
            "export function c() { return fetch('/v2/users/list'); }\n",
        ),
    ]);
    holds(
        &got,
        &[
            "express::get(\"/v1/users/list\") -> list",
            "express::get(\"/v2/users/list\") -> list",
            "c -> list",
        ],
    );
}

/// Each function builds a router of its own: a route is at no mount of its
/// neighbour's.
#[test]
fn routers_of_two_functions_do_not_share_their_mounts() {
    let js = "const express = require('express');\nconst app = express();\n\
              function a() {\n  const r = express.Router();\n  r.get('/one', one);\n  app.use('/a', r);\n}\n\
              function b() {\n  const r = express.Router();\n  r.get('/two', two);\n  app.use('/b', r);\n}\n\
              function one(q, s) {}\nfunction two(q, s) {}\n";
    let py = "import flask\napp = flask.Flask(__name__)\n\
              def a():\n    bp = flask.Blueprint('a', __name__)\n    @bp.route('/one')\n    def one(): ...\n    app.register_blueprint(bp, url_prefix='/a')\n\
              def b():\n    bp = flask.Blueprint('b', __name__)\n    @bp.route('/two')\n    def two(): ...\n    app.register_blueprint(bp, url_prefix='/b')\n";
    let got = edges(&[("a.js", js), ("b.py", py)]);
    for wrong in ["/b/one", "/a/two"] {
        assert!(!got.iter().any(|e| e.contains(wrong)), "{wrong}: {got:#?}");
    }
}

/// A router mounted at the root of one that is itself under a prefix is at
/// that prefix only.
#[test]
fn a_mount_at_the_root_is_where_its_own_mount_is() {
    let got = edges(&[
        (
            "web.js",
            "const Koa = require('koa');\nconst mount = require('koa-mount');\n\
             const api = require('./api');\nconst app = new Koa();\napp.use(mount('/api', api));\n",
        ),
        (
            "api.js",
            "const Koa = require('koa');\nconst Router = require('@koa/router');\n\
             const notes = require('./notes');\nconst api = new Koa();\n\
             const router = new Router();\nrouter.use('/', notes.routes());\n\
             api.use(router.routes());\nmodule.exports = api;\n",
        ),
        (
            "notes.js",
            "const Router = require('@koa/router');\nconst router = new Router();\n\
             router.post('notes.list', list);\nfunction list() {}\nmodule.exports = router;\n",
        ),
    ]);
    assert_eq!(
        entries(&got, "koa"),
        ["koa::post(\"/api/notes.list\") -> list"],
        "{got:#?}"
    );
}

#[test]
fn a_mount_tells_two_routers_of_one_file_apart() {
    let got = edges(&[
        (
            "routes.ts",
            "import { Router } from 'express';\nexport const users = Router();\n\
             export const admins = Router();\nusers.get('/list', listUsers);\n\
             admins.get('/list', listAdmins);\n\
             function listUsers(q, s) {}\nfunction listAdmins(q, s) {}\n",
        ),
        (
            "app.ts",
            "import express from 'express';\nimport { users, admins } from './routes';\n\
             const app = express();\napp.use('/users', users);\napp.use('/admins', admins);\n",
        ),
        (
            "client.ts",
            "export function cu() { return fetch('/users/list'); }\n\
             export function ca() { return fetch('/admins/list'); }\n",
        ),
    ]);
    holds(
        &got,
        &[
            "express::get(\"/users/list\") -> listUsers",
            "express::get(\"/admins/list\") -> listAdmins",
            "cu -> listUsers",
            "ca -> listAdmins",
        ],
    );
    assert!(!got.contains("cu -> listAdmins"), "{got:#?}");
    assert!(!got.contains("ca -> listUsers"), "{got:#?}");
}

#[test]
fn a_plugin_registered_twice_has_both_prefixes() {
    let got = edges(&[
        (
            "users.js",
            "module.exports = async function users(app) { app.get('/list', list); };\n\
             function list() {}\n",
        ),
        (
            "app.js",
            "const fastify = require('fastify')();\n\
             fastify.register(require('./users'), { prefix: '/v1' });\n\
             fastify.register(require('./users'), { prefix: '/v2' });\n",
        ),
        (
            "plugin.js",
            "const Hapi = require('@hapi/hapi');\nexports.plugin = { name: 'p', register(server) {\n\
             server.route({ method: 'GET', path: '/things', handler: things }); } };\n\
             function things() {}\n",
        ),
        (
            "boot.js",
            "const Hapi = require('@hapi/hapi');\nconst plugin = require('./plugin');\n\
             async function boot(server) {\n\
             await server.register({ plugin, routes: { prefix: '/a' } });\n\
             await server.register({ plugin, routes: { prefix: '/b' } }); }\n",
        ),
    ]);
    holds(
        &got,
        &[
            "fastify::get(\"/v1/list\") -> list",
            "fastify::get(\"/v2/list\") -> list",
            "hapi::route(\"GET /a/things\") -> things",
            "hapi::route(\"GET /b/things\") -> things",
        ],
    );
}

#[test]
fn a_clients_base_may_be_another_files() {
    let server = "const app = require('express')();\napp.get('/api/v1/users', one);\n\
                  app.get('/api/v2/users', two);\nfunction one(q, s) {}\nfunction two(q, s) {}\n";
    let got = edges(&[
        ("server.js", server),
        (
            "config.ts",
            "export const API = process.env.API || 'http://localhost:3000/api/v1';\n\
             export const cfg = { base: '/api/v2' };\n",
        ),
        (
            "use.ts",
            "import { API, cfg } from './config';\n\
             export function f1() { return fetch(`${API}/users`); }\n\
             export function f2() { return fetch(cfg.base + '/users'); }\n",
        ),
    ]);
    holds(&got, &["f1 -> one", "f2 -> two"]);
    assert!(
        !got.contains("f1 -> two") && !got.contains("f2 -> one"),
        "{got:#?}"
    );
    // A proxy takes `/backend` off: the path alone still finds the route.
    let got = edges(&[
        (
            "server.js",
            "const app = require('express')();\napp.get('/v1/users', one);\nfunction one(q, s) {}\n",
        ),
        ("config.ts", "export const API = '/backend';\n"),
        (
            "use.ts",
            "import { API } from './config';\n\
             export function f() { return fetch(`${API}/v1/users`); }\n",
        ),
    ]);
    holds(&got, &["f -> one"]);
}

#[test]
fn adonis_resources_enter_the_actions_they_keep() {
    let controller = |n: &str| {
        format!(
            "export default class {n} {{ index() {{}} create() {{}} store() {{}} show() {{}} \
             edit() {{}} update() {{}} destroy() {{}} }}\n"
        )
    };
    let (a, b, c) = (controller("A"), controller("B"), controller("C"));
    let got = edges(&[
        ("a.ts", &a),
        ("b.ts", &b),
        ("c.ts", &c),
        (
            "routes.ts",
            "import router from '@adonisjs/core/services/router';\n\
             import A from './a.js';\nimport B from './b.js';\nimport C from './c.js';\n\
             router.resource('a', A).only(['index', 'show']);\n\
             router.resource('b', B).except(['destroy']).as('bees');\n\
             router.resource('c', C).apiOnly();\n",
        ),
    ]);
    let of = |class: &str| -> Vec<String> {
        entries(&got, "adonisjs")
            .iter()
            .filter_map(|e| e.split_once(&format!(" -> {class}.")))
            .map(|(_, m)| m.to_string())
            .collect()
    };
    assert_eq!(of("A"), ["index", "show"]);
    assert_eq!(
        of("B"),
        ["create", "edit", "index", "show", "store", "update"]
    );
    assert_eq!(of("C"), ["destroy", "index", "show", "store", "update"]);
}

#[test]
fn a_worker_module_may_be_a_computed_path() {
    let got = edges(&[
        (
            "main.js",
            "const { Worker } = require('node:worker_threads');\nconst path = require('path');\n\
             const Piscina = require('piscina');\nconst Queue = require('bull');\n\
             new Worker(path.join(__dirname, 'jobs', 'a.js'));\n\
             new Piscina({ filename: path.resolve(__dirname, 'b.js') });\n\
             new Queue('q').process(__dirname + '/c.js');\n\
             const file = new URL('./d.js', import.meta.url);\nnew Worker(file);\n",
        ),
        (
            "jobs/a.js",
            "self.onmessage = (e) => fa(e);\nfunction fa(m) {}\n",
        ),
        (
            "b.js",
            "module.exports = (t) => fb(t);\nfunction fb(m) {}\n",
        ),
        (
            "c.js",
            "module.exports = async (job) => fc(job);\nfunction fc(m) {}\n",
        ),
        (
            "d.js",
            "self.onmessage = (e) => fd(e);\nfunction fd(m) {}\n",
        ),
        (
            "e.js",
            "import { parentPort } from 'worker_threads';\nparentPort.on('message', (m) => fe(m));\n\
             function fe(m) {}\n",
        ),
    ]);
    holds(
        &got,
        &[
            "worker-threads::Worker(\"./jobs/a.js\") -> onmessage",
            "worker-threads::Piscina(\"./b.js\") -> exports",
            "bullmq::process(\"./c.js\") -> exports",
            "worker-threads::Worker(\"./d.js\") -> onmessage",
            "worker-threads::on(\"message\") -> handler_at_2",
        ],
    );
    assert!(
        !got.iter().any(|e| e.starts_with("bullmq::Worker")),
        "{got:#?}"
    );
}

#[test]
fn nuxt_server_utils_are_imported_unasked() {
    let files = [
        ("nuxt.config.ts", "export default defineNuxtConfig({});\n"),
        ("server/utils/db.ts", "export function useDb() {}\n"),
        (
            "server/api/users.get.ts",
            "export default defineEventHandler(() => { useDb(); });\n",
        ),
        ("pages/p.ts", "export function page() { useDb(); }\n"),
    ];
    let got = edges(&files);
    holds(&got, &["handler_at_1 -> useDb"]);
    // A caller outside `server/`.
    assert!(!got.contains("page -> useDb"), "{got:#?}");
    // No configuration, no convention.
    let got = edges(&files[1..]);
    assert!(!got.contains("handler_at_1 -> useDb"), "{got:#?}");
}

#[test]
fn functions_a_tool_calls_by_name_are_alive() {
    let found = dead(&[
        (
            "a.stories.js",
            "import { within } from '@storybook/test';\nexport default { title: 'A' };\n\
             export const Primary = { args: {}, beforeEach() { setup(); }, play: async () => { act(); } };\n\
             function setup() {}\nfunction act() {}\nfunction unused() {}\n",
        ),
        (
            "remix.config.js",
            "module.exports = { routes: async (defineRoutes) => more(defineRoutes) };\n\
             function more(r) {}\n",
        ),
        (
            "el.js",
            "import { LitElement, html } from 'lit';\n\
             class El extends LitElement {\n\
             render() { return html`<b @click=${this._onClick}></b>`; }\n\
             _onClick() {}\n_never() {}\n}\ncustomElements.define('x-el', El);\n",
        ),
        (
            "src/routes/login/+page.server.js",
            "import { fail } from '@sveltejs/kit';\nexport const actions = { out: logout };\n\
             function logout(e) { return e; }\n",
        ),
    ]);
    for alive in [
        "Primary.beforeEach",
        "Primary.play",
        "setup",
        "act",
        "routes",
        "more",
        "El._onClick",
        "logout",
    ] {
        assert!(!found.contains_key(alive), "{alive}: {found:#?}");
    }
    for gone in ["unused", "El._never"] {
        assert!(found.contains_key(gone), "{gone}: {found:#?}");
    }
}
