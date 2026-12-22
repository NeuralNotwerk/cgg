//! `--externals`: what an external site is called, and how many times it
//! is counted.
//!
//! The name of a site (its library, symbol and evidence) follows from the
//! calling code alone: an unrelated method of the same name elsewhere in
//! the tree changes nothing, a call through `this.field` reads as the one
//! through `field`, no name holds a receiver expression, and one call is
//! one record however its callee nests.

use assert_cmd::Command;
use std::fs;
use std::path::Path;
use tempfile::TempDir;

type Files<'a> = &'a [(&'a str, &'a str)];

fn write(dir: &Path, files: Files<'_>) {
    for (name, body) in files {
        let p = dir.join(name);
        fs::create_dir_all(p.parent().unwrap()).unwrap();
        fs::write(p, body).unwrap();
    }
}

fn run(dir: &Path, args: &[&str]) -> String {
    let out = Command::cargo_bin("cgg")
        .unwrap()
        .arg(dir)
        .args(args)
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "cgg failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8(out.stdout).unwrap()
}

/// `(file, line, "library :: symbol (evidence)")` of every attributed
/// site, `(file, line, "? name")` of every other one, sorted.
fn sites(files: Files<'_>) -> Vec<(String, u64, String)> {
    let tmp = TempDir::new().unwrap();
    write(tmp.path(), files);
    sites_in(tmp.path())
}

fn sites_in(dir: &Path) -> Vec<(String, u64, String)> {
    let json = run(
        dir,
        &[
            "--externals=all",
            "--externals-format",
            "json",
            "--no-graph",
            "-q",
        ],
    );
    let doc: serde_json::Value = serde_json::from_str(&json).unwrap();
    let at = |s: &serde_json::Value, what: String| {
        let path = s["path"].as_str().unwrap();
        (
            path.rsplit('/').next().unwrap().to_string(),
            s["line"].as_u64().unwrap(),
            what,
        )
    };
    let mut out = Vec::new();
    for l in doc["libraries"].as_array().unwrap() {
        for s in l["sites"].as_array().unwrap() {
            let what = format!(
                "{} :: {} ({})",
                l["name"].as_str().unwrap(),
                s["symbol"].as_str().unwrap(),
                s["evidence"].as_str().unwrap()
            );
            out.push(at(s, what));
        }
    }
    for u in doc["unattributed"].as_array().unwrap() {
        for s in u["sample"].as_array().unwrap() {
            out.push(at(s, format!("? {}", s["symbol"].as_str().unwrap())));
        }
    }
    out.sort();
    out
}

fn assert_all(failures: Vec<String>) {
    assert!(failures.is_empty(), "failed:\n{}", failures.join("\n"));
}

/// Issue #45: a caller, and a type elsewhere whose methods share the
/// called names. Every `(line, site)` listed must read the same with and
/// without the second file.
struct Namesake {
    lang: &'static str,
    caller: (&'static str, &'static str),
    namesake: (&'static str, &'static str),
    expect: &'static [(u64, &'static str)],
}

