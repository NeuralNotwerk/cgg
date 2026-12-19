//! Argument-filtered selectors (`?#N=REGEX`, `?NAME=REGEX`), the languages
//! list, typed trace steps and the sanitized-flow report.

use std::fs;
use std::path::Path;

use cgg_taint_trace::{
    GraphSource, STEP_KINDS, SUPPORTED_LANGUAGES, TaintReport, TraceOptions,
};
use tempfile::TempDir;

fn trace_tree(files: &[(&str, &str)], opts: TraceOptions) -> anyhow::Result<TaintReport> {
    let dir = TempDir::new().unwrap();
    for (name, body) in files {
        fs::write(dir.path().join(name), body).unwrap();
    }
    trace_dir(dir.path(), opts)
}

fn trace_dir(dir: &Path, opts: TraceOptions) -> anyhow::Result<TaintReport> {
    let graph = cgg::analyze(&cgg::RunOptions {
        jobs: 1,
        ..cgg::RunOptions::new(vec![dir.to_path_buf()])
    })
    .expect("cgg analysis")
    .graph;
    cgg_taint_trace::trace(&TraceOptions {
        root: dir.to_path_buf(),
        graph: GraphSource::Graph(Box::new(graph)),
        ..opts
    })
    .map(|outcome| outcome.report)
}

fn options(sources: &[&str], sinks: &[&str], sanitizers: &[&str]) -> TraceOptions {
    TraceOptions {
        sources: sources.iter().map(|s| s.to_string()).collect(),
        sinks: sinks.iter().map(|s| s.to_string()).collect(),
        sanitizers: sanitizers.iter().map(|s| s.to_string()).collect(),
        ..TraceOptions::new(GraphSource::Text(String::new()))
    }
}

/// The callables (last segment) holding a finding, sorted.
fn finding_callables(report: &TaintReport) -> Vec<String> {
    let mut names: Vec<String> = report
        .findings
        .iter()
        .map(|f| f.callable.rsplit(['.', ':']).next().unwrap().to_string())
        .collect();
    names.sort();
    names
}

const GETENV: &str = "import os\n\n\
def cgi():\n    open(os.getenv(\"QUERY_STRING\"))\n\n\
def home():\n    open(os.getenv(\"HOME\"))\n\n\
def header():\n    open(os.getenv('HTTP_' 'HOST'))\n\n\
def formatted(name):\n    open(os.getenv(f\"HTTP_{name}\"))\n\n\
def computed(name):\n    open(os.getenv(name))\n\n\
def by_keyword():\n    open(os.getenv(key=\"QUERY_STRING\"))\n\n\
def env_get():\n    open(os.environ.get(\"QUERY_STRING\"))\n\n\
def env_get_home():\n    open(os.environ.get(\"HOME\", \"/\"))\n";

#[test]
fn a_positional_filter_tells_getenv_calls_apart() {
    let report = trace_tree(
        &[("app.py", GETENV)],
        options(
            &[r"^os\.getenv$@return?#0=^(QUERY_STRING|HTTP_.*)$"],
            &["^open$"],
            &[],
        ),
    )
    .unwrap();
    // `HOME`, an f-string with a field and a computed name never match; an
    // implicitly concatenated literal is one string.
    assert_eq!(finding_callables(&report), ["cgi", "header"]);
    // Without the filter every getenv is a source.
    let report = trace_tree(
        &[("app.py", GETENV)],
        options(&[r"^os\.getenv$"], &["^open$"], &[]),
    )
    .unwrap();
    assert_eq!(
        finding_callables(&report),
        [
            "by_keyword",
            "cgi",
            "computed",
            "formatted",
            "header",
            "home"
        ]
    );
}

#[test]
fn a_keyword_filter_reads_only_that_keyword() {
    let report = trace_tree(
        &[("app.py", GETENV)],
        options(&[r"^os\.getenv$?key=^QUERY_STRING$"], &["^open$"], &[]),
    )
    .unwrap();
    assert_eq!(finding_callables(&report), ["by_keyword"]);
}

