//! `--externals`: a call through a library value another in-tree file
//! binds (`imported-receiver`): `from core import hub` then `hub.on(…)`,
//! with `hub = fancyfw.Hub()` in `core.py`; a JS/TS export, a Go
//! package `var`, a Lua module table's member, a Rust `static`, a JVM
//! type's static member, a Kotlin top-level property.
//!
//! One row per language the pass follows across files; the others carry
//! a reason in `NA`. A row names the sites that must reach a library
//! through the other file (`symbol`, `evidence`), always at `medium`, and
//! the calls that must stay unattributed: a parameter shadowing the
//! imported name, a module-level name rebound inside a function, a name
//! the other file binds twice.

use assert_cmd::Command;
use std::fs;
use std::path::Path;
use tempfile::TempDir;

fn write(dir: &Path, name: &str, body: &str) {
    let p = dir.join(name);
    if let Some(parent) = p.parent() {
        fs::create_dir_all(parent).unwrap();
    }
    fs::write(p, body).unwrap();
}

fn run(dir: &Path, args: &[&str]) -> Vec<u8> {
    let out = Command::cargo_bin("cgg")
        .unwrap()
        .arg(dir)
        .args(args)
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "cgg failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    out.stdout
}

fn report(dir: &Path) -> serde_json::Value {
    let out = run(
        dir,
        &[
            "--externals=all",
            "--externals-format",
            "json",
            "--no-graph",
            "-q",
        ],
    );
    serde_json::from_slice(&out).expect("externals JSON on stdout")
}

/// `(symbol, evidence, confidence)` of every attributed site.
fn sites(doc: &serde_json::Value) -> Vec<(String, String, String)> {
    doc["libraries"]
        .as_array()
        .unwrap()
        .iter()
        .flat_map(|l| l["sites"].as_array().unwrap().iter())
        .map(|s| {
            (
                s["symbol"].as_str().unwrap().to_string(),
                s["evidence"].as_str().unwrap().to_string(),
                s["confidence"].as_str().unwrap().to_string(),
            )
        })
        .collect()
}

/// The names of the unattributed sites.
fn unattributed(doc: &serde_json::Value) -> Vec<String> {
    doc["unattributed"]
        .as_array()
        .unwrap()
        .iter()
        .map(|u| u["name"].as_str().unwrap().to_string())
        .collect()
}

struct Row {
    lang: &'static str,
    files: &'static [(&'static str, &'static str)],
    /// `(symbol, evidence)` sites that must be reported at `medium`.
    expect: &'static [(&'static str, &'static str)],
    /// Call names that must stay unattributed.
    unattributed: &'static [&'static str],
}

const IR: &str = "imported-receiver";