const NAMESAKES: &[Namesake] = &[
    Namesake {
        lang: "java",
        caller: (
            "demo/Publisher.java",
            "package demo;\nimport java.util.List;\n\
             import org.springframework.kafka.core.KafkaTemplate;\n\
             import org.springframework.util.CollectionUtils;\n\
             public class Publisher {\n\
             \x20 private final KafkaTemplate<String, String> kafkaTemplate;\n\
             \x20 public Publisher(KafkaTemplate<String, String> k) { this.kafkaTemplate = k; }\n\
             \x20 public void publish(List<String> items) {\n\
             \x20   if (CollectionUtils.isEmpty(items)) { return; }\n\
             \x20   kafkaTemplate.send(\"topic\", items.get(0));\n  }\n}\n",
        ),
        namesake: (
            "demo/Box.java",
            "package demo;\npublic class Box {\n  public void send(String m) {}\n\
             \x20 public boolean isEmpty() { return true; }\n}\n",
        ),
        expect: &[
            (
                9,
                "org.springframework.util :: CollectionUtils.isEmpty (qualified-import)",
            ),
            (
                10,
                "org.springframework.kafka :: core.KafkaTemplate.send (typed-receiver)",
            ),
        ],
    },
    Namesake {
        lang: "kotlin",
        caller: (
            "demo/P.kt",
            "package demo\nimport org.acme.kafka.core.KafkaTemplate\n\
             import org.acme.util.CollectionUtils\n\
             class P(private val tmpl: KafkaTemplate) {\n  fun go() {\n\
             \x20   CollectionUtils.isEmpty(1)\n    tmpl.send(\"a\")\n  }\n}\n",
        ),
        namesake: (
            "demo/Box.kt",
            "package demo\nclass Box {\n  fun isEmpty(a: Int) = true\n  fun send(m: String) {}\n}\n",
        ),
        expect: &[
            (
                6,
                "org.acme.util :: CollectionUtils.isEmpty (qualified-import)",
            ),
            (
                7,
                "org.acme.kafka :: core.KafkaTemplate.send (typed-receiver)",
            ),
        ],
    },
    Namesake {
        lang: "groovy",
        caller: (
            "demo/P.groovy",
            "package demo\nimport org.acme.util.CollectionUtils\n\
             class P {\n  void go() {\n    CollectionUtils.isEmpty(1)\n  }\n}\n",
        ),
        namesake: (
            "demo/Box.groovy",
            "package demo\nclass Box {\n  def isEmpty(a) { true }\n}\n",
        ),
        expect: &[(
            5,
            "org.acme.util :: CollectionUtils.isEmpty (qualified-import)",
        )],
    },
    Namesake {
        lang: "scala",
        caller: (
            "demo/P.scala",
            "package demo\nimport org.acme.util.CollectionUtils\n\
             class P {\n  def go(): Unit = {\n    CollectionUtils.isEmpty(1)\n  }\n}\n",
        ),
        namesake: (
            "demo/Box.scala",
            "package demo\nclass Box {\n  def isEmpty(a: Int): Boolean = true\n}\n",
        ),
        expect: &[(
            5,
            "org.acme.util :: CollectionUtils.isEmpty (qualified-import)",
        )],
    },
    Namesake {
        lang: "csharp",
        caller: (
            "P.cs",
            "using Acme.Kafka;\nnamespace Demo;\npublic class P {\n\
             \x20 public void Go() {\n    CollectionUtils.isEmpty(1);\n  }\n}\n",
        ),
        namesake: (
            "Box.cs",
            "namespace Demo;\npublic class Box { public bool isEmpty(int a) { return true; } }\n",
        ),
        expect: &[(5, "Acme.Kafka :: CollectionUtils.isEmpty (sole-wildcard)")],
    },
    Namesake {
        lang: "php",
        caller: (
            "P.php",
            "<?php\nnamespace Demo;\nuse Acme\\Util\\CollectionUtils;\nclass P {\n\
             \x20 public function go() {\n    CollectionUtils::isEmpty(1);\n  }\n}\n",
        ),
        namesake: (
            "Box.php",
            "<?php\nnamespace Demo;\nclass Box { public function isEmpty($a) { return true; } }\n",
        ),
        expect: &[(
            6,
            "Acme\\Util :: CollectionUtils::isEmpty (qualified-import)",
        )],
    },
    Namesake {
        lang: "typescript",
        caller: (
            "p.ts",
            "import { CollectionUtils } from 'acme-kafka';\n\
             export function go() {\n  CollectionUtils.isEmpty(1);\n}\n",
        ),
        namesake: (
            "box.ts",
            "export class Box { isEmpty(a: number) { return true; } }\n",
        ),
        expect: &[(
            3,
            "acme-kafka :: CollectionUtils.isEmpty (qualified-import)",
        )],
    },
    Namesake {
        lang: "python",
        caller: (
            "p.py",
            "from acme.kafka import CollectionUtils\n\ndef go():\n    CollectionUtils.isEmpty(1)\n",
        ),
        namesake: (
            "box.py",
            "class Box:\n    def isEmpty(self, a):\n        return True\n",
        ),
        expect: &[(
            4,
            "acme :: kafka.CollectionUtils.isEmpty (qualified-import)",
        )],
    },
    Namesake {
        lang: "go",
        caller: (
            "p.go",
            "package p\n\nimport \"github.com/acme/kafka\"\n\nfunc Go() {\n\
             \tt := kafka.New()\n\tt.Send(\"b\")\n}\n",
        ),
        namesake: (
            "box.go",
            "package p\n\ntype Box struct{}\n\nfunc (b *Box) Send(m string) {}\n",
        ),
        expect: &[(
            7,
            "github.com/acme/kafka :: New(…).Send (call-result-receiver)",
        )],
    },
    Namesake {
        lang: "rust",
        caller: (
            "src/p.rs",
            "use acme_kafka::KafkaTemplate;\npub struct P { tmpl: KafkaTemplate }\n\
             impl P {\n    pub fn go(&self) {\n        self.tmpl.send(\"a\");\n    }\n}\n",
        ),
        namesake: (
            "src/boxed.rs",
            "pub struct Boxed;\nimpl Boxed {\n    pub fn send(&self, _m: &str) {}\n}\n",
        ),
        expect: &[(5, "acme_kafka :: KafkaTemplate::send (typed-receiver)")],
    },
    Namesake {
        lang: "dart",
        caller: (
            "p.dart",
            "import 'package:acme_kafka/kafka.dart' show CollectionUtils;\n\
             void go() {\n  CollectionUtils.isEmpty(1);\n}\n",
        ),
        namesake: ("box.dart", "class Box { bool isEmpty(a) => true; }\n"),
        expect: &[(
            3,
            "acme_kafka :: package:acme_kafka/kafka.dart.CollectionUtils.isEmpty \
             (qualified-import)",
        )],
    },
    Namesake {
        lang: "cpp",
        caller: (
            "p.cpp",
            "#include <acme/kafka.h>\nvoid go() {\n  acme::CollectionUtils::isEmpty(1);\n}\n",
        ),
        namesake: (
            "box.cpp",
            "class Box { public: bool isEmpty(int a) { return true; } };\n",
        ),
        expect: &[(3, "acme :: CollectionUtils::isEmpty (qualified-import)")],
    },
];