#[test]
fn a_filter_selects_mapping_reads_through_a_method() {
    let report = trace_tree(
        &[("app.py", GETENV)],
        options(&[r"^os\.environ\.get$?#0=^QUERY_STRING$"], &["^open$"], &[]),
    )
    .unwrap();
    // The receiver is not an argument: #0 is the key.
    assert_eq!(finding_callables(&report), ["env_get"]);
}

#[test]
fn sinks_and_sanitizers_take_filters_too() {
    let app = "def source():\n    return 'x'\n\n\
               def escape(value, kind):\n    return value\n\n\
               def write(path, mode):\n    open(path, mode)\n\n\
               def writes():\n    open(source(), \"w\")\n\n\
               def reads():\n    open(source(), \"r\")\n\n\
               def escaped():\n    open(escape(source(), \"path\"), \"w\")\n\n\
               def wrongly_escaped():\n    open(escape(source(), \"html\"), \"w\")\n";
    let report = trace_tree(
        &[("app.py", app)],
        options(
            &["source$"],
            &["^open$@#0?#1=^w"],
            &["^app\\.escape$?#1=^path$"],
        ),
    )
    .unwrap();
    assert_eq!(finding_callables(&report), ["writes", "wrongly_escaped"]);
}

#[test]
fn a_question_mark_quantifier_stays_part_of_the_regex() {
    let app = "import os\n\ndef f():\n    open(os.getenv(\"QUERY_STRING\"))\n";
    let report = trace_tree(
        &[("app.py", app)],
        options(&[r"^os\.getenvs?$"], &["^opens?$@#0"], &[]),
    )
    .unwrap();
    assert_eq!(report.findings.len(), 1);
    // A quantifier right before the filter, and one inside the argument
    // regex.
    let report = trace_tree(
        &[("app.py", app)],
        options(&[r"^os\.getenvs?$?#0=^QUERY_?STRING$"], &["^open$"], &[]),
    )
    .unwrap();
    assert_eq!(report.findings.len(), 1);
}

#[test]
fn malformed_filters_are_refused() {
    let app = "def f():\n    pass\n";
    for (source, why) in [
        (r"^os\.getenv$?#0=(", "invalid argument regex"),
        (r"^handler$@#0?#0=x", "argument filter"),
        (r"public:^api\.$@*?#0=x", "argument filter"),
    ] {
        let err = trace_tree(&[("app.py", app)], options(&[source], &["^open$"], &[]))
            .expect_err(source);
        assert!(format!("{err:#}").contains(why), "{source}: {err:#}");
    }
}

#[test]
fn javascript_and_typescript_filter_string_and_template_literals() {
    let app = "function cgi() {\n  sink(getenv(\"QUERY_STRING\"));\n}\n\
               function quoted() {\n  sink(getenv('HTTP_HOST'));\n}\n\
               function template() {\n  sink(getenv(`HTTP_X`));\n}\n\
               function built(n) {\n  sink(getenv(`HTTP_${n}`));\n}\n\
               function home() {\n  sink(getenv(\"HOME\"));\n}\n\
               function spread(a) {\n  sink(getenv(...a, \"QUERY_STRING\"));\n}\n";
    for name in ["app.js", "app.ts"] {
        let report = trace_tree(
            &[(name, app)],
            options(&["^getenv$?#0=^(QUERY_STRING|HTTP_.*)$"], &["^sink$"], &[]),
        )
        .unwrap();
        assert_eq!(
            finding_callables(&report),
            ["cgi", "quoted", "template"],
            "{name}"
        );
    }
}

