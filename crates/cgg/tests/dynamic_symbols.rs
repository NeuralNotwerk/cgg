//! Symbols looked up by a literal name in a library loaded at run time
//! (`lib.get(b"f")`, `dlsym`), tied to the definitions with C linkage; and
//! the names read at module level that are no callable's.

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
        .filter(|e| matches!(&e.via, cgg_core::Via::Ffi(f) if f == "dynamic-symbol"))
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

/// Past `--fanout-cap` no edge is drawn and the site says so.
#[test]
fn the_fan_out_is_bounded() {
    let c = "int plug_run(void) { return 2; }\n";
    let files = [("host.rs", HOST), ("a.c", c), ("b.c", c), ("c.c", c)];
    assert_eq!(lookups(&files, 3).len(), 3);
    assert!(lookups(&files, 2).is_empty());
}

#[test]
fn a_function_looked_up_is_not_dead() {
    let c = "int plug_run(void) { return 2; }\nint plug_other(void) { return 2; }\n";
    let header = "int plug_run(void);\n";
    let lazy = "use libloading::Library;\nstatic L: OnceLock<Library> = OnceLock::new();\nstatic F: LazyLock<F> = LazyLock::new(L.get().unwrap().get(b\"plug_run\"));\n";
    for (host, copies, cap) in [(HOST, 1, 5), (HOST, 3, 2), (lazy, 1, 5)] {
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
