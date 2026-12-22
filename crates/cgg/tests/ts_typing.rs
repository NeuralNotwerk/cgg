//! TypeScript/JavaScript receiver typing and related JS/TS readings: a
//! local assigned from a bare call takes the function's declared return
//! type (`Promise<T>` awaited is `T`); computed types (`ReturnType<typeof
//! f>`, `InstanceType<typeof C>`, `Awaited<…>`) on locals and `this.`
//! fields read as what they name; `new ns.T()` is the module's `T`; a
//! namespace `import P = A.B;` is read as `A.B`; a workspace package whose
//! `main` points into a build directory names its source; a Cypress
//! command overwritten in a spec holds for that spec only; and JS/TS
//! top-level code of a vendored file or a coincidental lifecycle name
//! roots nothing in the project.

use assert_cmd::Command;
use std::fs;
use std::path::Path;
use tempfile::TempDir;

fn write_all(root: &Path, files: &[(&str, &str)]) {
    for (name, body) in files {
        let p = root.join(name);
        fs::create_dir_all(p.parent().unwrap()).unwrap();
        fs::write(p, body).unwrap();
    }
}

fn graph(files: &[(&str, &str)], extra: &[&str]) -> serde_json::Value {
    let tmp = TempDir::new().unwrap();
    write_all(tmp.path(), files);
    let out = Command::cargo_bin("cgg")
        .unwrap()
        .args(["-t", "json", "--no-entry-nodes"])
        .args(extra)
        .arg(tmp.path())
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    serde_json::from_slice(&out.stdout).unwrap()
}

/// `(callee qualified name, callee file name, confidence)` for every edge
/// out of `src`, sorted.
fn callees(files: &[(&str, &str)], src: &str) -> Vec<(String, String, String)> {
    callees_with(files, src, &[])
}

fn callees_with(
    files: &[(&str, &str)],
    src: &str,
    extra: &[&str],
) -> Vec<(String, String, String)> {
    let g = graph(files, extra);
    let c = &g["callables"];
    let f = &g["files"];
    let qn = |id: &serde_json::Value| {
        c[id.as_str().unwrap()]["qualified_name"]
            .as_str()
            .unwrap()
            .to_string()
    };
    let file_of = |id: &serde_json::Value| {
        let fid = c[id.as_str().unwrap()]["file"].as_str().unwrap();
        f[fid]["path"]
            .as_str()
            .unwrap()
            .rsplit('/')
            .next()
            .unwrap()
            .to_string()
    };
    let mut v: Vec<(String, String, String)> = g["edges"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|e| qn(&e["src"]) == src)
        .map(|e| {
            (
                qn(&e["dst"]),
                file_of(&e["dst"]),
                e["confidence"].as_str().unwrap_or_default().to_string(),
            )
        })
        .collect();
    v.sort();
    v.dedup();
    v
}

fn edge(dst: &str, file: &str, conf: &str) -> (String, String, String) {
    (dst.to_string(), file.to_string(), conf.to_string())
}

const CLASSES: &str = "export class Channel { send(m: string) { return m; } }\n\
     export class Other { send(m: string) { return m; } }\n\
     export class Store { save() {} }\n";

#[test]
fn a_bare_call_local_takes_the_declared_return_type() {
    let files = [
        ("c.ts", CLASSES),
        (
            "a.ts",
            "import { Channel, Store } from './c';\n\
             function getChannel(): Channel<number> { return new Channel(); }\n\
             async function loadStore(): Promise<Store> { return new Store(); }\n\
             export function useIt() { const channel = getChannel(); channel.send('x'); }\n\
             export async function useAwait() { const s = await loadStore(); s.save(); }\n\
             export function unawaited() { const p = loadStore(); p.save(); }\n",
        ),
    ];
    let got = callees(&files, "useIt");
    assert!(
        got.contains(&edge("Channel.send", "c.ts", "high")),
        "{got:?}"
    );
    assert!(!got.iter().any(|(d, _, _)| d == "Other.send"), "{got:?}");
    let got = callees(&files, "useAwait");
    assert!(got.contains(&edge("Store.save", "c.ts", "high")), "{got:?}");
    // A promise is not what it resolves to.
    let got = callees(&files, "unawaited");
    assert!(
        !got.iter().any(|(d, _, c)| d == "Store.save" && c == "high"),
        "{got:?}"
    );
}

