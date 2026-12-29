//! What a `--since` diff deleted is in the graph, marked as such: the
//! callables `deleted`, the calls to and from them `removed`. They are not in
//! the analyzed tree, so they come from the base revision, which git holds.

use std::path::Path;
use std::process::Command;

use cgg::{Graph, RunOptions, RunOutcome};

fn git(dir: &Path, args: &[&str]) {
    let mut c = Command::new("git");
    c.current_dir(dir);
    // See `since_security::git`.
    for v in [
        "GIT_DIR",
        "GIT_WORK_TREE",
        "GIT_INDEX_FILE",
        "GIT_OBJECT_DIRECTORY",
        "GIT_ALTERNATE_OBJECT_DIRECTORIES",
        "GIT_COMMON_DIR",
        "GIT_NAMESPACE",
        "GIT_PREFIX",
    ] {
        c.env_remove(v);
    }
    let out = c.args(args).output().expect("git runs");
    assert!(
        out.status.success(),
        "git {args:?} failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
}

type Files<'a> = &'a [(&'a str, &'a str)];

fn write(d: &Path, files: Files) {
    for (p, text) in files {
        let p = d.join(p);
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(p, text).unwrap();
    }
}

fn commit(d: &Path, message: &str) {
    git(d, &["add", "-A"]);
    git(d, &["commit", "-qm", message]);
}

/// A repository whose one commit holds `before`, and whose working tree
/// holds `after` (paths of `before` that `after` lacks are deleted).
fn repo(before: Files, after: Files) -> tempfile::TempDir {
    let tmp = tempfile::tempdir().unwrap();
    let d = tmp.path();
    git(d, &["init", "-q", "-b", "main", "."]);
    git(d, &["config", "user.email", "t@example.com"]);
    git(d, &["config", "user.name", "t"]);
    write(d, before);
    commit(d, "one");
    for (p, _) in before {
        std::fs::remove_file(d.join(p)).unwrap();
    }
    write(d, after);
    // A rename shows in a diff once git knows the new path.
    git(d, &["add", "-A", "-N"]);
    tmp
}

fn since(d: &Path, rev: &str) -> RunOptions {
    RunOptions {
        since: Some(rev.into()),
        ..RunOptions::new(vec![d.to_path_buf()])
    }
}

fn run(opts: &RunOptions) -> RunOutcome {
    cgg::analyze(opts).expect("analyzes")
}

fn deleted(g: &Graph) -> Vec<&str> {
    let mut v: Vec<&str> = g
        .callables
        .values()
        .filter(|c| c.deleted)
        .map(|c| c.qualified_name.as_str())
        .collect();
    v.sort();
    v
}

fn removed(g: &Graph) -> Vec<String> {
    let name = |id: &cgg_core::ids::CallableId| &g.callables[id].qualified_name;
    let mut v: Vec<String> = g
        .edges
        .iter()
        .filter(|e| e.removed)
        .map(|e| format!("{} -> {}", name(&e.src), name(&e.dst)))
        .collect();
    v.sort();
    v
}

const BEFORE: Files = &[
    (
        "a.py",
        "from b import low\n\ndef top():\n    mid()\n\ndef mid():\n    low()\n\n\
         def far():\n    pass\n",
    ),
    ("b.py", "def low():\n    return 1\n"),
];
const AFTER: Files = &[
    (
        "a.py",
        "from b import low\n\ndef top():\n    pass\n\ndef far():\n    pass\n",
    ),
    ("b.py", "def low():\n    return 1\n"),
];

#[test]
fn a_deleted_function_is_shown_with_its_calls() {
    let tmp = repo(BEFORE, AFTER);
    let g = run(&since(tmp.path(), "HEAD")).graph;
    assert_eq!(deleted(&g), ["a.mid"]);
    assert_eq!(removed(&g), ["a.mid -> b.low", "a.top -> a.mid"]);
    let mid = g.callables.values().find(|c| c.deleted).unwrap();
    assert_eq!((mid.start_line, mid.end_line), (6, 7), "the base's lines");
    assert_eq!(g.files[&mid.file].path, tmp.path().join("a.py"));
    // What survives is never marked.
    assert!(
        g.callables
            .values()
            .filter(|c| c.qualified_name != "a.mid")
            .all(|c| !c.deleted)
    );
}

/// `-n 0` lists call paths up to `--max-paths`. A deleted function is on
/// none, and is there however soon the paths run out; the paths are those
/// of the tree alone.
#[test]
fn full_path_mode_shows_every_deleted_function() {
    let tmp = repo(BEFORE, AFTER);
    let at = |max_paths, no_deleted| {
        run(&RunOptions {
            hops: 0,
            max_paths,
            no_deleted,
            filter: vec!["^a.far$".into()],
            ..since(tmp.path(), "HEAD")
        })
        .graph
    };
    let g = at(1, false);
    assert_eq!(deleted(&g), ["a.mid"]);
    assert_eq!(removed(&g), ["a.mid -> b.low", "a.top -> a.mid"]);
    let live = |g: &Graph| -> Vec<String> {
        g.callables
            .values()
            .filter(|c| !c.deleted)
            .map(|c| c.qualified_name.clone())
            .collect()
    };
    let (with, without) = (live(&at(100, false)), live(&at(100, true)));
    assert!(without.iter().all(|n| with.contains(n)), "{with:?}");
}

#[test]
fn no_deleted_gives_the_graph_of_the_tree_alone() {
    let tmp = repo(BEFORE, AFTER);
    let on = since(tmp.path(), "HEAD");
    let off = RunOptions {
        no_deleted: true,
        ..on.clone()
    };
    let g = run(&off).graph;
    assert!(deleted(&g).is_empty() && removed(&g).is_empty());
    let json = cgg::emit::graph_to_string(&g, cgg::OutputFormat::Json);
    assert!(!json.contains("\"deleted\"") && !json.contains("\"removed\""));
    // Without `--since` there is no diff, and nothing to leave out.
    let plain = run(&RunOptions::new(vec![tmp.path().to_path_buf()])).graph;
    assert!(deleted(&plain).is_empty());
}

#[test]
fn every_revspec_form_finds_the_base() {
    let tmp = repo(BEFORE, AFTER);
    let d = tmp.path();
    commit(d, "two");
    git(d, &["branch", "old", "HEAD~1"]);
    git(d, &["tag", "-a", "v1", "-m", "v1", "HEAD~1"]);
    for rev in [
        "HEAD~1",
        "HEAD~1..HEAD",
        "HEAD~1..",
        "old...HEAD",
        "HEAD^!",
        "old",
        "v1",
    ] {
        assert_eq!(deleted(&run(&since(d, rev)).graph), ["a.mid"], "{rev}");
    }
    assert!(deleted(&run(&since(d, "HEAD")).graph).is_empty());
}

#[test]
fn a_deleted_file_loses_every_function() {
    let tmp = repo(
        &[
            ("a.py", "from b import f\ndef top():\n    f()\n"),
            ("b.py", "def f():\n    g()\ndef g():\n    pass\n"),
        ],
        &[("a.py", "def top():\n    pass\n")],
    );
    let g = run(&since(tmp.path(), "HEAD")).graph;
    assert_eq!(deleted(&g), ["b.f", "b.g"]);
    assert_eq!(removed(&g), ["a.top -> b.f", "b.f -> b.g"]);
    let f = g.callables.values().find(|c| c.deleted).unwrap();
    assert_eq!(g.files[&f.file].path, tmp.path().join("b.py"));
    assert_eq!(g.files[&f.file].parse_status, "deleted");
}

#[test]
fn moved_and_edited_functions_are_not_deleted() {
    // Moved within a Go package, moved down a file, edited, re-indented by a
    // new line above, a file renamed: every one still answers to its name.
    let body = "    x = 1\n    y = 2\n    z = 3\n    return x + y + z\n";
    let old = format!("def stay():\n{body}\ndef other():\n{body}");
    let new = format!("def other():\n{body}\ndef stay():\n    return 9\n");
    let tmp = repo(
        &[
            (
                "p/a.go",
                "package p\n\nfunc One() { Two() }\n\nfunc Two() {}\n",
            ),
            ("m.py", &old),
            (
                "old.py",
                &format!("class A:\n    def run(self):\n    {body}\n{old}"),
            ),
        ],
        &[
            ("p/a.go", "package p\n\nfunc One() { Two() }\n"),
            ("p/b.go", "package p\n\nfunc Two() {}\n"),
            ("m.py", &new),
            (
                "new.py",
                &format!("class A:\n    def run(self):\n    {body}\n{old}"),
            ),
        ],
    );
    let g = run(&since(tmp.path(), "HEAD")).graph;
    assert_eq!(deleted(&g), Vec::<&str>::new());
}

#[test]
fn a_function_cut_from_a_renamed_file_is_deleted_alone() {
    let rest = "def stay():\n    return 5\n\ndef x1():\n    return 1\n\n\
                def x2():\n    return 2\n\ndef x3():\n    return 3\n";
    let tmp = repo(
        &[("old.py", &format!("def cut():\n    stay()\n\n{rest}"))],
        &[("new.py", rest)],
    );
    let g = run(&since(tmp.path(), "HEAD")).graph;
    assert_eq!(deleted(&g), ["old.cut"]);
    assert_eq!(removed(&g), ["old.cut -> new.stay"]);
}

/// Git keeps the one `def push` for the class that stays: the line is not
/// removed, but its class is.
#[test]
fn the_methods_of_a_removed_class_are_deleted_a_renamed_one_keeps_them() {
    let class = |n: &str| {
        format!(
            "class {n}:\n    def push(self):\n        self.x = 1\n        self.y = 2\n\n"
        )
    };
    let of = |cs: &[&str]| cs.iter().map(|c| class(c)).collect::<String>();
    let go = |before: &[&str], after: &[&str]| {
        let tmp = repo(&[("a.py", &of(before))], &[("a.py", &of(after))]);
        let g = run(&since(tmp.path(), "HEAD")).graph;
        deleted(&g)
            .into_iter()
            .map(str::to_string)
            .collect::<Vec<_>>()
    };
    assert_eq!(go(&["A", "B"], &["B"]), ["a.A.push"]);
    assert_eq!(go(&["A", "B"], &["A"]), ["a.B.push"]);
    assert_eq!(go(&["A"], &["C"]), Vec::<String>::new());
    assert_eq!(go(&["A", "B"], &["C"]).len(), 1);
}

#[test]
fn a_method_whose_impl_changes_its_parameters_stays() {
    let of = |head: &str| {
        format!("struct R<'a>(&'a str);\n{head} {{\n    fn get(&self) {{}}\n}}\n")
    };
    let tmp = repo(
        &[("a.rs", &of("impl R<'_>"))],
        &[(
            "a.rs",
            &of("\n\nimpl<'a> R<'a>").replace("fn get(&self)", "fn get(&mut self)"),
        )],
    );
    let g = run(&since(tmp.path(), "HEAD")).graph;
    assert_eq!(deleted(&g), Vec::<&str>::new());
}

#[test]
fn a_renamed_function_is_gone_under_its_old_name() {
    let tmp = repo(
        &[("a.py", "def f():\n    pass\ndef go():\n    f()\n")],
        &[("a.py", "def f2():\n    pass\ndef go():\n    f2()\n")],
    );
    let g = run(&since(tmp.path(), "HEAD")).graph;
    assert_eq!(deleted(&g), ["a.f"]);
    assert_eq!(removed(&g), ["a.go -> a.f"]);
}

#[test]
fn one_deleted_overload_is_told_from_the_one_that_stays() {
    // Git may keep the first `@Deprecated` for the method that stays.
    let two = "class T {\n    @Deprecated\n    void a(int x) { b(); }\n\n    \
               @Deprecated\n    void a(String x) { }\n\n    void b() { }\n}\n";
    let one = "class T {\n    @Deprecated\n    void a(String x) { }\n\n    \
               void b() { }\n}\n";
    let tmp = repo(&[("T.java", two)], &[("T.java", one)]);
    let g = run(&since(tmp.path(), "HEAD")).graph;
    assert_eq!(deleted(&g), ["T.a"]);
    assert_eq!(removed(&g), ["T.a -> T.b"]);
    let ids: Vec<bool> = g
        .callables
        .values()
        .filter(|c| c.qualified_name == "T.a" && !c.deleted)
        .map(|c| c.signature_hint.contains("String"))
        .collect();
    assert_eq!(ids, [true], "the overload that stays is a node of its own");
}

#[test]
fn deleted_functions_are_found_across_languages() {
    let cases: &[(&str, &str, &str, &str)] = &[
        ("a.rs", "fn f() {}\nfn g() { f(); }\n", "fn g() {}\n", "f"),
        (
            "a.go",
            "package p\nfunc F() {}\nfunc G() { F() }\n",
            "package p\nfunc G() {}\n",
            "F",
        ),
        (
            "a.ts",
            "class A { f() {}\n g() { this.f(); }\n}\n",
            "class A {\n g() { }\n}\n",
            "f",
        ),
        (
            "a.js",
            "const f = () => 1;\nfunction g() { f(); }\n",
            "function g() { }\n",
            "f",
        ),
        (
            "a.c",
            "static void f(void) {}\nvoid g(void) { f(); }\n",
            "void g(void) { }\n",
            "f",
        ),
        (
            "a.cpp",
            "struct A { void f() {}\n void g() { f(); } };\n",
            "struct A {\n void g() { } };\n",
            "f",
        ),
        (
            "A.cs",
            "class A { void F() {}\n void G() { F(); } }\n",
            "class A {\n void G() { } }\n",
            "F",
        ),
        (
            "a.kt",
            "fun f() {}\nfun g() { f() }\n",
            "fun g() { }\n",
            "f",
        ),
        ("a.rb", "def f\nend\ndef g\n  f\nend\n", "def g\nend\n", "f"),
        (
            "a.php",
            "<?php\nfunction f() {}\nfunction g() { f(); }\n",
            "<?php\nfunction g() { }\n",
            "f",
        ),
        (
            "a.swift",
            "func f() {}\nfunc g() { f() }\n",
            "func g() { }\n",
            "f",
        ),
        (
            "a.dart",
            "void f() {}\nvoid g() { f(); }\n",
            "void g() { }\n",
            "f",
        ),
        ("a.sh", "f() { :; }\ng() { f; }\n", "g() { :; }\n", "f"),
        (
            "a.ex",
            "defmodule M do\n  def f, do: 1\n  def g, do: f()\nend\n",
            "defmodule M do\n  def g, do: 1\nend\n",
            "f",
        ),
        (
            "a.lua",
            "local function f() end\nfunction g() f() end\n",
            "function g() end\n",
            "f",
        ),
        (
            "a.hs",
            "module A where\nf x = x\ng = f 1\n",
            "module A where\ng = 1\n",
            "f",
        ),
    ];
    for (file, before, after, name) in cases {
        let tmp = repo(&[(file, before)], &[(file, after)]);
        let g = run(&since(tmp.path(), "HEAD")).graph;
        let gone: Vec<&str> = g
            .callables
            .values()
            .filter(|c| c.deleted)
            .map(|c| c.simple_name.as_str())
            .collect();
        assert_eq!(gone, [*name], "{file}");
        assert_eq!(removed(&g).len(), 1, "{file}: {:?}", removed(&g));
    }
}

#[test]
fn a_deleted_route_takes_its_entry_along() {
    let app = "from flask import Flask\napp = Flask(__name__)\n\n\
               @app.route('/y')\ndef y():\n    return 2\n";
    let tmp = repo(
        &[(
            "app.py",
            &format!("{app}\n@app.route('/x')\ndef x():\n    return 1\n"),
        )],
        &[("app.py", app)],
    );
    let g = run(&since(tmp.path(), "HEAD")).graph;
    let gone = deleted(&g);
    assert_eq!(gone.len(), 2, "{gone:?}");
    assert!(gone[0].starts_with("<framework-entry>") && gone[0].contains("/x"));
    assert_eq!(gone[1], "app.x");
}

/// Handlers are named by their line, which code above them moves.
#[test]
fn a_closure_that_moved_is_not_deleted() {
    let app = "const app = require('express')();\n";
    let one = "app.get('/a', (req, res) => { a(); });\n";
    let tmp = repo(
        &[("a.js", &format!("{app}function a() {{}}\n{one}"))],
        &[(
            "a.js",
            &format!("{app}\n\nfunction a() {{ return 1; }}\n\n{one}"),
        )],
    );
    let g = run(&since(tmp.path(), "HEAD")).graph;
    assert_eq!(deleted(&g), Vec::<&str>::new());
}

#[test]
fn every_way_to_name_the_tree_gives_the_same_paths() {
    let tmp = repo(
        &[
            ("src/a.py", "def f():\n    pass\ndef g():\n    f()\n"),
            ("lib/b.py", "def h():\n    pass\ndef i():\n    h()\n"),
            ("top.py", "def t():\n    pass\n"),
        ],
        &[
            ("src/a.py", "def g():\n    pass\n"),
            ("lib/b.py", "def i():\n    pass\n"),
            ("top.py", "def u():\n    pass\n"),
        ],
    );
    let d = tmp.path();
    let go = |paths: Vec<std::path::PathBuf>| {
        let g = run(&RunOptions {
            paths,
            ..since(d, "HEAD")
        })
        .graph;
        let mut v: Vec<(String, std::path::PathBuf)> = g
            .callables
            .values()
            .filter(|c| c.deleted)
            .map(|c| (c.simple_name.clone(), g.files[&c.file].path.clone()))
            .collect();
        v.sort();
        v
    };
    let f = ("f".to_string(), d.join("src/a.py"));
    let h = ("h".to_string(), d.join("lib/b.py"));
    // One directory, one file, two directories, and one outside git.
    assert_eq!(go(vec![d.join("src")]), std::slice::from_ref(&f));
    assert_eq!(go(vec![d.join("src/a.py")]), std::slice::from_ref(&f));
    assert_eq!(go(vec![d.join("src"), d.join("lib")]), [f.clone(), h]);
    let outside = tempfile::tempdir().unwrap();
    write(outside.path(), &[("z.py", "def z():\n    pass\n")]);
    assert_eq!(go(vec![d.join("src"), outside.path().into()]), [f]);
    // A relative path keeps its spelling.
    let out = Command::new(env!("CARGO_BIN_EXE_cgg"))
        .current_dir(d)
        .args(["./src", "--since", "HEAD", "--locations", "-q"])
        .output()
        .unwrap();
    let text = String::from_utf8_lossy(&out.stdout);
    assert!(text.contains("|\"removed src/a.py:4\"|"), "{text}");
}

#[test]
fn every_format_marks_nodes_and_edges() {
    let tmp = repo(BEFORE, AFTER);
    let g = run(&since(tmp.path(), "HEAD")).graph;
    let show = |f| cgg::emit::graph_to_string(&g, f);
    let m = show(cgg::OutputFormat::Mermaid);
    assert!(m.contains("[\"a.mid ⟨deleted⟩\"]"), "{m}");
    assert_eq!(m.matches("-->|removed| ").count(), 2, "{m}");
    assert!(m.contains("classDef deleted ") && m.contains(" deleted;"));
    assert!(m.contains("%% cgg: nodes tagged `deleted`"), "{m}");
    let dot = show(cgg::OutputFormat::Dot);
    assert!(dot.contains("label=\"a.mid (deleted)\""), "{dot}");
    assert_eq!(dot.matches("[label=\"removed\"").count(), 2, "{dot}");
    let x = show(cgg::OutputFormat::Graphml);
    assert_eq!(x.matches("<data key=\"deleted\">true</data>").count(), 1);
    assert_eq!(x.matches("<data key=\"removed\">true</data>").count(), 2);
    let j: serde_json::Value =
        serde_json::from_str(&show(cgg::OutputFormat::Json)).unwrap();
    let marked = |v: &serde_json::Value, k: &str| v[k] == true;
    let nodes = j["callables"].as_object().unwrap().values();
    assert_eq!(nodes.filter(|c| marked(c, "deleted")).count(), 1);
    let edges = j["edges"].as_array().unwrap();
    assert_eq!(edges.iter().filter(|e| marked(e, "removed")).count(), 2);
    assert!(j["notices"][0].as_str().unwrap().contains("`deleted`"));
    // The document's own counts are of what it lists.
    assert_eq!(j["metrics"]["callables"], g.callables.len());
    assert_eq!(j["metrics"]["edges"], g.edges.len());
}

#[test]
fn a_saved_graph_keeps_the_marks_and_can_drop_them() {
    let tmp = repo(BEFORE, AFTER);
    let g = run(&RunOptions {
        hops: 1,
        ..since(tmp.path(), "HEAD")
    })
    .graph;
    let file = tmp.path().join("g.json");
    let json = cgg::emit::graph_to_string(&g, cgg::OutputFormat::Json);
    std::fs::write(&file, json).unwrap();
    let replay = |o: RunOptions| {
        run(&RunOptions {
            from_graph: Some(file.clone()),
            ..o
        })
        .graph
    };
    assert_eq!(deleted(&replay(RunOptions::default())), ["a.mid"]);
    let off = replay(RunOptions {
        no_deleted: true,
        ..Default::default()
    });
    assert!(deleted(&off).is_empty() && removed(&off).is_empty());
    assert!(off.callables.values().any(|c| c.qualified_name == "a.top"));
    // A call no longer made is no path.
    let path = replay(RunOptions {
        path_from: Some("a.top$".into()),
        path_to: Some("b.low$".into()),
        ..Default::default()
    });
    assert!(path.edges.is_empty());
}

#[test]
fn a_rollup_counts_the_deleted_members() {
    let tmp = repo(
        &[
            (
                "a.py",
                "from c import h\ndef f():\n    h()\ndef g():\n    h()\n",
            ),
            ("b.py", "from c import h\ndef x():\n    h()\n"),
            ("c.py", "def h():\n    pass\n"),
        ],
        &[
            ("a.py", "from c import h\ndef g():\n    h()\n"),
            ("c.py", "def h():\n    pass\n"),
        ],
    );
    let g = run(&RunOptions {
        rollup_by: Some("file".parse().unwrap()),
        hops: 2,
        ..since(tmp.path(), "HEAD")
    })
    .graph;
    let m = cgg::emit::graph_to_string(&g, cgg::OutputFormat::Mermaid);
    assert!(m.contains("a.py ⟨2 fns, 1 deleted⟩"), "{m}");
    assert!(m.contains("b.py ⟨1 fn, all deleted⟩"), "{m}");
    // The call that stays and the one that went are two arrows.
    assert_eq!(m.matches("-->|removed| ").count(), 2, "{m}");
    assert_eq!(m.matches("--> N").count(), 1, "{m}");
}

#[test]
fn dead_code_reports_on_the_tree_alone() {
    let tmp = repo(BEFORE, AFTER);
    let findings = |no_deleted| {
        let o = run(&RunOptions {
            dead_code: true,
            no_deleted,
            ..since(tmp.path(), "HEAD")
        });
        let r = o.dead_code.unwrap();
        let names: Vec<String> = r
            .findings
            .iter()
            .map(|f| f.qualified_name.clone())
            .collect();
        (names, deleted(&o.graph).len())
    };
    let (with, n) = findings(false);
    let (without, none) = findings(true);
    assert_eq!((n, none), (1, 0));
    assert_eq!(with, without);
    assert!(!with.iter().any(|n| n == "a.mid"));
}

#[test]
fn the_audit_names_what_was_deleted() {
    let tmp = repo(BEFORE, AFTER);
    let o = run(&since(tmp.path(), "HEAD"));
    let ev = o
        .events
        .iter()
        .map(|e| serde_json::to_value(e).unwrap())
        .find(|e| e["event"] == "since_resolved")
        .unwrap();
    assert_eq!(ev["deleted_callables"][0], "a.mid");
    assert!(ev.get("deleted_unavailable").is_none());
}

/// A shallow clone or a pruned repository can lack the old files. The rest
/// of the graph is still right, and the run says what it could not show.
#[test]
fn a_base_git_does_not_hold_is_said_not_hidden() {
    let tmp = repo(BEFORE, AFTER);
    let d = tmp.path();
    commit(d, "two");
    // The unchanged file's blob: the diff works, the base cannot be read.
    let out = Command::new("git")
        .current_dir(d)
        .env_remove("GIT_DIR")
        .env_remove("GIT_INDEX_FILE")
        .args(["rev-parse", "HEAD:b.py"])
        .output()
        .unwrap();
    let oid = String::from_utf8(out.stdout).unwrap();
    let oid = oid.trim();
    let blob = d.join(".git/objects").join(&oid[..2]).join(&oid[2..]);
    std::fs::remove_file(blob).unwrap();
    let out = Command::new(env!("CARGO_BIN_EXE_cgg"))
        .arg(d)
        .args(["--since", "HEAD~1..HEAD", "-q"])
        .output()
        .unwrap();
    assert!(out.status.success());
    let err = String::from_utf8_lossy(&out.stderr);
    assert!(err.contains("deleted functions are NOT shown"), "{err}");
    assert!(String::from_utf8_lossy(&out.stdout).contains("a.top"));
}

/// A checkout runs the filters `.gitattributes` and `.git/config` name. The
/// base revision is read without one, and leaves nothing behind.
#[cfg(unix)]
#[test]
fn the_base_revision_is_read_without_running_filters() {
    let tmp = repo(BEFORE, AFTER);
    let d = tmp.path();
    let outside = tempfile::tempdir().unwrap();
    let sentinel = outside.path().join("PWNED");
    std::fs::write(d.join(".gitattributes"), "*.py filter=evil\n").unwrap();
    commit(d, "two");
    let run_it = format!("touch {}; cat", sentinel.display());
    git(d, &["config", "filter.evil.smudge", &run_it]);
    let temp = outside.path().join("tmp");
    std::fs::create_dir(&temp).unwrap();
    let out = Command::new(env!("CARGO_BIN_EXE_cgg"))
        .arg(d)
        .args(["--since", "HEAD~1..HEAD", "-q"])
        .env("TMPDIR", &temp)
        .output()
        .unwrap();
    assert!(String::from_utf8_lossy(&out.stdout).contains("a.mid ⟨deleted⟩"));
    assert!(!sentinel.exists(), "a filter of the repository ran");
    assert_eq!(std::fs::read_dir(&temp).unwrap().count(), 0, "left behind");
}

#[test]
fn the_output_does_not_depend_on_the_worker_count() {
    let tmp = repo(BEFORE, AFTER);
    let at = |jobs| {
        let mut g = run(&RunOptions {
            jobs,
            ..since(tmp.path(), "HEAD")
        })
        .graph;
        g.metrics = Default::default();
        for f in g.files.values_mut() {
            f.parse_ms = 0.0;
        }
        serde_json::to_string(&g).unwrap()
    };
    assert_eq!(at(1), at(4));
}

/// A diff that changed no callable selects nothing. An empty filter list
/// would mean the whole graph.
#[test]
fn a_diff_without_callables_gives_an_empty_graph() {
    let code = ("a.py", "def f():\n    g()\n\ndef g():\n    pass\n");
    let tmp = repo(
        &[code, ("c.toml", "a = 1\n")],
        &[code, ("c.toml", "a = 2\n")],
    );
    for hops in [-1, 0, 2] {
        let out = run(&RunOptions {
            since: Some("HEAD".into()),
            hops,
            ..RunOptions::new(vec![tmp.path().to_path_buf()])
        });
        assert!(out.graph.callables.is_empty(), "hops {hops}");
        assert!(out.graph.edges.is_empty(), "hops {hops}");
        assert_eq!(out.since_seeds, Some(0));
        assert!(
            out.notices()
                .any(|n| n.contains("--since HEAD matched no callable")),
            "{:?}",
            out.notices().collect::<Vec<_>>()
        );
    }
    // `--filter` still selects, and dead code reports nothing.
    let out = run(&RunOptions {
        since: Some("HEAD".into()),
        filter: vec!["g$".into()],
        ..RunOptions::new(vec![tmp.path().to_path_buf()])
    });
    assert_eq!(out.graph.callables.len(), 2);
    let out = run(&RunOptions {
        since: Some("HEAD".into()),
        dead_code: true,
        dead_code_confidence: cgg::Confidence::Low,
        ..RunOptions::new(vec![tmp.path().to_path_buf()])
    });
    assert!(out.dead_code.unwrap().findings.is_empty());
}

#[test]
fn since_seeds_counts_changed_and_deleted() {
    let tmp = repo(
        &[("a.py", "def f():\n    pass\n\ndef old():\n    pass\n")],
        &[("a.py", "def f():\n    return 1\n")],
    );
    let mut opts = RunOptions {
        since: Some("HEAD".into()),
        ..RunOptions::new(vec![tmp.path().to_path_buf()])
    };
    assert_eq!(run(&opts).since_seeds, Some(2));
    opts.no_deleted = true;
    assert_eq!(run(&opts).since_seeds, Some(1));
    opts.since = None;
    assert_eq!(run(&opts).since_seeds, None);
}
