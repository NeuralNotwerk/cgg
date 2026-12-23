//! `--externals`: what an in-tree class inherits from a library, and the
//! library values its fields and methods hold, in Python, JavaScript,
//! TypeScript and Java; with the rules that keep a value off a library's
//! name (an override, an unknown base, an annotation that names no class,
//! an element of a container).

use assert_cmd::Command;
use std::collections::BTreeSet;
use std::fs;
use std::path::Path;
use tempfile::TempDir;

fn report(dir: &Path) -> serde_json::Value {
    let out = Command::cargo_bin("cgg")
        .unwrap()
        .arg(dir)
        .args([
            "--externals=all",
            "--externals-format",
            "json",
            "--no-graph",
            "-q",
        ])
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    serde_json::from_slice(&out.stdout).expect("externals JSON on stdout")
}

fn tree(files: &[(&str, &str)]) -> (TempDir, serde_json::Value) {
    let dir = TempDir::new().unwrap();
    for (name, body) in files {
        let p = dir.path().join(name);
        fs::create_dir_all(p.parent().unwrap()).unwrap();
        fs::write(p, body).unwrap();
    }
    let doc = report(dir.path());
    (dir, doc)
}

/// The attributed sites on the lines a file marks. `// = lib sym evidence`
/// (`# = …` in Python) at the end of a line is one site it must have; `// -
/// name` says the line's call of `name` must not be attributed.
fn check(files: &[(&str, &str)]) {
    let (_dir, doc) = tree(files);
    let mut got: BTreeSet<(String, u64, String, String, String)> = BTreeSet::new();
    for l in doc["libraries"].as_array().unwrap() {
        for s in l["sites"].as_array().unwrap() {
            assert_ne!(
                (s["evidence"].as_str(), s["confidence"].as_str()),
                (Some("inherited-member"), Some("high"))
            );
            got.insert((
                s["path"].as_str().unwrap().replace('\\', "/"),
                s["line"].as_u64().unwrap(),
                l["name"].as_str().unwrap().to_string(),
                s["symbol"].as_str().unwrap().to_string(),
                s["evidence"].as_str().unwrap().to_string(),
            ));
        }
    }
    let mut checked = 0;
    for (name, body) in files {
        for (i, text) in body.lines().enumerate() {
            let line = i as u64 + 1;
            let here: Vec<_> = got
                .iter()
                .filter(|g| g.1 == line && g.0.ends_with(name))
                .collect();
            for (mark, want) in [(" = ", true), (" - ", false)] {
                let Some((_, spec)) = ["//", "#"]
                    .iter()
                    .find_map(|c| text.split_once(&format!("{c}{mark}")))
                else {
                    continue;
                };
                checked += 1;
                let w: Vec<&str> = spec.split_whitespace().collect();
                if want {
                    assert!(
                        here.iter()
                            .any(|g| [g.2.as_str(), &g.3, &g.4] == w.as_slice()),
                        "{name}:{line}: want {w:?}, got {here:?}"
                    );
                } else {
                    assert!(
                        !here
                            .iter()
                            .any(|g| g.3.rsplit(['.', ':']).next() == Some(w[0])),
                        "{name}:{line}: {} must stay unattributed, got {here:?}",
                        w[0]
                    );
                }
            }
        }
    }
    assert!(checked > 0, "no marked line");
}

/// The callables handed to libraries: `(line, callable)` of `file`.
fn handoffs(files: &[(&str, &str)], file: &str) -> BTreeSet<(u64, String)> {
    let (_dir, doc) = tree(files);
    doc["libraries"]
        .as_array()
        .unwrap()
        .iter()
        .flat_map(|l| l["handoffs"].as_array().into_iter().flatten())
        .filter(|h| h["path"].as_str().unwrap().ends_with(file))
        .map(|h| {
            (
                h["line"].as_u64().unwrap(),
                h["qualified_name"].as_str().unwrap().to_string(),
            )
        })
        .collect()
}

