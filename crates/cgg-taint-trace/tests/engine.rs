//! The analysis engine's behaviour, ported from cgg PR #29: each fixture
//! is analyzed by cgg in memory and traced through the library.

use std::fs;

use std::path::Path;

use cgg_taint_trace::{GraphSource, RulesSource, TraceOptions};
use tempfile::TempDir;

/// The cgg graph of `paths`, as `cgg::analyze` builds it by default.
fn graph_of(paths: Vec<std::path::PathBuf>) -> cgg::Graph {
    graph_with_options(paths, cgg::RunOptions::new(Vec::new()))
}

/// The graph with the opt-in edge kinds (`--include-external`,
/// `--include-stdlib`, `--dynamic-dispatch`, `--reference-edges`,
/// `--property-edges`) the fixture needs.
fn graph_with_options(
    paths: Vec<std::path::PathBuf>,
    base: cgg::RunOptions,
) -> cgg::Graph {
    cgg::analyze(&cgg::RunOptions {
        jobs: 1,
        paths,
        ..base
    })
    .expect("cgg analysis")
    .graph
}

fn graph_of_with_flags(
    paths: Vec<std::path::PathBuf>,
    flags: impl FnOnce(&mut cgg::RunOptions),
) -> cgg::Graph {
    let mut options = cgg::RunOptions::new(Vec::new());
    flags(&mut options);
    graph_with_options(paths, options)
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

fn analyze_javascript_fixture(
    extension: &str,
    body: &str,
) -> cgg_taint_trace::TaintReport {
    let dir = TempDir::new().unwrap();
    fs::write(dir.path().join(format!("app.{extension}")), body).unwrap();
    trace_in(
        dir.path(),
        TraceOptions {
            sources: vec!["source$@return".into()],
            sinks: vec!["sink$@#0".into()],
            ..empty()
        },
    )
    .expect("taint analysis")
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
fn public_parameters_are_sources_only_on_the_public_api() {
    // `public:` asks the library question: every argument a caller passes
    // to the public API is untrusted. `_internal`, `Loader._private`, the
    // nested `inner` and the test are not reachable by such a caller.
    let dir = TempDir::new().unwrap();
    let api = "def sink(v):\n    pass\n\n\
               def load(stream, opts=None):\n    return Loader(opts).read(stream)\n\n\
               def _internal(x):\n    sink(x)\n\n\
               class Loader:\n    def __init__(self, opts):\n        self.opts = opts\n\n    \
               def read(self, data):\n        sink(data)\n        return data\n\n    \
               def _private(self, y):\n        sink(y)\n\n\
               def outer():\n    def inner(z):\n        sink(z)\n    return inner\n";
    fs::write(dir.path().join("api.py"), api).unwrap();
    fs::create_dir(dir.path().join("tests")).unwrap();
    fs::write(
        dir.path().join("tests/test_api.py"),
        "from api import sink\n\ndef test_load(t):\n    sink(t)\n",
    )
    .unwrap();
    let line_of = |text: &str| api.lines().position(|l| l.contains(text)).unwrap() + 1;
    let lines = |source: &str| -> std::collections::BTreeSet<(String, usize)> {
        trace_in(
            dir.path(),
            TraceOptions {
                sources: vec![source.into()],
                sinks: vec!["sink$@#0".into()],
                ..empty()
            },
        )
        .unwrap()
        .findings
        .iter()
        .map(|f| {
            (
                f.path.rsplit('/').next().unwrap().to_string(),
                f.line as usize,
            )
        })
        .collect()
    };
    // `read`'s own `data`, and `load`'s `stream` at the call into `read`.
    let public: std::collections::BTreeSet<_> = ["sink(data)", ".read(stream)"]
        .into_iter()
        .map(|text| ("api.py".to_string(), line_of(text)))
        .collect();
    assert_eq!(lines("public:.@*"), public);
    let everything = lines(".@*");
    for text in ["sink(x)", "sink(y)", "sink(z)"] {
        assert!(
            everything.contains(&("api.py".into(), line_of(text))),
            "{everything:?}"
        );
    }
    assert!(
        everything.contains(&("test_api.py".into(), 4)),
        "{everything:?}"
    );
}

#[test]
fn a_source_wildcard_skips_only_a_method_receiver() {
    // Every parameter is a source except a method's first `self`/`cls`.
    // A static method's first parameter is not a receiver, and the rule is
    // by the receiver name: one called `self` is skipped even when static.
    let dir = TempDir::new().unwrap();
    let body = "def source():\n    return 'unsafe'\n\n\
                def sink(value):\n    pass\n\n\
                class Box:\n    def hit(self, value):\n        sink(value)\n\n    \
                @classmethod\n    def make(cls, item):\n        sink(item)\n\n    \
                @staticmethod\n    def bare(text):\n        sink(text)\n\n    \
                @staticmethod\n    def selfnamed(self):\n        sink(self)\n\n\
                def load(stream):\n    sink(stream)\n\n\
                def run():\n    Box().hit(source())\n    Box.make(source())\n    \
                Box.bare(source())\n    Box.selfnamed(source())\n    load(source())\n";
    fs::write(dir.path().join("app.py"), body).unwrap();
    let line_of = |text: &str| body.lines().position(|l| l.trim() == text).unwrap() + 1;
    let report = trace_in(
        dir.path(),
        TraceOptions {
            sources: vec!["(hit|make|bare|selfnamed|load)$@*".into()],
            sinks: vec!["sink$@#0".into()],
            ..empty()
        },
    )
    .unwrap();
    let lines: std::collections::BTreeSet<_> = report
        .findings
        .iter()
        .map(|finding| finding.line as usize)
        .collect();
    for text in ["sink(value)", "sink(item)", "sink(text)", "sink(stream)"] {
        assert!(lines.contains(&line_of(text)), "{lines:?}");
    }
    assert!(!lines.contains(&line_of("sink(self)")), "{lines:?}");
}

#[test]
fn public_excludes_test_entries_but_not_a_testish_name() {
    // A real test entry (cgg `test_role`) is excluded wherever it lives; a
    // top-level name merely starting with `test` is public.
    let dir = TempDir::new().unwrap();
    fs::write(
        dir.path().join("normal.py"),
        "def sink(value):\n    pass\n\n\
         def test_helper(req):\n    sink(req)\n\n\
         def testable(req):\n    sink(req)\n",
    )
    .unwrap();
    fs::create_dir(dir.path().join("tests")).unwrap();
    fs::write(
        dir.path().join("tests/test_api.py"),
        "from normal import sink\n\ndef test_entry(req):\n    sink(req)\n",
    )
    .unwrap();
    let report = trace_in(
        dir.path(),
        TraceOptions {
            sources: vec!["public:.@*".into()],
            sinks: vec!["sink$@#0".into()],
            ..empty()
        },
    )
    .unwrap();
    let callables: std::collections::BTreeSet<_> = report
        .findings
        .iter()
        .map(|finding| finding.callable.clone())
        .collect();
    assert!(
        callables.iter().any(|name| name.ends_with("testable")),
        "{callables:?}"
    );
    assert!(
        !callables.iter().any(|name| name.ends_with("test_helper")),
        "{callables:?}"
    );
    assert!(
        !callables.iter().any(|name| name.ends_with("test_entry")),
        "{callables:?}"
    );
}

#[test]
fn regex_text_around_an_at_stays_a_regex_in_sanitizers() {
    let body = "def source():\n    return 'unsafe'\n\n\
                def sink(value):\n    pass\n\n\
                def clean(text):\n    return text\n\n\
                def run():\n    sink(clean(source()))\n";
    // No port name follows the `@`, so the whole `clean@(a|b)` stays the
    // regex and no `clean` call matches it.
    let report = analyze_fixture(body, &["clean@(a|b)"]);
    assert_eq!(report.findings.len(), 1, "{report:#?}");
    // A recognized port sanitizes; wildcard is valid on a sanitizer.
    for sanitizer in ["clean@*", "clean@return"] {
        let report = analyze_fixture(body, &[sanitizer]);
        assert!(report.findings.is_empty(), "{sanitizer}: {report:#?}");
    }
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
fn http_client_arguments_do_not_bind_to_route_parameters() {
    // cgg links `requests.post` to the Flask route it targets with a
    // `Dispatch` edge at the client's call site. The request body is not
    // the handler's second positional parameter, so no flow may cross it.
    let dir = TempDir::new().unwrap();
    fs::write(
        dir.path().join("server.py"),
        "from flask import Flask\nimport sqlite3\n\napp = Flask(__name__)\n\n\
         @app.route('/users', methods=['POST'])\n\
         def create_user(a, b):\n    sqlite3.connect('x').cursor().execute(b)\n",
    )
    .unwrap();
    fs::write(
        dir.path().join("client.py"),
        "import requests\n\ndef read_secret():\n    return open('/etc/secret').read()\n\n\
         def push():\n    payload = read_secret()\n    \
         requests.post('http://svc/users', payload)\n",
    )
    .unwrap();
    let graph = graph_of(vec![dir.path().to_path_buf()]);
    assert!(
        graph
            .edges
            .iter()
            .any(|e| matches!(&e.via, cgg::Via::Dispatch(family) if family == "http")),
        "the fixture must carry the HTTP dispatch edge it guards against"
    );
    let report = cgg_taint_trace::trace(&TraceOptions {
        root: dir.path().to_path_buf(),
        sources: vec!["read_secret$".into()],
        sinks: vec!["execute$@#0".into()],
        ..TraceOptions::new(GraphSource::Graph(Box::new(graph)))
    })
    .expect("taint analysis")
    .report;
    assert!(report.findings.is_empty(), "{:?}", report.findings);
}

/// A Flask service and a `requests` client of it, linked by cgg's HTTP
/// channel edges.
fn http_service(dir: &Path) -> cgg::Graph {
    fs::write(
        dir.join("server.py"),
        "from flask import Flask\n\napp = Flask(__name__)\n\n\
         def read_secret():\n    return open('/etc/secret').read()\n\n\
         @app.route('/secret')\n\
         def secret():\n    return read_secret()\n\n\
         @app.route('/plain')\n\
         def plain(name):\n    return name\n",
    )
    .unwrap();
    fs::write(
        dir.join("client.py"),
        "import requests\n\n\
         def sink(value):\n    pass\n\n\
         def pull():\n    r = requests.get('http://svc/secret')\n    sink(r)\n\n\
         def echo(value):\n    r = requests.get('http://svc/plain', value)\n    sink(r)\n\n\
         def leak(value):\n    requests.post('http://svc/plain', value)\n",
    )
    .unwrap();
    let graph = graph_of(vec![dir.to_path_buf()]);
    assert!(
        graph
            .edges
            .iter()
            .filter(|e| matches!(&e.via, cgg::Via::Dispatch(family) if family == "http"))
            .count()
            >= 2,
        "the fixture must carry the HTTP dispatch edges it tests"
    );
    graph
}

#[test]
fn an_http_response_carries_the_route_return_to_the_client() {
    let dir = TempDir::new().unwrap();
    let graph = http_service(dir.path());
    let report = trace_graph(dir.path(), graph, &["read_secret$"]);
    assert_eq!(report.findings.len(), 1, "{report:#?}");
    let finding = &report.findings[0];
    assert!(finding.callable.ends_with("pull"), "{finding:#?}");
    assert!(
        finding
            .trace
            .iter()
            .any(|step| step.operation == "received response from server.secret"),
        "{finding:#?}"
    );
}

#[test]
fn an_http_response_does_not_echo_the_client_arguments() {
    // `plain` returns its parameter, but the client's argument is not that
    // parameter: the parameter label of the handler's return stays behind.
    let dir = TempDir::new().unwrap();
    let graph = http_service(dir.path());
    let report = trace_graph(dir.path(), graph, &["echo$@value"]);
    assert!(report.findings.is_empty(), "{report:#?}");
}

#[test]
fn a_linked_client_call_keeps_its_own_source_and_sink() {
    // The HTTP edge claims the call, but `requests.get` is still the call a
    // source names, and `requests.post` the call a sink names.
    let dir = TempDir::new().unwrap();
    let report = trace_graph(dir.path(), http_service(dir.path()), &["requests\\.get$"]);
    assert_eq!(report.findings.len(), 2, "{report:#?}");
    let report = trace_graph_to(
        dir.path(),
        http_service(dir.path()),
        &["leak$@value"],
        &["requests\\.post$@#1"],
    );
    assert_eq!(report.findings.len(), 1, "{report:#?}");
}

#[test]
fn a_direct_call_binds_its_argument_when_the_result_is_discarded() {
    let report = analyze_fixture(
        "def source():\n    return 'unsafe'\n\n\
         def sink(value):\n    pass\n\n\
         class Box:\n    def relay(self, value):\n        sink(value)\n\n\
         def run(box):\n    box.relay(source())\n",
        &[],
    );
    assert_eq!(report.findings.len(), 1, "{report:#?}");
    assert!(
        report.findings[0]
            .trace
            .iter()
            .any(|step| step.operation.contains("parameter #1"))
    );
    assert!(
        !report.findings[0]
            .trace
            .iter()
            .any(|step| step.operation.contains("received return")),
        "a discarded result is not received"
    );
}

#[test]
fn a_used_direct_result_crosses_the_return_too() {
    let report = analyze_fixture(
        "def source():\n    return 'unsafe'\n\n\
         def sink(value):\n    pass\n\n\
         class Box:\n    def relay(self, value):\n        return value\n\n\
         def run(box):\n    sink(box.relay(source()))\n",
        &[],
    );
    assert_eq!(report.findings.len(), 1, "{report:#?}");
    assert!(
        report.findings[0]
            .trace
            .iter()
            .any(|step| step.operation.contains("parameter #1"))
    );
    assert!(report.findings[0].trace.iter().any(|step| {
        step.operation
            .contains("received return from app.Box.relay")
    }));
}

/// The graph of `files`, traced with `sources` and a sink on `sink`'s
/// first argument.
fn trace_graph(
    dir: &Path,
    graph: cgg::Graph,
    sources: &[&str],
) -> cgg_taint_trace::TaintReport {
    trace_graph_to(dir, graph, sources, &["sink$@#0"])
}

fn trace_graph_to(
    dir: &Path,
    graph: cgg::Graph,
    sources: &[&str],
    sinks: &[&str],
) -> cgg_taint_trace::TaintReport {
    cgg_taint_trace::trace(&TraceOptions {
        root: dir.to_path_buf(),
        sources: sources.iter().map(|source| source.to_string()).collect(),
        sinks: sinks.iter().map(|sink| sink.to_string()).collect(),
        ..TraceOptions::new(GraphSource::Graph(Box::new(graph)))
    })
    .expect("taint analysis")
    .report
}

#[test]
fn external_and_stdlib_calls_model_the_result_boundary() {
    // A foreign call edge ends at a leaf stand-in with no body: its
    // result is modeled as an unknown call carrying its arguments, and
    // no parameter is bound.
    for (body, callee, external) in [
        ("sink(requests.fetch(source()))", "requests.fetch", true),
        ("sink(json.loads(source()))", "json.loads", false),
    ] {
        let dir = TempDir::new().unwrap();
        fs::write(
            dir.path().join("app.py"),
            format!(
                "def source():\n    return 'unsafe'\n\n\
                 def sink(value):\n    pass\n\n\
                 def run():\n    {body}\n"
            ),
        )
        .unwrap();
        let graph = graph_of_with_flags(vec![dir.path().to_path_buf()], |options| {
            options.include_external = external;
            options.include_stdlib = !external;
        });
        assert!(
            graph.edges.iter().any(|edge| {
                if external {
                    matches!(edge.via, cgg::Via::External)
                } else {
                    matches!(edge.via, cgg::Via::Stdlib)
                }
            }),
            "{callee} fixture must carry its leaf edge"
        );
        let report = trace_graph(dir.path(), graph, &["source$@return"]);
        assert_eq!(report.findings.len(), 1, "{callee}: {report:#?}");
        assert!(
            !report.findings[0]
                .trace
                .iter()
                .any(|step| step.operation.contains("passed to")),
            "{callee} has no parameters to bind"
        );
    }
}

#[test]
fn a_property_read_runs_its_getter_without_call_arguments() {
    let getter = |signature: &str, body: &str| {
        format!(
            "def source():\n    return 'unsafe'\n\n\
             def sink(value):\n    pass\n\n\
             class Box:\n    @property\n    def value({signature}):\n        {body}\n\n\
             def run() -> None:\n    box: Box = Box()\n    sink(box.value)\n"
        )
    };
    let dir = TempDir::new().unwrap();
    fs::write(dir.path().join("app.py"), getter("self", "sink(source())")).unwrap();
    let graph = graph_of_with_flags(vec![dir.path().to_path_buf()], |options| {
        options.property_edges = true;
    });
    assert!(
        graph
            .edges
            .iter()
            .any(|edge| matches!(edge.via, cgg::Via::Property)),
        "the fixture must carry the property edge it guards"
    );
    let report = trace_graph(dir.path(), graph, &["source$@return"]);
    assert_eq!(report.findings.len(), 1, "{report:#?}");

    // A read site supplies no argument, so the getter's extra parameter
    // stays clean: the receiver is the only thing a read can bind.
    let dir = TempDir::new().unwrap();
    fs::write(
        dir.path().join("app.py"),
        getter("self, extra=None", "sink(extra)"),
    )
    .unwrap();
    let graph = graph_of_with_flags(vec![dir.path().to_path_buf()], |options| {
        options.property_edges = true;
    });
    let report = trace_graph(dir.path(), graph, &["source$@return"]);
    assert!(report.findings.is_empty(), "{report:#?}");
}

#[test]
fn dynamic_invocation_binds_through_the_value_reference() {
    let report = analyze_fixture(
        "def source():\n    return 'unsafe'\n\n\
         def sink(value):\n    pass\n\n\
         def relay(value):\n    return value\n\n\
         def run():\n    fn = relay\n    sink(fn(source()))\n",
        &[],
    );
    assert_eq!(report.findings.len(), 1, "{report:#?}");
}

#[test]
fn reference_registration_binds_the_callback_on_call() {
    // The registration site passes no argument; the invocation does, and
    // only the invocation may taint the callback's parameter.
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
    assert_eq!(report.findings.len(), 1, "{report:#?}");
    assert!(
        report.findings[0]
            .trace
            .iter()
            .any(|step| step.callable.ends_with("callback"))
    );
}

#[test]
fn registration_neither_binds_nor_returns_the_callback() {
    // With the callback body seeded on its own, the registration site
    // (whose first argument is tainted and whose result is used) must not
    // run the callback: its global mutation would taint `STATE[0]`, and
    // its return would taint `got`.
    let body = "REGISTRY = {}\nSTATE = []\n\n\
         def register(name, callback):\n    REGISTRY[name] = callback\n\n\
         def source():\n    return 'unsafe'\n\n\
         def sink(value):\n    pass\n\n\
         def callback(value):\n    sink(value)\n    STATE.append(value)\n    return source()\n\n\
         def run():\n    got = register(source(), callback)\n    sink(STATE[0])\n    sink(got)\n";
    let report = analyze_fixture(body, &[]);
    assert!(report.findings.is_empty(), "{report:#?}");
    // The callback body itself is still eligible: a seeded parameter
    // reports from inside it.
    let dir = TempDir::new().unwrap();
    fs::write(dir.path().join("app.py"), body).unwrap();
    let graph = graph_of(vec![dir.path().to_path_buf()]);
    let report = trace_graph(dir.path(), graph, &["callback$@value"]);
    assert!(
        report
            .findings
            .iter()
            .any(|finding| finding.callable.ends_with("callback")),
        "{report:#?}"
    );
}

#[test]
fn a_bare_dynamic_fanout_is_a_relation_not_a_call() {
    let body = "def source():\n    return 'unsafe'\n\n\
         def sink(value):\n    pass\n\n\
         class Store:\n    def put(self, value):\n        pass\n\n\
         class Memory(Store):\n    def put(self, value):\n        sink(value)\n\n\
         def run(store):\n    store.put(source())\n";
    let dir = TempDir::new().unwrap();
    fs::write(dir.path().join("app.py"), body).unwrap();
    let graph = graph_of_with_flags(vec![dir.path().to_path_buf()], |options| {
        options.dynamic_dispatch = true;
    });
    let name = |id| graph.callables[&id].qualified_name.clone();
    let dynamic: Vec<_> = graph
        .edges
        .iter()
        .filter(|edge| matches!(edge.via, cgg::Via::Dynamic))
        .collect();
    assert_eq!(dynamic.len(), 1, "the fixture must carry the fan-out edge");
    // The fan-out hangs off the declaration, not the call: it is a
    // relation, and the call site's direct edge is the invocation.
    assert!(name(dynamic[0].src).ends_with("Store.put"));
    assert!(graph.edges.iter().any(|edge| {
        matches!(edge.via, cgg::Via::Direct) && name(edge.src).ends_with(".run")
    }));
    // The override is invoked and reached through the call's own
    // dispatch; seeding its parameter reports from its body.
    let report = trace_graph(dir.path(), graph, &["source$@return"]);
    assert_eq!(report.findings.len(), 1, "{report:#?}");
    let graph = graph_of_with_flags(vec![dir.path().to_path_buf()], |options| {
        options.dynamic_dispatch = true;
    });
    let report = trace_graph(dir.path(), graph, &["Memory\\.put$@value"]);
    assert_eq!(report.findings.len(), 1, "{report:#?}");
}

#[test]
fn an_unmatched_direct_site_does_not_bind() {
    // `relay` is a module function called through an attribute, so no
    // method-name inference stands in for a mislaid edge: only the
    // injected Direct edge can bind it, and only at its callee span.
    let body = "def source():\n    return 'unsafe'\n\n\
         def sink(value):\n    pass\n\n\
         def relay(value):\n    sink(value)\n\n\
         def run(obj):\n    obj.relay(source())\n";
    let dir = TempDir::new().unwrap();
    fs::write(dir.path().join("app.py"), body).unwrap();
    let site = (body.find("obj.relay").unwrap() + "obj.".len()) as u32;
    let targeted = || {
        let mut graph = graph_of(vec![dir.path().to_path_buf()]);
        let run = graph
            .callables
            .values()
            .find(|callable| callable.qualified_name.ends_with(".run"))
            .expect("run")
            .id;
        let relay = graph
            .callables
            .values()
            .find(|callable| callable.qualified_name.ends_with(".relay"))
            .expect("relay")
            .id;
        graph.edges.push(cgg::CallEdge {
            src: run,
            dst: relay,
            site_byte: site,
            via: cgg::Via::Direct,
            ..cgg::CallEdge::default()
        });
        graph
    };
    let report = trace_graph(dir.path(), targeted(), &["source$@return"]);
    assert_eq!(report.findings.len(), 1, "{report:#?}");
    // The same edge at byte 0 is a real offset, but not this callee's.
    let mut graph = targeted();
    let run = graph
        .callables
        .values()
        .find(|callable| callable.qualified_name.ends_with(".run"))
        .expect("run")
        .id;
    let relay = graph
        .callables
        .values()
        .find(|callable| callable.qualified_name.ends_with(".relay"))
        .expect("relay")
        .id;
    for edge in &mut graph.edges {
        if edge.src == run && edge.dst == relay {
            edge.site_byte = 0;
        }
    }
    let report = trace_graph(dir.path(), graph, &["source$@return"]);
    assert!(report.findings.is_empty(), "{report:#?}");
    // The callee stays eligible even with no matched site.
    let report = trace_graph(dir.path(), targeted(), &["relay$@value"]);
    assert_eq!(report.findings.len(), 1, "{report:#?}");
}

#[test]
fn a_framework_entry_reaches_the_handler_without_inventing_a_return() {
    let dir = TempDir::new().unwrap();
    fs::write(
        dir.path().join("server.py"),
        "from flask import Flask\n\napp = Flask(__name__)\n\n\
         def source():\n    return 'unsafe'\n\n\
         def sink(value):\n    pass\n\n\
         @app.route('/users', methods=['POST'])\n\
         def create_user(a, b):\n    sink(a)\n",
    )
    .unwrap();
    let graph = graph_of(vec![dir.path().to_path_buf()]);
    assert!(
        graph.edges.iter().any(|edge| {
            matches!(&edge.via, cgg::Via::FrameworkEntry(family) if family == "flask")
        }),
        "the fixture must carry the framework entry edge it guards"
    );
    let report = trace_graph(dir.path(), graph, &["source$@return"]);
    assert!(report.findings.is_empty(), "{report:#?}");

    // The handler is independently eligible: a seeded path variable
    // reports, but the entry never passes the client's argument.
    let graph = graph_of(vec![dir.path().to_path_buf()]);
    let report = trace_graph(dir.path(), graph, &["create_user$@a"]);
    assert_eq!(report.findings.len(), 1, "{report:#?}");
}

#[test]
fn a_descriptor_links_a_proto_operation_without_binding_its_fields() {
    let dir = TempDir::new().unwrap();
    fs::write(
        dir.path().join("greet.proto"),
        "syntax = \"proto3\";\npackage greet;\nservice Greeter {\n  \
         rpc SayHello (HelloRequest) returns (HelloReply);\n}\n\
         message HelloRequest { string name = 1; }\n\
         message HelloReply { string message = 1; }\n",
    )
    .unwrap();
    fs::write(
        dir.path().join("server.py"),
        "from greet_pb2_grpc import GreeterServicer\n\n\
         def source():\n    return 'unsafe'\n\n\
         def sink(value):\n    pass\n\n\
         class GreeterServer(GreeterServicer):\n    def SayHello(self, request, context):\n        sink(request)\n",
    )
    .unwrap();
    let graph = graph_of(vec![dir.path().to_path_buf()]);
    assert!(
        graph
            .edges
            .iter()
            .any(|edge| matches!(edge.via, cgg::Via::Descriptor(_))),
        "the fixture must carry the descriptor edge it guards"
    );
    let report = trace_graph(dir.path(), graph, &["source$@return"]);
    assert!(report.findings.is_empty(), "{report:#?}");

    // The proto operation's field is not a Python argument; the handler
    // is still eligible when its own parameter is seeded.
    let graph = graph_of(vec![dir.path().to_path_buf()]);
    let report = trace_graph(dir.path(), graph, &["SayHello$@request"]);
    assert_eq!(report.findings.len(), 1, "{report:#?}");
}

#[test]
fn a_framework_site_edge_claims_its_call() {
    let dir = TempDir::new().unwrap();
    fs::create_dir(dir.path().join("app")).unwrap();
    fs::write(
        dir.path().join("app/server.py"),
        "from flask import Flask\n\napp = Flask(__name__)\n\n\
         def source():\n    return 'unsafe'\n\n\
         def sink(value):\n    return value\n\n\
         def sink_arg(value):\n    return value\n\n\
         @app.route('/run', methods=['POST'])\n\
         def run(alpha, beta):\n    sink_arg(alpha)\n    sink(source())\n    return source()\n",
    )
    .unwrap();
    fs::write(
        dir.path().join("app/client.py"),
        "from server import run\n\n\
         def source():\n    return 'unsafe'\n\n\
         def sink(value):\n    return value\n\n\
         def call_args():\n    run(source(), 'literal')\n\n\
         def call_return():\n    result = run('literal', 'literal')\n    sink(result)\n",
    )
    .unwrap();
    let mut graph = graph_of(vec![dir.path().to_path_buf()]);
    let mut relabelled = 0;
    for edge in &mut graph.edges {
        let src = graph.callables[&edge.src].qualified_name.clone();
        if matches!(edge.via, cgg::Via::Direct)
            && src.contains("client")
            && graph.callables[&edge.dst]
                .qualified_name
                .ends_with("server.run")
        {
            edge.via = cgg::Via::FrameworkEntry("flask".into());
            relabelled += 1;
        }
    }
    assert_eq!(relabelled, 2);
    let report = trace_graph_to(
        dir.path(),
        graph,
        &["client\\.source$@return"],
        &["server\\.sink_arg$@#0"],
    );
    assert!(report.findings.is_empty(), "{report:#?}");
    let graph = {
        let mut graph = graph_of(vec![dir.path().to_path_buf()]);
        for edge in &mut graph.edges {
            let src = graph.callables[&edge.src].qualified_name.clone();
            if matches!(edge.via, cgg::Via::Direct)
                && src.contains("client")
                && graph.callables[&edge.dst]
                    .qualified_name
                    .ends_with("server.run")
            {
                edge.via = cgg::Via::FrameworkEntry("flask".into());
            }
        }
        graph
    };
    let report = trace_graph_to(
        dir.path(),
        graph,
        &["server\\.source$@return"],
        &["client\\.sink$@#0"],
    );
    assert!(report.findings.is_empty(), "{report:#?}");
    // The handler stays eligible on its own.
    let report = trace_graph_to(
        dir.path(),
        graph_of(vec![dir.path().to_path_buf()]),
        &["run$@alpha"],
        &["server\\.sink_arg$@#0"],
    );
    assert_eq!(report.findings.len(), 1, "{report:#?}");
}

#[test]
fn a_descriptor_site_edge_claims_its_call() {
    let dir = TempDir::new().unwrap();
    fs::create_dir(dir.path().join("app")).unwrap();
    fs::write(
        dir.path().join("greet.proto"),
        "syntax = \"proto3\";\npackage greet;\nservice Greeter {\n  \
         rpc SayHello (HelloRequest) returns (HelloReply);\n}\n\
         message HelloRequest { string name = 1; }\n\
         message HelloReply { string message = 1; }\n",
    )
    .unwrap();
    fs::write(
        dir.path().join("app/server.py"),
        "from greet_pb2_grpc import GreeterServicer\n\n\
         def source():\n    return 'unsafe'\n\n\
         def sink(value):\n    return value\n\n\
         def sink_arg(value):\n    return value\n\n\
         class GreeterServer(GreeterServicer):\n    def SayHello(self, request, context):\n        sink_arg(request)\n        sink(source())\n        return source()\n",
    )
    .unwrap();
    fs::write(
        dir.path().join("app/stub.py"),
        "from greet_pb2_grpc import GreeterStub\n\n\
         def source():\n    return 'unsafe'\n\n\
         def sink(value):\n    return value\n\n\
         def call_args(stub: GreeterStub):\n    stub.SayHello(source())\n\n\
         def call_return(stub: GreeterStub):\n    result = stub.SayHello('literal')\n    sink(result)\n",
    )
    .unwrap();
    let base = || graph_of(vec![dir.path().to_path_buf()]);
    let ids = |graph: &cgg::Graph, name: &str| {
        let callable = graph
            .callables
            .values()
            .find(|callable| callable.qualified_name.ends_with(name))
            .expect(name);
        (callable.id, callable.start_byte, callable.end_byte)
    };
    // Proto-source hand-off: the stub's call site points at the proto
    // operation, which is not Python.
    let mut graph = base();
    let proto = graph
        .callables
        .values()
        .find(|callable| {
            callable.language == "proto" && callable.qualified_name.ends_with("SayHello")
        })
        .expect("proto op")
        .id;
    for caller in ["stub.call_args", "stub.call_return"] {
        let (src, _, _) = ids(&graph, caller);
        let site = graph
            .edges
            .iter()
            .find(|e| e.src == src)
            .map(|e| e.site_byte)
            .unwrap_or(0);
        let site = site.max(1);
        graph.edges.push(cgg::CallEdge {
            src,
            dst: proto,
            site_byte: site,
            via: cgg::Via::Descriptor("grpc".into()),
            ..cgg::CallEdge::default()
        });
    }
    let report = trace_graph_to(
        dir.path(),
        graph,
        &["stub\\.source$@return"],
        &["server\\.sink_arg$@#0"],
    );
    assert!(report.findings.is_empty(), "{report:#?}");
    let report = trace_graph_to(
        dir.path(),
        base(),
        &["server\\.source$@return"],
        &["stub\\.sink$@#0"],
    );
    assert!(report.findings.is_empty(), "{report:#?}");

    // Call-site hand-off: the stub's call points at the server method.
    let mut graph = base();
    let (server, _, _) = ids(&graph, "server.GreeterServer.SayHello");
    for caller in ["stub.call_args", "stub.call_return"] {
        let (src, _, _) = ids(&graph, caller);
        for edge in &mut graph.edges {
            if edge.src == src && edge.via == cgg::Via::Direct {
                edge.dst = server;
                edge.via = cgg::Via::Descriptor("grpc".into());
            }
        }
    }
    let report = trace_graph_to(
        dir.path(),
        graph,
        &["stub\\.source$@return"],
        &["server\\.sink_arg$@#0"],
    );
    assert!(report.findings.is_empty(), "{report:#?}");
    // The handler is still eligible.
    let report = trace_graph_to(
        dir.path(),
        base(),
        &["SayHello$@request"],
        &["server\\.sink_arg$@#0"],
    );
    assert_eq!(report.findings.len(), 1, "{report:#?}");
}

#[test]
fn an_ffi_edge_at_a_call_site_is_a_modeled_invocation() {
    let dir = TempDir::new().unwrap();
    fs::write(
        dir.path().join("app.py"),
        "def source():\n    return 'unsafe'\n\n\
         def sink(value):\n    return value\n\n\
         def helper(value):\n    sink(value)\n    return value\n\n\
         def caller():\n    got = helper(source())\n    sink(got)\n",
    )
    .unwrap();
    let mut graph = graph_of(vec![dir.path().to_path_buf()]);
    let (helper, _, _) = {
        let callable = graph
            .callables
            .values()
            .find(|callable| callable.qualified_name.ends_with(".helper"))
            .expect("helper");
        (callable.id, 0, 0)
    };
    let mut relabelled = 0;
    for edge in &mut graph.edges {
        if edge.dst == helper && matches!(edge.via, cgg::Via::Direct) {
            edge.via = cgg::Via::Ffi("kv-python".into());
            relabelled += 1;
        }
    }
    assert_eq!(relabelled, 1);
    let report = trace_graph(dir.path(), graph, &["source$@return"]);
    assert_eq!(report.findings.len(), 2, "{report:#?}");
}

#[test]
fn an_ffi_mapping_reaches_the_method_it_names() {
    let dir = TempDir::new().unwrap();
    fs::write(
        dir.path().join("ui.kv"),
        "<Popup>:\n    on_release: root.submit()\n",
    )
    .unwrap();
    fs::write(
        dir.path().join("popup.py"),
        "def source():\n    return 'unsafe'\n\n\
         def sink(value):\n    pass\n\n\
         class Popup:\n    def submit(self, value=None):\n        sink(value)\n",
    )
    .unwrap();
    let graph = graph_of(vec![dir.path().to_path_buf()]);
    assert!(
        graph
            .edges
            .iter()
            .any(|edge| matches!(edge.via, cgg::Via::Ffi(_))),
        "the fixture must carry the FFI edge it guards"
    );
    // The `.kv` call carries no Python argument: the mapping only makes
    // the method eligible, so the module source cannot reach `value`.
    let report = trace_graph(dir.path(), graph, &["source$@return"]);
    assert!(report.findings.is_empty(), "{report:#?}");
    let graph = graph_of(vec![dir.path().to_path_buf()]);
    let report = trace_graph(dir.path(), graph, &["submit$@value"]);
    assert_eq!(report.findings.len(), 1, "{report:#?}");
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

fn analyze_rules_checked(
    body: &str,
    rules: &str,
) -> anyhow::Result<cgg_taint_trace::TaintReport> {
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
}

const FILL_BODY: &str = r#"def source():
    return "unsafe"

def sink(value):
    pass

def fill(target, value):
    pass

def run():
    target = {}
    fill(target, source())
    sink(target)
"#;

fn catalog_rules(models: &str, rule_provenance: &str) -> String {
    format!(
        r##"{{
            "rules": [{{"id": "catalog", {rule_provenance}
                "sources": ["source$"], "sinks": ["sink$@#0"]}}],
            "models": {models}
        }}"##
    )
}

#[test]
fn model_catalog_applies_tito_with_provenance() {
    let rules = catalog_rules(
        r##"[{"kind": "tito", "selector": "fill$@#1", "to": "#0",
             "provenance": "library documentation"}]"##,
        r#""provenance": "project policy","#,
    );
    let report = analyze_rules(FILL_BODY, &rules);
    assert_eq!(report.findings.len(), 1, "{report:#?}");
    assert_eq!(
        report.findings[0].provenance.as_deref(),
        Some("project policy")
    );
    assert!(
        report.findings[0]
            .trace
            .iter()
            .any(|step| step.operation.contains("library documentation")),
        "{report:#?}"
    );
    assert_eq!(report.models.len(), 1);
    assert_eq!(report.models[0].kind, "tito");
    assert_eq!(report.models[0].provenance, "library documentation");
}

