//! Every integration test of the `cgg-taint-trace` crate, as one test
//! binary: one link instead of one per file, and one parallel pool. The
//! files stay where they are; a test's path is now `FILE::test_name`.
//!
//! Adding a test file: create `tests/NAME.rs` and add `pub mod NAME;` below
//! (`every_test_file_is_a_module_of_this_binary` fails until you do).
//! The modules are `pub` so that a file's `pub` items stay exempt from
//! the dead-code lint, as they were at the root of their own binary.

pub mod cli;
pub mod determinism;
pub mod engine;
pub mod passes;
pub mod selectors;
pub mod slice;
pub mod sql_sinks;
pub mod value_flows;

/// Every `tests/*.rs` file must be a module above: with `autotests = false`
/// cargo no longer builds a file it is not told about, so a new test file
/// left out of this list would silently never run.
#[test]
fn every_test_file_is_a_module_of_this_binary() {
    let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests");
    let me = include_str!("integration.rs");
    let mut missing = Vec::new();
    for entry in std::fs::read_dir(&dir).unwrap() {
        let path = entry.unwrap().path();
        if path.extension().is_none_or(|e| e != "rs") {
            continue;
        }
        let stem = path.file_stem().unwrap().to_string_lossy().into_owned();
        if stem != "integration" && !me.contains(&format!("\npub mod {stem};\n")) {
            missing.push(stem);
        }
    }
    assert!(
        missing.is_empty(),
        "tests/{}.rs not listed in tests/integration.rs: add `pub mod NAME;` for each",
        missing.join(".rs, tests/")
    );
}
