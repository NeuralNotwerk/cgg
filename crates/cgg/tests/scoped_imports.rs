//! Imports written inside a function or block: one row per language
//! plugin.
//!
//! Each row is a small tree in which two functions import a same-named
//! callee from two different places inside their own bodies (and, where
//! the language allows it, a third calls the name with no import in
//! scope). The row names the edges that must exist (each function
//! reaches the callee its own import names) and the ones that must not
//! (a function reaching the callee a sibling imported).
//!
//! `every_registered_language_has_a_row_or_a_reason` fails when a
//! registered plugin id has no row here and is not in `SCOPED_IMPORTS_NA`,
//! so a new plugin cannot land without saying whether its imports can be
//! scoped to a function or block.

use assert_cmd::Command;
use std::fs;
use std::path::Path;
use tempfile::TempDir;

fn write(dir: &Path, name: &str, body: &str) {
    let p = dir.join(name);
    if let Some(parent) = p.parent() {
        fs::create_dir_all(parent).unwrap();
    }
    fs::write(p, body).unwrap();
}

/// Every edge of the graph as `(src qn, dst qn, dst path, confidence)`.
fn edges(dir: &Path) -> Vec<(String, String, String, String)> {
    let out = Command::cargo_bin("cgg")
        .unwrap()
        .arg(dir)
        .args(["-t", "json", "-q"])
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "cgg failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let doc: serde_json::Value = serde_json::from_slice(&out.stdout).expect("JSON graph");
    let files = doc["files"].as_object().unwrap();
    let callables = doc["callables"].as_object().unwrap();
    let node = |id: &serde_json::Value| {
        let c = &callables[id.as_str().unwrap()];
        let path = files[c["file"].as_str().unwrap()]["path"]
            .as_str()
            .unwrap()
            .to_string();
        (c["qualified_name"].as_str().unwrap().to_string(), path)
    };
    doc["edges"]
        .as_array()
        .unwrap()
        .iter()
        .map(|e| {
            let (src, _) = node(&e["src"]);
            let (dst, path) = node(&e["dst"]);
            let conf = e["confidence"].as_str().unwrap_or("").to_string();
            (src, dst, path, conf)
        })
        .collect()
}

/// Languages whose imports cannot be scoped to a function or block, and
/// why.
pub const SCOPED_IMPORTS_NA: &[(&str, &str)] = &[
    (
        "glsl",
        "`#include` is textual: everything after it in the shader sees it",
    ),
    ("go", "imports are file-level only"),
    ("java", "imports are file-level only"),
    ("kotlin", "imports are file-level only"),
    ("dart", "imports are file-level only"),
    ("swift", "imports are file-level only"),
    ("groovy", "imports are file-level only"),
    ("haskell", "imports are module-header only"),
    (
        "julia",
        "`using`/`import` are allowed only at module top level, so an import's scope is its module's, which a file-level import already is",
    ),
    (
        "ruby",
        "`require` loads into the global namespace whatever scope it runs in",
    ),
    (
        "r",
        "`library()` and `source()` attach to the global environment at run time",
    ),
    (
        "bash",
        "`source` in a function defines its functions globally",
    ),
    ("erlang", "`-import` is a module attribute"),
    ("solidity", "imports are file-level only"),
    ("starlark", "`load` is allowed only at file top level"),
    (
        "c",
        "`#include` is textual: everything after it in the translation unit sees it",
    ),
    (
        "objc",
        "`#import`/`#include` are textual: everything after them sees them",
    ),
    (
        "cmake",
        "`include()` runs the file in the including scope's directory scope, not a function's",
    ),
    (
        "nix",
        "`import` is an expression whose value is bound by ordinary `let`/`inherit` locals",
    ),
    ("hcl", "no import mechanism"),
    (
        "verilog",
        "a package `import` is scoped by `cgg_resolve::verilog`, not as an import record (`verilog_calls`)",
    ),
    (
        "vhdl",
        "the plugin records no subprogram call (only an architecture's entity), so no call is bound through a `use` clause",
    ),
    ("asm", "`.include` is textual"),
    ("smithy", "`use` is file-level only"),
    ("proto", "`import` is file-level only"),
    ("openapi", "`$ref` is document-wide"),
    ("asyncapi", "`$ref` is document-wide"),
    ("graphql", "SDL has no import mechanism"),
    ("apex", "Apex has no import mechanism"),
    ("sql", "SQL has no import mechanism"),
    ("kivy", "`#:import` directives are file-level only"),
];