#[test]
fn rule_provenance_changes_only_finding_provenance() {
    // The same seeded input twice; one rule carries provenance. Findings,
    // traces and the models array are otherwise identical.
    let models = r##"[{"kind": "tito", "selector": "fill$@#1", "to": "#0",
         "provenance": "lib-x"}]"##;
    let plain = analyze_rules(FILL_BODY, &catalog_rules(models, ""));
    let tagged = analyze_rules(
        FILL_BODY,
        &catalog_rules(models, r#""provenance": "policy","#),
    );
    assert_eq!(plain.findings.len(), tagged.findings.len());
    assert_eq!(plain.findings[0].provenance, None);
    assert_eq!(tagged.findings[0].provenance.as_deref(), Some("policy"));
    assert_eq!(plain.models.len(), tagged.models.len());
    let operations = |report: &cgg_taint_trace::TaintReport| {
        report.findings[0]
            .trace
            .iter()
            .map(|step| step.operation.clone())
            .collect::<Vec<_>>()
    };
    assert_eq!(operations(&plain), operations(&tagged));
    assert_eq!(plain.findings[0].line, tagged.findings[0].line);
}

#[test]
fn neutral_rows_cancel_matching_port_and_language() {
    let rules = catalog_rules(
        r##"[{"kind": "tito", "selector": "fill$@#1", "to": "#0",
             "provenance": "library documentation"},
            {"kind": "neutral", "selector": "fill$@#1", "to": "#0",
             "provenance": "project override", "languages": ["python"]}]"##,
        "",
    );
    let report = analyze_rules(FILL_BODY, &rules);
    assert!(report.findings.is_empty(), "{report:#?}");
    assert_eq!(report.models.len(), 2);
    assert_eq!(report.models[1].kind, "neutral");
}

