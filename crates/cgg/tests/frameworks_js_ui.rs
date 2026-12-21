//! JS/TS UI frameworks and file-convention servers: React class
//! components, Angular hooks, injection and templates, Vue and Svelte
//! lifecycles, Nitro handlers and Next.js App Router conventions.

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::Path;

use assert_cmd::prelude::*;
use std::process::Command;
use tempfile::TempDir;

fn cgg() -> Command {
    Command::cargo_bin("cgg").expect("cgg binary")
}

fn tree(files: &[(&str, &str)]) -> TempDir {
    let tmp = TempDir::new().unwrap();
    for (rel, body) in files {
        let p = tmp.path().join(rel);
        fs::create_dir_all(p.parent().unwrap_or(Path::new("."))).unwrap();
        fs::write(p, body).unwrap();
    }
    tmp
}

struct Dead {
    /// Root qualified name -> detail.
    roots: BTreeMap<String, String>,
    /// Qualified names of every finding.
    findings: BTreeSet<String>,
}

fn dead(dir: &Path) -> Dead {
    let out = cgg()
        .args([
            "--dead-code",
            "--dead-code-format",
            "json",
            "--no-graph",
            "--jobs",
            "1",
        ])
        .arg(dir)
        .assert()
        .success();
    let doc: serde_json::Value =
        serde_json::from_slice(&out.get_output().stdout).expect("dead-code json");
    let roots = doc["roots"]
        .as_array()
        .unwrap()
        .iter()
        .map(|r| {
            (
                r["qualified_name"].as_str().unwrap_or_default().to_string(),
                r["detail"].as_str().unwrap_or_default().to_string(),
            )
        })
        .collect();
    let findings = doc["findings"]
        .as_array()
        .unwrap()
        .iter()
        .map(|f| f["qualified_name"].as_str().unwrap_or_default().to_string())
        .collect();
    Dead { roots, findings }
}

struct Graph {
    /// Every callable's qualified name.
    callables: BTreeSet<String>,
    /// `(entry node, target)` qualified names of every `entry` edge.
    entries: BTreeSet<(String, String)>,
    /// `(caller, callee)` of every `http` channel edge.
    http: BTreeSet<(String, String)>,
}

fn graph(dir: &Path) -> Graph {
    let out = dir.join("g.json");
    cgg()
        .args(["--jobs", "1", "-q", "-t", "json", "-o"])
        .arg(&out)
        .arg(dir)
        .assert()
        .success();
    let g: serde_json::Value =
        serde_json::from_str(&fs::read_to_string(&out).unwrap()).unwrap();
    fs::remove_file(&out).unwrap();
    let qn = |id: &serde_json::Value| -> String {
        g["callables"][id.as_str().unwrap()]["qualified_name"]
            .as_str()
            .unwrap()
            .to_string()
    };
    let callables = g["callables"]
        .as_object()
        .unwrap()
        .values()
        .map(|c| c["qualified_name"].as_str().unwrap().to_string())
        .collect();
    let edges = g["edges"].as_array().unwrap();
    let entries = edges
        .iter()
        .filter(|e| qn(&e["src"]).starts_with("<framework-entry>"))
        .map(|e| (qn(&e["src"]), qn(&e["dst"])))
        .collect();
    let http = edges
        .iter()
        .filter(|e| e["resolver"] == "channel" && e["via"]["family"] == "http")
        .map(|e| (qn(&e["src"]), qn(&e["dst"])))
        .collect();
    Graph {
        callables,
        entries,
        http,
    }
}

fn entered(g: &Graph, node_suffix: &str, target: &str) -> bool {
    g.entries
        .iter()
        .any(|(s, d)| s.ends_with(node_suffix) && d == target)
}

/// A class component's `render` is React's to call; a `render` on a
/// class deriving nothing of React's stays reportable.
#[test]
fn react_class_components_root_render() {
    let tmp = tree(&[
        (
            "src/Board.jsx",
            "import React, { PureComponent } from 'react';\n\
             export class Board extends React.Component {\n  render() { return this.cell(); }\n  cell() { return 1; }\n}\n\
             export class Tile extends PureComponent {\n  render() { return 2; }\n}\n",
        ),
        (
            "src/report.js",
            "export class Report {\n  render() { return 'x'; }\n}\n",
        ),
    ]);
    let d = dead(tmp.path());
    assert!(
        d.roots
            .get("Board.render")
            .is_some_and(|r| r.contains("react-class")),
        "{:?}",
        d.roots
    );
    assert!(
        d.roots
            .get("Tile.render")
            .is_some_and(|r| r.contains("react-class"))
    );
    assert!(!d.findings.contains("Board.cell"), "{:?}", d.findings);
    assert!(d.findings.contains("Report.render"), "{:?}", d.findings);
}

