//! End-to-end resolution of the smaller languages: what each call binds,
//! at which confidence, and what must stay unbound.

use std::fs;
use std::process::Command;

use assert_cmd::prelude::*;
use tempfile::TempDir;

struct Run {
    names: Vec<String>,
    /// `caller -> callee confidence @file-stem-of-callee`, sorted.
    edges: Vec<String>,
    /// Names of the unresolved sites, as written, sorted.
    unresolved: Vec<String>,
    /// Qualified names reported dead at any confidence, sorted.
    dead: Vec<String>,
}

fn run(files: &[(&str, &str)]) -> Run {
    run_with(files, &[])
}

fn run_with(files: &[(&str, &str)], extra: &[&str]) -> Run {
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
    let callables = g["callables"].as_object().unwrap();
    let mut names: Vec<String> = callables
        .values()
        .map(|c| s(&c["qualified_name"]))
        .collect();
    let mut edges: Vec<String> = g["edges"]
        .as_array()
        .unwrap()
        .iter()
        .map(|e| {
            let dst = &callables[e["dst"].as_str().unwrap()];
            let path = s(&g["files"][dst["file"].as_str().unwrap()]["path"]);
            format!(
                "{} -> {} {} @{}",
                s(&callables[e["src"].as_str().unwrap()]["qualified_name"]),
                s(&dst["qualified_name"]),
                s(&e["confidence"]),
                path.rsplit(['/', '.']).nth(1).unwrap()
            )
        })
        .collect();
    let mut unresolved: Vec<String> = g["unresolved"]
        .as_array()
        .unwrap()
        .iter()
        .map(|u| s(&u["name"]))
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
    for v in [&mut names, &mut edges, &mut unresolved, &mut dead] {
        v.sort();
    }
    Run {
        names,
        edges,
        unresolved,
        dead,
    }
}

// --- Fortran -----------------------------------------------------------

/// Names ignore case, across files and in `only` lists and renames; the
/// graph shows each definition as its file spells it. A local array hides
/// the module function, the module a scope `use`s decides between two
/// procedures spelled differently, and a library's routine binds nothing.
#[test]
fn fortran_names_ignore_case() {
    let r = run(&[
        (
            "a.f90",
            "module A_Mod\ncontains\nsubroutine Work()\nend subroutine\nreal function Area(x)\nreal :: x\narea = x\nend function\nend module\n",
        ),
        (
            "b.f90",
            "module b_mod\ncontains\nsubroutine WORK()\nend subroutine\nend module\n",
        ),
        (
            "c.f90",
            "subroutine uses_a()\nuse A_MOD\ncall work()\nprint *, AREA(1.0)\ncall MPI_Foo()\nend subroutine\n\
             subroutine uses_b()\nuse B_Mod, only: Work\nreal :: Area(3)\nCALL WORK()\nprint *, AREA(1)\nend subroutine\n\
             subroutine renamed()\nuse a_mod, W2 => WORK\ncall w2()\nend subroutine\n",
        ),
    ]);
    assert_eq!(
        r.edges,
        [
            "renamed -> A_Mod::Work high @a",
            "uses_a -> A_Mod::Area high @a",
            "uses_a -> A_Mod::Work high @a",
            "uses_b -> b_mod::WORK high @b",
        ]
    );
    // Unbound sites keep the spelling of the call.
    assert_eq!(r.unresolved, ["AREA"]);
}

/// Two procedures spelled alike but for case, neither in scope through a
/// `use` naming its module: never one of them at `high`.
#[test]
fn fortran_case_variants_are_two_candidates() {
    let r = run(&[
        ("a.f90", "subroutine Solve()\nend subroutine\n"),
        ("b.f90", "subroutine SOLVE()\nend subroutine\n"),
        (
            "c.f90",
            "subroutine go()\nuse other\ncall solve()\nend subroutine\n",
        ),
    ]);
    assert!(
        !r.edges.iter().any(|e| e.contains(" high ")),
        "{:?}",
        r.edges
    );
}

