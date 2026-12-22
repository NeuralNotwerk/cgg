//! Python receiver typing remainders (P0 round, 2026-12): a bound method
//! handed to a registrar through a dict entry, `*args`/`**kwargs`, a
//! member chain off a parameter annotated with a dependency's type, and a
//! class whose base a call computes.

use assert_cmd::Command;
use std::fs;
use std::path::Path;

fn write(dir: &Path, name: &str, body: &str) {
    let p = dir.join(name);
    if let Some(parent) = p.parent() {
        fs::create_dir_all(parent).unwrap();
    }
    fs::write(p, body).unwrap();
}

struct Run {
    mermaid: String,
    /// `(src qualified name, dst qualified name, confidence)`.
    edges: Vec<(String, String, String)>,
    /// `(bucket, name, receiver, reason stage)`.
    records: Vec<(String, String, String, String)>,
}

fn run(dir: &Path) -> Run {
    let out_dir = tempfile::TempDir::new().unwrap();
    let out = out_dir.path().join("g.json");
    let r = Command::cargo_bin("cgg")
        .unwrap()
        .arg(dir)
        .args(["-t", "json", "-q", "--jobs", "1", "-o"])
        .arg(&out)
        .output()
        .unwrap();
    assert!(r.status.success(), "{}", String::from_utf8_lossy(&r.stderr));
    let doc: serde_json::Value =
        serde_json::from_slice(&fs::read(&out).unwrap()).unwrap();
    let callables = doc["callables"].as_object().unwrap();
    let qn = |id: &serde_json::Value| {
        callables[id.as_str().unwrap()]["qualified_name"]
            .as_str()
            .unwrap()
            .to_string()
    };
    let edges = doc["edges"]
        .as_array()
        .unwrap()
        .iter()
        .map(|e| {
            (
                qn(&e["src"]),
                qn(&e["dst"]),
                e["confidence"].as_str().unwrap_or("").to_string(),
            )
        })
        .collect();
    let audit: serde_json::Value = serde_json::from_slice(
        &fs::read(out_dir.path().join("g.json.audit.json")).unwrap(),
    )
    .unwrap();
    let mut records = Vec::new();
    for e in audit.as_array().unwrap() {
        if e["event"] != "file_analyzed" {
            continue;
        }
        for bucket in ["unresolved_calls", "external_calls", "stdlib_calls"] {
            for c in e[bucket].as_array().cloned().unwrap_or_default() {
                records.push((
                    bucket.to_string(),
                    c["name"].as_str().unwrap_or("").to_string(),
                    c["receiver_hint"].as_str().unwrap_or("").to_string(),
                    c["reason"]["stage"].as_str().unwrap_or("").to_string(),
                ));
            }
        }
    }
    let m = Command::cargo_bin("cgg")
        .unwrap()
        .arg(dir)
        .args(["-t", "mermaid", "-q", "--jobs", "1"])
        .output()
        .unwrap();
    assert!(m.status.success(), "{}", String::from_utf8_lossy(&m.stderr));
    Run {
        mermaid: String::from_utf8_lossy(&m.stdout).to_string(),
        edges,
        records,
    }
}

/// The qualified names the mermaid graph's entry node for `route` points
/// at.
fn entry_targets(mermaid: &str, route: &str) -> Vec<String> {
    let label = |id: &str| -> Option<String> {
        mermaid.lines().find_map(|l| {
            let l = l.trim();
            let rest = l.strip_prefix(id)?.strip_prefix("[\"")?;
            Some(rest.split('"').next()?.to_string())
        })
    };
    let mut out = Vec::new();
    for l in mermaid.lines() {
        let l = l.trim();
        let Some((src, rest)) = l.split_once(" -->") else {
            continue;
        };
        let dst = rest.rsplit(' ').next().unwrap_or("");
        if label(src).is_some_and(|s| s.contains(&format!("add_node('{route}')"))) {
            out.extend(label(dst));
        }
    }
    out.sort();
    out
}

