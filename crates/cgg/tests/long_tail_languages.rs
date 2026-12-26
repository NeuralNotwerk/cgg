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

/// VHDL: an overload is chosen by the declared types of its arguments;
/// one whose type is not known leaves every overload, at medium.
#[test]
fn vhdl_overloads_are_chosen_by_argument_types() {
    let r = run(&[
        (
            "p.vhd",
            "package pk is\n\
               subtype byte is bit_vector(7 downto 0);\n\
               type rec is record b : byte; n : natural; end record;\n\
             end package;\n\
             package body pk is\n\
               function mk(x : integer) return rec is variable r : rec; begin return r; end;\n\
             end package body;\n",
        ),
        (
            "q.vhd",
            "use work.pk.all;\n\
             package qk is\n\
               procedure s(x : integer);\n\
               procedure s(x : bit_vector);\n\
               procedure s(x : rec);\n\
               function mk(x : integer) return rec;\n\
             end package;\n\
             package body qk is\n\
               procedure s(x : integer) is begin null; end;\n\
               procedure s(x : bit_vector) is begin null; end;\n\
               procedure s(x : rec) is begin null; end;\n\
               function mk(x : integer) return rec is variable r : rec; begin return r; end;\n\
             end package body;\n",
        ),
        (
            "t.vhd",
            "library ext;\n\
             use work.pk.all;\n\
             use work.qk.all;\n\
             use ext.stuff.all;\n\
             entity e is end entity;\n\
             architecture a of e is\n\
               signal r : rec;\n\
               signal z : ext_type;\n\
               subtype low is natural range 0 to 3;\n\
               procedure lit is begin s(3); end;\n\
               procedure sig is begin s(r); end;\n\
               procedure field is begin s(r.b(3 downto 0)); end;\n\
               procedure par(v : natural) is begin s(v); end;\n\
               procedure result is begin s(mk(1)); end;\n\
               procedure qual is begin s(integer'(3)); end;\n\
               procedure named is begin s(x => r.n + 1); end;\n\
               procedure slice is begin s(r.b(low)); end;\n\
               procedure unk is begin s(z); end;\n\
               procedure unk_index is begin s(r.b(ext_range)); end;\n\
               procedure unk_call is begin s(ext_fn(3)); end;\n\
             begin\n\
             end architecture;\n",
        ),
    ]);
    let from = |f: &str| -> Vec<String> {
        r.edges
            .iter()
            .filter_map(|e| e.strip_prefix(&format!("e.a.{f} -> ")))
            .map(str::to_string)
            .collect()
    };
    let one = ["qk.s high @q"];
    for f in ["lit", "sig", "field", "slice", "par", "qual", "named"] {
        assert_eq!(from(f), one, "{f}");
    }
    assert_eq!(from("result"), ["qk.mk high @q", "qk.s high @q"]);
    for f in ["unk", "unk_index", "unk_call"] {
        assert_eq!(from(f), ["qk.s medium @q"; 3], "{f}");
    }
}

/// VHDL: which of the overloads a typed argument picks, seen through what
/// only that overload is called for.
#[test]
fn vhdl_the_other_overload_stays_uncalled() {
    let body = |arg: &str| {
        format!(
            "package body pk is\n\
               procedure s(x : integer) is begin null; end;\n\
               procedure s(x : real) is begin s(integer(x)); end;\n\
               function r(x : integer) return real is begin return 1.0; end;\n\
               type t is record i : integer; f : real; end record;\n\
               procedure go is\n\
                 variable i : integer; variable f : real; variable v : t;\n\
               begin s({arg}); f := r(1); end;\n\
             end package body;\n"
        )
    };
    // The real one calls the integer one, so an `s` is dead exactly when
    // `go` takes the integer one.
    for arg in ["1", "i + 1", "v.i", "integer(f)", "x => i", "r(1)'length"] {
        let r = run(&[("p.vhd", &body(arg))]);
        assert_eq!(r.dead, ["pk.go", "pk.s"], "{arg}: {:?}", r.edges);
    }
    for arg in ["1.0", "f * 2.0", "v.f", "real(i)", "r(1)", "real'(1.0)"] {
        let r = run(&[("p.vhd", &body(arg))]);
        assert_eq!(r.dead, ["pk.go"], "{arg}: {:?}", r.edges);
    }
}