/// A program unit after `end module` is not a member of the module, and
/// still reaches what it `use`s.
#[test]
fn fortran_module_name_ends_with_the_module() {
    let r = run(&[(
        "m.f90",
        "module Shapes\ncontains\nsubroutine Foo()\nend subroutine\nend module\n\
         program main_prog\nuse shapes\ncall FOO()\nend program\n\
         subroutine outside()\nend subroutine\n",
    )]);
    assert_eq!(r.names, ["Shapes::Foo", "main_prog", "outside"]);
    assert_eq!(r.edges, ["main_prog -> Shapes::Foo high @m"]);
}

// --- CMake -------------------------------------------------------------

/// Command names ignore case: calls of a function or macro bind whatever
/// case either is written in, top-level calls root it, and a same-named
/// function of a file nothing includes is not it.
#[test]
fn cmake_command_names_ignore_case() {
    let r = run(&[
        (
            "CMakeLists.txt",
            "include(Helpers.cmake)\nTop_Only()\n\
             function(caller)\n  my_HELPER()\n  Add_Library(x)\n  Unknown_Thing()\n  dup()\nendfunction()\nCALLER()\n",
        ),
        (
            "Helpers.cmake",
            "function(My_Helper)\nendfunction()\nmacro(TOP_ONLY)\nendmacro()\n\
             function(Dup)\nendfunction()\nfunction(dead_one)\nendfunction()\n",
        ),
        ("other/x.cmake", "function(DUP)\nendfunction()\n"),
    ]);
    assert_eq!(
        r.edges,
        [
            "caller -> Dup high @Helpers",
            "caller -> My_Helper high @Helpers",
        ]
    );
    assert_eq!(r.dead, ["DUP", "dead_one"]);
}

// --- Starlark ----------------------------------------------------------

/// A function handed to `rule(…)`, kept in a table or returned is named as
/// a value: its own file's (or the loaded one's), never the same-named
/// function of a file that is not loaded, nor one a parameter hides.
#[test]
fn starlark_function_values_are_references() {
    let files = [
        (
            "a.bzl",
            "load(\"//:b.bzl\", \"loaded_impl\")\n\
             def _impl(ctx):\n    pass\n\
             def helper():\n    pass\n\
             def shadowed(only_param):\n    foo(x = only_param)\n\
             def only_param():\n    pass\n\
             def make():\n    return struct(cb = helper)\n\
             r = rule(implementation = _impl)\n\
             s = rule(implementation = loaded_impl)\n\
             make()\n",
        ),
        (
            "b.bzl",
            "def loaded_impl(ctx):\n    pass\ndef _impl(ctx):\n    pass\n",
        ),
        ("BUILD", ""),
    ];
    let r = run(&files);
    assert_eq!(r.dead, ["_impl", "only_param", "shadowed"]);
    // References, so in the graph only when asked for.
    assert!(r.edges.is_empty(), "{:?}", r.edges);
    let r = run_with(&files, &["--reference-edges"]);
    assert_eq!(r.edges, ["make -> helper medium @a"]);
}

// --- Solidity ----------------------------------------------------------