#[test]
fn a_foreign_language_row_is_inert_here() {
    let rules = catalog_rules(
        r##"[{"kind": "tito", "selector": "fill$@#1", "to": "#0",
             "provenance": "documented elsewhere", "languages": ["javascript"]}]"##,
        "",
    );
    let report = analyze_rules(FILL_BODY, &rules);
    assert!(report.findings.is_empty(), "{report:#?}");
    assert_eq!(report.models.len(), 1);
}

#[test]
fn catalog_validation_names_its_input() {
    let cases = [
        // Unknown language.
        (
            r##"[{"kind": "tito", "selector": "fill$@#1", "to": "#0",
              "provenance": "x", "languages": ["rust"]}]"##,
            "unsupported model language",
        ),
        // Duplicate language.
        (
            r##"[{"kind": "tito", "selector": "fill$@#1", "to": "#0",
              "provenance": "x", "languages": ["python", "python"]}]"##,
            "duplicate model language",
        ),
        // Empty provenance.
        (
            r##"[{"kind": "tito", "selector": "fill$@#1", "to": "#0",
              "provenance": "  "}]"##,
            "needs non-empty provenance",
        ),
        // TITO without a destination.
        (
            r##"[{"kind": "tito", "selector": "fill$@#1",
              "provenance": "x"}]"##,
            "needs a `to` port",
        ),
        // Malformed destination.
        (
            r##"[{"kind": "tito", "selector": "fill$@#1", "to": "#",
              "provenance": "x"}]"##,
            "invalid model port",
        ),
    ];
    for (models, expected) in cases {
        let Err(err) = analyze_rules_checked(FILL_BODY, &catalog_rules(models, ""))
        else {
            panic!("{models} must be rejected");
        };
        assert!(err.to_string().contains(expected), "{models}: {err}");
    }
    let Err(err) = analyze_rules_checked(
        FILL_BODY,
        &catalog_rules(r#"[]"#, r#""provenance": " ","#),
    ) else {
        panic!("an empty rule provenance must be rejected");
    };
    assert!(err.to_string().contains("empty provenance"), "{err}");
}

