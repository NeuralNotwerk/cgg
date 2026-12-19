//! `--externals`: calls through a receiver that is a local, a parameter or
//! a field, followed back to the value the source bound it to.
//!
//! One row per language whose bindings `cgg_lang::receiver_bindings`
//! records. A row names the sites that must reach a library through their
//! receiver (`symbol`, `evidence`), always at `medium` and never `high`,
//! and the calls that must stay unattributed: a reassigned name, a
//! parameter with no declared type, a function taken out of a module
//! (`from m import f; f().x()`), an element or payload accessor's result.
//! `every_binding_language_has_a_row_or_a_reason` keeps the table whole.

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

const ROWS: &[Row] = &[
    Row {
        lang: "python",
        files: &[
            (
                "app.py",
                "import psycopg2\nimport httpx\nimport queue\nimport requests\n\
                 from aiohttp import web\nfrom psycopg2.extensions import make_dsn\n\n\
                 def run(s):\n    conn = psycopg2.connect(\"d\")\n    cur = conn.cursor()\n    cur.execute(s)\n\n\
                 def reassigned(s, other):\n    conn = psycopg2.connect(\"d\")\n    conn = other\n    conn.commit()\n\n\
                 def param_shadow(conn):\n    conn.rollback()\n\n\
                 def element():\n    q = queue.Queue()\n    item = q.get()\n    item.process()\n\n\
                 def payload(u):\n    r = requests.get(u)\n    r.json().keys_of()\n\n\
                 def selective():\n    c = make_dsn(\"d\")\n    c.close()\n\n\
                 class Client:\n    def __init__(self):\n        self._c = httpx.AsyncClient()\n\n\
                 \x20   async def go(self):\n        return await self._c.post(\"u\")\n\n\
                 def setup(app: web.Application):\n    app.router.add_get(\"/x\", setup)\n    app.freeze()\n",
            ),
            // A file named like the local: not a name in Python's scope.
            ("hub.py", "def helper():\n    return 1\n"),
            (
                "main.py",
                "from fancypy import Hub\n\nhub = Hub()\n\ndef go():\n    hub.emit(\"a\")\n",
            ),
            // A module below its library is written before the type.
            (
                "plot.py",
                "import fancyplot.graph_objects as fgo\n\ndef draw():\n    fig = fgo.Figure()\n    fig.add_trace(1)\n",
            ),
            // A capitalized module alias is no type: the module names it.
            (
                "tree.py",
                "import fancyxml.etree.Tree as ET\n\ndef root(p):\n    tree = ET.parse(p)\n    return tree.getroot()\n",
            ),
            // A loaded native library's functions are its own native
            // symbols, never the loader's.
            (
                "native.py",
                "import ctypes\n\ndef native():\n    lib = ctypes.cdll.LoadLibrary(\"libz.so\")\n    lib.deflate(1)\n    c = ctypes.CDLL(\"libc.so.6\")\n    c.printf(b\"x\")\n",
            ),
        ],
        expect: &[
            ("connect(…).cursor", "call-result-receiver"),
            // `cur.execute(s)` sends SQL: a `sql` site named by its verb,
            // `<dynamic>` for text computed at run time, keeping the
            // receiver evidence that named the library.
            ("<dynamic>", "call-result-receiver"),
            ("get(…).json", "call-result-receiver"),
            ("AsyncClient.post", "constructed-receiver"),
            ("Application.router.add_get", "typed-receiver"),
            ("Application.freeze", "typed-receiver"),
            ("Hub.emit", "constructed-receiver"),
            ("graph_objects.Figure.add_trace", "constructed-receiver"),
            ("etree.Tree.parse(…).getroot", "call-result-receiver"),
            ("deflate", "loaded-library-receiver"),
            ("printf", "loaded-library-receiver"),
        ],
        unattributed: &["commit", "rollback", "process", "keys_of", "close"],
    },
    Row {
        lang: "typescript",
        files: &[
            ("hub.ts", "export function x() { return 1; }\n"),
            (
                "main.ts",
                "import { Hub } from \"fancyjs\";\nimport express from \"express\";\n\
                 const hub = new Hub();\nexport function go() {\n  hub.emit(\"a\");\n}\n\
                 export function srv() {\n  const app = express();\n  app.listen(3);\n}\n\
                 class K {\n  private h: Hub;\n  constructor() { this.h = new Hub(); }\n  run() { this.h.fire(); }\n}\n",
            ),
        ],
        expect: &[
            ("Hub.emit", "constructed-receiver"),
            ("express(…).listen", "call-result-receiver"),
            ("Hub.fire", "typed-receiver"),
        ],
        unattributed: &[],
    },
    Row {
        lang: "javascript",
        files: &[(
            "main.js",
            "const express = require('express');\nconst fancyjs = require('fancyjs');\nfunction h() {}\n\
             const app = express();\napp.get('/x', h);\n\
             function inner() {\n  const r = express.Router();\n  r.post('/y', h);\n}\n\
             const hub = new fancyjs.Hub();\nhub.register(h);\n\
             class Svc {\n  constructor() { this.client = new fancyjs.Client(); }\n  run() { this.client.send(1); }\n}\n\
             function later() {\n  const p = fancyjs.start();\n  p.then(h);\n}\n\
             function code() {\n  return fancyjs.hash().update(1).digest(\"hex\").padStart(8).toUpperCase();\n}\n\
             function api() {\n  return fancyjs(app).get(\"/x\").expect(200);\n}\n",
        )],
        expect: &[
            ("express(…).get", "call-result-receiver"),
            ("Router(…).post", "call-result-receiver"),
            ("Hub.register", "constructed-receiver"),
            ("Client.send", "constructed-receiver"),
            // A fluent API's own `get` does not end its chain.
            ("fancyjs(…).expect", "chain-head"),
        ],
        // A promise's `then` is no library's, nor a string's methods once
        // a digest made one.
        unattributed: &["then", "padStart", "toUpperCase"],
    },
    Row {
        lang: "go",
        files: &[(
            "main.go",
            "package main\n\nimport (\n\t\"github.com/gin-gonic/gin\"\n\t\"github.com/redis/go-redis/v9\"\n\t\"github.com/apache/thrift/lib/go/thrift\"\n)\n\n\
             type S struct {\n\tc *redis.Client\n}\n\n\
             func (s *S) get() {\n\ts.c.Set(nil, \"k\", 1, 0)\n}\n\n\
             func write(p thrift.TProtocol) {\n\tp.WriteI64(1)\n}\n\n\
             func main() {\n\tr := gin.Default()\n\tg := r.Group(\"/api\")\n\tg.POST(\"/y\", nil)\n}\n",
        )],
        expect: &[
            ("Default(…).Group(…).POST", "call-result-receiver"),
            ("Client.Set", "typed-receiver"),
            ("lib/go/thrift.TProtocol.WriteI64", "typed-receiver"),
        ],
        unattributed: &[],
    },
    Row {
        lang: "java",
        files: &[(
            "com/acme/App.java",
            "package com.acme;\n\nimport okhttp3.OkHttpClient;\nimport okhttp3.Request;\nimport io.javalin.Javalin;\n\n\
             public class App {\n    private OkHttpClient client = new OkHttpClient();\n\n\
             \x20   void fetch(Request req) {\n        client.newCall(req).execute();\n        req.url();\n    }\n\n\
             \x20   void start() {\n        var app = Javalin.create();\n        var rt = app.router();\n        rt.mount(\"/x\");\n    }\n\n\
             \x20   boolean named(Request req) {\n        return req.method().equals(\"GET\");\n    }\n\n\
             \x20   long when(String s) {\n        return org.joda.time.Instant.parse(s).getMillis();\n    }\n}\n",
        )],
        expect: &[
            ("OkHttpClient.newCall(…).execute", "call-result-receiver"),
            ("Javalin.create(…).router(…).mount", "call-result-receiver"),
            ("Request.url", "typed-receiver"),
        ],
        // `equals` on what a getter returned may be a `String`'s.
        unattributed: &["equals"],
    },
    Row {
        lang: "groovy",
        files: &[(
            "App.groovy",
            "import okhttp3.OkHttpClient\n\nclass App {\n    OkHttpClient client = new OkHttpClient()\n\
             \x20   def go() {\n        def b = client.newBuilder()\n        b.build()\n    }\n}\n",
        )],
        expect: &[
            ("OkHttpClient.newBuilder", "typed-receiver"),
            ("OkHttpClient.newBuilder(…).build", "call-result-receiver"),
        ],
        unattributed: &[],
    },
    Row {
        lang: "kotlin",
        files: &[(
            "App.kt",
            "import okhttp3.OkHttpClient\n\nclass App {\n    private val ok = OkHttpClient()\n\
             \x20   fun go() {\n        val b = ok.newBuilder()\n        b.build()\n    }\n\
             \x20   fun more() {\n        OkHttpClient.Builder().build().also { }\n    }\n\n\
             \x20   fun kept() {\n        OkHttpClient.Builder().apply { }.build()\n    }\n}\n",
        )],
        expect: &[
            ("OkHttpClient.newBuilder", "constructed-receiver"),
            ("OkHttpClient.newBuilder(…).build", "call-result-receiver"),
            // `apply` hands back its receiver: the chain stays on it.
            ("OkHttpClient(…).build", "chain-head"),
        ],
        // A scope function is Kotlin's, whatever value it runs on.
        unattributed: &["also"],
    },
    Row {
        lang: "scala",
        files: &[(
            "App.scala",
            "import akka.actor.ActorSystem\nimport sttp.client3.HttpClientSyncBackend\n\n\
             class App(sys: ActorSystem) {\n  private val backend = HttpClientSyncBackend()\n\
             \x20 def go(): Unit = {\n    backend.close()\n    val d = sys.dispatcher\n    d.execute(null)\n  }\n}\n",
        )],
        expect: &[
            ("HttpClientSyncBackend.close", "constructed-receiver"),
            ("ActorSystem.dispatcher.execute", "typed-receiver"),
        ],
        unattributed: &[],
    },
    Row {
        lang: "php",
        files: &[(
            "App.php",
            "<?php\nnamespace App;\nuse GuzzleHttp\\Client;\n\nclass App {\n    private $client;\n\
             \x20   function __construct() { $this->client = new Client(); }\n\
             \x20   function go() {\n        $this->client->request('GET', 'u');\n        $r = $this->client->get('u');\n        $r->getBody();\n    }\n}\n",
        )],
        expect: &[
            ("Client::request", "constructed-receiver"),
            ("Client::get", "constructed-receiver"),
        ],
        // `get` hands back the program's response, not a client.
        unattributed: &["getBody"],
    },
    Row {
        lang: "rust",
        files: &[
            (
                "Cargo.toml",
                "[package]\nname = \"app\"\nversion = \"0.1.0\"\n",
            ),
            (
                "src/lib.rs",
                "use reqwest::Client;\nuse reqwest::blocking;\n\npub struct S { c: Client }\n\n\
                 impl S {\n    pub async fn go(&self, other: &reqwest::Client) {\n        other.post(\"u\");\n        self.c.head(\"v\");\n    }\n}\n\n\
                 pub fn fetch() {\n    let r = blocking::get(\"u\").unwrap();\n    r.text();\n    let s = blocking::get(\"v\");\n    s.is_ok();\n}\n",
            ),
        ],
        // Receivers propagation typed: a type it inferred, never `high`.
        expect: &[
            ("Client::post", "typed-receiver"),
            ("Client::head", "typed-receiver"),
            // `unwrap` hands back what the library call returned.
            ("blocking::get(…)::text", "call-result-receiver"),
        ],
        // `Option`/`Result` methods are std's.
        unattributed: &["unwrap", "is_ok"],
    },
    Row {
        lang: "lua",
        files: &[(
            "main.lua",
            "local redis = require(\"redis\")\nlocal ffi = require(\"ffi\")\n\nlocal function go()\n  local client = redis.connect(\"127.0.0.1\", 6379)\n  client:ping()\nend\n\n\
             local function native()\n  local z = ffi.load(\"z\")\n  z.deflateInit()\nend\n\nreturn { go = go, native = native }\n",
        )],
        // A loaded native library's functions are its own native symbols.
        expect: &[
            ("connect(…).ping", "call-result-receiver"),
            ("deflateInit", "loaded-library-receiver"),
        ],
        unattributed: &[],
    },
];