struct Row {
    lang: &'static str,
    files: &'static [(&'static str, &'static str)],
    /// `(src qn, dst)` edges that must exist; `dst` is the callee's
    /// qualified name or its file's name.
    expect: &'static [(&'static str, &'static str)],
    /// `(src qn, dst)` edges that must not exist.
    forbid: &'static [(&'static str, &'static str)],
    /// `(src qn, dst)` edges that may exist only as a guess (not `high`):
    /// a call with no import in scope, which the by-name fallback of a
    /// file that imports something may still reach.
    guess_only: &'static [(&'static str, &'static str)],
}

const ROWS: &[Row] = &[
    Row {
        lang: "python",
        files: &[
            ("m.py", "def f(): pass\ndef g(): pass\n"),
            ("n.py", "def f(): pass\n"),
            (
                "main.py",
                "def a():\n    from m import f\n    f()\n\
                 def b():\n    from n import f\n    f()\n\
                 def c():\n    f()\n",
            ),
            // A module-level import still binds every function.
            ("top.py", "from m import g\ndef d():\n    g()\n"),
        ],
        expect: &[("main.a", "m.py"), ("main.b", "n.py"), ("top.d", "m.py")],
        forbid: &[("main.a", "n.py"), ("main.b", "m.py")],
        guess_only: &[("main.c", "m.py"), ("main.c", "n.py")],
    },
    Row {
        lang: "rust",
        files: &[
            (
                "Cargo.toml",
                "[package]\nname = \"b2\"\nversion = \"0.1.0\"\n",
            ),
            (
                "src/lib.rs",
                "mod x { pub fn helper() {} }\nmod y { pub fn helper() {} }\n\
                 pub fn a() { use crate::x::helper; helper(); }\n\
                 pub fn b() { use crate::y::helper; helper(); }\n",
            ),
        ],
        expect: &[("b2::a", "b2::x::helper"), ("b2::b", "b2::y::helper")],
        forbid: &[("b2::a", "b2::y::helper"), ("b2::b", "b2::x::helper")],
        guess_only: &[],
    },
    Row {
        lang: "scala",
        files: &[
            ("M.scala", "package p\nobject M { def f(): Unit = () }\n"),
            ("N.scala", "package q\nobject N { def f(): Unit = () }\n"),
            (
                "Main.scala",
                "package r\nobject Main {\n\
                 \x20 def a(): Unit = { import p.M._; f() }\n\
                 \x20 def b(): Unit = { import q.N._; f() }\n\
                 \x20 def c(): Unit = { f() }\n}\n",
            ),
        ],
        expect: &[("Main::a", "M.scala"), ("Main::b", "N.scala")],
        forbid: &[("Main::a", "N.scala"), ("Main::b", "M.scala")],
        guess_only: &[("Main::c", "M.scala"), ("Main::c", "N.scala")],
    },
    Row {
        lang: "elixir",
        files: &[
            ("m.ex", "defmodule M do\n  def f, do: :ok\nend\n"),
            ("n.ex", "defmodule N do\n  def f, do: :ok\nend\n"),
            (
                "main.ex",
                "defmodule Main do\n\
                 \x20 def a do\n    alias M, as: X\n    X.f()\n  end\n\
                 \x20 def b do\n    alias N, as: X\n    X.f()\n  end\n\
                 \x20 def c do\n    import M\n    f()\n  end\n\
                 \x20 def d do\n    f()\n  end\nend\n",
            ),
        ],
        expect: &[
            ("Main::a", "m.ex"),
            ("Main::b", "n.ex"),
            ("Main::c", "m.ex"),
        ],
        forbid: &[("Main::a", "n.ex"), ("Main::b", "m.ex")],
        guess_only: &[("Main::d", "m.ex"), ("Main::d", "n.ex")],
    },
    Row {
        lang: "javascript",
        files: &[
            ("m.js", "function f() {}\nmodule.exports = { f };\n"),
            ("n.js", "function f() {}\nmodule.exports = { f };\n"),
            (
                "main.js",
                "function a() {\n  const x = require('./m');\n  x.f();\n}\n\
                 function b() {\n  var x = require('./n');\n  x.f();\n}\n",
            ),
        ],
        expect: &[("a", "m.js"), ("b", "n.js")],
        forbid: &[("a", "n.js"), ("b", "m.js")],
        guess_only: &[],
    },
    Row {
        lang: "typescript",
        files: &[
            ("m.ts", "export function f() {}\n"),
            ("n.ts", "export function f() {}\n"),
            (
                "main.ts",
                "function a() {\n  const x = require('./m');\n  x.f();\n}\n\
                 function b() {\n  const x = require('./n');\n  x.f();\n}\n",
            ),
        ],
        expect: &[("a", "m.ts"), ("b", "n.ts")],
        forbid: &[("a", "n.ts"), ("b", "m.ts")],
        guess_only: &[],
    },
    Row {
        lang: "lua",
        files: &[
            ("m.lua", "local M = {}\nfunction M.f() end\nreturn M\n"),
            ("n.lua", "local N = {}\nfunction N.f() end\nreturn N\n"),
            (
                "main.lua",
                "function a()\n  local x = require(\"m\")\n  x.f()\nend\n\
                 function b()\n  local x = require(\"n\")\n  x.f()\nend\n",
            ),
        ],
        expect: &[("a", "m.lua"), ("b", "n.lua")],
        forbid: &[("a", "n.lua"), ("b", "m.lua")],
        guess_only: &[],
    },
    Row {
        lang: "ocaml",
        files: &[
            ("m.ml", "let f () = ()\n"),
            ("n.ml", "let f () = ()\n"),
            (
                "main.ml",
                "let a () = let open M in f ()\n\
                 let b () = let open N in f ()\n\
                 let c () = f ()\n\
                 let d () = M.(f ())\n\
                 let e () = N.(f ())\n",
            ),
        ],
        expect: &[("a", "m.ml"), ("b", "n.ml"), ("d", "m.ml"), ("e", "n.ml")],
        forbid: &[("a", "n.ml"), ("b", "m.ml"), ("d", "n.ml"), ("e", "m.ml")],
        guess_only: &[("c", "m.ml"), ("c", "n.ml")],
    },
    Row {
        lang: "cpp",
        files: &[(
            "main.cpp",
            "namespace aa { namespace m { void f() {} } }\n\
             namespace bb { namespace n { void f() {} } }\n\
             void a() { namespace x = aa::m; x::f(); }\n\
             void b() { namespace x = bb::n; x::f(); }\n\
             void c() { x::f(); }\n",
        )],
        expect: &[("a", "aa::m::f"), ("b", "bb::n::f")],
        forbid: &[("b", "aa::m::f")],
        guess_only: &[("c", "aa::m::f"), ("c", "bb::n::f")],
    },
    Row {
        lang: "fortran",
        files: &[
            (
                "mods.f90",
                "module m\ncontains\n  subroutine f()\n  end subroutine f\nend module m\n\
                 module n\ncontains\n  subroutine f()\n  end subroutine f\nend module n\n",
            ),
            (
                "main.f90",
                "module main\ncontains\n\
                 \x20 subroutine a()\n    use m\n    call f()\n  end subroutine a\n\
                 \x20 subroutine b()\n    use n\n    call f()\n  end subroutine b\n\
                 \x20 subroutine c()\n    call f()\n  end subroutine c\n\
                 end module main\n",
            ),
        ],
        expect: &[("main::a", "m::f"), ("main::b", "n::f")],
        forbid: &[("main::b", "m::f")],
        guess_only: &[("main::c", "m::f"), ("main::c", "n::f")],
    },
    Row {
        lang: "zig",
        files: &[
            ("m.zig", "pub fn f() void {}\n"),
            ("n.zig", "pub fn f() void {}\n"),
            (
                "main.zig",
                "fn a() void {\n    const x = @import(\"m.zig\");\n    x.f();\n}\n\
                 fn b() void {\n    const x = @import(\"n.zig\");\n    x.f();\n}\n",
            ),
        ],
        expect: &[("a", "m.zig"), ("b", "n.zig")],
        forbid: &[("a", "n.zig"), ("b", "m.zig")],
        guess_only: &[],
    },
    Row {
        lang: "powershell",
        files: &[
            ("m.ps1", "function Get-F { }\n"),
            (
                "main.ps1",
                "function A {\n  . ./m.ps1\n  Get-F\n}\nfunction C {\n  Get-F\n}\n",
            ),
        ],
        expect: &[("A", "m.ps1")],
        forbid: &[],
        guess_only: &[("C", "m.ps1")],
    },
    Row {
        lang: "lean",
        files: &[
            (
                "M.lean",
                "namespace M\ndef f (x : Nat) : Nat := x\nend M\n\
                 namespace N\ndef f (x : Nat) : Nat := x\nend N\n",
            ),
            (
                "Main.lean",
                // Another file's declarations are in scope through `import`.
                "import M\nopen M in\ndef a (x : Nat) : Nat := f x\n\
                 open N in\ndef b (x : Nat) : Nat := f x\n\
                 def c (x : Nat) : Nat := f x\n",
            ),
        ],
        expect: &[("a", "M.f"), ("b", "N.f")],
        forbid: &[("a", "N.f"), ("b", "M.f")],
        guess_only: &[("c", "M.f"), ("c", "N.f")],
    },
    // An `x = require('m')` assignment writes the innermost binding of
    // `x`: a function's local (`let x;`) holds the import in the local's
    // scope only; a module-level `g` holds it file-wide.
    Row {
        lang: "javascript",
        files: &[
            ("m.js", "function f() {}\nmodule.exports = { f };\n"),
            ("n.js", "function f() {}\nmodule.exports = { f };\n"),
            (
                "main.js",
                "let g;\n\
                 function a() {\n  let x;\n  try { x = require('./m'); } catch (e) {}\n  x.f();\n}\n\
                 function b() {\n  let x;\n  x = require('./n');\n  x.f();\n}\n\
                 function c() {\n  g = require('./m');\n}\n\
                 function d() {\n  g.f();\n}\n",
            ),
        ],
        expect: &[("a", "m.js"), ("b", "n.js"), ("d", "m.js")],
        forbid: &[("a", "n.js"), ("b", "m.js"), ("d", "n.js")],
        guess_only: &[],
    },
    Row {
        lang: "typescript",
        files: &[
            ("m.ts", "export function f() {}\n"),
            ("n.ts", "export function f() {}\n"),
            (
                "main.ts",
                "let g: any;\n\
                 function a() {\n  let x: any;\n  x = require('./m');\n  x.f();\n}\n\
                 function b() {\n  let x: any;\n  x = require('./n');\n  x.f();\n}\n\
                 function c() {\n  g = require('./n');\n}\n\
                 function d() {\n  g.f();\n}\n",
            ),
        ],
        expect: &[("a", "m.ts"), ("b", "n.ts"), ("d", "n.ts")],
        forbid: &[("a", "n.ts"), ("b", "m.ts"), ("d", "m.ts")],
        guess_only: &[],
    },
    // A class-body import is the class namespace's: its methods do not
    // see it, so they reach the module-level import.
    Row {
        lang: "python",
        files: &[
            ("m.py", "def f(): pass\n"),
            ("n.py", "def f(): pass\n"),
            (
                "main.py",
                "from n import f\n\
                 class C:\n    from m import f\n    def meth(self):\n        f()\n\
                 def top():\n    f()\n",
            ),
        ],
        expect: &[("main.C.meth", "n.py"), ("main.top", "n.py")],
        forbid: &[("main.C.meth", "m.py"), ("main.top", "m.py")],
        guess_only: &[],
    },
    // F#: an `open` in a nested module is that module's; one under one of
    // several namespaces is that namespace's.
    Row {
        lang: "fsharp",
        files: &[
            ("m.fs", "module M\nlet f () = ()\n"),
            ("n.fs", "module N\nlet f () = ()\n"),
            (
                "main.fs",
                "module Main\n\
                 module Inner1 =\n    open M\n    let a () = f ()\n\
                 module Inner2 =\n    open N\n    let b () = f ()\n\
                 let c () = f ()\n",
            ),
            (
                "spaces.fs",
                "namespace A\nopen M\nmodule X =\n    let a () = f ()\n\
                 namespace B\nopen N\nmodule Y =\n    let b () = f ()\n",
            ),
        ],
        expect: &[
            ("Main.Inner1.a", "m.fs"),
            ("Main.Inner2.b", "n.fs"),
            ("A.X.a", "m.fs"),
            ("B.Y.b", "n.fs"),
        ],
        forbid: &[
            ("Main.Inner1.a", "n.fs"),
            ("Main.Inner2.b", "m.fs"),
            ("A.X.a", "n.fs"),
            ("B.Y.b", "m.fs"),
        ],
        guess_only: &[("Main.c", "m.fs"), ("Main.c", "n.fs")],
    },
    // Lean: an `open` inside `section … end` or `namespace … end` holds
    // until that `end`.
    Row {
        lang: "lean",
        files: &[
            (
                "M.lean",
                "namespace M\ndef f (x : Nat) : Nat := x\nend M\n\
                 namespace N\ndef f (x : Nat) : Nat := x\nend N\n",
            ),
            (
                "Main.lean",
                "import M\nsection\nopen M\ndef a (x : Nat) : Nat := f x\nend\n\
                 namespace Foo\nopen N\ndef b (x : Nat) : Nat := f x\nend Foo\n\
                 def c (x : Nat) : Nat := f x\n",
            ),
        ],
        expect: &[("a", "M.f"), ("Foo.b", "N.f")],
        forbid: &[("a", "N.f"), ("Foo.b", "M.f")],
        guess_only: &[("c", "M.f"), ("c", "N.f")],
    },
    // Zig: two blocks binding one name to different imports, each followed
    // through its own binding (a path through the imported file).
    Row {
        lang: "zig",
        files: &[
            (
                "m.zig",
                "pub fn f() void {}\npub const sub = @import(\"ms.zig\");\n",
            ),
            (
                "n.zig",
                "pub fn f() void {}\npub const sub = @import(\"ns.zig\");\n",
            ),
            ("ms.zig", "pub fn g() void {}\n"),
            ("ns.zig", "pub fn g() void {}\n"),
            (
                "main.zig",
                "fn a() void {\n    const x = @import(\"m.zig\");\n    x.sub.g();\n}\n\
                 fn b() void {\n    const x = @import(\"n.zig\");\n    x.sub.g();\n}\n",
            ),
        ],
        expect: &[("a", "ms.zig"), ("b", "ns.zig")],
        forbid: &[("a", "ns.zig"), ("b", "ms.zig")],
        guess_only: &[],
    },
    // C#: a `using` under one of several namespaces is that namespace's.
    Row {
        lang: "csharp",
        files: &[
            (
                "m.cs",
                "namespace M { public static class U { public static void F() {} } }\n",
            ),
            (
                "n.cs",
                "namespace N { public static class U { public static void F() {} } }\n",
            ),
            (
                "main.cs",
                "namespace A {\n  using M;\n  class X { void a() { U.F(); } }\n}\n\
                 namespace B {\n  using N;\n  class Y { void b() { U.F(); } }\n}\n",
            ),
        ],
        expect: &[("A.X.a", "m.cs"), ("B.Y.b", "n.cs")],
        forbid: &[("A.X.a", "n.cs"), ("B.Y.b", "m.cs")],
        guess_only: &[],
    },
    // PHP: a `use` under one of several namespaces is that namespace's.
    Row {
        lang: "php",
        files: &[
            ("m.php", "<?php\nnamespace M;\nfunction f() {}\n"),
            ("n.php", "<?php\nnamespace N;\nfunction f() {}\n"),
            (
                "main.php",
                "<?php\nnamespace A;\nuse function M\\f;\nfunction a() { f(); }\n\
                 namespace B;\nuse function N\\f;\nfunction b() { f(); }\n",
            ),
            (
                "braced.php",
                "<?php\nnamespace C {\nuse function M\\f;\nfunction c() { f(); }\n}\n\
                 namespace D {\nuse function N\\f;\nfunction d() { f(); }\n}\n",
            ),
        ],
        expect: &[
            ("a", "m.php"),
            ("b", "n.php"),
            ("c", "m.php"),
            ("d", "n.php"),
        ],
        forbid: &[
            ("a", "n.php"),
            ("b", "m.php"),
            ("c", "n.php"),
            ("d", "m.php"),
        ],
        guess_only: &[],
    },
    // QL: an `import` inside `module M { … }` is that module's.
    Row {
        lang: "ql",
        files: &[
            ("m.qll", "predicate f() { any() }\n"),
            ("n/n.qll", "predicate f() { any() }\n"),
            (
                "main.ql",
                "module A {\n  import m\n  predicate a() { f() }\n}\n\
                 module B {\n  import n.n\n  predicate b() { f() }\n}\n\
                 predicate c() { f() }\n",
            ),
        ],
        expect: &[("main::A::a", "m.qll"), ("main::B::b", "n.qll")],
        forbid: &[
            ("main::A::a", "n.qll"),
            ("main::B::b", "m.qll"),
            ("main::c", "m.qll"),
            ("main::c", "n.qll"),
        ],
        guess_only: &[],
    },
    // Perl: a `use` imports into the package in force, up to the next
    // `package` statement or the end of a `package P { … }` block; a
    // block package does not end the package around it.
    Row {
        lang: "perl",
        files: &[
            (
                "M.pm",
                "package M;\nuse Exporter qw(import);\nour @EXPORT_OK = qw(f);\nsub f { 1 }\n1;\n",
            ),
            (
                "N.pm",
                "package N;\nuse Exporter qw(import);\nour @EXPORT_OK = qw(f);\nsub f { 1 }\n1;\n",
            ),
            (
                "main.pl",
                "package A;\nuse M qw(f);\nsub a { f(); }\n\
                 package B;\nuse N qw(f);\nsub b { f(); }\n\
                 package C {\nuse M qw(f);\nsub c { f(); }\n}\n\
                 package D;\nuse N qw(f);\nsub d { f(); }\n1;\n",
            ),
        ],
        expect: &[
            ("A::a", "M.pm"),
            ("B::b", "N.pm"),
            ("C::c", "M.pm"),
            ("D::d", "N.pm"),
        ],
        forbid: &[
            ("A::a", "N.pm"),
            ("B::b", "M.pm"),
            ("C::c", "N.pm"),
            ("D::d", "M.pm"),
        ],
        guess_only: &[],
    },
    // Clojure: a file declaring two namespaces; each `ns` form's
    // `:refer` holds until the next.
    Row {
        lang: "clojure",
        files: &[
            ("m.clj", "(ns m)\n(defn f [] 1)\n"),
            ("n.clj", "(ns n)\n(defn f [] 1)\n"),
            (
                "main.clj",
                "(ns a (:require [m :refer [f]]))\n(defn ga [] (f))\n\
                 (ns b (:require [n :refer [f]]))\n(defn gb [] (f))\n",
            ),
        ],
        expect: &[("a/ga", "m.clj"), ("b/gb", "n.clj")],
        forbid: &[("a/ga", "n.clj"), ("b/gb", "m.clj")],
        guess_only: &[],
    },
    // A second `ns` form naming the same namespace re-enters it: its
    // aliases still hold.
    Row {
        lang: "clojure",
        files: &[
            ("m.clj", "(ns m)\n(defn f [] 1)\n"),
            (
                "main.clj",
                "(ns a (:require [m :as mm]))\n(ns a)\n(defn ga [] (mm/f))\n",
            ),
        ],
        expect: &[("a/ga", "m.clj")],
        forbid: &[],
        guess_only: &[],
    },
];

