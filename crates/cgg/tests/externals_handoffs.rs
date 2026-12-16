//! `--externals` callback hand-offs, one row per language: a callable
//! handed to a library call is listed only when the argument names it —
//! in the file, or in another file through an import, a module, package
//! or type path, or the language's own cross-file scope — as the resolver
//! reads that name. A parameter, local, field or property named like a
//! function is data and is never listed. None of it may change the graph.

use assert_cmd::Command;
use std::collections::{BTreeSet, HashSet};
use std::fs;
use std::path::Path;
use tempfile::TempDir;

fn write(dir: &Path, name: &str, body: &str) {
    let p = dir.join(name);
    fs::create_dir_all(p.parent().unwrap()).unwrap();
    fs::write(p, body).unwrap();
}

fn run(dir: &Path, args: &[&str]) -> serde_json::Value {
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
    serde_json::from_slice(&out.stdout).expect("JSON on stdout")
}

/// Every hand-off of the run: `(library, callable, line)`.
fn handoffs(dir: &Path) -> BTreeSet<(String, String, u64)> {
    let doc = run(
        dir,
        &[
            "--externals=all",
            "--externals-format",
            "json",
            "--no-graph",
            "-q",
        ],
    );
    let mut out = BTreeSet::new();
    for lib in doc["libraries"].as_array().unwrap() {
        for h in lib["handoffs"].as_array().into_iter().flatten() {
            out.insert((
                lib["name"].as_str().unwrap().to_string(),
                h["qualified_name"].as_str().unwrap().to_string(),
                h["line"].as_u64().unwrap(),
            ));
        }
    }
    out
}

struct Case {
    lang: &'static str,
    files: &'static [(&'static str, &'static str)],
    /// `(library, callable, line)`, exactly.
    want: &'static [(&'static str, &'static str, u64)],
}

const PY_MAIN: &str = "import fancyfw
from app.handlers import on_tick
from app import handlers


def name(name):
    fancyfw.check(name)
    return name


def helper():
    return 1


def run(helper):
    fancyfw.check(helper)
    fancyfw.register(on_tick)
    fancyfw.register(handlers.on_tick)


fancyfw.register(on_tick)
fancyfw.register(name)
from app import config


def uses(on_tick):
    fancyfw.register(on_tick)
    fancyfw.check(config)


class Ops:
    async def list(self, body):
        return body

    @property
    def size(self):
        return 1

    async def ingest(self, body):
        fancyfw.check(list)
        fancyfw.check(self.size)
        fancyfw.register(self.ingest)
";

const TS_MAIN: &str = "import { register, check } from 'fancyfw';
import { onTick } from './handlers';
import * as h from './handlers';
function value(value: string) { check(value); return value; }
function local() { const local = 1; check(local); }
export function run() {
  register(onTick);
  register(h.onTick);
}
register(value);
";

const GO_MAIN: &str = "package main

import (
\t\"example.com/app/handlers\"
\t\"github.com/fancy/hub\"
)

func onTick() {}

func run(onTick func()) { hub.Register(onTick) }

func start() {
\thub.Register(handlers.OnTick)
\thub.Register(onTick)
\thub.Register(sibling)
}

func later() {
\tonTick := 1
\thub.Check(onTick)
}
";

const RS_MAIN: &str = "mod log_request;
use axum::middleware::from_fn;
use fancy::check;

fn helper() {}

fn run(helper: u32) { check(helper); }

fn main() {
    let app = axum::Router::new().layer(from_fn(log_request::log_requests));
    check(helper);
    let helper = 2;
    check(helper);
}
";

/// A class field's initializer is outside every callable: the member is
/// the enclosing class's (`this.build`); `this.missing` names nothing.
const TS_PAGE: &str = "import { register } from 'fancyfw';
export class Page {
  build(x: number) { return x; }
  private cached = register(this.build);
  private other = register(this.missing);
}
";

/// A member the class inherits from a base declared beside it.
const PY_POP: &str = "import fancyfw


class Base:
    def check(self, *a):
        return 1


class Child(Base):
    def __init__(self):
        fancyfw.register(self.check)
";

/// A static field naming a member through the file's own type.
const JAVA_HOLDER: &str = "package demo;
import io.fancy.Hub;
public class Holder {
    static final Object BY = Hub.of(Holder::size);
    long size() { return 1; }
}
";