/// A modifier in a function's header is called by it, found up the
/// contract's bases; `fallback` and `receive` are functions and entries.
/// Importing a file does not bring its contracts' modifiers into scope, an
/// unrelated contract's same-named modifier is never the callee, and a
/// library's is reached through the library.
#[test]
fn solidity_modifiers_fallback_and_receive() {
    let r = run(&[
        (
            "Ext.sol",
            "contract Ext { modifier onlyOwner() { _check(); _; } function _check() internal {} }\n",
        ),
        (
            "Main.sol",
            "import \"./Ext.sol\";\n\
             library L { modifier m() { _; } }\n\
             contract Main is Ext {\n\
               modifier lock { _; }\n\
               constructor(uint y) onlyOwner {}\n\
               function f() internal onlyOwner lock L.m() missing {}\n\
               fallback() external { f(); }\n\
               receive() external payable lock {}\n\
             }\n\
             contract Outside is Unknown { function k() internal onlyOwner { _check(); } }\n",
        ),
        (
            "Other.sol",
            "contract Other { modifier onlyOwner() { _; } }\n",
        ),
    ]);
    let calls: Vec<&String> = r
        .edges
        .iter()
        .filter(|e| !e.contains("<framework-entry>"))
        .collect();
    assert_eq!(
        calls,
        [
            "Ext.onlyOwner -> Ext._check high @Ext",
            "Main.constructor -> Ext.onlyOwner high @Ext",
            "Main.f -> Ext.onlyOwner high @Ext",
            "Main.f -> L.m high @Main",
            "Main.f -> Main.lock high @Main",
            "Main.fallback -> Main.f high @Main",
            "Main.receive -> Main.lock high @Main",
        ]
    );
    for entry in ["fallback", "receive"] {
        assert!(
            r.edges
                .iter()
                .any(|e| e.ends_with(&format!("-> Main.{entry} low @Main"))),
            "{:?}",
            r.edges
        );
    }
}

// --- Zig ---------------------------------------------------------------

/// A call through `self`, a type, `@This()`, a nested container and a
/// struct a type function returns reaches that container's function and no
/// other of the name, `high`.
#[test]
fn zig_members_are_called_through_their_container() {
    let r = run(&[
        (
            "main.zig",
            "const other = @import(\"other.zig\");\n\
             pub const Point = struct {\n\
             \x20   const Self = @This();\n\
             \x20   pub fn init() Point { return .{}; }\n\
             \x20   pub fn scale(self: *Self) void { self.norm(); Self.norm(self); @This().norm(self); }\n\
             \x20   fn norm(self: *Self) void { _ = self; }\n\
             \x20   pub const Inner = struct {\n\
             \x20       pub fn go(self: *Inner) void { self.norm(); }\n\
             \x20       fn norm(self: *@This()) void { _ = self; }\n\
             \x20   };\n\
             };\n\
             pub fn List(comptime T: type) type {\n\
             \x20   return struct {\n\
             \x20       const Self = @This();\n\
             \x20       pub fn append(self: *Self, v: T) void { _ = v; self.norm(); }\n\
             \x20       fn norm(self: anytype) void { _ = self; }\n\
             \x20   };\n\
             }\n\
             const Action = struct {\n\
             \x20   fn run(self: *Point) void { self.norm(); }\n\
             \x20   fn norm() void {}\n\
             };\n\
             pub fn main() void {\n\
             \x20   var p = Point.init();\n\
             \x20   p.scale();\n\
             \x20   var i = Point.Inner{};\n\
             \x20   i.go();\n\
             \x20   var q = other.Point.init();\n\
             \x20   q.absent();\n\
             \x20   const S = struct { fn cb() void {} };\n\
             \x20   S.cb();\n\
             \x20   Action.run(&p);\n\
             }\n",
        ),
        (
            "other.zig",
            "pub const Point = struct {\n\
             \x20   pub fn init() Point { return .{}; }\n\
             \x20   pub fn norm(self: Point) void { _ = self; }\n\
             };\n\
             pub fn absent() void {}\n",
        ),
    ]);
    let calls: Vec<&String> = r
        .edges
        .iter()
        .filter(|e| !e.contains("<framework-entry>"))
        .collect();
    assert_eq!(
        calls,
        [
            "Action.run -> Point.norm high @main",
            "List.append -> List.norm high @main",
            "Point.Inner.go -> Point.Inner.norm high @main",
            "Point.scale -> Point.norm high @main",
            "Point.scale -> Point.norm high @main",
            "Point.scale -> Point.norm high @main",
            "main -> Action.run high @main",
            "main -> Point.Inner.go high @main",
            "main -> Point.init high @main",
            "main -> Point.init high @other",
            "main -> Point.scale high @main",
            "main -> main.S.cb high @main",
        ]
    );
}