/// A return type naming no class with members in the tree (an object
/// `type` alias, a type parameter) types nothing: the call keeps its
/// untyped by-name reading.
#[test]
fn a_return_type_naming_no_class_types_nothing() {
    let files = [
        (
            "p.ts",
            "export type Tabs = {\n    ctl(a: string): string;\n};\n\
             export function createTabs(): Tabs {\n    return { ctl(a) { return a; } };\n}\n\
             export function pick<T>(): T { return null as any; }\n\
             export class Store { ctl() {} }\n",
        ),
        (
            "u.ts",
            "import { createTabs, pick } from './p';\n\
             export function viaAlias() { const tabs = createTabs(); tabs.ctl('x'); }\n\
             export function viaParam() { const s = pick(); s.ctl(); }\n",
        ),
    ];
    let alias = callees(&files, "viaAlias");
    assert!(
        alias.iter().any(|(q, _, _)| q == "ctl"),
        "alias return lost the by-name edge: {alias:?}"
    );
    let param = callees(&files, "viaParam");
    assert!(
        param.iter().any(|(q, _, _)| q == "Store.ctl"),
        "type-parameter return typed the local: {param:?}"
    );
}

#[test]
fn an_imported_function_types_its_result_and_a_dependency_does_not() {
    let files = [
        (
            "c.ts",
            "export class Store { save() {} }\nexport class Cache { save() {} }\n",
        ),
        (
            "make.ts",
            "import { Store } from './c';\n\
             export function makeStore(): Store { return new Store(); }\n",
        ),
        (
            "a.ts",
            "import { makeStore } from './make';\n\
             export function viaTree() { const s = makeStore(); s.save(); }\n",
        ),
        (
            "b.ts",
            "import { makeStore } from 'some-dependency';\n\
             export function viaDep() { const s = makeStore(); s.save(); }\n",
        ),
        (
            "p.ts",
            "export function viaParam(makeStore: () => any) { const s = makeStore(); s.save(); }\n",
        ),
    ];
    // The class the declaration names, not every `save` (the class is not
    // imported here, so the lookup by its name is `medium`).
    assert_eq!(
        callees(&files, "viaTree"),
        vec![
            edge("Store.save", "c.ts", "medium"),
            edge("makeStore", "make.ts", "high"),
        ]
    );
    // A dependency's function, or a parameter, says nothing of the tree's.
    for src in ["viaDep", "viaParam"] {
        let got = callees(&files, src);
        assert!(
            got.contains(&edge("Cache.save", "c.ts", "medium")),
            "{src}: {got:?}"
        );
    }
}

#[test]
fn computed_types_on_locals_and_fields_read_as_what_they_name() {
    let files = [
        ("c.ts", CLASSES),
        (
            "a.ts",
            "import { Channel, Other, Store } from './c';\n\
             function getChannel(): Channel { return new Channel(); }\n\
             async function loadStore(): Promise<Store> { return new Store(); }\n\
             export function computed() {\n\
               let c: ReturnType<typeof getChannel> = null as any; c.send('y');\n\
               let i: InstanceType<typeof Other> = null as any; i.send('z');\n\
               let w: Awaited<ReturnType<typeof loadStore>> = null as any; w.save();\n\
             }\n\
             export class Holder {\n\
               private ch: ReturnType<typeof getChannel>;\n\
               constructor() { this.ch = getChannel(); }\n\
               run() { this.ch.send('q'); }\n\
             }\n",
        ),
    ];
    let got = callees(&files, "computed");
    for want in [
        edge("Channel.send", "c.ts", "high"),
        edge("Other.send", "c.ts", "high"),
        edge("Store.save", "c.ts", "high"),
    ] {
        assert!(got.contains(&want), "{want:?} in {got:?}");
    }
    assert_eq!(
        callees(&files, "Holder.run"),
        vec![edge("Channel.send", "c.ts", "high")]
    );
}