#[test]
fn python_classes_inherit_library_methods() {
    check(&[
        (
            "base.py",
            "import fancyfw\n\nclass Base(fancyfw.Model):\n    def own(self): pass\n",
        ),
        (
            "app.py",
            r#"import fancyfw
import otherfw
from base import Base
from missing import *

class Repo(Base):
    def go(self):
        self.save()  # = fancyfw Model.save inherited-member
        self.own()  # - own
        super().setup()  # = fancyfw Model.setup inherited-member

class Parent(fancyfw.Model):
    def go(self):
        self.hook()  # - hook

class Child(Parent):
    def hook(self): pass

class Two(fancyfw.Model, otherfw.Mixin):
    def go(self):
        self.either()  # - either

class Odd(Unknown):
    def go(self):
        self.what()  # - what

class Field(fancyfw.Model):
    def go(self):
        self.cb = make()
        self.cb()  # - cb

class Dyn(fancyfw.Model):
    def __getattr__(self, n): return n
    def go(self):
        self.anything()  # - anything

def f():
    r = Repo()
    r.save()  # = fancyfw Model.save inherited-member
"#,
        ),
    ]);
}

#[test]
fn python_members_hold_what_they_declare() {
    check(&[(
        "app.py",
        r#"import re
import typing as t
from contextlib import contextmanager
import httpx
import requests
from fancyfw import Hub
from typing import Any, Final

PAT: Final = re.compile("x")

class Box:
    hub: Hub
    def make(self) -> Hub: ...
    async def later(self) -> Hub: ...
    @property
    def main(self) -> Hub: ...
    @contextmanager
    def scoped(self) -> Hub: ...
    def anything(self) -> Any: ...
    def go(self, a: Any, b: t.Any):
        self.make().ping()  # = fancyfw Hub.ping typed-receiver
        self.main.ping()  # = fancyfw Hub.ping typed-receiver
        self.scoped().ping()  # - ping
        a.zip()  # - zip
        PAT.search("x")  # = re compile(…).search call-result-receiver
    async def run(self):
        h = await self.later()
        h.ping()  # = fancyfw Hub.ping typed-receiver
        g = self.later()
        g.ping()  # - ping

def fetch(u):
    s = requests.Session()
    r = s.get(u)
    r.json()  # = requests Session.get(…).json call-result-receiver
    with httpx.Client() as c:
        q = c.get(u)
        q.raise_for_status()  # = httpx Client.get(…).raise_for_status call-result-receiver
"#,
    )]);
}

#[test]
fn python_reassigned_through_its_own_operator() {
    check(&[(
        "app.py",
        r#"from pathlib import Path

def f():
    p = Path("a")
    p = p / "x"
    p.exists()  # = pathlib Path.exists constructed-receiver
    q = Path("a")
    q /= "x"
    q.exists()  # = pathlib Path.exists constructed-receiver
    r = Path("a")
    r = r % "x"
    r.exists()  # - exists
"#,
    )]);
}

#[test]
fn python_declared_field_is_not_its_declaration() {
    check(&[(
        "app.py",
        r#"from django.db import models

class Note(models.Model):
    context = models.JSONField()
    tags = models.ManyToManyField("Tag")
    def go(self):
        self.context.get("x")  # - get
        self.tags.all()  # = django db.models.ManyToManyField.all constructed-receiver
        self.save()  # = django db.Model.save inherited-member
"#,
    )]);
}

#[test]
fn python_member_of_a_request_stays_in_its_library() {
    check(&[(
        "app.py",
        r#"from litestar import Request

def h(request: Request):
    request.app.emit("x")  # = litestar Request.app.emit typed-receiver
    request.user.rename("x")  # - rename
"#,
    )]);
}