#[test]
fn javascript_process_env_members_are_selected_with_global() {
    let app = "function cgi() {\n  sink(process.env.QUERY_STRING);\n}\n\
               function indexed() {\n  sink(process.env[\"HTTP_HOST\"]);\n}\n\
               function home() {\n  sink(process.env.HOME);\n}\n";
    let report = trace_tree(
        &[("app.js", app)],
        options(
            &[r#"global:^process\.env(\.|\[")(QUERY_STRING|HTTP_[A-Z_]*)"?\]?$"#],
            &["^sink$"],
            &[],
        ),
    )
    .unwrap();
    assert_eq!(finding_callables(&report), ["cgi", "indexed"]);
}

#[test]
fn the_report_lists_the_languages_it_traced() {
    assert_eq!(SUPPORTED_LANGUAGES, ["python", "javascript", "typescript"]);
    let py = "def source():\n    return 1\n\ndef f():\n    sink(source())\n";
    let js = "function g() {\n  sink(source());\n}\n";
    let opts = || options(&["source$"], &["sink$"], &[]);
    let report = trace_tree(&[("a.py", py)], opts()).unwrap();
    assert_eq!(report.languages, ["python"]);
    let report = trace_tree(&[("a.py", py), ("b.ts", js), ("c.js", js)], opts()).unwrap();
    assert_eq!(report.languages, ["python", "javascript", "typescript"]);
    let json = serde_json::to_value(&report).unwrap();
    assert_eq!(json["languages"][2], "typescript");
    let report = trace_tree(
        &[("a.py", py), ("c.js", js)],
        TraceOptions {
            languages: vec!["javascript".into()],
            ..opts()
        },
    )
    .unwrap();
    assert_eq!(report.languages, ["javascript"]);
}

#[test]
fn every_step_carries_a_typed_kind() {
    let app = "def source():\n    return 'x'\n\n\
               def sink(value):\n    pass\n\n\
               def ident(value):\n    return value\n\n\
               def deliver(value):\n    sink(value)\n\n\
               def f():\n    deliver(ident(source()))\n";
    let report = trace_tree(
        &[("app.py", app)],
        options(&["source$"], &["sink$@#0"], &[]),
    )
    .unwrap();
    assert_eq!(report.findings.len(), 1, "{:#?}", report.findings);
    let kinds: Vec<&str> = report.findings[0].trace.iter().map(|s| s.kind).collect();
    assert_eq!(kinds.first(), Some(&"source"), "{kinds:?}");
    assert_eq!(kinds.last(), Some(&"sink"), "{kinds:?}");
    assert!(kinds.contains(&"argument"), "{kinds:?}");
    for kind in &kinds {
        assert!(STEP_KINDS.contains(kind), "{kind}");
    }
    let json = serde_json::to_value(&report).unwrap();
    assert_eq!(json["findings"][0]["trace"][0]["kind"], "source");
    // Every step kind but `sanitizer` appears only in a report's flows;
    // the list itself is fixed.
    assert_eq!(STEP_KINDS.len(), 11);
}

const SANITIZED: &str = "def source():\n    return 'x'\n\n\
def clean(value):\n    return value\n\n\
def sink(value):\n    pass\n\n\
def raw():\n    sink(source())\n\n\
def cleaned():\n    value = clean(source())\n    sink(value)\n\n\
def helper(value):\n    return clean(value)\n\n\
def through_helper():\n    sink(helper(source()))\n";

#[test]
fn sanitized_flows_are_reported_only_when_asked() {
    let base = || options(&["source$"], &["sink$@#0"], &["clean$"]);
    let dir = TempDir::new().unwrap();
    fs::write(dir.path().join("app.py"), SANITIZED).unwrap();
    let default = trace_dir(dir.path(), base()).unwrap();
    assert_eq!(finding_callables(&default), ["raw"]);
    assert!(default.sanitized.is_none());
    let json = serde_json::to_value(&default).unwrap();
    assert!(json.get("sanitized").is_none());

    let asked = trace_dir(
        dir.path(),
        TraceOptions {
            report_sanitized: true,
            ..base()
        },
    )
    .unwrap();
    // The findings, and their JSON, are untouched.
    let mut without = serde_json::to_value(&asked).unwrap();
    without.as_object_mut().unwrap().remove("sanitized");
    assert_eq!(without, json);
    let sanitized = asked.sanitized.as_ref().unwrap();
    let mut callables: Vec<&str> = sanitized
        .iter()
        .map(|flow| flow.callable.rsplit('.').next().unwrap())
        .collect();
    callables.sort();
    assert_eq!(callables, ["cleaned", "through_helper"], "{sanitized:#?}");
    for flow in sanitized {
        assert_eq!(flow.sanitizer, "clean$");
        assert_eq!(flow.source, "source$");
        let site = flow.sanitizer_site.as_ref().expect("sanitizer site");
        assert!(
            flow.trace
                .iter()
                .any(|s| s.kind == "sanitizer" && s.line == site.line),
            "{flow:#?}"
        );
    }
    let cleaned = sanitized
        .iter()
        .find(|f| f.callable.ends_with("cleaned"))
        .unwrap();
    assert_eq!(cleaned.sanitizer_site.as_ref().unwrap().line, 14);
    let helper = sanitized
        .iter()
        .find(|f| f.callable.ends_with("through_helper"))
        .unwrap();
    assert!(
        helper
            .sanitizer_site
            .as_ref()
            .unwrap()
            .callable
            .ends_with("helper")
    );
}

#[test]
fn asking_for_sanitized_flows_without_a_sanitizer_reports_none() {
    let report = trace_tree(
        &[("app.py", SANITIZED)],
        TraceOptions {
            report_sanitized: true,
            ..options(&["source$"], &["sink$@#0"], &[])
        },
    )
    .unwrap();
    assert_eq!(report.sanitized.as_deref().map(<[_]>::len), Some(0));
    assert_eq!(report.findings.len(), 3);
}

#[test]
fn sanitized_flows_cover_javascript() {
    let app = "function cleaned() {\n  const v = clean(source());\n  sink(v);\n}\n\
               function raw() {\n  sink(source());\n}\n";
    let report = trace_tree(
        &[("app.js", app)],
        TraceOptions {
            report_sanitized: true,
            ..options(&["^source$"], &["^sink$"], &["^clean$"])
        },
    )
    .unwrap();
    assert_eq!(finding_callables(&report), ["raw"]);
    let sanitized = report.sanitized.unwrap();
    assert_eq!(sanitized.len(), 1, "{sanitized:#?}");
    assert!(sanitized[0].callable.ends_with("cleaned"));
    assert_eq!(sanitized[0].sanitizer_site.as_ref().unwrap().line, 2);
}

#[test]
fn rules_file_selectors_take_filters() {
    let rules = r#"{"rules": [{"id": "cgi", "sources": ["^os\\.getenv$?#0=^QUERY_STRING$"],
        "sinks": ["^open$"], "sanitizers": [{"selector": "^os\\.path\\.basename$?#0=^never$"}]}]}"#;
    let report = trace_tree(
        &[("app.py", GETENV)],
        TraceOptions {
            rules: Some(cgg_taint_trace::RulesSource::Json(rules.into())),
            ..TraceOptions::new(GraphSource::Text(String::new()))
        },
    )
    .unwrap();
    assert_eq!(finding_callables(&report), ["cgi"]);
}

