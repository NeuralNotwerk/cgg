//! Calls written through, or across, the modules of a language whose files
//! make one namespace without an import (an R package, a dune library, a
//! Julia module's `include`s, an org's Apex classes).

use assert_cmd::Command;
use std::collections::BTreeSet;
use std::fs;
use tempfile::TempDir;

fn graph(files: &[(&str, &str)]) -> serde_json::Value {
    graph_with(files, &[])
}

fn graph_with(files: &[(&str, &str)], flags: &[&str]) -> serde_json::Value {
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
        .args(flags)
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
    expect(&g, "Pkg.start", &["router.jl:2 Pkg.Router.go high"]);
    expect(&g, "Pkg.more", &["router.jl:3 Pkg.Router.helper high"]);
    expect(&g, "t", &["more.jl:1 Pkg.more high"]);
    expect(&g, "u", &["router.jl:2 Pkg.Router.go high"]);
    // The constructor Julia writes for `T` takes no argument.
    expect(&g, "v", &["more.jl:3 Pkg.T high"]);
    // Two methods of one function.
    expect(
        &g,
        "w",
        &[
            "more.jl:4 Pkg.added medium",
            "runtests.jl:5 Pkg.added medium",
        ],
    );
    expect(&g, "z", &[]);
    // `Pkg` is not a name inside `Router`.
    expect(&g, "Pkg.Router.back", &[]);
}