#[test]
fn a_construction_through_a_namespace_import_is_the_modules_class() {
    let files = [
        (
            "models.ts",
            "export class User { constructor(public n: string) {} greet() { return this.n; } }\n",
        ),
        (
            "other.ts",
            "export class User { constructor(public n: string) {} greet() { return 'o'; } }\n",
        ),
        (
            "main.ts",
            "import * as models from './models';\n\
             export function run() { const u = new models.User('a'); u.greet(); }\n",
        ),
    ];
    assert_eq!(
        callees(&files, "run"),
        vec![
            edge("User.constructor", "models.ts", "high"),
            edge("User.greet", "models.ts", "high"),
        ]
    );
}

#[test]
fn a_namespace_import_alias_reads_as_its_target() {
    let g = graph(
        &[(
            "shapes.ts",
            "namespace Shapes.Polygons {\n\
               export function make() { return 2; }\n\
             }\n\
             namespace App {\n\
               import P = Shapes.Polygons;\n\
               export function draw() {\n\
                 P.make();\n\
                 Shapes.Polygons.make();\n\
               }\n\
             }\n\
             export function outside() { P.make(); }\n",
        )],
        &[],
    );
    let callables = &g["callables"];
    let mut bound: Vec<(u64, &str, &str)> = g["edges"]
        .as_array()
        .unwrap()
        .iter()
        .map(|e| {
            (
                e["site_line"].as_u64().unwrap(),
                callables[e["dst"].as_str().unwrap()]["qualified_name"]
                    .as_str()
                    .unwrap(),
                e["confidence"].as_str().unwrap(),
            )
        })
        .collect();
    bound.sort_unstable();
    assert_eq!(
        bound,
        vec![
            (7, "Shapes.Polygons.make", "high"),
            (8, "Shapes.Polygons.make", "high"),
        ]
    );
    // Outside the namespace the alias is not in scope.
    let open: Vec<(u64, &str)> = g["unresolved"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|u| u["name"] == "make")
        .map(|u| {
            (
                u["site_line"].as_u64().unwrap(),
                u["receiver_hint"].as_str().unwrap_or_default(),
            )
        })
        .collect();
    assert_eq!(open, vec![(11, "P")]);
}

#[test]
fn a_package_main_in_a_build_directory_names_its_source() {
    let files = [
        (
            "packages/core/package.json",
            r#"{ "name": "@acme/core", "main": "dist/server.js", "types": "dist/server.d.ts" }"#,
        ),
        (
            "packages/core/src/server.ts",
            "export function start(): number { return 1; }\n",
        ),
        (
            "packages/other/src/server.ts",
            "export function start(): number { return 2; }\n",
        ),
        (
            "packages/app/package.json",
            r#"{ "name": "@acme/app", "dependencies": { "@acme/core": "*" } }"#,
        ),
        (
            "packages/app/src/main.ts",
            "import { start } from '@acme/core';\nexport function boot() { start(); }\n",
        ),
    ];
    assert_eq!(
        callees(&files, "boot"),
        vec![edge("start", "server.ts", "high")]
    );
    // And the one in `core`, not `other`.
    let g = graph(&files, &[]);
    let c = &g["callables"];
    let f = &g["files"];
    let dst = g["edges"]
        .as_array()
        .unwrap()
        .iter()
        .find(|e| c[e["src"].as_str().unwrap()]["qualified_name"] == "boot")
        .map(|e| {
            let fid = c[e["dst"].as_str().unwrap()]["file"].as_str().unwrap();
            f[fid]["path"].as_str().unwrap().to_string()
        })
        .unwrap();
    assert!(dst.ends_with("packages/core/src/server.ts"), "{dst}");
}