/// A hop the tracer bound by its own by-name method fan-out (an edge not in
/// cgg's graph) says so on its steps; a hop through a graph edge says
/// `graph`; steps that are not call hops carry no binding.
#[test]
fn call_hops_say_how_the_callee_was_bound() {
    let models = "def sink(v):\n    pass\n\n\
                  class Writer:\n    def persist(self, v):\n        sink(v)\n\n\
                  class Quiet:\n    def persist(self, v):\n        return None\n\n\
                  def deliver(v):\n    sink(v)\n";
    let views = "from models import *\n\n\
                 def source():\n    return 'x'\n\n\
                 def untyped(thing):\n    thing.persist(source())\n\n\
                 def drive_untyped():\n    untyped(Writer())\n\n\
                 def direct():\n    deliver(source())\n";
    let trace_with_cap = |fanout_cap: u32| {
        let dir = TempDir::new().unwrap();
        fs::write(dir.path().join("models.py"), models).unwrap();
        fs::write(dir.path().join("views.py"), views).unwrap();
        // A graph written with `--fanout-cap 1` refuses the two-way
        // `thing.persist` set; the tracer's own fan-out (cap 5) binds it,
        // since `drive_untyped` hands `untyped` a `Writer`.
        let graph = cgg::analyze(&cgg::RunOptions {
            jobs: 1,
            fanout_cap,
            ..cgg::RunOptions::new(vec![dir.path().to_path_buf()])
        })
        .expect("cgg analysis")
        .graph;
        cgg_taint_trace::trace(&TraceOptions {
            root: dir.path().to_path_buf(),
            graph: GraphSource::Graph(Box::new(graph)),
            ..options(&["views\\.source$@return"], &["models\\.sink$@#0"], &[])
        })
        .unwrap()
        .report
    };
    let hop = |report: &TaintReport, name: &str| {
        let finding = report
            .findings
            .iter()
            .find(|f| f.callable.ends_with(name))
            .unwrap_or_else(|| panic!("{name}: {:#?}", report.findings));
        let step = finding
            .trace
            .iter()
            .find(|step| step.kind == "argument")
            .unwrap_or_else(|| panic!("{name}: {:#?}", finding.trace));
        step.binding
    };
    let refused = trace_with_cap(1);
    assert!(
        refused.stats.inferred_method_edges > 0,
        "{:#?}",
        refused.stats
    );
    assert_eq!(hop(&refused, "untyped"), Some("name"));
    assert_eq!(hop(&refused, "direct"), Some("graph"));
    let bound = trace_with_cap(5);
    assert_eq!(hop(&bound, "untyped"), Some("graph"));
    for finding in &bound.findings {
        for step in &finding.trace {
            let call_hop = matches!(step.kind, "argument" | "call-return" | "mutation");
            assert_eq!(step.binding.is_some(), call_hop, "{step:#?}");
        }
    }
    let json = serde_json::to_value(&bound).unwrap();
    assert!(json["findings"][0]["trace"][0].get("binding").is_none());
}

