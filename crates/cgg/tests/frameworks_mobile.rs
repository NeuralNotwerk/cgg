//! Swift and Dart framework rows: each asserts the callables the framework
//! calls, and the look-alikes beside them that it does not.

use std::collections::BTreeSet;
use std::fs;
use std::process::Command;

use assert_cmd::prelude::*;
use tempfile::TempDir;

/// What a run over one tree says.
struct Seen {
    /// `<entry node name> -> <target>`, less `<framework-entry>::`.
    entries: Vec<String>,
    /// Qualified names the dead-code report lists.
    dead: BTreeSet<String>,
}

impl Seen {
    fn enters(&self, needle: &str) -> bool {
        self.entries.iter().any(|e| e.contains(needle))
    }
}

fn run(files: &[(&str, &str)]) -> Seen {
    let d = TempDir::new().unwrap();
    let tree = d.path().join("tree");
    for (rel, body) in files {
        let p = tree.join(rel);
        fs::create_dir_all(p.parent().unwrap()).unwrap();
        fs::write(p, body).unwrap();
    }
    let json = |args: &[&str]| -> serde_json::Value {
        let out = Command::cargo_bin("cgg")
            .unwrap()
            .args(args)
            .arg(&tree)
            .assert()
            .success();
        serde_json::from_slice(&out.get_output().stdout).unwrap()
    };
    let g = json(&["-t", "json"]);
    let qn = |id: &serde_json::Value| {
        g["callables"][id.as_str().unwrap()]["qualified_name"]
            .as_str()
            .unwrap()
            .to_string()
    };
    let mut entries: Vec<String> = g["edges"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|e| e["via"]["kind"] == "framework_entry")
        .map(|e| {
            let from = qn(&e["src"]);
            let from = from.strip_prefix("<framework-entry>::").unwrap_or(&from);
            format!("{from} -> {}", qn(&e["dst"]))
        })
        .collect();
    entries.sort();
    let report = json(&[
        "--dead-code",
        "--no-graph",
        "--dead-code-format",
        "json",
        "--dead-code-confidence",
        "low",
    ]);
    let dead = report["findings"]
        .as_array()
        .unwrap()
        .iter()
        .map(|f| f["qualified_name"].as_str().unwrap().to_string())
        .collect();
    Seen { entries, dead }
}

#[test]
fn swift_testing_enters_tests_and_their_suites_init() {
    let s = run(&[(
        "Tests/AppTests/MathTests.swift",
        r#"import Testing

@Test("adds") func adds() { check() }
func check() {}

struct MathTests {
    init() { prepare() }
    func prepare() {}
    @Test(arguments: [1, 2]) func doubles(n: Int) {}
    func helper() {}
    struct Fixture {
        init() {}
    }
}

struct Plain {
    init(n: Int) {}
}
"#,
    )]);
    for t in ["adds", "MathTests.doubles", "MathTests.init"] {
        assert!(
            s.enters(&format!("test::swift-testing -> {t}")),
            "{t} {:?}",
            s.entries
        );
    }
    assert_eq!(s.entries.len(), 3, "{:?}", s.entries);
}

#[test]
fn a_test_attribute_without_swift_testing_is_no_entry() {
    let s = run(&[(
        "Sources/App/Marks.swift",
        "import Foundation\n\nstruct Marks {\n    @Test func a() {}\n}\n",
    )]);
    assert!(s.entries.is_empty(), "{:?}", s.entries);
}

#[test]
fn interface_builder_actions_are_entries() {
    let s = run(&[(
        "App/EditorController.swift",
        r#"import UIKit

class EditorController: UIViewController {
    @IBAction func saveTapped(_ sender: Any) { save() }
    @IBSegueAction func makeDetail(_ coder: NSCoder) -> UIViewController? { return nil }
    @IBOutlet weak var label: UILabel!
    func save() {}
    func cancelTapped(_ sender: Any) {}
}
"#,
    )]);
    assert!(s.enters("EditorController.saveTapped"), "{:?}", s.entries);
    assert!(s.enters("EditorController.makeDetail"), "{:?}", s.entries);
    assert!(!s.enters("cancelTapped"), "{:?}", s.entries);
    assert!(
        s.dead.contains("EditorController.cancelTapped"),
        "{:?}",
        s.dead
    );
    assert!(!s.dead.contains("EditorController.save"), "{:?}", s.dead);
}

