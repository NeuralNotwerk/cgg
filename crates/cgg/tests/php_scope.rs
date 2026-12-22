//! PHP name lookup: braced and repeated namespaces in one file, classes
//! with no method of their own, constructed locals, copies told apart by
//! namespace, and what the PHP engine calls itself.

use assert_cmd::Command;
use std::fs;
use std::path::Path;

fn write(dir: &Path, name: &str, body: &str) {
    let p = dir.join(name);
    if let Some(parent) = p.parent() {
        fs::create_dir_all(parent).unwrap();
    }
    fs::write(p, body).unwrap();
}

/// `src -> dst@FILE:LINE confidence`, sorted.
fn edges(dir: &Path) -> Vec<String> {
    let r = Command::cargo_bin("cgg")
        .unwrap()
        .arg(dir)
        .args(["-t", "json", "-q", "--jobs", "1"])
        .output()
        .unwrap();
    assert!(r.status.success(), "{}", String::from_utf8_lossy(&r.stderr));
    let doc: serde_json::Value = serde_json::from_slice(&r.stdout).unwrap();
    let callables = doc["callables"].as_object().unwrap();
    let mut out: Vec<String> = doc["edges"]
        .as_array()
        .unwrap()
        .iter()
        .map(|e| {
            let c = |k: &str| &callables[e[k].as_str().unwrap()];
            let file = doc["files"][c("dst")["file"].as_str().unwrap_or("")]["path"]
                .as_str()
                .unwrap_or("")
                .rsplit('/')
                .next()
                .unwrap_or("")
                .to_string();
            format!(
                "{} -> {}@{file}:{} {}",
                c("src")["qualified_name"].as_str().unwrap(),
                c("dst")["qualified_name"].as_str().unwrap(),
                c("dst")["start_line"],
                e["confidence"].as_str().unwrap(),
            )
        })
        .collect();
    out.sort();
    out.dedup();
    out
}

#[test]
fn braced_namespaces_in_one_file_resolve_their_imports() {
    let tmp = tempfile::TempDir::new().unwrap();
    write(
        tmp.path(),
        "a.php",
        r"<?php
namespace A {
  function f() {}
  class K { static function s() {} }
}
namespace {
  function f() {}
  function top() { f(); A\f(); }
}
namespace M {
  use function A\f;
  use A\K;
  function c1() { f(); }
  function c2() { \A\f(); }
  function c3() { K::s(); }
}
namespace N {
  function c4() { f(); }
}
",
    );
    assert_eq!(
        edges(tmp.path()),
        [
            "c1 -> f@a.php:3 high",
            "c2 -> f@a.php:3 high",
            "c3 -> K::s@a.php:4 high",
            // No `use` in `N`: the global function, never `A`'s.
            "c4 -> f@a.php:7 high",
            "top -> f@a.php:3 high",
            "top -> f@a.php:7 high",
        ]
    );
}

#[test]
fn same_named_classes_of_two_namespaces_in_one_file_stay_apart() {
    let tmp = tempfile::TempDir::new().unwrap();
    write(
        tmp.path(),
        "a.php",
        r"<?php
namespace A;
class K {
  function run() { $this->h(); }
  function h() {}
}
namespace B;
use A\{K as Base, function g as ag};
class K extends Base {
  function h() {}
  function go() { $this->h(); parent::h(); }
}
function f() {}
function c() { namespace\f(); g(); }
namespace C;
function g() {}
",
    );
    assert_eq!(
        edges(tmp.path()),
        [
            "K::go -> K::h@a.php:10 high",
            "K::go -> K::h@a.php:5 high",
            "K::run -> K::h@a.php:5 high",
            // `g()` in `B` is neither `C`'s function nor a global one.
            "c -> f@a.php:13 high",
        ]
    );
}

#[test]
fn a_constructed_local_reaches_its_class_and_what_it_inherits() {
    let tmp = tempfile::TempDir::new().unwrap();
    write(
        tmp.path(),
        "lib/a.php",
        r"<?php
namespace Lib;
class Base { function run() {} }
trait Logs { function log() {} }
class Mid extends Base { use Logs; }
class Other { function run() {} function log() {} }
",
    );
    write(
        tmp.path(),
        "app/b.php",
        r"<?php
namespace App;
use Lib\{Mid, Other};
function c() { $m = new Mid(); $m->run(); $m->log(); }
function d() { $m = new Other(); $m->run(); $m = new \Vendor\X(); $m->log(); }
class Remote extends \Vendor\Y { use \Lib\Logs; function go() { $this->log(); } }
",
    );
    assert_eq!(
        edges(tmp.path()),
        [
            "Remote::go -> Logs::log@a.php:4 medium",
            "c -> Base::run@a.php:3 medium",
            "c -> Logs::log@a.php:4 medium",
            "d -> Other::run@a.php:6 high",
        ]
    );
}

#[test]
fn a_ruby_constructed_local_reaches_what_its_class_inherits() {
    let tmp = tempfile::TempDir::new().unwrap();
    write(
        tmp.path(),
        "a.rb",
        "class Base\n  def run\n  end\nend\nclass Mid < Base; end\n\
         class Zz\n  def run\n  end\n  def poke\n  end\n  def turn\n  end\nend\n",
    );
    write(
        tmp.path(),
        "b.rb",
        "def c\n  m = Mid.new\n  m.run\nend\n\
         def d\n  z = Zz.new\n  z.poke\nend\n\
         # An object of a class the tree does not declare.\n\
         def e\n  s = Vendor::Thing.new\n  s.poke\nend\n\
         # `turn` may come from a mixin: read by name, as before.\n\
         def f\n  m = Mid.new\n  m.turn\nend\n",
    );
    assert_eq!(
        edges(tmp.path()),
        [
            "c -> Base::run@a.rb:2 medium",
            "d -> Zz::poke@a.rb:9 high",
            "f -> Zz::turn@a.rb:11 medium",
        ]
    );
}

