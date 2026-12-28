//! Python calls of a value that holds a callable: a call operator read in
//! the scope of the call, a dict's entry, an attribute, a parameter stored
//! in a field; and the calls of a name the file never binds.

use std::fs;
use std::path::Path;
use std::process::Command;

use assert_cmd::prelude::*;
use serde_json::Value;
use tempfile::TempDir;

/// Every edge of the tree as `src -> dst confidence`, sorted.
fn edges(files: &[(&str, &str)]) -> Vec<String> {
    let tmp = TempDir::new().unwrap();
    for (rel, body) in files {
        let p = tmp.path().join(rel);
        fs::create_dir_all(p.parent().unwrap_or(Path::new("."))).unwrap();
        fs::write(p, body).unwrap();
    }
    let out = tmp.path().join("g.json");
    Command::cargo_bin("cgg")
        .expect("cgg binary")
        .args(["-t", "json", "-o"])
        .arg(&out)
        .arg(tmp.path())
        .assert()
        .success();
    let g: Value = serde_json::from_str(&fs::read_to_string(&out).unwrap()).unwrap();
    let nodes = &g["callables"];
    let name = |id: &Value| -> String {
        let found = match nodes {
            Value::Array(a) => a.iter().find(|n| n["id"] == *id),
            _ => nodes.get(id.as_str().unwrap_or_default()),
        };
        found.unwrap()["qualified_name"]
            .as_str()
            .unwrap()
            .to_string()
    };
    let mut v: Vec<String> = g["edges"]
        .as_array()
        .unwrap()
        .iter()
        .map(|e| {
            format!(
                "{} -> {} {}",
                name(&e["src"]),
                name(&e["dst"]),
                e["confidence"].as_str().unwrap()
            )
        })
        .collect();
    v.sort();
    v.dedup();
    v
}

/// What `src` calls.
fn from<'a>(edges: &'a [String], src: &str) -> Vec<&'a str> {
    edges
        .iter()
        .filter_map(|e| e.strip_prefix(src)?.strip_prefix(" -> "))
        .collect()
}

#[test]
fn a_call_operator_is_read_in_the_scope_of_the_call() {
    let e = edges(&[(
        "a.py",
        r#"class Foo:
    def __call__(self): return 1

agent = None

def init():
    global agent
    agent = Foo()

def use():
    agent()

def typed():
    x = Foo()
    return x()

def annotated(x: Foo):
    return x()

def nested():
    x = Foo()
    def inner():
        return x()
    return inner

def untyped(x):
    return x()

def other():
    x = pick()
    return x()
"#,
    )]);
    for f in ["a.use", "a.typed", "a.annotated", "a.nested.inner"] {
        assert_eq!(from(&e, f), ["a.Foo.__call__ medium"], "{f}: {e:#?}");
    }
    assert!(from(&e, "a.untyped").is_empty(), "{e:#?}");
    assert!(from(&e, "a.other").is_empty(), "{e:#?}");
}

#[test]
fn a_name_the_file_never_binds_reaches_no_other_file() {
    let e = edges(&[
        ("b.py", "def helper(x):\n    return x\n"),
        (
            "never.py",
            "import os\n\ndef caller():\n    return helper(os.getcwd())\n",
        ),
        (
            "star.py",
            "from b import *\n\ndef caller():\n    return helper(1)\n",
        ),
        (
            "noted.py",
            "from b import (  # noqa: E402\n    helper,  # used below\n)\n\n\
             def caller():\n    return helper(1)\n",
        ),
        (
            "late.py",
            "import os\n\ndef caller():\n    from b import (  # lazy\n        \
             helper,\n    )\n    return helper(1)\n",
        ),
        (
            "injected.py",
            "import os\n\nglobals().update(os.environ)\n\n\
             def caller():\n    return helper(1)\n",
        ),
    ]);
    assert!(from(&e, "never.caller").is_empty(), "{e:#?}");
    for f in [
        "star.caller",
        "noted.caller",
        "late.caller",
        "injected.caller",
    ] {
        let to = from(&e, f);
        assert_eq!(to.len(), 1, "{f}: {e:#?}");
        assert!(to[0].starts_with("b.helper "), "{f}: {e:#?}");
    }
}

const REG: &str = r#"class A:
    def run(self): return 1
class B:
    def run(self): return 2
class Other:
    def run(self): return 3
AGENTS = {"a": A(), "b": B()}
a = A()
b = B()
METHODS = {"x": a.run, "y": b.run}
def fa(x): pass
def fb(x): pass
FUNCS = {"a": fa, "b": fb}
"#;

#[test]
fn a_dict_of_objects_is_read_through_its_loops_and_re_exports() {
    let e = edges(&[
        ("agents/__init__.py", "from .reg import AGENTS\n"),
        ("agents/reg.py", REG),
        (
            "main.py",
            r#"from agents import AGENTS
from agents.reg import AGENTS as REG, METHODS
from langgraph.graph import StateGraph

def loop():
    for a in REG.values():
        a.run()

def items():
    for k, a in AGENTS.items():
        a.run()

def each():
    return [a.run() for a in REG.values()]

def exported(k):
    AGENTS[k].run()

def one():
    a = AGENTS["b"]
    a.run()

def methods(k):
    METHODS[k]()

def param(agent):
    agent.run()

def pick(): return "a"

def build():
    g = StateGraph(dict)
    g.add_node("x", REG[pick()].run)
    return g
"#,
        ),
    ]);
    let both = ["agents.reg.A.run medium", "agents.reg.B.run medium"];
    for f in ["loop", "items", "each", "exported", "methods"] {
        assert_eq!(from(&e, &format!("main.{f}")), both, "{f}: {e:#?}");
    }
    assert_eq!(from(&e, "main.one"), [both[1]], "{e:#?}");
    assert!(from(&e, "main.param").is_empty(), "{e:#?}");
    let node = "<framework-entry>::lifecycle::langgraph-python::add_node(\"x\")";
    assert_eq!(from(&e, node).len(), 2, "{e:#?}");
}

