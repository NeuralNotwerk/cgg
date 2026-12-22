//! Calls written through, or across, the modules of a language whose files
//! make one namespace without an import (an R package, a dune library, a
//! Julia module's `include`s).

use assert_cmd::Command;
use std::collections::BTreeSet;
use std::fs;
use tempfile::TempDir;

fn graph(files: &[(&str, &str)]) -> serde_json::Value {
    let dir = TempDir::new().unwrap();
    for (name, body) in files {
        let p = dir.path().join(name);
        fs::create_dir_all(p.parent().unwrap()).unwrap();
        fs::write(p, body).unwrap();
    }
    let out = Command::cargo_bin("cgg")
        .unwrap()
        .arg(dir.path())
        .args(["-t", "json", "-q", "--no-entry-nodes"])
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    serde_json::from_slice(&out.stdout).unwrap()
}

/// What `src` calls, as `"file:line callee confidence"`.
fn calls(doc: &serde_json::Value, src: &str) -> BTreeSet<String> {
    let node = |id: &serde_json::Value| &doc["callables"][id.as_str().unwrap()];
    assert!(
        doc["callables"]
            .as_object()
            .unwrap()
            .values()
            .any(|c| c["qualified_name"] == src),
        "no callable {src}"
    );
    doc["edges"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|e| node(&e["src"])["qualified_name"] == src)
        .map(|e| {
            let dst = node(&e["dst"]);
            let file = &doc["files"][dst["file"].as_str().unwrap()]["path"];
            let file = file.as_str().unwrap().rsplit('/').next().unwrap();
            format!(
                "{file}:{} {} {}",
                dst["start_line"],
                dst["qualified_name"].as_str().unwrap(),
                e["confidence"].as_str().unwrap()
            )
        })
        .collect()
}

#[track_caller]
fn expect(doc: &serde_json::Value, src: &str, want: &[&str]) {
    let want: BTreeSet<String> = want.iter().map(|s| s.to_string()).collect();
    assert_eq!(calls(doc, src), want, "calls of {src}");
}

#[test]
fn r_package_files_share_one_namespace() {
    let g = graph(&[
        ("p/DESCRIPTION", "Package: p\n"),
        (
            "p/R/a.R",
            "mod_table <- function() 1\ntwice <- function() 1\nlocal({ hidden <- function() 1 })\n",
        ),
        (
            "p/R/b.R",
            "app <- function() { mod_table() }\n\
             own <- function() { mod_table <- function() 2; mod_table() }\n\
             param <- function(mod_table) { mod_table() }\n\
             last <- function() { twice() }\n\
             path <- function() { p::mod_table() }\n\
             inner <- function() { p:::mod_table() }\n\
             out <- function() { dplyr::mod_table() }\n\
             none <- function() { hidden() }\n\
             absent <- function() { q::only_q2() }\n\
             other <- function() { q::mod_table() }\n",
        ),
        ("p/R/c.R", "twice <- function() 2\n"),
        ("q/DESCRIPTION", "Package: q\n"),
        (
            "q/R/q.R",
            "mod_table <- function() 3\nqcall <- function() { mod_table() }\nqout <- function() { app() }\n",
        ),
        (
            "scripts/run.R",
            "only_q2 <- function() 1\nscript <- function() { mod_table() }\n",
        ),
    ]);
    expect(&g, "app", &["a.R:1 mod_table high"]);
    expect(&g, "own", &["b.R:2 mod_table high"]);
    expect(&g, "param", &[]);
    // The file loaded last wins.
    expect(&g, "last", &["c.R:1 twice high"]);
    expect(&g, "path", &["a.R:1 mod_table high"]);
    expect(&g, "inner", &["a.R:1 mod_table high"]);
    expect(&g, "out", &[]);
    expect(&g, "none", &[]);
    expect(&g, "absent", &[]);
    expect(&g, "other", &["q.R:1 mod_table high"]);
    expect(&g, "qcall", &["q.R:1 mod_table high"]);
    // Neither package sees the other's functions, nor does a script.
    expect(&g, "qout", &[]);
    expect(&g, "script", &[]);
}

#[test]
fn r_collate_order_and_conditional_definitions() {
    let g = graph(&[
        (
            "DESCRIPTION",
            "Package: p\nCollate: 'z.R'\n    'b.R' 'a.R'\n",
        ),
        ("R/a.R", "f <- function() 'a'\nif (x) g <- function() 1\n"),
        (
            "R/b.R",
            "g <- function() 0\nuse <- function() { f(); g() }\n",
        ),
        (
            "R/z.R",
            "f <- function() 'z'\nif (old) isTRUE <- function(x) x\nyes <- function() isTRUE(1)\nif (old) no <- function() isTRUE(1)\n",
        ),
    ]);
    expect(
        &g,
        "use",
        &["a.R:1 f high", "a.R:2 g medium", "b.R:1 g medium"],
    );
    // Only a condition defines it: base R's may be the one called.
    expect(&g, "yes", &["z.R:2 isTRUE medium"]);
}

#[test]
fn r_tests_see_their_helpers_then_the_package() {
    let g = graph(&[
        ("DESCRIPTION", "Package: p\n"),
        (
            "R/a.R",
            "f <- function() 1\ng <- function() 1\nh <- function() 1\n",
        ),
        ("R/b.R", "back <- function() { only_test() }\n"),
        ("tests/testthat/helper-x.R", "g <- function() 2\n"),
        (
            "tests/testthat/test-a.R",
            "h <- function() 3\nonly_test <- function() 1\nt <- function() { f(); g(); h() }\n",
        ),
        ("data-raw/make.R", "mk <- function() { f() }\n"),
    ]);
    expect(
        &g,
        "t",
        &["a.R:1 f high", "helper-x.R:1 g high", "test-a.R:1 h high"],
    );
    expect(&g, "back", &[]);
    expect(&g, "mk", &[]);
}