/// VHDL: a function without arguments is called by its bare name, unless
/// something nearer has that name.
#[test]
fn vhdl_bare_names_call_functions_nothing_hides() {
    let r = run(&[
        (
            "p.vhd",
            "package pk is\n\
               function zero return integer;\n\
               function opt(x : integer := 1) return integer;\n\
               function need(x : integer) return integer;\n\
             end package;\n\
             package body pk is\n\
               function zero return integer is begin return 0; end;\n\
               function opt(x : integer := 1) return integer is begin return x; end;\n\
               function need(x : integer) return integer is begin return x; end;\n\
             end package body;\n",
        ),
        (
            "t.vhd",
            "use work.pk.all;\n\
             entity e is port (p : in integer); end entity;\n\
             architecture a of e is\n\
               type rec is record zero : integer; end record;\n\
               type st is (zero_s, one_s);\n\
               signal s : integer;\n\
               signal v : rec;\n\
               procedure plain is begin s <= zero + opt; end;\n\
               procedure selected is variable zero : integer; begin s <= work.pk.zero; end;\n\
               procedure needs is begin s <= need; end;\n\
               procedure par(zero : integer) is begin s <= zero; end;\n\
               procedure loc is variable zero : integer; begin s <= zero; end;\n\
               procedure looped is begin for zero in 0 to 3 loop s <= zero; end loop; end;\n\
               procedure field is begin s <= v.zero; v <= (zero => 3); end;\n\
               procedure enum is type t is (zero, one); variable x : t; begin x := zero; end;\n\
             begin\n\
             end architecture;\n",
        ),
        (
            "u.vhd",
            "entity u is end entity;\n\
             architecture a of u is\n\
               signal s : integer;\n\
             begin\n\
               s <= zero;\n\
             end architecture;\n",
        ),
    ]);
    let calls: Vec<&String> = r.edges.iter().filter(|e| e.contains("-> pk.")).collect();
    assert_eq!(
        calls,
        [
            "e.a.plain -> pk.opt high @p",
            "e.a.plain -> pk.zero high @p",
            "e.a.selected -> pk.zero high @p",
        ]
    );
}

/// VHDL: the names of units, labels, types and units of measure call no
/// function that shares them.
#[test]
fn vhdl_names_of_units_and_labels_are_no_calls() {
    let r = run(&[(
        "p.vhd",
        "package pk is\n\
           function sub return integer;\n\
           function rtl return integer;\n\
           function u1 return integer;\n\
           function us return integer;\n\
           function lbl return integer;\n\
         end package;\n\
         package body pk is\n\
           function sub return integer is begin return 1; end;\n\
           function rtl return integer is begin return 1; end;\n\
           function u1 return integer is begin return 1; end;\n\
           function us return integer is begin return 1; end;\n\
           function lbl return integer is begin return 1; end;\n\
         end package body;\n\
         use work.pk.all;\n\
         entity sub is end entity;\n\
         architecture rtl of sub is begin end architecture;\n\
         configuration c of sub is for rtl end for; end configuration;\n\
         entity e is end entity;\n\
         architecture rtl of e is\n\
           type ti is range 0 to 9 units us; ms2 = 1000 us; end units;\n\
         begin\n\
           u1 : entity work.sub(rtl);\n\
           lbl : process begin wait for 3 us; end process lbl;\n\
         end architecture;\n",
    )]);
    assert!(
        !r.edges.iter().any(|e| e.contains("-> pk.")),
        "{:?}",
        r.edges
    );
}

/// The calls of `r` that go to a package `p…`, as `caller -> callee
/// confidence`.
fn vhdl_package_calls(r: &Run) -> Vec<&str> {
    r.edges
        .iter()
        .filter(|e| e.contains(" -> p"))
        .map(|e| e.split(" @").next().unwrap())
        .collect()
}