#[test]
fn a_dict_of_functions_runs_the_entry_called() {
    let e = edges(&[
        ("agents/__init__.py", ""),
        ("agents/reg.py", REG),
        (
            "main.py",
            r#"from agents.reg import FUNCS

def direct(k):
    return FUNCS[k](1)

def got(k):
    return FUNCS.get(k)(1)

def one():
    return FUNCS["b"](1)

def named(k):
    f = FUNCS[k]
    return f(1)

def loop():
    for f in FUNCS.values():
        f(1)

def shadowed(FUNCS, k):
    return FUNCS[k](1)
"#,
        ),
    ]);
    let both = ["agents.reg.fa medium", "agents.reg.fb medium"];
    for f in ["direct", "got", "named", "loop"] {
        assert_eq!(from(&e, &format!("main.{f}")), both, "{f}: {e:#?}");
    }
    assert_eq!(from(&e, "main.one"), [both[1]], "{e:#?}");
    assert!(from(&e, "main.shadowed").is_empty(), "{e:#?}");
}

#[test]
fn a_function_assigned_to_an_attribute_is_its_callee() {
    let e = edges(&[(
        "a.py",
        r#"from types import SimpleNamespace

def dep(): return 1
def dep2(): return 2

class Api: pass
Api.alias = dep

ns = SimpleNamespace(load=dep2)

def a(): return Api.alias()
def b(): return ns.load()
def c(): return {"load": dep}["load"]()
def d():
    n = SimpleNamespace(load=dep)
    return n.load()
def e(n): return n.load()
"#,
    )]);
    for (f, to) in [("a", "dep"), ("b", "dep2"), ("c", "dep"), ("d", "dep")] {
        let want = format!("a.{to} medium");
        assert_eq!(from(&e, &format!("a.{f}")), [want], "{f}: {e:#?}");
    }
    assert!(from(&e, "a.e").is_empty(), "{e:#?}");
}

#[test]
fn a_stored_parameter_runs_what_the_tree_passes_for_it() {
    let e = edges(&[
        (
            "lib.py",
            r#"class Runner:
    def __init__(self, check, other=None):
        self.check = check
        self.other = other
    def go(self):
        self.check()
    def go_other(self):
        self.other()

class Sub(Runner):
    def again(self):
        self.check()
"#,
        ),
        (
            "app.py",
            r#"from lib import Runner, Sub

def do_check(): return 1
def do_other(): return 2

class User:
    def cb(self): pass
    def start(self):
        Sub(self.cb).go()

def main():
    Runner(do_check, other=do_other).go()

def opaque(check):
    Runner(check).go()
"#,
        ),
        (
            "tests/test_lib.py",
            "from lib import Runner\n\ndef fake(): pass\n\n\
             def test_go():\n    Runner(fake).go()\n",
        ),
    ]);
    let checks = ["app.User.cb medium", "app.do_check medium"];
    assert_eq!(from(&e, "lib.Runner.go"), checks, "{e:#?}");
    assert_eq!(from(&e, "lib.Sub.again"), checks, "{e:#?}");
    assert_eq!(
        from(&e, "lib.Runner.go_other"),
        ["app.do_other medium"],
        "{e:#?}"
    );
}

#[test]
fn an_own_class_named_like_a_registrar_makes_no_wrapper() {
    let e = edges(&[
        (
            "app.py",
            r#"from starlette.routing import Mount

class Route:
    def __init__(self, kind, path, handler): pass

class Router:
    def __init__(self):
        self.routes = []
    def add_route(self, kind, path, handler):
        self.routes.append(Route(kind, path, handler))
"#,
        ),
        (
            "main.py",
            "from robyn import Robyn\n\napp = Robyn(__file__)\n\n\
         def hello(): return 1\n\napp.add_route(\"GET\", \"/s\", hello)\n",
        ),
    ]);
    assert!(
        e.iter()
            .any(|e| e.starts_with("<framework-entry>") && e.contains("main.hello")),
        "{e:#?}"
    );
}

#[test]
fn a_parameter_any_method_stores_runs_what_that_method_is_passed() {
    let es = edges(&[(
        "a.py",
        "class K:\n    def on(self, cb): self.cb = cb\n    def off(self, cb): pass\n    \
         def fire(self): self.cb()\n\
         class L:\n    def on(self, cb): self.cb = cb\n    def fire(self): self.cb()\n\
         def hello(): pass\ndef other(): pass\ndef mine(): pass\n\
         def main():\n    k = K()\n    k.on(hello)\n    k.off(other)\n    L().on(mine)\n",
    )]);
    assert_eq!(from(&es, "a.K.fire"), ["a.hello medium"], "{es:#?}");
    assert_eq!(from(&es, "a.L.fire"), ["a.mine medium"], "{es:#?}");
}
