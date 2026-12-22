//! The graph must not depend on how the analysis root is spelled.
//!
//! The walker composes file paths from the root as typed, while every
//! consumer that joins a relative import onto a file's directory folds
//! `.` and `..` lexically. With the root given as `./fx` a file was
//! `./fx/a/sub.ts` but its `./base` import resolved to `fx/a/base`, so the
//! two never matched and the resolver fell back to every same-named
//! definition: `cgg ./fx` and `cgg fx` gave different graphs.
//!
//! Each fixture below has two same-named definitions in sibling
//! directories and a file reaching one of them by relative path, so a
//! missed import shows up as an extra edge.

use std::path::Path;
use std::process::Command;

fn write(root: &Path, rel: &str, body: &str) {
    let p = root.join(rel);
    std::fs::create_dir_all(p.parent().unwrap()).unwrap();
    std::fs::write(p, body).unwrap();
}

fn fixture(fx: &Path) {
    // TypeScript: relative-import inheritance.
    let ts_base = "export class Base {\n  run(): void {}\n}\n";
    write(fx, "ts/a/base.ts", ts_base);
    write(fx, "ts/b/base.ts", ts_base);
    write(
        fx,
        "ts/a/sub.ts",
        "import { Base } from \"./base\";\nexport class Sub extends Base {\n  run(): void { console.log(1); }\n}\n",
    );
    // Python: relative from-import inheritance.
    let py_base = "class Base:\n    def run(self):\n        pass\n";
    write(fx, "py/__init__.py", "");
    write(fx, "py/a/__init__.py", "");
    write(fx, "py/b/__init__.py", "");
    write(fx, "py/a/base.py", py_base);
    write(fx, "py/b/base.py", py_base);
    write(
        fx,
        "py/a/sub.py",
        "from .base import Base\n\n\nclass Sub(Base):\n    def run(self):\n        print(1)\n",
    );
    // Solidity: relative import inheritance.
    let sol_base = "pragma solidity ^0.8.0;\ncontract Base {\n    function run() public virtual {}\n}\n";
    write(fx, "sol/a/Base.sol", sol_base);
    write(fx, "sol/b/Base.sol", sol_base);
    write(
        fx,
        "sol/a/Sub.sol",
        "pragma solidity ^0.8.0;\nimport \"./Base.sol\";\ncontract Sub is Base {\n    function run() public override {}\n}\n",
    );
    // Include-style: C `#include`, Ruby `require_relative`.
    let c_util = "static int helper(void) { return 1; }\n";
    write(fx, "c/a/util.h", c_util);
    write(fx, "c/b/util.h", c_util);
    write(
        fx,
        "c/a/main.c",
        "#include \"util.h\"\nint main(void) { return helper(); }\n",
    );
    let rb_util = "def helper\n  1\nend\n";
    write(fx, "rb/a/util.rb", rb_util);
    write(fx, "rb/b/util.rb", rb_util);
    write(
        fx,
        "rb/a/main.rb",
        "require_relative \"./util\"\n\ndef main\n  helper\nend\n",
    );
}

/// Drop what varies run to run (timings, RSS).
fn scrub(v: &mut serde_json::Value) {
    match v {
        serde_json::Value::Object(m) => {
            m.retain(|k, _| {
                !k.ends_with("_ms") && k != "phases" && k != "peak_rss_bytes"
            });
            for x in m.values_mut() {
                scrub(x);
            }
        }
        serde_json::Value::Array(a) => a.iter_mut().for_each(scrub),
        _ => {}
    }
}

/// Run the CLI from `cwd` on `root`; return the JSON graph with every file
/// path stripped of `prefix`, asserting each carried it — so the paths
/// themselves are checked to be clean, not only the edges.
fn graph(cwd: &Path, root: &str, prefix: &str) -> serde_json::Value {
    let out = Command::new(env!("CARGO_BIN_EXE_cgg"))
        .current_dir(cwd)
        .args([root, "-t", "json", "--dynamic-dispatch", "--quiet"])
        .output()
        .expect("cgg runs");
    assert!(out.status.success(), "cgg {root}: {out:?}");
    let mut g: serde_json::Value =
        serde_json::from_slice(&out.stdout).expect("json graph");
    scrub(&mut g);
    for f in g["files"].as_object_mut().unwrap().values_mut() {
        let p = f["path"].as_str().unwrap().to_string();
        if p.starts_with('<') {
            // Synthetic files (`<framework-entry>`) carry no root.
            continue;
        }
        let rest = p.strip_prefix(prefix).unwrap_or_else(|| {
            panic!("root {root:?}: path {p:?} lacks prefix {prefix:?}")
        });
        f["path"] = serde_json::Value::String(rest.to_string());
    }
    g
}

