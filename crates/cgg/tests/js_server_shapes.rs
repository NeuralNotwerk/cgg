//! JS/TS server and test-harness shapes: NestJS's other decorators and
//! container hooks, Express middleware through any app-like receiver and
//! built by a factory, route objects (hapi, Fastify) and AdonisJS
//! controller tuples, Vercel AI tools named by their key, Cloudflare
//! Agents' scheduled members, renamed imports used as values, and the
//! test-runner shapes (curried modifiers, receiver-qualified subtests,
//! config-named setup modules, Mocha root hooks, AVA, bun:test,
//! node-tap, QUnit, Deno).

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

fn targets(dir: &Path) -> BTreeSet<String> {
    entries(dir).into_iter().map(|(_, t)| t).collect()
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
fn nestjs_verbs_grpc_federation_events_queues_cqrs_and_lifecycle() {
    let tmp = TempDir::new().unwrap();
    write(
        tmp.path(),
        "src/app.ts",
        "import { Controller, Get, Search, Propfind, Injectable, OnModuleInit } from \"@nestjs/common\";\n\
         import { GrpcMethod, GrpcStreamMethod } from \"@nestjs/microservices\";\n\
         import { Resolver, ResolveReference } from \"@nestjs/graphql\";\n\
         import { OnEvent } from \"@nestjs/event-emitter\";\n\
         import { Processor, OnQueueActive } from \"@nestjs/bull\";\n\
         import { CommandHandler, ICommandHandler, EventsHandler, IEventHandler } from \"@nestjs/cqrs\";\n\
         @Controller(\"x\")\nexport class AppController {\n\
           @Get(\"a\") a() { return 1; }\n\
           @Search(\"s\") s() { return 1; }\n\
           @Propfind(\"p\") p() { return 1; }\n\
           @GrpcMethod(\"Hero\", \"FindOne\") findOne() { return 1; }\n\
           @GrpcStreamMethod(\"Hero\") stream() { return 1; }\n}\n\
         @Resolver(\"User\")\nexport class UserResolver { @ResolveReference() resolveReference() { return 1; } }\n\
         @Injectable()\nexport class Life implements OnModuleInit {\n\
           onModuleInit() { return 1; }\n  helper() { return 2; }\n}\n\
         @Injectable()\nexport class Listener { @OnEvent(\"order.created\") handleOrder() { return 1; } }\n\
         @Processor(\"audio\")\nexport class Audio { @OnQueueActive() onActive() { return 1; } }\n\
         @CommandHandler(Kill)\nexport class KillHandler implements ICommandHandler<Kill> { async execute(c: Kill) { return 1; } }\n\
         @EventsHandler(Ev)\nexport class EvHandler implements IEventHandler<Ev> { handle(e: Ev) { return 1; } }\n",
    );
    let t = targets(tmp.path());
    for want in [
        "AppController.s",
        "AppController.p",
        "AppController.findOne",
        "AppController.stream",
        "UserResolver.resolveReference",
        "Listener.handleOrder",
        "Audio.onActive",
    ] {
        assert!(
            t.iter().any(|x| x.ends_with(want)),
            "{want} not entered: {t:?}"
        );
    }
    let d = dead(tmp.path());
    for live in ["onModuleInit", "KillHandler.execute", "EvHandler.handle"] {
        assert!(!d.iter().any(|x| x.ends_with(live)), "{live} dead: {d:?}");
    }
    assert!(d.iter().any(|x| x.ends_with("Life.helper")), "{d:?}");
}

#[test]
fn express_middleware_through_app_like_receivers_and_factories() {
    let tmp = TempDir::new().unwrap();
    write(
        tmp.path(),
        "package.json",
        "{\"dependencies\":{\"express\":\"4\"}}",
    );
    write(
        tmp.path(),
        "web/members.js",
        // An app built by an in-tree wrapper: no Express import here.
        "const express = require('../shared/express');\n\
         const { makeAuth } = require('./mw');\n\
         function cors(req, res, next) { next(); }\n\
         function limiter(req, res, next) { next(); }\n\
         function plugin() {}\n\
         module.exports = function setup() {\n\
           const membersApp = express('members');\n\
           const adminRouter = express.Router();\n\
           membersApp.use(cors);\n\
           membersApp.use(makeAuth());\n\
           adminRouter.use(limiter);\n\
           const wrapper = make();\n\
           wrapper.use(plugin);\n\
         };\n",
    );
    write(
        tmp.path(),
        "web/mw.js",
        "function makeAuth() { return (req, res, next) => { next(); }; }\n\
         module.exports = { makeAuth };\n",
    );
    write(
        tmp.path(),
        "shared/express.js",
        "const express = require('express');\nmodule.exports = (name) => express();\n\
         module.exports.Router = express.Router;\n",
    );
    let t = targets(tmp.path());
    for want in ["cors", "makeAuth", "limiter"] {
        assert!(t.contains(want), "{want} not entered: {t:?}");
    }
    // `wrapper` holds `app` only as letters, never as a word.
    assert!(!t.contains("plugin"), "{t:?}");
}

#[test]
fn route_objects_and_controller_tuples() {
    let tmp = TempDir::new().unwrap();
    write(
        tmp.path(),
        "hapi/server.js",
        "const Hapi = require('@hapi/hapi');\n\
         function listUsers(request, h) { return []; }\n\
         function onReq(request, h) { return h.continue; }\n\
         const server = Hapi.server({ port: 3000 });\n\
         server.route({ method: 'GET', path: '/users', handler: listUsers });\n\
         server.route([\n\
           { method: 'POST', path: '/users', handler: (request, h) => listUsers() },\n\
           { method: 'GET', path: '/items/{id}', options: { handler: function (request, h) { return 1; } } },\n\
         ]);\n\
         server.ext('onRequest', onReq);\n",
    );
    write(
        tmp.path(),
        "fastify/app.ts",
        "import Fastify from 'fastify';\nconst fastify = Fastify();\n\
         async function getUser(req: any, reply: any) { return 1; }\n\
         async function preH(req: any, reply: any) { return 1; }\n\
         fastify.get('/user/:id', getUser);\n\
         fastify.route({ method: 'POST', url: '/user', handler: async (req, reply) => getUser(req, reply) });\n\
         fastify.addHook('preHandler', preH);\n\
         const cache = new Map(); cache.get('k');\n",
    );
    write(
        tmp.path(),
        "adonis/start/routes.ts",
        "import router from '@adonisjs/core/services/router'\n\
         import UsersController from '#controllers/users_controller'\n\
         const PostsController = () => import('#controllers/posts_controller')\n\
         router.get('/users', [UsersController, 'index'])\n\
         router.post('/posts', [PostsController])\n",
    );
    write(
        tmp.path(),
        "adonis/app/controllers/users_controller.ts",
        "export default class UsersController { async index() { return 1; } helper() { return 2; } }\n",
    );
    write(
        tmp.path(),
        "adonis/app/controllers/posts_controller.ts",
        "export default class PostsController { async handle() { return 1; } }\n",
    );
    let e = entries(tmp.path());
    assert!(
        has(&e, "network::hapi::route(\"GET /users\")", "listUsers"),
        "{e:?}"
    );
    assert!(
        e.iter()
            .any(|(n, _)| n == "network::hapi::route(\"GET /items/{id}\")"),
        "{e:?}"
    );
    assert!(
        has(&e, "network::hapi::ext(\"onRequest\")", "onReq"),
        "{e:?}"
    );
    assert!(
        has(&e, "network::fastify::get(\"/user/:id\")", "getUser"),
        "{e:?}"
    );
    assert!(
        e.iter()
            .any(|(n, _)| n == "network::fastify::route(\"POST /user\")"),
        "{e:?}"
    );
    assert!(
        has(&e, "network::fastify::addhook(\"preHandler\")", "preH"),
        "{e:?}"
    );
    assert!(
        has(
            &e,
            "network::adonisjs::get(\"/users\")",
            "UsersController.index"
        ),
        "{e:?}"
    );
    assert!(
        has(
            &e,
            "network::adonisjs::post(\"/posts\")",
            "PostsController.handle"
        ),
        "{e:?}"
    );
    assert!(!e.iter().any(|(_, t)| t.ends_with("helper")), "{e:?}");
}

#[test]
fn agent_tools_are_named_by_their_key_and_scheduled_members_are_entries() {
    let tmp = TempDir::new().unwrap();
    write(
        tmp.path(),
        "a.ts",
        "import { tool } from 'ai';\nimport { Agent } from 'agents';\n\
         import { helper as h2 } from './lib';\n\
         function fetchWeather(c: string) { return c; }\n\
         async function doSearch(q: any) { return q; }\n\
         export const tools = {\n\
           getWeather: tool({ execute: async ({ city }) => fetchWeather(city) }),\n\
           search: tool({ execute: doSearch }),\n\
         };\n\
         export class MyAgent extends Agent {\n\
           async onStart() { await this.schedule(60, \"cleanup\"); await this.scheduleEvery(30, \"sweep\"); }\n\
           async cleanup() { return 1; }\n  async sweep() { return 1; }\n  async unused() { return 1; }\n}\n\
         export const handlers = { h2 };\n",
    );
    write(
        tmp.path(),
        "lib.ts",
        "export function helper() { return 1; }\nexport function other() { return 1; }\n",
    );
    let e = entries(tmp.path());
    assert!(
        has(&e, "tool::vercel-ai::getWeather", "getWeather.execute"),
        "{e:?}"
    );
    assert!(has(&e, "tool::vercel-ai::search", "doSearch"), "{e:?}");
    assert!(
        e.iter().any(
            |(n, t)| n.starts_with("schedule::cloudflare-agents-schedule")
                && t.ends_with("MyAgent.cleanup")
        ),
        "{e:?}"
    );
    assert!(e.iter().any(|(_, t)| t.ends_with("MyAgent.sweep")), "{e:?}");
    let d = dead(tmp.path());
    // A renamed import used only as a value credits what it imports.
    assert!(!d.iter().any(|x| x == "helper"), "{d:?}");
    assert!(d.iter().any(|x| x == "other"), "{d:?}");
    assert!(d.iter().any(|x| x.ends_with("MyAgent.unused")), "{d:?}");
}

#[test]
fn curried_modifiers_subtests_e2e_specs_and_config_named_setup() {
    let tmp = TempDir::new().unwrap();
    write(
        tmp.path(),
        "package.json",
        "{\"devDependencies\":{\"vitest\":\"1\"}}",
    );
    write(
        tmp.path(),
        "test/a.test.ts",
        "import { describe, it, test } from \"vitest\";\nimport { each } from \"lodash\";\n\
         function h(x: number) { return x; }\n\
         test.each([[1], [2]])(\"adds %i\", (a) => { h(a); });\n\
         describe.each([1])(\"suite %i\", (n) => { h(n); });\n\
         it.for([1])(\"for %i\", (n) => { h(n); });\n\
         test.skipIf(true)(\"skipped\", () => { h(3); });\n\
         each([1], (x) => { h(x); });\n",
    );
    write(
        tmp.path(),
        "test/node.test.mjs",
        "import test from \"node:test\";\nfunction nh() { return 1; }\n\
         test(\"outer\", async (t) => {\n  await t.test(\"inner\", () => { nh(); });\n});\n",
    );
    write(
        tmp.path(),
        "src/app.e2e-spec.ts",
        "import { describe, it } from \"vitest\";\nfunction e2e() { return 1; }\n\
         describe(\"e2e\", () => { it(\"works\", () => { e2e(); }); });\n",
    );
    write(
        tmp.path(),
        "global-setup.ts",
        "export default async function globalSetup() { return 1; }\n",
    );
    write(
        tmp.path(),
        "vitest.config.ts",
        "import { defineConfig } from \"vitest/config\";\n\
         export default defineConfig({ test: { globalSetup: \"./global-setup.ts\" } });\n",
    );
    write(
        tmp.path(),
        "src/notify.ts",
        "export function sendFiled() { return 1; }\n",
    );
    write(
        tmp.path(),
        "test/table.test.ts",
        "import { it } from \"vitest\";\nimport { sendFiled } from \"../src/notify\";\n\
         it.each([{ send: sendFiled }])(\"sends\", ({ send }) => { send(); });\n",
    );
    // The table's values are data the case receives: credited, never
    // entered.
    assert!(!targets(tmp.path()).contains("sendFiled"));
    assert!(!dead(tmp.path()).contains("sendFiled"));
    let e = entries(tmp.path());
    let at = |file: &str, line: u32| {
        e.iter().any(|(n, t)| {
            n.starts_with("test::")
                && (t == &format!("handler_at_{line}")
                    || t.starts_with(&format!("handler_at_{line} @ {file}")))
        })
    };
    let mut lines: Vec<u32> = Vec::new();
    for l in [4, 5, 6, 7] {
        if at("a.test.ts", l) {
            lines.push(l);
        }
    }
    assert_eq!(lines, vec![4, 5, 6, 7], "{e:?}");
    // Bare `each(xs, f)` is lodash's.
    assert!(!at("a.test.ts", 8), "{e:?}");
    assert!(
        e.iter()
            .filter(|(n, _)| n.starts_with("test::node-test"))
            .count()
            >= 2,
        "{e:?}"
    );
    // Four curried cases, the table case, the e2e spec's two blocks and
    // the setup module.
    let vitest = e.iter().filter(|(n, _)| n == "test::vitest").count();
    assert_eq!(vitest, 8, "{e:?}");
    assert!(e.iter().any(|(_, t)| t == "globalSetup"), "{e:?}");
}

#[test]
fn mocha_root_hooks_are_entries() {
    let tmp = TempDir::new().unwrap();
    write(
        tmp.path(),
        ".mocharc.js",
        "module.exports = { require: './test/hooks.js' };\n",
    );
    write(
        tmp.path(),
        "test/hooks.js",
        "exports.mochaHooks = { beforeEach(done) { done(); }, afterAll() {} };\n\
         exports.mochaGlobalSetup = async function () {};\n",
    );
    write(
        tmp.path(),
        "test/a.spec.js",
        "describe('x', () => { it('y', () => {}); });\n",
    );
    let t = targets(tmp.path());
    for want in ["beforeEach", "afterAll", "mochaGlobalSetup"] {
        assert!(t.iter().any(|x| x.ends_with(want)), "{want}: {t:?}");
    }
}

#[test]
fn ava_bun_tap_qunit_and_deno_harnesses() {
    let tmp = TempDir::new().unwrap();
    write(
        tmp.path(),
        "test/ava.test.js",
        "import test from 'ava';\nfunction a() { return 1; }\n\
         test('a', t => { a(); });\ntest.after.always('c', t => { a(); });\n",
    );
    write(
        tmp.path(),
        "test/bun.test.ts",
        "import { test } from \"bun:test\";\nfunction b() { return 1; }\n\
         test(\"x\", () => { b(); });\ntest.if(true)(\"c\", () => { b(); });\n",
    );
    write(
        tmp.path(),
        "test/tap.test.js",
        "const t = require('tap');\nfunction tp() { return 1; }\n\
         t.test('outer', t => { tp(); t.end(); });\n",
    );
    write(
        tmp.path(),
        "test/qunit.test.js",
        "function q() { return 1; }\n\
         QUnit.module('m', hooks => {\n  hooks.beforeEach(() => { q(); });\n  QUnit.test('x', assert => { q(); });\n});\n",
    );
    write(
        tmp.path(),
        "test/deno_test.ts",
        "function d() { return 1; }\n\
         Deno.test(\"d\", async (t) => {\n  await t.step(\"s\", () => { d(); });\n});\n",
    );
    let e = entries(tmp.path());
    let count = |id: &str| {
        e.iter()
            .filter(|(n, _)| n == &format!("test::{id}"))
            .count()
    };
    assert_eq!(count("ava"), 2, "{e:?}");
    assert_eq!(count("bun-test"), 2, "{e:?}");
    assert_eq!(count("node-tap"), 1, "{e:?}");
    assert_eq!(count("qunit"), 3, "{e:?}");
    assert_eq!(count("deno-test"), 2, "{e:?}");
}

/// Qualified names of every callable of a run over `dir`.
fn callables(dir: &Path) -> Vec<String> {
    let out = cgg()
        .args(["-t", "json", "--jobs", "1"])
        .arg(dir)
        .assert()
        .success();
    let g: serde_json::Value =
        serde_json::from_slice(&out.get_output().stdout).expect("json graph");
    g["callables"]
        .as_object()
        .unwrap()
        .values()
        .map(|c| c["qualified_name"].as_str().unwrap_or_default().to_string())
        .collect()
}

#[test]
fn generic_fastify_and_hapi_verbs_register_only_with_their_evidence() {
    // A Fastify app, and a plugin file that never imports Fastify but
    // takes it as `fastify`: both register.
    let tmp = TempDir::new().unwrap();
    write(
        tmp.path(),
        "server.ts",
        "import Fastify from 'fastify';\n\
         const app = Fastify();\n\
         function plug() { return 1; }\n\
         app.register(async (inst: any) => { plug(); });\n\
         app.addHook('onRequest', async () => { plug(); });\n",
    );
    write(
        tmp.path(),
        "plugin.ts",
        "function audit() { return 1; }\n\
         export default async function (fastify: any, opts: any) {\n\
           fastify.addHook('preHandler', async () => { audit(); });\n\
         }\n",
    );
    let e = entries(tmp.path());
    let fastify: Vec<_> = e
        .iter()
        .filter(|(n, _)| n.starts_with("network::fastify::"))
        .collect();
    assert!(
        has(
            &e,
            "network::fastify::addhook(\"onRequest\")",
            "handler_at_5"
        ),
        "{e:?}"
    );
    assert!(
        has(
            &e,
            "network::fastify::addhook(\"preHandler\")",
            "handler_at_3"
        ),
        "{e:?}"
    );
    assert!(
        fastify.iter().any(|(_, t)| t == "handler_at_4"),
        "the register callback: {e:?}"
    );

    // `register`, `addHook`, `ext` and `route` on other receivers, in
    // files with no Fastify or hapi evidence, are ordinary calls: no
    // closure is minted and no entry made, even beside a Fastify app.
    write(
        tmp.path(),
        "hub.ts",
        "export const hub = { register(f: any) { return f; }, addHook(n: string, f: any) { return f; }, ext(n: string, f: any) { return f; } };\n",
    );
    write(
        tmp.path(),
        "a.ts",
        "import { hub } from './hub';\n\
         function work(e: any) { return e; }\n\
         hub.register((e: any) => work(e));\n\
         hub.addHook('x', (e: any) => work(e));\n\
         hub.ext('y', (e: any) => work(e));\n\
         navigator.serviceWorker.register('/sw.js');\n",
    );
    let names = callables(tmp.path());
    let minted: Vec<_> = names
        .iter()
        .filter(|n| n.starts_with("handler_at"))
        .collect();
    // server.ts's two closures and plugin.ts's one; none of a.ts's.
    assert_eq!(minted.len(), 3, "{names:?}");
    let e = entries(tmp.path());
    assert!(
        !e.iter()
            .any(|(n, _)| n.contains("\"x\"") || n.contains("\"y\"")),
        "{e:?}"
    );
}