const ROWS: &[Row] = &[
    Row {
        lang: "python",
        files: &[
            ("app/__init__.py", "from .core import hub as rehub\n"),
            (
                "app/core.py",
                "import fancyfw\nimport flask\n\nhub = fancyfw.Hub()\napp = flask.Flask(__name__)\n\
                 bus = fancyfw.Bus()\n\ndef reset():\n    global bus\n    bus = None\n\n\
                 twice = fancyfw.Hub()\ntwice = fancyfw.Other()\n",
            ),
            (
                "app/handlers.py",
                "from app.core import hub, app, bus, twice\nfrom . import core as c\nimport app.core as m2\n\
                 from app import rehub\n\n\
                 @hub.on(\"tick\")\ndef on_tick(data):\n    pass\n\n\
                 @app.route(\"/x\")\ndef view():\n    pass\n\n\
                 def later():\n    hub.register(on_tick)\n    c.hub.emit(\"go\")\n    m2.app.add_url_rule(\"/y\")\n\
                 \x20   h = hub\n    h.fire()\n    rehub.relay()\n    bus.publish()\n    twice.pick()\n\n\
                 def shadow(hub):\n    hub.listen(\"z\")\n",
            ),
        ],
        expect: &[
            ("Hub.on", IR),
            ("Flask.route", IR),
            ("Hub.register", IR),
            ("Hub.emit", IR),
            ("Flask.add_url_rule", IR),
            ("Hub.fire", IR),
            ("Hub.relay", IR),
        ],
        unattributed: &["listen", "publish", "pick"],
    },
    Row {
        lang: "javascript",
        files: &[
            (
                "core.js",
                "import { Hub } from 'fancyjs';\nimport Redis from 'ioredis';\n\
                 export const hub = new Hub();\nexport const redis = new Redis();\n\
                 export let moving = new Hub();\nexport function swap() { moving = null; }\n\
                 module.exports.client = new Hub();\n",
            ),
            ("index.js", "export { hub as reHub } from './core';\n"),
            (
                "main.js",
                "import { hub, redis, moving } from './core';\nimport * as core from './core';\n\
                 import { reHub } from './index';\nconst c2 = require('./core');\n\
                 function f() {\n  hub.on('tick');\n  redis.get('k');\n  core.hub.emit('x');\n\
                 \x20 c2.client.send('y');\n  reHub.relay();\n  moving.shift();\n}\n\
                 function g(hub) { hub.listen('z'); }\n",
            ),
        ],
        expect: &[
            ("Hub.on", IR),
            ("Redis.get", IR),
            ("Hub.emit", IR),
            ("Hub.send", IR),
            ("Hub.relay", IR),
        ],
        unattributed: &["listen", "shift"],
    },
    Row {
        lang: "typescript",
        files: &[
            (
                "core.ts",
                "import { Hub } from 'fancyjs';\nexport const hub: Hub = new Hub();\n",
            ),
            (
                "main.ts",
                "import { hub } from './core';\nexport function f(): void {\n  hub.on('tick');\n}\n",
            ),
        ],
        expect: &[("Hub.on", IR)],
        unattributed: &[],
    },
    Row {
        lang: "go",
        files: &[
            ("go.mod", "module example.com/app\n\ngo 1.21\n"),
            (
                "pkg/store/db.go",
                "package store\n\nimport \"github.com/redis/go-redis/v9\"\n\n\
                 var Rdb = redis.NewClient(&redis.Options{})\nvar lower = redis.NewClient(nil)\n",
            ),
            (
                "pkg/store/use.go",
                "package store\n\nfunc q() {\n\tRdb.Get(nil, \"k\")\n\tlower.Ping(nil)\n}\n\n\
                 func p(Rdb int) {\n\tRdb.Listen()\n}\n",
            ),
            (
                "main.go",
                "package main\n\nimport \"example.com/app/pkg/store\"\n\n\
                 func main() {\n\tstore.Rdb.Set(nil, \"k\", 1, 0)\n}\n",
            ),
        ],
        expect: &[
            ("NewClient(…).Get", IR),
            ("NewClient(…).Ping", IR),
            ("NewClient(…).Set", IR),
        ],
        unattributed: &["Listen"],
    },
    Row {
        lang: "lua",
        files: &[
            (
                "core.lua",
                "local redis = require(\"redis\")\nlocal M = {}\n\
                 M.client = redis.connect(\"127.0.0.1\", 6379)\nreturn M\n",
            ),
            (
                "main.lua",
                "local core = require(\"core\")\nlocal function f()\n  core.client:ping()\nend\n\
                 local function g(core)\n  core.client:listen()\nend\n",
            ),
        ],
        expect: &[("connect(…).ping", IR)],
        unattributed: &["listen"],
    },
    Row {
        lang: "rust",
        files: &[
            (
                "Cargo.toml",
                "[package]\nname = \"ex\"\nversion = \"0.1.0\"\n[dependencies]\nreqwest = \"0.11\"\nonce_cell = \"1\"\n",
            ),
            (
                "src/core.rs",
                "use once_cell::sync::Lazy;\nuse reqwest::Client;\n\
                 pub static CLIENT: Lazy<Client> = Lazy::new(|| Client::new());\n",
            ),
            (
                "src/main.rs",
                "mod core;\nuse crate::core::CLIENT;\n\nfn main() {\n    CLIENT.get(\"x\");\n}\n",
            ),
        ],
        expect: &[("Client::get", IR)],
        unattributed: &[],
    },
    Row {
        lang: "java",
        files: &[
            (
                "com/ex/Core.java",
                "package com.ex;\nimport okhttp3.OkHttpClient;\n\
                 public class Core { public static final OkHttpClient CLIENT = new OkHttpClient(); }\n",
            ),
            (
                "com/ex/Use.java",
                "package com.ex;\npublic class Use { void f() { Core.CLIENT.newCall(null); } }\n",
            ),
        ],
        expect: &[("OkHttpClient.newCall", IR)],
        unattributed: &[],
    },
    Row {
        lang: "kotlin",
        files: &[
            (
                "Core.kt",
                "package com.ex\nimport okhttp3.OkHttpClient\nval client = OkHttpClient()\n",
            ),
            (
                "Use.kt",
                "package com.ex.use\nimport com.ex.client\nfun f() { client.newCall(null) }\n",
            ),
            // An object's and a companion's members: imported by name,
            // through a nested type, `Companion` or `by lazy`, and of an
            // object the grammar reads as an expression.
            (
                "Own.kt",
                "package com.ex\nimport okhttp3.OkHttpClient\n\
                 object Net { val a = OkHttpClient()\n  val lz by lazy { OkHttpClient() }\n\
                 \x20 val two by lazy { warm(); OkHttpClient() }\n\
                 \x20 object Deep { val d = OkHttpClient() }\n}\n\
                 class H { companion object { val s = OkHttpClient() } }\n\
                 object Odd {\n  fun x() {}\n  val o = OkHttpClient() }\n\
                 fun warm() {}\n",
            ),
            (
                "UseOwn.kt",
                "package com.ex.use\nimport com.ex.H\nimport com.ex.H.Companion.s\nimport com.ex.Net\n\
                 import com.ex.Net.a\nimport com.ex.Odd\n\
                 fun g() { a.dispatcher() }\nfun h() { Net.lz.connectionPool() }\n\
                 fun i() { Net.Deep.d.cache() }\nfun j() { H.Companion.s.dns() }\n\
                 fun k() { s.proxy() }\nfun l() { Odd.o.cookieJar() }\n\
                 fun m() { Net.two.untold() }\n",
            ),
        ],
        expect: &[
            ("OkHttpClient.newCall", IR),
            ("OkHttpClient.dispatcher", IR),
            ("OkHttpClient.connectionPool", IR),
            ("OkHttpClient.cache", IR),
            ("OkHttpClient.dns", IR),
            ("OkHttpClient.proxy", IR),
            ("OkHttpClient.cookieJar", IR),
        ],
        unattributed: &["untold"],
    },
    Row {
        lang: "scala",
        files: &[
            (
                "Core.scala",
                "package ex\nimport okhttp3.OkHttpClient\nobject Core { val http = new OkHttpClient() }\n",
            ),
            (
                "Use.scala",
                "package ex\nobject Use { def f(): Unit = { Core.http.newCall(null) } }\n",
            ),
        ],
        expect: &[("OkHttpClient.newCall", IR)],
        unattributed: &[],
    },
    Row {
        lang: "groovy",
        files: &[
            (
                "Core.groovy",
                "import okhttp3.OkHttpClient\nclass Core { static OkHttpClient http = new OkHttpClient() }\n",
            ),
            (
                "Use.groovy",
                "class Use { def f() { Core.http.newCall(null) } }\n",
            ),
        ],
        expect: &[("OkHttpClient.newCall", IR)],
        unattributed: &[],
    },
];