#[test]
fn a_bound_method_through_a_dict_entry_is_the_keyed_class_method() {
    let tmp = tempfile::TempDir::new().unwrap();
    let d = tmp.path();
    write(d, "requirements.txt", "langgraph\n");
    write(
        d,
        "agents.py",
        "class Writer:\n    def run(self, s):\n        return s\n\n\n\
         class Editor:\n    def run(self, s):\n        return s\n\n    \
         def plan(self, s):\n        return s\n\n\n\
         class Other:\n    def run(self, s):\n        return s\n",
    );
    write(
        d,
        "graph.py",
        r#"from langgraph.graph import StateGraph
from agents import Writer, Editor, Other


class Chief:
    def _agents(self):
        return {
            "writer": Writer(),
            "editor": Editor(),
            "mixed": Writer(),
        }

    def _more(self):
        return dict(mixed=Other(), plain=Editor())

    def _odd(self):
        return {"loose": make_agent()}

    def workflow(self, agents):
        g = StateGraph(dict)
        g.add_node("writer", agents["writer"].run)
        g.add_node("editor", agents['editor'].run)
        g.add_node("plain", self.agents["plain"].run)
        g.add_node("mixed", agents["mixed"].run)
        g.add_node("loose", agents["loose"].run)
        return g
"#,
    );
    let r = run(d);
    assert_eq!(
        entry_targets(&r.mermaid, "writer"),
        ["agents.Writer.run"],
        "{}",
        r.mermaid
    );
    assert_eq!(entry_targets(&r.mermaid, "editor"), ["agents.Editor.run"]);
    // `dict(k=…)` builds a keyed entry too.
    assert_eq!(entry_targets(&r.mermaid, "plain"), ["agents.Editor.run"]);
    // A key holding two classes, or no construction, names no class.
    assert!(
        entry_targets(&r.mermaid, "mixed").is_empty(),
        "{}",
        r.mermaid
    );
    assert!(
        entry_targets(&r.mermaid, "loose").is_empty(),
        "{}",
        r.mermaid
    );
}

#[test]
fn star_args_and_kwargs_are_a_tuple_and_a_dict() {
    let tmp = tempfile::TempDir::new().unwrap();
    let d = tmp.path();
    write(
        d,
        "repo.py",
        "class Repo:\n    def get(self, k):\n        return k\n\n    \
         def count(self, x):\n        return 0\n",
    );
    write(
        d,
        "v.py",
        "def f(*args, **kwargs):\n    return kwargs.get(\"k\"), args.count(1)\n\n\n\
         def g(*args: int, **kw: str):\n    return kw.get(\"k\"), args.count(1)\n\n\n\
         def rebound(**kwargs):\n    kwargs = load()\n    return kwargs.get(\"k\")\n",
    );
    let r = run(d);
    let unresolved: Vec<&(String, String, String, String)> = r
        .records
        .iter()
        .filter(|(b, _, _, _)| b == "unresolved_calls")
        .collect();
    for recv in ["args", "kw"] {
        assert!(
            !unresolved.iter().any(|(_, _, rh, _)| rh == recv),
            "`{recv}` is a builtin container: {unresolved:?}"
        );
    }
    // `kwargs` bound again holds whatever `load()` returned; its reading is
    // the untyped one it had (only `rebound` has such a site).
    assert!(
        unresolved
            .iter()
            .filter(|(_, n, rh, _)| n == "get" && rh == "kwargs")
            .count()
            == 1,
        "{unresolved:?}"
    );
    assert!(r.edges.iter().all(|(_, dst, _)| !dst.starts_with("repo.")));
}

