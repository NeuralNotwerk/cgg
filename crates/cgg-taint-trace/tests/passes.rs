//! The certain-edges pass: when the first pass gives up facts, a second
//! pass over the edges cgg marks with no uncertainty cause (no by-name
//! fan-out) adds the flows the caps cost. It is opt-in (`certain_pass`).

use std::fs;

use cgg_taint_trace::{GraphSource, TaintReport, TraceOptions};
use tempfile::TempDir;

fn trace_tree(files: &[(&str, &str)], opts: TraceOptions) -> TaintReport {
    let dir = TempDir::new().unwrap();
    for (name, body) in files {
        fs::write(dir.path().join(name), body).unwrap();
    }
    let graph = cgg::analyze(&cgg::RunOptions {
        jobs: 1,
        ..cgg::RunOptions::new(vec![dir.path().to_path_buf()])
    })
    .expect("cgg analysis")
    .graph;
    cgg_taint_trace::trace(&TraceOptions {
        root: dir.path().to_path_buf(),
        graph: GraphSource::Graph(Box::new(graph)),
        ..opts
    })
    .expect("taint trace")
    .report
}

fn options() -> TraceOptions {
    TraceOptions {
        sources: vec!["views\\.source$@return".into()],
        sinks: vec!["^os\\.system$@*".into()],
        ..TraceOptions::new(GraphSource::Text(String::new()))
    }
}

/// Four in-tree classes with a `first` method each, which cgg binds a call
/// through an untyped receiver to by name alone (`name-only`), and one
/// certain path (`run_it`) from the same source to the same sink.
const FANOUT: [(&str, &str); 2] = [
    (
        "plugins.py",
        "import os\n\n\
         class A:\n    def first(self, v):\n        return os.system(\"a \" + v)\n\n\
         class B:\n    def first(self, v):\n        return os.system(\"b \" + v)\n\n\
         class C:\n    def first(self, v):\n        return os.system(\"c \" + v)\n\n\
         class D:\n    def first(self, v):\n        return os.system(\"d \" + v)\n",
    ),
    (
        "views.py",
        "import os\n\n\
         def source():\n    return 'x'\n\n\
         def run_it(v):\n    os.system(v)\n\n\
         def handle(db):\n    name = source()\n    db.filter(name).first(name)\n    run_it(name)\n",
    ),
];

/// The fixed-point budget that leaves the first pass short of the flow
/// while the certain pass, with fewer callables to settle, reaches it.
const BUDGET: usize = 3;

fn certain_path_findings(report: &TaintReport) -> Vec<(&str, bool)> {
    report
        .findings
        .iter()
        .map(|f| {
            (
                f.trace
                    .iter()
                    .rfind(|s| s.kind == "sink")
                    .map_or("", |s| s.callable.as_str()),
                f.certain_path,
            )
        })
        .collect()
}

/// A first pass that runs out of its budget on callables reached only
/// through name-only edges loses the certain flow; the certain pass finds
/// it and the merged report carries it, marked `certain_path`.
#[test]
fn the_certain_pass_recovers_a_flow_the_first_pass_lost() {
    let single = trace_tree(
        &FANOUT,
        TraceOptions {
            unit_pass_budget: Some(BUDGET),
            ..options()
        },
    );
    assert!(!single.stats.converged, "{:#?}", single.stats);
    assert!(
        !single
            .findings
            .iter()
            .any(|f| f.trace.iter().any(|s| s.callable.ends_with("run_it"))),
        "the first pass must lose the certain flow: {:#?}",
        single.findings
    );
    assert!(single.stats.certain_pass.is_none());
    let json = serde_json::to_value(&single).unwrap();
    assert!(json["stats"].get("certain_pass").is_none());

    let merged = trace_tree(
        &FANOUT,
        TraceOptions {
            certain_pass: true,
            unit_pass_budget: Some(BUDGET),
            ..options()
        },
    );
    let pass = merged
        .stats
        .certain_pass
        .as_ref()
        .expect("certain pass block");
    assert!(pass.ran);
    assert_eq!(pass.reason, "first-pass-incomplete");
    let outcome = pass.outcome.as_ref().unwrap();
    assert!(outcome.converged, "{outcome:#?}");
    assert!(outcome.added_findings >= 1, "{outcome:#?}");
    assert!(outcome.skipped_uncertain_edges >= 1, "{outcome:#?}");
    let recovered = merged
        .findings
        .iter()
        .find(|f| f.trace.iter().any(|s| s.callable.ends_with("run_it")))
        .unwrap_or_else(|| panic!("{:#?}", certain_path_findings(&merged)));
    assert!(recovered.certain_path);
    assert!(recovered.trace.iter().all(|s| s.uncertain.is_none()));
    // The whole report is still incomplete: flows through uncertain edges
    // the first pass dropped stay missing.
    assert!(!merged.stats.complete);
    assert!(
        merged
            .limitations
            .iter()
            .any(|l| l.contains("stats.certain_pass"))
    );
    // Every first-pass finding is still there.
    for finding in &single.findings {
        assert!(
            merged.findings.iter().any(|f| f.rule == finding.rule
                && f.source == finding.source
                && f.sink == finding.sink
                && f.callable == finding.callable
                && f.line == finding.line),
            "{finding:#?}"
        );
    }
    let mut text = Vec::new();
    cgg_taint_trace::render_text(&merged, &mut text).unwrap();
    assert!(
        String::from_utf8(text)
            .unwrap()
            .contains("Certain-edges pass (first-pass-incomplete)")
    );
}