#[test]
fn legacy_tito_rows_still_apply() {
    let rules = r##"{"rules": [{"id": "legacy", "sources": ["source$"],
         "sinks": ["sink$@#0"]}], "tito": [{"selector": "fill$@#1", "to": "#0"}]}"##;
    let report = analyze_rules(FILL_BODY, rules);
    assert_eq!(report.findings.len(), 1, "{report:#?}");
    assert!(report.models.is_empty());
    assert_eq!(report.findings[0].provenance, None);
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
    let truncation = report
        .stats
        .truncations
        .iter()
        .find(|truncation| truncation.cap == "callables" && truncation.lossy)
        .expect("lossy callables truncation");
    assert_eq!(truncation.events, 2);
    assert_eq!(truncation.callables.len(), 1);
    assert!(truncation.callables[0].ends_with(".main"));
    let site = truncation.sites.first().expect("an example site");
    assert!(site.path.ends_with("app.py"), "{}", site.path);
    assert!((30..=60).contains(&site.line), "line {}", site.line);
    assert!(report.limitations[0].starts_with("INCOMPLETE"));

    // A clean run on the same thread carries none of it over.
    let again = analyze_fixture(
        "def source():\n    return input()\n\ndef sink(value):\n    pass\n\n\
         def main():\n    sink(source())\n",
        &[],
    );
    assert!(again.stats.complete && again.stats.truncations.is_empty());
    assert!(!serde_json::to_string(&again).unwrap().contains("\"sites\""));
}

#[test]
fn a_clean_report_omits_the_optional_truncation_fields() {
    let report = analyze_fixture(
        "def source():\n    return input()\n\ndef sink(value):\n    pass\n\n\
         def main():\n    sink(source())\n",
        &[],
    );
    assert!(report.stats.truncations.is_empty());
    let json = serde_json::to_string(&report).unwrap();
    assert!(!json.contains("\"sites\""), "{json}");
    assert!(!json.contains("\"callables\""), "{json}");
}