#[test]
fn every_spelling_of_the_root_gives_the_same_graph() {
    let td = tempfile::tempdir().unwrap();
    let base = td.path();
    let fx = base.join("fx");
    fixture(&fx);
    std::fs::create_dir_all(base.join("other")).unwrap();
    let abs = cgg_walk::portable_path(&base.canonicalize().unwrap())
        .to_string_lossy()
        .into_owned();

    let reference = graph(base, "fx", "fx/");
    let edges = reference["edges"].as_array().unwrap().len();
    assert!(edges > 0, "fixture produced no edges");

    let abs_fx = format!("{abs}/fx");
    let abs_dot = format!("{abs}/./fx/");
    let abs_up = format!("{abs}/other/../fx");
    let abs_prefix = format!("{abs}/fx/");
    for (cwd, root, prefix) in [
        (base.to_path_buf(), "./fx", "fx/"),
        (base.to_path_buf(), "fx/", "fx/"),
        (base.to_path_buf(), "./fx/", "fx/"),
        (base.to_path_buf(), "fx/.", "fx/"),
        (fx.clone(), ".", ""),
        (base.join("other"), "../fx", "../fx/"),
        (base.join("other"), "../other/../fx", "../fx/"),
        (base.to_path_buf(), abs_fx.as_str(), abs_prefix.as_str()),
        (base.to_path_buf(), abs_dot.as_str(), abs_prefix.as_str()),
        (base.to_path_buf(), abs_up.as_str(), abs_prefix.as_str()),
    ] {
        let got = graph(&cwd, root, prefix);
        assert_eq!(
            got, reference,
            "root {root:?} (from {cwd:?}) gave a different graph than `fx`"
        );
    }
}

/// The non-vacuity half: each relative import picks one of two copies, so
/// a regression that loses the import adds an edge to the other copy.
#[test]
fn relative_imports_pick_one_copy() {
    let td = tempfile::tempdir().unwrap();
    let fx = td.path().join("fx");
    fixture(&fx);
    let g = graph(td.path(), "./fx", "fx/");
    let files = g["files"].as_object().unwrap();
    let callables = g["callables"].as_object().unwrap();
    let file_of = |id: &str| -> String {
        let f = callables[id]["file"].as_str().unwrap();
        files[f]["path"].as_str().unwrap().to_string()
    };
    let mut into_b: Vec<String> = Vec::new();
    for e in g["edges"].as_array().unwrap() {
        // Entry edges (public Solidity functions, …) reach every copy.
        let src = e["src"].as_str().unwrap();
        if !callables.contains_key(src) || file_of(src).starts_with('<') {
            continue;
        }
        for end in ["src", "dst"] {
            let id = e[end].as_str().unwrap();
            if callables.contains_key(id) && file_of(id).contains("/b/") {
                into_b.push(format!("{} -> {}", e["src"], e["dst"]));
            }
        }
    }
    assert!(
        into_b.is_empty(),
        "edges touching the unimported copies: {into_b:?}"
    );
}

/// Directories *above* the root must not matter either. Step 1c scopes a
/// bare call to the files whose path holds an import's fragment (`os` of
/// `import os`), and it read the whole path: under `~/repos/` every file
/// held `os`, so the same tree resolved differently by where it sat.
#[test]
fn the_directories_above_the_root_do_not_change_the_graph() {
    let td = tempfile::tempdir().unwrap();
    let mut graphs = Vec::new();
    for parent in ["plain", "repos"] {
        let fx = td.path().join(parent).join("fx");
        fixture(&fx);
        write(
            &fx,
            "py/a/caller.py",
            "import os\n\n\ndef go():\n    helper()\n",
        );
        write(&fx, "py/b/util.py", "def helper():\n    pass\n");
        write(&fx, "py/c/util.py", "def helper():\n    pass\n");
        let abs = cgg_walk::portable_path(&fx.canonicalize().unwrap())
            .to_string_lossy()
            .into_owned();
        graphs.push(graph(td.path(), &abs, &format!("{abs}/")));
    }
    assert_eq!(
        graphs[0], graphs[1],
        "a tree under `repos/` resolved differently from one under `plain/`"
    );
}