/// A complete first pass needs no second one, and a first pass that already
/// followed only certain edges is the certain pass.
#[test]
fn the_certain_pass_runs_only_when_needed() {
    let complete = trace_tree(
        &FANOUT,
        TraceOptions {
            certain_pass: true,
            ..options()
        },
    );
    assert!(complete.stats.converged);
    let pass = complete.stats.certain_pass.as_ref().unwrap();
    assert!(!pass.ran);
    assert_eq!(pass.reason, "first-pass-complete");
    assert!(pass.outcome.is_none());
    let json = serde_json::to_value(&complete).unwrap();
    assert_eq!(
        json["stats"]["certain_pass"],
        serde_json::json!({"ran": false, "reason": "first-pass-complete"})
    );
    // Both flows are found; the one through a name-only edge is not a
    // certain path, the direct one is.
    let marks = certain_path_findings(&complete);
    assert!(marks.iter().any(|(_, certain)| !certain), "{marks:?}");
    for finding in &complete.findings {
        let uncertain = finding
            .trace
            .iter()
            .any(|s| s.uncertain.is_some() || s.binding == Some("name"));
        assert_eq!(finding.certain_path, !uncertain, "{finding:#?}");
    }

    let certain = trace_tree(
        &FANOUT,
        TraceOptions {
            skip_uncertain: vec!["all".into()],
            no_name_fanout: true,
            certain_pass: true,
            unit_pass_budget: Some(BUDGET),
            ..options()
        },
    );
    let pass = certain.stats.certain_pass.as_ref().unwrap();
    assert!(!pass.ran);
    assert_eq!(pass.reason, "first-pass-certain");
}

/// Forced on a complete first pass (the test-only switch the corpus check
/// uses), the certain pass adds nothing and the report's findings keep
/// their identity; the flows both passes found carry its trace.
#[test]
fn a_forced_certain_pass_on_a_complete_run_adds_nothing() {
    let plain = trace_tree(&FANOUT, options());
    let forced = trace_tree(
        &FANOUT,
        TraceOptions {
            force_certain_pass: true,
            ..options()
        },
    );
    let pass = forced.stats.certain_pass.as_ref().unwrap();
    assert!(pass.ran);
    assert_eq!(pass.reason, "forced");
    let outcome = pass.outcome.as_ref().unwrap();
    assert_eq!(outcome.added_findings, 0, "{outcome:#?}");
    assert!(outcome.certain_traces >= 1, "{outcome:#?}");
    assert_eq!(plain.findings.len(), forced.findings.len());
    for (a, b) in plain.findings.iter().zip(&forced.findings) {
        // Each run has its own temporary directory: compare file names.
        let file = |path: &str| path.rsplit(['/', '\\']).next().unwrap().to_string();
        assert_eq!(
            (
                &a.rule,
                &a.source,
                &a.sink,
                &a.callable,
                file(&a.path),
                a.line
            ),
            (
                &b.rule,
                &b.source,
                &b.sink,
                &b.callable,
                file(&b.path),
                b.line
            )
        );
    }
}

/// A run whose certain pass adds findings writes the same report every time.
#[test]
fn a_merged_report_is_deterministic() {
    let dir = TempDir::new().unwrap();
    for (name, body) in FANOUT {
        fs::write(dir.path().join(name), body).unwrap();
    }
    let run = || {
        let graph = cgg::analyze(&cgg::RunOptions {
            jobs: 1,
            ..cgg::RunOptions::new(vec![dir.path().to_path_buf()])
        })
        .unwrap()
        .graph;
        let report = cgg_taint_trace::trace(&TraceOptions {
            root: dir.path().to_path_buf(),
            graph: GraphSource::Graph(Box::new(graph)),
            certain_pass: true,
            unit_pass_budget: Some(BUDGET),
            ..options()
        })
        .unwrap()
        .report;
        serde_json::to_string(&report).unwrap()
    };
    let first = run();
    assert!(first.contains("\"added_findings\":"), "{first}");
    for _ in 0..4 {
        assert_eq!(run(), first);
    }
}