#[test]
fn js_and_ts_classes() {
    check(&[
        (
            "base.ts",
            "import { Hub, Fw } from 'fancyfw';\nexport class Base extends Fw { protected hub: Hub; mk(): Hub { return null; } async lazy(): Promise<Hub> { return null; } gen<T>(): T { return null; } get acc(): Hub { return null; } many(): Hub[] { return []; } }\n",
        ),
        (
            "app.ts",
            r#"import { Base } from './base';
export class App extends Base {
  #own() {}
  async go() {
    this.start();  // = fancyfw Fw.start inherited-member
    super.stop();  // = fancyfw Fw.stop inherited-member
    this.#own();  // - #own
    this.hub.emit('a');  // = fancyfw Hub.emit imported-receiver
    [1].forEach(function () { this.start(); });  // - start
    [1].forEach(function () { this.start(); }.bind(this));  // = fancyfw Fw.start inherited-member
    [1].forEach(() => { this.start(); });  // = fancyfw Fw.start inherited-member
    this.mk().emit('a');  // = fancyfw Hub.emit typed-receiver
    this.acc.emit('a');  // = fancyfw Hub.emit imported-receiver
    this.gen().emit('a');  // - emit
    this.many().emit('a');  // - emit
    const h = await this.lazy();
    h.emit('a');  // = fancyfw Hub.emit typed-receiver
    const p = this.lazy();
    p.emit('a');  // - emit
  }
}
"#,
        ),
        (
            "p.js",
            r#"const Promise = require('bluebird');
const Q = require('q');
const other = require('other');
function f(x) {
  Promise.resolve(1).then(x);  // = bluebird Promise(…).then chain-head
  const p = Promise.all(x);
  p.then(x);  // = bluebird Promise.all(…).then call-result-receiver
  const d = Q.defer();
  d.promise.then(x);  // = q Q.defer(…).promise.then call-result-receiver
  other.run(1).then(x);  // - then
}
"#,
        ),
    ]);
}

#[test]
fn java_classes_and_wildcard_imports() {
    check(&[
        (
            "p/Repo.java",
            r#"package p;
import org.fancy.core.CrudRepo;
import java.sql.*;
import java.util.*;
import java.nio.file.Path;
class Repo extends CrudRepo<String> {
  private Shape shape;
  Path where() { return null; }
  void go(Connection c, List<Shape> l, Optional<Shape> o, Path f) throws Exception {
    refresh();  // = org.fancy.core CrudRepo.refresh inherited-member
    this.flush();  // = org.fancy.core CrudRepo.flush inherited-member
    getClass();  // - CrudRepo.getClass
    Statement st = c.createStatement();  // = java.sql Connection.createStatement typed-receiver
    st.close();  // = java.sql Statement.close typed-receiver
    where().normalize();  // = java.nio file.Path.normalize typed-receiver
    f.getFileName().toString();  // = java.nio file.Path.getFileName(…).toString call-result-receiver
    l.getFirst().area();  // - area
    o.orElseThrow().area();  // - area
    shape.area();  // - area
  }
}
"#,
        ),
        (
            "p/Main.java",
            r#"package p;
import org.springframework.web.util.UriComponentsBuilder;
class Main {
  void go(Repo repo) {
    repo.refresh();  // = org.fancy.core CrudRepo.refresh inherited-member
    UriComponentsBuilder.fromUriString("x").build().encode().toUri();  // = org.springframework.web util.UriComponentsBuilder(…).toUri chain-head
  }
  Object anon() {
    return new Object() { void go() { refresh(); } };  // - refresh
  }
}
"#,
        ),
    ]);
}

#[test]
fn java_wildcard_type_the_tree_or_two_packages_declare() {
    check(&[
        ("p/Savepoint.java", "package p;\nclass Savepoint { }\n"),
        (
            "p/Main.java",
            r#"package p;
import java.sql.*;
import java.util.*;
class Main {
  void go(Savepoint d, Connection c) {
    d.parse2();  // - parse2
    c.commit();  // = java.sql Connection.commit typed-receiver
  }
}
"#,
        ),
        (
            "q/Main.java",
            r#"package q;
import java.sql.*;
import java.util.*;
class Main {
  void go(Date d) {
    d.getTime2();  // = java.lang Date.getTime2 stdlib-screen
  }
}
"#,
        ),
    ]);
}