const NG_COMPONENT: &str = r#"import { Component, Injectable, OnDestroy } from '@angular/core';

@Injectable({ providedIn: 'root' })
export class UserService {
  constructor(private http: HttpClient) {}
  load() { return 1; }
}

@Component({
  selector: 'app-user',
  templateUrl: './user.component.html',
  host: { '(window:resize)': 'onResize($event)' },
})
export class UserComponent {
  constructor(private users: UserService) {}
  ngOnInit() { this.users.load(); }
  onSave() {}
  close() {}
  isBusy() { return false; }
  onResize(e) {}
  get total() { return 2; }
  unused() {}
}

@Component({
  selector: 'app-inline',
  template: `<button (click)="toggle()">{{ label() }}</button>`,
})
export class InlineComponent {
  toggle() {}
  label() { return 'x'; }
}

export class Plain {
  constructor() {}
}
"#;

const NG_TEMPLATE: &str = r#"<div>
  <button (click)="form.valid && onSave(); dialogRef.close()" [disabled]="isBusy()">Save</button>
  <span>{{ total }}</span>
</div>
"#;

/// Angular calls `ngOnInit` whether or not the class implements `OnInit`,
/// constructs an `@Injectable`/`@Component` class through its injector,
/// and calls what the template and `host` bindings name.
#[test]
fn angular_hooks_injection_and_template_bindings() {
    let tmp = tree(&[
        ("src/app/user.component.ts", NG_COMPONENT),
        ("src/app/user.component.html", NG_TEMPLATE),
    ]);
    let d = dead(tmp.path());
    for live in [
        "UserComponent.ngOnInit",
        "UserService.constructor",
        "UserComponent.constructor",
        "UserComponent.onSave",
        "UserComponent.isBusy",
        "UserComponent.total",
        "UserComponent.onResize",
        "InlineComponent.toggle",
        "InlineComponent.label",
    ] {
        assert!(
            !d.findings.contains(live),
            "{live} reported: {:?}",
            d.findings
        );
    }
    // Not the injector's, and not named bare by the template
    // (`dialogRef.close()` is another object's).
    for reported in [
        "Plain.constructor",
        "UserComponent.unused",
        "UserComponent.close",
    ] {
        assert!(
            d.findings.contains(reported),
            "{reported}: {:?}",
            d.findings
        );
    }
    let g = graph(tmp.path());
    assert!(entered(
        &g,
        "angular-template::(click)",
        "UserComponent.onSave"
    ));
    assert!(entered(
        &g,
        "angular-template::(click)",
        "InlineComponent.toggle"
    ));
    assert!(entered(
        &g,
        "angular-template::render",
        "UserComponent.isBusy"
    ));
    assert!(entered(
        &g,
        "angular-template::(window:resize)",
        "UserComponent.onResize"
    ));
}

/// `analyze` reads only the tree it was given: a `templateUrl` climbing
/// out of the root, written absolute, or naming an in-tree symlink to a
/// file outside it reads nothing, while an in-tree template still binds.
#[test]
fn angular_template_urls_never_leave_the_tree() {
    let outer = tree(&[
        (
            "outside/secret.html",
            "<button (click)=\"leak()\">x</button>\n",
        ),
        (
            "outside/linked-target.html",
            "<button (click)=\"viaLink()\">x</button>\n",
        ),
        (
            "outside/absolute.html",
            "<button (click)=\"viaAbsolute()\">x</button>\n",
        ),
        (
            "root/src/ok.html",
            "<button (click)=\"fine()\">x</button>\n",
        ),
    ]);
    let abs = outer.path().join("outside/absolute.html");
    let component = format!(
        "import {{ Component }} from '@angular/core';\n\
         @Component({{ selector: 'a-ok', templateUrl: './ok.html' }})\n\
         export class OkComponent {{\n  fine() {{}}\n}}\n\
         @Component({{ selector: 'a-up', templateUrl: '../../outside/secret.html' }})\n\
         export class UpComponent {{\n  leak() {{}}\n}}\n\
         @Component({{ selector: 'a-abs', templateUrl: '{}' }})\n\
         export class AbsComponent {{\n  viaAbsolute() {{}}\n}}\n\
         @Component({{ selector: 'a-link', templateUrl: './linked.html' }})\n\
         export class LinkComponent {{\n  viaLink() {{}}\n}}\n",
        abs.to_string_lossy().replace('\\', "/")
    );
    let root = outer.path().join("root");
    fs::write(root.join("src/a.component.ts"), component).unwrap();
    #[cfg(unix)]
    std::os::unix::fs::symlink(
        outer.path().join("outside/linked-target.html"),
        root.join("src/linked.html"),
    )
    .unwrap();
    let g = graph(&root);
    assert!(
        entered(&g, "angular-template::(click)", "OkComponent.fine"),
        "{:?}",
        g.entries
    );
    for leaked in [
        "UpComponent.leak",
        "AbsComponent.viaAbsolute",
        "LinkComponent.viaLink",
    ] {
        assert!(
            !g.entries.iter().any(|(_, d)| d == leaked),
            "{leaked} bound from a file outside the tree: {:?}",
            g.entries
        );
    }
}