/// Two blocks each declaring a struct of one name: a call binds the one of
/// its own block. A type that is only decided at compile time (`const W =
/// if (c) a.W else b.W;`) is a same-named one at most, never `high`.
#[test]
fn zig_same_named_containers_are_told_apart() {
    let r = run(&[
        (
            "t.zig",
            "test \"a\" { const H = struct { const Self = @This();\n\
             \x20   fn hit(self: *Self) void { self.rec(); }\n\
             \x20   fn rec(self: *Self) void { _ = self; } }; _ = H; }\n\
             test \"b\" { const H = struct { const Self = @This();\n\
             \x20   fn hit2(self: *Self) void { self.rec(); }\n\
             \x20   fn rec(self: *Self) void { _ = self; } }; _ = H; }\n",
        ),
        (
            "u.zig",
            "const m = @import(\"m.zig\");\n\
             const Worker = if (m.fast) m.A else m.B;\n\
             pub fn main() void { _ = Worker.init(); }\n",
        ),
        (
            "pool.zig",
            "pub const Worker = struct { pub fn init() void {} };\n",
        ),
        ("m.zig", "pub const fast = true;\n"),
    ]);
    let of = |src: &str| -> Vec<&String> {
        r.edges.iter().filter(|e| e.starts_with(src)).collect()
    };
    assert_eq!(of("H.hit ->"), ["H.hit -> H.rec high @t"]);
    assert_eq!(of("H.hit2 ->"), ["H.hit2 -> H.rec high @t"]);
    assert!(
        !of("main ->").iter().any(|e| e.contains(" high ")),
        "{:?}",
        r.edges
    );
}

/// VHDL: an entity reaches its architectures, an architecture what it
/// instantiates, in whatever case it is written; nothing outside the tree
/// is matched by name.
#[test]
fn vhdl_instances_reach_their_entities() {
    let r = run(&[
        (
            "sub.vhd",
            "entity Sub is port (a : in bit); end entity;\n\
             architecture rtl of sub is begin end architecture;\n",
        ),
        (
            "two.vhd",
            "entity two is port (a : in bit); end entity;\n\
             architecture sim of two is begin end architecture;\n\
             architecture syn of two is begin end architecture;\n",
        ),
        (
            "cfg.vhd",
            "configuration c of two is for sim end for; end configuration;\n",
        ),
        (
            "tb.vhd",
            "library ieee, vendor;\n\
             entity tb is end entity;\n\
             architecture t of tb is\n\
               component SUB is port (a : in bit); end component;\n\
               component ghost is port (a : in bit); end component;\n\
             begin\n\
               u0 : sub port map (a => '0');\n\
               u1 : entity WORK.two(sim) port map (a => '0');\n\
               u2 : ghost port map (a => '0');\n\
               u3 : entity vendor.two port map (a => '0');\n\
               u4 : entity ieee.sub port map (a => '0');\n\
               u5 : configuration work.c port map (a => '0');\n\
             end architecture;\n",
        ),
    ]);
    assert_eq!(
        r.edges,
        [
            "Sub -> sub.rtl high @sub",
            "tb -> tb.t high @tb",
            "tb.t -> Sub high @sub",
            "tb.t -> two high @two",
            "tb.t -> two high @two",
            "tb.t -> two medium @two",
            "two -> two.sim medium @two",
            "two -> two.syn medium @two",
        ]
    );
    assert!(r.dead.is_empty(), "{:?}", r.dead);
}