#[test]
fn a_non_lossy_widening_stays_reported_with_its_scope() {
    // Seventeen list elements exceed what an exact element index keeps.
    let mut elements = String::from("source()");
    for _ in 1..17 {
        elements.push_str(", 0");
    }
    let report = analyze_fixture(
        &format!("def main():\n    x = [{elements}]\n    sink(x[0])\n"),
        &[],
    );
    let truncation = report
        .stats
        .truncations
        .iter()
        .find(|truncation| truncation.cap == "indexed_positions")
        .unwrap_or_else(|| {
            panic!("no indexed_positions in {:#?}", report.stats.truncations)
        });
    assert!(!truncation.lossy);
    assert!(truncation.callables[0].ends_with(".main"));
    assert!(!truncation.sites.is_empty());
    let json = serde_json::to_string(&report).unwrap();
    assert!(json.contains("\"indexed_positions\""), "{json}");
    assert!(json.contains("\"sites\""), "{json}");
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

#[test]
fn an_unknown_ffi_family_stays_reach_only() {
    let dir = TempDir::new().unwrap();
    fs::write(
        dir.path().join("app.py"),
        "def source():\n    return 'unsafe'\n\n\
         def sink(value):\n    return value\n\n\
         def helper(value):\n    sink(value)\n    return value\n\n\
         def caller():\n    got = helper(source())\n    sink(got)\n",
    )
    .unwrap();
    let tagged = || {
        let mut graph = graph_of(vec![dir.path().to_path_buf()]);
        let helper = graph
            .callables
            .values()
            .find(|callable| callable.qualified_name.ends_with(".helper"))
            .expect("helper")
            .id;
        for edge in &mut graph.edges {
            if edge.dst == helper && matches!(edge.via, cgg::Via::Direct) {
                edge.via = cgg::Via::Ffi("future-unknown".into());
            }
        }
        graph
    };
    // Same site as the modeled `ffi-site` case, unknown family: no call.
    let report = trace_graph(dir.path(), tagged(), &["source$@return"]);
    assert!(report.findings.is_empty(), "{report:#?}");
    // The handler is still reachable and independently seeded.
    let report = trace_graph(dir.path(), tagged(), &["helper$@value"]);
    assert_eq!(report.findings.len(), 1, "{report:#?}");
}

#[test]
fn a_registration_argument_does_not_erase_its_wrapping_call() {
    let body = "REGISTRY = {}\n\n\
         def register(key, callback):\n    REGISTRY[key] = callback\n\n\
         def source():\n    return 'unsafe'\n\n\
         def sink(value):\n    pass\n\n\
         def callback(value):\n    pass\n\n\
         def wrap(*items):\n    for item in items:\n        sink(item)\n\n\
         def run():\n    wrap(register('kind', callback), source())\n";
    let dir = TempDir::new().unwrap();
    fs::write(dir.path().join("app.py"), body).unwrap();
    let graph = graph_of(vec![dir.path().to_path_buf()]);
    let report = trace_graph(dir.path(), graph, &["source$@return"]);
    // `wrap` runs with the source argument even though the inner
    // `register` call is a registration claim.
    assert_eq!(report.findings.len(), 1, "{report:#?}");
    assert!(
        report.findings[0]
            .trace
            .iter()
            .any(|step| step.callable.ends_with("wrap"))
    );
}

#[test]
fn a_chained_attribute_read_uses_only_its_own_property() {
    let body = "def source():\n    return 'unsafe'\n\n\
         def sink(value):\n    pass\n\n\
         class Inner:\n    @property\n    def tail(self):\n        sink(source())\n        return None\n\n\
         class Outer:\n    @property\n    def inner(self):\n        sink(source())\n        return Inner()\n\n\
         def run() -> None:\n    outer: Outer = Outer()\n    sink(outer.inner.tail)\n";
    let dir = TempDir::new().unwrap();
    fs::write(dir.path().join("app.py"), body).unwrap();
    let graph = graph_of_with_flags(vec![dir.path().to_path_buf()], |options| {
        options.property_edges = true;
    });
    let report = trace_graph(dir.path(), graph, &["source$@return"]);
    // Only `Inner.tail` is the outer read's property; `Outer.inner` was
    // already run by the inner attribute node.
    let callables: std::collections::BTreeSet<_> = report
        .findings
        .iter()
        .map(|finding| finding.callable.clone())
        .collect();
    assert_eq!(report.findings.len(), 2, "{report:#?}");
    assert!(callables.contains("app.Inner.tail"), "{callables:?}");
    assert!(callables.contains("app.Outer.inner"), "{callables:?}");
}

// -- JavaScript and TypeScript frontend -------------------------------------

fn again(report: &cgg_taint_trace::TaintReport, cap: &str) -> bool {
    report
        .stats
        .truncations
        .iter()
        .any(|row| row.cap == cap && row.lossy)
}

#[test]
fn javascript_templates_flow_and_keep_nested_witness_steps() {
    let report = analyze_javascript_fixture(
        "js",
        r#"function source() { return "unsafe"; }
function sink(value) {}
function direct() {
    sink(`prefix ${source()} suffix`);
}
function nested() {
    const deep = `${`x${source()}`}`;
    sink(deep);
}
"#,
    );
    assert_eq!(report.findings.len(), 2, "{report:#?}");
    let lines = |finding: &cgg_taint_trace::TaintFinding| -> Vec<u32> {
        finding.trace.iter().map(|step| step.line).collect()
    };
    assert_eq!(lines(&report.findings[0]), vec![4, 4]);
    assert_eq!(lines(&report.findings[1]), vec![7, 7, 8]);
    let operations = |finding: &cgg_taint_trace::TaintFinding| -> Vec<String> {
        finding
            .trace
            .iter()
            .map(|step| step.operation.clone())
            .collect()
    };
    assert!(
        operations(&report.findings[0])
            .iter()
            .all(|operation| !operation.contains("interpolated")),
        "{report:#?}"
    );
    assert_eq!(
        operations(&report.findings[1])
            .iter()
            .filter(|operation| operation.contains("interpolated"))
            .count(),
        1,
        "{report:#?}"
    );
    assert!(report.stats.complete, "{report:#?}");
}

#[test]
fn javascript_tainted_early_return_survives_a_clean_return() {
    let report = analyze_javascript_fixture(
        "js",
        r#"function source() { return "unsafe"; }
function sink(value) {}
function choose(flag) {
    if (flag) {
        return source();
    }
    return "clean";
}
function drive() {
    sink(choose(true));
}
"#,
    );
    assert_eq!(report.findings.len(), 1, "{report:#?}");
    let lines: Vec<u32> = report.findings[0]
        .trace
        .iter()
        .map(|step| step.line)
        .collect();
    assert_eq!(lines, vec![5, 5, 10, 10], "{report:#?}");
    assert!(
        report.findings[0].callable.ends_with("drive"),
        "{report:#?}"
    );
}

#[test]
fn javascript_nested_body_does_not_steal_outer_calls() {
    let report = analyze_javascript_fixture(
        "js",
        "function source() {} function sink(x) {}\n\
         function outer() {\n\
           if (!sink(source())) { return; }\n\
           const inner = () => 0;\n\
         }",
    );
    assert!(
        report
            .findings
            .iter()
            .any(|hit| hit.line == 3 && hit.callable.ends_with("outer")),
        "{report:#?}"
    );
}

#[test]
fn javascript_top_level_assignment_reaches_only_the_tainted_sink() {
    let report = analyze_javascript_fixture(
        "js",
        "function source() {}\nfunction sink(x) {}\nconst x = source();\nsink(x);\nsink('clean');",
    );
    assert!(
        report.stats.complete && report.stats.converged,
        "{report:#?}"
    );
    let [finding] = report.findings.as_slice() else {
        panic!("expected only the module-body flow: {report:#?}");
    };
    assert!(finding.callable.ends_with(".$toplevel"));
    assert_eq!(finding.line, 4);
    assert_eq!(finding.trace.first().unwrap().line, 3);
}

#[test]
fn javascript_unrepresented_callback_is_not_a_complete_negative() {
    let report = analyze_javascript_fixture(
        "js",
        "unknownRegistrar(function () { sink(source()); });",
    );
    // The callback runs as part of the code handing it over, whatever else
    // the file holds; the missing callable is still disclosed.
    assert_eq!(report.findings.len(), 1, "{report:#?}");
    assert!(
        report.stats.converged && !report.stats.complete,
        "{report:#?}"
    );
    assert!(again(&report, "missing_graph_callable"), "{report:#?}");
}

#[test]
fn javascript_unsupported_sibling_discloses_and_keeps_the_supported_neighbour() {
    let report = analyze_javascript_fixture(
        "js",
        r#"function source() { return "unsafe"; }
function sink(value) {}
function good() {
    sink(source());
}
class Box {
    constructor(value) { this.value = value; }
}
"#,
    );
    assert_eq!(report.findings.len(), 1, "{report:#?}");
    assert!(report.findings[0].callable.ends_with("good"), "{report:#?}");
    assert!(report.stats.converged, "{report:#?}");
    assert!(!report.stats.complete, "{report:#?}");
    assert!(again(&report, "unsupported_construct"), "{report:#?}");
}

#[test]
fn javascript_supported_file_stays_complete() {
    let report = analyze_javascript_fixture(
        "js",
        r#"function source() { return "unsafe"; }
function sink(value) {}
function direct() {
    sink(source());
}
"#,
    );
    assert_eq!(report.findings.len(), 1, "{report:#?}");
    assert!(
        report.stats.converged && report.stats.complete,
        "{report:#?}"
    );
    assert!(report.stats.truncations.is_empty(), "{report:#?}");
}

#[test]
fn javascript_unmodelled_runtime_constructs_all_disclose() {
    let cases = [
        ("js", "class A {}\nfunction f() {}\n"),
        ("js", "function f() { return this; }\n"),
        ("js", "function f() { return new Date(); }\n"),
        ("js", "import { a } from \"./a.js\";\nfunction f() {}\n"),
        ("jsx", "function f() { return <div />; }\n"),
        ("js", "function f(x) { if (x) return 1; return 2; }\n"),
        (
            "js",
            "function f(x) { if (x) { g(); } else if (g()) { h(); } }\n",
        ),
        ("ts", "interface I { run(): void; }\nfunction f() {}\n"),
        ("js", "function f(x) { for (;;) { break; } }\n"),
        ("js", "async function f() { return 1; }\n"),
        ("js", "function* f() { yield 1; }\n"),
        ("js", "function f() { const a = [...g()]; return a; }\n"),
        ("js", "function f(b) { return b[\"k\"]; }\n"),
        ("js", "const o = { get bad() { return 1; } };\n"),
        (
            "js",
            "function f() { let x = 0; x: for (;;) { break x; } }\n",
        ),
    ];
    for (extension, body) in cases {
        let report = analyze_javascript_fixture(extension, body);
        assert!(report.stats.converged, "{extension} {body}\n{report:#?}");
        assert!(!report.stats.complete, "{extension} {body}\n{report:#?}");
        assert!(
            again(&report, "unsupported_construct"),
            "{extension} {body}\n{report:#?}"
        );
    }
}

#[test]
fn javascript_unknown_runtime_syntax_discloses_instead_of_looking_clean() {
    // `labeled_statement` and `sequence_expression` are runtime nodes the
    // frontend does not model; they must disclose rather than pass silently.
    let report = analyze_javascript_fixture(
        "js",
        r#"function source() { return "unsafe"; }
function sink(value) {}
function f() {
    let first = 0, second = 0;
    sink(source());
    first: second = 1;
    return (first, second);
}
"#,
    );
    assert_eq!(report.findings.len(), 1, "{report:#?}");
    assert!(!report.stats.complete, "{report:#?}");
    assert!(again(&report, "unsupported_construct"), "{report:#?}");
}

#[test]
fn javascript_multi_file_disclosure_keeps_the_tainted_file_finding() {
    let dir = TempDir::new().unwrap();
    fs::write(
        dir.path().join("app.js"),
        "import { helper } from \"./lib.js\";\nfunction source() { return \"unsafe\"; }\nfunction sink(value) {}\nfunction f() {\n    sink(source());\n}\n",
    )
    .unwrap();
    fs::write(dir.path().join("lib.js"), "export function helper() {}\n").unwrap();
    let report = trace_in(
        dir.path(),
        TraceOptions {
            sources: vec!["source$@return".into()],
            sinks: vec!["sink$@#0".into()],
            ..empty()
        },
    )
    .expect("taint analysis");
    assert_eq!(report.stats.parsed_files, 2, "{report:#?}");
    assert_eq!(report.findings.len(), 1, "{report:#?}");
    assert!(!report.stats.complete, "{report:#?}");
    assert!(again(&report, "unsupported_construct"), "{report:#?}");
}

#[test]
fn python_discloses_nothing_for_javascript_only_constructs() {
    let report = analyze_fixture(
        "class Box:\n    def read(self):\n        return self.value\n\n\
         def source():\n    return 'unsafe'\n\n\
         def sink(value):\n    pass\n\n\
         def f(box, key):\n    sink(box[key])\n    sink(source())\n",
        &[],
    );
    assert!(report.stats.complete, "{report:#?}");
    assert!(report.stats.truncations.is_empty(), "{report:#?}");
}

const EXPRESS_APP: &str = "const express = require('express');\n\
const { exec } = require('child_process');\n\
const app = express();\n\
app.get('/inline', function (req, res) {\n  exec(req.query.cmd);\n});\n\
app.get('/arrow', (req, res) => {\n  exec(req.body.cmd);\n});\n";

#[test]
fn javascript_registrar_closures_cgg_minted_are_traced() {
    // cgg mints `handler_at_<line>` closures for route callbacks; they are
    // synthetic callables with a real span, and the tracer reads them.
    let dir = TempDir::new().unwrap();
    fs::write(dir.path().join("app.js"), EXPRESS_APP).unwrap();
    let report = trace_in(
        dir.path(),
        TraceOptions {
            sources: vec!["handler_at_\\d+$@req".into()],
            sinks: vec!["exec$@#0".into()],
            ..empty()
        },
    )
    .expect("taint analysis");
    let mut callables: Vec<&str> = report
        .findings
        .iter()
        .map(|finding| finding.callable.as_str())
        .collect();
    callables.sort();
    assert_eq!(callables, ["handler_at_4", "handler_at_7"], "{report:#?}");
}

#[test]
fn minified_javascript_is_skipped_unless_included() {
    let dir = TempDir::new().unwrap();
    let one_line = format!(
        "function source() {{ return 'x'; }} function sink(v) {{}} sink(source()); /*{}*/\n",
        "x".repeat(2100)
    );
    fs::write(dir.path().join("bundle.js"), &one_line).unwrap();
    fs::write(dir.path().join("app.min.js"), "sink(source());\n").unwrap();
    let options = |include_minified| TraceOptions {
        sources: vec!["source$@return".into()],
        sinks: vec!["sink$@#0".into()],
        include_minified,
        ..empty()
    };
    let skipped = trace_in(dir.path(), options(false)).expect("taint analysis");
    assert!(skipped.findings.is_empty(), "{skipped:#?}");
    assert_eq!(skipped.stats.skipped_minified_files, 2, "{skipped:#?}");
    assert!(
        skipped
            .limitations
            .iter()
            .any(|line| line.contains("minified")),
        "{skipped:#?}"
    );
    let included = trace_in(dir.path(), options(true)).expect("taint analysis");
    assert_eq!(included.stats.skipped_minified_files, 0);
    assert!(!included.findings.is_empty(), "{included:#?}");
}

#[test]
fn a_language_filter_leaves_the_other_languages_out() {
    let dir = TempDir::new().unwrap();
    fs::write(
        dir.path().join("app.py"),
        "def source():\n    return 'x'\n\ndef sink(v):\n    pass\n\nsink(source())\n",
    )
    .unwrap();
    fs::write(
        dir.path().join("app.js"),
        "function source() { return 'x'; }\nfunction sink(v) {}\nfunction run() { sink(source()); }\n",
    )
    .unwrap();
    let options = |languages: &[&str]| TraceOptions {
        sources: vec!["source$@return".into()],
        sinks: vec!["sink$@#0".into()],
        languages: languages.iter().map(|id| id.to_string()).collect(),
        ..empty()
    };
    let all = trace_in(dir.path(), options(&[])).expect("taint analysis");
    assert_eq!(all.language, "mixed", "{all:#?}");
    let python = trace_in(dir.path(), options(&["python"])).expect("taint analysis");
    assert_eq!(python.language, "python", "{python:#?}");
    assert_eq!(python.stats.skipped_language_files, 1);
    assert!(
        python
            .findings
            .iter()
            .all(|finding| finding.path.ends_with(".py")),
        "{python:#?}"
    );
    let error = trace_in(dir.path(), options(&["cobol"])).unwrap_err();
    assert!(
        format!("{error:#}").contains("unknown taint language"),
        "{error:#}"
    );
}

/// Whether some finding is reported in a callable whose qualified name
/// ends with `.name`.
fn flagged_in(report: &cgg_taint_trace::TaintReport, name: &str) -> bool {
    report
        .findings
        .iter()
        .any(|finding| finding.callable.ends_with(&format!(".{name}")))
}

const SOURCE_AND_SINK: &str =
    "def source():\n    return 'x'\n\ndef sink(v):\n    pass\n\n";

#[test]
fn a_lambda_bound_in_a_module_level_tuple_is_followed() {
    let report = analyze_fixture(
        &format!(
            "{SOURCE_AND_SINK}\
             NAME, FETCH = 'x', lambda u: sink(u)\n\
             (A, (B, RUN)) = 1, (2, lambda u: sink(u))\n\
             [LISTED, OTHER] = [lambda u: sink(u), 3]\n\
             SAFE, KEPT = lambda u: None, lambda u: u\n\n\
             def view():\n    FETCH(source())\n\n\
             def nested():\n    RUN(source())\n\n\
             def listed():\n    LISTED(source())\n\n\
             def safe():\n    SAFE(source())\n\n\
             def kept():\n    sink(KEPT('literal'))\n"
        ),
        &[],
    );
    assert!(flagged_in(&report, "view"), "{report:#?}");
    assert!(flagged_in(&report, "nested"), "{report:#?}");
    assert!(flagged_in(&report, "listed"), "{report:#?}");
    // A lambda that drops its argument, and one handed a literal.
    assert!(!flagged_in(&report, "safe"), "{report:#?}");
    assert!(!flagged_in(&report, "kept"), "{report:#?}");
}

#[test]
fn a_tuple_destructured_inside_a_function_keeps_each_element() {
    let report = analyze_fixture(
        &format!(
            "{SOURCE_AND_SINK}\
             def run():\n\
             \x20   name, call = 'x', lambda u: sink(u)\n\
             \x20   call(source())\n\n\
             def swapped():\n\
             \x20   call, other = lambda u: None, lambda u: sink(u)\n\
             \x20   call(source())\n\n\
             def values():\n\
             \x20   a, b = source(), 'clean'\n\
             \x20   sink(b)\n"
        ),
        &[],
    );
    assert!(flagged_in(&report, "run"), "{report:#?}");
    // The element at the other index is not the one called.
    assert!(!flagged_in(&report, "swapped"), "{report:#?}");
    assert!(!flagged_in(&report, "values"), "{report:#?}");
}

const EXTERNAL_FORM: &str = "from django import forms\n\n\
    def source():\n    return 'x'\n\n\
    def sink(v):\n    pass\n\n";

#[test]
fn a_constructor_forwarding_to_an_external_base_keeps_the_taint() {
    let report = analyze_fixture(
        &format!(
            "{EXTERNAL_FORM}\
             class Forwarding(forms.Form):\n\
             \x20   def __init__(self, *args, **kwargs):\n\
             \x20       super().__init__(*args, **kwargs)\n\n\
             class Explicit(forms.Form):\n\
             \x20   def __init__(self, data):\n\
             \x20       forms.Form.__init__(self, data)\n\n\
             class Middle(forms.Form):\n    pass\n\n\
             class Deep(Middle):\n\
             \x20   def __init__(self, data=None):\n\
             \x20       super(Deep, self).__init__(data)\n\n\
             def direct():\n    form = forms.Form(source())\n    sink(form.cleaned_data)\n\n\
             def forwarded():\n    form = Forwarding(source())\n    sink(form.cleaned_data)\n\n\
             def explicit():\n    form = Explicit(source())\n    sink(form.cleaned_data)\n\n\
             def deep():\n    form = Deep(source())\n    sink(form.cleaned_data)\n"
        ),
        &[],
    );
    for name in ["direct", "forwarded", "explicit", "deep"] {
        assert!(flagged_in(&report, name), "{name}: {report:#?}");
    }
    assert!(
        report.findings.iter().any(|finding| finding
            .trace
            .iter()
            .any(|step| step.operation.contains("out-of-tree base constructor"))),
        "{report:#?}"
    );
}

/// cgg records every call of a chain such as `Box(1).run()` at the byte
/// the chain starts, so the constructor call and the method call share one
/// site. Each edge there belongs to the call written under its callee's
/// name: the constructor's value never holds what `run` returns.
#[test]
fn calls_of_a_chain_sharing_a_site_keep_their_own_edges() {
    let report = analyze_fixture(
        &format!(
            "{EXTERNAL_FORM}\
             class Box:\n\
             \x20   def __init__(self, root):\n\
             \x20       self.root = root\n\n\
             \x20   def run(self):\n\
             \x20       sink(self.root)\n\
             \x20       return Box(source())\n\n\
             class Resp(forms.Form):\n\
             \x20   def __init__(self, data):\n\
             \x20       super().__init__(data)\n\n\
             class View:\n\
             \x20   def __init__(self, root):\n\
             \x20       self.root = root\n\n\
             \x20   def run(self):\n\
             \x20       sink(self.root)\n\
             \x20       return Resp(source())\n\n\
             class Cmd:\n\
             \x20   def __init__(self, x):\n\
             \x20       self.x = x\n\n\
             \x20   def go(self, value):\n\
             \x20       sink(value)\n\n\
             def chained():\n    return Box(1).run()\n\n\
             def chained_external():\n    return View(1).run()\n\n\
             def twice():\n    return Box(1).run().run()\n\n\
             def argument():\n    Cmd(1).go(source())\n"
        ),
        &[],
    );
    assert!(!flagged_in(&report, "chained"), "{report:#?}");
    assert!(!flagged_in(&report, "chained_external"), "{report:#?}");
    // The second `run` receives the box the first one built from a source.
    assert!(flagged_in(&report, "twice"), "{report:#?}");
    assert!(flagged_in(&report, "argument"), "{report:#?}");

    // JavaScript records a chain's calls at one byte too: the outer call
    // is `clean`'s, never also `make`'s.
    let report = analyze_files(
        &[(
            "app.js",
            "function source() { return 'x'; }\n\
             function sink(v) {}\n\
             function make() { return source(); }\n\
             function clean() { return 1; }\n\
             function chained() { sink(make().clean()); }\n\
             function direct() { sink(make()); }\n",
        )],
        &["source$@return"],
        &["sink$@#0"],
    );
    assert_eq!(
        flagged(&report),
        vec![("direct".to_string(), 6)],
        "{report:#?}"
    );
}

#[test]
fn a_constructor_that_drops_its_argument_or_stays_in_tree_stores_nothing() {
    let report = analyze_fixture(
        &format!(
            "{EXTERNAL_FORM}\
             class Ignoring(forms.Form):\n\
             \x20   def __init__(self, data):\n\
             \x20       super().__init__()\n\n\
             class Base:\n\
             \x20   def __init__(self, *args):\n\
             \x20       pass\n\n\
             class Plain(Base):\n\
             \x20   def __init__(self, data):\n\
             \x20       super().__init__(data)\n\n\
             def ignoring():\n    form = Ignoring(source())\n    sink(form.cleaned_data)\n\n\
             def plain():\n    obj = Plain(source())\n    sink(obj.cleaned_data)\n"
        ),
        &[],
    );
    assert!(!flagged_in(&report, "ignoring"), "{report:#?}");
    assert!(!flagged_in(&report, "plain"), "{report:#?}");
}

/// The report of `files` with the given source and sink selectors.
fn analyze_files(
    files: &[(&str, &str)],
    sources: &[&str],
    sinks: &[&str],
) -> cgg_taint_trace::TaintReport {
    let dir = TempDir::new().unwrap();
    for (path, body) in files {
        let path = dir.path().join(path);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, body).unwrap();
    }
    trace_in(
        dir.path(),
        TraceOptions {
            sources: sources.iter().map(|s| s.to_string()).collect(),
            sinks: sinks.iter().map(|s| s.to_string()).collect(),
            ..empty()
        },
    )
    .expect("taint analysis")
}

