//! The registrar engine across files and languages: what detects a rule
//! (calls, configuration files, a JS/TS twin, import case), wrappers of
//! registrars, minted closure names, objects and types handed to a
//! registrar, and routes named by a constant of another file.

use std::collections::BTreeSet;
use std::fs;
use std::path::Path;

use assert_cmd::Command;
use tempfile::TempDir;

fn tree(files: &[(&str, &str)]) -> TempDir {
    let tmp = TempDir::new().unwrap();
    for (rel, body) in files {
        let p = tmp.path().join(rel);
        fs::create_dir_all(p.parent().unwrap()).unwrap();
        fs::write(p, body).unwrap();
    }
    tmp
}

/// The JSON graph and the stderr (coverage table) of a run.
fn run(dir: &Path) -> (serde_json::Value, String) {
    let out = Command::cargo_bin("cgg")
        .unwrap()
        .args(["-t", "json", "--jobs", "1"])
        .arg(dir)
        .assert()
        .success();
    let o = out.get_output();
    (
        serde_json::from_slice(&o.stdout).expect("json graph"),
        String::from_utf8_lossy(&o.stderr).into_owned(),
    )
}

/// Every entry edge as `entry -> target`, `<framework-entry>::` dropped.
fn entries(dir: &Path) -> BTreeSet<String> {
    let (g, _) = run(dir);
    let name = |id: &serde_json::Value| -> String {
        g["callables"][id.as_str().unwrap_or_default()]["qualified_name"]
            .as_str()
            .unwrap_or_default()
            .to_string()
    };
    g["edges"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|e| e["via"]["kind"] == "framework_entry")
        .map(|e| {
            format!(
                "{} -> {}",
                name(&e["src"]).replace("<framework-entry>::", ""),
                name(&e["dst"])
            )
        })
        .collect()
}

#[track_caller]
fn has(got: &BTreeSet<String>, want: &str) {
    assert!(got.contains(want), "{want}: {got:#?}");
}

#[test]
fn a_harness_word_or_a_runtime_scheme_is_no_evidence() {
    let tmp = tree(&[
        (
            "schema.ts",
            "import { z } from 'zod';\nexport const s = z.string().describe('x');\n",
        ),
        (
            "a.test.ts",
            "import { test } from 'bun:test';\ntest('a', () => {});\n",
        ),
    ]);
    let (_, err) = run(tmp.path());
    assert!(!err.contains("js-test-globals"), "{err}");
    assert!(!err.contains("bun-serve"), "{err}");
    assert!(err.contains("bun-test"), "{err}");
    // Called bare it still is; and `bun` itself is still the runtime's.
    let tmp = tree(&[
        (
            "a.test.js",
            "describe('a', () => { it('b', () => {}); });\n",
        ),
        (
            "srv.ts",
            "import { serve } from 'bun';\nexport const p = 1;\n",
        ),
    ]);
    let (_, err) = run(tmp.path());
    assert!(err.contains("js-test-globals"), "{err}");
    assert!(err.contains("bun-serve"), "{err}");
}

#[test]
fn a_config_file_of_any_language_detects_its_rule() {
    let suite = "describe('a', () => {\n  it('b', () => {});\n});\n";
    for (config, body) in [
        (".mocharc.json", "{}"),
        (".mocharc.yml", "spec: test\n"),
        (".mocharc.js", "module.exports = {};\n"),
    ] {
        let tmp = tree(&[(config, body), ("a.test.ts", suite)]);
        let got = entries(tmp.path());
        assert!(
            !got.is_empty() && got.iter().all(|e| e.starts_with("test::mocha")),
            "{config}: {got:#?}"
        );
    }
}

#[test]
fn a_js_app_activates_its_typescript_route_modules() {
    let routes = "function list(req: any, res: any) {}\n\
                  export default function (router: any) { router.get('/x', list); }\n";
    let app = "const express = require('express');\nconst app = express();\n\
               app.get('/', (req, res) => res.end());\n";
    let tmp = tree(&[("app.js", app), ("routes.ts", routes)]);
    has(
        &entries(tmp.path()),
        "network::express::get('/x') -> list"
            .replace('\'', "\"")
            .as_str(),
    );
    // The twin row is no gap of its own.
    let tmp = tree(&[("app.js", app), ("util.ts", "export function f() {}\n")]);
    let (_, err) = run(tmp.path());
    assert!(!err.contains("seen, no rules express"), "{err}");
}

#[test]
fn php_namespaces_ignore_case_in_detection() {
    let tmp = tree(&[
        (
            "r.php",
            "<?php\nuse illuminate\\support\\facades\\Route;\nuse App\\Ctl;\n\
             Route::get('/x', [Ctl::class, 'show']);\n",
        ),
        (
            "Ctl.php",
            "<?php\nnamespace App;\nclass Ctl { public function show() {} }\n",
        ),
    ]);
    has(
        &entries(tmp.path()),
        "network::laravel::get(\"/x\") -> Ctl::show",
    );
}

