//! Which functions a run analyses: enough for every flow, and not the whole
//! connected component of the call graph around a source.

use std::fs;

use cgg_taint_trace::{GraphSource, TaintReport, TraceOptions, trace};
use tempfile::TempDir;

fn run(files: &[(&str, &str)], sources: &[&str], sinks: &[&str]) -> TaintReport {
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
    trace(&TraceOptions {
        root: dir.path().to_path_buf(),
        sources: sources.iter().map(|s| s.to_string()).collect(),
        sinks: sinks.iter().map(|s| s.to_string()).collect(),
        ..TraceOptions::new(GraphSource::Graph(Box::new(graph)))
    })
    .expect("trace")
    .report
}

const PRELUDE: &str = "\
import os

def source():
    return os.getenv('X')

def sink(value):
    os.system(value)

";

fn lines(body: &str) -> Vec<u32> {
    let text = format!("{PRELUDE}{body}");
    let report = run(&[("app.py", &text)], &["^os\\.getenv$"], &["^os\\.system$"]);
    assert!(report.stats.converged);
    report.findings.iter().map(|f| f.line).collect()
}

#[test]
fn a_handler_source_does_not_analyse_the_application_around_it() {
    let mut app = String::from(
        "import os\nimport http.server\n\n\
         class Handler(http.server.BaseHTTPRequestHandler):\n\
         \x20   def do_GET(self):\n\
         \x20       note(self.path)\n\
         \x20       os.system(self.path)\n\n\
         def note(text):\n\
         \x20   return len(text)\n\n\
         def serve():\n\
         \x20   http.server.HTTPServer(('', 0), Handler).serve_forever()\n\
         \x20   step_0(1)\n\n",
    );
    for i in 0..200 {
        app.push_str(&format!(
            "def step_{i}(x):\n    note(x)\n    os.system('a')\n    return step_{}(x)\n\n",
            (i + 1) % 200
        ));
    }
    let report = run(
        &[("app.py", &app)],
        &["receiver:http.server"],
        &["^os\\.system$"],
    );
    let found: Vec<u32> = report.findings.iter().map(|f| f.line).collect();
    assert_eq!(found, [7], "{report:#?}");
    // The handler and `note`; the caller of the server hands it nothing.
    assert!(
        report.stats.sliced_callables <= 3,
        "{} callables analysed",
        report.stats.sliced_callables
    );
}

#[test]
fn a_returned_source_is_followed_through_every_caller() {
    let mut body = String::from("def up_0():\n    return source()\n\n");
    for i in 1..8 {
        body.push_str(&format!("def up_{i}():\n    return up_{}()\n\n", i - 1));
    }
    body.push_str("def last():\n    sink(up_7())\n");
    assert_eq!(lines(&body), [34]);
}

#[test]
fn a_source_meets_a_callback_supplied_by_a_far_caller() {
    let body = "\
def fetch(callback):
    callback(source())

def middle(callback):
    fetch(callback)

def outer():
    middle(sink)

";
    assert_eq!(lines(body), [16]);
}

#[test]
fn a_source_is_followed_through_values_that_hold_it() {
    // A function returned uncalled, a method reached only by the class a
    // factory returns, an object keeping it, and a closure writing its
    // enclosing function's variable.
    let returned = "\
def pick():
    return source

def use():
    sink(pick()())
";
    assert_eq!(lines(returned), [13]);
    let factory = "\
class Reader:
    def pull(self):
        return source()

def make():
    return Reader()

def remake():
    return make()

def use():
    sink(remake().pull())
";
    assert_eq!(lines(factory), [20]);
    let kept = "\
class Conf:
    def __init__(self):
        self.key = source()

def make():
    return Conf()

def use():
    sink(make().key)
";
    assert_eq!(lines(kept), [17]);
    let closure = "\
def use():
    x = ''
    def fill():
        nonlocal x
        x = source()
    fill()
    sink(x)
";
    assert_eq!(lines(closure), [15]);
}

#[test]
fn a_source_is_followed_through_decorators_and_module_names() {
    let decorated = "\
def feeding(f):
    def wrapper():
        return f(source())
    return wrapper

@feeding
def run(x):
    return x

def use():
    sink(run())
";
    assert_eq!(lines(decorated), [19]);
    let module = "\
READ = lambda: source()

def use():
    sink(READ())
";
    assert_eq!(lines(module), [12]);
    let by_name = "\
class Reader:
    def pull(self):
        return source()

def use():
    sink(getattr(Reader(), 'pull')())
";
    assert_eq!(lines(by_name), [14]);
}