/// Every string in `v` with `prefix` removed wherever it occurs (paths in
/// the dead-code report sit inside `detail` text too).
fn strip_everywhere(v: &mut serde_json::Value, prefix: &str) {
    match v {
        serde_json::Value::String(s) if !prefix.is_empty() => {
            *s = s.replace(prefix, "");
        }
        serde_json::Value::Object(m) => {
            m.values_mut().for_each(|x| strip_everywhere(x, prefix))
        }
        serde_json::Value::Array(a) => {
            a.iter_mut().for_each(|x| strip_everywhere(x, prefix))
        }
        _ => {}
    }
}

/// The dead-code report's findings and roots, paths stripped of `prefix`.
fn dead_code(cwd: &Path, root: &str, prefix: &str) -> serde_json::Value {
    let out = Command::new(env!("CARGO_BIN_EXE_cgg"))
        .current_dir(cwd)
        .args([
            root,
            "--dead-code",
            "--no-graph",
            "--dead-code-format",
            "json",
            "--dead-code-confidence",
            "low",
            "--quiet",
        ])
        .output()
        .expect("cgg runs");
    assert!(out.status.success(), "cgg {root}: {out:?}");
    let d: serde_json::Value = serde_json::from_slice(&out.stdout).expect("json report");
    let mut v = serde_json::json!({ "findings": d["findings"], "roots": d["roots"] });
    strip_everywhere(&mut v, prefix);
    v
}

/// A tree that sits in a directory named like a test directory is not
/// test code. Test files were classified on the path as walked, so
/// `cgg test/proj` (or its absolute path) made every file of the tree
/// test code — `test_role: directory`, harness verbs (`describe`, `it`)
/// admitted as registrars in production files, every finding hidden from
/// the dead-code report — while `cd test/proj && cgg .` made none.
#[test]
fn a_test_directory_above_the_root_is_not_the_trees() {
    let td = tempfile::tempdir().unwrap();
    let base = td.path();
    let proj = base.join("test").join("proj");
    write(
        &proj,
        "app/service.py",
        "def used():\n    return helper()\n\n\ndef helper():\n    return 1\n\n\ndef unused():\n    return 2\n",
    );
    write(
        &proj,
        "tests/test_service.py",
        "from app.service import used\n\n\ndef test_used():\n    assert used() == 1\n",
    );
    // Harness verbs in a production file mint nothing.
    write(
        &proj,
        "app/widget.js",
        "export function setup() {}\ndescribe(\"x\", () => { it(\"y\", () => { setup(); }); });\n",
    );
    // A real test-support file of the tree keeps its role.
    write(
        &proj,
        "app/__mocks__/widget.js",
        "export function setup() {}\n",
    );
    let abs = cgg_walk::portable_path(&base.canonicalize().unwrap())
        .to_string_lossy()
        .into_owned();
    let abs_proj = format!("{abs}/test/proj");
    let abs_prefix = format!("{abs_proj}/");

    let reference = graph(&proj, ".", "");
    let roles: Vec<(String, serde_json::Value)> = reference["files"]
        .as_object()
        .unwrap()
        .values()
        .map(|f| {
            (
                f["path"].as_str().unwrap().to_string(),
                f["test_role"].clone(),
            )
        })
        .collect();
    for (path, role) in &roles {
        let want_test = path.starts_with("tests/") || path.contains("__mocks__");
        assert_eq!(
            !role.is_null(),
            want_test,
            "{path}: test_role {role} (every role: {roles:?})"
        );
    }
    let dead_reference = dead_code(&proj, ".", "");
    assert!(
        dead_reference["findings"]
            .as_array()
            .unwrap()
            .iter()
            .any(|f| f["qualified_name"] == "service.unused"),
        "the production tree's dead function is reported: {dead_reference}"
    );

    for (cwd, root, prefix) in [
        (base.to_path_buf(), "test/proj", "test/proj/"),
        (base.to_path_buf(), "./test/proj", "test/proj/"),
        (base.to_path_buf(), "test/proj/", "test/proj/"),
        (base.join("test"), "proj", "proj/"),
        (base.join("test"), "../test/proj", "../test/proj/"),
        (base.to_path_buf(), abs_proj.as_str(), abs_prefix.as_str()),
    ] {
        assert_eq!(
            graph(&cwd, root, prefix),
            reference,
            "root {root:?} (from {cwd:?}) gave a different graph than `.`"
        );
        assert_eq!(
            dead_code(&cwd, root, prefix),
            dead_reference,
            "root {root:?} (from {cwd:?}) gave a different dead-code report than `.`"
        );
    }
}