#[test]
fn julia_bare_names_are_the_modules_own_and_imported() {
    let foo = "module Foo
export pub
include(\"sub.jl\")
pub() = 1
hid() = 2
module In
hid() = 3
k() = hid()
up() = pub()
end
a() = hid()
local_before() = begin; g() = later(); later() = 1; end
later() = 5
end
module Bar
using ..Foo
import ..Foo: hid as h9
b1() = pub()
b2() = hid()
b4() = h9()
b5(hid) = hid()
end
module Baz
c() = hid()
end
";
    let g = graph(&[
        ("src/Foo.jl", foo),
        ("src/sub.jl", "subf() = hid()\n"),
        ("other/oth.jl", "module Oth\nhid() = 9\nend\n"),
    ]);
    // The module's own function, in whichever file.
    expect(&g, "Foo.subf", &["Foo.jl:5 Foo.hid high"]);
    expect(&g, "Foo.a", &["Foo.jl:5 Foo.hid high"]);
    // A submodule sees nothing of the module around it.
    expect(&g, "Foo.In.k", &["Foo.jl:7 Foo.In.hid high"]);
    expect(&g, "Foo.In.up", &[]);
    // `using` brings the exported names only.
    expect(&g, "Bar.b1", &["Foo.jl:4 Foo.pub high"]);
    expect(&g, "Bar.b2", &[]);
    expect(&g, "Bar.b4", &["Foo.jl:5 Foo.hid high"]);
    expect(&g, "Bar.b5", &[]);
    expect(&g, "Baz.c", &[]);
    // A function's local function is the name in its whole body.
    let local = calls(&g, "Foo.g");
    assert!(!local.iter().any(|c| c.contains(":13 ")), "{local:?}");
}

#[test]
fn julia_bare_names_through_exports_the_tree_half_shows() {
    let g = graph(&[(
        "a.jl",
        "module P
export shown
shown() = 1
end
module Again
@reexport using ..P
end
module Computed
for n in names(@__MODULE__; all=true)
@eval export $n
end
made() = 1
end
module A
using ..Again
using ..Computed
a() = shown()
b() = made()
end
module Plain
using ..P
end
module B
using ..Plain
a() = shown()
end
module Ext
import Base: show
show(x) = 1
push!(x) = 2
c() = show(3)
end
module D
using ..Ext
d() = push!(1)
end
module Partial
include(path)
using ..P: nothere
e() = made()
end
",
    )]);
    expect(&g, "A.a", &["a.jl:3 P.shown high"]);
    // The export is computed, so it may leave the name out.
    expect(&g, "A.b", &["a.jl:12 Computed.made medium"]);
    // Without `@reexport` a `using` reaches no further.
    expect(&g, "B.a", &[]);
    // `Base` has methods of its own.
    expect(&g, "Ext.c", &["a.jl:29 Ext.show medium"]);
    expect(&g, "D.d", &[]);
    expect(&g, "Partial.e", &[]);
}

#[test]
fn julia_methods_of_one_function_are_all_reached() {
    let more: String = ["Int", "String", "Bool", "Char", "Symbol", "Float64"]
        .iter()
        .map(|t| format!("size_of(io, x::{t}) = 1\n"))
        .collect();
    let g = graph(&[
        (
            "A.jl",
            "module A\ninclude(\"b.jl\")\nsize_of(x) = size_of(stdout, x)\nend\n",
        ),
        ("b.jl", &more),
    ]);
    let reached = calls(&g, "A.size_of");
    // All that take two arguments, more than `--fanout-cap`.
    assert_eq!(reached.len(), 6, "{reached:?}");
    assert!(reached.iter().all(|c| c.ends_with("medium")), "{reached:?}");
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
    // `F` is applied to `Inner`, here at least.
    expect(&g, "F::k", &["a.ml:3 Inner::f medium"]);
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

#[test]
fn apex_names_ignore_case() {
    let g = graph(&[
        (
            "Util.cls",
            "public class Util { public static void fmt() {} public void inst() {} }",
        ),
        (
            "Other.cls",
            "public class Other { public static void fmt() {} }",
        ),
        (
            "Kid.cls",
            "public class Kid extends base {\n\
             \x20 private UTIL Tool;\n\
             \x20 public Kid(Integer n) {}\n\
             \x20 void stat() { UTIL.FMT(); }\n\
             \x20 void inherit() { INHERITED(); }\n\
             \x20 void field() { TOOL.INST(); }\n\
             \x20 void param(Util U) { u.Inst(); }\n\
             \x20 void make() { Kid k = NEW kid(1); }\n\
             \x20 void shadow(Outside util) { util.fmt(); }\n\
             \x20 void outside() { Missing.fmt(); fmt(); }\n\
             }",
        ),
        (
            "Base.cls",
            "public virtual class Base { public void inherited() {} }",
        ),
    ]);
    expect(&g, "Kid.stat", &["Util.cls:1 Util.fmt high"]);
    expect(&g, "Kid.inherit", &["Base.cls:1 Base.inherited high"]);
    expect(&g, "Kid.field", &["Util.cls:1 Util.inst high"]);
    expect(&g, "Kid.param", &["Util.cls:1 Util.inst high"]);
    expect(&g, "Kid.make", &["Kid.cls:3 Kid.Kid high"]);
    expect(&g, "Kid.shadow", &[]);
    expect(&g, "Kid.outside", &[]);
}

#[test]
fn apex_constructors_and_inner_classes() {
    let g = graph(&[
        (
            "Outer.cls",
            "global class Outer {\n\
             \x20 public class Row { public Row(Integer x) {} public void go() {} }\n\
             \x20 void mine() { new Row(1); }\n\
             }",
        ),
        (
            "Row.cls",
            "public class Row {\n\
             \x20 public Row(Integer x) {}\n\
             \x20 public Row(Integer x, Integer y) {}\n\
             \x20 public Row(String s, String t, String u) {}\n\
             \x20 public Row(String s, Integer t, String u) {}\n\
             \x20 public void go() {}\n\
             }",
        ),
        (
            "Use.cls",
            "public class Use {\n\
             \x20 void top() { new Row(1); }\n\
             \x20 void two() { new Row(1, 2); }\n\
             \x20 void three() { new Row('a', x, 'b'); }\n\
             \x20 void inner() { Outer.Row r = new Outer.Row(1); r.go(); }\n\
             \x20 void missing() { new Outer.Gone(1); new ns.Row(1); }\n\
             }",
        ),
    ]);
    expect(&g, "Outer.mine", &["Outer.cls:2 Outer.Row.Row high"]);
    expect(&g, "Use.top", &["Row.cls:2 Row.Row high"]);
    expect(&g, "Use.two", &["Row.cls:3 Row.Row high"]);
    // Two overloads take three arguments.
    expect(
        &g,
        "Use.three",
        &["Row.cls:4 Row.Row medium", "Row.cls:5 Row.Row medium"],
    );
    expect(
        &g,
        "Use.inner",
        &[
            "Outer.cls:2 Outer.Row.Row high",
            "Outer.cls:2 Outer.Row.go high",
        ],
    );
    expect(&g, "Use.missing", &[]);
}

#[test]
fn apex_interfaces_and_overrides() {
    let files = [
        ("Svc.cls", "global interface Svc { void work(Integer n); }"),
        (
            "SvcA.cls",
            "public class SvcA implements svc { public void work(Integer n) {} }",
        ),
        (
            "SvcB.cls",
            "global class SvcB implements Svc { global void work(Integer n) {} }",
        ),
        (
            "Not.cls",
            "public class Not { public void work(Integer n) {} }",
        ),
        (
            "Base.cls",
            "public abstract class Base {\n\
             \x20 protected Svc field;\n\
             \x20 public virtual void hook() {}\n\
             \x20 public void run() { hook(); }\n\
             }",
        ),
        (
            "Kid.cls",
            "public class Kid extends Base {\n\
             \x20 public override void hook() { super.hook(); }\n\
             \x20 void param(Svc s) { s.work(1); }\n\
             \x20 void inherited() { this.field.work(1); }\n\
             }",
        ),
    ];
    let g = graph(&files);
    expect(&g, "Kid.param", &["Svc.cls:1 Svc.work high"]);
    expect(&g, "Kid.inherited", &["Svc.cls:1 Svc.work high"]);
    expect(&g, "Kid.hook", &["Base.cls:3 Base.hook high"]);
    expect(
        &g,
        "Base.run",
        &["Base.cls:3 Base.hook medium", "Kid.cls:2 Kid.hook medium"],
    );
    let g = graph_with(&files, &["--dynamic-dispatch"]);
    let reached = calls(&g, "Svc.work");
    assert!(
        reached.iter().any(|c| c.contains(" SvcA.work "))
            && reached.iter().any(|c| c.contains(" SvcB.work "))
            && !reached.iter().any(|c| c.contains(" Not.work ")),
        "{reached:?}"
    );
}