/// The injector's decorators are Angular's only in a file importing
/// Angular: a NestJS `@Injectable()` beside an Angular app is not.
#[test]
fn angular_injection_needs_an_angular_file() {
    let tmp = tree(&[
        ("client/app.component.ts", NG_COMPONENT),
        ("client/user.component.html", NG_TEMPLATE),
        (
            "api/users.service.ts",
            "import { Injectable } from '@nestjs/common';\n\
             @Injectable()\nexport class UsersService {\n  constructor(private db: Db) {}\n}\n",
        ),
    ]);
    let d = dead(tmp.path());
    assert!(
        d.roots
            .get("UsersService.constructor")
            .is_none_or(|r| !r.contains("angular")),
        "{:?}",
        d.roots
    );
}

/// Vue: an Options-API hook by name in a file importing Vue, and the
/// callbacks handed to Composition-API hooks; a LiveView hook object's
/// `mounted()` and `fs.watch`'s callback are not Vue's.
#[test]
fn vue_lifecycle_hooks_and_composition_callbacks() {
    let tmp = tree(&[
        (
            "src/widget.js",
            "import { defineComponent, onMounted, watch, ref } from 'vue';\n\
             export default defineComponent({\n  mounted() { this.load(); },\n  methods: { load() { fetchAll(); } },\n});\n\
             export function useThing() {\n  const x = ref(0);\n  onMounted(() => { start(); });\n  watch(x, changed);\n}\n\
             function fetchAll() {}\nfunction start() {}\nfunction changed() {}\n",
        ),
        (
            "assets/hooks.js",
            "export const Hooks = { Chart: { mounted() { draw(); } } };\nfunction draw() {}\n",
        ),
        (
            "src/panel.ts",
            "import { h } from 'vue';\n\
             export default {\n  setup() { boot(); },\n  render() { return h('div'); },\n};\nfunction boot() {}\n",
        ),
        (
            "src/files.js",
            "import fs from 'fs';\nimport { ref } from 'vue';\n\
             export function follow(p) { fs.watch(p, () => { reload(); }); }\nfunction reload() {}\n",
        ),
    ]);
    let g = graph(tmp.path());
    assert!(
        entered(&g, "vue-lifecycle::mounted", "mounted"),
        "{:?}",
        g.entries
    );
    assert!(
        entered(&g, "vue-lifecycle::setup", "setup"),
        "{:?}",
        g.entries
    );
    assert!(
        entered(&g, "vue-lifecycle::render", "render"),
        "{:?}",
        g.entries
    );
    assert!(
        entered(&g, "vue-lifecycle::changed", "changed"),
        "{:?}",
        g.entries
    );
    assert!(
        g.entries
            .iter()
            .any(|(s, d)| s.contains("vue-lifecycle") && d == "handler_at_8"),
        "{:?}",
        g.entries
    );
    // The hook object's method and `fs.watch`'s closure: no entry, and
    // the closure is not minted (its call stays with `follow`).
    assert!(
        !g.entries
            .iter()
            .any(|(_, d)| d.ends_with("Chart.mounted") || d == "Hooks.Chart.mounted")
    );
    assert!(!g.callables.contains("handler_at_3"), "{:?}", g.callables);
}