#[test]
fn a_chain_off_a_parameter_typed_by_a_dependency_is_the_dependency() {
    let tmp = tempfile::TempDir::new().unwrap();
    let d = tmp.path();
    write(
        d,
        "repo.py",
        "class Repo:\n    def get(self, k):\n        return k\n\n    \
         def items(self):\n        return []\n",
    );
    write(
        d,
        "v.py",
        r#"from typing import Any, Self

from flask import Request
import requests


def view(request: Request):
    return request.args.get("x")


def client(s: requests.Session):
    return s.adapters.items()


def outer(request: Request):
    def inner(request):
        return request.args.get("y")
    return inner


def bag(request: Request):
    return request.state.repo.get("z")


def anything(x: Any, y: Self):
    return x.repo.get("a"), y.repo.items()
"#,
    );
    let r = run(d);
    let ext = |n: &str, rh: &str, module_stage: &str| {
        r.records.iter().any(|(b, name, recv, stage)| {
            b == "external_calls" && name == n && recv == rh && stage == module_stage
        })
    };
    assert!(
        ext("get", "request.args", "external-module"),
        "{:?}",
        r.records
    );
    assert!(
        ext("items", "s.adapters", "external-module"),
        "{:?}",
        r.records
    );
    // `inner`'s own `request` is no annotated parameter: unchanged.
    let inner_unresolved = r
        .records
        .iter()
        .filter(|(b, n, rh, _)| {
            b == "unresolved_calls" && n == "get" && rh == "request.args"
        })
        .count();
    assert_eq!(inner_unresolved, 1, "{:?}", r.records);
    // A deeper chain may pass through an attribute bag the program fills
    // (`request.state`), and `Any`/`Self` name no dependency's object.
    for (n, rh) in [
        ("get", "request.state.repo"),
        ("get", "x.repo"),
        ("items", "y.repo"),
    ] {
        assert!(
            r.records
                .iter()
                .any(|(b, name, recv, _)| b == "unresolved_calls"
                    && name == n
                    && recv == rh),
            "{rh}.{n}: {:?}",
            r.records
        );
    }
}

#[test]
fn a_computed_base_leaves_the_self_chain_open() {
    let tmp = tempfile::TempDir::new().unwrap();
    let d = tmp.path();
    write(
        d,
        "m.py",
        r#"import six
from util import make_mixin


class Helper:
    def assist(self):
        return 1


class Meta(type):
    pass


def make_base():
    return Helper


class A(make_base()):
    def run(self):
        return self.assist()


class B(six.with_metaclass(Meta, Helper)):
    def run(self):
        return self.assist()


class C(make_mixin(Helper)):
    def run(self):
        return self.assist()


class D(object):
    def run(self):
        return self.assist()
"#,
    );
    let r = run(d);
    for caller in ["m.A.run", "m.B.run", "m.C.run"] {
        let e = r
            .edges
            .iter()
            .find(|(s, t, _)| s == caller && t == "m.Helper.assist");
        assert!(
            e.is_some_and(|(_, _, c)| c != "high"),
            "{caller}: a guess through a computed base, never high: {:?}",
            r.edges
        );
    }
    // A plain base chain stays closed.
    assert!(
        !r.edges.iter().any(|(s, _, _)| s == "m.D.run"),
        "{:?}",
        r.edges
    );
}

#[test]
fn a_framework_request_and_a_container_default_answer_their_own_calls() {
    let tmp = tempfile::TempDir::new().unwrap();
    let models = "class Cache:\n    def get(self, k):\n        return k\n\n    \
                  def describe(self):\n        return 1\n\n\
                  class User:\n    def poke(self):\n        return 1\n";
    write(tmp.path(), "models.py", models);
    write(
        tmp.path(),
        "views.py",
        "from django.http import JsonResponse\n\n\
         def view(request):\n    request.user.poke()\n    return request.GET.get('a')\n\n\
         def other(req):\n    return req.GET.get('a')\n",
    );
    // No framework in sight: `request` is only a name.
    write(
        tmp.path(),
        "plain.py",
        "def plain(request):\n    return request.GET.get('a')\n",
    );
    write(
        tmp.path(),
        "opts.py",
        "def o(opts={}):\n    opts.describe()\n    return opts.get('x')\n\n\
         def rebound(opts={}):\n    opts = load()\n    return opts.get('x')\n",
    );
    let r = run(tmp.path());
    let has = |s: &str, d: &str| r.edges.iter().any(|(a, b, _)| a == s && b == d);
    assert!(has("views.view", "models.User.poke"), "{:?}", r.edges);
    assert!(has("opts.o", "models.Cache.describe"), "{:?}", r.edges);
    let doubtful: Vec<&str> = r
        .records
        .iter()
        .filter(|(_, name, _, stage)| {
            name == "get" && stage == "candidates-in-other-files"
        })
        .map(|(_, _, recv, _)| recv.as_str())
        .collect();
    // `other`, `plain` and `rebound`.
    assert_eq!(doubtful.len(), 3, "{:?}", r.records);
}

