//! Symbols looked up by a literal name in a library loaded at run time
//! (`lib.get(b"f")`, `dlsym`), tied to the definitions with C linkage; and
//! the names read at module level that are no callable's. Foreign
//! declarations and calls of a C symbol from every language that has them.

use std::collections::BTreeSet;
use std::path::Path;

use cgg::{RunOptions, analyze};

fn write(dir: &Path, files: &[(&str, &str)]) {
    for (name, body) in files {
        let path = dir.join(name);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, body).unwrap();
    }
}

fn options(dir: &Path) -> RunOptions {
    RunOptions {
        paths: vec![dir.to_path_buf()],
        ..Default::default()
    }
}

/// `caller -> file:callee confidence` of the lookups' edges.
fn lookups(files: &[(&str, &str)], cap: u32) -> BTreeSet<String> {
    foreign(files, cap, &["dynamic-symbol"])
}

/// The same for the edges of the given families.
fn foreign(files: &[(&str, &str)], cap: u32, families: &[&str]) -> BTreeSet<String> {
    let tmp = tempfile::tempdir().unwrap();
    write(tmp.path(), files);
    let g = analyze(&RunOptions {
        fanout_cap: cap,
        ..options(tmp.path())
    })
    .unwrap()
    .graph;
    g.edges
        .iter()
        .filter(
            |e| matches!(&e.via, cgg_core::Via::Ffi(f) if families.contains(&f.as_str())),
        )
        .map(|e| {
            let (src, dst) = (&g.callables[&e.src], &g.callables[&e.dst]);
            let file = g.files[&dst.file].path.file_name().unwrap();
            format!(
                "{} -> {}:{} {:?}",
                src.simple_name,
                file.to_string_lossy(),
                dst.simple_name,
                e.confidence
            )
        })
        .collect()
}

fn set(want: &[&str]) -> BTreeSet<String> {
    want.iter().map(|s| s.to_string()).collect()
}

const HOST: &str = r#"
use libloading::Library;
macro_rules! sym {
    ($lib:expr, $name:literal) => { *$lib.get(concat!($name, "\0").as_bytes()).unwrap() };
}
pub fn open(lib: Library) { let run: F = sym!(lib, "plug_run"); run(); }
pub fn main() { open(Library::new("x").unwrap()) }
"#;

#[test]
fn every_library_defining_the_symbol_is_reached_and_no_other_function() {
    let got = lookups(
        &[
            ("host.rs", HOST),
            ("a.cpp", "extern \"C\" { int plug_run() { return 1; } }\n"),
            ("b.c", "int plug_run(void) { return 2; }\n"),
            ("c.cpp", "int plug_run(int mangled) { return 3; }\n"),
            ("d.c", "static int plug_run(void) { return 4; }\n"),
            ("e.cpp", "struct S { int plug_run() { return 5; } };\n"),
            ("f.rs", "#[no_mangle]\npub extern \"C\" fn plug_run() {}\n"),
            ("g.rs", "pub extern \"C\" fn plug_run() {}\n"),
            ("h.py", "def plug_run(): pass\n"),
        ],
        5,
    );
    assert_eq!(
        got,
        set(&[
            "open -> a.cpp:plug_run Medium",
            "open -> b.c:plug_run Medium",
            "open -> f.rs:plug_run Medium",
        ])
    );
}

#[test]
fn a_header_gives_a_definition_its_linkage_and_takes_no_edge() {
    let header = "#ifdef __cplusplus\nextern \"C\" {\n#endif\nint plug_run(int);\n#ifdef __cplusplus\n}\n#endif\n";
    let def = (
        "a.cpp",
        "#include \"a.h\"\nint plug_run(int a) { return a; }\n",
    );
    assert_eq!(
        lookups(&[("host.rs", HOST), ("a.h", header), def], 5),
        set(&["open -> a.cpp:plug_run Medium"])
    );
    assert_eq!(lookups(&[("host.rs", HOST), ("a.h", header)], 5), set(&[]));
    // A macro that stands for `extern "C"`.
    let api = "#define API extern \"C\" __attribute__((visibility(\"default\")))\nAPI int plug_run(int a) { return a; }\n";
    assert_eq!(
        lookups(&[("host.rs", HOST), ("a.cpp", api)], 5),
        set(&["open -> a.cpp:plug_run Medium"])
    );
}

#[test]
fn a_map_and_an_in_tree_library_look_nothing_up() {
    let c = ("a.c", "int plug_run(void) { return 2; }\n");
    for host in [
        "use libloading::Library;\nfn f(m: &HashMap<Vec<u8>, u8>, _l: Library) { m.get(b\"plug_run\"); }\n",
        "pub struct Library;\nimpl Library { pub fn get(&self, n: &[u8]) {} }\nfn f(l: &Library) { l.get(b\"plug_run\"); }\n",
        "fn f(m: M) { m.get(b\"plug_run\"); }\n",
    ] {
        assert_eq!(lookups(&[("host.rs", host), c], 5), set(&[]), "{host}");
    }
}