#[test]
fn a_main_type_enters_its_own_main_only() {
    let s = run(&[(
        "Sources/tool/Tool.swift",
        r#"@main
struct Tool {
    static func main() async { start() }
    static func start() {}
    static func stop() {}
    struct Sub {
        static func main() {}
    }
}

struct Other {
    static func main() {}
}
"#,
    )]);
    assert_eq!(s.entries.len(), 1, "{:?}", s.entries);
    assert!(
        s.enters("cli::swift-main") && s.enters("-> Tool.main"),
        "{:?}",
        s.entries
    );
    assert!(s.dead.contains("Tool.stop"), "{:?}", s.dead);
}

#[test]
fn a_cdecl_function_is_an_ffi_export() {
    let s = run(&[(
        "Sources/Lib/Export.swift",
        "@_cdecl(\"lib_open\")\npublic func open() {}\n\n@inlinable\npublic func shut() {}\n",
    )]);
    assert_eq!(s.entries.len(), 1, "{:?}", s.entries);
    assert!(
        s.enters("ffi::swift-ffi-export") && s.enters("-> open"),
        "{:?}",
        s.entries
    );
}

#[test]
fn aws_lambda_swift_2_takes_a_closure_a_function_or_a_conformer() {
    let s = run(&[
        (
            "Sources/A/main.swift",
            r#"import AWSLambdaRuntime

let runtime = LambdaRuntime { (event: String, context: LambdaContext) in
    greet(event)
}
func greet(_ s: String) {}
"#,
        ),
        (
            "Sources/B/main.swift",
            r#"import AWSLambdaRuntime

func respond(event: String, context: LambdaContext) async throws -> String { return event }
func unrelated(event: String) {}
let runtime = LambdaRuntime(body: respond)
"#,
        ),
        (
            "Sources/C/Handler.swift",
            r#"import AWSLambdaRuntime

struct Ship: LambdaHandler {
    func handle(_ event: String, context: LambdaContext) async throws {}
    func validate() {}
}

struct ClickRouter {
    func handle(_ click: String) {}
}
"#,
        ),
    ]);
    assert!(s.enters("-> handler_at_3"), "{:?}", s.entries);
    assert!(s.enters("-> respond"), "{:?}", s.entries);
    assert!(s.enters("-> Ship.handle"), "{:?}", s.entries);
    assert_eq!(s.entries.len(), 3, "{:?}", s.entries);
    assert!(s.dead.contains("ClickRouter.handle"), "{:?}", s.dead);
    assert!(s.dead.contains("unrelated"), "{:?}", s.dead);
    assert!(!s.dead.contains("greet"), "{:?}", s.dead);
}

#[test]
fn a_lambda_runtime_of_the_trees_own_is_no_entry() {
    let s = run(&[(
        "Sources/A/Run.swift",
        r#"struct LambdaRuntime {
    init(body: (String) -> Void) {}
}
func respond(event: String) {}
func boot() { _ = LambdaRuntime(body: respond) }
"#,
    )]);
    assert!(s.entries.is_empty(), "{:?}", s.entries);
}

const COUNTER: &str = r#"import 'package:flutter/material.dart';

class Counter extends StatefulWidget {
  State<Counter> createState() => _CounterState();
}

class _CounterState extends State<Counter> {
  void initState() { super.initState(); _load(); }
  void activate() {}
  Widget build(BuildContext context) => Text('x');
  void _load() {}
  void load() {}
  void paint() {}
}

class Ring extends CustomPainter {
  void paint(Canvas canvas, Size size) {}
  bool shouldRepaint(Ring old) => false;
  void activate() {}
}

class Strings extends LocalizationsDelegate<String> {
  bool isSupported(Locale l) => true;
  Future<String> load(Locale l) async => '';
}

class Compiler {
  void build() {}
  void dispose() {}
}
"#;