fn hits(
    got: &[(String, String, String, String)],
    src: &str,
    dst: &str,
    high_only: bool,
) -> bool {
    got.iter().any(|(s, d, path, conf)| {
        s == src
            && (!high_only || conf == "high")
            && (d == dst
                || Path::new(path)
                    .file_name()
                    .is_some_and(|n| n.to_string_lossy() == dst))
    })
}

fn check(row: &Row) -> Result<(), String> {
    let tmp = TempDir::new().unwrap();
    for (name, body) in row.files {
        write(tmp.path(), name, body);
    }
    let got = edges(tmp.path());
    let mut errs = Vec::new();
    for (src, dst) in row.expect {
        if !hits(&got, src, dst, false) {
            errs.push(format!("missing {src} -> {dst}"));
        }
    }
    for (src, dst) in row.forbid {
        if hits(&got, src, dst, false) {
            errs.push(format!("unexpected {src} -> {dst}"));
        }
    }
    for (src, dst) in row.guess_only {
        if hits(&got, src, dst, true) {
            errs.push(format!("certain {src} -> {dst} with no import in scope"));
        }
    }
    if errs.is_empty() {
        Ok(())
    } else {
        Err(format!("{}: {} — got {:?}", row.lang, errs.join("; "), got))
    }
}

#[test]
fn every_language_scopes_a_function_local_import_to_its_function() {
    let failures: Vec<String> = ROWS.iter().filter_map(|r| check(r).err()).collect();
    assert!(
        failures.is_empty(),
        "{} of {} languages failed:\n{}",
        failures.len(),
        ROWS.len(),
        failures.join("\n")
    );
}

