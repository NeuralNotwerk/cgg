//! The analysis engine's behaviour, ported from cgg PR #29: each fixture
//! is analyzed by cgg in memory and traced through the library.

use std::fs;

use std::path::Path;

use cgg_taint_trace::{GraphSource, RulesSource, TraceOptions};
use tempfile::TempDir;

/// The cgg graph of `paths`, as `cgg::analyze` builds it by default.
fn graph_of(paths: Vec<std::path::PathBuf>) -> cgg::Graph {
    cgg::analyze(&cgg::RunOptions {
        jobs: 1,
        ..cgg::RunOptions::new(paths)
    })
    .expect("cgg analysis")
    .graph
}

fn trace_in(
    dir: &Path,
    opts: TraceOptions,
) -> anyhow::Result<cgg_taint_trace::TaintReport> {
    let graph = graph_of(vec![dir.to_path_buf()]);
    cgg_taint_trace::trace(&TraceOptions {
        root: dir.to_path_buf(),
        ..TraceOptions {
            graph: GraphSource::Graph(Box::new(graph)),
            ..opts
        }
    })
    .map(|o| o.report)
}

fn empty() -> TraceOptions {
    TraceOptions::new(GraphSource::Text(String::new()))
}

fn analyze_fixture(body: &str, sanitizers: &[&str]) -> cgg_taint_trace::TaintReport {
    analyze_fixture_with_selectors(body, "source$@return", "sink$@#0", sanitizers)
}

fn analyze_fixture_with_selectors(
    body: &str,
    source: &str,
    sink: &str,
    sanitizers: &[&str],
) -> cgg_taint_trace::TaintReport {
    let dir = TempDir::new().unwrap();
    fs::write(dir.path().join("app.py"), body).unwrap();
    trace_in(
        dir.path(),
        TraceOptions {
            sources: vec![source.into()],
            sinks: vec![sink.into()],
            sanitizers: sanitizers.iter().map(|s| s.to_string()).collect(),
            ..empty()
        },
    )
    .expect("taint analysis")
}

#[test]
fn sanitizer_without_a_rule_is_rejected() {
    let dir = TempDir::new().unwrap();
    fs::write(dir.path().join("app.py"), "def f():\n    pass\n").unwrap();
    let Err(err) = trace_in(
        dir.path(),
        TraceOptions {
            sanitizers: vec!["clean$".into()],
            ..empty()
        },
    ) else {
        panic!("a sanitizer with no source or sink must not be ignored");
    };
    assert!(err.to_string().contains("a sanitizer needs"), "{err}");
}

#[test]
fn direct_source_to_sink_is_reported() {
    let report = analyze_fixture(
        "def source():\n    return 'unsafe'\n\n\
         def sink(value):\n    pass\n\n\
         def direct():\n    sink(source())\n",
        &[],
    );
    assert_eq!(report.findings.len(), 1);
    assert!(report.findings[0].callable.ends_with("direct"));
    assert!(
        report.findings[0]
            .trace
            .iter()
            .any(|s| s.operation.contains("source call"))
    );
}

#[test]
fn taint_crosses_parameters_and_returns() {
    let report = analyze_fixture(
        "def source():\n    return 'unsafe'\n\n\
         def sink(value):\n    pass\n\n\
         def relay(value):\n    return value\n\n\
         def interprocedural():\n    sink(relay(source()))\n",
        &[],
    );
    assert_eq!(report.findings.len(), 1);
    let operations: Vec<_> = report.findings[0]
        .trace
        .iter()
        .map(|step| step.operation.as_str())
        .collect();
    assert!(
        operations
            .iter()
            .any(|op| op.contains("passed to") && op.contains("relay")),
        "{operations:?}"
    );
    assert!(
        operations
            .iter()
            .any(|op| op.contains("received return") && op.contains("relay")),
        "{operations:?}"
    );
}

#[test]
fn sanitizer_removes_taint_from_its_return() {
    let report = analyze_fixture(
        "def source():\n    return 'unsafe'\n\n\
         def sink(value):\n    pass\n\n\
         def clean(value):\n    return value\n\n\
         def sanitized():\n    sink(clean(source()))\n",
        &["clean$"],
    );
    assert!(report.findings.is_empty());
}

#[test]
fn unrelated_tainted_local_does_not_flow_to_sink() {
    let report = analyze_fixture(
        "def source():\n    return 'unsafe'\n\n\
         def sink(value):\n    pass\n\n\
         def non_flow():\n    unused = source()\n    sink('safe')\n",
        &[],
    );
    assert!(report.findings.is_empty());
}

#[test]
fn callable_parameter_can_be_modeled_as_a_source() {
    let dir = TempDir::new().unwrap();
    fs::write(
        dir.path().join("app.py"),
        "def sink(value):\n    pass\n\ndef endpoint(request):\n    sink(request)\n",
    )
    .unwrap();
    let report = trace_in(
        dir.path(),
        TraceOptions {
            sources: vec!["endpoint$@request".into()],
            sinks: vec!["sink$@#0".into()],
            ..empty()
        },
    )
    .unwrap();
    assert_eq!(report.findings.len(), 1);
}

