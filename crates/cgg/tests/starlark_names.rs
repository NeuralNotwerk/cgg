//! Starlark: which function a name is, through `load`, `struct`, tables,
//! aliases and the tree's own repository names.

use std::collections::BTreeSet;
use std::fs;
use std::process::Command;

use assert_cmd::prelude::*;
use tempfile::TempDir;

/// `caller -> callee confidence file:line-of-callee`, sorted, and the names
/// reported dead with their lines.
fn run_with(files: &[(&str, &str)], extra: &[&str]) -> (Vec<String>, Vec<String>) {
    let tmp = TempDir::new().unwrap();
    for (rel, body) in files {
        let p = tmp.path().join(rel);
        fs::create_dir_all(p.parent().unwrap()).unwrap();
        fs::write(p, body).unwrap();
    }
    let json = |args: &[&str]| -> serde_json::Value {
        let out = Command::cargo_bin("cgg")
            .unwrap()
            .args(args)
            .args(extra)
            .arg(tmp.path())
            .output()
            .unwrap();
        assert!(out.status.success());
        serde_json::from_slice(&out.stdout).unwrap()
    };
    let g = json(&["-t", "json"]);
    let s = |v: &serde_json::Value| v.as_str().unwrap().to_string();
    let root = tmp.path().to_string_lossy().replace('\\', "/");
    let edges: BTreeSet<String> = g["edges"]
        .as_array()
        .unwrap()
        .iter()
        .map(|e| {
            let dst = &g["callables"][e["dst"].as_str().unwrap()];
            let path = s(&g["files"][dst["file"].as_str().unwrap()]["path"]);
            format!(
                "{} -> {} {} {}:{}",
                s(&g["callables"][e["src"].as_str().unwrap()]["qualified_name"]),
                s(&dst["qualified_name"]),
                s(&e["confidence"]),
                path.trim_start_matches(root.as_str())
                    .trim_start_matches('/'),
                dst["start_line"]
            )
        })
        .collect();
    let d = json(&[
        "--dead-code",
        "--no-graph",
        "--dead-code-format",
        "json",
        "--dead-code-confidence",
        "low",
    ]);
    let mut dead: Vec<String> = d["findings"]
        .as_array()
        .unwrap()
        .iter()
        .map(|f| s(&f["qualified_name"]))
        .collect();
    dead.sort();
    (edges.into_iter().collect(), dead)
}

fn edges(files: &[(&str, &str)]) -> Vec<String> {
    run_with(files, &[]).0
}

/// Only the names a `load` lists are visible, each under its local name.
#[test]
fn a_load_brings_the_names_it_lists() {
    let files = [
        ("WORKSPACE", ""),
        (
            "p/f.bzl",
            "def f(): pass\ndef g(): pass\ndef hidden(): pass\n",
        ),
        (
            "c.bzl",
            "load(\"//p:f.bzl\", \"g\", h2 = \"f\")\n\
             def c():\n    g()\n    h2()\n\
             def d():\n    hidden()\n    f()\n",
        ),
    ];
    let (edges, dead) = run_with(&files, &[]);
    assert_eq!(edges, ["c -> f high p/f.bzl:1", "c -> g high p/f.bzl:2"]);
    assert_eq!(dead, ["c", "d", "hidden"]);
}