/// VHDL: a call is looked up from its process outward, then in the used
/// packages; an array of the name hides the function, and overloads are
/// told apart by their arguments.
#[test]
fn vhdl_calls_are_looked_up_by_scope() {
    let pkg = |name: &str, body: &str| {
        format!(
            "package {name} is\n\
             function dbl(x : integer) return integer;\n\
             end package;\n\
             package body {name} is\n\
             function dbl(x : integer) return integer is begin return {body}; end;\n\
             function hidden(x : integer) return integer is begin return x; end;\n\
             end package body;\n"
        )
    };
    let (a, b) = (pkg("pa", "hidden(x)"), pkg("pb", "x"));
    let r = run(&[
        ("pa.vhd", &a),
        ("pb.vhd", &b),
        (
            "top.vhd",
            "use work.pa.all;\n\
             entity top is end entity;\n\
             architecture rtl of top is\n\
               type t_arr is array (0 to 3) of integer;\n\
               procedure p(x : integer) is begin null; end;\n\
               procedure p(x, y : integer) is begin null; end;\n\
               procedure unused is begin null; end;\n\
             begin\n\
               p1 : process\n\
                 procedure loc is begin null; end;\n\
               begin\n\
                 LOC;\n\
                 p(DBL(1));\n\
                 p(1, y => work.pb.dbl(2));\n\
                 nowhere(3);\n\
                 p(hidden(1));\n\
               end process;\n\
               p2 : process\n\
                 variable dbl : t_arr;\n\
               begin\n\
                 dbl(1) := dbl(2);\n\
               end process;\n\
             end architecture;\n",
        ),
    ]);
    assert_eq!(
        r.edges,
        [
            "pa.dbl -> pa.hidden high @pa",
            "top -> top.rtl high @top",
            "top.rtl.p1 -> pa.dbl high @pa",
            "top.rtl.p1 -> pb.dbl high @pb",
            "top.rtl.p1 -> top.rtl.p high @top",
            "top.rtl.p1 -> top.rtl.p high @top",
            "top.rtl.p1 -> top.rtl.p high @top",
            "top.rtl.p1 -> top.rtl.p1.loc high @top",
        ]
    );
    assert_eq!(r.dead, ["pb.hidden", "top.rtl.unused"]);
}

/// Zig: a value of a type function's instance is typed by the container
/// that function returns, however the instance is written.
#[test]
fn zig_generic_instances_are_typed() {
    let r = run(&[
        (
            "m.zig",
            "pub fn List(comptime T: type) type {\n\
             \x20   const Helper = struct { pub fn append(_: *@This()) void {} };\n\
             \x20   _ = Helper;\n\
             \x20   return struct {\n\
             \x20       const Self = @This();\n\
             \x20       pub fn init() Self { return .{}; }\n\
             \x20       pub fn append(self: *Self, x: T) void { _ = self; _ = x; }\n\
             \x20   };\n\
             }\n\
             pub fn Fwd(comptime T: type) type { return List(T); }\n\
             pub fn make() !List(u8) { return .{}; }\n\
             pub const Op = struct { pub fn only(_: *@This()) void {} };\n\
             pub fn Two(comptime T: type) type {\n\
             \x20   if (T == u8) return struct { pub fn go(_: *@This()) void {} };\n\
             \x20   return struct { pub fn go(_: *@This()) void {} };\n\
             }\n",
        ),
        (
            "a.zig",
            "const m = @import(\"m.zig\");\n\
             const std = @import(\"std\");\n\
             const Bytes = m.List(u8);\n\
             fn literal() void { var l = m.List(u8){}; l.append(1); }\n\
             fn made() void { var l = m.List(u8).init(); l.append(1); }\n\
             fn alias() void { var l: Bytes = .{}; l.append(1); }\n\
             fn alias_literal() void { var l = Bytes{}; l.append(1); }\n\
             fn alias_made() void { var l = Bytes.init(); l.append(1); }\n\
             fn local() void { const L = m.Fwd(u8); var l: L = .{}; l.append(1); }\n\
             fn param(x: u8, l: *m.List(u8)) void { l.append(x); }\n\
             fn returned() void { const l = try m.make(); l.append(1); }\n\
             fn chain() void { const l = nowhere(m.Fwd(u8)).get(1).last(); l.append(1); }\n\
             fn created() void { const a = std.heap.init(); const l = a.create(Op); l.only(); }\n\
             fn two() void { var t = m.Two(u8){}; t.go(); }\n\
             fn outside() void { var l = std.ArrayList(u8).init(1); l.append(1); }\n\
             fn unknown() void { var l = nowhere(u8){}; l.append(1); }\n",
        ),
    ]);
    let to = |dst: &str| -> Vec<&str> {
        r.edges
            .iter()
            .filter(|e| e.contains(&format!("-> {dst} ")))
            .map(String::as_str)
            .collect()
    };
    let mut want: Vec<String> = [
        "literal",
        "made",
        "alias",
        "alias_literal",
        "alias_made",
        "local",
        "param",
        "returned",
    ]
    .iter()
    .map(|f| format!("{f} -> List.append high @m"))
    .collect();
    want.sort();
    assert_eq!(to("List.append"), want);
    assert_eq!(
        to("Two.go"),
        ["two -> Two.go medium @m", "two -> Two.go medium @m"]
    );
    assert!(to("List.Helper.append").is_empty(), "{:?}", r.edges);
    // What `create(Op)` returns is not a type of the library's.
    assert_eq!(to("Op.only"), ["created -> Op.only medium @m"]);
}