#[test]
fn python_handoffs_through_typed_values_and_star_imports() {
    let svc = "class Svc:\n    def handle(self, e): pass\n    @property\n    def prop(self): return 1\nclass Sub(Svc): pass\ndef on_tick(e): pass\nLIMIT = 3\n";
    let app = r#"import signalhub
from svc import *
class App:
    def __init__(self, s: Svc):
        self.s = s
        self.t = Sub()
    def go(self, p: Svc, q, on_other):
        signalhub.reg(self.s.handle)
        signalhub.reg(self.t.handle)
        signalhub.reg(p.handle)
        signalhub.reg(q.handle)
        signalhub.reg(p.prop)
        signalhub.reg(on_tick)
        signalhub.reg(LIMIT)
        x = Svc()
        signalhub.reg(x.handle)
def f(on_tick):
    signalhub.reg(on_tick)
"#;
    let got = handoffs(&[("svc.py", svc), ("app.py", app)], "app.py");
    let want: BTreeSet<(u64, String)> = [
        (8, "svc.Svc.handle"),
        (9, "svc.Svc.handle"),
        (10, "svc.Svc.handle"),
        (13, "svc.on_tick"),
        (16, "svc.Svc.handle"),
    ]
    .into_iter()
    .map(|(l, n)| (l, n.to_string()))
    .collect();
    assert_eq!(got, want);
}

#[test]
fn js_handoffs_of_anonymous_classes_and_typed_values() {
    let b = r#"const hub = require('hubs');
module.exports = class {
  go() {
    hub.on(this.tick);
    hub.on(this.missing);
    function z() { hub.on(this.tick); }
  }
  tick() {}
};
function mk() {
  return class extends hub.Base {
    go() { hub.on(this.tick); }
    tick() {}
  };
}
"#;
    let got = handoffs(&[("b.js", b)], "b.js");
    assert_eq!(
        got,
        BTreeSet::from([(4, "tick".to_string()), (12, "tick".to_string())])
    );
    let svc = "export class Svc { handle(e: any) {} get prop() { return 1; } }\n";
    let a = r#"import { hub } from 'hubs';
import { Svc } from './svc';
class A {
  constructor(private s: Svc, private n: any) {}
  go(p: Svc) {
    hub.on(this.s.handle);
    hub.on(p.handle);
    hub.on(p.prop);
    hub.on(this.n.handle);
  }
}
"#;
    let got = handoffs(&[("svc.ts", svc), ("a.ts", a)], "a.ts");
    assert_eq!(
        got,
        BTreeSet::from([(6, "Svc.handle".to_string()), (7, "Svc.handle".to_string())])
    );
}

#[test]
fn java_handoffs_through_values_and_constructors() {
    let main = r#"package p;
import org.hub.Hub;
class Main {
  Task f;
  void tick(int e) {}
  void go(Hub hub, Task t) {
    hub.on(t::run);
    hub.on(f::run);
    hub.on(Task::new);
    hub.on(Two::new);
    new Object() { void z() { hub.on(Main.this::tick); } };
  }
}
"#;
    let got = handoffs(
        &[
            (
                "p/Task.java",
                "package p;\nclass Task { Task(int a) {} void run(int e) {} }\n",
            ),
            (
                "p/Two.java",
                "package p;\nclass Two { Two() {} Two(int a) {} }\n",
            ),
            ("p/Main.java", main),
        ],
        "Main.java",
    );
    let want: BTreeSet<(u64, String)> = [
        (7, "p.Task.run"),
        (8, "p.Task.run"),
        (9, "p.Task.Task"),
        (11, "p.Main.tick"),
    ]
    .into_iter()
    .map(|(l, n)| (l, n.to_string()))
    .collect();
    assert_eq!(got, want);
}

#[test]
fn a_field_inherited_from_another_file_is_no_function() {
    let ts = [
        ("base.ts", "export class Base { protected onTick = 3; }\n"),
        (
            "app.ts",
            r#"import { Hub } from "signalhub";
import { Base } from "./base";
export function onTick() {}
export class App extends Base {
  go(hub: Hub) {
    hub.on(this.onTick);
    hub.on(onTick);
  }
}
"#,
        ),
    ];
    assert_eq!(
        handoffs(&ts, "app.ts"),
        BTreeSet::from([(7, "onTick".to_string())])
    );
}
