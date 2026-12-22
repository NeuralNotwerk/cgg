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

#[test]
fn ocaml_submodules_keep_their_functions_apart() {
    let g = graph(&[(
        "a.ml",
        "let f x = x
module Inner = struct
  let f x = x + 1
  let g x = f x
  module Deep = struct let h x = g x end
end
module I = Inner
module F (X : S) = struct let k x = X.f x end
module Applied = F (Inner)
let bare x = f x
let qualified x = Inner.f x
let alias x = I.g x
let deep x = Inner.Deep.h x
let functor_ x = Applied.k x
let opened x = let open Inner in g x
let paren x = Inner.(f x)
let after x = let y = Inner.(f x) in f y
let param f = f 1
let modparam (module Inner : S) = Inner.f 1
let local x = let f y = y in f x
let localmod x = let module Inner = struct let f z = z end in Inner.f x
let absent x = Other.f x
include Inner
let included x = f x
let f x = f x
let last x = f x
let (f, _) = pair
let destructured x = f x
",
    )]);
    expect(&g, "Inner::g", &["a.ml:3 Inner::f high"]);
    expect(&g, "Inner::Deep::h", &["a.ml:4 Inner::g high"]);
    expect(&g, "F::k", &[]);
    expect(&g, "bare", &["a.ml:1 f high"]);
    expect(&g, "qualified", &["a.ml:3 Inner::f high"]);
    expect(&g, "alias", &["a.ml:4 Inner::g high"]);
    expect(&g, "deep", &["a.ml:5 Inner::Deep::h high"]);
    expect(&g, "functor_", &["a.ml:8 F::k high"]);
    expect(&g, "opened", &["a.ml:4 Inner::g high"]);
    expect(&g, "paren", &["a.ml:3 Inner::f high"]);
    expect(&g, "after", &["a.ml:1 f high", "a.ml:3 Inner::f high"]);
    expect(&g, "param", &[]);
    expect(&g, "modparam", &[]);
    expect(&g, "local", &["a.ml:20 f high"]);
    expect(&g, "localmod", &["a.ml:21 Inner::f high"]);
    expect(&g, "absent", &[]);
    expect(&g, "included", &["a.ml:3 Inner::f high"]);
    expect(&g, "f", &["a.ml:3 Inner::f high"]);
    expect(&g, "last", &["a.ml:25 f high"]);
    expect(&g, "destructured", &[]);
}

#[test]
fn ocaml_modules_are_the_files_dune_builds_together() {
    let g = graph(&[
        ("lib/dune", "(library (name mylib) (public_name my.lib))"),
        ("lib/util.ml", "let add x = x\nlet name x = x\n"),
        ("lib/other.ml", "let add x = Util.add x\n"),
        ("facade/dune", "(library (name facade) (libraries mylib))"),
        (
            "facade/facade.ml",
            "module U = Mylib.Util\ninclude Mylib.Other\n",
        ),
        ("facade/hidden.ml", "let secret x = x\n"),
        ("flat/dune", "(library (name flat) (wrapped false))"),
        ("flat/plain.ml", "let go x = x\n"),
        (
            "exe/dune",
            "(executable (name main) (libraries facade flat my.lib))",
        ),
        (
            "exe/main.ml",
            "let a x = Mylib.Util.add x\n\
             let b x = Facade.U.add x\n\
             let c x = Facade.add x\n\
             let d x = Plain.go x\n\
             let e x = Util.add x\n\
             let i x = Facade.Hidden.secret x\n\
             let j x = List.add x\n\
             let k x = compare x x\n",
        ),
        (
            "exe/opens.ml",
            "open Core\nlet m x = Mylib.Util.add x\nlet n x = add x\n\
             open Mylib.Util\nlet o x = add x\nopen Lwt.Infix\nlet p x = name x\n\
             open Core\nlet q x = add x\n",
        ),
        ("exe/list.ml", "let other x = x\nlet compare x = x\n"),
        ("solo/dune", "(executable (name solo))"),
        ("solo/solo.ml", "let r x = Mylib.Util.add x\n"),
    ]);
    expect(&g, "a", &["util.ml:1 add high"]);
    expect(&g, "b", &["util.ml:1 add high"]);
    expect(&g, "c", &["other.ml:1 add high"]);
    expect(&g, "d", &["plain.ml:1 go high"]);
    // `Util` is a module of the wrapped library, and `Hidden` is not one
    // the library's own module shows.
    expect(&g, "e", &[]);
    expect(&g, "i", &[]);
    expect(&g, "j", &[]);
    expect(&g, "k", &[]);
    // `Core` is not in the tree: it may hold a `Mylib` of its own.
    expect(&g, "m", &["util.ml:1 add medium"]);
    expect(&g, "n", &[]);
    expect(&g, "o", &["util.ml:1 add medium"]);
    expect(&g, "p", &["util.ml:2 name medium"]);
    expect(&g, "q", &["util.ml:1 add medium"]);
    // Not among the libraries of its stanza.
    expect(&g, "r", &[]);
}

#[test]
fn ocaml_files_without_dune_see_their_directory() {
    let g = graph(&[
        ("src/a.ml", "let go x = B.run x\nlet far x = C.run x\n"),
        ("src/b.ml", "let run x = x\n"),
        ("lib/c.ml", "let run x = x\n"),
        ("lib/list.ml", "let map x = x\n"),
        ("src/d.ml", "let std x = List.map x\n"),
        ("src/quiet.ml", "let log x = x\nlet say x = log x\n"),
        ("src/quiet.mli", "val say : int -> int\n"),
        (
            "src/f.ml",
            "let log x = x\nopen Quiet\nlet loud x = log x\nlet said x = say x\n",
        ),
        ("src/types.mli", "type t = int\n"),
        (
            "src/e.ml",
            "let own x = x\nopen Types\nlet typed x = own x\n",
        ),
    ]);
    expect(&g, "go", &["b.ml:1 run high"]);
    expect(&g, "far", &["c.ml:1 run medium"]);
    expect(&g, "std", &[]);
    // `log` is not in `quiet.mli`.
    expect(&g, "loud", &["f.ml:1 log high"]);
    expect(&g, "said", &["quiet.ml:2 say high"]);
    // An interface of types brings no function.
    expect(&g, "typed", &["e.ml:1 own high"]);
}