#[test]
fn same_named_external_call_is_not_bound_to_local_function() {
    let report = analyze_fixture(
        "def source():\n    return 'unsafe'\n\n\
         def sink(value):\n    pass\n\n\
         def markdown(raw):\n    safe = md.markdown(raw)\n    sink(safe)\n\n\
         def run():\n    markdown(source())\n",
        &[],
    );
    assert_eq!(report.findings.len(), 1);
    assert!(
        report.findings[0]
            .trace
            .iter()
            .any(|step| step.callable.ends_with("markdown"))
    );
}

#[test]
fn registered_callback_receives_taint_through_mapping_dispatch() {
    let report = analyze_fixture(
        "REGISTRY = {}\n\n\
         def register(key, callback):\n    REGISTRY[key] = callback\n\n\
         def source():\n    return 'unsafe'\n\n\
         def sink(value):\n    pass\n\n\
         def callback(value):\n    sink(value)\n\n\
         register('kind', callback)\n\n\
         def dispatch(value):\n    selected = REGISTRY['kind']\n    selected(value)\n\n\
         def run():\n    dispatch(source())\n",
        &[],
    );
    assert_eq!(report.findings.len(), 1);
    assert!(
        report.findings[0]
            .trace
            .iter()
            .any(|step| step.callable.ends_with("callback"))
    );
}

#[test]
fn dynamic_receiver_and_bound_callable_preserve_object_taint() {
    let report = analyze_fixture(
        "class Decoder:\n    def sink(self, value):\n        pass\n\n\
         class Image:\n    def load(self):\n        read = self.payload.read\n        data = read()\n        decoder = self.decoder\n        decoder.sink(data)\n\n\
         def source():\n    return b'unsafe'\n\n\
         def run():\n    image = external_factory(source())\n    image.load()\n",
        &[],
    );
    assert_eq!(report.findings.len(), 1);
    assert!(
        report.findings[0]
            .trace
            .iter()
            .any(|step| step.callable.ends_with("Image.load"))
    );
}

#[test]
fn registered_inherited_method_resolves_to_base_declaration() {
    let report = analyze_fixture(
        "REGISTRY = {}\n\n\
         def register(key, callback):\n    REGISTRY[key] = callback\n\n\
         def source():\n    return 'unsafe'\n\n\
         def sink(value):\n    pass\n\n\
         class Base:\n    def callback(self, value):\n        sink(value)\n\n\
         class Derived(Base):\n    pass\n\n\
         register('kind', Derived.callback)\n\n\
         def dispatch(value):\n    selected = REGISTRY['kind']\n    selected(None, value)\n\n\
         def run():\n    dispatch(source())\n",
        &[],
    );
    assert_eq!(report.findings.len(), 1);
}

#[test]
fn registered_factory_provenance_selects_ambiguous_sink_method() {
    let report = analyze_fixture_with_selectors(
        "REGISTRY = {}\n\n\
         def register(key, decoder):\n    REGISTRY[key] = decoder\n\n\
         def source():\n    return b'unsafe'\n\n\
         class Selected:\n    def decode(self, buffer):\n        pass\n\n\
         class Unrelated:\n    def decode(self, buffer):\n        pass\n\n\
         register('kind', Selected)\n\n\
         def get_decoder(name):\n    decoder = REGISTRY[name]\n    return decoder()\n\n\
         def load():\n    decoder = get_decoder('kind')\n    decoder.decode(source())\n",
        "source$@return",
        "Selected\\.decode$@buffer",
        &[],
    );
    assert_eq!(report.findings.len(), 1, "{report:#?}");
    assert!(report.findings[0].callable.ends_with("load"));
    assert!(report.stats.propagated_registry_aliases >= 1);
}

#[test]
fn branch_join_preserves_a_possible_tainted_value() {
    let report = analyze_fixture(
        "def source():\n    return 'unsafe'\n\n\
         def sink(value):\n    pass\n\n\
         def branch(flag):\n    value = source()\n    if flag:\n        value = 'clean'\n    sink(value)\n",
        &[],
    );
    assert_eq!(report.findings.len(), 1, "{report:#?}");
}

#[test]
fn match_patterns_bind_tainted_subjects() {
    let report = analyze_fixture(
        "def source():\n    return ['unsafe']\n\n\
         def sink(value):\n    pass\n\n\
         def patterned():\n    value = source()\n    match value:\n        case [captured]:\n            sink(captured)\n",
        &[],
    );
    assert_eq!(report.findings.len(), 1, "{report:#?}");
}

#[test]
fn attribute_and_subscript_assignments_taint_their_container() {
    let report = analyze_fixture(
        "def source():\n    return 'unsafe'\n\n\
         def sink(value):\n    pass\n\n\
         class Box:\n    pass\n\n\
         def assignments():\n    box = Box()\n    box.value = source()\n    sink(box.value)\n    values = []\n    values[0] = source()\n    sink(values[0])\n",
        &[],
    );
    assert_eq!(report.findings.len(), 2, "{report:#?}");
}

#[test]
fn bounded_access_paths_do_not_taint_sibling_fields() {
    let report = analyze_fixture(
        "def source():\n    return 'unsafe'\n\n\
         def sink(value):\n    pass\n\n\
         class Box:\n    pass\n\n\
         def fields():\n    box = Box()\n    box.bad = source()\n    box.safe = 'clean'\n    sink(box.bad)\n    sink(box.safe)\n",
        &[],
    );
    assert_eq!(report.findings.len(), 1, "{report:#?}");
}