/// Svelte's lifecycle functions, and `$effect` in a Svelte 5
/// `*.svelte.js` module, which imports nothing.
#[test]
fn svelte_lifecycle_and_rune_modules() {
    let tmp = tree(&[
        (
            "src/life.js",
            "import { onMount, onDestroy } from 'svelte';\n\
             export function setup() {\n  onMount(() => { begin(); });\n  onDestroy(stop);\n}\n\
             function begin() {}\nfunction stop() {}\n",
        ),
        (
            "src/counter.svelte.js",
            "export function createCounter() {\n  let n = $state(0);\n\n  $effect(() => { log(n); });\n  return n;\n}\nfunction log() {}\n",
        ),
    ]);
    let g = graph(tmp.path());
    assert!(
        entered(&g, "svelte-lifecycle::stop", "stop"),
        "{:?}",
        g.entries
    );
    assert!(
        g.entries
            .iter()
            .any(|(s, d)| s.contains("svelte-lifecycle") && d == "handler_at_3"),
        "{:?}",
        g.entries
    );
    assert!(
        g.entries
            .iter()
            .any(|(s, d)| s.contains("svelte-lifecycle") && d == "handler_at_4"),
        "{:?}",
        g.entries
    );
}

/// Nitro (Nuxt's server, or a standalone app over h3): a handler file's
/// `defineEventHandler(…)` serves the route its path names, and a client
/// request reaches it; a gulpfile's `watch(…)` mints nothing.
#[test]
fn nitro_handlers_are_routed_by_their_files() {
    let tmp = tree(&[
        (
            "server/nitro.config.ts",
            "export default defineNitroConfig({});\n",
        ),
        (
            "server/utils/user.ts",
            "import type { H3Event } from 'h3';\nexport function who(e: H3Event) { return 1; }\n",
        ),
        (
            "server/api/auth/login.post.ts",
            "export default defineEventHandler(async (event) => {\n  return 1;\n});\n",
        ),
        (
            "server/api/index.ts",
            "export default defineEventHandler(() => 'ok');\n",
        ),
        (
            "server/middleware/log.ts",
            "export default defineEventHandler((event) => { note(event); });\nfunction note(e) {}\n",
        ),
        (
            "web/login.ts",
            "export async function doLogin() {\n  return fetch('/api/auth/login', { method: 'POST' });\n}\n",
        ),
        (
            "gulpfile.js",
            "const { watch } = require('gulp');\nfunction build() {}\nexports.default = function () {\n  watch('src/*.js', () => { build(); });\n};\n",
        ),
    ]);
    let g = graph(tmp.path());
    let routed = |route: &str| {
        g.entries
            .iter()
            .any(|(s, _)| s.ends_with(&format!("nitro::{route}")))
    };
    assert!(routed("POST /api/auth/login"), "{:?}", g.entries);
    assert!(routed("/api"), "{:?}", g.entries);
    assert!(
        g.http
            .iter()
            .any(|(s, d)| s == "doLogin" && d.starts_with("handler_at_")),
        "{:?}",
        g.http
    );
    assert_eq!(
        g.entries
            .iter()
            .filter(|(s, _)| s.contains("nitro::"))
            .count(),
        3,
        "{:?}",
        g.entries
    );
    assert!(!g.callables.contains("handler_at_4"), "{:?}", g.callables);
}

/// Next.js App Router conventions beyond `page`: layouts, their
/// `generateViewport`, loading/error boundaries and metadata files.
#[test]
fn nextjs_layouts_boundaries_and_metadata_files() {
    let tmp = tree(&[
        ("next.config.js", "module.exports = {};\n"),
        (
            "app/dashboard/layout.tsx",
            "import type { Metadata } from 'next';\nexport function generateViewport() { return {}; }\nexport default function DashboardLayout({ children }) { return children; }\n",
        ),
        (
            "app/dashboard/page.tsx",
            "import Link from 'next/link';\nexport default function Page() { return null; }\n",
        ),
        (
            "app/dashboard/loading.tsx",
            "export default function Loading() { return null; }\n",
        ),
        (
            "app/sitemap.ts",
            "export default function sitemap() { return []; }\n",
        ),
        ("instrumentation.ts", "export function register() {}\n"),
    ]);
    let g = graph(tmp.path());
    for (route, target) in [
        ("nextjs::/dashboard", "DashboardLayout"),
        ("nextjs::/dashboard", "generateViewport"),
        ("nextjs::/dashboard", "Loading"),
        ("nextjs::/", "sitemap"),
    ] {
        assert!(entered(&g, route, target), "{target}: {:?}", g.entries);
    }
    assert!(
        g.entries
            .iter()
            .any(|(s, d)| s.contains("nextjs") && d == "register"),
        "{:?}",
        g.entries
    );
}