/// A call bound by name alone, through an untyped receiver, to an in-tree
/// method of that name (`db.filter(x).first(x)` reaching a plugin
/// manager's `first`): cgg marks the edge `medium`, `name-only`.
const NAME_ONLY_PY: [(&str, &str); 3] = [
    (
        "plugins.py",
        "import os\n\nclass Manager:\n    def first(self, name):\n        return os.system(\"run \" + name)\n",
    ),
    (
        "views.py",
        "from plugins import Manager\n\n\
         def source():\n    return 'x'\n\n\
         def query(db):\n    name = source()\n    return db.filter(name).first(name)\n\n\
         def direct():\n    Manager().first(source())\n",
    ),
    ("helpers.py", ""),
];

const NAME_ONLY_JS_PLUGINS: &str = "const cp = require(\"child_process\");\n\
     class Manager { first(name) { return cp.execSync(\"run \" + name); } }\n\
     module.exports = { Manager };\n";
const NAME_ONLY_JS_VIEWS: &str = "const { Manager } = require(\"./plugins\");\n\
     function source() { return process.env.X; }\n\
     function query(db) { const name = source(); return db.filter(name).first(name); }\n\
     module.exports = { query };\n";

/// The first `argument` step of the finding in `callable`.
fn argument_step<'r>(
    report: &'r TaintReport,
    callable: &str,
) -> &'r cgg_taint_trace::TaintStep {
    let finding = report
        .findings
        .iter()
        .find(|f| f.callable.ends_with(callable))
        .unwrap_or_else(|| panic!("{callable}: {:#?}", report.findings));
    finding
        .trace
        .iter()
        .find(|step| step.kind == "argument")
        .unwrap_or_else(|| panic!("{callable}: {:#?}", finding.trace))
}