#[test]
fn receiver_mutations_propagate_across_method_calls() {
    let report = analyze_fixture(
        r#"def source():
    return "unsafe"

def sink(value):
    pass

class Box:
    def taint(self):
        self.bad = source()

    def relay(self):
        self.taint()

    def consume(self):
        self.relay()
        sink(self.bad)
"#,
        &[],
    );
    assert_eq!(report.findings.len(), 1, "{report:#?}");
    assert!(
        report.findings[0]
            .trace
            .iter()
            .any(|step| step.operation.contains("mutated receiver"))
    );
}

#[test]
fn nested_functions_and_lambdas_capture_tainted_values() {
    let report = analyze_fixture(
        r#"def source():
    return "unsafe"

def sink(value):
    pass

def outer():
    captured = source()
    def nested():
        sink(captured)
    callback = lambda: sink(captured)
    nested()
    callback()
"#,
        &[],
    );
    // The captured source enters each inlined body from `outer`, so both
    // issues are placed at their call sites there; traces show the sinks.
    assert_eq!(report.findings.len(), 2, "{report:#?}");
    assert!(
        report
            .findings
            .iter()
            .all(|finding| finding.callable.ends_with("outer"))
    );
    assert!(report.findings.iter().any(|finding| {
        finding
            .trace
            .iter()
            .any(|step| step.callable.ends_with("nested"))
    }));
    assert!(report.findings.iter().any(|finding| {
        finding.trace.iter().any(|step| {
            step.callable.contains("lambda") || step.callable.ends_with("callback")
        })
    }));
}

#[test]
fn partial_carries_bound_taint_to_its_target() {
    let report = analyze_fixture(
        r#"from functools import partial

def source():
    return "unsafe"

def sink(value):
    pass

def run():
    callback = partial(sink, source())
    callback()
"#,
        &[],
    );
    assert_eq!(report.findings.len(), 1, "{report:#?}");
}

#[test]
fn property_getters_propagate_their_return_taint() {
    let report = analyze_fixture(
        r#"def source():
    return "unsafe"

def sink(value):
    pass

class Box:
    @property
    def value(self):
        return source()

def run():
    box = Box()
    sink(box.value)
"#,
        &[],
    );
    assert_eq!(report.findings.len(), 1, "{report:#?}");
}

#[test]
fn implicit_string_conversion_uses_dunder_return_taint() {
    let report = analyze_fixture(
        r#"def source():
    return "unsafe"

def sink(value):
    pass

class Box:
    def __str__(self):
        return source()

def run():
    sink(str(Box()))
"#,
        &[],
    );
    assert_eq!(report.findings.len(), 1, "{report:#?}");
}

#[test]
fn global_accesses_can_be_sources_and_sinks() {
    let source_report = analyze_fixture_with_selectors(
        r#"SECRET = "modeled"

def sink(value):
    pass

def read_global():
    sink(SECRET)
"#,
        r"global:(^|\.)SECRET$",
        "sink$@#0",
        &[],
    );
    assert_eq!(source_report.findings.len(), 1, "{source_report:#?}");

    let sink_report = analyze_fixture_with_selectors(
        r#"def source():
    return "unsafe"

def write_global():
    global TARGET
    TARGET = source()
"#,
        "source$@return",
        r"global:(^|\.)TARGET$",
        &[],
    );
    assert_eq!(sink_report.findings.len(), 1, "{sink_report:#?}");
}

#[test]
fn callable_return_can_be_a_sink() {
    let report = analyze_fixture_with_selectors(
        r#"def source():
    return "unsafe"

def relay(value):
    return value

def run():
    relay(source())
"#,
        "source$@return",
        "relay$@return",
        &[],
    );
    assert_eq!(report.findings.len(), 1, "{report:#?}");
}

#[test]
fn parameter_sanitizers_block_only_the_selected_argument() {
    let report = analyze_fixture(
        r#"def source():
    return "unsafe"

def sink(value):
    pass

def clean(value):
    return value

def run():
    sink(clean(source()))
"#,
        &["clean$@value"],
    );
    assert!(report.findings.is_empty(), "{report:#?}");
}

#[test]
fn return_sanitizers_do_not_hide_sinks_inside_the_callable() {
    let report = analyze_fixture(
        r#"def source():
    return "unsafe"

def sink(value):
    pass

def inspect_and_clean(value):
    sink(value)
    return value

def run():
    inspect_and_clean(source())
"#,
        &["inspect_and_clean$@return"],
    );
    assert_eq!(report.findings.len(), 1, "{report:#?}");
    // The issue is placed at the call site that supplies the source; the
    // trace still shows the sink inside the sanitizing callable.
    assert!(report.findings[0].callable.ends_with("run"));
    assert!(
        report.findings[0]
            .trace
            .iter()
            .any(|step| step.callable.ends_with("inspect_and_clean"))
    );
}

#[test]
fn finally_observes_taint_from_try_and_except_paths() {
    let report = analyze_fixture(
        r#"def source():
    return "unsafe"

def sink(value):
    pass

def run(flag):
    value = None
    try:
        value = source()
    except Exception:
        value = source()
    finally:
        sink(value)
"#,
        &[],
    );
    assert_eq!(report.findings.len(), 1, "{report:#?}");
}

