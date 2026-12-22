//! User `[[framework]]` rules (`cgg-deadcode.toml`): the generic
//! registrar guards they get, and the `registrar_args` filter.
//!
//! A user rule with a generic verb (`registrars = ["on"]`) used to take
//! every `.on(…)` of the tree: an HTTP response's `on("data")`, a child
//! process's `on("exit")`, a test's socket client. Built-in rules opt into
//! guards against those by id; a user rule gets the generic ones, and can
//! name the registrations it means with `registrar_args`.

use std::fs;
use std::path::Path;

use assert_cmd::prelude::*;
use std::process::Command;
use tempfile::TempDir;

fn write(dir: &Path, rel: &str, body: &str) {
    let p = dir.join(rel);
    if let Some(parent) = p.parent() {
        fs::create_dir_all(parent).unwrap();
    }
    fs::write(p, body).unwrap();
}

/// Run cgg over `dir/src` with the rule file `dir/rules.toml`, and return
/// the mermaid graph.
fn run(dir: &Path) -> String {
    let out = dir.join("g.mmd");
    let rules = dir.join("rules.toml");
    let assert = Command::cargo_bin("cgg")
        .expect("cgg binary")
        .args(["-o"])
        .arg(&out)
        .arg("--roots")
        .arg(&rules)
        .arg(dir.join("src"))
        .assert()
        .success();
    let _ = assert;
    fs::read_to_string(&out).unwrap()
}

fn rule(language: &str, detect: &str, registrar: &str, args: Option<&str>) -> String {
    let mut r = format!(
        "[[framework]]\nid = \"acmebus\"\nlanguage = \"{language}\"\nkind = \"queue\"\n\
         detect = [\"{detect}\"]\nregistrars = [\"{registrar}\"]\n"
    );
    if let Some(a) = args {
        r.push_str(&format!("registrar_args = {a}\n"));
    }
    r
}

/// The `queue::acmebus::…` entry routes of a graph, sorted.
fn entries(g: &str) -> Vec<String> {
    let mut v: Vec<String> = g
        .match_indices("queue::acmebus::")
        .map(|(i, m)| {
            let rest = &g[i + m.len()..];
            rest[..rest.find(' ').unwrap_or(rest.len())].to_string()
        })
        .collect();
    v.sort();
    v.dedup();
    v
}

/// The callables a `queue::acmebus` entry node has an `entry` edge to,
/// sorted.
fn entered(g: &str) -> Vec<String> {
    let label = |id: &str| -> Option<String> {
        let head = format!("  {id}[\"");
        g.lines()
            .find_map(|l| l.strip_prefix(&head))
            .map(|rest| rest.trim_end_matches("\"]").to_string())
    };
    let mut v: Vec<String> = g
        .lines()
        .filter_map(|l| l.trim().split_once(" -->|entry| "))
        .filter(|(src, _)| label(src).is_some_and(|n| n.contains("queue::acmebus::")))
        .filter_map(|(_, dst)| label(dst.trim()))
        .collect();
    v.sort();
    v.dedup();
    v
}