#[test]
fn an_unrelated_method_does_not_rename_an_external_call() {
    let mut failures = Vec::new();
    for row in NAMESAKES {
        let tmp = TempDir::new().unwrap();
        write(tmp.path(), &[row.caller]);
        for with in [false, true] {
            if with {
                write(tmp.path(), &[row.namesake]);
            }
            let got = sites_in(tmp.path());
            for (line, site) in row.expect {
                if !got.iter().any(|(_, l, s)| l == line && s == site) {
                    failures.push(format!(
                        "{} (namesake: {with}): missing {line} {site} in {got:#?}",
                        row.lang
                    ));
                }
            }
        }
    }
    assert_all(failures);
}

/// Issue #46: the last two lines of `body` call one method of one field,
/// through `field` and through `this.field`.
const THIS_FIELD: &[(&str, &str, &str, &str)] = &[
    (
        "java",
        "demo/Evaluator.java",
        "package demo;\n\
         import org.springframework.expression.spel.standard.SpelExpressionParser;\n\
         public class Evaluator {\n\
         \x20 private final SpelExpressionParser parser = new SpelExpressionParser();\n\
         \x20 public Object a(String e) {\n\
         \x20   parser.parseExpression(e);\n    this.parser.parseExpression(e);\n  }\n}\n",
        "org.springframework.expression :: \
         spel.standard.SpelExpressionParser.parseExpression (typed-receiver)",
    ),
    (
        "kotlin",
        "demo/P.kt",
        "package demo\nimport org.acme.core.Tmpl\n\nclass P(private val t: Tmpl) {\n\
         \x20 fun go() {\n    t.send(1)\n    this.t.send(1)\n  }\n}\n",
        "org.acme.core :: Tmpl.send (typed-receiver)",
    ),
    (
        "groovy",
        "demo/P.groovy",
        "package demo\nimport org.acme.core.Tmpl\nclass P {\n  private Tmpl t\n\
         \x20 void go() {\n    t.send(1)\n    this.t.send(1)\n  }\n}\n",
        "org.acme.core :: Tmpl.send (typed-receiver)",
    ),
    (
        "scala",
        "demo/P.scala",
        "package demo\nimport org.acme.core.Tmpl\n\nclass P(t: Tmpl) {\n\
         \x20 def go(): Unit = {\n    t.send(1)\n    this.t.send(1)\n  }\n}\n",
        "org.acme.core :: Tmpl.send (typed-receiver)",
    ),
    (
        "csharp, a type its one outside namespace supplies",
        "P.cs",
        "using Acme.Kafka;\nnamespace Demo;\npublic class P {\n\
         \x20 private readonly Tmpl _t;\n  public void Go() {\n\
         \x20   _t.Send(1);\n    this._t.Send(1);\n  }\n}\n",
        "Acme.Kafka :: Tmpl.Send (sole-wildcard)",
    ),
    (
        "dart",
        "p.dart",
        "import 'package:acme/k.dart' show Tmpl;\nclass P {\n  final Tmpl t;\n\
         \x20 P(this.t);\n  void go() {\n    t.send(1);\n    this.t.send(1);\n  }\n}\n",
        "acme :: package:acme/k.dart.Tmpl.send (typed-receiver)",
    ),
];