#[test]
fn unrelated_dunder_does_not_capture_builtin_iterator_calls() {
    let report = analyze_fixture(
        r#"def source():
    return "unsafe"

def sink(value):
    pass

class Other:
    def __iter__(self):
        return iter([])

def run():
    sink(next(iter([source()])))
"#,
        &[],
    );
    assert_eq!(report.findings.len(), 1, "{report:#?}");
}

fn analyze_rules(body: &str, rules: &str) -> cgg_taint_trace::TaintReport {
    let dir = TempDir::new().unwrap();
    fs::write(dir.path().join("app.py"), body).unwrap();
    let rules_path = dir.path().join("rules.json");
    fs::write(&rules_path, rules).unwrap();
    trace_in(
        dir.path(),
        TraceOptions {
            rules: Some(RulesSource::Path(rules_path)),
            ..empty()
        },
    )
    .expect("taint analysis")
}

fn findings_of<'r>(
    report: &'r cgg_taint_trace::TaintReport,
    rule: &str,
) -> Vec<&'r cgg_taint_trace::TaintFinding> {
    report
        .findings
        .iter()
        .filter(|finding| finding.rule == rule)
        .collect()
}

#[test]
fn rules_file_reports_by_rule_and_requires_transforms_in_order() {
    let report = analyze_rules(
        r#"def source():
    return "unsafe"

def sink(value):
    pass

def transform_x(value):
    return value

def plain():
    sink(source())

def transformed():
    sink(transform_x(source()))
"#,
        r#"{"rules": [
            {"id": "plain", "sources": ["source$"], "sinks": ["sink$@#0"]},
            {"id": "transformed", "sources": ["source$"], "sinks": ["sink$@#0"],
             "transforms": ["transform_x$"]}
        ]}"#,
    );
    let plain = findings_of(&report, "plain");
    let transformed = findings_of(&report, "transformed");
    assert_eq!(plain.len(), 1, "{report:#?}");
    assert!(plain[0].callable.ends_with(".plain"));
    assert_eq!(transformed.len(), 1, "{report:#?}");
    assert!(transformed[0].callable.ends_with(".transformed"));
}

#[test]
fn source_sanitizers_stop_applying_after_a_transform() {
    let report = analyze_rules(
        r#"def source():
    return "unsafe"

def sink(value):
    pass

def transform_x(value):
    return value

def clean(value):
    return value

def cleaned_first():
    sink(transform_x(clean(source())))

def cleaned_after():
    sink(clean(transform_x(source())))
"#,
        r#"{"rules": [
            {"id": "r", "sources": ["source$"], "sinks": ["sink$@#0"],
             "transforms": ["transform_x$"],
             "sanitizers": [{"selector": "clean$@return", "role": "source"}]}
        ]}"#,
    );
    assert_eq!(report.findings.len(), 1, "{report:#?}");
    assert!(report.findings[0].callable.ends_with(".cleaned_after"));
}

#[test]
fn partner_rules_need_both_sources_at_different_arguments() {
    let report = analyze_rules(
        r#"def user():
    return "id"

def context():
    return "vc"

def combine(a, b):
    pass

def both():
    combine(user(), context())

def only_user():
    combine(user(), 1)

def wrap(x):
    combine(x, context())

def through_wrapper():
    wrap(user())
"#,
        r#"{"rules": [
            {"id": "combined", "sources": ["user$"], "sinks": ["combine$@a"],
             "partner": {"sources": ["context$"], "sinks": ["combine$@b"]}}
        ]}"#,
    );
    let mut callables: Vec<_> = report
        .findings
        .iter()
        .map(|finding| finding.callable.rsplit('.').next().unwrap().to_string())
        .collect();
    callables.sort();
    assert_eq!(callables, ["both", "through_wrapper"], "{report:#?}");
}

#[test]
fn literal_sinks_match_the_format_template() {
    let report = analyze_rules(
        r#"def source():
    return "unsafe"

def bracketed():
    "<{}>".format(source())

def plain():
    "{}".format(source())
"#,
        r#"{"rules": [
            {"id": "r", "sources": ["source$"], "sinks": ["literal:^<.*>$"]}
        ]}"#,
    );
    assert_eq!(report.findings.len(), 1, "{report:#?}");
    assert!(report.findings[0].callable.ends_with(".bracketed"));
}

#[test]
fn decorated_calls_flow_through_the_wrapper_to_the_caller() {
    let report = analyze_fixture(
        r#"def source():
    return "unsafe"

def sink(value):
    pass

def logged(f):
    def inner(*args, **kwargs):
        return f(*args, **kwargs)
    return inner

@logged
def consume(value):
    sink(value)

def run():
    consume(source())
"#,
        &[],
    );
    assert_eq!(report.findings.len(), 1, "{report:#?}");
    assert!(report.findings[0].callable.ends_with(".run"));
}

#[test]
fn declared_receivers_dispatch_to_subclass_overrides() {
    let report = analyze_fixture(
        r#"def source():
    return "unsafe"

def sink(value):
    pass

class Base:
    def handle(self, value):
        pass

class Derived(Base):
    def handle(self, value):
        sink(value)

def run(handler: Base):
    handler.handle(source())
"#,
        &[],
    );
    assert_eq!(report.findings.len(), 1, "{report:#?}");
    assert!(report.findings[0].callable.ends_with(".run"));
}