#[test]
fn a_chain_of_typed_fields_or_a_dict_of_objects_names_the_class() {
    let tmp = tempfile::TempDir::new().unwrap();
    let d = tmp.path();
    write(d, "requirements.txt", "langgraph\n");
    write(
        d,
        "agents.py",
        r#"from typing import Any


class Writer:
    def run(self, s):
        return s


class Editor:
    def run(self, s):
        return s


class Other:
    def run(self, s):
        return s


class Team:
    def __init__(self):
        self.writer = Writer()
        self.editor: Editor = make()
        self.loose: Any = make()


class Lead:
    def __init__(self, team: Team):
        self.team: Team = team
"#,
    );
    write(
        d,
        "reg.py",
        "from agents import Writer, Editor\n\n\
         AGENTS = {\"writer\": Writer(), \"editor\": Editor()}\n\
         OPEN = {\"writer\": Writer()}\nOPEN.update(more())\n",
    );
    write(
        d,
        "flow.py",
        r#"import reg
from langgraph.graph import StateGraph

from agents import Editor, Lead, Team, Writer
from reg import AGENTS, OPEN


class Flow:
    def __init__(self):
        self.agents = Team()
        self.pool = {n: Editor() for n in names()}

    def build(self, name):
        g = StateGraph(dict)
        g.add_node("chain", self.agents.writer.run)
        g.add_node("keyed", AGENTS["editor"].run)
        g.add_node("any", AGENTS[name].run)

    def chain(self, l: Lead):
        self.agents.editor.run(1)
        l.team.writer.run(1)

    def loose(self):
        self.agents.loose.run(1)

    def literal(self):
        reg.AGENTS["editor"].run(1)

    def fanned(self, name):
        AGENTS[name].run(1)

    def pooled(self, name):
        self.pool[name].run(1)

    def opened(self, name):
        OPEN[name].run(1)

    def missing(self):
        AGENTS["gone"].run(1)

    def shadowed(self, AGENTS):
        AGENTS["writer"].run(1)

    def plain(self, agent):
        agent.run(1)
"#,
    );
    let r = run(d);
    let of = |src: &str| -> Vec<(&str, &str)> {
        let src = format!("flow.Flow.{src}");
        let mut v: Vec<(&str, &str)> = r
            .edges
            .iter()
            .filter(|(s, t, _)| *s == src && t.ends_with(".run"))
            .map(|(_, t, c)| (t.as_str(), c.as_str()))
            .collect();
        v.sort_unstable();
        v
    };
    let (w, e) = ("agents.Writer.run", "agents.Editor.run");
    assert_eq!(of("chain"), [(e, "medium"), (w, "medium")]);
    assert_eq!(of("literal"), [(e, "medium")]);
    assert_eq!(of("fanned"), [(e, "medium"), (w, "medium")]);
    assert_eq!(of("pooled"), [(e, "medium")]);
    // A type open to anything, a dict filled elsewhere, a key it does not
    // hold, a parameter of the dict's name, an untyped parameter.
    for none in ["loose", "opened", "missing", "shadowed", "plain"] {
        assert_eq!(of(none), [], "{none}: {:?}", r.edges);
    }
    assert_eq!(entry_targets(&r.mermaid, "chain"), [w], "{}", r.mermaid);
    assert_eq!(entry_targets(&r.mermaid, "keyed"), [e]);
    let mut any = entry_targets(&r.mermaid, "any");
    any.sort_unstable();
    assert_eq!(any, [e, w]);
}