/// A `graph` hop carries the edge's confidence, and below `high` the cause
/// cgg gives; other steps carry neither.
#[test]
fn a_graph_hop_carries_the_edges_confidence_and_uncertainty() {
    let report = trace_tree(
        &NAME_ONLY_PY,
        options(&["views\\.source$@return"], &["^os\\.system$@*"], &[]),
    )
    .unwrap();
    let guessed = argument_step(&report, "query");
    assert_eq!(guessed.binding, Some("graph"));
    assert_eq!(guessed.confidence, Some("medium"));
    assert_eq!(guessed.uncertain, Some("name-only"));
    let constructed = argument_step(&report, "direct");
    assert_eq!(constructed.binding, Some("graph"));
    assert_eq!(constructed.confidence, Some("high"));
    assert_eq!(constructed.uncertain, None);
    for finding in &report.findings {
        for step in &finding.trace {
            assert_eq!(
                step.confidence.is_some(),
                step.binding == Some("graph"),
                "{step:#?}"
            );
            assert!(step.uncertain.is_none() || step.binding == Some("graph"));
        }
    }
    let json = serde_json::to_value(&report).unwrap();
    assert!(json["findings"][0]["trace"][0].get("confidence").is_none());
    assert!(json["findings"][0]["trace"][0].get("uncertain").is_none());
    assert!(json["stats"].get("skipped_uncertain_edges").is_none());
}

#[test]
fn javascript_and_typescript_graph_hops_carry_the_edges_uncertainty() {
    for ext in ["js", "ts"] {
        let report = trace_tree(
            &[
                (&format!("plugins.{ext}"), NAME_ONLY_JS_PLUGINS),
                (&format!("views.{ext}"), NAME_ONLY_JS_VIEWS),
            ],
            options(&["source$@return"], &["execSync$@*"], &[]),
        )
        .unwrap();
        let step = argument_step(&report, "query");
        assert_eq!(step.binding, Some("graph"), "{ext}");
        assert_eq!(step.confidence, Some("medium"), "{ext}");
        assert_eq!(step.uncertain, Some("name-only"), "{ext}");
    }
}

/// `skip_uncertain` follows no edge cgg marks with a named cause, counts
/// what it left out, and leaves certain edges alone.
#[test]
fn skip_uncertain_drops_only_the_named_causes() {
    let run = |skip: &[&str]| {
        trace_tree(
            &NAME_ONLY_PY,
            TraceOptions {
                skip_uncertain: skip.iter().map(|s| s.to_string()).collect(),
                ..options(&["views\\.source$@return"], &["^os\\.system$@*"], &[])
            },
        )
        .unwrap()
    };
    let all = run(&[]);
    assert_eq!(finding_callables(&all), ["direct", "query"]);
    assert_eq!(all.stats.skipped_uncertain_edges, 0);
    for skip in [&["name-only"][..], &["candidates,name-only"], &["all"]] {
        let report = run(skip);
        assert_eq!(finding_callables(&report), ["direct"], "{skip:?}");
        assert!(report.stats.skipped_uncertain_edges >= 1, "{skip:?}");
    }
    let other = run(&["candidates"]);
    assert_eq!(finding_callables(&other), ["direct", "query"]);
    assert_eq!(other.stats.skipped_uncertain_edges, 0);
    let error = trace_tree(
        &NAME_ONLY_PY,
        TraceOptions {
            skip_uncertain: vec!["bogus".into()],
            ..options(&["x"], &["y"], &[])
        },
    )
    .unwrap_err();
    assert!(
        format!("{error:#}").contains("unknown uncertainty cause"),
        "{error:#}"
    );
    assert!(cgg_taint_trace::UNCERTAINTY_CAUSES.contains(&"name-only"));
}