/// A label naming the loading file's own repository is a file of the tree;
/// one naming another repository of the tree is a guess, one naming none of
/// the tree is outside.
#[test]
fn labels_of_the_own_repository_are_in_the_tree() {
    let lib = "def f(): pass\n";
    for (marker, text, own) in [
        (
            "MODULE.bazel",
            "module(name = \"mod\", repo_name = \"me\")\n",
            "me",
        ),
        ("MODULE.bazel", "module(name = \"me\")\n", "me"),
        ("WORKSPACE", "workspace(name = \"me\")\n", "me"),
        ("WORKSPACE.bazel", "workspace(name = \"me\")\n", "me"),
        ("WORKSPACE", "", ""),
        ("WORKSPACE", "", "@"),
        ("MODULE.bazel", "module(name = \"me\")\n", "@me+"),
    ] {
        let user = format!("load(\"@{own}//p:f.bzl\", \"f\")\ndef c(): f()\n");
        assert_eq!(
            edges(&[(marker, text), ("p/f.bzl", lib), ("q/c.bzl", &user)]),
            ["c -> f high p/f.bzl:1"],
            "{marker} {text} @{own}"
        );
    }
    let user = "load(\"@other//p:f.bzl\", \"f\")\ndef c(): f()\n";
    let files = [
        ("WORKSPACE", "workspace(name = \"me\")\n"),
        ("p/f.bzl", lib),
        ("q/c.bzl", user),
    ];
    assert!(edges(&files).is_empty());
    // An example's workspace loads the rules the tree is of; two
    // workspaces of one name each see their own.
    let own = "load(\"@me//p:f.bzl\", \"f\")\ndef c(): f()\n";
    let example = "load(\"@me//p:f.bzl\", \"f\")\ndef e(): f()\n";
    assert_eq!(
        edges(&[
            ("MODULE.bazel", "module(name = \"me\")\n"),
            ("p/f.bzl", lib),
            ("example/MODULE.bazel", "module(name = \"example\")\n"),
            ("example/e.bzl", example),
        ]),
        ["e -> f medium p/f.bzl:1"]
    );
    assert_eq!(
        edges(&[
            ("a/WORKSPACE", "workspace(name = \"me\")\n"),
            ("a/p/f.bzl", lib),
            ("a/c.bzl", own),
            ("b/WORKSPACE", "workspace(name = \"me\")\n"),
            ("b/p/f.bzl", lib),
            ("b/e.bzl", example),
        ]),
        ["c -> f high a/p/f.bzl:1", "e -> f high b/p/f.bzl:1"]
    );
}

/// A function written in another function is in scope only there: outside it
/// the name is the loaded one, the file's own, or nothing.
#[test]
fn a_nested_function_is_no_other_functions_callee() {
    let nested = "def outer():\n    def helper(): pass\n    return helper()\n\
                  def c():\n    helper()\n";
    let loaded = format!("load(\":a.bzl\", \"helper\")\n{nested}");
    assert_eq!(
        edges(&[("a.bzl", "def helper(): pass\n"), ("c.bzl", &loaded)]),
        ["c -> helper high a.bzl:1", "outer -> helper high c.bzl:3"]
    );
    let own = format!("{nested}def helper(): pass\n");
    assert_eq!(
        edges(&[("c.bzl", &own)]),
        ["c -> helper high c.bzl:6", "outer -> helper high c.bzl:2"]
    );
    assert_eq!(
        edges(&[("c.bzl", nested)]),
        ["outer -> helper high c.bzl:2"]
    );
}

/// A name a file loads and binds again is followed to the function.
#[test]
fn names_bound_again_are_followed() {
    assert_eq!(
        edges(&[
            ("in.bzl", "def _f(): pass\ndef g(): pass\nf = _f\n"),
            (
                "mid.bzl",
                "load(\":in.bzl\", _f = \"f\", _g = \"g\")\nf = _f\ngg = _g\n",
            ),
            (
                "c.bzl",
                "load(\":mid.bzl\", \"f\", \"gg\")\ndef c():\n    f()\n    gg()\n",
            ),
            // Two files that bind each other's names settle nothing.
            ("x.bzl", "load(\":y.bzl\", \"b\")\na = b\ndef x(): a()\n"),
            ("y.bzl", "load(\":x.bzl\", \"a\")\nb = a\n"),
        ]),
        ["c -> _f high in.bzl:1", "c -> g high in.bzl:2"]
    );
}

/// `paths.join` is the function `struct(join = _join)` puts there, from any
/// file, through a nested struct and a function's result; never a function
/// that only shares the member's name.
#[test]
fn members_of_a_struct_are_its_functions() {
    let files = [
        (
            "lib.bzl",
            "def _join(a): pass\n\
             def _add(s): pass\n\
             def _make(): return struct(insert = _add)\n\
             paths = struct(join = _join, deep = struct(j = _join), n = 1)\n\
             sets = struct(make = _make)\n",
        ),
        (
            "c.bzl",
            "load(\":lib.bzl\", \"paths\", \"sets\")\n\
             def join(): pass\n\
             def n(): pass\n\
             def a():\n    paths.join(1)\n    paths.n()\n\
             def b():\n    paths.deep.j(1)\n\
             def c():\n    s = sets.make()\n    s.insert(1)\n",
        ),
        ("BUILD", "load(\":lib.bzl\", \"paths\")\npaths.join(1)\n"),
    ];
    assert_eq!(
        edges(&files),
        [
            "a -> _join high lib.bzl:1",
            "b -> _join high lib.bzl:1",
            "c -> _add high lib.bzl:2",
            "c -> _make high lib.bzl:3",
        ]
    );
}