#[test]
fn every_registered_language_has_a_row_or_a_reason() {
    let reg = cgg_lang::PluginRegistry::with_v1_plugins();
    let missing: Vec<&str> = reg
        .all()
        .iter()
        .map(|p| p.id())
        .filter(|id| {
            !ROWS.iter().any(|r| r.lang == *id)
                && !SCOPED_IMPORTS_NA.iter().any(|(l, _)| l == id)
        })
        .collect();
    assert!(missing.is_empty(), "no scoped-imports row for: {missing:?}");
}

/// The audit reads a function-local import only at the sites it is
/// visible at: the stdlib/external buckets (`import os as q` in `a`
/// makes `q.getcwd()` stdlib in `a`, not in `b`) and the
/// unresolved-by-module tally (`requests` in `a`, `httpx` in `b`, nothing
/// in `c`).
#[test]
fn the_audit_reads_a_scoped_import_only_where_it_is_visible() {
    let tmp = tempfile::TempDir::new().unwrap();
    write(
        tmp.path(),
        "m.py",
        "def a():\n    import os as q\n    q.getcwd()\n\
         def b():\n    q.getcwd()\n\
         def c():\n    import requests\n    requests.get('u')\n\
         def d():\n    import httpx as requests\n    requests.get('u')\n\
         def e():\n    requests.get('u')\n",
    );
    let out_dir = tempfile::TempDir::new().unwrap();
    let out = out_dir.path().join("g.json");
    let run = Command::cargo_bin("cgg")
        .unwrap()
        .arg(tmp.path())
        .args(["-t", "json", "-q", "-o"])
        .arg(&out)
        .output()
        .unwrap();
    assert!(
        run.status.success(),
        "{}",
        String::from_utf8_lossy(&run.stderr)
    );
    let audit: serde_json::Value = serde_json::from_slice(
        &fs::read(out_dir.path().join("g.json.audit.json")).unwrap(),
    )
    .unwrap();
    let events = audit.as_array().unwrap();
    let lines = |bucket: &str| -> Vec<u64> {
        events
            .iter()
            .filter(|e| e["event"] == "file_analyzed")
            .flat_map(|e| {
                let r = if e["record"].is_object() {
                    &e["record"]
                } else {
                    e
                };
                r[bucket].as_array().cloned().unwrap_or_default()
            })
            .filter(|c| c["name"] == "getcwd")
            .map(|c| c["site_line"].as_u64().unwrap())
            .collect()
    };
    assert_eq!(lines("stdlib_calls"), [3], "{audit}");
    assert!(!lines("external_calls").is_empty(), "{audit}");
    let modules: Vec<(String, u64)> = events
        .iter()
        .filter(|e| e["event"] == "unresolved_by_module")
        .flat_map(|e| e["modules"].as_array().cloned().unwrap_or_default())
        .map(|m| {
            (
                m["module"].as_str().unwrap().to_string(),
                m["count"].as_u64().unwrap(),
            )
        })
        .collect();
    for (module, count) in [("requests", 1), ("httpx", 1)] {
        assert!(
            modules.contains(&(module.to_string(), count)),
            "{module}: {modules:?}"
        );
    }
}