/// One fixture per language whose plugin records registrar sites through
/// a receiver: `on("message")` and `on("error")` registered on the
/// library's object.
fn fixtures() -> Vec<(
    &'static str,
    &'static str,
    &'static str,
    &'static str,
    &'static str,
)> {
    vec![
        (
            "javascript",
            "acmebus",
            "on",
            "app.js",
            "import { Bus } from 'acmebus';\nconst bus = new Bus();\n\
             bus.on('message', onMessage);\nbus.on('error', onError);\n\
             function onMessage(m) { return m; }\nfunction onError(e) { return e; }\n",
        ),
        (
            "typescript",
            "acmebus",
            "on",
            "app.ts",
            "import { Bus } from 'acmebus';\nconst bus = new Bus();\n\
             bus.on('message', onMessage);\nbus.on('error', onError);\n\
             function onMessage(m: string) { return m; }\n\
             function onError(e: Error) { return e; }\n",
        ),
        (
            "python",
            "acmebus",
            "on",
            "app.py",
            "from acmebus import Bus\n\nbus = Bus()\n\n\ndef on_message(m):\n    return m\n\n\n\
             def on_error(e):\n    return e\n\n\nbus.on(\"message\", on_message)\n\
             bus.on(\"error\", on_error)\n",
        ),
        (
            "go",
            "example.com/acmebus",
            "On",
            "main.go",
            "package main\n\nimport \"example.com/acmebus\"\n\nfunc main() {\n\
             \tbus := acmebus.New()\n\tbus.On(\"message\", onMessage)\n\
             \tbus.On(\"error\", onError)\n}\n\nfunc onMessage(m string) {}\n\
             func onError(e string) {}\n",
        ),
        (
            "kotlin",
            "org.acme.bus",
            // A Kotlin trailing lambda is minted only through a receiver
            // the rule writes.
            "bus.on",
            "App.kt",
            "package com.ex\nimport org.acme.bus.Bus\nclass App {\n\
             \x20 fun setup(bus: Bus) {\n\
             \x20   bus.on(\"message\") { m -> onMessage(m) }\n\
             \x20   bus.on(\"error\") { e -> onError(e) }\n  }\n\
             \x20 fun onMessage(m: String) { }\n  fun onError(e: String) { }\n}\n",
        ),
        (
            "ruby",
            "acmebus",
            "on",
            "app.rb",
            "require 'acmebus'\nclass App\n  def setup(bus)\n\
             \x20   bus.on(\"message\") { |m| on_message(m) }\n\
             \x20   bus.on(\"error\") { |e| on_error(e) }\n  end\n\
             \x20 def on_message(m); end\n  def on_error(e); end\nend\n",
        ),
        (
            "php",
            "Acme\\\\Bus",
            "on",
            "App.php",
            "<?php\nnamespace App;\nuse Acme\\Bus\\Bus;\nclass Listener {\n\
             \x20 public function setup(Bus $bus) {\n\
             \x20   $bus->on('message', function ($m) { $this->onMessage($m); });\n\
             \x20   $bus->on('error', function ($e) { $this->onError($e); });\n  }\n\
             \x20 public function onMessage($m) { }\n  public function onError($e) { }\n}\n",
        ),
        (
            "csharp",
            "Acme.Bus",
            "On",
            "App.cs",
            "using Acme.Bus;\nnamespace Ex {\n  public class App {\n\
             \x20   public void Setup(Bus bus) {\n\
             \x20     bus.On(\"message\", OnMessage);\n      bus.On(\"error\", OnError);\n    }\n\
             \x20   void OnMessage(string m) { }\n    void OnError(string e) { }\n  }\n}\n",
        ),
    ]
}

#[test]
fn registrar_args_keep_only_the_named_registrations_in_every_language() {
    for (lang, detect, verb, file, body) in fixtures() {
        let tmp = TempDir::new().unwrap();
        write(tmp.path(), &format!("src/{file}"), body);
        write(tmp.path(), "rules.toml", &rule(lang, detect, verb, None));
        let all = entries(&run(tmp.path()));
        assert_eq!(
            all.len(),
            2,
            "{lang}: both registrations without a filter: {all:?}"
        );
        assert!(all.iter().any(|e| e.contains("message")), "{lang}: {all:?}");
        assert!(all.iter().any(|e| e.contains("error")), "{lang}: {all:?}");

        write(
            tmp.path(),
            "rules.toml",
            &rule(lang, detect, verb, Some("[\"message\"]")),
        );
        let kept = entries(&run(tmp.path()));
        assert_eq!(
            kept.len(),
            1,
            "{lang}: only `message` with the filter: {kept:?}"
        );
        assert!(kept[0].contains("message"), "{lang}: {kept:?}");
    }
}

