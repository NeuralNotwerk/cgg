//! Value flows through callbacks, promises, objects and shared state, each
//! beside a value that must not flow.

use std::fs;

use cgg_taint_trace::{GraphSource, TaintFinding, TaintReport, TraceOptions};
use tempfile::TempDir;

fn trace(files: &[(&str, &str)], sanitizers: &[&str], references: bool) -> TaintReport {
    let dir = TempDir::new().unwrap();
    for (name, body) in files {
        let path = dir.path().join(name);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, body).unwrap();
    }
    let graph = cgg::analyze(&cgg::RunOptions {
        jobs: 1,
        reference_edges: references,
        ..cgg::RunOptions::new(vec![dir.path().to_path_buf()])
    })
    .expect("cgg analysis")
    .graph;
    let report = cgg_taint_trace::trace(&TraceOptions {
        root: dir.path().to_path_buf(),
        sources: vec!["(^|\\.)source$".into()],
        sinks: vec!["(^|\\.)sink$@#0".into()],
        sanitizers: sanitizers.iter().map(|s| s.to_string()).collect(),
        ..TraceOptions::new(GraphSource::Graph(Box::new(graph)))
    })
    .expect("taint analysis")
    .report;
    assert!(report.stats.converged, "{report:#?}");
    report
}

fn found(findings: &[TaintFinding]) -> Vec<String> {
    let mut out: Vec<String> = findings
        .iter()
        .map(|finding| {
            // A closure's code is its function's.
            let written_in = finding.callable.split(".<lambda>").next().unwrap();
            written_in.rsplit('.').next().unwrap().to_string()
        })
        .collect();
    out.sort();
    out.dedup();
    out
}

const JS_HEAD: &str = "function source() { return 'x'; }\n\
    function sink(value) {}\n\
    function clean(value) { return 'ok'; }\n\
    function run(value) { sink(value); }\n";

/// The functions of `body` a finding is reported in, the same in JavaScript
/// and TypeScript, with and without `--reference-edges`.
fn js(body: &str) -> Vec<String> {
    let source = format!("{JS_HEAD}{body}");
    let expected =
        found(&trace(&[("app.js", &source)], &["^clean$@return"], false).findings);
    for (name, references) in [("app.ts", false), ("app.js", true)] {
        let report = trace(&[(name, &source)], &["^clean$@return"], references);
        assert_eq!(found(&report.findings), expected, "{name} {references}");
    }
    expected
}

