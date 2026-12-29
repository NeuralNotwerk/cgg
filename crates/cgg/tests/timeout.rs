//! `RunOptions::timeout_ms` stops a run with an error of its own.

use std::path::PathBuf;
use std::time::Instant;

use cgg::RunOptions;

fn tree() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../cgg-walk")
}

#[test]
fn a_run_past_its_limit_stops_with_an_error() {
    let opts = RunOptions {
        // The parser and resolver crates: seconds of work in a debug build.
        paths: vec![PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../cgg-resolve")],
        timeout_ms: Some(20),
        jobs: 2,
        ..RunOptions::default()
    };
    let err = cgg::analyze(&opts).expect_err("stopped");
    assert!(err.to_string().contains("time limit of 20 ms"), "{err:#}");

    // The next run in the process has its own limit, or none.
    let ok = cgg::analyze(&RunOptions::new(vec![tree()])).expect("runs");
    assert!(!ok.graph.callables.is_empty());
}

#[test]
fn a_limit_that_is_not_reached_changes_nothing() {
    let plain = cgg::analyze(&RunOptions::new(vec![tree()])).unwrap();
    for ms in [600_000, u64::MAX] {
        let limited = cgg::analyze(&RunOptions {
            timeout_ms: Some(ms),
            ..RunOptions::new(vec![tree()])
        })
        .unwrap();
        let ids = |g: &cgg::Graph| g.callables.keys().copied().collect::<Vec<_>>();
        assert_eq!(ids(&plain.graph), ids(&limited.graph));
        assert_eq!(plain.graph.edges.len(), limited.graph.edges.len());
    }
}

/// Full-path enumeration can visit exponentially many partial paths, all in
/// one step of the run.
#[test]
fn full_path_enumeration_stops_too() {
    let tmp = tempfile::tempdir().unwrap();
    let mut src = String::from("def lonely():\n    pass\n\n");
    for i in 0..60 {
        let (a, b) = (i + 1, i + 2);
        src.push_str(&format!("def f{i}():\n    f{a}()\n    f{b}()\n\n"));
    }
    src.push_str("def f60():\n    pass\n\ndef f61():\n    pass\n");
    std::fs::write(tmp.path().join("a.py"), src).unwrap();
    let started = Instant::now();
    let err = cgg::analyze(&RunOptions {
        // No path from `f0` holds it, so `max_paths` never ends the walk.
        filter: vec!["lonely$".into()],
        hops: 0,
        timeout_ms: Some(3_000),
        ..RunOptions::new(vec![tmp.path().to_path_buf()])
    })
    .expect_err("stopped");
    assert!(err.to_string().contains("time limit"), "{err:#}");
    assert!(started.elapsed().as_secs() < 30);
}