#[test]
fn a_call_through_this_reads_as_the_one_through_the_field() {
    let mut failures = Vec::new();
    for (lang, file, body, want) in THIS_FIELD {
        let tmp = TempDir::new().unwrap();
        fs::create_dir_all(tmp.path().join(file).parent().unwrap()).unwrap();
        fs::write(tmp.path().join(file), body).unwrap();
        let got = sites_in(tmp.path());
        for line in [6, 7] {
            if !got.iter().any(|(_, l, s)| *l == line && s == want) {
                failures.push(format!("{lang}: missing {line} {want} in {got:#?}"));
            }
        }
    }
    assert_all(failures);
}

#[test]
fn a_php_parameters_type_is_not_a_parameter() {
    let got = sites(&[(
        "P.php",
        "<?php\nnamespace Demo;\nuse Acme\\Tmpl;\nclass P {\n  private $own;\n\
         \x20 public function __construct(private Tmpl $t) { $this->own = new Tmpl(); }\n\
         \x20 public function go() {\n    $this->own->send(1);\n  }\n}\n",
    )]);
    assert!(
        got.iter()
            .any(|(_, l, s)| *l == 8 && s.ends_with("Tmpl::send (constructed-receiver)")),
        "{got:#?}"
    );
}

/// `const { a: b } = require('m')`: `b` is `m`'s `a`, and what is built
/// from it is `m`'s; a parameter or local of the name is not.
#[test]
fn a_destructured_require_names_what_the_module_exports() {
    const BODY: &str = "const { Kafka: Tmpl, 'odd': odd2, dflt: d2 = 1, plain } = require('acme');\n\
        class P {\n  constructor() { this.own = new Tmpl(); }\n  go() {\n\
        \x20   this.own.send(1);\n    Tmpl.make(1);\n    odd2(1);\n    d2(1);\n    plain(1);\n  }\n\
        \x20 shadow(Tmpl) {\n    Tmpl.zap(1);\n  }\n}\n\
        function f() {\n  const Tmpl = other();\n  Tmpl.zip(1);\n}\n";
    const EXPECT: &[(u64, &str)] = &[
        (3, "acme :: Kafka (selective-import)"),
        (5, "acme :: Kafka.send (constructed-receiver)"),
        (6, "acme :: Kafka.make (qualified-import)"),
        (7, "acme :: odd (selective-import)"),
        (8, "acme :: dflt (selective-import)"),
        (9, "acme :: plain (selective-import)"),
        (12, "? zap"),
        (17, "? zip"),
    ];
    let mut failures = Vec::new();
    for file in ["p.js", "p.ts"] {
        let tmp = TempDir::new().unwrap();
        fs::write(tmp.path().join(file), BODY).unwrap();
        let got = sites_in(tmp.path());
        for (line, want) in EXPECT {
            if !got.iter().any(|(_, l, s)| l == line && s == want) {
                failures.push(format!("{file}: missing {line} {want} in {got:#?}"));
            }
        }
    }
    assert_all(failures);
}