#[test]
fn an_untyped_receiver_reaches_the_one_method_of_the_name() {
    let tmp = tempfile::TempDir::new().unwrap();
    write(
        tmp.path(),
        "h.php",
        r"<?php
namespace Lib;
class Helper {
  function describe() {}
  private function secret() {}
  function dup() {}
  function format() {}
}
class Second { function dup() {} }
interface Sink { function put(); }
class FileSink implements Sink { function put() {} }
",
    );
    write(
        tmp.path(),
        "c.php",
        r"<?php
namespace App;
class C {
  private \Vendor\Repo $repo;
  private $plain;
  function a($h) { $h->describe(); }
  function b($h) { $h->secret(); $h->dup(); $h->format('Y'); $h->put(); }
  function c() { $this->repo->describe(); $this->plain->describe(); }
  function d() { return function (\Vendor\Table $t) { $t->describe(); }; }
  function e() { try { f(); } catch (\Vendor\Oops $e) { $e->describe(); } }
  function g($h) { $h->one()->describe(); }
}
",
    );
    assert_eq!(
        edges(tmp.path()),
        [
            "C::a -> Helper::describe@h.php:4 medium",
            "C::b -> FileSink::put@h.php:11 medium",
            // Not through `$repo`, whose class is a dependency's.
            "C::c -> Helper::describe@h.php:4 medium",
        ]
    );
}

/// Names of the dead-code findings at any confidence, sorted.
fn dead(dir: &Path) -> Vec<String> {
    let r = Command::cargo_bin("cgg")
        .unwrap()
        .arg(dir)
        .args(["--dead-code", "--dead-code-confidence", "low", "--no-graph"])
        .args(["--dead-code-format", "json", "-q", "--jobs", "1"])
        .output()
        .unwrap();
    assert!(r.status.success(), "{}", String::from_utf8_lossy(&r.stderr));
    let doc: serde_json::Value = serde_json::from_slice(&r.stdout).unwrap();
    let mut out: Vec<String> = doc["findings"]
        .as_array()
        .unwrap()
        .iter()
        .map(|f| f["qualified_name"].as_str().unwrap().to_string())
        .collect();
    out.sort();
    out
}

#[test]
fn the_engine_calls_magic_methods_and_new_calls_a_constructor() {
    let tmp = tempfile::TempDir::new().unwrap();
    write(
        tmp.path(),
        "a.php",
        r"<?php
class Magic {
  function __toString() { return ''; }
  function __GET($n) {}
  static function __callStatic($n, $a) {}
  function __other() {}
}
function __get() {}
class Built { function __construct() {} }
class Unbuilt { function __construct() {} }
class Named { function __construct(Dep $d, ?Port $p) {} }
class Dep { function __construct() {} }
interface Port {}
class Impl implements Port { function __construct() {} }
class Quoted { function __construct() {} }
class ParentCtor { function __construct() {} }
class Child extends ParentCtor {}
class NeedsUnseen { function __construct(Unseen $u) {} }
class Unseen { function __construct() {} }
function main($app) {
  new Built();
  $app->make(Named::class);
  $app->make(Child::class);
  $c = 'App\Quoted';
  return new $c();
}
main(null);
",
    );
    assert_eq!(
        dead(tmp.path()),
        [
            "Magic::__other",
            "NeedsUnseen::__construct",
            "Unbuilt::__construct",
            "Unseen::__construct",
            "__get",
        ]
    );
}

#[test]
fn a_namesake_in_another_namespace_is_not_a_copy() {
    let tmp = tempfile::TempDir::new().unwrap();
    for (dir, ns) in [("a", "A"), ("app/near", "B")] {
        write(
            tmp.path(),
            &format!("{dir}/Util.php"),
            &format!(
                "<?php\nnamespace {ns};\nclass Util {{ static function go() {{}} }}\n"
            ),
        );
    }
    write(
        tmp.path(),
        "d/Util.php",
        "<?php\nnamespace D;\nclass Util { static function other() {} }\n",
    );
    write(
        tmp.path(),
        "app/x.php",
        "<?php\nnamespace App;\nuse D\\Util;\nfunction x() { Util::go(); }\n",
    );
    write(
        tmp.path(),
        "app/y.php",
        "<?php\nnamespace App;\nuse A\\Util;\nfunction y() { Util::go(); }\n",
    );
    // `D\Util` has no `go`; the nearer `B\Util` is another class.
    assert_eq!(edges(tmp.path()), ["y -> Util::go@Util.php:3 high"]);
}

#[test]
fn a_trait_comes_before_the_class_extended() {
    let tmp = tempfile::TempDir::new().unwrap();
    write(
        tmp.path(),
        "a.php",
        r"<?php
class Root { function go() {} }
trait Goes { function go() {} }
class Mid extends Root { use Goes; }
class Leaf extends Mid { function go() { parent::go(); } }
function f() { (new Mid())->go(); $m = new Mid(); $m->go(); }
",
    );
    let e = edges(tmp.path());
    assert!(e.iter().all(|l| !l.contains("Root::go")), "{e:?}");
    assert!(
        e.contains(&"Leaf::go -> Goes::go@a.php:3 medium".to_string()),
        "{e:?}"
    );
    assert!(
        e.contains(&"f -> Goes::go@a.php:3 medium".to_string()),
        "{e:?}"
    );
}