/// On a value of unknown type a member is matched to what the tree's
/// structs hold under the name; the build tool's own objects and the
/// methods of built-in values are never the tree's functions.
#[test]
fn members_of_unknown_values() {
    let files = [
        (
            "a.bzl",
            "def _run(): pass\ndef _get(): pass\n\
             def info(): return ToolInfo(run = _run, get = _get)\n",
        ),
        (
            "c.bzl",
            "def cc_library(): pass\ndef append(): pass\ndef file(): pass\n\
             def a(ctx):\n    ctx.toolchains[\"x\"].tool.run()\n\
             def b(ctx, t):\n    ctx.run()\n    ctx.actions.run()\n    t.get()\n\
             def c(t):\n    native.cc_library()\n    [].append(1)\n    t.append(1)\n    t.file()\n",
        ),
    ];
    assert_eq!(edges(&files), ["a -> _run medium a.bzl:1"]);
    assert!(run_with(&files, &["--fanout-cap", "0"]).0.is_empty());
}

/// Functions kept in dicts and lists, in the order each is called: by key,
/// in a loop, through `.get`, by an entry written later, through a local.
#[test]
fn functions_held_in_tables() {
    assert_eq!(
        edges(&[(
            "c.bzl",
            "def a(): pass\n\
             def b(): pass\n\
             H = {\"a\": a, \"b\": b}\n\
             W = {}\n\
             W[\"b\"] = b\n\
             def by_key(k):\n    H[\"a\"]()\n\
             def any_key(k):\n    H[k]()\n\
             def looped():\n    for name, f in H.items():\n        f()\n\
             def got(k):\n    f = H.get(k)\n    f()\n\
             def written(k):\n    W[k]()\n\
             def local():\n    f = a\n    f()\n\
             def either(k):\n    f = a if k else b\n    f()\n\
             def absent():\n    H[\"zz\"]()\n",
        )]),
        [
            "any_key -> a medium c.bzl:1",
            "any_key -> b medium c.bzl:2",
            "by_key -> a medium c.bzl:1",
            "either -> a medium c.bzl:1",
            "either -> b medium c.bzl:2",
            "got -> a medium c.bzl:1",
            "got -> b medium c.bzl:2",
            "local -> a high c.bzl:1",
            "looped -> a medium c.bzl:1",
            "looped -> b medium c.bzl:2",
            "written -> b medium c.bzl:2",
        ]
    );
}

/// `Info(…)` runs the function `provider(init = …)` names; a struct's
/// `lambda` that hands its call on leads to the function it calls.
#[test]
fn provider_constructors_and_forwarding_lambdas() {
    assert_eq!(
        edges(&[
            (
                "p.bzl",
                "def _init(a): return {\"a\": a}\n\
                 def _glob(self, i): pass\n\
                 Info, _new = provider(init = _init)\n\
                 ns = struct(glob = lambda i: _glob(1, i), bad = lambda _glob: _glob(1))\n",
            ),
            (
                "c.bzl",
                "load(\":p.bzl\", \"Info\", \"ns\")\n\
                 def a(): return Info(a = 1)\n\
                 def b():\n    ns.glob(1)\n    ns.bad(1)\n",
            ),
        ]),
        ["a -> _init high p.bzl:1", "b -> _glob medium p.bzl:2"]
    );
}

/// Kurtosis: a member of an `import_module` file is that file's function.
#[test]
fn members_of_an_imported_module() {
    let launch = "def launch(plan): pass\n";
    assert_eq!(
        edges(&[
            (
                "main.star",
                "x = import_module(\"./src/x.star\")\n\
                 y = import_module(\"/src/y.star\")\n\
                 def run(plan):\n    x.launch(plan)\n\
                 def go(plan):\n    y.launch(plan)\n    y.gone()\n",
            ),
            ("src/x.star", launch),
            ("src/y.star", launch),
        ]),
        [
            "go -> launch high src/y.star:1",
            "run -> launch high src/x.star:1",
        ]
    );
}

/// A value names the function its file means by it, in another file too:
/// `_impl` of a file nothing loads stays dead.
#[test]
fn values_name_the_loaded_function() {
    let files = [
        (
            "a.bzl",
            "def run(): pass\ndef other(): pass\nns = struct(other = other)\n",
        ),
        ("b.bzl", "def run(): pass\ndef other(): pass\n"),
        (
            "c.bzl",
            "load(\":a.bzl\", \"ns\", go = \"run\")\n\
             def c():\n    use(go)\n    use(x = ns.other)\n",
        ),
    ];
    assert_eq!(
        run_with(&files, &["--reference-edges"]).0,
        ["c -> other medium a.bzl:2", "c -> run medium a.bzl:1"]
    );
}