/// A symbol name reaches 16 definitions, or `--fanout-cap` when that is more;
/// past it no edge is drawn and the site says so. 0 draws none.
#[test]
fn the_fan_out_is_bounded() {
    let c = "int plug_run(void) { return 2; }\n";
    let names: Vec<String> = (0..17).map(|i| format!("{i}.c")).collect();
    let mut files = vec![("host.rs", HOST)];
    files.extend(names.iter().map(|n| (n.as_str(), c)));
    assert_eq!(lookups(&files[..17], 5).len(), 16);
    assert!(lookups(&files, 5).is_empty());
    assert_eq!(lookups(&files, 17).len(), 17);
    assert!(lookups(&files[..2], 0).is_empty());

    let tmp = tempfile::tempdir().unwrap();
    write(tmp.path(), &files);
    // The call through what the lookup returned is no second gap.
    write(
        tmp.path(),
        &[(
            "h.c",
            "void h(void *l) { int (*f)(void) = dlsym(l, \"plug_run\"); f(); }\n",
        )],
    );
    let g = analyze(&options(tmp.path())).unwrap().graph;
    let listed = g
        .unresolved
        .iter()
        .filter(|u| u.name == "plug_run" && u.reason.slug() == "fanout-cap-exceeded");
    assert_eq!(listed.count(), 2);
}

#[test]
fn a_function_looked_up_is_not_dead() {
    let c = "int plug_run(void) { return 2; }\nint plug_other(void) { return 2; }\n";
    let header = "int plug_run(void);\n";
    let lazy = "use libloading::Library;\nstatic L: OnceLock<Library> = OnceLock::new();\nstatic F: LazyLock<F> = LazyLock::new(L.get().unwrap().get(b\"plug_run\"));\n";
    for (host, copies, cap) in [(HOST, 1, 5), (HOST, 3, 0), (lazy, 1, 5)] {
        let tmp = tempfile::tempdir().unwrap();
        write(tmp.path(), &[("main.rs", host), ("x.h", header)]);
        for i in 0..copies {
            write(tmp.path(), &[(&format!("{i}.c"), c)]);
        }
        let report = analyze(&RunOptions {
            dead_code: true,
            fanout_cap: cap,
            ..options(tmp.path())
        })
        .unwrap()
        .dead_code
        .unwrap();
        let dead: Vec<&str> = report
            .findings
            .iter()
            .map(|f| f.qualified_name.as_str())
            .filter(|n| n.starts_with("plug_"))
            .collect();
        assert_eq!(dead, vec!["plug_other"; copies], "{host}");
    }
}

/// `x = argv[1]` at module level is no unresolved call; a name some
/// callable of the run has stays on record.
#[test]
fn plain_values_at_module_level_are_not_unresolved() {
    let tmp = tempfile::tempdir().unwrap();
    write(
        tmp.path(),
        &[
            (
                "a.py",
                "import sys\nargv = sys.argv\nn = len(argv)\nprint(n, argv)\nadd(handler)\n",
            ),
            (
                "b.py",
                "class A:\n    def handler(self): pass\nclass B:\n    def handler(self): pass\n",
            ),
        ],
    );
    let g = analyze(&options(tmp.path())).unwrap().graph;
    let names: Vec<&str> = g
        .unresolved
        .iter()
        .filter(|u| u.reason.slug() == "value-ref-no-enclosing")
        .map(|u| u.name.as_str())
        .collect();
    assert_eq!(names, ["handler"]);
    assert_eq!(g.metrics.unresolved_calls, g.unresolved.len() as u64);
}

const C: &str = "int one(int a) { return a; }\nint two(int a) { return a; }\nint three(int a) { return a; }\n";