#[test]
fn a_method_call_fans_out_by_name_only_when_the_receiver_type_is_unknown() {
    let report = analyze_files(
        &[
            (
                "models.py",
                "from django.db import models\n\n\
                 def sink(v):\n    pass\n\n\
                 class Writer:\n    def persist(self, v):\n        sink(v)\n\n\
                 class Quiet:\n    def persist(self, v):\n        return None\n\n\
                 class Article(models.Model):\n    pass\n",
            ),
            (
                "views.py",
                "import requests\n\
                 from django import forms\n\
                 from models import Article, Quiet\n\n\
                 def source():\n    return 'x'\n\n\
                 def untyped(thing):\n    thing.persist(source())\n\n\
                 def external_type():\n    form = forms.Form()\n    form.persist(source())\n\n\
                 def inherited_external():\n    a = Article()\n    a.persist(source())\n\n\
                 def typed_in_tree():\n    q = Quiet()\n    q.persist(source())\n\n\
                 def module_receiver():\n    requests.persist(source())\n",
            ),
        ],
        &["views\\.source$@return"],
        &["models\\.sink$@#0"],
    );
    // Unknown type: every in-tree `persist` may run.
    assert!(flagged_in(&report, "untyped"), "{report:#?}");
    // Known types none of whose in-tree classes is `Writer`, and a module.
    for name in [
        "external_type",
        "inherited_external",
        "typed_in_tree",
        "module_receiver",
    ] {
        assert!(!flagged_in(&report, name), "{name}: {report:#?}");
    }
}

#[test]
fn a_dynamic_attribute_class_keeps_the_name_fan_out() {
    let report = analyze_fixture(
        &format!(
            "{SOURCE_AND_SINK}\
             class Writer:\n    def persist(self, v):\n        sink(v)\n\n\
             class Other:\n    def persist(self, v):\n        return None\n\n\
             class Proxy:\n    def __getattr__(self, name):\n        return getattr(self.target, name)\n\n\
             def make():\n    return Proxy()\n\n\
             def proxied():\n    p = make()\n    p.persist(source())\n"
        ),
        &[],
    );
    assert!(flagged_in(&report, "proxied"), "{report:#?}");
}

/// The `(callable, line)` of each finding, sorted.
fn flagged(report: &cgg_taint_trace::TaintReport) -> Vec<(String, u32)> {
    let mut out: Vec<(String, u32)> = report
        .findings
        .iter()
        .map(|finding| (finding.callable.clone(), finding.line))
        .collect();
    out.sort();
    out.dedup();
    out
}

const SUBPROCESS_SINK: &str = "subprocess\\.call$@#0";

#[test]
fn http_server_and_socketserver_handlers_read_request_data_off_self() {
    let report = analyze_files(
        &[(
            "app.py",
            "import subprocess\n\
             import socketserver\n\
             from http.server import BaseHTTPRequestHandler\n\n\
             class Handler(BaseHTTPRequestHandler):\n\
             \x20   def do_GET(self):\n\
             \x20       subprocess.call(self.path, shell=True)\n\n\
             \x20   def do_PUT(self):\n\
             \x20       self.run_it()\n\n\
             \x20   def run_it(self):\n\
             \x20       subprocess.call(self.headers['X'], shell=True)\n\n\
             \x20   def helper(self):\n\
             \x20       subprocess.call(self.path, shell=True)\n\n\
             class Base(BaseHTTPRequestHandler):\n    pass\n\n\
             class Derived(Base):\n\
             \x20   def do_POST(self):\n\
             \x20       subprocess.call(self.rfile.read(10), shell=True)\n\n\
             class TCP(socketserver.BaseRequestHandler):\n\
             \x20   def handle(self):\n\
             \x20       subprocess.call(self.request.recv(1024), shell=True)\n\n\
             class NotAHandler:\n\
             \x20   def do_GET(self):\n\
             \x20       subprocess.call(self.path, shell=True)\n",
        )],
        &["receiver:http.server", "receiver:socketserver"],
        &[SUBPROCESS_SINK],
    );
    assert_eq!(
        flagged(&report),
        vec![
            ("app.Derived.do_POST".to_string(), 23),
            ("app.Handler.do_GET".to_string(), 7),
            ("app.Handler.do_PUT".to_string(), 10),
            ("app.TCP.handle".to_string(), 27),
        ],
        "{report:#?}"
    );
    let get = report
        .findings
        .iter()
        .find(|finding| finding.callable == "app.Handler.do_GET")
        .unwrap();
    assert_eq!(get.source, "receiver:http.server");
    assert!(
        get.trace[0].operation.contains("(self.path)"),
        "{report:#?}"
    );
}