/// A field initializer's method group; `nameof(M)` hands nothing over.
const CS_CB: &str = "using Fancy;
namespace Demo {
    public class Cb {
        static void Begin() {}
        static object A = Hub.Wrap(Begin);
        string N() { return Hub.Name(nameof(Begin)); }
    }
}
";

const JAVA_SVC: &str = "package demo;
import org.springframework.util.Assert;
import io.fancy.Hub; import demo.w.Widget;
public class Svc {
    String name(String name) { Assert.hasText(name, \"x\"); return name; }
    void run(Hub hub) {
        hub.register(Handlers::onTick);
        hub.register(this::name);
        hub.register(Widget::new);
    }
}
";

const KT_MAIN: &str = "package demo
import io.fancy.Hub
import demo.handlers.onTick
import demo.handlers.Handlers
import demo.w.Widget
class K {
    fun name(name: String) = name
    fun start(hub: Hub, name: String) {
        hub.register(::onTick)
        hub.check(name)
        hub.register(this::name)
        hub.register(Handlers::onMsg)
        hub.register(::Widget)
    }
}
";

const CS_SVC: &str = "using Fancy;
using Demo.Handlers;
namespace Demo {
    public class Other { public void Helper() {} }
    public class Svc {
        public int Helper { get; set; }
        void Check(string Check) { Hub.Verify(Check); }
        void Run() {
            Hub.Register(Ticks.OnTick);
            Hub.Register(Helper);
            Hub.Register(Go);
        }
        void Go() {}
    }
}
";

const SWIFT_A: &str = "import Fancy
func free() {}
class Other { func onTick() {} }
class A {
    var onTick: Int = 0
    func go(handle: Int) {
        Fancy.register(onTick)
        Fancy.register(handle)
        Fancy.register(self.run)
        Fancy.register(Handlers.onMsg)
        Fancy.register(free)
    }
    func run() {}
    func handle() {}
}
";

const DART_A: &str = "import 'package:fancy/fancy.dart' as fancy;
import 'handlers.dart' as h;
void free() {}
class Other { void onTick() {} }
class A {
  int onTick = 0;
  void go(int handle) {
    fancy.register(onTick);
    fancy.register(handle);
    fancy.register(this.run);
    fancy.register(h.onMsg);
    fancy.register(free);
    fancy.register(Box.new);
  }
  void run() {}
  void handle() {}
  void more() {
    fancy.register(this.count);
    fancy.register(count);
  }
  int get count => 1;
}
class Box {
  Box() {
    print(1);
  }
}
";

const SCALA_A: &str = "package demo
import fancy.Hub
import demo.handlers.Handlers
class Other { def onTick(): Unit = () }
class A {
  val onTick = 0
  def go(handle: Int): Unit = {
    Hub.register(onTick)
    Hub.register(handle)
    Hub.register(this.run)
    Hub.register(Handlers.onMsg _)
    Hub.register(this.total)
    Hub.register(total)
  }
  def run(): Unit = ()
  def handle(): Unit = ()
  def total: Int = 1
}
";

const GROOVY_G: &str = "package demo
import io.fancy.Hub
import demo.h.Handlers
import demo.w.Widget
class G {
    def name(name) { Hub.check(name) }
    def run(Hub hub) {
        hub.register(this.&name)
        hub.register(Handlers.&onTick)
        hub.register(Handlers::onTick)
        hub.register(Widget::new)
        hub.check(Widget)
    }
}
";

const RB_A: &str = "require_relative 'handlers'
class A
  def name(name)
    Signal.trap(\"INT\", name)
    Signal.trap(\"TERM\", &method(:run))
    Signal.trap(\"HUP\", &Handlers.method(:on_tick))
  end
  def run; end
end
";

const PHP_A: &str = "<?php
namespace App;
use Fancy\\Hub;
class A {
  public function go($helper) {
    Hub::register([Handlers::class, 'onTick']);
    Hub::register([$this, 'run']);
    Hub::register(Handlers::onTick(...));
  }
  public function run() {}
}
";

const C_MAIN: &str = "#include <signal.h>
#include <stdlib.h>
#include \"handlers.h\"
static int cmp(const void *a, const void *b) { return 0; }
void use1(int (*cmp)(const void*, const void*)) { qsort(0, 0, 0, cmp); }
void use2(void) { qsort(0, 0, 0, cmp); }
void use3(void) { int cmp = 1; abs(cmp); }
void use4(void) { signal(SIGINT, on_signal); }
";

const CPP_MAIN: &str = "#include <csignal>
#include \"handlers.h\"
struct A {
  int on_tick;
  void go();
  void run() { std::signal(SIGINT, &h::on_signal); }
};
void on_tick(int) {}
void A::go() { std::signal(SIGINT, on_tick); }
void free_fn() { std::signal(SIGINT, on_tick); }
struct W { W() {} };
void w() { std::signal(SIGINT, W); }
";

const CASES: &[Case] = &[
    Case {
        lang: "python",
        files: &[
            ("app/__init__.py", ""),
            ("app/handlers.py", "def on_tick(e):\n    return e\n"),
            ("app/config.py", "X = 1\n"),
            ("tests/other.py", "def config():\n    return 1\n"),
            ("app/main.py", PY_MAIN),
            ("app/pop.py", PY_POP),
        ],
        // The parameters `name` (line 7), `helper` (line 16) and the
        // imported `on_tick` taken as one (line 27) are not; nor the
        // module `config` (line 28), the builtin `list` beside a method
        // of that name (line 40), or a property's value (line 41).
        want: &[
            ("fancyfw", "app.handlers.on_tick", 17),
            ("fancyfw", "app.handlers.on_tick", 18),
            ("fancyfw", "app.handlers.on_tick", 21),
            ("fancyfw", "app.main.name", 22),
            ("fancyfw", "app.main.Ops.ingest", 42),
            ("fancyfw", "app.pop.Base.check", 11),
        ],
    },
    Case {
        lang: "typescript",
        files: &[
            (
                "src/handlers.ts",
                "export function onTick(e: any) { return e; }\n",
            ),
            ("src/main.ts", TS_MAIN),
            ("src/page.ts", TS_PAGE),
        ],
        want: &[
            ("fancyfw", "onTick", 7),
            ("fancyfw", "onTick", 8),
            ("fancyfw", "value", 10),
            ("fancyfw", "Page.build", 4),
        ],
    },
    Case {
        lang: "go",
        files: &[
            ("go.mod", "module example.com/app\n\ngo 1.21\n"),
            (
                "handlers/h.go",
                "package handlers\n\nfunc OnTick(e string) {}\n",
            ),
            ("sibling.go", "package main\n\nfunc sibling() {}\n"),
            ("main.go", GO_MAIN),
        ],
        // The parameter (line 10) and the local (line 20) are not.
        want: &[
            ("github.com/fancy/hub", "handlers.OnTick", 13),
            ("github.com/fancy/hub", "main.onTick", 14),
            ("github.com/fancy/hub", "main.sibling", 15),
        ],
    },
    Case {
        lang: "rust",
        files: &[
            (
                "Cargo.toml",
                "[package]\nname = \"app\"\nversion = \"0.1.0\"\nedition = \"2021\"\n",
            ),
            ("src/log_request.rs", "pub async fn log_requests() {}\n"),
            ("src/main.rs", RS_MAIN),
        ],
        want: &[
            ("axum", "app::log_request::log_requests", 10),
            ("fancy", "app::helper", 11),
        ],
    },
    Case {
        lang: "java",
        files: &[
            (
                "demo/Handlers.java",
                "package demo;\npublic class Handlers { public static void onTick(String e) {} }\n",
            ),
            (
                "demo/w/Widget.java",
                "package demo.w;\npublic class Widget { public Widget() {} }\n",
            ),
            ("demo/Svc.java", JAVA_SVC),
            ("demo/Holder.java", JAVA_HOLDER),
        ],
        // `Assert.hasText(name, …)` hands over the parameter, not `Svc.name`.
        want: &[
            ("io.fancy", "demo.Handlers.onTick", 7),
            ("io.fancy", "demo.Svc.name", 8),
            ("io.fancy", "demo.w.Widget.Widget", 9),
            ("io.fancy", "demo.Holder.size", 4),
        ],
    },
    Case {
        lang: "kotlin",
        files: &[
            (
                "Handlers.kt",
                "package demo.handlers\nfun onTick(e: String) = e\nobject Handlers { fun onMsg(e: String) = e }\n",
            ),
            ("W.kt", "package demo.w\nclass Widget(val x: Int)\n"),
            ("Main.kt", KT_MAIN),
        ],
        want: &[
            ("io.fancy", "demo.handlers.onTick", 9),
            ("io.fancy", "demo.K.name", 11),
            ("io.fancy", "demo.handlers.Handlers.onMsg", 12),
            ("io.fancy", "demo.w.Widget", 13),
        ],
    },
    Case {
        lang: "csharp",
        files: &[
            (
                "Handlers.cs",
                "namespace Demo.Handlers {\n    public static class Ticks { public static void OnTick(string e) {} }\n}\n",
            ),
            ("Svc.cs", CS_SVC),
            ("Cb.cs", CS_CB),
        ],
        // `Helper` is this class's property, not `Other.Helper`.
        want: &[
            ("Fancy", "Demo.Handlers.Ticks.OnTick", 9),
            ("Fancy", "Demo.Svc.Go", 11),
            ("Fancy", "Demo.Cb.Begin", 5),
        ],
    },
    Case {
        lang: "swift",
        files: &[
            ("b.swift", "enum Handlers { static func onMsg() {} }\n"),
            ("a.swift", SWIFT_A),
        ],
        // The property `onTick` and the parameter `handle` are not.
        want: &[
            ("Fancy", "A.run", 9),
            ("Fancy", "Handlers.onMsg", 10),
            ("Fancy", "free", 11),
        ],
    },
    Case {
        lang: "dart",
        files: &[
            ("pubspec.yaml", "name: app\n"),
            ("lib/handlers.dart", "void onMsg() {}\n"),
            ("lib/a.dart", DART_A),
        ],
        // The field `onTick`, the parameter `handle` and the getter
        // `count` (lines 18-19) are read, not handed over.
        want: &[
            ("fancy", "A::run", 10),
            ("fancy", "onMsg", 11),
            ("fancy", "free", 12),
            ("fancy", "Box::Box", 13),
        ],
    },
    Case {
        lang: "scala",
        files: &[
            (
                "handlers/Handlers.scala",
                "package demo.handlers\nobject Handlers { def onMsg(): Unit = () }\n",
            ),
            ("A.scala", SCALA_A),
        ],
        // The parameterless `total` (lines 12-13) is called, not handed
        // over; `run()` with its empty list is eta-expanded.
        want: &[("fancy", "A::run", 10), ("fancy", "Handlers::onMsg", 11)],
    },
    Case {
        lang: "groovy",
        files: &[
            (
                "demo/h/Handlers.groovy",
                "package demo.h\nclass Handlers { static void onTick(String e) {} }\n",
            ),
            (
                "demo/w/Widget.groovy",
                "package demo.w\nclass Widget { Widget() {} }\n",
            ),
            ("demo/G.groovy", GROOVY_G),
        ],
        // The parameter `name` (line 6) and the class `Widget` (line 12)
        // are not.
        want: &[
            ("io.fancy", "demo.G.name", 8),
            ("io.fancy", "demo.h.Handlers.onTick", 9),
            ("io.fancy", "demo.h.Handlers.onTick", 10),
            ("io.fancy", "demo.w.Widget.Widget", 11),
        ],
    },
    Case {
        lang: "ruby",
        files: &[
            (
                "handlers.rb",
                "module Handlers\n  def self.on_tick(e) e end\nend\n",
            ),
            ("a.rb", RB_A),
        ],
        // The parameter `name` (line 4) is not.
        want: &[("Signal", "A::run", 5), ("Signal", "Handlers::on_tick", 6)],
    },
    Case {
        lang: "php",
        files: &[
            (
                "Handlers.php",
                "<?php\nnamespace App;\nclass Handlers { public static function onTick($e) {} }\n",
            ),
            ("a.php", PHP_A),
            (
                "b.php",
                "<?php\nfunction helper($r) { return $r; }\nfunction name() { return 1; }\nfunction go($rows) {\n  array_map('helper', $rows);\n  array_column($rows, 'name');\n}\n",
            ),
        ],
        // A string names a function only where the callee takes a
        // callable: not `array_column`'s column (line 6 of b.php).
        want: &[
            ("Fancy\\Hub", "Handlers::onTick", 6),
            ("Fancy\\Hub", "A::run", 7),
            ("Fancy\\Hub", "Handlers::onTick", 8),
            ("php", "helper", 5),
        ],
    },
    Case {
        lang: "c",
        files: &[
            ("handlers.h", "void on_signal(int sig);\n"),
            (
                "handlers.c",
                "#include \"handlers.h\"\nvoid on_signal(int sig) {}\n",
            ),
            ("main.c", C_MAIN),
        ],
        // The parameter (line 5) and the local (line 7) are not.
        want: &[("stdlib", "cmp", 6), ("signal", "on_signal", 8)],
    },
    Case {
        lang: "cpp",
        files: &[
            ("handlers.h", "namespace h { void on_signal(int sig); }\n"),
            (
                "handlers.cpp",
                "#include \"handlers.h\"\nnamespace h { void on_signal(int sig) {} }\n",
            ),
            ("main.cpp", CPP_MAIN),
        ],
        // In `A::go` the bare `on_tick` is A's field (line 9); a class
        // is a type, not its constructor (line 12).
        want: &[("csignal", "h::on_signal", 6), ("csignal", "on_tick", 10)],
    },
    Case {
        lang: "objc",
        files: &[(
            "a.m",
            "#import <Foundation/Foundation.h>\nstatic void cb(void) {}\nvoid use1(int cb) { NSLog(@\"%d\", cb); }\n@implementation A\n- (void)go:(int)cb { NSLog(@\"%d\", cb); }\n@end\nvoid use2(void) { atexit(cb); }\n",
        )],
        want: &[("stdlib", "cb", 7)],
    },
    Case {
        lang: "lua",
        files: &[(
            "a.lua",
            "local function cb() end\nlocal function use1(cb) pcall(cb) end\nlocal function use2() pcall(cb) end\n",
        )],
        want: &[("base", "cb", 3)],
    },
    Case {
        lang: "r",
        files: &[(
            "a.R",
            "cb <- function(x) x\nuse1 <- function(cb) lapply(list(1), cb)\nuse2 <- function() lapply(list(1), cb)\n",
        )],
        want: &[("base", "cb", 3)],
    },
    Case {
        lang: "glsl",
        files: &[(
            "a.frag",
            "float scale(float x) { return x; }\nfloat use1(float scale) { return max(scale, 1.0); }\nvoid main() { }\n",
        )],
        want: &[],
    },
];

#[test]
fn handoffs_name_callables_never_data_in_every_language() {
    let mut failures = Vec::new();
    for case in CASES {
        let tmp = TempDir::new().unwrap();
        for (name, body) in case.files {
            write(tmp.path(), name, body);
        }
        let got = handoffs(tmp.path());
        // Libraries are named per language; only the callable and the line
        // are asserted where the library name is a detail of attribution.
        let got_pairs: BTreeSet<(String, u64)> =
            got.iter().map(|(_, c, l)| (c.clone(), *l)).collect();
        let want_pairs: BTreeSet<(String, u64)> = case
            .want
            .iter()
            .map(|(_, c, l)| (c.to_string(), *l))
            .collect();
        if got_pairs != want_pairs {
            failures.push(format!(
                "{}: got {:?}, want {:?}",
                case.lang, got, case.want
            ));
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

/// An edge: `(src, dst, site byte, confidence)`.
type EdgeKey = (String, String, u64, String);

fn graph(dir: &Path, extra: &[&str]) -> (HashSet<String>, HashSet<EdgeKey>) {
    let mut args = vec!["-t", "json", "-q"];
    args.extend_from_slice(extra);
    let g = run(dir, &args);
    let callables = g["callables"]
        .as_object()
        .unwrap()
        .keys()
        .cloned()
        .collect();
    let edges = g["edges"]
        .as_array()
        .unwrap()
        .iter()
        .map(|e| {
            (
                e["src"].as_str().unwrap().to_string(),
                e["dst"].as_str().unwrap().to_string(),
                e["site_byte"].as_u64().unwrap(),
                e["confidence"].as_str().unwrap().to_string(),
            )
        })
        .collect();
    (callables, edges)
}

#[test]
fn reading_handoffs_changes_no_edge_of_the_graph() {
    for case in CASES {
        let tmp = TempDir::new().unwrap();
        for (name, body) in case.files {
            write(tmp.path(), name, body);
        }
        let sink = TempDir::new().unwrap();
        let rep = sink.path().join("x.txt");
        let (plain_c, plain_e) = graph(tmp.path(), &[]);
        let (kept_c, kept_e) = graph(
            tmp.path(),
            &[
                "--externals=all",
                "--externals-report",
                rep.to_str().unwrap(),
            ],
        );
        assert!(plain_c.is_subset(&kept_c), "{}", case.lang);
        // The flag adds only library leaves and their edges: every in-tree
        // edge is the default run's.
        let in_tree: HashSet<_> = kept_e
            .iter()
            .filter(|(s, d, _, _)| plain_c.contains(s) && plain_c.contains(d))
            .cloned()
            .collect();
        assert_eq!(in_tree, plain_e, "{}", case.lang);
    }
}