#[test]
fn deno_serves_without_an_import_and_npm_specifiers_name_their_package() {
    let tmp = tree(&[(
        "a.ts",
        "Deno.serve((req) => h(req));\nfunction h(r: Request) { return new Response(''); }\n",
    )]);
    let got = entries(tmp.path());
    assert!(
        got.iter()
            .any(|e| e.contains("deno-http") && e.ends_with("-> handler_at_1")),
        "{got:#?}"
    );
    let tmp = tree(&[(
        "b.ts",
        "import express from 'npm:express@4';\nconst app = express();\n\
         function list(req, res) {}\napp.get('/x', list);\n",
    )]);
    has(
        &entries(tmp.path()),
        "network::express::get(\"/x\") -> list",
    );
}

#[test]
fn a_sphinx_event_is_not_a_django_signal() {
    let tmp = tree(&[
        (
            "app/hooks.py",
            "from django.db.models.signals import post_save\n\
             def saved(**k): pass\npost_save.connect(saved)\n",
        ),
        (
            "docs/ext.py",
            "def on_init(app): pass\n\
             def setup(app: Sphinx) -> None:\n    app.connect('builder-inited', on_init)\n",
        ),
        (
            "docs/conf.py",
            "def fix(app): pass\ndef setup(app):\n    app.connect('source-read', fix)\n",
        ),
        // Another toolkit's object, in a file with no Sphinx evidence.
        (
            "ui.py",
            "def shown(w): pass\nclass W:\n    def setup(self):\n        \
             self.app.connect('activate', shown)\n",
        ),
    ]);
    let got = entries(tmp.path());
    has(&got, "lifecycle::django-hooks::hooks.saved -> hooks.saved");
    has(
        &got,
        "lifecycle::sphinx-extension::connect(\"builder-inited\") -> ext.on_init",
    );
    has(&got, "lifecycle::sphinx-extension::ext.setup -> ext.setup");
    has(
        &got,
        "lifecycle::sphinx-extension::connect(\"source-read\") -> conf.fix",
    );
    assert_eq!(got.len(), 5, "{got:#?}");
}

/// Two closures on one line, in each plugin that mints them: each has its
/// own name and its own entry, and one alone on its line keeps the short
/// form.
#[test]
fn closures_sharing_a_line_have_names_of_their_own() {
    for (files, short, columns) in [
        (
            &[(
                "a.test.js",
                "describe('a', () => { it('b', () => {}); });\nit('c', () => {});\n",
            )][..],
            "handler_at_2",
            &["handler_at_1_15", "handler_at_1_31"][..],
        ),
        (
            &[(
                "m.go",
                "package main\nimport \"github.com/gin-gonic/gin\"\nfunc main() {\n\tr := gin.Default()\n\
                 \tr.GET(\"/a\", func(c *gin.Context) {}); r.GET(\"/b\", func(c *gin.Context) {})\n\
                 \tr.GET(\"/c\", func(c *gin.Context) {})\n}\n",
            )],
            "main.handler_at_6",
            &["main.handler_at_5_14", "main.handler_at_5_52"],
        ),
        (
            &[(
                "r.php",
                "<?php\nuse Illuminate\\Support\\Facades\\Route;\n\
                 Route::get('/a', function () {}); Route::get('/b', fn () => 1);\n\
                 Route::get('/c', function () {});\n",
            )],
            "handler_at_4",
            &["handler_at_3_18", "handler_at_3_52"],
        ),
        (
            &[(
                "a.rb",
                "require 'sinatra'\nget('/a') { 1 }; get('/b') { 2 }\nget('/c') { 3 }\n",
            )],
            "handler_at_3",
            &["handler_at_2_11", "handler_at_2_28"],
        ),
        (
            &[(
                "c.clj",
                "(ns app.c (:require [compojure.core :refer [GET defroutes]]))\n\
                 (defroutes r (GET \"/a\" [] (str 1)) (GET \"/b\" [] (str 2)))\n",
            )],
            "",
            &["handler_at_2_27", "handler_at_2_49"],
        ),
    ] {
        let tmp = tree(files);
        let (g, _) = run(tmp.path());
        let names: Vec<&str> = g["callables"]
            .as_object()
            .unwrap()
            .values()
            .filter_map(|c| c["qualified_name"].as_str())
            .filter(|n| n.contains("handler_at"))
            .collect();
        for want in columns.iter().chain([&short]) {
            assert!(names.iter().any(|n| n.ends_with(want)), "{want}: {names:?}");
        }
        let distinct: BTreeSet<&&str> = names.iter().collect();
        assert_eq!(distinct.len(), names.len(), "{names:?}");
        let got = entries(tmp.path());
        for want in columns {
            assert!(got.iter().any(|e| e.ends_with(want)), "{want}: {got:#?}");
        }
    }
}