#[test]
fn tornado_and_aiohttp_handlers_read_request_data_off_self() {
    let report = analyze_files(
        &[(
            "app.py",
            "import subprocess\n\
             import tornado.web\n\
             from aiohttp import web\n\
             from tornado.web import RequestHandler as RH\n\n\
             class Search(tornado.web.RequestHandler):\n\
             \x20   def get(self):\n\
             \x20       subprocess.call(self.get_argument('q'), shell=True)\n\n\
             \x20   def post(self):\n\
             \x20       subprocess.call(self.request.body.decode(), shell=True)\n\n\
             \x20   def put(self):\n\
             \x20       subprocess.call(self.render_string('x.html'), shell=True)\n\n\
             class Aliased(RH):\n\
             \x20   def patch(self):\n\
             \x20       subprocess.call(self.get_query_argument('x'), shell=True)\n\n\
             class Item(web.View):\n\
             \x20   async def get(self):\n\
             \x20       subprocess.call(self.request.query['x'], shell=True)\n\n\
             \x20   async def helper(self):\n\
             \x20       subprocess.call(self.request.query['x'], shell=True)\n\n\
             class RequestHandler:\n\
             \x20   pass\n\n\
             class Local(RequestHandler):\n\
             \x20   def get(self):\n\
             \x20       subprocess.call(self.get_argument('q'), shell=True)\n",
        )],
        &["receiver:tornado", "receiver:aiohttp"],
        &[SUBPROCESS_SINK],
    );
    assert_eq!(
        flagged(&report),
        vec![
            ("app.Aliased.patch".to_string(), 18),
            ("app.Item.get".to_string(), 22),
            ("app.Search.get".to_string(), 8),
            ("app.Search.post".to_string(), 11),
        ],
        "{report:#?}"
    );
}

#[test]
fn a_rules_file_defines_its_own_receiver_source() {
    let body = "import subprocess\n\
                from myframework.handlers import Endpoint\n\n\
                class Thing(Endpoint):\n\
                \x20   def on_message(self):\n\
                \x20       subprocess.call(self.payload, shell=True)\n\n\
                \x20   def on_close(self):\n\
                \x20       subprocess.call(self.payload, shell=True)\n\n\
                \x20   def on_query(self):\n\
                \x20       subprocess.call(self.read_param('x'), shell=True)\n";
    let rules = r#"{"rules": [{"id": "custom",
        "sources": [{"receiver": "myframework",
                     "bases": ["myframework.handlers.Endpoint"],
                     "methods": ["on_message", "on_query"],
                     "members": ["payload"],
                     "calls": ["read_param"]}],
        "sinks": ["subprocess\\.call$@#0"]}]}"#;
    let report = analyze_rules(body, rules);
    assert_eq!(
        flagged(&report),
        vec![
            ("app.Thing.on_message".to_string(), 6),
            ("app.Thing.on_query".to_string(), 12),
        ],
        "{report:#?}"
    );
    assert!(
        report
            .findings
            .iter()
            .all(|f| f.source == "receiver:myframework")
    );

    let reused = rules.replace("\"myframework\",", "\"tornado\",");
    let error = analyze_rules_checked(body, &reused).unwrap_err();
    assert!(
        format!("{error:#}").contains("name of its own"),
        "{error:#}"
    );
    let baseless = rules.replace("\"myframework.handlers.Endpoint\"", "");
    let error = analyze_rules_checked(body, &baseless).unwrap_err();
    assert!(
        format!("{error:#}").contains("at least one base"),
        "{error:#}"
    );
}

#[test]
fn a_receiver_selector_is_a_known_source_only() {
    let dir = TempDir::new().unwrap();
    fs::write(dir.path().join("app.py"), "def f():\n    pass\n").unwrap();
    let error = trace_in(
        dir.path(),
        TraceOptions {
            sources: vec!["receiver:flask".into()],
            sinks: vec![SUBPROCESS_SINK.into()],
            ..empty()
        },
    )
    .unwrap_err();
    assert!(
        format!("{error:#}").contains("receiver:http.server"),
        "{error:#}"
    );
    let error = trace_in(
        dir.path(),
        TraceOptions {
            sources: vec!["receiver:tornado".into()],
            sinks: vec!["receiver:tornado".into()],
            ..empty()
        },
    )
    .unwrap_err();
    assert!(format!("{error:#}").contains("source only"), "{error:#}");
}

#[test]
fn a_handler_base_is_read_through_imports_and_in_tree_modules() {
    let report = analyze_files(
        &[
            ("pkg/__init__.py", ""),
            (
                "pkg/compat.py",
                "try:\n    from http.server import BaseHTTPRequestHandler\n\
                 except ImportError:\n    from BaseHTTPServer import BaseHTTPRequestHandler\n",
            ),
            (
                "pkg/base.py",
                "import http.server as hs\n\n\
                 class AppHandler(hs.BaseHTTPRequestHandler):\n    pass\n",
            ),
            (
                "pkg/other.py",
                "import subprocess\n\n\
                 class AppHandler:\n    pass\n\n\
                 class Lookalike(AppHandler):\n\
                 \x20   def do_GET(self):\n\
                 \x20       subprocess.call(self.path, shell=True)\n",
            ),
            (
                "pkg/views.py",
                "import subprocess\n\
                 from pkg.base import AppHandler\n\
                 from pkg.compat import BaseHTTPRequestHandler\n\n\
                 class Real(AppHandler):\n\
                 \x20   def do_GET(self):\n\
                 \x20       subprocess.call(self.path, shell=True)\n\n\
                 class ViaCompat(BaseHTTPRequestHandler):\n\
                 \x20   def do_GET(self):\n\
                 \x20       subprocess.call(self.path, shell=True)\n",
            ),
        ],
        &["receiver:http.server"],
        &[SUBPROCESS_SINK],
    );
    assert_eq!(
        flagged(&report),
        vec![
            ("pkg.views.Real.do_GET".to_string(), 7),
            ("pkg.views.ViaCompat.do_GET".to_string(), 11),
        ],
        "{report:#?}"
    );
}

/// An untyped receiver's call fans out by name only as far as cgg would
/// guess (its default `--fanout-cap`, 5): over that, cgg refuses the
/// site and the tracer keeps the unknown-call policy rather than hop
/// into every same-named method of unrelated classes.
#[test]
fn an_untyped_call_fans_out_no_wider_than_cgg_guesses() {
    let classes = |n: usize| -> String {
        let mut out = String::from(
            "def sink(v):\n    pass\n\nclass Writer:\n    def persist(self, v):\n        sink(v)\n\n",
        );
        for i in 0..n {
            out.push_str(&format!(
                "class Quiet{i}:\n    def persist(self, v):\n        return None\n\n"
            ));
        }
        out
    };
    let views = "from models import *\n\n\
                 def source():\n    return 'x'\n\n\
                 def untyped(thing):\n    thing.persist(source())\n";
    for (quiet, flagged) in [(4, true), (5, false)] {
        let report = analyze_files(
            &[("models.py", &classes(quiet)), ("views.py", views)],
            &["views\\.source$@return"],
            &["models\\.sink$@#0"],
        );
        assert_eq!(
            flagged_in(&report, "untyped"),
            flagged,
            "{} candidates: {report:#?}",
            quiet + 1
        );
    }
}

/// A dict's `params.get(…)` is the builtin, whatever in-tree `get`
/// method cgg may bind it to by name: the tracer never runs a class's
/// `get` for an untyped or builtin receiver. A receiver typed as that
/// class still runs it.
#[test]
fn a_dict_get_never_runs_an_in_tree_get_method() {
    let report = analyze_fixture(
        &format!(
            "{SOURCE_AND_SINK}\
             class Store:\n    def get(self, key):\n        sink(key)\n        return key\n\n\
             def from_dict():\n    params = {{}}\n    return params.get(source())\n\n\
             def from_param(params):\n    return params.get(source())\n\n\
             def from_store():\n    s = Store()\n    return s.get(source())\n"
        ),
        &[],
    );
    assert!(!flagged_in(&report, "from_dict"), "{report:#?}");
    assert!(!flagged_in(&report, "from_param"), "{report:#?}");
    assert!(flagged_in(&report, "from_store"), "{report:#?}");
}

/// The lines of every finding for a JavaScript-family fixture traced with
/// the given selectors.
fn js_finding_lines(
    extension: &str,
    body: &str,
    sources: &[&str],
    sink: &str,
) -> Vec<u32> {
    let dir = TempDir::new().unwrap();
    fs::write(dir.path().join(format!("app.{extension}")), body).unwrap();
    let report = trace_in(
        dir.path(),
        TraceOptions {
            sources: sources.iter().map(|s| s.to_string()).collect(),
            sinks: vec![sink.into()],
            ..empty()
        },
    )
    .expect("taint analysis");
    let mut lines: Vec<u32> = report.findings.iter().map(|hit| hit.line).collect();
    lines.sort_unstable();
    lines.dedup();
    lines
}

fn js_lines(body: &str) -> Vec<u32> {
    js_finding_lines("js", body, &["source$@return"], "sink$@#0")
}

#[test]
fn javascript_object_destructuring_reads_the_field() {
    // Shorthand and renamed properties read their own field; a clean
    // sibling field stays clean when the access path is tracked.
    let lines = js_lines(
        "function source() {}\nfunction sink(x) {}\n\
         function f() {\n\
           const r = { host: source(), port: 1 };\n\
           const { host, port } = r;\n\
           sink(host);\n\
           sink(port);\n\
           const { host: h, port: p } = r;\n\
           sink(h);\n\
           sink(p);\n\
         }\n",
    );
    assert_eq!(lines, vec![6, 9]);
}

#[test]
fn javascript_object_destructuring_of_untracked_values_takes_the_whole_taint() {
    // A call result or a tainted local without per-field facts: every
    // destructured name holds the value's taint, as `x.a` reads it.
    let lines = js_lines(
        "function source() {}\nfunction sink(x) {}\n\
         function a() { const { values } = source(); sink(values); }\n\
         function b() { const r = source(); const { host } = r; sink(host); }\n\
         function c(lib) { const { host } = lib.read(source()); sink(host); }\n\
         function d() { const [first] = source(); sink(first); }\n",
    );
    // An unknown external call passes its argument's taint to its result.
    assert_eq!(lines, vec![3, 4, 5, 6]);
}

#[test]
fn javascript_nested_default_and_rest_patterns() {
    let lines = js_lines(
        "function source() {}\nfunction sink(x) {}\n\
         function nested() {\n\
           const r = { a: { b: source(), c: 1 } };\n\
           const { a: { b, c } } = r;\n\
           sink(b);\n\
           sink(c);\n\
         }\n\
         function defaults() {\n\
           const r = { a: 1 };\n\
           const { a = source(), z = 2 } = r;\n\
           sink(a);\n\
           sink(z);\n\
         }\n\
         function rest() {\n\
           const r = { a: 1, b: source() };\n\
           const { a, ...others } = r;\n\
           sink(others.b);\n\
           sink(others.a);\n\
           const { b, ...clean } = r;\n\
           sink(clean.b);\n\
         }\n\
         function computed(k) {\n\
           const r = { a: source() };\n\
           const { [k]: any } = r;\n\
           sink(any);\n\
         }\n",
    );
    // Line 7 `c` is a clean sibling; line 21 `clean` lost the `b` field.
    assert_eq!(lines, vec![6, 12, 18, 26]);
}

#[test]
fn javascript_mixed_array_and_object_patterns() {
    let lines = js_lines(
        "function source() {}\nfunction sink(x) {}\n\
         function f() {\n\
           const r = { list: [1, source()], o: 2 };\n\
           const { list: [x, y], o } = r;\n\
           sink(x);\n\
           sink(y);\n\
           sink(o);\n\
           const pairs = [{ v: source() }];\n\
           const [{ v }] = pairs;\n\
           sink(v);\n\
           const [, , t] = [1, 2, source()];\n\
           sink(t);\n\
           const [, u] = [1, 2, source()];\n\
           sink(u);\n\
         }\n",
    );
    assert_eq!(lines, vec![7, 11, 13]);
}

#[test]
fn javascript_destructuring_assignment_and_for_of_heads() {
    let lines = js_lines(
        "function source() {}\nfunction sink(x) {}\n\
         function assigned() {\n\
           let a;\n\
           ({ a } = { a: source() });\n\
           sink(a);\n\
         }\n\
         function looped() {\n\
           const xs = [{ a: source() }];\n\
           for (const { a } of xs) {\n\
             sink(a);\n\
           }\n\
         }\n",
    );
    assert_eq!(lines, vec![6, 11]);
}