/// File discovery does not depend on the root's spelling either: a tree
/// under a directory the deny list names (a scratch tree under some
/// `target/`, a checkout under `~/build/`) and below an ignore file that
/// covers that directory is walked the same from every spelling.
#[test]
fn discovery_does_not_depend_on_the_roots_spelling() {
    let td = tempfile::tempdir().unwrap();
    let base = td.path();
    std::fs::create_dir_all(base.join(".git")).unwrap();
    write(
        base,
        ".gitignore",
        "target/\n*.gen.py\n/target/scratch/proj/out/\n",
    );
    let proj = base.join("target").join("scratch").join("proj");
    write(&proj, "a.py", "def a():\n    b()\n\n\ndef b():\n    pass\n");
    write(&proj, "skip.gen.py", "def g():\n    pass\n");
    write(&proj, "out/o.py", "def o():\n    pass\n");
    write(&proj, "build/x.py", "def x():\n    pass\n");
    write(&proj, "ign.py", "def i():\n    pass\n");
    write(&proj, "keep.py", "def k():\n    pass\n");
    write(base, "ci/cgg.ignore", "/ign.py\n");
    let abs = cgg_walk::portable_path(&base.canonicalize().unwrap())
        .to_string_lossy()
        .into_owned();
    let abs_proj = format!("{abs}/target/scratch/proj");
    let abs_prefix = format!("{abs_proj}/");
    let abs_ignore = format!("{abs}/ci/cgg.ignore");

    let files = |cwd: &Path, root: &str, prefix: &str, ignore: &str| -> Vec<String> {
        let out = Command::new(env!("CARGO_BIN_EXE_cgg"))
            .current_dir(cwd)
            .args([root, "-t", "json", "--quiet", "--ignore-file", ignore])
            .output()
            .expect("cgg runs");
        assert!(out.status.success(), "cgg {root}: {out:?}");
        let g: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
        let mut v: Vec<String> = g["files"]
            .as_object()
            .unwrap()
            .values()
            .filter_map(|f| f["path"].as_str())
            .filter(|p| !p.starts_with('<'))
            .map(|p| p.strip_prefix(prefix).unwrap_or(p).to_string())
            .collect();
        v.sort();
        v
    };
    let want = ["a.py", "keep.py"];
    for (cwd, root, prefix, ignore) in [
        (proj.clone(), ".", "", abs_ignore.as_str()),
        (proj.clone(), ".", "", "../../../ci/cgg.ignore"),
        (
            base.to_path_buf(),
            "target/scratch/proj",
            "target/scratch/proj/",
            "ci/cgg.ignore",
        ),
        (
            base.join("target"),
            "scratch/proj",
            "scratch/proj/",
            "../ci/cgg.ignore",
        ),
        (
            base.join("ci"),
            "../target/scratch/proj",
            "../target/scratch/proj/",
            "cgg.ignore",
        ),
        (
            base.to_path_buf(),
            abs_proj.as_str(),
            abs_prefix.as_str(),
            abs_ignore.as_str(),
        ),
    ] {
        assert_eq!(
            files(&cwd, root, prefix, ignore),
            want,
            "root {root:?} from {cwd:?} with --ignore-file {ignore:?}"
        );
    }
}

/// Directories that give a file a role (`templates/`, `helpers/`,
/// `pages/`, `routes/`, `views/`) above the root are not the tree's: an
/// HTML file is no Jinja template, a Ruby module no Rails view helper,
/// under any spelling of the root. (Under the absolute spelling 0.18.1
/// read `index.html` as a template and linked the view to the helper.)
#[test]
fn role_directories_above_the_root_change_nothing() {
    let td = tempfile::tempdir().unwrap();
    let base = td.path();
    let above = "app/pages/routes/views/templates/helpers";
    let proj = base.join(above).join("proj");
    write(&proj, "main.py", "def main():\n    pass\n");
    write(&proj, "index.html", "<p>{{ main() }}</p>\n");
    write(
        &proj,
        "lib/format_helper.rb",
        "module FormatHelper\n  def shout(x)\n    x.upcase\n  end\nend\n",
    );
    write(&proj, "show.html.erb", "<%= shout(\"hi\") %>\n");
    let abs = cgg_walk::portable_path(&base.canonicalize().unwrap())
        .to_string_lossy()
        .into_owned();
    let abs_proj = format!("{abs}/{above}/proj");
    let abs_prefix = format!("{abs_proj}/");
    let rel_prefix = format!("{above}/proj/");

    let reference = graph(&proj, ".", "");
    let langs: Vec<(String, String)> = reference["files"]
        .as_object()
        .unwrap()
        .values()
        .map(|f| {
            (
                f["path"].as_str().unwrap().to_string(),
                f["language"].as_str().unwrap().to_string(),
            )
        })
        .collect();
    assert!(
        !langs.iter().any(|(p, _)| p == "index.html"),
        "an HTML file outside any `templates/` of the tree is no template: {langs:?}"
    );
    assert_eq!(
        reference["edges"].as_array().map(Vec::len),
        Some(0),
        "a module outside any `helpers/` of the tree is no view helper"
    );
    let rel_root = format!("{above}/proj");
    for (cwd, root, prefix) in [
        (base.to_path_buf(), rel_root.as_str(), rel_prefix.as_str()),
        (base.join(above), "proj", "proj/"),
        (base.to_path_buf(), abs_proj.as_str(), abs_prefix.as_str()),
    ] {
        assert_eq!(
            graph(&cwd, root, prefix),
            reference,
            "root {root:?} (from {cwd:?}) gave a different graph than `.`"
        );
    }
}