/// A member of a library's value that is another type's ends the
/// library's reach; one that holds the library's own does not.
#[test]
fn a_chain_stops_at_a_member_of_another_type() {
    let got = sites(&[
        (
            "p.py",
            "from pathlib import Path\nfrom unittest import mock\nimport subprocess\n\n\
             def go(p: Path):\n    Path(\"a\").stem.casefold()\n    p.name.casefold()\n\
             \x20   p.parent.mkdir()\n    Path(\"a\").parent.mkdir()\n\
             \x20   subprocess.run([\"ls\"]).stdout.strip()\n\
             \x20   m = mock.MagicMock()\n    m.save.assert_called_once()\n",
        ),
        (
            "p.go",
            "package p\n\nimport \"net/http\"\n\nfunc Go(r *http.Request) {\n\
             \tr.Header.Get(\"a\")\n\tr.URL.String()\n}\n",
        ),
    ]);
    let at = |f: &str, n: u64| -> Vec<&str> {
        got.iter()
            .filter(|(file, l, _)| file == f && *l == n)
            .map(|(_, _, s)| s.as_str())
            .collect()
    };
    for (f, line, name) in [
        ("p.py", 6, "casefold"),
        ("p.py", 7, "casefold"),
        ("p.go", 7, "String"),
    ] {
        assert!(
            at(f, line).contains(&format!("? {name}").as_str()),
            "{f}:{line} {got:#?}"
        );
    }
    assert!(
        !at("p.py", 10)
            .iter()
            .any(|s| s.contains("subprocess") && s.contains("strip")),
        "{got:#?}"
    );
    for (f, line, lib, name) in [
        ("p.py", 8, "pathlib ::", "mkdir"),
        ("p.py", 9, "pathlib ::", "mkdir"),
        ("p.py", 12, "unittest ::", "assert_called_once"),
        ("p.go", 6, "net/http ::", "Get"),
    ] {
        assert!(
            at(f, line)
                .iter()
                .any(|s| s.starts_with(lib) && s.contains(name)),
            "{f}:{line} {got:#?}"
        );
    }
}

/// `use super::*` brings what the parent module globs, so the glob a
/// nested module adds is not the only one that could supply a name.
#[test]
fn a_scoped_glob_beside_a_reopened_module_is_no_sole_wildcard() {
    let got = sites(&[(
        "src/lib.rs",
        "use bevy::prelude::*;\nfn outer() {\n    spawn_it(1);\n}\n\
         mod tests {\n    use super::*;\n    use rayon::iter::*;\n    fn inner() {\n\
         \x20       spawn_it(1);\n    }\n}\n",
    )]);
    let at = |n: u64| {
        got.iter()
            .find(|(_, l, _)| *l == n)
            .map(|(_, _, s)| s.as_str())
    };
    assert_eq!(at(3), Some("bevy :: spawn_it (sole-wildcard)"), "{got:#?}");
    assert_eq!(at(9), Some("? spawn_it"), "{got:#?}");
}

/// One application is one site, however many arguments it is curried over.
#[test]
fn a_curried_call_is_one_site() {
    const ROWS: &[(&str, &str, &str, usize)] = &[
        (
            "nix",
            "a.nix",
            "{ lib }: {\n  y = lib.mkOption 1 2 3;\n}\n",
            1,
        ),
        (
            "nix, a call as an argument",
            "a.nix",
            "{ lib }: {\n  y = lib.a (lib.b 1 2) 3;\n}\n",
            2,
        ),
        ("perl", "p.pl", "use POSIX;\nPOSIX::floor(1);\n", 1),
        ("perl, a sigil", "p.pl", "\n&other(1);\n", 1),
        (
            "fsharp",
            "P.fs",
            "module P\nlet go x = List.fold f 1 x\n",
            1,
        ),
        (
            "scala",
            "P.scala",
            "object P { def go() = {\n  foldy(1)(2)(3)\n}}\n",
            1,
        ),
    ];
    let mut failures = Vec::new();
    for (lang, file, body, want) in ROWS {
        let tmp = TempDir::new().unwrap();
        fs::write(tmp.path().join(file), body).unwrap();
        let got = sites_in(tmp.path());
        let n = got.iter().filter(|(_, l, _)| *l == 2).count();
        if n != *want {
            failures.push(format!("{lang}: {n} sites, not {want}: {got:#?}"));
        }
    }
    assert_all(failures);
}

