//! Zig: which declaration a member call reaches through fields, captures,
//! return types, decl literals and types handed to a function, the calls
//! inside builtins, and the functions the toolchain or `std` calls.

use assert_cmd::Command;
use std::collections::BTreeSet;
use std::fs;
use tempfile::TempDir;

fn run(files: &[(&str, &str)], flags: &[&str]) -> serde_json::Value {
    let dir = TempDir::new().unwrap();
    for (name, body) in files {
        let p = dir.path().join(name);
        fs::create_dir_all(p.parent().unwrap()).unwrap();
        fs::write(p, body).unwrap();
    }
    let out = Command::cargo_bin("cgg")
        .unwrap()
        .arg(dir.path())
        .arg("-q")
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

/// What each callable calls, as `caller -> line of callee, confidence`.
fn edges(files: &[(&str, &str)]) -> BTreeSet<String> {
    let doc = run(files, &["-t", "json", "--no-entry-nodes"]);
    let node = |id: &serde_json::Value| doc["callables"][id.as_str().unwrap()].clone();
    doc["edges"]
        .as_array()
        .unwrap()
        .iter()
        .map(|e| {
            let (src, dst) = (node(&e["src"]), node(&e["dst"]));
            format!(
                "{} -> {}:{} {}",
                src["qualified_name"].as_str().unwrap(),
                dst["qualified_name"].as_str().unwrap(),
                dst["start_line"],
                e["confidence"].as_str().unwrap()
            )
        })
        .collect()
}

fn of(all: &BTreeSet<String>, caller: &str) -> Vec<String> {
    let head = format!("{caller} -> ");
    all.iter()
        .filter_map(|e| e.strip_prefix(&head).map(str::to_string))
        .collect()
}

fn dead(files: &[(&str, &str)]) -> BTreeSet<String> {
    let doc = run(
        files,
        &[
            "--no-graph",
            "--dead-code",
            "--dead-code-format",
            "json",
            "--dead-code-confidence",
            "low",
        ],
    );
    doc["findings"]
        .as_array()
        .unwrap()
        .iter()
        .map(|f| f["qualified_name"].as_str().unwrap().to_string())
        .collect()
}

/// Two containers with the same method, on lines 1 and 2.
const TWO: &str = "const A = struct { fn m(a: *A) void { _ = a; } };\n\
                   const B = struct { fn m(b: *B) void { _ = b; } };\n";

/// What `run` calls named `m`, in a file that starts with [`TWO`].
fn run_calls(body: &str) -> Vec<String> {
    let src = format!("{TWO}{body}");
    of(&edges(&[("a.zig", &src)]), "run")
        .into_iter()
        .filter(|e| e.contains(".m:"))
        .collect()
}

const A: &str = "A.m:1 high";
const B: &str = "B.m:2 high";

#[test]
fn calls_inside_builtins_are_calls() {
    let all = edges(&[(
        "a.zig",
        "fn compute() i64 { return 1; }\n\
         fn run(x: i64) i32 { return @intCast(@as(i64, compute()) + x); }\n\
         fn named() void { _ = @call(.auto, compute, .{}); }\n\
         fn typed() void { const T = @TypeOf(compute()); _ = T; }\n",
    )]);
    assert_eq!(of(&all, "run"), ["compute:1 high"]);
    assert_eq!(of(&all, "named"), ["compute:1 high"]);
    // `@TypeOf` does not run its operand.
    assert!(of(&all, "typed").is_empty(), "{all:?}");
}

#[test]
fn an_exported_function_is_in_use() {
    let d = dead(&[(
        "a.zig",
        "export fn host() void {}\n\
         fn e() callconv(.c) void {}\n\
         comptime { @export(&e, .{ .name = \"e\" }); }\n\
         fn idle() void {}\n",
    )]);
    assert_eq!(d, BTreeSet::from(["idle".to_string()]));
}

#[test]
fn a_function_of_an_inline_struct_is_a_value() {
    let d = dead(&[(
        "a.zig",
        "fn use(f: anytype) void { _ = f; }\n\
         pub fn main() void {\n\
         \x20   use(struct { fn less() void {} fn idle() void {} }.less);\n\
         \x20   use(@ptrCast(&struct { fn cb() void {} }.cb));\n}\n",
    )]);
    assert_eq!(d, BTreeSet::from(["main.idle".to_string()]));
    // Two of one name: each its own.
    let src = "fn use(f: anytype) void { _ = f; }\n\
               pub fn main() void {\n\
               \x20   use(struct { fn less() void {} }.less);\n\
               \x20   use(struct { fn less() void {} }.less);\n}\n\
               fn less() void {}\n";
    assert_eq!(
        dead(&[("a.zig", src)]),
        BTreeSet::from(["less".to_string()])
    );
}

#[test]
fn receivers_are_typed_through_fields_and_captures() {
    let s = "const S = struct { a: A, o: ?*B, l: []A, p: *S };\n";
    for (body, want) in [
        ("fn run(s: *S) void { s.a.m(); }", A),
        ("fn run(s: *S) void { s.o.?.m(); }", B),
        ("fn run(s: *S) void { s.l[0].m(); }", A),
        ("fn run(s: *S) void { s.p.p.o.?.m(); }", B),
        ("fn run(s: *S) void { if (s.o) |x| x.m(); }", B),
        (
            "fn run(s: *S) void { for (s.l, 0..) |*x, i| { x.m(); _ = i; } }",
            A,
        ),
        (
            "fn run(s: *S) void { const x = s.o orelse return; x.m(); }",
            B,
        ),
        (
            "fn run() void { var x: *A, const y: B = two(); x.m(); _ = y; }",
            A,
        ),
        (
            "fn run() void { var x: u8, const y: ?B = two(); y.?.m(); _ = &x; }",
            B,
        ),
        (
            "fn run(x: @TypeOf(1), s: S) void { _ = x; const t = s; t.a.m(); }",
            A,
        ),
    ] {
        assert_eq!(run_calls(&format!("{s}{body}\n")), [want], "{body}");
    }
}

#[test]
fn a_block_s_local_does_not_type_another_block_s() {
    let calls =
        run_calls("fn run(b: ?*B) void { { var x = A{}; x.m(); } if (b) |x| x.m(); }\n");
    assert_eq!(calls, [A, B]);
    // One of no known type is a guess, whatever the block before declared.
    let calls = run_calls(
        "fn run(z: anytype) void { { var x = A{}; _ = &x; } { const x = z.y; x.m(); } }\n",
    );
    assert_eq!(calls, ["A.m:1 medium", "B.m:2 medium"]);
}

#[test]
fn a_union_s_prong_captures_its_field() {
    let calls = run_calls(
        "const U = union(enum) { a: A, b: *B, none };\n\
         fn run(u: *U) void { switch (u.*) { .a => |*x| x.m(), .none => {}, .b => {} } }\n",
    );
    assert_eq!(calls, [A]);
    // Two fields of two types: which one is not known.
    let calls = run_calls(
        "const U = union(enum) { a: A, b: *B };\n\
         fn run(u: *U) void { switch (u.*) { inline .a, .b => |*x| x.m() } }\n",
    );
    assert_eq!(calls, ["A.m:1 medium", "B.m:2 medium"]);
}

#[test]
fn a_decl_literal_is_the_declared_type_s() {
    let src = "const A = struct { fn init() A { return .{}; } };\n\
               const B = struct { fn init() B { return .{}; } };\n\
               const S = struct { a: A, b: B };\n\
               fn ann() void { const x: ?B = .init(); _ = x; }\n\
               fn ret() !A { return .init(); }\n\
               fn field() S { return .{ .a = .init(), .b = undefined }; }\n\
               fn list() void { const x = [_]B{ .init() }; _ = x; }\n\
               fn arg() void { g(.init()); }\n\
               fn g(a: A) void { _ = a; }\n";
    let all = edges(&[("a.zig", src)]);
    assert_eq!(of(&all, "ann"), ["B.init:2 high"]);
    assert_eq!(of(&all, "ret"), ["A.init:1 high"]);
    assert_eq!(of(&all, "field"), ["A.init:1 high"]);
    assert_eq!(of(&all, "list"), ["B.init:2 high"]);
    // A parameter's type is not read for its argument.
    assert_eq!(of(&all, "arg"), ["g:9 high"]);
}

#[test]
fn a_decl_literal_of_no_known_type_is_a_guess() {
    let all = edges(&[(
        "a.zig",
        "const std = @import(\"std\");\n\
         const A = struct { fn init(x: u8) A { _ = x; return .{}; } };\n\
         fn typed() void { const a: A = .init(1); _ = a; }\n\
         fn outside() void { const m: std.Thread.Mutex = .init(1); _ = m; }\n\
         fn unknown(x: anytype) void { x.f = .init(2); }\n",
    )]);
    assert_eq!(of(&all, "typed"), ["A.init:2 high"]);
    assert!(of(&all, "outside").is_empty(), "{all:?}");
    assert_eq!(of(&all, "unknown"), ["A.init:2 medium"]);
    // The element of a tuple in a list is not of the list's type.
    let all = edges(&[(
        "a.zig",
        "const Op = struct { x: u8, fn ui(x: u8) Op { return .{ .x = x }; } };\n\
         const Inst = struct { u8, Op };\n\
         fn run() void { const l: []const Inst = &.{ .{ 1, .ui(2) } }; _ = l; }\n",
    )]);
    assert_eq!(of(&all, "run"), ["Op.ui:1 medium"]);
}

#[test]
fn a_function_handed_a_type_returns_it() {
    let make = "fn make(n: u8, comptime T: type) !*T { _ = n; return error.No; }\n\
                const P = struct { fn pick(p: *P, T: type) T { _ = p; return undefined; } };\n";
    for (body, want) in [
        ("fn run() !void { (try make(1, B)).m(); }", vec![B]),
        (
            "fn run() !void { const x = try make(1, A); x.m(); }",
            vec![A],
        ),
        ("fn run(p: *P) void { var x = p.pick(B); x.m(); }", vec![B]),
        (
            "fn run(p: *P) void { var x = P.pick(p, A); x.m(); }",
            vec![A],
        ),
        (
            "fn run(K: type) !void { const x = try make(1, K); x.m(); }",
            vec!["A.m:1 medium", "B.m:2 medium"],
        ),
    ] {
        assert_eq!(run_calls(&format!("{make}{body}\n")), want, "{body}");
    }
    // `std`'s allocator does the same; another package's may not.
    let std = "const std = @import(\"std\");\nconst pkg = @import(\"pkg\");\n";
    let calls = run_calls(&format!(
        "{std}fn run(g: std.mem.Allocator) !void {{ const x = try g.create(B); x.m(); }}\n"
    ));
    assert_eq!(calls, [B]);
    let calls = run_calls(&format!(
        "{std}fn run(g: *pkg.Pool) !void {{ const x = try g.create(B); x.m(); }}\n"
    ));
    assert_eq!(calls, ["A.m:1 medium", "B.m:2 medium"]);
}

#[test]
fn a_module_build_zig_names_leads_to_its_types() {
    let all = edges(&[
        (
            "build.zig",
            "const std = @import(\"std\");\n\
             pub fn build(b: *std.Build) void {\n\
             \x20   _ = b.addModule(\"extra\", .{ .root_source_file = b.path(\"src/x/root.zig\") });\n}\n",
        ),
        (
            "src/x/root.zig",
            "pub const Prng = struct {\n\
             \x20   pub fn next(p: *Prng) u8 { _ = p; return 1; }\n\
             \x20   pub fn init() Prng { return .{}; }\n};\n",
        ),
        (
            "src/other.zig",
            "pub const Q = struct { pub fn next(q: *Q) void { _ = q; } };\n",
        ),
        (
            "src/main.zig",
            "const extra = @import(\"extra\");\n\
             const S = struct { prng: extra.Prng };\n\
             fn run(s: *S) void { _ = s.prng.next(); }\n\
             fn local() void { var p = extra.Prng.init(); _ = p.next(); }\n",
        ),
    ]);
    assert_eq!(of(&all, "run"), ["Prng.next:2 high"]);
    assert_eq!(of(&all, "local"), ["Prng.init:3 high", "Prng.next:2 high"]);
}

#[test]
fn a_module_held_by_a_constant_is_imported_under_the_names_given() {
    let root = |ty: &str| {
        format!("pub const Dir = struct {{ pub fn {ty}(d: *Dir) void {{ _ = d; }} }};\n")
    };
    let files = |script: &str| {
        let build = format!(
            "const std = @import(\"std\");\n\
             pub fn build(b: *std.Build) void {{\n{script}\n}}\n"
        );
        edges(&[
            ("build.zig", &build),
            ("src/fs.zig", &root("open")),
            ("src/old.zig", &root("open")),
            (
                "src/main.zig",
                "const compat = @import(\"compat\");\n\
                 fn run(d: *compat.Dir) void { d.open(); }\n",
            ),
        ])
    };
    let new = "const m = b.createModule(.{\n    .root_source_file = b.path(\"src/fs.zig\"),\n});\n";
    let of_fs = |all: &BTreeSet<String>| of(all, "run");
    for used in [
        "exe.root_module.addImport(\"compat\", m);",
        "const i = &.{.{ .name = \"compat\", .module = m }}; _ = i;",
    ] {
        let all = files(&format!("{new}{used}"));
        assert_eq!(of_fs(&all), ["Dir.open:1 high"], "{used}");
    }
    // A name given to two files is neither for certain.
    let all = files(&format!(
        "{new}const o = b.createModule(.{{ .root_source_file = b.path(\"src/old.zig\") }});\n\
         x.addImport(\"compat\", m); y.addImport(\"compat\", o);"
    ));
    assert!(!of_fs(&all).iter().any(|e| e.ends_with("high")), "{all:?}");
    // One from elsewhere is not the tree's.
    let all = files(&format!("{new}x.addImport(\"compat\", dep.module(\"z\"));"));
    assert!(!of_fs(&all).iter().any(|e| e.ends_with("high")), "{all:?}");
}

#[test]
fn a_standard_library_value_s_method_is_not_the_tree_s() {
    let all = edges(&[(
        "a.zig",
        "const std = @import(\"std\");\n\
         const L = struct { fn lock(l: *L) void { _ = l; } };\n\
         const S = struct { mu: std.Thread.Mutex, l: L };\n\
         fn outside(s: *S) void { s.mu.lock(); }\n\
         fn inside(s: *S) void { s.l.lock(); }\n",
    )]);
    assert!(of(&all, "outside").is_empty(), "{all:?}");
    assert_eq!(of(&all, "inside"), ["L.lock:2 high"]);
}

#[test]
fn a_field_s_function_is_a_guess() {
    // `mono` is the vtable's field; the tree's own of that name may be it.
    let all = edges(&[(
        "a.zig",
        "const T = struct { v: *const V, const V = struct { mono: *const fn () u8 };\n\
         \x20   fn get(t: T) u8 { return t.v.mono(); } };\n\
         const Sim = struct { fn mono() u8 { return 1; } };\n",
    )]);
    assert_eq!(of(&all, "T.get"), ["Sim.mono:3 medium"]);
}

#[test]
fn what_the_toolchain_and_std_call_is_no_dead_code() {
    let d = dead(&[
        (
            "build.zig",
            "const B = struct { pub fn build(b: *B) void { _ = b; } };\n\
             pub fn build(b: *anyopaque) void { _ = b; }\n",
        ),
        (
            "main.zig",
            "pub fn main() void {}\n\
             pub fn panic(m: []const u8, t: ?*anyopaque, a: ?usize) noreturn { _ = .{ m, t, a }; }\n",
        ),
        (
            "lib.zig",
            "pub fn panic(m: []const u8) noreturn { _ = m; }\n",
        ),
        (
            "s.zig",
            "const S = struct { x: u8,\n\
             \x20   pub fn format(s: S, w: anytype) !void { _ = .{ s, w }; }\n\
             \x20   pub fn jsonParse(a: u8) !S { _ = a; }\n};\n\
             pub fn format(a: u8, b: u8) void { _ = .{ a, b }; }\n",
        ),
    ]);
    let want = ["B.build", "S.jsonParse", "format", "panic"];
    assert_eq!(d, want.iter().map(|s| s.to_string()).collect());
}

/// The function of a struct written inside a function is no candidate for
/// a bare call outside that struct.
#[test]
fn a_local_structs_function_is_not_in_scope_outside_it() {
    let got = edges(&[(
        "m.zig",
        "fn size() u32 { return 1; }\n\
         fn run() u32 { return size(); }\n\
         fn other() u32 {\n\
         const S = struct {\n\
         fn size() u32 { return 2; }\n\
         };\n\
         return S.size();\n\
         }\n",
    )]);
    assert_eq!(of(&got, "run"), ["size:1 high"]);
    assert_eq!(of(&got, "other"), ["other.S.size:5 high"]);
    // Read off the struct, the function is in scope where its constant is.
    let got = edges(&[(
        "m.zig",
        "fn run() void {\n\
         const go = (struct { fn go() void {} }).go;\n\
         go();\n\
         }\n\
         fn other() void { go(); }\n\
         const C = struct {\n\
         const get = struct { fn get() void {} }.get;\n\
         fn use() void { get(); }\n\
         };\n",
    )]);
    assert_eq!(of(&got, "run"), ["run.go:2 high"]);
    assert_eq!(of(&got, "other"), [""; 0]);
    assert_eq!(of(&got, "C.use").len(), 1);
    // A name of `std` is not the local struct's function.
    let got = edges(&[(
        "m.zig",
        "const size = @import(\"std\").size;\n\
         fn run() void {\n\
         _ = size();\n\
         const S = struct { fn size() u32 { return 2; } };\n\
         _ = S;\n\
         }\n",
    )]);
    assert_eq!(of(&got, "run"), [""; 0]);
}