#[test]
fn javascript_destructured_parameters_take_the_argument_fields() {
    let body = "const { execSync } = require(\"child_process\");\n\
                function h1(req) { const { host } = req.body; execSync(\"ping \" + host); }\n\
                function h2(req) { const host = req.body.host; execSync(\"dig \" + host); }\n\
                function h3({ body }) { execSync(\"whois \" + body.host); }\n\
                const h4 = ({ body: { host } }) => execSync(host);\n\
                function h5({ body } = {}) { execSync(body); }\n\
                class C { m({ q }) { execSync(q); } }\n\
                function h6([first, { second }]) { execSync(second); }\n\
                module.exports = { h1, h2, h3, h4, h5, C, h6 };\n";
    let lines = js_finding_lines(
        "js",
        body,
        &[
            "h1@#0", "h2@#0", "h3@#0", "h4@#0", "h5@#0", r"C\.m@#1", "h6@#0",
        ],
        "execSync@#0",
    );
    assert_eq!(lines, vec![2, 3, 4, 5, 6, 7, 8]);
}

#[test]
fn javascript_destructured_parameter_keeps_its_caller_fields() {
    // A caller passing an object with one tainted field: only that field's
    // binding carries it, and the finding is at the call that delivers it.
    let report = analyze_javascript_fixture(
        "js",
        "function source() {}\nfunction sink(x) {}\n\
         function use({ a, b }) {\n\
           sink(a);\n\
           sink(b);\n\
         }\n\
         function drive() { use({ a: source(), b: 1 }); }\n",
    );
    let [finding] = report.findings.as_slice() else {
        panic!("expected one flow: {report:#?}");
    };
    let lines: Vec<u32> = finding.trace.iter().map(|step| step.line).collect();
    assert!(lines.contains(&4) && !lines.contains(&5), "{report:#?}");
}

#[test]
fn typescript_annotated_patterns_destructure() {
    let lines = js_finding_lines(
        "ts",
        "function source(): any { return 1; }\nfunction sink(x: string): void {}\n\
         interface R { host: string; port: number }\n\
         function f(): void {\n\
           const { host, port }: R = source();\n\
           sink(host);\n\
         }\n\
         function g({ host }: R): void {\n\
           sink(host);\n\
         }\n\
         function drive(): void { g({ host: source(), port: 1 }); }\n",
        &["source$@return"],
        "sink$@#0",
    );
    // The parameter flow is reported at the call that delivers it.
    assert_eq!(lines, vec![6, 11]);
}

#[test]
fn javascript_destructured_global_source() {
    let body = "function sink(x) {}\n\
                function f() { const { CMD } = process.env; sink(CMD); }\n\
                function g() { const { CMD: c, ...rest } = process.env; sink(c); }\n\
                function h() { const c = process.env.CMD; sink(c); }\n";
    let whole = js_finding_lines("js", body, &[r"global:^process\.env$"], "sink$@#0");
    assert_eq!(whole, vec![2, 3, 4]);
    // A source naming the field's own path is matched through the pattern.
    let field =
        js_finding_lines("js", body, &[r"global:^process\.env\.CMD$"], "sink$@#0");
    assert_eq!(field, vec![2, 3, 4]);
}

#[test]
fn javascript_destructuring_is_modeled_syntax() {
    let report = analyze_javascript_fixture(
        "js",
        "function source() {}\nfunction sink(x) {}\n\
         function f({ a, b: [c] = [] }) { const { d = 1, ...e } = a; sink(d); }\n",
    );
    assert!(report.stats.complete, "{report:#?}");
}

#[test]
fn python_match_mapping_and_class_patterns_bind_their_fields() {
    let report = analyze_fixture(
        &format!(
            "{SOURCE_AND_SINK}\
             class Point:\n\
             \x20   def __init__(self, x, y):\n\
             \x20       self.x = x\n\
             \x20       self.y = y\n\n\
             def mapping():\n\
             \x20   value = {{'host': source(), 'port': 1}}\n\
             \x20   match value:\n\
             \x20       case {{'host': h}}:\n\
             \x20           sink(h)\n\n\
             def mapping_clean():\n\
             \x20   value = {{'host': source(), 'port': 1}}\n\
             \x20   match value:\n\
             \x20       case {{'port': p}}:\n\
             \x20           sink(p)\n\n\
             def classed():\n\
             \x20   value = Point(source(), 1)\n\
             \x20   match value:\n\
             \x20       case Point(x=a):\n\
             \x20           sink(a)\n\n\
             def classed_clean():\n\
             \x20   value = Point(source(), 1)\n\
             \x20   match value:\n\
             \x20       case Point(y=b):\n\
             \x20           sink(b)\n"
        ),
        &[],
    );
    assert!(flagged_in(&report, "mapping"), "{report:#?}");
    assert!(!flagged_in(&report, "mapping_clean"), "{report:#?}");
    assert!(flagged_in(&report, "classed"), "{report:#?}");
    assert!(!flagged_in(&report, "classed_clean"), "{report:#?}");
}

#[test]
fn jsx_and_tsx_files_destructure_too() {
    for extension in ["jsx", "tsx"] {
        let lines = js_finding_lines(
            extension,
            "function source() { return 1; }\nfunction sink(x) {}\n\
             function f() {\n\
               const { a, b } = { a: source(), b: 1 };\n\
               sink(a);\n\
               sink(b);\n\
             }\n",
            &["source$@return"],
            "sink$@#0",
        );
        assert_eq!(lines, vec![5], "{extension}");
    }
}

/// The by-name method fan-out of the report a library caller sent: an
/// untyped `query` (a parameter, then an external call's result) is no
/// instance of the tree's only classes with an `all` method.
fn name_fanout_fixture(dir: &Path) {
    fs::create_dir_all(dir.join("app")).unwrap();
    fs::write(
        dir.join("app/managers.py"),
        "class InstanceManager:\n\
         \x20   def __init__(self, class_list): self.class_list = class_list\n\
         \x20   def all(self):\n\
         \x20       out = []\n\
         \x20       for path in self.class_list:\n\
         \x20           module_name, _ = path.rsplit(\".\", 1)\n\
         \x20           out.append(__import__(module_name))\n\
         \x20       return out\n\
         class PluginManager(InstanceManager):\n\
         \x20   def all(self): return list(super().all())\n\
         plugins = PluginManager([])\n",
    )
    .unwrap();
    fs::write(
        dir.join("app/service.py"),
        "def apply_filters(query, user): return query.filter(user)\n\
         def paginate(query, user):\n\
         \x20   query = apply_filters(query, user)\n\
         \x20   return {\"items\": query.all()}\n",
    )
    .unwrap();
    fs::write(
        dir.join("app/views.py"),
        "from app.service import paginate\n\
         def get_items(query, user): return paginate(query, user)\n",
    )
    .unwrap();
}

#[test]
fn an_untyped_library_receiver_is_no_instance_of_an_in_tree_class() {
    let dir = TempDir::new().unwrap();
    name_fanout_fixture(dir.path());
    for no_name_fanout in [false, true] {
        let report = trace_in(
            dir.path(),
            TraceOptions {
                sources: vec!["get_items@#0".into()],
                sinks: vec!["^__import__$@#0".into()],
                no_name_fanout,
                ..empty()
            },
        )
        .unwrap();
        assert!(report.findings.is_empty(), "{report:#?}");
    }
}

const NAME_FANOUT_CLASSES: &str = "def source(): return 'x'\n\
    def sink(v): pass\n\
    class Loader:\n\
    \x20   def all(self, x): sink(x)\n\
    class Other:\n\
    \x20   def all(self, x): pass\n";

fn name_fanout_findings(body: &str, no_name_fanout: bool) -> Vec<String> {
    let dir = TempDir::new().unwrap();
    fs::write(
        dir.path().join("a.py"),
        format!("{NAME_FANOUT_CLASSES}{body}"),
    )
    .unwrap();
    let report = trace_in(
        dir.path(),
        TraceOptions {
            sources: vec!["source$@return".into()],
            sinks: vec!["sink$@#0".into()],
            no_name_fanout,
            ..empty()
        },
    )
    .unwrap();
    let mut names: Vec<String> = report
        .findings
        .iter()
        .map(|hit| hit.callable.rsplit('.').next().unwrap().to_string())
        .collect();
    names.sort();
    names.dedup();
    names
}

#[test]
fn name_fanout_follows_a_class_the_caller_constructs() {
    // cgg refuses `mgr.all` (untyped, candidates in other classes); the
    // constructed `Loader` the caller passes is the evidence.
    let body = "def run(mgr, x):\n\
                \x20   mgr.all(x)\n\
                def drive():\n\
                \x20   run(Loader(), source())\n\
                def drive_other():\n\
                \x20   run(Other(), source())\n\
                def untyped(mgr):\n\
                \x20   mgr.all(source())\n";
    assert_eq!(name_fanout_findings(body, false), vec!["drive"]);
    // Off, nothing binds `mgr.all` by name.
    assert!(name_fanout_findings(body, true).is_empty());
}

#[test]
fn name_fanout_keeps_a_typed_receiver() {
    let body = "def typed(mgr: Loader):\n\
                \x20   mgr.all(source())\n\
                def indirect(mgr: Loader, x):\n\
                \x20   helper(mgr, x)\n\
                def helper(m, x):\n\
                \x20   m.all(x)\n\
                def drive(m: Loader):\n\
                \x20   indirect(m, source())\n";
    assert_eq!(name_fanout_findings(body, false), vec!["drive", "typed"]);
}

#[test]
fn name_fanout_follows_a_field_the_class_declares() {
    // `self.loader` is assigned a parameter annotated `Loader`, or a
    // constructed `Loader`; `self.other` holds an untyped value.
    let body = "class Service:\n\
                \x20   def __init__(self, loader: Loader, other):\n\
                \x20       self.loader = loader\n\
                \x20       self.made = Loader()\n\
                \x20       self.other = other\n\
                \x20   def annotated(self):\n\
                \x20       self.loader.all(source())\n\
                \x20   def constructed(self):\n\
                \x20       self.made.all(source())\n\
                \x20   def untyped(self):\n\
                \x20       self.other.all(source())\n";
    assert_eq!(
        name_fanout_findings(body, false),
        vec!["annotated", "constructed"]
    );
    // cgg itself types a field built by a construction; the annotated
    // parameter is the fan-out's evidence alone.
    assert_eq!(name_fanout_findings(body, true), vec!["constructed"]);
}

#[test]
fn a_conditional_expression_takes_taint_from_its_branches_not_its_condition() {
    // Two literal branches: the condition's taint is an implicit flow and
    // does not reach the value.
    let report = analyze_fixture(
        "def source():\n    return 'unsafe'\n\n\
         def sink(value):\n    pass\n\n\
         def pick():\n    ok = source() is not None\n    \
         cmd = 'true' if ok else 'false'\n    sink(cmd)\n\n\
         def value():\n    v = source()\n    cmd = v if v else 'false'\n    sink(cmd)\n\n\
         def other():\n    v = source()\n    cmd = 'x' if v else v + '!'\n    sink(cmd)\n\n\
         def inside():\n    cmd = 'a' if sink(source()) else 'b'\n",
        &[],
    );
    let mut callables: Vec<_> = report
        .findings
        .iter()
        .map(|f| f.callable.rsplit(['.', ':']).next().unwrap().to_string())
        .collect();
    callables.sort();
    assert_eq!(callables, ["inside", "other", "value"], "{callables:?}");
}

#[test]
fn a_javascript_ternary_takes_taint_from_its_branches_not_its_condition() {
    for extension in ["js", "ts"] {
        let report = analyze_javascript_fixture(
            extension,
            "function source() { return 'unsafe'; }\n\
             function sink(value) {}\n\
             function pick() { const ok = source() !== null; const cmd = ok ? 'true' : 'false'; sink(cmd); }\n\
             function value() { const v = source(); const cmd = v ? v : 'false'; sink(cmd); }\n",
        );
        let mut callables: Vec<_> = report
            .findings
            .iter()
            .map(|f| f.callable.rsplit(['.', ':']).next().unwrap().to_string())
            .collect();
        callables.sort();
        assert_eq!(callables, ["value"], "{extension}: {callables:?}");
        assert!(report.stats.complete, "{extension}: a ternary is modeled");
    }
}