/// `--include-external` leaves are names: no argument, literal or
/// receiver expression ends up in one.
#[test]
fn external_leaves_hold_no_expression() {
    let tmp = TempDir::new().unwrap();
    write(
        tmp.path(),
        &[
            (
                "a.js",
                "export function go(x) {\n  Object.keys(x.map((v) => v + 1)).forEach(f);\n\
                 \x20 [1, 2].concat(x).frob(1);\n  `a ${x}`.frobnicate();\n  (x || {}).zap();\n}\n",
            ),
            (
                "b.py",
                "import json\n\ndef go(x):\n    json.loads(x[\"a b\"]).frob(1)\n    \"a, b\".splitx(\",\")\n",
            ),
        ],
    );
    let out = run(
        tmp.path(),
        &["--include-external", "--include-stdlib", "-t", "json", "-q"],
    );
    let doc: serde_json::Value = serde_json::from_str(&out).unwrap();
    let mut leaves = 0;
    for n in doc["callables"].as_object().unwrap().values() {
        let qn = n["qualified_name"].as_str().unwrap();
        if !qn.starts_with("<external>") && !qn.starts_with("<stdlib>") {
            continue;
        }
        leaves += 1;
        // `"…"`, `[…]` and `(…)` stand for what was elided.
        let name = ["\"…\"", "[…]", "(…)"]
            .iter()
            .fold(qn.to_string(), |n, e| n.replace(e, ""));
        let bad = [' ', '"', '`', '[', '{', '(', '|', ',', '$'];
        assert!(!name.contains(bad), "leaf {qn:?} holds an expression");
    }
    assert!(leaves > 0, "no external leaves in {out}");
}

/// A static import, and a Kotlin import of a top-level name, name a
/// member: the library is the package, as for the type's own import.
#[test]
fn an_imported_member_is_not_part_of_its_library() {
    let got = sites(&[
        (
            "demo/T.java",
            "package demo;\nimport static org.junit.Assert.fail;\nclass T {\n\
             \x20 void go() {\n    fail(\"x\");\n  }\n}\n",
        ),
        (
            "demo/V.kt",
            "package demo\nimport androidx.lifecycle.viewModelScope\n\
             import kotlinx.coroutines.withContext\nclass V {\n  fun go() {\n\
             \x20   viewModelScope.launch(1)\n    withContext(1)\n  }\n}\n",
        ),
    ]);
    for (line, want) in [
        (5, "org.junit :: Assert.fail (selective-import)"),
        (
            6,
            "androidx.lifecycle :: viewModelScope.launch (qualified-import)",
        ),
        (7, "kotlinx.coroutines :: withContext (selective-import)"),
    ] {
        assert!(
            got.iter().any(|(_, l, s)| *l == line && s == want),
            "missing {line} {want} in {got:#?}"
        );
    }
}

/// `&log("x")` is one call of the file's `log`, in the default graph too.
#[test]
fn a_perl_sigil_call_still_binds() {
    let tmp = TempDir::new().unwrap();
    write(
        tmp.path(),
        &[(
            "p.pl",
            "sub putlog { return 1; }\nsub go {\n  &putlog(\"a\");\n  &putlog;\n\
             \x20 my $x = &putlog(1, 2);\n  putlog(1);\n}\n",
        )],
    );
    let doc: serde_json::Value =
        serde_json::from_str(&run(tmp.path(), &["-t", "json", "-q"])).unwrap();
    let mut lines: Vec<u64> = doc["edges"]
        .as_array()
        .unwrap()
        .iter()
        .map(|e| e["site_line"].as_u64().unwrap())
        .collect();
    lines.sort_unstable();
    assert_eq!(lines, [3, 4, 5, 6], "{doc:#}");
}