#[test]
fn constructor_arguments_taint_only_their_fields() {
    let report = analyze_fixture(
        r#"def source():
    return "unsafe"

def sink(value):
    pass

class Pair:
    def __init__(self, first, second):
        self.first = first
        self.second = second

def run():
    pair = Pair(source(), "clean")
    sink(pair.second)
    sink(pair.first)
"#,
        &[],
    );
    assert_eq!(report.findings.len(), 1, "{report:#?}");
    assert_eq!(report.findings[0].line, 15);
}

/// Findings for `body` placed after `source()` and `sink(value)` stubs.
fn findings_after_stubs(body: &str) -> usize {
    let source = format!(
        "def source():\n    return input()\n\ndef sink(value):\n    pass\n\n{body}"
    );
    analyze_fixture(&source, &[]).findings.len()
}

#[test]
fn statements_after_return_raise_break_and_continue_do_not_run() {
    for body in [
        "def f():\n    return\n    sink(source())\n",
        "def f():\n    raise ValueError()\n    sink(source())\n",
        "def f(items):\n    for item in items:\n        break\n        sink(source())\n",
        "def f(items):\n    while items:\n        continue\n        sink(source())\n",
        "def f(flag):\n    if flag:\n        return\n    else:\n        raise ValueError()\n    sink(source())\n",
    ] {
        assert_eq!(findings_after_stubs(body), 0, "{body}");
    }
    // A branch that falls through still reaches the code after it.
    assert_eq!(
        findings_after_stubs(
            "def f(flag):\n    if flag:\n        return\n    sink(source())\n"
        ),
        1
    );
}

#[test]
fn a_returning_finally_replaces_the_pending_return() {
    let call = "\ndef main():\n    sink(helper())\n";
    let overridden = "def helper():\n    try:\n        return source()\n    finally:\n        return ''\n";
    let from_finally = "def helper():\n    try:\n        return ''\n    finally:\n        return source()\n";
    assert_eq!(findings_after_stubs(&format!("{overridden}{call}")), 0);
    assert_eq!(findings_after_stubs(&format!("{from_finally}{call}")), 1);
}

#[test]
fn except_as_binds_the_raised_exception() {
    let body = "class Problem(Exception):\n    pass\n\n\
                def main():\n    try:\n        raise Problem(source())\n    except Problem as error:\n        sink(str(error))\n";
    assert_eq!(findings_after_stubs(body), 1);
}

#[test]
fn writes_through_one_name_are_seen_through_its_aliases() {
    for (body, expected) in [
        (
            "def main():\n    a = ['']\n    b = a\n    b[0] = source()\n    sink(a[0])\n",
            1,
        ),
        (
            "def main():\n    a = [source()]\n    b = a\n    b[0] = ''\n    sink(a[0])\n",
            0,
        ),
        (
            "def mutate(items):\n    items[0] = source()\n\n\
             def main():\n    original = ['']\n    alias = original\n    mutate(alias)\n    sink(original[0])\n",
            1,
        ),
        // Rebinding the original leaves the alias on the old object.
        (
            "def main():\n    a = [source()]\n    b = a\n    a = ['']\n    sink(b[0])\n",
            1,
        ),
        (
            "def main():\n    a = ['']\n    b = a\n    a = [source()]\n    sink(b[0])\n",
            0,
        ),
    ] {
        assert_eq!(findings_after_stubs(body), expected, "{body}");
    }
}

#[test]
fn lambdas_read_their_free_variables_when_called() {
    let late_taint =
        "def main():\n    x = ''\n    f = lambda: x\n    x = source()\n    sink(f())\n";
    let late_clean =
        "def main():\n    x = source()\n    f = lambda: x\n    x = ''\n    sink(f())\n";
    assert_eq!(findings_after_stubs(late_taint), 1);
    assert_eq!(findings_after_stubs(late_clean), 0);
}

#[test]
fn packed_arguments_reach_the_sink_they_are_unpacked_into() {
    for body in [
        "def forward(*args):\n    sink(*args)\n\ndef main():\n    forward(source())\n",
        "def forward(*args):\n    for arg in args:\n        sink(arg)\n\ndef main():\n    forward(source())\n",
        "def forward(**kwargs):\n    sink(**kwargs)\n\ndef main():\n    forward(value=source())\n",
    ] {
        assert_eq!(findings_after_stubs(body), 1, "{body}");
    }
}

#[test]
fn class_attributes_are_read_through_instances_and_subclasses() {
    for body in [
        "class Box:\n    value = ''\n\ndef main():\n    Box.value = source()\n    box = Box()\n    sink(box.value)\n",
        "class Base:\n    value = ''\n\nclass Child(Base):\n    pass\n\n\
         def main():\n    Base.value = source()\n    sink(Child.value)\n",
    ] {
        assert_eq!(findings_after_stubs(body), 1, "{body}");
    }
}