#[test]
fn registrar_args_take_patterns_and_need_a_string_argument() {
    let tmp = TempDir::new().unwrap();
    write(
        tmp.path(),
        "src/app.js",
        "import { Kafka } from 'acmebus';\nconst producer = new Kafka().producer();\n\
         const EVENT = 'producer.connect';\n\
         producer.on('producer.disconnect', a);\nproducer.on('consumer.crash', b);\n\
         producer.on('request.timeout', c);\nproducer.on(EVENT, d);\n\
         function a() {}\nfunction b() {}\nfunction c() {}\nfunction d() {}\n",
    );
    write(
        tmp.path(),
        "rules.toml",
        &rule(
            "javascript",
            "acmebus",
            "on",
            Some("[\"producer.*\", \"*.timeout\"]"),
        ),
    );
    let got = entries(&run(tmp.path()));
    assert_eq!(got.len(), 2, "{got:?}");
    assert!(
        got.iter().any(|e| e.contains("producer.disconnect")),
        "{got:?}"
    );
    assert!(got.iter().any(|e| e.contains("request.timeout")), "{got:?}");
    // `on(EVENT, d)` carries no string: with a filter set it never matches.
    let g = run(tmp.path());
    assert!(!g.contains("consumer.crash"), "{g}");
}

/// Events only Node's core servers, streams and child processes emit are
/// not a user network or queue rule's, unless `registrar_args` names one.
#[test]
fn node_core_events_are_not_a_user_rules_unless_named() {
    let tmp = TempDir::new().unwrap();
    write(
        tmp.path(),
        "src/app.js",
        "import { Bus } from 'acmebus';\nimport { spawn } from 'child_process';\n\
         import https from 'https';\nconst bus = new Bus();\n\
         bus.on('message', onMessage);\n\
         const child = spawn('ls');\nchild.stdout.on('data', onChunk);\nchild.on('exit', onExit);\n\
         https.get('https://example.com', (res) => { res.on('end', onEnd); });\n\
         function onMessage(m) {}\nfunction onChunk(c) {}\nfunction onExit(c) {}\nfunction onEnd() {}\n",
    );
    write(
        tmp.path(),
        "rules.toml",
        &rule("javascript", "acmebus", "on", None),
    );
    let got = entries(&run(tmp.path()));
    assert_eq!(got, ["on('message')"], "{got:?}");

    // Named in `registrar_args`, the event is the rule's again.
    write(
        tmp.path(),
        "rules.toml",
        &rule(
            "javascript",
            "acmebus",
            "on",
            Some("[\"message\", \"data\"]"),
        ),
    );
    let got = entries(&run(tmp.path()));
    assert_eq!(got, ["on('data')", "on('message')"], "{got:?}");
}

/// A registration through a receiver typed from Node's core server
/// modules (`server: http.Server`) is the server's, unless the rule's
/// `detect` names that module.
#[test]
fn a_node_core_server_receiver_is_not_a_user_rules() {
    let tmp = TempDir::new().unwrap();
    write(
        tmp.path(),
        "src/app.ts",
        "import * as http from 'http';\nimport { Bus } from 'acmebus';\n\
         export function wire(server: http.Server, bus: Bus) {\n\
         \x20 server.on('connection', onSocket);\n  bus.on('connection', onPeer);\n}\n\
         function onSocket(s: unknown) {}\nfunction onPeer(p: unknown) {}\n",
    );
    write(
        tmp.path(),
        "rules.toml",
        &rule("typescript", "acmebus", "on", None),
    );
    let got = entered(&run(tmp.path()));
    assert_eq!(got, ["onPeer"], "{got:?}");
}

/// In a test file a user rule's registration counts only where the file
/// carries the rule's evidence: a test's socket client is not the queue.
#[test]
fn a_test_file_without_the_rules_import_registers_nothing() {
    let tmp = TempDir::new().unwrap();
    write(
        tmp.path(),
        "src/app.js",
        "import { Bus } from 'acmebus';\nconst bus = new Bus();\n\
         bus.on('message', onMessage);\nfunction onMessage(m) {}\n",
    );
    write(
        tmp.path(),
        "src/test/client.test.js",
        "import { io } from 'socket.io-client';\nconst socket = io('/');\n\
         socket.on('session', onSession);\nfunction onSession(s) {}\n",
    );
    write(
        tmp.path(),
        "src/test/bus.test.js",
        "import { Bus } from 'acmebus';\nconst bus = new Bus();\n\
         bus.on('ping', onPing);\nfunction onPing(s) {}\n",
    );
    write(
        tmp.path(),
        "rules.toml",
        &rule("javascript", "acmebus", "on", None),
    );
    let got = entries(&run(tmp.path()));
    assert_eq!(got, ["on('message')", "on('ping')"], "{got:?}");
}

