//! Assembly calls across files and into C, by symbol name.

use assert_cmd::Command;
use std::fs;
use std::path::Path;
use tempfile::TempDir;

fn write(dir: &Path, name: &str, body: &str) {
    let p = dir.join(name);
    fs::create_dir_all(p.parent().unwrap()).unwrap();
    fs::write(p, body).unwrap();
}

/// The edges as `source file:source -> target file:target confidence`.
fn edges(dir: &Path) -> Vec<String> {
    let out = Command::cargo_bin("cgg")
        .unwrap()
        .args(["-t", "json"])
        .arg(dir)
        .output()
        .unwrap();
    let g: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    let name = |id: &serde_json::Value| {
        let c = &g["callables"][id.as_str().unwrap()];
        let file = c["file"].to_string();
        let path = g["files"][file.trim_matches('"')]["path"].as_str().unwrap();
        let path = path.replace('\\', "/");
        let rel = path.rsplit_once("tree/").unwrap().1.to_string();
        format!("{rel}:{}", c["qualified_name"].as_str().unwrap())
    };
    let mut v: Vec<String> = g["edges"]
        .as_array()
        .unwrap()
        .iter()
        .map(|e| {
            format!(
                "{} -> {} {}",
                name(&e["src"]),
                name(&e["dst"]),
                e["confidence"].as_str().unwrap()
            )
        })
        .collect();
    v.sort();
    v
}

#[test]
fn a_call_reaches_the_label_another_file_exports() {
    let tmp = TempDir::new().unwrap();
    let t = tmp.path().join("tree");
    write(
        &t,
        "x.S",
        ".globl xm\nxm:\n\tcall loc\n\tret\nloc:\n\tret\n",
    );
    write(
        &t,
        "y.S",
        ".globl ym\nym:\n\tcall loc\n\tcall xm\n\tret\nloc:\n\tret\n",
    );
    // `loc` is exported by no file.
    write(&t, "z.S", ".globl zm\nzm:\n\tcall loc\n\tret\n");
    assert_eq!(
        edges(&t),
        vec![
            "x.S:xm -> x.S:loc high",
            "y.S:ym -> x.S:xm medium",
            "y.S:ym -> y.S:loc high",
        ]
    );
}

#[test]
fn c_and_assembly_meet_by_exported_name_and_instruction_set() {
    let tmp = TempDir::new().unwrap();
    let t = tmp.path().join("tree");
    write(
        &t,
        "arch/x86/a.S",
        "SYM_FUNC_START(copy)\n\tcall c_help\n\tcall hidden\n\tret\nSYM_FUNC_END(copy)\n",
    );
    write(&t, "arch/x86/use.c", "void u86(void) { copy(); }\n");
    write(
        &t,
        "arch/arm64/a.S",
        "ENTRY(copy)\n\tbl c_help\n\tret\nEND(copy)\n",
    );
    write(
        &t,
        "lib/c.c",
        "void c_help(void) {}\nstatic void hidden(void) {}\nvoid any(void) { copy(); }\n",
    );
    assert_eq!(
        edges(&t),
        vec![
            "arch/arm64/a.S:copy -> lib/c.c:c_help medium",
            "arch/x86/a.S:copy -> lib/c.c:c_help medium",
            "arch/x86/use.c:u86 -> arch/x86/a.S:copy medium",
            "lib/c.c:any -> arch/arm64/a.S:copy medium",
            "lib/c.c:any -> arch/x86/a.S:copy medium",
        ]
    );
}

#[test]
fn members_and_local_labels_are_no_symbols() {
    let tmp = TempDir::new().unwrap();
    let t = tmp.path().join("tree");
    write(
        &t,
        "a.S",
        ".globl start, _under\nstart:\n\tcall run\n\tret\nloop:\n\tjmp loop\n_under:\n\tret\n",
    );
    write(
        &t,
        "m.cpp",
        "struct S { void run() {} };\nvoid u(S &s) { s.start(); loop(); }\n",
    );
    write(&t, "c.c", "void under(void);\nvoid v(void) { under(); }\n");
    assert_eq!(
        edges(&t),
        vec![
            "a.S:loop -> a.S:loop high",
            "c.c:v -> a.S:_under medium",
            "c.c:v -> c.c:under high",
        ]
    );
}