/// VHDL: a context clause belongs to the design unit below it and to that
/// unit's architectures or body, not to the rest of the file.
#[test]
fn vhdl_context_clauses_belong_to_their_unit() {
    let package = |p: &str| {
        format!(
            "package {p} is function size return natural; function mk(x : integer) return integer; end package;\n\
             package body {p} is\n\
               function size return natural is begin return 1; end;\n\
               function mk(x : integer) return integer is begin return x; end;\n\
             end package body;\n"
        )
    };
    let unit = |clause: &str, e: &str| {
        format!(
            "{clause}\nentity {e} is end entity;\n\
             architecture x of {e} is signal n : integer; begin n <= size; n <= mk(1); end architecture;\n"
        )
    };
    let units = [
        unit("use work.p1.all;", "e1"),
        unit("use work.p2.all;", "e2"),
        unit("use work.p1.mk;", "e3"),
        unit("context work.c;", "e4"),
        unit("", "e5"),
    ]
    .concat();
    let r = run(&[
        ("p1.vhd", &package("p1")),
        ("p2.vhd", &package("p2")),
        (
            "c.vhd",
            "context inner is library work; use work.p2.all; end context;\n\
             context c is library work; context work.inner; end context;\n",
        ),
        ("e.vhd", &units),
        (
            "q.vhd",
            "use work.p1.all;\npackage q is function f return integer; end package;\n",
        ),
        (
            "q_body.vhd",
            "package body q is function f return integer is begin return size; end; end package body;\n",
        ),
        (
            "cfg.vhd",
            "use work.p1.all;\n\
             configuration k of e5 is for x end for; end configuration;\n\
             architecture y of e5 is signal n : integer; begin n <= size; end architecture;\n",
        ),
    ]);
    assert_eq!(
        vhdl_package_calls(&r),
        [
            "e1.x -> p1.mk high",
            "e1.x -> p1.size high",
            "e2.x -> p2.mk high",
            "e2.x -> p2.size high",
            "e3.x -> p1.mk high",
            "e4.x -> p2.mk high",
            "e4.x -> p2.size high",
            "q.f -> p1.size high",
        ]
    );
}

/// VHDL: a constant of a package is in the package's region, and what a
/// syntax error leaves outside every design unit has the clauses of the
/// file; a function only they call is live.
#[test]
fn vhdl_clauses_reach_code_outside_any_definition() {
    let r = run(&[
        (
            "p.vhd",
            "package pk is\n\
               function a return integer;\n\
               function b return integer;\n\
               function c return integer;\n\
               procedure d(x : integer);\n\
               function never return integer;\n\
             end package;\n\
             package body pk is\n\
               function a return integer is begin return 1; end;\n\
               function b return integer is begin return 1; end;\n\
               function c return integer is begin return 1; end;\n\
               procedure d(x : integer) is begin null; end;\n\
               function never return integer is begin return 1; end;\n\
               constant k : integer := a;\n\
             end package body;\n",
        ),
        (
            "q.vhd",
            "use work.pk.all;\n\
             package q is constant k : integer := b; end package;\n\
             package r is constant k : integer := never; end package;\n",
        ),
    ]);
    assert_eq!(r.dead, ["pk.c", "pk.d", "pk.never"]);
    for broken in [
        "architecture x of e is begin process begin d(c); loop end process; end;",
        "architecture x of is begin process begin d(c); end process; end;",
        "process begin d(c); wait; end process;",
    ] {
        let r = run(&[
            (
                "p.vhd",
                "package pk is function c return integer; procedure d(x : integer); end package;\n\
                 package body pk is\n\
                   function c return integer is begin return 1; end;\n\
                   procedure d(x : integer) is begin null; end;\n\
                 end package body;\n",
            ),
            (
                "e.vhd",
                &format!("use work.pk.all;\nentity e is end entity;\n{broken}\n"),
            ),
        ]);
        assert!(r.dead.is_empty(), "{broken}: {:?}", r.dead);
    }
}

/// VHDL: a function named like something of a standard package is hidden
/// by it only where that package is used, and there both are.
#[test]
fn vhdl_standard_names_hide_only_where_used() {
    let arch = |clause: &str, a: &str| {
        format!(
            "{clause}\nuse work.pk.all;\n\
             architecture {a} of e is signal n : integer; begin\n\
               n <= width; n <= left; n <= side(2);\n\
             end architecture;\n"
        )
    };
    let archs = [
        "entity e is end entity;\n".to_string(),
        arch("", "plain"),
        arch("use std.textio.all;", "textio"),
        arch("use std.textio.line;", "one_name"),
    ]
    .concat();
    let r = run(&[
        (
            "p.vhd",
            "package pk is\n\
               function width return integer;\n\
               function left return integer;\n\
               function side(x : integer) return integer;\n\
             end package;\n\
             package body pk is\n\
               function width return integer is begin return 1; end;\n\
               function left return integer is begin return 1; end;\n\
               function side(x : integer) return integer is begin return x; end;\n\
             end package body;\n",
        ),
        ("e.vhd", &archs),
        (
            "f.vhd",
            "use work.pk.all;\n\
             entity f is end entity;\n\
             architecture a of f is signal n, width : integer; begin\n\
               n <= width; n <= work.pk.left;\n\
             end architecture;\n",
        ),
    ]);
    assert_eq!(
        vhdl_package_calls(&r),
        [
            "e.one_name -> pk.left high",
            "e.one_name -> pk.side high",
            "e.one_name -> pk.width high",
            "e.plain -> pk.left high",
            "e.plain -> pk.side high",
            "e.plain -> pk.width high",
            "e.textio -> pk.left medium",
            "e.textio -> pk.side medium",
            "e.textio -> pk.width medium",
            "f.a -> pk.left high",
        ]
    );
}