#[test]
fn array_callbacks_receive_the_elements() {
    let lines = js(r#"
function each() { [source()].forEach(v => run(v)); }
function named() { const xs = [source()]; xs.forEach(run); }
function mapped() { [source()].map(v => v + "!").forEach(v => run(v)); }
function folded() { run([source()].reduce((a, v) => a + v, "")); }
function filtered() { [source()].filter(v => v).forEach(v => run(v)); }
function objects() { [{ a: source(), b: "k" }].forEach(o => run(o.a)); }
function constant() { [source()].forEach(v => run("k")); }
function position() { [source()].forEach((v, i) => run(i)); }
function replaced() { [source()].map(v => clean(v)).forEach(v => run(v)); }
function unused() { run([source()].reduce((a, v) => a + 1, 0)); }
"#);
    assert_eq!(
        lines,
        ["each", "filtered", "folded", "mapped", "named", "objects"]
    );
}

#[test]
fn a_function_held_by_a_variable_is_called() {
    let lines = js(r#"
const top = run;
function local() { const f = run; f(source()); }
function outer() { top(source()); }
function hoisted() { later(source()); function later(v) { run(v); } }
function other() { const f = clean; f(source()); }
function shadowed() { let run; run = clean; run(source()); }
function parameter(run) { run(source()); }
"#);
    assert_eq!(lines, ["hoisted", "local", "outer"]);
}

#[test]
fn a_promise_yields_what_it_was_resolved_with() {
    let lines = js(r#"
async function awaited() { const v = await Promise.resolve(source()); run(v); }
function then() { Promise.resolve(source()).then(v => run(v)); }
function thenNamed() { Promise.resolve(source()).then(run); }
function built() { new Promise((resolve, reject) => resolve(source())).then(v => run(v)); }
async function builtAwaited() { run(await new Promise(resolve => { later(() => resolve(source())); })); }
async function get() { return source(); }
function async() { get().then(v => run(v)); }
function chained() { get().then(v => v + "!").then(v => run(v)); }
function pair() { Promise.all([source(), "k"]).then(([a, b]) => run(a)); }
function other() { Promise.all([source(), "k"]).then(([a, b]) => run(b)); }
function replaced() { get().then(v => clean(v)).then(v => run(v)); }
function dropped() { get().then(v => "k").then(v => run(v)); }
function rejected() { new Promise((resolve, reject) => reject(source())).then(v => run(v)); }
function handler() { get().then(() => {}, e => run(e)); }
"#);
    assert_eq!(
        lines,
        [
            "async",
            "awaited",
            "built",
            "builtAwaited",
            "chained",
            "pair",
            "then",
            "thenNamed"
        ]
    );
}

#[test]
fn an_object_literal_method_receives_its_argument() {
    let lines = js(r#"
const table = { go(v) { run(v); }, stop(v) { return 1; }, held: run };
function method() { table.go(source()); }
function held() { table.held(source()); }
function other() { table.stop(source()); }
"#);
    assert_eq!(lines, ["held", "method"]);
}

#[test]
fn a_node_style_callback_receives_each_argument_in_its_place() {
    let lines = js(r#"
function load(cb) { cb(null, source()); }
function arrow() { load((err, v) => run(v)); }
function expression() { load(function (err, v) { run(v); }); }
function err() { load((err, v) => run(err)); }
function cleaned() { load((err, v) => run(clean(v))); }
"#);
    assert_eq!(lines, ["arrow", "expression"]);
}

#[test]
fn a_field_set_in_the_constructor_is_read_in_a_method() {
    let lines = js(r#"
class Own {
    constructor() { this.x = source(); this.y = "k"; this.z = source(); this.z = "k"; }
    own() { run(this.x); }
    inClosure() { later(() => run(this.x)); }
    inFunction() { later(function () { run(this.x); }); }
    sibling() { run(this.y); }
    overwritten() { run(this.z); }
}
class Given {
    constructor(x, y) { this.x = x; this.y = y; }
    go() { run(this.x); }
}
class Derived extends Given { constructor(x) { super(x, "k"); } }
function given() { const g = new Given(source(), "k"); g.go(); }
function chained() { new Given(source(), "k").go(); }
function derived() { new Derived(source()).go(); }
function second() { new Given("k", source()).go(); }
function outOfTree() { run(new External(source())); }
"#);
    assert_eq!(
        lines,
        [
            "chained",
            "derived",
            "given",
            "inClosure",
            "outOfTree",
            "own"
        ]
    );
}

#[test]
fn a_typescript_parameter_property_is_a_field() {
    let source = format!(
        "{JS_HEAD}{}",
        r#"
class Given {
    constructor(private x: string, readonly y: string, z: string) {}
    x1() { run(this.x); }
    y1() { run(this.y); }
    z1() { run((this as any).z); }
}
function first() { new Given(source(), "k", "k").x1(); }
function second() { new Given("k", source(), "k").y1(); }
function plain() { new Given("k", "k", source()).z1(); }
function crossed() { new Given(source(), "k", "k").y1(); }
"#
    );
    let report = trace(&[("app.ts", &source)], &[], false);
    assert_eq!(found(&report.findings), ["first", "second"]);
}

const PY_HEAD: &str = "def source():\n    return 'x'\n\n\ndef sink(value):\n    pass\n\n\n\
    def clean(value):\n    return value\n\n\n";

fn py(files: &[(&str, &str)]) -> Vec<String> {
    let mut all = vec![("base.py", PY_HEAD)];
    all.extend_from_slice(files);
    found(&trace(&all, &["(^|\\.)clean$@return"], false).findings)
}

#[test]
fn a_module_global_carries_what_its_module_or_a_function_left_in_it() {
    let state = r#"
from base import source, sink, clean

TOKEN = source()
CLEANED = source()
CLEANED = clean(CLEANED)
CONFIG = {"a": source(), "b": "k"}
LATER = None
SAFE = None


def fill():
    global LATER, SAFE
    LATER = source()
    SAFE = source()
    SAFE = clean(SAFE)


def direct():
    sink(TOKEN)


def later():
    sink(LATER)


def item():
    sink(CONFIG["a"])


def other_item():
    sink(CONFIG["b"])


def cleaned():
    sink(CLEANED)


def safe():
    sink(SAFE)


def local():
    TOKEN = "k"
    sink(TOKEN)


def parameter(TOKEN="k"):
    sink(TOKEN)
"#;
    let user = r#"
from base import sink
from state import TOKEN, CLEANED


def imported():
    sink(TOKEN)


def imported_clean():
    sink(CLEANED)
"#;
    assert_eq!(
        py(&[("state.py", state), ("user.py", user)]),
        ["direct", "imported", "item", "later"]
    );
}

#[test]
fn a_javascript_module_constant_is_read_in_a_function() {
    let lines = js(r#"
const TOKEN = source();
const { a, b } = { a: source(), b: "k" };
const SAFE = clean(source());
function direct() { run(TOKEN); }
function field() { run(a); }
function sibling() { run(b); }
function safe() { run(SAFE); }
function local() { const TOKEN = "k"; run(TOKEN); }
function declared() { let TOKEN; run(TOKEN); }
"#);
    assert_eq!(lines, ["direct", "field"]);
}

#[test]
fn a_field_set_in_another_method_is_read() {
    let app = r#"
from base import source, sink, clean


class Job:
    def __init__(self):
        self.a = None
        self.b = "k"

    def load(self):
        self.a = source()
        self.c = source()
        self.c = clean(self.c)

    def use(self):
        sink(self.a)

    def sibling(self):
        sink(self.b)

    def cleaned(self):
        sink(self.c)

    def reset(self):
        self.a = "k"
        sink(self.a)


class Other:
    def namesake(self):
        sink(self.a)
"#;
    // Another file's class of the same name shares nothing.
    let same_name = app
        .replace("self.a = source()", "self.a = None")
        .replace("def use", "def elsewhere");
    let dir = [("app.py", app), ("more.py", same_name.as_str())];
    assert_eq!(py(&dir), ["use"]);
}

#[test]
fn a_handler_registered_in_another_modules_mapping_is_called() {
    let table = "HANDLERS = {}\nSILENT = {}\n";
    let handlers = r#"
from base import sink
from pkg.table import HANDLERS, SILENT


def deliver(value):
    sink(value)


def quiet(value):
    return 1


HANDLERS["go"] = deliver
HANDLERS["no"] = quiet
SILENT["go"] = quiet
"#;
    let dispatch = r#"
import pkg.table
from pkg import table
from pkg.table import HANDLERS, SILENT
from base import source


def imported():
    HANDLERS["go"](source())


def through_module():
    table.HANDLERS["go"](source())


def through_package():
    pkg.table.HANDLERS["go"](source())


def looked_up(name):
    handler = HANDLERS.get(name)
    handler(source())


def any_key(name):
    HANDLERS[name](source())


def other_key():
    HANDLERS["no"](source())


def other_table():
    SILENT["go"](source())


def own_table(HANDLERS):
    HANDLERS["go"](source())
"#;
    // A second `table` module, of another package, holds nothing.
    let files = [
        ("pkg/__init__.py", ""),
        ("pkg/table.py", table),
        ("aside/table.py", table),
        ("handlers.py", handlers),
        ("dispatch.py", dispatch),
    ];
    assert_eq!(
        py(&files),
        [
            "any_key",
            "imported",
            "looked_up",
            "through_module",
            "through_package"
        ]
    );
}

#[test]
fn a_lambda_run_elsewhere_keeps_the_edges_of_the_function_it_is_written_in() {
    // `self.deliver` is resolved by an edge of `go`, not of `apply`.
    let app = r#"
from base import source, sink


def apply(callback):
    callback(source())


class Worker:
    def deliver(self, value):
        sink(value)

    def quiet(self, value):
        return value

    def go(self):
        apply(lambda value: self.deliver(value))

    def no(self):
        apply(lambda value: self.quiet(value))
"#;
    assert_eq!(py(&[("app.py", app)]), ["go"]);
}

#[test]
fn an_object_made_of_a_tainted_value_is_not_state() {
    // `create_engine(url)` holds the address; what the engine later returns
    // is not it. A value in another form is still the value.
    let app = r#"
import json
from db import create_engine, session_maker
from base import source, sink


class Holder:
    def __init__(self, url):
        self.url = url


class App:
    def init(self):
        self.url = source()
        self.engine = create_engine(source())
        factory = session_maker(source())
        self.session = factory()
        self.port = self.engine.stream.readline().strip()
        self.opened = self.open(source())
        self.kept = self.keep(source())
        self.rows = create_engine(source()).rows
        self.held = Holder(source())

    def open(self, url):
        return create_engine(url)

    def keep(self, url):
        return url

    def opened_use(self):
        sink(self.opened.query("k"))

    def held_use(self):
        sink(self.held.url)

    def rows_use(self):
        sink(self.rows)

    def kept_use(self):
        sink(self.kept)
        self.body = json.loads(source())

    def url_use(self):
        sink(self.url)

    def body_use(self):
        sink(self.body)

    def engine_use(self):
        sink(self.engine.query("k"))

    def session_use(self):
        sink(self.session)

    def port_use(self):
        sink(self.port)

    def handed_on(self):
        sink(describe(self))
"#;
    assert_eq!(py(&[("app.py", app)]), ["body_use", "kept_use", "url_use"]);
    let lines = js(r#"
const client = open(source());
const text = JSON.parse(source());
function made() { run(client.query("k")); }
function parsed() { run(text); }
class App {
    init() { this.url = source(); this.db = new Client(source()); }
    url() { run(this.url); }
    db() { run(this.db.query("k")); }
    whole() { run(describe(this)); }
}
"#);
    assert_eq!(lines, ["parsed", "url"]);
}

#[test]
fn an_object_stored_whole_keeps_its_fields_apart() {
    let lines = js(r#"
class Holder {
    constructor(props) { this.props = props; }
    get value() { return this.props.value; }
    get other() { return this.props.other; }
    read() { return this.props.value; }
    kind() { return "k"; }
}
function method() { const h = new Holder({ value: source(), other: "k" }); run(h.read()); }
function otherMethod() { const h = new Holder({ value: source(), other: "k" }); run(h.kind()); }
function field() { run(new Holder({ value: source(), other: "k" }).props.value); }
function getter() { const h = new Holder({ value: source(), other: "k" }); run(h.value); }
function siblingField() { const h = new Holder({ value: source(), other: "k" }); run(h.props.other); }
function siblingGetter() { const h = new Holder({ value: source(), other: "k" }); run(h.other); }
"#);
    assert_eq!(lines, ["field", "getter", "method"]);
}

#[test]
fn an_objects_unknown_method_does_not_return_its_other_fields() {
    let report = trace(
        &[(
            "app.js",
            &format!(
                "{JS_HEAD}class Reply {{\n\
                 kept() {{ this.body = source(); run(this.body); }}\n\
                 direct() {{ this.body = source(); run(this.header('t')); }}\n\
                 renamed() {{ const self = this; self.body = source(); run(self.header('t')); }}\n\
                 given() {{ run(this.render(source())); }}\n}}\n"
            ),
        )],
        &[],
        false,
    );
    assert_eq!(found(&report.findings), ["given", "kept"]);
}

#[test]
fn a_value_put_deep_in_a_container_stays_at_its_path() {
    let lines = js(r#"
class Service { pick(name) { return this.functions[name]; } }
class Compiler {
    one(name) { const f = this.app.service.pick(name); run(f.package.artifact); }
    each() { return this.names.map(name => this.one(name)); }
    listed() { return this.app.service.list().map(name => this.one(name)); }
    same() { run(this.app.service.provider.template); }
}
function byMethod() { const c = new Compiler(); c.app.service.provider.template = source(); c.one("x"); }
function inCallback() { const c = new Compiler(); c.app.service.provider.template = source(); c.each(); }
function throughUnknown() { const c = new Compiler(); c.app.service.provider.template = source(); c.listed(); }
function read() { const c = new Compiler(); c.app.service.provider.template = source(); c.same(); }
"#);
    assert_eq!(lines, ["read"]);
}

#[test]
fn a_method_matched_by_name_leaves_no_state_on_its_receiver() {
    let lines = js(r#"
class Loader { load() { this.value = source(); } }
function known() { const l = new Loader(); l.load(); run(l.value); }
function unknown(other) { other.load(); run(other.value); }
"#);
    assert_eq!(lines, ["known"]);
}

#[test]
fn an_interface_method_keeps_the_unknown_call_policy() {
    let lines = found(
        &trace(
            &[(
                "app.ts",
                r#"
function source(): string { return "x"; }
function sink(value: any) {}
interface Repo { find(token: string): Promise<string>; }
class Auth {
    constructor(private repo: Repo) {}
    async load(dto: any) { const mail = await this.repo.find(dto.token); return { mail, ok: true }; }
    fixed(dto: any) { return "k"; }
}
class Api {
    constructor(private auth: Auth) {}
    async through() { const r = await this.auth.load({ token: source() }); sink(r.mail); }
    async sibling() { const r = await this.auth.load({ token: source() }); sink(r.ok); }
    dropped() { sink(this.auth.fixed({ token: source() })); }
}
"#,
            )],
            &[],
            false,
        )
        .findings,
    );
    assert_eq!(lines, ["through"]);
}

#[test]
fn a_try_statement_is_executed() {
    let lines = js(r#"
function body() { try { run(source()); } catch (e) {} }
function after() { let v; try { v = source(); } catch (e) { v = "k"; } run(v); }
function thrown() { try { throw new Error(source()); } catch (e) { run(e.message); } }
function pattern() { try { throw { a: source(), b: 1 }; } catch ({ a, b }) { run(a); } }
function sibling() { try { throw { a: source(), b: 1 }; } catch ({ a, b }) { run(b); } }
function unbound() { try { g(); } catch { run(source()); } }
function last() { let v; try { g(); } finally { v = source(); } run(v); }
function replaced() { let v; try { v = source(); } finally { v = "k"; } run(v); }
function passing() { try { try { throw source(); } finally { g(); } } catch (e) { run(e); } }
function fresh() { try { try { throw source(); } catch (e) { throw new Error("k"); } } catch (e) { run(e); } }
function returned() { try { return source(); } finally { g(); } }
function uses() { run(returned()); }
function overruled() { try { return source(); } finally { return "k"; } }
function safe() { run(overruled()); }
"#);
    assert_eq!(
        lines,
        [
            "after", "body", "last", "passing", "pattern", "thrown", "unbound", "uses"
        ]
    );
}

#[test]
fn a_switch_runs_its_cases_in_order() {
    let lines = js(r#"
function inside(k) { switch (k) { case 1: run(source()); } }
function after(k) { let v; switch (k) { case 1: v = source(); break; default: v = "k"; } run(v); }
function through(k) { let v; switch (k) { case 1: v = source(); case 2: run(v); } }
function apart(k) { let v; switch (k) { case 1: v = source(); break; case 2: run(v); } }
function covered(k) { let v = source(); switch (k) { case 1: v = "a"; break; default: v = "b"; } run(v); }
function uncovered(k) { let v = source(); switch (k) { case 1: v = "a"; break; case 2: v = "b"; } run(v); }
function default_first(k) { let v; switch (k) { default: v = source(); case 1: run(v); } }
function next(ks) { for (const k of ks) { switch (k) { case 1: continue; default: run(source()); } } }
function looped(ks) { let v = source(); for (;;) { switch (ks) { case 1: v = "a"; break; default: v = "b"; } run(v); } }
function gives(k) { switch (k) { case 1: { return source(); } default: return "k"; } }
function uses() { run(gives(1)); }
function subject(k) { switch (source()) { case "a": run(k); } }
"#);
    assert_eq!(
        lines,
        [
            "after",
            "default_first",
            "inside",
            "next",
            "through",
            "uncovered",
            "uses"
        ]
    );
}

#[test]
fn an_awaited_answer_does_not_hold_the_options_it_was_asked_with() {
    let lines = js(r#"
async function options(api) { const r = await api.get({ timeout: source() }); run(r.id); }
async function wrapped(api) { const r = await ask(api, { body: source() }); run(r.id); }
async function ask(api, req) { return await api.get({ data: req.body }); }
async function direct(api) { run(await api.decode(source())); }
async function listed(api) { run(await api.join([source()])); }
async function resolved() { run((await Promise.resolve({ a: source() })).a); }
function not_awaited(api) { run(api.format({ a: source() })); }
"#);
    assert_eq!(lines, ["direct", "listed", "not_awaited", "resolved"]);
}

#[test]
fn clean_fields_do_not_widen_a_large_object() {
    let clean: String = (0..60).map(|n| format!("f{n}: 1, ")).collect();
    let lines = js(&format!(
        "function make() {{ return {{ {clean} secret: source() }}; }}\n\
         function other() {{ run(make().f7); }}\n\
         function secret() {{ run(make().secret); }}\n"
    ));
    assert_eq!(lines, ["secret"]);
}

#[test]
fn a_python_match_with_a_catch_all_has_no_other_way_through() {
    let body = r#"
def source(): return "x"
def sink(value): pass
def wildcard(k):
    v = source()
    match k:
        case 1: v = "a"
        case _: v = "b"
    sink(v)
def named(k):
    v = source()
    match k:
        case 1: v = "a"
        case other: v = "b"
    sink(v)
def guarded(k):
    v = source()
    match k:
        case 1: v = "a"
        case other if other: v = "b"
    sink(v)
def partial(k):
    v = source()
    match k:
        case 1: v = "a"
        case None: v = "b"
    sink(v)
def leaves(k):
    v = source()
    match k:
        case 1: v = "a"
        case _: return
    sink(v)
"#;
    let report = trace(&[("app.py", body)], &[], false);
    assert_eq!(found(&report.findings), ["guarded", "partial"]);
}