/// Global selectors see three segments after the root, in every language;
/// a deeper path ends in `.*` in place of the rest.
#[test]
fn global_paths_keep_three_segments_after_the_root() {
    let python = "\
import cfg
def sink(x): pass
def source(): return 'x'
def r1(): sink(cfg.a)
def r2(): sink(cfg.a.b)
def r3(): sink(cfg.a.b.c)
def r4(): sink(cfg.a.b.c.d)
def r5(): sink(cfg.a['b'].c['d'].e)
def w1(): cfg.a = source()
def w2(): cfg.a.b = source()
def w3(): cfg.a.b.c = source()
def w4(): cfg.a.b.c.d = source()
def w5(): cfg.a['b'].c['d'].e = source()
";
    let script = "\
import * as cfg from 'cfg';
function sink(x) {}
function source() { return 'x'; }
function r1() { sink(cfg.a); }
function r2() { sink(cfg.a.b); }
function r3() { sink(cfg.a.b.c); }
function r4() { sink(cfg.a.b.c.d); }
function r5() { sink(cfg.a['b'].c['d'].e); }
function w1() { cfg.a = source(); }
function w2() { cfg.a.b = source(); }
function w3() { cfg.a.b.c = source(); }
function w4() { cfg.a.b.c.d = source(); }
function w5() { cfg.a['b'].c['d'].e = source(); }
";
    // (selector, lines read, lines written)
    let cases: [(&str, &[u32], &[u32]); 6] = [
        // A path matches its own prefixes too.
        (r"global:^cfg\.a$", &[4, 5, 6, 7, 8], &[9, 10, 11, 12, 13]),
        (r"global:^cfg\.a\.b$", &[5, 6, 7], &[10, 11, 12]),
        (r"global:^cfg\.a\.b\.c$", &[6, 7], &[11, 12]),
        // Index strings are written with double quotes.
        (r#"global:^cfg\.a\["b"\]\.c$"#, &[8], &[13]),
        // The fourth segment is never spelled; `.*` stands for the rest.
        (r"global:^cfg\.a\.b\.c\.d$", &[], &[]),
        (r"global:^cfg\.a\.b\.c\.\*$", &[7], &[12]),
    ];
    for (name, body) in [("app.py", python), ("app.js", script), ("app.ts", script)] {
        for (selector, reads, writes) in cases {
            let found = |sources: &[&str], sinks: &[&str]| -> Vec<u32> {
                let report = run(&[(name, body)], sources, sinks);
                report.findings.iter().map(|f| f.line).collect()
            };
            assert_eq!(
                found(&[selector], &["sink$@#0"]),
                reads,
                "{name} {selector}"
            );
            assert_eq!(
                found(&["source$"], &[selector]),
                writes,
                "{name} {selector}"
            );
        }
    }
}

#[test]
fn a_bodiless_declaration_is_no_second_name_for_the_function_around_it() {
    let body = "\
export function outer(): void {
  interface Geo {
    locate(address: string): void;
  }
  exec(process.env.CMD);
}
export abstract class Shape {
  abstract area(): number;
}
";
    let report = run(&[("app.ts", body)], &[r"global:^process\.env"], &["^exec$"]);
    let callables: Vec<&str> = report
        .findings
        .iter()
        .map(|f| f.callable.as_str())
        .collect();
    assert_eq!(callables, ["outer"]);
    assert_eq!(report.stats.typescript_callables, 1, "{report:#?}");
    assert_eq!(report.stats.sliced_callables, 1);
}

#[test]
fn same_named_callbacks_of_two_files_are_two_findings() {
    let body = "\
const app = require('express')();
app.get('/', function (req, res) {
  res.send(req.query.x);
});
";
    let report = run(
        &[("a.js", body), ("b.js", body)],
        &[r"global:^req\.query"],
        &["^res\\.send$"],
    );
    let files: Vec<&str> = report
        .findings
        .iter()
        .map(|f| f.path.rsplit('/').next().unwrap())
        .collect();
    assert_eq!(files, ["a.js", "b.js"], "{report:#?}");
}