/// Binding languages with no row, and why.
const NA: &[(&str, &str)] = &[
    (
        "csharp",
        "usings are namespace wildcards: the receiver follower attributes no C# value to a library even within its own file, so there is nothing to carry across files",
    ),
    (
        "swift",
        "module imports are wildcards: a global's value (`let session = Session()`) is not attributed in its own file",
    ),
    (
        "dart",
        "library imports are wildcards (`import 'package:dio/dio.dart'`): a top-level value is not attributed in its own file",
    ),
    (
        "php",
        "a module-level value is a global or a static property assigned outside the class body (`Core::$http = new Client()`), neither of which the bindings record",
    ),
    (
        "ruby",
        "a constant (`REDIS = Redis.new`) is not a recorded binding: `require` binds no name",
    ),
];

fn check(row: &Row) -> Result<(), String> {
    let tmp = TempDir::new().unwrap();
    for (name, body) in row.files {
        write(tmp.path(), name, body);
    }
    let doc = report(tmp.path());
    let got = sites(&doc);
    let unattr = unattributed(&doc);
    let mut errs = Vec::new();
    for (symbol, evidence) in row.expect {
        match got.iter().find(|(s, e, _)| s == symbol && e == evidence) {
            None => errs.push(format!("missing {symbol} ({evidence})")),
            Some((_, _, c)) if c != "medium" => {
                errs.push(format!("{symbol} ({evidence}) at {c}, not medium"))
            }
            _ => {}
        }
    }
    for name in row.unattributed {
        if !unattr.iter().any(|u| u == name) {
            errs.push(format!("`{name}` attributed"));
        }
    }
    for (s, e, c) in &got {
        let followed = matches!(
            e.as_str(),
            "call-result-receiver"
                | "constructed-receiver"
                | "typed-receiver"
                | "imported-receiver"
        );
        if followed && c == "high" {
            errs.push(format!("{s} ({e}) is high"));
        }
    }
    if errs.is_empty() {
        Ok(())
    } else {
        Err(format!(
            "{}: {} — got {got:?}, unattributed {unattr:?}",
            row.lang,
            errs.join("; ")
        ))
    }
}

#[test]
fn imported_values_reach_the_library_that_made_them() {
    let failures: Vec<String> = ROWS.iter().filter_map(|r| check(r).err()).collect();
    assert!(
        failures.is_empty(),
        "{} of {} languages failed:\n{}",
        failures.len(),
        ROWS.len(),
        failures.join("\n")
    );
}

