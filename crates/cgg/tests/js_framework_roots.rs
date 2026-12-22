//! Callables a JS/TS framework calls by where they are written rather than
//! by a registration: container-built constructors, the members of a
//! component or route object, file-convention exports, Angular template
//! paths, Electron's main process, route objects' methods and prefixes,
//! module-CDN specifiers; and libraries copied into the tree.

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
/// entry node without its `<framework-entry>::` prefix. A list, not a
/// set: two `handler_at_<line>` closures of different files share a name.
fn entries(dir: &Path) -> Vec<(String, String)> {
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

fn has(e: &[(String, String)], entry: &str, target: &str) -> bool {
    e.iter().any(|(n, t)| n == entry && t.ends_with(target))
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

#[test]
fn containers_construct_their_decorated_classes() {
    let tmp = TempDir::new().unwrap();
    write(
        tmp.path(),
        "nest.ts",
        "import { Injectable, Controller, Module } from '@nestjs/common';\n\
         @Injectable()\nexport class Db { constructor(private x: X) { this.connect(); } connect() {} unused() {} }\n\
         @Controller('u')\nexport class Users { constructor(private db: Db) {} }\n\
         @Module({})\nexport class App { constructor() {} }\n\
         export class Plain { constructor() {} }\n",
    );
    write(
        tmp.path(),
        "inv.ts",
        "import { injectable, inject } from 'inversify';\n\
         @injectable()\nexport class Inv { constructor(@inject('x') private x: X) {} }\n",
    );
    write(
        tmp.path(),
        "typedi.ts",
        "import { Service } from 'typedi';\n\
         @Service()\nexport class Td { constructor(private x: X) {} }\n",
    );
    write(
        tmp.path(),
        "tsyringe.ts",
        "import { singleton } from 'tsyringe';\n\
         @singleton()\nexport class Ts { constructor(private x: X) {} }\n",
    );
    // The same decorator names from a module that is no container.
    write(
        tmp.path(),
        "own.ts",
        "import { Injectable } from './decorators';\n\
         @Injectable()\nexport class NotNest { constructor() {} }\n",
    );
    let d = dead(tmp.path());
    let want: BTreeSet<String> =
        ["Db.unused", "Plain.constructor", "NotNest.constructor"]
            .map(String::from)
            .into();
    assert_eq!(d, want);
    // Dead-code roots, never entry nodes.
    assert!(entries(tmp.path()).is_empty());
}

#[test]
fn nest_commander_runs_commands_and_option_parsers() {
    let tmp = TempDir::new().unwrap();
    write(
        tmp.path(),
        "c.ts",
        "import { Command, CommandRunner, Option } from 'nest-commander';\n\
         @Command({ name: 'x' })\n\
         export class XCommand extends CommandRunner {\n\
           constructor(private s: S) { super(); }\n\
           async run() {}\n\
           @Option({ flags: '-n' }) parseN(v) { return v; }\n\
           other() {}\n}\n",
    );
    let e = entries(tmp.path());
    assert!(
        has(&e, "cli::nest-commander::XCommand.run", "XCommand.run"),
        "{e:?}"
    );
    assert!(e.iter().any(|(_, t)| t == "XCommand.parseN"), "{e:?}");
    assert_eq!(
        dead(tmp.path()),
        BTreeSet::from(["XCommand.other".to_string()])
    );
}

#[test]
fn vue_component_members_and_router_guards_are_live() {
    let tmp = TempDir::new().unwrap();
    write(
        tmp.path(),
        "comp.js",
        "import { defineComponent } from 'vue';\n\
         export default defineComponent({\n\
           props: { size: { default() { return 1; }, validator(v) { return true; } } },\n\
           computed: { total() { return 1; }, both: { get() { return 1; }, set(v) {} } },\n\
           watch: { size(n) {} },\n\
           methods: { save() {} },\n\
         });\n",
    );
    // A mixin in a file that imports nothing: its other options tell it.
    write(
        tmp.path(),
        "mixin.js",
        "export const mixin = { computed: { n() {} }, methods: { fromMixin() {} } };\n\
         export const api = { methods: { looksLike() {} } };\n",
    );
    write(
        tmp.path(),
        "router.js",
        "import { createRouter } from 'vue-router';\n\
         const router = createRouter({ routes: [{ path: '/a', beforeEnter() { check(); } }] });\n\
         router.beforeEach((to) => { check(to); });\n\
         router.afterEach(after);\n\
         function check() {}\nfunction after() {}\nfunction unused() {}\n\
         const plain = { beforeEnter() {} };\n",
    );
    let d = dead(tmp.path());
    assert!(d.contains("looksLike") && d.contains("unused"), "{d:?}");
    assert_eq!(d.iter().filter(|x| *x != "beforeEnter").count(), 2, "{d:?}");
    let e = entries(tmp.path());
    assert!(
        e.iter()
            .any(|(n, _)| n.starts_with("lifecycle::vue-router::handler_at_")),
        "{e:?}"
    );
    assert!(has(&e, "lifecycle::vue-router::after", "after"), "{e:?}");
    assert!(
        !e.iter()
            .any(|(n, t)| n.starts_with("test::") && t == "after"),
        "{e:?}"
    );
    // `methods` and its kin mint nothing: the template is not read.
    assert!(!e.iter().any(|(n, _)| n.contains("vue-options")), "{e:?}");
}

#[test]
fn react_router_objects_and_route_modules() {
    let tmp = TempDir::new().unwrap();
    write(
        tmp.path(),
        "objects.tsx",
        "import { createBrowserRouter } from 'react-router-dom';\n\
         export const router = createBrowserRouter([{ path: '/', children: [{ index: true, loader() { return 1; }, action() {} }] }]);\n\
         const cfg = { loader() {} };\n",
    );
    write(
        tmp.path(),
        "fw/react-router.config.ts",
        "import type { Config } from '@react-router/dev/config';\nexport default {} satisfies Config;\n",
    );
    write(
        tmp.path(),
        "fw/app/routes.ts",
        "import { index, layout, prefix, route } from '@react-router/dev/routes';\n\
         export default [index('home/page.tsx'), layout('x/layout.tsx', [route('q/:id', './x/q.tsx')])];\n",
    );
    write(
        tmp.path(),
        "fw/app/home/page.tsx",
        "export async function clientLoader() {}\nexport function meta() {}\n\
         export function helper() {}\nexport default function Home() {}\n",
    );
    write(
        tmp.path(),
        "fw/app/x/layout.tsx",
        "export default function Shell() {}\n",
    );
    write(
        tmp.path(),
        "fw/app/x/q.tsx",
        "export async function action() {}\n",
    );
    write(
        tmp.path(),
        "fw/app/root.tsx",
        "export function Layout() {}\nexport default function App() {}\n",
    );
    // `route`/`index`/`layout` of a file that is no route config.
    write(
        tmp.path(),
        "fw/app/other.ts",
        "layout(1, () => { go(); });\nfunction layout(a, f) {}\nfunction go() {}\n",
    );
    let e = entries(tmp.path());
    for (n, t) in [
        ("index(\"home/page.tsx\")", "clientLoader"),
        ("index(\"home/page.tsx\")", "meta"),
        ("index(\"home/page.tsx\")", "Home"),
        ("layout(\"x/layout.tsx\")", "Shell"),
        ("route(\"q/:id\")", "action"),
        ("Layout /", "Layout"),
        ("/", "App"),
    ] {
        let node = format!("network::react-router-framework::{n}");
        assert!(has(&e, &node, t), "{node} -> {t}: {e:?}");
    }
    assert_eq!(e.len(), 7, "{e:?}");
    let d = dead(tmp.path());
    assert!(d.contains("helper"), "{d:?}");
    assert!(d.contains("loader"), "a `loader` of no route: {d:?}");
    assert!(!d.contains("action"), "{d:?}");
}

#[test]
fn file_convention_exports_of_remix_sveltekit_and_nuxt() {
    let tmp = TempDir::new().unwrap();
    let w = |rel: &str, body: &str| write(tmp.path(), rel, body);
    w(
        "remix/app/routes/users.jsx",
        "import { json } from '@remix-run/node';\nexport default function Users() {}\n",
    );
    w("remix/app/root.jsx", "export default function Root() {}\n");
    w(
        "remix/app/entry.server.jsx",
        "export default function handleRequest() {}\nexport function handleError() {}\nexport function no() {}\n",
    );
    w(
        "sk/svelte.config.js",
        "import { sveltekit } from '@sveltejs/kit/vite';\nexport default {};\n",
    );
    w(
        "sk/src/routes/login/+page.server.ts",
        "import { fail } from '@sveltejs/kit';\n\
         export const actions = { default() { return 1; }, async register(e) {} } satisfies Actions;\n\
         const other = { actions: { no2() {} } };\n",
    );
    w(
        "sk/src/routes/api/+server.ts",
        "export function fallback() {}\n",
    );
    w(
        "sk/src/params/integer.ts",
        "export function match(p) { return true; }\n",
    );
    w(
        "nuxt/plugins/a.client.ts",
        "export default defineNuxtPlugin((app) => { install(app); });\nfunction install(a) {}\n",
    );
    w(
        "nuxt/middleware/auth.ts",
        "export default defineNuxtRouteMiddleware(guard);\nfunction guard(to) {}\n",
    );
    let e = entries(tmp.path());
    for (n, t) in [
        ("remix::/", "Root"),
        ("remix::/", "handleRequest"),
        ("remix::handleError /", "handleError"),
        ("sveltekit::POST /login", "default"),
        ("sveltekit::POST /login?/register", "register"),
    ] {
        assert!(has(&e, &format!("network::{n}"), t), "{n} -> {t}: {e:?}");
    }
    for t in ["fallback", "match", "guard"] {
        assert!(e.iter().any(|(_, x)| x == t), "{t}: {e:?}");
    }
    let d = dead(tmp.path());
    assert_eq!(d, BTreeSet::from(["no".to_string(), "no2".to_string()]));
}

#[test]
fn angular_templates_read_through_typed_fields() {
    let tmp = TempDir::new().unwrap();
    write(
        tmp.path(),
        "a.component.ts",
        "import { Component, inject } from '@angular/core';\nimport { Store, Svc } from './store';\n\
         @Component({ selector: 'a', template: `<p (click)=\"store.save($event.target.value)\" (x)=\"this.own($event)\">{{ store.label() | upper }} {{ svc.total }}</p><i *ngFor=\"let store of stores\"></i>` })\n\
         export class A { svc = inject(Svc); constructor(public store: Store) {} own(e) {} notUsed() {} }\n",
    );
    write(
        tmp.path(),
        "b.component.ts",
        "import { Component } from '@angular/core';\nimport { Store } from './store';\n\
         @Component({ selector: 'b', template: `<p (click)=\"store.save()\" (x)=\"this.own()\">{{ store.label() | upper }}</p>` })\n\
         export class B { constructor(public store: Store, plain: Store) {} own() {} }\n",
    );
    write(
        tmp.path(),
        "store.ts",
        "export class Store { save(v) {} label() {} unused() {} }\nexport class Svc { get total() { return 1; } }\n",
    );
    let e = entries(tmp.path());
    assert!(
        has(&e, "ui::angular-template::(click)", "Store.save"),
        "{e:?}"
    );
    assert!(has(&e, "ui::angular-template::(x)", "A.own"), "{e:?}");
    let d = dead(tmp.path());
    assert_eq!(
        d,
        BTreeSet::from(["A.notUsed".to_string(), "Store.unused".to_string()])
    );
}

#[test]
fn electron_main_process_events_and_menus() {
    let tmp = TempDir::new().unwrap();
    write(
        tmp.path(),
        "main.js",
        "const { app, protocol, globalShortcut } = require('electron');\n\
         function boot() {}\nfunction loaded() {}\nfunction toggle() {}\nfunction serve() {}\nfunction other() {}\n\
         function open(win) { win.webContents.on('did-finish-load', loaded); }\n\
         app.whenReady().then(boot);\n\
         globalShortcut.register('F1', toggle);\n\
         protocol.handle('app', serve);\n\
         fetch('/x').then(other);\n",
    );
    // A menu template in a file that does not import Electron.
    write(
        tmp.path(),
        "menu.js",
        "export default () => ({ submenu: [{ label: 'Run', click() { go(); } }] });\n\
         function go() {}\nexport const notMenu = { click() {} };\n",
    );
    // An event of the app's own emitter, whatever it is called.
    write(
        tmp.path(),
        "own.js",
        "import { BrowserWindow } from 'electron';\n\
         export function add(window) { window.on('window-focus', mine); }\nfunction mine() {}\n",
    );
    // `win.on` of a page.
    write(
        tmp.path(),
        "page.js",
        "win.on('x', page);\nfunction page() {}\n",
    );
    let e = entries(tmp.path());
    for (n, t) in [
        ("lifecycle::electron-lifecycle::boot", "boot"),
        (
            "lifecycle::electron-lifecycle::on(\"did-finish-load\")",
            "loaded",
        ),
        ("ui::electron-ui::register(\"F1\")", "toggle"),
        ("queue::electron::handle(\"app\")", "serve"),
        ("ui::electron-ui::click", "click"),
    ] {
        assert!(has(&e, n, t), "{n} -> {t}: {e:?}");
    }
    assert!(!e.iter().any(|(_, t)| t == "other" || t == "page"), "{e:?}");
    assert!(
        !e.iter().any(|(n, t)| n.contains("electron") && t == "mine"),
        "{e:?}"
    );
    let d = dead(tmp.path());
    assert!(d.contains("click"), "the `click` of no menu item: {d:?}");
}

#[test]
fn route_objects_carry_their_method_and_plugins_their_prefix() {
    let tmp = TempDir::new().unwrap();
    write(
        tmp.path(),
        "hapi.js",
        "const Hapi = require('@hapi/hapi');\nconst server = Hapi.server();\n\
         server.route({ method: 'GET', path: '/users', handler: list });\n\
         server.route({ method: 'POST', path: '/users', handler: add });\n\
         server.route({ method: ['PUT', 'PATCH'], path: '/users/{id}', handler: upd });\n\
         server.route({ method: '*', path: '/any', handler: any });\n\
         function list() {}\nfunction add() {}\nfunction upd() {}\nfunction any() {}\n",
    );
    write(
        tmp.path(),
        "fastify.js",
        "const fastify = require('fastify')();\n\
         async function v1(app) { app.get('/a', aH); app.route({ method: 'GET', url: '/b', handler: bH }); }\n\
         async function twice(app) { app.get('/c', cH); }\n\
         fastify.register(v1, { prefix: '/v1' });\n\
         fastify.register(twice, { prefix: '/x' });\nfastify.register(twice, { prefix: '/y' });\n\
         function aH() {}\nfunction bH() {}\nfunction cH() {}\n",
    );
    let e = entries(tmp.path());
    for (n, t) in [
        ("hapi::route(\"GET /users\")", "list"),
        ("hapi::route(\"POST /users\")", "add"),
        ("hapi::route(\"/users/{id}\")", "upd"),
        ("hapi::route(\"/any\")", "any"),
        ("fastify::get(\"/v1/a\")", "aH"),
        ("fastify::route(\"GET /v1/b\")", "bH"),
        ("fastify::get(\"/c\")", "cH"),
    ] {
        assert!(has(&e, &format!("network::{n}"), t), "{n} -> {t}: {e:?}");
    }
}

#[test]
fn adonis_dotted_strings_and_resources() {
    let tmp = TempDir::new().unwrap();
    write(
        tmp.path(),
        "routes.ts",
        "import Route from '@adonisjs/core/services/router';\n\
         Route.get('/login', 'AuthController.show');\n\
         Route.resource('posts', 'PostsController').apiOnly();\n\
         Route.get('/f', 'readme.index');\n",
    );
    write(
        tmp.path(),
        "c.ts",
        "export class AuthController { show() {} other() {} }\n\
         export class PostsController { index() {} store() {} helper() {} }\n",
    );
    let e = entries(tmp.path());
    for (n, t) in [
        ("get(\"/login\")", "AuthController.show"),
        ("resource(\"posts\")", "PostsController.index"),
        ("resource(\"posts\")", "PostsController.store"),
    ] {
        assert!(has(&e, &format!("network::adonisjs::{n}"), t), "{n}: {e:?}");
    }
    assert_eq!(e.len(), 3, "{e:?}");
}

#[test]
fn module_cdn_specifiers_name_their_package() {
    let tmp = TempDir::new().unwrap();
    let w = |rel: &str, body: &str| write(tmp.path(), rel, body);
    w(
        "a.ts",
        "import express from 'https://esm.sh/v135/express@4';\nconst app = express();\n\
         app.get('/x', viaCdn);\nfunction viaCdn() {}\n",
    );
    w(
        "b.ts",
        "import { serve } from 'https://deno.land/std@0.200.0/http/server.ts';\nserve(viaStd);\nfunction viaStd() {}\n",
    );
    // Another std module proves no HTTP server.
    w(
        "c.ts",
        "import { join } from 'https://deno.land/std/path/mod.ts';\nimport { serve } from './own.ts';\n\
         serve(notAHandler);\nfunction notAHandler() {}\n",
    );
    let e = entries(tmp.path());
    assert!(has(&e, "network::express::get(\"/x\")", "viaCdn"), "{e:?}");
    assert!(has(&e, "network::deno-http::viaStd", "viaStd"), "{e:?}");
    assert!(!e.iter().any(|(_, t)| t == "notAHandler"), "{e:?}");
}

/// A licensed directory that imports nothing of the project is a copy of
/// a library: its top-level calls name its own functions.
#[test]
fn a_copied_library_credits_no_project_callable_by_name() {
    let tmp = TempDir::new().unwrap();
    let w = |rel: &str, body: &str| write(tmp.path(), rel, body);
    w("LICENSE", "MIT\n");
    w(
        "src/app.js",
        "export function own() {}\nexport function paid() {}\n",
    );
    w("public/js/grid/LICENSE.txt", "MIT\n");
    w("public/js/grid/grid.js", "own();\nfunction own() {}\n");
    // The project's own licensed directory imports the project.
    w("ee/LICENSE", "Commercial\n");
    w(
        "ee/e.js",
        "import '../src/app.js';\npaid();\nfunction paid() {}\n",
    );
    assert_eq!(dead(tmp.path()), BTreeSet::from(["own".to_string()]));
}