#[test]
fn coroutines_carry_their_result_only_once_awaited() {
    let fetch = "async def fetch():\n    return source()\n\n";
    assert_eq!(
        findings_after_stubs(&format!("{fetch}def main():\n    sink(fetch())\n")),
        0
    );
    assert_eq!(
        findings_after_stubs(&format!(
            "{fetch}async def main():\n    task = fetch()\n    sink(await task)\n"
        )),
        1
    );
    let manager = "class Manager:\n    async def __aenter__(self):\n        return source()\n\n    \
                   async def __aexit__(self, *args):\n        pass\n\n\
                   async def main():\n    async with Manager() as value:\n        sink(value)\n";
    assert_eq!(findings_after_stubs(manager), 1);
}

#[test]
fn later_container_writes_replace_splatted_elements() {
    for (body, expected) in [
        (
            "def main():\n    left = {'x': source()}\n    right = {**left, 'x': ''}\n    sink(right['x'])\n",
            0,
        ),
        (
            "def main():\n    left = {'x': source()}\n    right = {**left, 'y': ''}\n    sink(right['x'])\n",
            1,
        ),
        (
            "def main():\n    left = [source()]\n    right = [*left]\n    right[0] = ''\n    sink(right[0])\n",
            0,
        ),
        (
            "def main():\n    xs = [source()]\n    xs *= 2\n    sink(xs[1])\n",
            1,
        ),
    ] {
        assert_eq!(findings_after_stubs(body), expected, "{body}");
    }
}

#[test]
fn format_specs_and_comprehension_walrus_carry_taint() {
    assert_eq!(
        findings_after_stubs("def main(value):\n    sink(f'{value:{source()}}')\n"),
        1
    );
    assert_eq!(
        findings_after_stubs(
            "def main():\n    values = [(y := source()) for _ in range(1)]\n    sink(y)\n"
        ),
        1
    );
}

#[test]
fn dropped_facts_mark_the_report_incomplete() {
    let clean = analyze_fixture(
        "def source():\n    return input()\n\ndef sink(value):\n    pass\n\n\
         def main():\n    sink(source())\n",
        &[],
    );
    assert!(clean.stats.complete && clean.stats.truncations.is_empty());

    // Nine callables in one value exceed what a value keeps.
    let mut body = String::new();
    for index in 0..9 {
        body.push_str(&format!("def f{index}():\n    return ''\n\n"));
    }
    body.push_str("def f9():\n    return source()\n\ndef main(flag):\n    f = f0\n");
    for index in 1..10 {
        body.push_str(&format!("    if flag == {index}:\n        f = f{index}\n"));
    }
    body.push_str("    sink(f())\n");
    let report = analyze_fixture(
        &format!(
            "def source():\n    return input()\n\ndef sink(value):\n    pass\n\n{body}"
        ),
        &[],
    );
    assert!(!report.stats.complete);
    assert!(
        report
            .stats
            .truncations
            .iter()
            .any(|truncation| truncation.cap == "callables" && truncation.lossy)
    );
    assert!(report.limitations[0].starts_with("INCOMPLETE"));
}

/// Asserts each `(body, findings)` pair after the source/sink stubs.
fn assert_findings(cases: &[(&str, usize)]) {
    for (body, expected) in cases {
        assert_eq!(findings_after_stubs(body), *expected, "{body}");
    }
}

#[test]
fn break_and_continue_resume_after_the_finally_that_runs_on_them() {
    assert_findings(&[
        (
            "def f():\n    x = ''\n    while True:\n        try:\n            break\n        finally:\n            x = source()\n    sink(x)\n",
            1,
        ),
        (
            "def f():\n    x = source()\n    while True:\n        try:\n            break\n        finally:\n            x = ''\n    sink(x)\n",
            0,
        ),
        (
            "def f():\n    x = source()\n    for _ in range(1):\n        try:\n            continue\n        finally:\n            x = ''\n    sink(x)\n",
            0,
        ),
        // A `finally` that returns replaces the pending `break`.
        (
            "def f():\n    while True:\n        try:\n            break\n        finally:\n            return\n    sink(source())\n",
            0,
        ),
    ]);
}

#[test]
fn re_raised_and_chained_exceptions_keep_their_payload() {
    assert_findings(&[
        (
            "class Problem(Exception):\n    pass\n\ndef f():\n    try:\n        try:\n            raise Problem(source())\n        except Problem:\n            raise\n    except Problem as error:\n        sink(str(error))\n",
            1,
        ),
        (
            "class Problem(Exception):\n    pass\n\ndef f():\n    try:\n        raise ValueError() from Problem(source())\n    except ValueError as error:\n        sink(error.__cause__)\n",
            1,
        ),
    ]);
}

#[test]
fn loops_run_until_their_state_stops_changing() {
    let body = "def f():\n    a = source()\n    b = c = d = ''\n    for _ in range(4):\n        d = c\n        c = b\n        b = a\n    sink(d)\n";
    assert_eq!(findings_after_stubs(body), 1);
}

#[test]
fn aliases_made_on_one_path_survive_the_join() {
    assert_findings(&[
        (
            "def f(flag):\n    a = ['']\n    if flag:\n        b = a\n    else:\n        b = ['']\n    b[0] = source()\n    sink(a[0])\n",
            1,
        ),
        (
            "def f(items):\n    a = ['']\n    b = ['']\n    for _ in items:\n        b = a\n    b[0] = source()\n    sink(a[0])\n",
            1,
        ),
        // Rebinding through `nonlocal` or `:=` does not write the old object.
        (
            "def outer():\n    a = ['']\n    b = a\n    def inner():\n        nonlocal b\n        b = [source()]\n    inner()\n    sink(a[0])\n",
            0,
        ),
        (
            "def f():\n    a = ['']\n    y = a\n    values = [(y := ['']) for _ in range(1)]\n    y[0] = source()\n    sink(a[0])\n",
            0,
        ),
    ]);
}