#[test]
fn every_binding_language_has_a_row_or_a_reason() {
    let missing: Vec<&str> = cgg_lang::receiver_bindings::BINDING_LANGS
        .iter()
        .copied()
        .filter(|l| !ROWS.iter().any(|r| r.lang == *l) && !NA.iter().any(|(n, _)| n == l))
        .collect();
    assert!(missing.is_empty(), "no row or reason for {missing:?}");
}

/// An import cycle (`a` re-exports `b`'s name, `b` `a`'s) ends.
#[test]
fn a_reexport_cycle_ends() {
    let tmp = TempDir::new().unwrap();
    write(tmp.path(), "pkg/__init__.py", "");
    write(tmp.path(), "pkg/a.py", "from pkg.b import hub\n");
    write(tmp.path(), "pkg/b.py", "from pkg.a import hub\n");
    write(
        tmp.path(),
        "pkg/main.py",
        "from pkg.a import hub\n\ndef f():\n    hub.on(\"x\")\n",
    );
    let doc = report(tmp.path());
    assert!(unattributed(&doc).iter().any(|u| u == "on"), "{doc}");
}

#[test]
fn following_receivers_changes_no_edge_of_the_default_run() {
    let key = |e: &serde_json::Value| {
        (
            e["src"].as_str().unwrap().to_string(),
            e["dst"].as_str().unwrap().to_string(),
            e["site_byte"].as_u64().unwrap(),
            e["confidence"].as_str().unwrap().to_string(),
        )
    };
    for row in ROWS {
        let tmp = TempDir::new().unwrap();
        for (name, body) in row.files {
            write(tmp.path(), name, body);
        }
        let plain: serde_json::Value =
            serde_json::from_slice(&run(tmp.path(), &["-t", "json", "-q"])).unwrap();
        let sink = TempDir::new().unwrap();
        let rep = sink.path().join("externals.txt");
        let ext: serde_json::Value = serde_json::from_slice(&run(
            tmp.path(),
            &[
                "-t",
                "json",
                "-q",
                "--externals=all",
                "--externals-report",
                rep.to_str().unwrap(),
            ],
        ))
        .unwrap();
        let ext_edges: std::collections::HashSet<_> =
            ext["edges"].as_array().unwrap().iter().map(key).collect();
        for e in plain["edges"].as_array().unwrap() {
            assert!(
                ext_edges.contains(&key(e)),
                "{}: default edge {e} lost under --externals",
                row.lang
            );
        }
        for id in plain["callables"].as_object().unwrap().keys() {
            assert!(
                ext["callables"].get(id).is_some(),
                "{}: callable {id} lost",
                row.lang
            );
        }
    }
}

#[test]
fn the_report_does_not_depend_on_worker_count() {
    for row in ROWS {
        let tmp = TempDir::new().unwrap();
        for (name, body) in row.files {
            write(tmp.path(), name, body);
        }
        let args = |jobs: &'static str| {
            [
                "--externals=all",
                "--externals-format",
                "json",
                "--no-graph",
                "-q",
                "--jobs",
                jobs,
            ]
        };
        let one = run(tmp.path(), &args("1"));
        let four = run(tmp.path(), &args("4"));
        assert_eq!(one, four, "{}: report differs by --jobs", row.lang);
    }
}

/// A Kotlin import without `.*` ends in a declaration, so a top-level
/// function's own name is no part of the library it comes from.
#[test]
fn a_lowercase_kotlin_import_belongs_to_its_package() {
    let tmp = TempDir::new().unwrap();
    write(
        tmp.path(),
        "lib/Help.kt",
        "package demo.lib\nfun helper() {}\n",
    );
    write(
        tmp.path(),
        "A.kt",
        "package demo.app\nimport demo.lib.helper\nimport io.mockk.every\n\
         import kotlinx.coroutines.delay as pause\nimport kotlinx.coroutines.flow.*\n\
         import kotlinx.coroutines.launch\nimport kotlinx.coroutines.runBlocking\n\
         fun f() { runBlocking { launch { }; pause(1); every { }; helper() } }\n",
    );
    let doc = report(tmp.path());
    let libs: Vec<&str> = doc["libraries"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|l| l["library"].as_str().or(l["name"].as_str()))
        .collect();
    assert_eq!(
        libs.iter()
            .copied()
            .collect::<std::collections::BTreeSet<_>>(),
        ["io.mockk", "kotlinx.coroutines", "kotlinx.coroutines.flow"].into(),
        "{doc:#}"
    );
    let got = sites(&doc);
    for name in ["runBlocking", "launch", "delay", "every"] {
        assert!(got.iter().any(|(s, _, _)| s == name), "{name}: {got:?}");
    }
}