/// Guards every rule already had hold for a user rule too: a receiver
/// bound to another library's import (`atexit.register`), and Node's
/// `process` object.
#[test]
fn foreign_imports_and_host_receivers_are_not_a_user_rules() {
    let tmp = TempDir::new().unwrap();
    write(
        tmp.path(),
        "src/app.py",
        "import atexit\nfrom acmebus import Bus\n\nbus = Bus()\n\n\n\
         def on_job(j):\n    return j\n\n\ndef on_exit():\n    return 0\n\n\n\
         bus.register(\"jobs\", on_job)\natexit.register(on_exit)\n",
    );
    write(
        tmp.path(),
        "src/app.js",
        "import { Bus } from 'acmebus';\nconst bus = new Bus();\n\
         bus.on('message', onMessage);\nprocess.on('message', onIpc);\n\
         function onMessage(m) {}\nfunction onIpc(m) {}\n",
    );
    write(
        tmp.path(),
        "rules.toml",
        &format!(
            "{}\n{}",
            rule("python", "acmebus", "register", None),
            rule("javascript", "acmebus", "on", None)
        ),
    );
    let g = run(tmp.path());
    let got = entries(&g);
    assert_eq!(got, ["on('message')", "register('jobs')"], "{got:?}\n{g}");
}

#[test]
fn an_unknown_rule_field_is_still_an_error() {
    let tmp = TempDir::new().unwrap();
    write(tmp.path(), "src/app.js", "function f() {}\n");
    write(
        tmp.path(),
        "rules.toml",
        "[[framework]]\nid = \"x\"\nlanguage = \"javascript\"\nregistrar_arg = [\"a\"]\n",
    );
    Command::cargo_bin("cgg")
        .unwrap()
        .arg("--roots")
        .arg(tmp.path().join("rules.toml"))
        .arg(tmp.path().join("src"))
        .assert()
        .failure();
}

/// Java: a lambda handed to a user rule's registrar is minted and entered;
/// one handed to another call, or under a rule of another language, stays
/// part of its method.
#[test]
fn a_java_lambda_is_a_user_registrars_handler() {
    let body = "package com.ex;\nimport org.acme.bus.Bus;\nclass App {\n  Bus bus;\n\
                \x20 void setup() {\n    bus.on(\"message\", m -> onMessage(m));\n\
                \x20   bus.on(\"error\", (e) -> { onError(e); });\n\
                \x20   bus.off(\"gone\", x -> other(x));\n  }\n\
                \x20 void onMessage(Object m) { }\n  void onError(Object e) { }\n\
                \x20 void other(Object x) { }\n}\n";
    let tmp = TempDir::new().unwrap();
    write(tmp.path(), "src/App.java", body);
    for registrar in ["on", "bus.on"] {
        write(
            tmp.path(),
            "rules.toml",
            &rule("java", "org.acme.bus", registrar, None),
        );
        let g = run(tmp.path());
        assert_eq!(entries(&g).len(), 2, "{g}");
        let entered = entered(&g);
        assert!(
            entered.iter().all(|e| e.contains("handler_at_")) && entered.len() == 2,
            "{entered:?}"
        );
        assert!(!g.contains("handler_at_8"), "{g}");
    }
    for (language, registrar) in [("kotlin", "on"), ("java", "queue.on")] {
        write(
            tmp.path(),
            "rules.toml",
            &rule(language, "org.acme.bus", registrar, None),
        );
        assert!(!run(tmp.path()).contains("handler_at_"), "{language}");
    }
}