#[test]
fn a_rust_extern_item_reaches_the_definition_it_is_linked_to() {
    let host = r#"
unsafe extern "C" { pub safe fn one(a: i32) -> i32; #[link_name = "two"] fn renamed(a: i32) -> i32; }
extern "system" { #[link_name = "\u{1}_three"] pub fn mangled(a: i32) -> i32; }
"#;
    assert_eq!(
        foreign(&[("h.rs", host), ("a.c", C)], 5, &["c-abi"]),
        set(&[
            "mangled -> a.c:three High",
            "one -> a.c:one High",
            "renamed -> a.c:two High",
        ])
    );
    // Two definitions, another parameter list, or a library the path does
    // not name: a guess.
    let one = r#"extern "C" { fn one(a: i32) -> i32; }"#;
    assert_eq!(
        foreign(&[("h.rs", one), ("a.c", C), ("b.c", C)], 5, &["c-abi"]),
        set(&["one -> a.c:one Medium", "one -> b.c:one Medium"])
    );
    let wide = r#"extern "C" { fn one(a: i32, b: i32) -> i32; }"#;
    assert_eq!(
        foreign(&[("h.rs", wide), ("a.c", C)], 5, &["c-abi"]),
        set(&["one -> a.c:one Medium"])
    );
    let named = format!("#[link(name = \"calc\")]\n{one}");
    assert_eq!(
        foreign(&[("h.rs", &named), ("a.c", C)], 5, &["c-abi"]),
        set(&["one -> a.c:one Medium"])
    );
    assert_eq!(
        foreign(&[("h.rs", &named), ("calc/a.c", C)], 5, &["c-abi"]),
        set(&["one -> a.c:one High"])
    );
    // The nearest of several.
    assert_eq!(
        foreign(
            &[("x/h.rs", one), ("x/c/near.c", C), ("y/far.c", C)],
            5,
            &["c-abi"]
        ),
        set(&["one -> near.c:one Medium"])
    );
    // `extern "Rust"` is no C function.
    let rust = r#"extern "Rust" { fn one(a: i32) -> i32; }"#;
    let def = "#[no_mangle]\nfn one(a: i32) -> i32 { a }\n";
    assert_eq!(
        foreign(&[("h.rs", rust), ("a.c", C)], 5, &["c-abi"]),
        set(&[])
    );
    assert_eq!(
        foreign(&[("h.rs", rust), ("d.rs", def)], 5, &["c-abi"]),
        set(&["one -> d.rs:one High"])
    );
}

#[test]
fn an_extern_item_of_another_boundary_reaches_no_c_function() {
    for host in [
        "#[wasm_bindgen]\nextern \"C\" { fn one(a: i32) -> i32; }",
        "#[link(wasm_import_module = \"m\")]\nextern \"C\" { fn one(a: i32) -> i32; }",
        "unsafe extern \"C++\" { fn one(a: i32) -> i32; }",
        "#[link(name = \"kernel32\")]\nextern \"system\" { fn one(a: i32) -> i32; }",
    ] {
        let got = foreign(&[("h.rs", host), ("a.c", C)], 5, &["c-abi"]);
        assert_eq!(got, set(&[]), "{host}");
    }
    // Not of C linkage.
    let cpp =
        "int one(int a) { return a; }\nnamespace n { int two(int a) { return a; } }\n";
    let host = "extern \"C\" { fn one(a: i32) -> i32; fn two(a: i32) -> i32; }";
    assert_eq!(
        foreign(&[("h.rs", host), ("a.cpp", cpp)], 5, &["c-abi"]),
        set(&[])
    );
}

/// `malloc` is the C library's, unless the library named is the one the
/// definition lies in.
#[test]
fn a_c_library_name_binds_nothing_in_the_tree() {
    let c = "void *malloc(unsigned long n) { return 0; }\nchar *mkdtemp(char *t) { return t; }\nint write(int a) { return a; }\n";
    let families = ["c-abi", "pinvoke", "cgo", "dynamic-symbol"];
    for (file, host) in [
        ("h.rs", "extern \"C\" { fn malloc(n: usize) -> *mut u8; }"),
        (
            "n.cs",
            "class N { [DllImport(\"libc\")] static extern int write(int a); }",
        ),
        (
            "p.py",
            "import ctypes\nl = ctypes.CDLL(None)\ndef p():\n    l.write(1)\n",
        ),
        (
            "g.go",
            "package main\nimport \"C\"\nfunc g() { C.malloc(1) }\n",
        ),
        (
            "d.c",
            "void d(void *h) { dlsym(h, \"malloc\"); dlsym(h, \"mkdtemp\"); }\n",
        ),
    ] {
        let got = foreign(&[(file, host), ("heap.c", c)], 5, &families);
        assert_eq!(got, set(&[]), "{file}");
    }
    let cs = "class N { [DllImport(\"heap\")] static extern int write(int a); }";
    assert_eq!(
        foreign(&[("n.cs", cs), ("heap.c", c)], 5, &families),
        set(&["write -> heap.c:write Medium"])
    );
}

#[test]
fn a_dotnet_stub_reaches_the_function_of_its_entry_point() {
    let cs = r#"
partial class N {
  const string L = "calc";
  [DllImport(L, EntryPoint = "one", SetLastError = true)] private static extern int First(int a);
  [LibraryImport("calc", EntryPoint = "two")] internal static partial int Second(int a);
  [DllImport("kernel32.dll")] static extern int three(int a);
}
"#;
    assert_eq!(
        foreign(&[("n.cs", cs), ("a.c", C)], 5, &["pinvoke"]),
        set(&["First -> a.c:one Medium", "Second -> a.c:two Medium"])
    );
    let export = "class N { void Go() { var h = NativeLibrary.Load(\"x\"); var p = NativeLibrary.GetExport(h, \"one\"); } }";
    assert_eq!(
        lookups(&[("n.cs", export), ("a.c", C)], 5),
        set(&["Go -> a.c:one Medium"])
    );
}

#[test]
fn python_calls_a_library_it_loaded_and_nothing_else_by_that_name() {
    let py = r#"
import ctypes, sys
from ctypes import cdll
from cffi import FFI
if sys.platform == "win32":
    lib = ctypes.CDLL("calc.dll")
else:
    lib = ctypes.CDLL("./libcalc.so")
lib.two.argtypes = [ctypes.c_int]
def member(): return lib.one(1)
def attr():
    l = cdll.LoadLibrary("x")
    f = getattr(l, "two")
    return f(1)
class W:
    def __init__(self): self.l = ctypes.CDLL("x")
    def field(self): return self.l.three(1)
ffi = FFI()
C = ffi.dlopen("x")
def cffi_call(): return C.one(1)
def system(): return ctypes.windll.kernel32.two(1)
def shadowed(lib): return lib.one(1)
def other(thing): return thing.two(1)
"#;
    assert_eq!(
        lookups(&[("p.py", py), ("a.c", C)], 5),
        set(&[
            "attr -> a.c:two Medium",
            "cffi_call -> a.c:one Medium",
            "field -> a.c:three Medium",
            "member -> a.c:one Medium",
        ])
    );
}

#[test]
fn a_cgo_call_reaches_the_c_function() {
    let go = r#"package main

/*
static int two(int a) { return a; }
int three(int);
*/
import "C"

func g() { C.one(1); C.two(1); C.three(C.int(1)) }
"#;
    assert_eq!(
        foreign(&[("g.go", go), ("a.c", C)], 5, &["cgo"]),
        set(&["g -> a.c:one High", "g -> a.c:three High"])
    );
    let own =
        "package main\ntype T struct{}\nfunc (T) one(int) {}\nfunc g(C T) { C.one(1) }\n";
    assert_eq!(foreign(&[("g.go", own), ("a.c", C)], 5, &["cgo"]), set(&[]));
}

#[test]
fn c_looks_a_symbol_up_and_calls_through_it() {
    let host = r#"
static int (*fp)(int);
void load(void *h) { fp = (int (*)(int))dlsym(h, "one"); }
int use(void) { return fp(1); }
void win(HMODULE h) { GetProcAddress(h, "two"); }
int three_wrapped(int a) { int (*next)(int) = dlsym(RTLD_NEXT, "three"); return next(a); }
"#;
    assert_eq!(
        lookups(&[("h.c", host), ("a.c", C)], 5),
        set(&[
            "load -> a.c:one Medium",
            "use -> a.c:one Medium",
            "win -> a.c:two Medium",
        ])
    );
    // A proxy exports the names it forwards to the library it loads.
    let proxy = "int one(int a) { return a; }\nvoid load(void) { void *h = dlopen(\"real.so\", 1); dlsym(h, \"one\"); }\n";
    assert_eq!(lookups(&[("p.c", proxy)], 5), set(&[]));
    let own = "int one(int a) { return a; }\nvoid load(void) { dlsym(RTLD_DEFAULT, \"one\"); }\n";
    assert_eq!(
        lookups(&[("p.c", own)], 5),
        set(&["load -> p.c:one Medium"])
    );
}

/// koffi's `lib.func("int one(int)")`.
#[test]
fn a_koffi_prototype_names_its_function() {
    let js = "const koffi = require('koffi');\nconst lib = koffi.load('./x.so');\nfunction go() { const f = lib.func('int one(int a)'); return f(1); }\nfunction no(x) { return x.func('int two(int a)'); }\n";
    assert_eq!(
        lookups(&[("h.js", js), ("a.c", C)], 5),
        set(&["go -> a.c:one Medium"])
    );
}

/// A mock says nothing about which library the program is linked with.
#[test]
fn a_declaration_whose_only_definition_is_a_mock_is_no_certain_edge() {
    let rust =
        "extern \"C\" { fn hw_reset(a: i32); }\npub fn r() { unsafe { hw_reset(1); } }\n";
    let mock = "void hw_reset(int a) {}\n";
    assert_eq!(
        foreign(&[("src/r.rs", rust), ("tests/mock.c", mock)], 5, &["c-abi"]),
        set(&["hw_reset -> mock.c:hw_reset Medium"])
    );
    assert_eq!(
        foreign(&[("src/r.rs", rust), ("src/hw.c", mock)], 5, &["c-abi"]),
        set(&["hw_reset -> hw.c:hw_reset High"])
    );
}