#[test]
fn closures_passed_on_see_the_bindings_at_the_call_and_defaults_at_definition() {
    let apply = "def apply(fn):\n    return fn()\n\n";
    assert_findings(&[
        (
            &format!(
                "{apply}def f():\n    x = ''\n    g = lambda: x\n    x = source()\n    sink(apply(g))\n"
            ),
            1,
        ),
        (
            &format!(
                "{apply}def f():\n    x = source()\n    g = lambda: x\n    x = ''\n    sink(apply(g))\n"
            ),
            0,
        ),
        (
            "def f():\n    x = source()\n    g = lambda value=x: value\n    x = ''\n    sink(g())\n",
            1,
        ),
        (
            "def f():\n    x = source()\n    def g(value=x):\n        return value\n    x = ''\n    sink(g())\n",
            1,
        ),
    ]);
}

#[test]
fn coroutine_bodies_run_only_when_awaited_or_iterated() {
    assert_findings(&[
        (
            "async def fetch(value):\n    sink(value)\n\nfetch(source())\n",
            0,
        ),
        (
            "async def mutate(items):\n    items[0] = source()\n\ndef f():\n    items = ['']\n    mutate(items)\n    sink(items[0])\n",
            0,
        ),
        (
            "async def fetch():\n    return source()\n\nasync def awaiter(coro):\n    return await coro\n\nasync def f():\n    sink(await awaiter(fetch()))\n",
            1,
        ),
        (
            "async def fetch():\n    return source()\n\nasync def f():\n    sink(await asyncio.gather(fetch()))\n",
            1,
        ),
        (
            "async def fetch():\n    return source()\n\nsink(asyncio.gather(fetch()))\n",
            0,
        ),
        (
            "async def make():\n    return lambda: source()\n\nasync def f():\n    fn = await make()\n    sink(fn())\n",
            1,
        ),
        (
            "async def values():\n    yield source()\n\nsink(values())\n",
            0,
        ),
        (
            "async def values():\n    yield source()\n\nasync def f():\n    async for value in values():\n        sink(value)\n",
            1,
        ),
        (
            "class Manager:\n    value = ''\n\n    async def __aenter__(self):\n        return self\n\n    async def __aexit__(self, *args):\n        self.value = source()\n\n\
             async def f():\n    manager = Manager()\n    async with manager:\n        pass\n    sink(manager.value)\n",
            1,
        ),
    ]);
}

#[test]
fn arguments_after_an_unknown_splat_may_land_in_later_parameters() {
    assert_findings(&[
        (
            "def check(first, second, *rest):\n    sink(second)\n\ndef forward(*args):\n    check(*args, '')\n\nforward(source(), source())\n",
            1,
        ),
        (
            "def target(first, *, second):\n    sink(second)\n\ndef forward(*args, **kwargs):\n    target(*args, **kwargs)\n\ndef main():\n    forward('', second=source())\n",
            1,
        ),
    ]);
}

#[test]
fn instance_and_subclass_attributes_shadow_class_attributes() {
    assert_findings(&[
        (
            "class Box:\n    value = ''\n\ndef f():\n    Box.value = source()\n    box = Box()\n    box.value = ''\n    sink(box.value)\n",
            0,
        ),
        // Written on one path only: the other path still reads the class's.
        (
            "class Box:\n    pass\n\ndef f(flag):\n    Box.value = source()\n    box = Box()\n    if flag:\n        box.value = ''\n    sink(box.value)\n",
            1,
        ),
        (
            "class Base:\n    value = ''\n\nclass Child(Base):\n    value = ''\n\ndef f():\n    Base.value = source()\n    Child.value = ''\n    sink(Child.value)\n",
            0,
        ),
        (
            "class Box:\n    value = ''\n\ndef f():\n    Box.value = source()\n    box = Box()\n    box.value = ''\n    del box.value\n    sink(box.value)\n",
            1,
        ),
    ]);
}

#[test]
fn repetition_copies_elements_and_ignores_the_count() {
    assert_findings(&[
        (
            "def f():\n    xs = ['']\n    count = source()\n    xs *= count\n    sink(xs[0])\n",
            0,
        ),
        (
            "def f():\n    xs = [source()]\n    xs *= 2\n    xs[0] = ''\n    xs[1] = ''\n    sink(xs[0])\n",
            0,
        ),
        (
            "def f():\n    xs = [[source()]]\n    xs *= 2\n    sink(xs[1][0])\n",
            1,
        ),
        ("def f():\n    sink([source()] * 0)\n", 0),
        ("def f():\n    sink(2 * [source()])\n", 1),
        // A count too large to copy exactly spreads the elements instead.
        (
            "def f():\n    xs = [source(), '']\n    xs *= 9223372036854775808\n    sink(xs)\n",
            1,
        ),
    ]);
}