/// VHDL: a resolution function in a subtype indication, an alias of a
/// function and of a package, and a method of an element or a field.
#[test]
fn vhdl_names_reach_what_they_stand_for() {
    let r = run(&[(
        "p.vhd",
        "package pk is\n\
           type ux is ('0', '1');\n\
           type uxv is array (natural range <>) of ux;\n\
           function res(x : uxv) return ux;\n\
           subtype rx is res ux;\n\
           function f(x : integer) return integer;\n\
           alias g is f [integer return integer];\n\
           type q_t is protected\n\
             procedure push(x : integer);\n\
           end protected;\n\
           type rec is record q : q_t; end record;\n\
           type arr is array (0 to 3) of q_t;\n\
         end package;\n\
         package body pk is\n\
           function res(x : uxv) return ux is begin return x(0); end;\n\
           function f(x : integer) return integer is begin return x; end;\n\
           type q_t is protected body\n\
             procedure push(x : integer) is begin null; end;\n\
           end protected body;\n\
         end package body;\n\
         use work.pk.all;\n\
         entity e is end entity;\n\
         architecture a of e is\n\
           alias p is work.pk;\n\
           signal s : integer;\n\
           procedure resolved is variable x : res ux; begin null; end;\n\
           procedure aliased is begin s <= g(1); end;\n\
           procedure in_package is begin s <= p.f(1); end;\n\
           procedure element is variable x : arr; begin x(2).push(1); end;\n\
           procedure field is variable x : rec; begin x.q.push(1); end;\n\
         begin\n\
         end architecture;\n",
    )]);
    let calls: Vec<&String> = r.edges.iter().filter(|e| e.starts_with("e.a.")).collect();
    assert_eq!(
        calls,
        [
            "e.a.aliased -> pk.f high @p",
            "e.a.element -> pk.q_t.push high @p",
            "e.a.field -> pk.q_t.push high @p",
            "e.a.in_package -> pk.f high @p",
            "e.a.resolved -> pk.res high @p",
        ]
    );
}

/// VHDL: `attribute foreign` names the C function that stands for the
/// body; a name in the tree is reached at medium, another form is not read.
#[test]
fn vhdl_foreign_subprograms_reach_c() {
    let r = run(&[
        (
            "p.vhd",
            "package pk is\n\
               procedure a(x : integer);\n\
               attribute foreign of a : procedure is \"VHPIDIRECT c_a\";\n\
               function b return integer;\n\
               attribute foreign of b : function is \"VHPIDIRECT lib.so c_b\";\n\
               procedure c(x : integer);\n\
               attribute foreign of c : procedure is \"c_c lib.so\";\n\
               procedure d(x : integer);\n\
               attribute foreign of d : procedure is \"VHPI c_d\";\n\
               procedure c_e(x : integer);\n\
               procedure f(x : integer);\n\
               attribute foreign of f : procedure is \"VHPIDIRECT c_f\";\n\
             end package;\n\
             package body pk is\n\
               procedure a(x : integer) is begin null; end;\n\
               function b return integer is begin return 0; end;\n\
               procedure c(x : integer) is begin null; end;\n\
               procedure d(x : integer) is begin null; end;\n\
               procedure c_e(x : integer) is begin null; end;\n\
               procedure f(x : integer) is begin null; end;\n\
             end package body;\n",
        ),
        (
            "c.c",
            "int c_a(int x) { return 0; }\nint c_b(void) { return 0; }\n\
             void c_c(int x) {}\nvoid c_d(int x) {}\nvoid c_e(int x) {}\n",
        ),
        ("m.cpp", "struct S { int c_f(int x) { return x; } };\n"),
    ]);
    assert_eq!(
        r.edges,
        [
            "pk.a -> c_a medium @c",
            "pk.b -> c_b medium @c",
            "pk.c -> c_c medium @c",
        ]
    );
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