/// Manifests and packages above the root (`go.mod`, `Cargo.toml`,
/// `package.json`, a Python package's `__init__.py`) name the code the
/// same way under every spelling: from `.` the walk up used to stop at
/// the working directory. A `.h` at the top of a `.` root reads its
/// same-stem `.cpp` sibling too.
#[test]
fn manifests_above_the_root_are_read_under_every_spelling() {
    let td = tempfile::tempdir().unwrap();
    let base = td.path();
    let ws = base.join("ws");
    // Manifests above a root are read inside its repository only.
    std::fs::create_dir_all(ws.join(".git")).unwrap();
    write(&ws, "go.mod", "module example.com/ws\n\ngo 1.22\n");
    write(
        &ws,
        "Cargo.toml",
        "[package]\nname = \"ws-crate\"\nversion = \"0.1.0\"\n",
    );
    write(&ws, "package.json", "{\"name\": \"ws-js\"}\n");
    write(&ws, "__init__.py", "");
    let inner = ws.join("inner");
    write(&inner, "__init__.py", "");
    write(
        &inner,
        "m.py",
        "def f():\n    g()\n\n\ndef g():\n    pass\n",
    );
    write(
        &inner,
        "a.go",
        "package inner\n\nfunc F() { G() }\n\nfunc G() {}\n",
    );
    write(&inner, "lib.rs", "pub fn f() { g() }\n\nfn g() {}\n");
    write(
        &inner,
        "a.js",
        "export function f() { g(); }\nfunction g() {}\n",
    );
    write(&inner, "shape.h", "int area(int w, int h);\n");
    write(
        &inner,
        "shape.cpp",
        "#include \"shape.h\"\nint area(int w, int h) { return w * h; }\n",
    );
    std::fs::create_dir_all(ws.join("other")).unwrap();
    let abs = cgg_walk::portable_path(&base.canonicalize().unwrap())
        .to_string_lossy()
        .into_owned();
    let abs_inner = format!("{abs}/ws/inner");
    let abs_prefix = format!("{abs_inner}/");

    let reference = graph(base, "ws/inner", "ws/inner/");
    let qns: Vec<String> = reference["callables"]
        .as_object()
        .unwrap()
        .values()
        .map(|c| c["qualified_name"].as_str().unwrap().to_string())
        .collect();
    assert!(
        qns.iter().any(|q| q == "ws.inner.m.f"),
        "the Python module is named by its packages above the root: {qns:?}"
    );
    assert!(
        qns.iter().any(|q| q.starts_with("ws_crate::")),
        "the Rust crate is named by the Cargo.toml above the root: {qns:?}"
    );
    let header_lang = reference["files"]
        .as_object()
        .unwrap()
        .values()
        .find(|f| f["path"] == "shape.h")
        .map(|f| f["language"].clone());
    assert_eq!(header_lang, Some(serde_json::json!("cpp")));
    for (cwd, root, prefix) in [
        (inner.clone(), ".", ""),
        (ws.clone(), "inner", "inner/"),
        (ws.join("other"), "../inner", "../inner/"),
        (base.to_path_buf(), abs_inner.as_str(), abs_prefix.as_str()),
    ] {
        assert_eq!(
            graph(&cwd, root, prefix),
            reference,
            "root {root:?} (from {cwd:?}) gave a different graph than `ws/inner`"
        );
    }
}
