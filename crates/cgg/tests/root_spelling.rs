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