/// Binding languages with no row, and why.
const NA: &[(&str, &str)] = &[
    (
        "csharp",
        "a `using` imports a whole namespace, so a bare type names no library; the existing sole-wildcard rung is all a file with one `using` can say",
    ),
    (
        "swift",
        "`import M` imports a whole module, so a bare type names no library",
    ),
    (
        "dart",
        "an unprefixed `import` imports a whole library, so a bare type names no library; a prefixed one is already a qualified import",
    ),
    (
        "ruby",
        "`require` binds no constant, so no receiver's head is bound to a library",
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
            "call-result-receiver" | "constructed-receiver" | "typed-receiver"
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
fn receivers_reach_the_library_that_made_their_value() {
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

/// The libraries the report names.
fn library_names(doc: &serde_json::Value) -> Vec<String> {
    doc["libraries"]
        .as_array()
        .unwrap()
        .iter()
        .map(|l| l["name"].as_str().unwrap().to_string())
        .collect()
}

/// A receiver typed with the tree's own type is followed into the tree,
/// never into a library: a Go package of a `go.mod` module whose name has
/// no dot (which Go's standard-library rule would otherwise claim), and a
/// PHP class in a namespace a file of the tree declares.
#[test]
fn the_trees_own_modules_and_namespaces_are_no_library() {
    let tmp = TempDir::new().unwrap();
    write(tmp.path(), "go.mod", "module acme-svc\n\ngo 1.22\n");
    write(
        tmp.path(),
        "internal/app/app.go",
        "package app\n\ntype Instance struct{}\n\nfunc (i *Instance) Own() {}\n",
    );
    write(
        tmp.path(),
        "api/api.go",
        "package api\n\nimport \"acme-svc/internal/app\"\n\n\
         func Handle(i *app.Instance) {\n\ti.Delete()\n}\n",
    );
    write(
        tmp.path(),
        "src/Repository/Repo.php",
        "<?php\nnamespace Acme\\Repository;\n\nuse Fancy\\Orm\\EntityRepository;\n\n\
         class Repo extends EntityRepository\n{\n    public function mine() { return 1; }\n}\n",
    );
    write(
        tmp.path(),
        "src/Handler/H.php",
        "<?php\nnamespace Acme\\Handler;\n\nuse Acme\\Repository\\Repo;\n\n\
         class H\n{\n    public function __construct(private Repo $repo) {}\n\n\
         \x20   public function run()\n    {\n        $w = $this->repo->findOneBy([]);\n        $w->getUser();\n    }\n}\n",
    );
    // A namespace's ancestor is not the namespace: a package below a
    // namespace the tree declares stays a library.
    write(
        tmp.path(),
        "config/app.php",
        "<?php\nnamespace Vendorx;\n\nuse function Vendorx\\Common\\helper;\n\n\
         function boot()\n{\n    return helper();\n}\n",
    );
    // A file may declare a package's own namespace to call its functions
    // (Symfony's PHP config files): the function is still the package's.
    write(
        tmp.path(),
        "config/services.php",
        "<?php\nnamespace Fancydi\\Loader\\Configurator;\n\n\
         use function Fancydi\\Loader\\Configurator\\service;\n\n\
         function configure()\n{\n    return service('x');\n}\n",
    );
    // A class of the tree named like the package's function, in any
    // namespace, does not make the function the tree's.
    write(
        tmp.path(),
        "src/Service.php",
        "<?php\nnamespace Acme\\Repository;\n\nclass Service\n{\n}\n",
    );
    let doc = report(tmp.path());
    let libs = library_names(&doc);
    assert!(
        libs.iter().any(|l| l == "Vendorx\\Common"),
        "a package below a declared namespace lost: {libs:?}"
    );
    assert!(
        libs.iter().any(|l| l == "Fancydi\\Loader"),
        "a package function called from its own namespace lost: {libs:?}"
    );
    assert!(
        !libs.iter().any(|l| l.starts_with("acme-svc")),
        "a go.mod module's package named as a library: {libs:?}"
    );
    assert!(
        !libs.iter().any(|l| l.starts_with("Acme")),
        "a declared PHP namespace named as a library: {libs:?}"
    );
    let un = unattributed(&doc);
    for n in ["Delete", "findOneBy", "getUser"] {
        assert!(un.iter().any(|u| u == n), "{n} attributed: {un:?}");
    }
}

/// A name reassigned only from a call on itself (`q = select(T)` … `if c:
/// q = q.where(x)`) still holds a value of the first binding's library,
/// in every language whose bindings are recorded; another write of the
/// name (`q = make()`) still stops the follower.
#[test]
fn a_self_reassigned_receiver_keeps_its_library() {
    let tmp = TempDir::new().unwrap();
    for (name, body) in [
        (
            "a.py",
            "import fancysql\nfrom mylib import make\n\ndef list_items(done):\n    query = fancysql.select(1)\n    if done:\n        query = query.where(2)\n    query.order_by(3)\n\ndef mixed(done):\n    q = fancysql.select(1)\n    q = q.where(2)\n    q = make()\n    q.limit(1)\n",
        ),
        (
            "b.ts",
            "import fancysql from \"fancysql\";\nexport function list(done: boolean) {\n  let query = fancysql.select(1);\n  if (done) {\n    query = query.where(2);\n  }\n  query.orderBy(3);\n}\n",
        ),
        (
            "c.js",
            "const fancysql = require('fancysql');\nfunction list(done) {\n  let query = fancysql.select(1);\n  if (done) {\n    query = query.where(2);\n  }\n  query.orderBy(3);\n}\n",
        ),
        (
            "d.go",
            "package main\n\nimport \"github.com/fancy/sql\"\n\nfunc list(done bool) {\n\tq := sql.Select(1)\n\tif done {\n\t\tq = q.Where(2)\n\t}\n\tq.OrderBy(3)\n}\n",
        ),
        (
            "com/acme/E.java",
            "package com.acme;\n\nimport org.fancy.Sql;\n\nclass E {\n    void list(boolean done) {\n        var q = Sql.select(1);\n        if (done) {\n            q = q.where(2);\n        }\n        q.orderBy(3);\n    }\n}\n",
        ),
        (
            "F.kt",
            "import org.fancy.Sql\n\nfun list(done: Boolean) {\n    var q = Sql.select(1)\n    if (done) {\n        q = q.where(2)\n    }\n    q.orderBy(3)\n}\n",
        ),
        (
            "G.groovy",
            "import org.fancy.Sql\n\nclass G {\n    def list(boolean done) {\n        def q = Sql.select(1)\n        if (done) {\n            q = q.where(2)\n        }\n        q.orderBy(3)\n    }\n}\n",
        ),
        (
            "H.scala",
            "import org.fancy.Sql\n\nclass H {\n  def list(done: Boolean): Unit = {\n    var q = Sql.select(1)\n    if (done) {\n      q = q.where(2)\n    }\n    q.orderBy(3)\n  }\n}\n",
        ),
        (
            "i.php",
            "<?php\nnamespace App;\nuse Fancy\\Sql;\n\nfunction listing($done) {\n    $q = Sql::select(1);\n    if ($done) {\n        $q = $q->where(2);\n    }\n    $q->orderBy(3);\n}\n",
        ),
        (
            "j.lua",
            "local sql = require(\"fancysql\")\nlocal function list(done)\n  local q = sql.select(1)\n  if done then\n    q = q:where(2)\n  end\n  q:order_by(3)\nend\nreturn { list = list }\n",
        ),
        (
            "r/Cargo.toml",
            "[package]\nname = \"app\"\nversion = \"0.1.0\"\n",
        ),
        (
            "r/src/lib.rs",
            "use fancysql::Query;\n\npub fn list(done: bool) {\n    let mut q = Query::select(1);\n    if done {\n        q = q.filter(2);\n    }\n    q.order_by(3);\n}\n",
        ),
    ] {
        write(tmp.path(), name, body);
    }
    let doc = report(tmp.path());
    let got = sites(&doc);
    let mut missing = Vec::new();
    for symbol in [
        "select(…).order_by",
        "fancysql.select(…).orderBy",
        "select(…).orderBy",
        "Select(…).OrderBy",
        "Sql.select(…).orderBy",
        "Sql::select(…)::orderBy",
        "Query::select(…)::order_by",
    ] {
        if !got
            .iter()
            .any(|(s, e, c)| s == symbol && e == "call-result-receiver" && c == "medium")
        {
            missing.push(symbol);
        }
    }
    assert!(missing.is_empty(), "missing {missing:?} in {got:?}");
    // `q = make()` is another write: `q.limit` names no library.
    assert!(unattributed(&doc).iter().any(|u| u == "limit"), "{got:?}");
}

#[test]
fn a_local_named_like_the_import_it_calls_holds_the_libraries_value() {
    let tmp = TempDir::new().unwrap();
    for (name, body) in [
        // Python is absent: a name assigned in a function is local to all
        // of it, so `client = client(3)` there reads an unbound local.
        (
            "r/Cargo.toml",
            "[package]\nname = \"app\"\nversion = \"0.1.0\"\n",
        ),
        (
            "r/src/lib.rs",
            "use fancyrt::time::interval;\n\npub fn f() {\n    let mut interval = interval(10);\n    interval.tick();\n}\n",
        ),
        (
            "d.go",
            "package main\n\nimport \"github.com/fancy/sql\"\n\nfunc other() {\n\tsql := 3\n\t_ = sql\n}\n\nfunc list() {\n\tq := sql.Select(1)\n\tq.OrderBy(3)\n}\n",
        ),
    ] {
        write(tmp.path(), name, body);
    }
    let doc = report(tmp.path());
    let got = sites(&doc);
    for symbol in ["time::interval(…)::tick", "Select(…).OrderBy"] {
        assert!(
            got.iter()
                .any(|(s, e, _)| s == symbol && e == "call-result-receiver"),
            "missing {symbol} in {got:?}"
        );
    }
}

/// `(symbol, evidence)` must be reported at `medium`.
fn assert_sites(got: &[(String, String, String)], want: &[(&str, &str)]) {
    let missing: Vec<_> = want
        .iter()
        .filter(|(sym, ev)| {
            !got.iter()
                .any(|(s, e, c)| s == sym && e == ev && c == "medium")
        })
        .collect();
    assert!(missing.is_empty(), "missing {missing:?} in {got:?}");
}

#[test]
fn an_operator_its_library_type_defines_keeps_the_receiver_library() {
    let tmp = TempDir::new().unwrap();
    for (name, body) in [
        (
            "paths.py",
            "from pathlib import Path\nimport pathlib\n\n\
             def scaffold(n):\n    target = Path.cwd() / n\n    target.mkdir()\n\n\
             def typed(base: Path):\n    out = base / \"a\" / \"b\"\n    out.touch()\n    (base / \"c\").write_text(\"x\")\n\n\
             def parent():\n    here = Path(__file__).parent / \"data\"\n    here.unlink()\n    q = pathlib.Path(\"x\").resolve() / \"y\"\n    q.rmdir()\n\n\
             def chained():\n    root = Path(\"r\")\n    sub = root / \"s\"\n    leaf = sub / \"t\"\n    leaf.symlink_to(\"z\")\n\n\
             def not_a_path(a, b, d: Path, c):\n    n = a + b\n    n.bit_length()\n    size = d.stat().st_size / 1024\n    size.hex()\n    pick = d / \"a\" if c else None\n    pick.chmod(1)\n    floor = d // 2\n    floor.lchmod(1)\n",
        ),
        (
            "r/Cargo.toml",
            "[package]\nname = \"app\"\nversion = \"0.1.0\"\n",
        ),
        (
            "r/src/lib.rs",
            "use std::time::{Duration, Instant, SystemTime};\n\n\
             pub fn wait(t: Instant) {\n    let deadline = Instant::now() + Duration::from_secs(3);\n    deadline.saturating_duration_since(t);\n    \
             let later = SystemTime::now() - Duration::from_secs(1);\n    later.duration_since(SystemTime::UNIX_EPOCH);\n    \
             let gap = Instant::now() - t;\n    gap.as_secs_f64();\n}\n",
        ),
        (
            "k/A.kt",
            "import java.nio.file.Path\nimport kotlin.io.path.div\n\nfun go(p: Path) {\n    val q = p / \"a\"\n    q.toFile()\n}\n",
        ),
        // No `kotlin.io.path.div` import: the `/` is someone else's.
        (
            "k/B.kt",
            "import java.nio.file.Path\n\nfun go2(p: Path) {\n    val q = p / \"a\"\n    q.toUri()\n}\n",
        ),
    ] {
        write(tmp.path(), name, body);
    }
    let doc = report(tmp.path());
    let got = sites(&doc);
    assert_sites(
        &got,
        &[
            ("Path.mkdir", "operator-result-receiver"),
            ("Path.touch", "operator-result-receiver"),
            ("Path.write_text", "operator-result-receiver"),
            ("Path.unlink", "operator-result-receiver"),
            ("Path.rmdir", "operator-result-receiver"),
            ("Path.symlink_to", "operator-result-receiver"),
            (
                "time::Instant::saturating_duration_since",
                "operator-result-receiver",
            ),
            (
                "time::SystemTime::duration_since",
                "operator-result-receiver",
            ),
            ("file.Path.toFile", "operator-result-receiver"),
        ],
    );
    assert!(
        got.iter()
            .filter(|(_, e, _)| e == "operator-result-receiver")
            .all(|(_, _, c)| c == "medium"),
        "{got:?}"
    );
    let un = unattributed(&doc);
    // Unknown operands, a number, a conditional, `//`, `Instant - Instant`
    // (a `Duration`) and an operator the file never imported.
    for name in [
        "bit_length",
        "hex",
        "chmod",
        "lchmod",
        "as_secs_f64",
        "toUri",
    ] {
        assert!(un.iter().any(|u| u == name), "{name} attributed: {got:?}");
    }
}

#[test]
fn a_context_manager_known_to_enter_as_its_library_value_is_followed() {
    let tmp = TempDir::new().unwrap();
    write(
        tmp.path(),
        "db.py",
        "import sqlite3\nimport tempfile\nimport sqlalchemy as sa\nimport asyncpg\n\n\
         def plain(p):\n    with sqlite3.connect(p) as conn:\n        conn.execute(\"x\")\n        with conn.cursor() as cur:\n            cur.fetchall()\n\n\
         def engine_begin(url):\n    engine = sa.create_engine(url)\n    with engine.begin() as tx:\n        tx.exec_driver_sql(\"y\")\n\n\
         async def pooled(dsn):\n    pool = await asyncpg.create_pool(dsn)\n    async with pool.acquire() as c:\n        await c.fetchrow(\"z\")\n\n\
         def tmp():\n    with tempfile.TemporaryDirectory() as d:\n        d.startswith(\"x\")\n\n\
         def param(handle):\n    with handle.cursor() as k:\n        k.executemany(\"q\", [])\n\n\
         def twice(p, other):\n    with sqlite3.connect(p) as w:\n        w = other\n        w.backup(None)\n",
    );
    // A library factory taken out by name, and a function that is none.
    write(
        tmp.path(),
        "factory.py",
        "from sqlalchemy import create_engine\nfrom fancydb import connect\n\n\
         def migrate(url):\n    engine = create_engine(url)\n    with engine.connect() as conn:\n        conn.exec_driver_sql(\"x\")\n    engine.dispose()\n\n\
         def other(url):\n    c = connect(url)\n    c.vacuum_all()\n",
    );
    let doc = report(tmp.path());
    let got = sites(&doc);
    assert_sites(
        &got,
        &[
            ("connect(…).execute", "call-result-receiver"),
            ("connect(…).cursor(…).fetchall", "call-result-receiver"),
            (
                "create_engine(…).begin(…).exec_driver_sql",
                "call-result-receiver",
            ),
            ("create_pool(…).acquire(…).fetchrow", "call-result-receiver"),
            ("create_engine(…).dispose", "call-result-receiver"),
            (
                "create_engine(…).connect(…).exec_driver_sql",
                "call-result-receiver",
            ),
        ],
    );
    let un = unattributed(&doc);
    // A context manager not known to enter as itself, an untyped
    // parameter's, a target rebound in the block, and a function taken
    // out of a library that is no listed factory.
    for name in ["startswith", "executemany", "backup", "vacuum_all"] {
        assert!(un.iter().any(|u| u == name), "{name} attributed: {got:?}");
    }
}

#[test]
fn a_parameter_annotation_does_not_shadow_the_import_it_names() {
    let tmp = TempDir::new().unwrap();
    write(
        tmp.path(),
        "a.py",
        "from fancyhttp import Client\n\ndef go(other: Client):\n    c = Client()\n    c.send(1)\n\ndef shadowed(Client):\n    c = Client()\n    c.close_all()\n",
    );
    let doc = report(tmp.path());
    let got = sites(&doc);
    assert_sites(&got, &[("Client.send", "constructed-receiver")]);
    assert!(
        unattributed(&doc).iter().any(|u| u == "close_all"),
        "{got:?}"
    );
}

#[test]
fn operator_results_and_connections_compose_with_imported_receivers() {
    let tmp = TempDir::new().unwrap();
    write(
        tmp.path(),
        "core.py",
        "from pathlib import Path\nimport sqlite3\n\n\
         BASE = Path(__file__).parent\nDATA = BASE / \"data\"\nDB = sqlite3.connect(\"x.db\")\n",
    );
    write(
        tmp.path(),
        "app.py",
        "from core import BASE, DATA, DB\n\n\
         def build():\n    out = BASE / \"out\"\n    out.mkdir()\n    DATA.rmdir()\n    (BASE / \"x\").touch()\n\n\
         def query():\n    with DB.cursor() as cur:\n        cur.fetchall()\n",
    );
    let doc = report(tmp.path());
    let got = sites(&doc);
    assert_sites(
        &got,
        &[
            ("Path.mkdir", "operator-result-receiver"),
            ("Path.rmdir", "imported-receiver"),
            ("Path.touch", "operator-result-receiver"),
        ],
    );
    assert!(
        got.iter()
            .any(|(s, _, _)| s.ends_with("cursor(…).fetchall")),
        "{got:?}"
    );
}

/// SQLAlchemy's `Session.query(…)` returns a `Query`, though `query` is a
/// payload name (`request.query`): a query chain built on a typed or
/// constructed session, reassigned through itself, stays SQLAlchemy's. Any
/// other library's `query(…)` still hands back data.
#[test]
fn a_library_method_named_like_a_payload_may_return_the_librarys_object() {
    let tmp = TempDir::new().unwrap();
    write(tmp.path(), "models.py", "class User:\n    name = None\n");
    write(
        tmp.path(),
        "views.py",
        "from sqlalchemy.orm import Session\nfrom models import User\nimport fancyhttp\n\n\
         def find(db: Session, name):\n    q = db.query(User)\n    q = q.filter(User.name == name)\n    return q.all()\n\n\
         def built(name):\n    s = Session()\n    return s.query(User).count()\n\n\
         def other(name):\n    c = fancyhttp.Client()\n    r = c.query(name)\n    return r.send_all()\n",
    );
    let doc = report(tmp.path());
    let got = sites(&doc);
    for (symbol, evidence) in [
        ("orm.Session.query", "typed-receiver"),
        ("orm.Session.query(…).filter", "call-result-receiver"),
        ("orm.Session.query(…).all", "call-result-receiver"),
        ("orm.Session.query(…).count", "call-result-receiver"),
    ] {
        assert!(
            got.iter().any(|(s, e, _)| s == symbol && e == evidence),
            "{symbol} {evidence}: {got:?}"
        );
    }
    assert!(
        unattributed(&doc).iter().any(|u| u == "send_all"),
        "{got:?}"
    );
}