/// The entry point of a program is never dead, whatever the language
/// calls it; what nothing reaches still is.
#[test]
fn program_entries_are_roots() {
    let files = [
        (
            "p.f90",
            "program prog\ncall s()\nend program prog\nsubroutine q()\nend subroutine\n\
             subroutine s()\nend subroutine\n",
        ),
        (
            "a.fs",
            "module App\nlet helper x = x\n[<EntryPoint>]\nlet start argv = helper 0\n",
        ),
        (
            "a.clj",
            "(ns app.core)\n(defn helper [] 1)\n(defn -main [& args] (helper))\n",
        ),
        (
            "b.jl",
            "helper2() = 1\nfunction julia_main()::Cint\n    helper2()\n    return 0\nend\n",
        ),
        ("w.zig", "pub fn wWinMain(a: usize) c_int { return 0; }\n"),
        (
            "c.sol",
            "contract C { constructor(uint a) { h(a); } function h(uint a) internal {} }\n",
        ),
        (
            "tb.v",
            "module tb;\n  reg a;\n  sub u0(.a(a));\nendmodule\n\
             module sub(input a);\nendmodule\n\
             module unused(a);\n  input a;\nendmodule\n",
        ),
    ];
    let r = run(&files);
    assert_eq!(r.dead, ["q", "unused"]);
}

/// Zig: a local made from another local is typed through it, a plain
/// assignment included, and past a `callconv(…)` before the return type.
#[test]
fn zig_locals_chain_through_locals() {
    let fe = "pub const Fe = struct {\n\
              \x20   pub fn mul(a: Fe, b: Fe) callconv(.@\"inline\") Fe { _ = b; return a; }\n\
              \x20   pub fn sq(a: Fe) Fe { return a; }\n\
              \x20   fn sqn(a: Fe, n: usize) Fe { _ = n; return a; }\n\
              };\n";
    let r = run(&[
        (
            "a.zig",
            &format!(
                "{fe}fn pow(a: Fe) void {{\n\
                 \x20   var t0 = a.sq();\n\
                 \x20   var t1 = t0.mul(a).sq();\n\
                 \x20   t0 = t1.mul(a);\n\
                 \x20   _ = t0.sqn(5);\n\
                 }}\n"
            ),
        ),
        ("b.zig", fe),
    ]);
    let sqn: Vec<&String> = r.edges.iter().filter(|e| e.contains("sqn")).collect();
    assert_eq!(sqn, ["pow -> Fe.sqn high @a"]);
}