#[test]
fn flutter_calls_the_hooks_of_its_own_types() {
    let s = run(&[("lib/counter.dart", COUNTER)]);
    for live in [
        "Counter::createState",
        "_CounterState::initState",
        "_CounterState::activate",
        "_CounterState::build",
        "_CounterState::_load",
        "Ring::paint",
        "Ring::shouldRepaint",
        "Strings::isSupported",
        "Strings::load",
    ] {
        assert!(!s.dead.contains(live), "{live} {:?}", s.dead);
    }
    // The hooks of one type are plain methods on another.
    for dead in [
        "_CounterState::load",
        "_CounterState::paint",
        "Ring::activate",
        "Compiler::build",
        "Compiler::dispose",
    ] {
        assert!(s.dead.contains(dead), "{dead} {:?}", s.dead);
    }
    // Lifecycle roots, not entry nodes.
    assert!(s.entries.is_empty(), "{:?}", s.entries);
}

#[test]
fn a_state_class_without_flutter_stays_unrooted() {
    let s = run(&[(
        "lib/machine.dart",
        "class State<T> {}\n\nclass Idle extends State<int> {\n  void build() {}\n  void dispose() {}\n}\n",
    )]);
    assert!(s.dead.contains("Idle::build"), "{:?}", s.dead);
    // Another UI library spells the same bases (`package:jaspr`), in a tree
    // that has Flutter too.
    let s = run(&[
        ("lib/counter.dart", COUNTER),
        (
            "web/panel.dart",
            "import 'package:jaspr/jaspr.dart';\n\nclass PanelState extends State<Panel> {\n  void dispose() {}\n}\n",
        ),
    ]);
    assert!(s.dead.contains("PanelState::dispose"), "{:?}", s.dead);
}

#[test]
fn flame_and_bonfire_call_component_hooks() {
    let s = run(&[
        (
            "lib/ship.dart",
            r#"import 'package:flame/components.dart';

class Ship extends SpriteComponent with TapCallbacks {
  Future<void> onLoad() async {}
  void update(double dt) {}
  void onTapDown(TapDownEvent e) {}
  void onHotReload() {}
  void explode() {}
}

class Scoreboard {
  void update(double dt) {}
}
"#,
        ),
        (
            "lib/goblin.dart",
            r#"import 'package:bonfire/bonfire.dart';

class Goblin extends SimpleEnemy with BlockMovementCollision {
  void update(double dt) {}
  void onReceiveDamage(AttackOriginEnum a, double d, dynamic id) {}
  void onDie() {}
  void taunt() {}
}

class Ledger {
  void onDie() {}
}
"#,
        ),
    ]);
    for live in [
        "Ship::onLoad",
        "Ship::update",
        "Ship::onTapDown",
        "Ship::onHotReload",
        "Goblin::update",
        "Goblin::onReceiveDamage",
        "Goblin::onDie",
    ] {
        assert!(!s.dead.contains(live), "{live} {:?}", s.dead);
    }
    for dead in [
        "Ship::explode",
        "Scoreboard::update",
        "Goblin::taunt",
        "Ledger::onDie",
    ] {
        assert!(s.dead.contains(dead), "{dead} {:?}", s.dead);
    }
}

const TO_JSON: &str = r#"
class Plain { Map<String, dynamic> toJson() => {}; }
class Optional { Map<String, dynamic> toJson({Object? serializer}) { return {}; } }
class Needs { Map<String, dynamic> toJson(Object Function(int) f) { return {}; } }
class Named { Map<String, dynamic> toJson({required int depth}) { return {}; } }
class Maker { static Maker toJson() => Maker(); }
Map toJson() => {};
"#;

#[test]
fn json_encode_calls_a_parameterless_to_json() {
    let s = run(&[
        (
            "lib/api.dart",
            "import 'dart:convert';\n\nString send(Object o) => jsonEncode(o);\n",
        ),
        ("lib/models.dart", TO_JSON),
    ]);
    for live in ["Plain::toJson", "Optional::toJson"] {
        assert!(!s.dead.contains(live), "{live} {:?}", s.dead);
    }
    for dead in ["Needs::toJson", "Named::toJson", "Maker::toJson", "toJson"] {
        assert!(s.dead.contains(dead), "{dead} {:?}", s.dead);
    }
    // Nothing in the tree encodes JSON.
    let s = run(&[("lib/models.dart", TO_JSON)]);
    assert!(s.dead.contains("Plain::toJson"), "{:?}", s.dead);
}