#[test]
fn a_cypress_overwrite_in_a_spec_holds_for_that_spec_only() {
    let files = [
        (
            "cypress/support/commands.ts",
            "Cypress.Commands.add('hubPublish', (name: string) => { cy.log(name); });\n",
        ),
        (
            "cypress/e2e/a.cy.ts",
            "describe('a', () => {\n\
               Cypress.Commands.overwrite('hubPublish', (_orig: any, name: string) => { cy.log(name); });\n\
               function stepA() { cy.hubPublish('x'); }\n\
             });\n",
        ),
        (
            "cypress/e2e/b.cy.ts",
            "describe('b', () => {\n\
               Cypress.Commands.overwrite('hubPublish', (_orig: any, name: string) => { cy.log(name); });\n\
             });\n",
        ),
        (
            "cypress/e2e/c.cy.ts",
            "function stepC() { cy.hubPublish('y'); }\n",
        ),
    ];
    // Its own spec's wrapper, never another spec's, nor the support
    // file's registration it replaces there.
    assert_eq!(
        callees(&files, "stepA"),
        vec![edge("handler_at_2", "a.cy.ts", "medium")]
    );
    // A spec with no overwrite reaches the support file's.
    assert_eq!(
        callees(&files, "stepC"),
        vec![edge("handler_at_1", "commands.ts", "medium")]
    );
}

/// Dead-code findings of a run, by qualified name.
fn dead(files: &[(&str, &str)]) -> Vec<String> {
    let tmp = TempDir::new().unwrap();
    write_all(tmp.path(), files);
    let out = Command::cargo_bin("cgg")
        .unwrap()
        .args([
            "--dead-code",
            "--no-graph",
            "--dead-code-format",
            "json",
            "--dead-code-confidence",
            "low",
        ])
        .arg(tmp.path())
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let d: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    let mut v: Vec<String> = d["findings"]
        .as_array()
        .unwrap()
        .iter()
        .map(|f| f["qualified_name"].as_str().unwrap().to_string())
        .collect();
    v.sort();
    v
}

#[test]
fn vendored_top_level_code_and_foreign_lifecycle_names_root_nothing() {
    let got = dead(&[
        (
            "assets/vendors/lib/lib.js",
            "var lib = { each: function (xs) { return xs; } };\nlib.each([1]);\nlib.refresh();\n",
        ),
        (
            "app/main.js",
            "function refresh() { return 1; }\n\
             class Point { equals(o) { return o; } hashCode() { return 1; } __set__(v) { return v; } toString() { return 'p'; } }\n\
             module.exports = { Point };\n",
        ),
    ]);
    for name in ["refresh", "Point.equals", "Point.hashCode", "Point.__set__"] {
        assert!(
            got.iter().any(|g| g == name),
            "{name} not reported: {got:?}"
        );
    }
    // The runtime does call `toString`; the vendored file's own `each`
    // is still credited by its own top-level call.
    for name in ["Point.toString", "each"] {
        assert!(!got.iter().any(|g| g == name), "{name} reported: {got:?}");
    }
}

#[test]
fn a_module_scope_arrow_is_no_node_and_its_calls_are_the_modules() {
    let files = [
        (
            "hub.ts",
            "export const hub = { register(f: any) { return f; } };\n",
        ),
        (
            "a.ts",
            "import { hub } from './hub';\n\
             function work(e: any) { return e; }\n\
             hub.register((e: any) => work(e));\n",
        ),
    ];
    let g = graph(&files, &[]);
    let names: Vec<&str> = g["callables"]
        .as_object()
        .unwrap()
        .values()
        .map(|c| c["qualified_name"].as_str().unwrap())
        .collect();
    assert!(
        !names.iter().any(|n| n.starts_with("handler_at")),
        "{names:?}"
    );
    let got = callees_with(&files, "<module>:a.ts", &["--module-scope-calls"]);
    assert!(got.contains(&edge("work", "a.ts", "high")), "{got:?}");
}