#[test]
fn aliases_keep_sharing_an_object_after_the_name_it_came_from_moves_on() {
    assert_findings(&[
        (
            "def f():\n    a = ['']\n    b = a\n    c = a\n    a = ['']\n    b[0] = source()\n    sink(c[0])\n",
            1,
        ),
        (
            "def f():\n    a = ['']\n    b = a\n    c = a\n    del a\n    b[0] = source()\n    sink(c[0])\n",
            1,
        ),
        (
            "def f():\n    a = ['']\n    b = a\n    def g():\n        nonlocal a\n        a = [source()]\n    g()\n    sink(b[0])\n",
            0,
        ),
    ]);
}

#[test]
fn defaults_and_pending_coroutines_hold_objects_not_names() {
    assert_findings(&[
        (
            "def f():\n    a = ['']\n    def get(x=a):\n        return x[0]\n    a[0] = source()\n    sink(get())\n",
            1,
        ),
        (
            "def f():\n    a = [source()]\n    get = lambda x=a: x[0]\n    a[0] = ''\n    sink(get())\n",
            0,
        ),
        (
            "async def first(xs):\n    return xs[0]\n\nasync def f():\n    xs = ['']\n    task = first(xs)\n    xs[0] = source()\n    sink(await task)\n",
            1,
        ),
        (
            "async def first(xs):\n    return xs[0]\n\nasync def f():\n    xs = ['']\n    task = first(xs)\n    xs = [source()]\n    sink(await task)\n",
            0,
        ),
    ]);
}

#[test]
fn closures_handed_to_a_callee_share_their_variables_with_it() {
    assert_findings(&[
        (
            "def apply(setter, get):\n    setter()\n    return get()\n\ndef f():\n    x = ''\n    def setter():\n        nonlocal x\n        x = source()\n    def get():\n        return x\n    sink(apply(setter, get))\n",
            1,
        ),
        (
            "def apply(get, a, v):\n    a[0] = v\n    return get()\n\ndef f():\n    a = ['']\n    def get():\n        return a[0]\n    sink(apply(get, a, source()))\n",
            1,
        ),
    ]);
}

#[test]
fn pending_calls_keep_every_argument_they_were_given() {
    assert_findings(&[
        (
            "async def identity(x):\n    return x\n\ndef make(v):\n    return identity(x=v)\n\nasync def f():\n    sink(await make(source()))\n",
            1,
        ),
        (
            "async def check(a, b, *rest):\n    return b\n\nasync def forward(*args):\n    return await check(*args, '')\n\nasync def f():\n    sink(await forward(source(), source()))\n",
            1,
        ),
        (
            "async def identity(x):\n    return x\n\nasync def f(flag):\n    c = identity('')\n    if flag:\n        c = identity(source())\n    sink(await c)\n",
            1,
        ),
        (
            "import asyncio\n\nasync def make():\n    return lambda: source()\n\nasync def f():\n    fn = await asyncio.create_task(make())\n    sink(fn())\n",
            1,
        ),
        (
            "def make(x):\n    def get(v=x):\n        return v\n    return get\n\ndef f():\n    g = make(source())\n    sink(g())\n",
            1,
        ),
    ]);
}

#[test]
fn finally_and_with_exits_see_what_is_pending() {
    assert_findings(&[
        (
            "class Problem(Exception):\n    pass\n\ndef f():\n    try:\n        try:\n            raise Problem(source())\n        finally:\n            raise\n    except Problem as e:\n        sink(str(e))\n",
            1,
        ),
        (
            "def make():\n    x = ''\n    try:\n        return lambda: x\n    finally:\n        x = source()\n\ndef f():\n    sink(make()())\n",
            1,
        ),
        (
            "def make():\n    x = source()\n    try:\n        return lambda: x\n    finally:\n        x = ''\n\ndef f():\n    sink(make()())\n",
            0,
        ),
        (
            "class Problem(Exception):\n    pass\n\ndef f():\n    try:\n        raise ValueError('') from Problem(source())\n    except ValueError as e:\n        sink(str(e))\n",
            0,
        ),
        (
            "class M:\n    def __init__(self):\n        self.value = ''\n    def __enter__(self):\n        return self\n    def __exit__(self, *args):\n        self.value = source()\n\ndef f():\n    m = M()\n    while True:\n        with m:\n            break\n    sink(m.value)\n",
            1,
        ),
    ]);
}

#[test]
fn unpacking_a_mapping_passes_its_keys() {
    assert_findings(&[
        ("def f():\n    sink(*{0: source()})\n", 0),
        ("def f():\n    sink(*{9223372036854775807: source()})\n", 0),
        ("def f():\n    sink(*{source(): 0})\n", 1),
    ]);
}

#[test]
fn callbacks_too_deep_to_inline_are_counted() {
    let report = analyze_fixture(
        "def source():\n    return input()\n\ndef sink(value):\n    pass\n\ndef outer():\n    x = source()\n    def a():\n        def b():\n            def c():\n                return list(map(lambda _: x, [0]))\n            return c()\n        return b()\n    return a()\n\ndef main():\n    sink(outer())\n",
        &[],
    );
    assert!(!report.stats.complete);
    assert!(
        report
            .stats
            .truncations
            .iter()
            .any(|truncation| truncation.cap == "inline_depth" && truncation.lossy)
    );
}
