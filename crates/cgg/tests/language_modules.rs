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

#[test]
fn julia_module_qualified_calls() {
    let g = graph(&[(
        "a.jl",
        "module Foo
f() = 1
g() = Foo.f()
module Inner
f() = 2
up() = Foo.f()
end
nested() = Inner.f()
end
module Bar
f() = 3
end
c() = Foo.f()
d() = Foo.Inner.f()
e() = Bar.f()
n() = Foo.nothere()
o() = Baz.f()
p(Foo) = Foo.f()
f() = 4
m() = Main.Foo.f()
i() = Inner.f()
",
    )]);
    expect(&g, "c", &["a.jl:2 Foo.f high"]);
    expect(&g, "d", &["a.jl:5 Foo.Inner.f high"]);
    expect(&g, "e", &["a.jl:11 Bar.f high"]);
    expect(&g, "Foo.g", &["a.jl:2 Foo.f high"]);
    expect(&g, "Foo.nested", &["a.jl:5 Foo.Inner.f high"]);
    // A submodule does not see the name of the module around it.
    expect(&g, "Foo.Inner.up", &[]);
    expect(&g, "n", &[]);
    expect(&g, "o", &[]);
    expect(&g, "p", &[]);
    expect(&g, "m", &["a.jl:2 Foo.f high"]);
    expect(&g, "i", &[]);
}

#[test]
fn julia_import_forms_name_the_module() {
    let g = graph(&[(
        "a.jl",
        "module P
export Shown
module Shown
f() = 1
end
module Hidden
f() = 2
end
h() = 3
end
module A
using ..P
a() = Shown.f()
b() = Hidden.f()
c() = P.Hidden.f()
end
module B
using ..P: Hidden
import ..P as Q
import ..P.Shown
import ..P: Hidden as H
a() = Hidden.f()
b() = Q.h()
c() = Shown.f()
d() = H.f()
e() = P.h()
end
module C
import P
using HTTP
a() = P.h()
b() = HTTP.h()
end
",
    )]);
    expect(&g, "A.a", &["a.jl:4 P.Shown.f high"]);
    expect(&g, "A.b", &[]);
    expect(&g, "A.c", &["a.jl:7 P.Hidden.f high"]);
    expect(&g, "B.a", &["a.jl:7 P.Hidden.f high"]);
    expect(&g, "B.b", &["a.jl:9 P.h high"]);
    expect(&g, "B.c", &["a.jl:4 P.Shown.f high"]);
    expect(&g, "B.d", &["a.jl:7 P.Hidden.f high"]);
    // `using ..P: Hidden` does not bind `P`; `import P` asks for a package.
    expect(&g, "B.e", &[]);
    expect(&g, "C.a", &[]);
    expect(&g, "C.b", &[]);
}

#[test]
fn julia_includes_and_packages() {
    let g = graph(&[
        (
            "Pkg/src/Pkg.jl",
            "module Pkg\ninclude(\"router.jl\")\ninclude(\"util/more.jl\")\nusing .Router\nstart() = Router.go(1)\nend\n",
        ),
        (
            "Pkg/src/router.jl",
            "module Router\ngo(x) = helper(x)\nhelper(x) = x\nback() = Pkg.more()\nend\n",
        ),
        (
            "Pkg/src/util/more.jl",
            "more() = Router.helper(2)\nstruct T end\nT(x::Int) = T()\nadded(x) = 1\n",
        ),
        (
            "Pkg/test/runtests.jl",
            "using Pkg\nt() = Pkg.more()\nu() = Pkg.Router.go(1)\nv() = Pkg.T(1)\nPkg.added(x::Int) = 2\nw() = Pkg.added(1)\n",
        ),
        ("other/x.jl", "go(x) = 9\nz() = Router.go(1)\n"),
    ]);
    expect(&g, "Pkg.start", &["router.jl:2 Router.go high"]);
    expect(&g, "more", &["router.jl:3 Router.helper high"]);
    expect(&g, "t", &["more.jl:1 more high"]);
    expect(&g, "u", &["router.jl:2 Router.go high"]);
    // The default constructor may be the one called.
    expect(&g, "v", &["more.jl:3 T medium"]);
    // Two methods of one function.
    expect(
        &g,
        "w",
        &["more.jl:4 added medium", "runtests.jl:5 Pkg.added medium"],
    );
    expect(&g, "z", &[]);
    // `Pkg` is not a name inside `Router`.
    expect(&g, "Router.back", &[]);
}
