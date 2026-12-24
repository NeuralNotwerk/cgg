//! PHP calls on objects: `$this->m()` with overrides below it, `$x()`
//! through `__invoke`, receivers whose class is a dependency's, inherited
//! members, route prefixes on a class, and what `--dead-code` and
//! `--externals` read of the same files.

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

fn json(dir: &Path, args: &[&str]) -> serde_json::Value {
    let r = Command::cargo_bin("cgg")
        .unwrap()
        .arg(dir)
        .args(["-q", "--jobs", "1"])
        .args(args)
        .output()
        .unwrap();
    assert!(r.status.success(), "{}", String::from_utf8_lossy(&r.stderr));
    serde_json::from_slice(&r.stdout).unwrap()
}

/// `src -> dst@FILE confidence`, sorted.
fn edges(dir: &Path) -> Vec<String> {
    let doc = json(dir, &["-t", "json"]);
    let mut out: Vec<String> = doc["edges"]
        .as_array()
        .unwrap()
        .iter()
        .map(|e| {
            let c = |k: &str| &doc["callables"][e[k].as_str().unwrap()];
            let file = doc["files"][c("dst")["file"].as_str().unwrap()]["path"]
                .as_str()
                .unwrap();
            format!(
                "{} -> {}@{} {}",
                c("src")["qualified_name"].as_str().unwrap(),
                c("dst")["qualified_name"].as_str().unwrap(),
                file.rsplit('/').next().unwrap(),
                e["confidence"].as_str().unwrap(),
            )
        })
        .collect();
    out.sort();
    out.dedup();
    out
}

/// `(name, annotation it names)` of every dead-code finding.
fn dead(dir: &Path) -> Vec<(String, String)> {
    let doc = json(
        dir,
        &[
            "--dead-code",
            "--dead-code-confidence",
            "low",
            "--no-graph",
            "--dead-code-format",
            "json",
        ],
    );
    let mut out: Vec<(String, String)> = doc["findings"]
        .as_array()
        .unwrap()
        .iter()
        .map(|f| {
            let mark = f["evidence"]
                .as_array()
                .unwrap()
                .iter()
                .find_map(|e| e["annotation"].as_str())
                .unwrap_or("");
            (f["qualified_name"].as_str().unwrap().into(), mark.into())
        })
        .collect();
    out.sort();
    out
}

#[test]
fn a_this_call_reaches_overrides_in_other_files() {
    let tmp = tempfile::TempDir::new().unwrap();
    let d = tmp.path();
    write(
        d,
        "Base.php",
        r"<?php
namespace App;
class Base {
  function run() { $this->m(); $this->hidden(); $this->fixed(); }
  function late() { static::s(); self::s(); }
  function m() {}
  private function hidden() {}
  final function fixed() {}
  static function s() {}
}
",
    );
    write(
        d,
        "Sub.php",
        "<?php\nnamespace App;\nclass Sub extends Base { function t() { $this->m(); } }\n",
    );
    write(
        d,
        "Deep.php",
        r"<?php
namespace App;
class Deep extends \App\Sub { function m() {} function hidden() {} static function s() {} }
",
    );
    // Another namespace's `Base`: nothing here is below `App\Base`.
    write(
        d,
        "Other.php",
        "<?php\nnamespace Lib;\nclass Base {}\nclass Far extends Base { function m() {} }\n",
    );
    assert_eq!(
        edges(d),
        [
            "Base::late -> Base::s@Base.php high",
            "Base::late -> Base::s@Base.php medium",
            "Base::late -> Deep::s@Deep.php medium",
            "Base::run -> Base::fixed@Base.php high",
            "Base::run -> Base::hidden@Base.php high",
            "Base::run -> Base::m@Base.php medium",
            "Base::run -> Deep::m@Deep.php medium",
            "Sub::t -> Base::m@Base.php medium",
            "Sub::t -> Deep::m@Deep.php medium",
        ]
    );
}

#[test]
fn a_class_replaces_what_its_trait_calls() {
    let tmp = tempfile::TempDir::new().unwrap();
    let d = tmp.path();
    write(
        d,
        "T.php",
        r"<?php
namespace App;
trait T {
  function go() { $this->own(); $this->sole(); }
  private function own() {}
  function sole() {}
}
",
    );
    write(
        d,
        "V.php",
        "<?php\nnamespace App;\nclass V { use T; private function own() {} }\n",
    );
    write(
        d,
        "W.php",
        "<?php\nnamespace App;\nclass W { use T; function run() { $this->sole(); } }\n",
    );
    assert_eq!(
        edges(d),
        [
            "T::go -> T::own@T.php medium",
            "T::go -> T::sole@T.php high",
            "T::go -> V::own@V.php medium",
            "W::run -> T::sole@T.php high",
        ]
    );
}

#[test]
fn an_inherited_member_is_certain_when_every_base_is_read() {
    let tmp = tempfile::TempDir::new().unwrap();
    let d = tmp.path();
    write(
        d,
        "a.php",
        r"<?php
namespace A\B;
class Base { function run() {} }
class Mid extends \A\B\Base {}
class Low extends \A\B\Mid { function run() { parent::run(); } }
class Open extends \Vendor\Lib\Top { use Runs; }
trait Runs { function traited() {} }
function t() { $m = new Mid(); $m->run(); }
function u(Mid $m) { $m->run(); }
function v(Open $o) { $o->traited(); }
",
    );
    assert_eq!(
        edges(d),
        [
            "Low::run -> Base::run@a.php high",
            "t -> Base::run@a.php high",
            "u -> Base::run@a.php high",
            "v -> Runs::traited@a.php high",
        ]
    );
}

#[test]
fn a_called_object_runs_its_invoke() {
    let tmp = tempfile::TempDir::new().unwrap();
    let d = tmp.path();
    write(
        d,
        "a.php",
        r"<?php
namespace App;
class Foo { function __invoke() {} }
class Mute { function other() {} }
class Bar {
  private Foo $foo;
  function local() { $x = new Foo(); $x(); }
  function typed(Foo $y) { $y(); }
  function prop() { ($this->foo)(); }
  function built() { (new Foo())(); }
  function untyped($z) { $z(); }
  function anyCallable(callable $k) { $k(); }
  function mute(Mute $m) { $m(); }
}
",
    );
    assert_eq!(
        edges(d),
        [
            "Bar::built -> Foo::__invoke@a.php high",
            "Bar::local -> Foo::__invoke@a.php high",
            "Bar::prop -> Foo::__invoke@a.php high",
            "Bar::typed -> Foo::__invoke@a.php high",
        ]
    );
}

#[test]
fn a_receiver_of_a_dependencys_class_reaches_no_namesake() {
    let tmp = tempfile::TempDir::new().unwrap();
    let d = tmp.path();
    write(
        d,
        "a.php",
        r"<?php
namespace App;
use Vendor\Http\Client;
use Mockery as m;
use Exception;
class Mine { function describe() {} static function mock() {} }
class C {
  function __construct(private Client $client) {}
  function copy() { $x = $this->client; $x->describe(); }
  function direct() { $this->client->describe(); }
  function made() { $r = new Client(); $r->describe(); }
  function aliased() { m::mock(); }
  function thrown() { throw new Exception('x'); }
  function untyped($u) { $u->describe(); }
}
",
    );
    write(
        d,
        "b.php",
        "<?php\nnamespace App\\Errors;\nclass Exception { function __construct() {} }\n",
    );
    assert_eq!(edges(d), ["C::untyped -> Mine::describe@a.php medium"]);
}

#[test]
fn a_class_route_prefixes_its_methods() {
    let tmp = tempfile::TempDir::new().unwrap();
    let d = tmp.path();
    write(
        d,
        "a.php",
        r#"<?php
namespace App\Controller;
use Symfony\Component\Routing\Annotation\Route;
/**
 * @Route("/blog")
 */
class Blog {
  /** @Route("/new", name="new") */
  function add() {}
}
"#,
    );
    write(
        d,
        "b.php",
        r"<?php
namespace App\Controller;
use Symfony\Component\Routing\Attribute\Route;
#[Route('/shop', name: 'shop_')]
class Shop {
  #[Route('/{id}', name: 'one')]
  function one() {}
}
// Its own route, not a prefix of itself.
#[Route('/single')]
class Single {
  function __invoke() {}
}
",
    );
    let entries: Vec<String> = edges(d)
        .into_iter()
        .map(|e| e.replace("<framework-entry>::network::symfony::", ""))
        .collect();
    assert_eq!(
        entries,
        [
            "Route(\"/blog/new\") -> Blog::add@a.php low",
            "Route(\"/shop/{id}\") -> Shop::one@b.php low",
            "Route(\"/single\") -> Single::__invoke@b.php low",
        ]
    );
}

#[test]
fn a_class_a_library_finds_keeps_its_constructor() {
    let tmp = tempfile::TempDir::new().unwrap();
    let d = tmp.path();
    write(
        d,
        "a.php",
        r"<?php
namespace App;
use JsonSerializable;
use Vendor\Lib\Handler;
use Vendor\Lib\Mark;
use App\Local\Contract;
class ByInterface implements Handler { function __construct() {} }
class ByBase extends ByInterface { function __construct() {} }
#[Mark] class ByAttribute { function __construct() {} }
class ByMember { function __construct() {} #[Mark] function f() {} }
class ByAbsolute extends \Vendor\Lib\Top { function __construct() {} }
class OfPhp implements JsonSerializable { function __construct() {} }
#[\Attribute] class Marker { function __construct() {} }
class OfTree implements Contract { function __construct() {} }
class Oops extends \Vendor\Lib\FooException { function __construct() {} }
class Plain { function __construct() {} function g(Handler $h) {} }
",
    );
    let found: Vec<String> = dead(d)
        .into_iter()
        .map(|(n, _)| n)
        .filter(|n| n.ends_with("__construct"))
        .collect();
    assert_eq!(
        found,
        [
            "Marker::__construct",
            "OfPhp::__construct",
            "OfTree::__construct",
            "Oops::__construct",
            "Plain::__construct",
        ]
    );
}

#[test]
fn an_unrecognised_framework_attribute_is_named_by_the_finding() {
    let tmp = tempfile::TempDir::new().unwrap();
    let d = tmp.path();
    write(
        d,
        "a.php",
        r#"<?php
namespace App;
use Symfony\Component\Routing\Attribute\Route;
use Symfony\Component\Routing\Attribute\Marker;
use Vendor\Lib\Foreign;
use App\Attr\Mine;
class C {
  #[Route('/x')] function x() {}
  #[Marker] function single() {}
  #[\Override, Marker(1)] function grouped() {}
  /** @Marker("a") */ function docblock() {}
  #[Foreign] function foreign() {}
  #[Mine] function mine() {}
  #[Local] function local() {}
  #[\Deprecated] function old() {}
}
"#,
    );
    let found = dead(d);
    let named: Vec<(&str, &str)> = found
        .iter()
        .map(|(n, a)| (n.as_str(), a.as_str()))
        .collect();
    assert_eq!(
        named,
        [
            ("C::docblock", "@Marker"),
            ("C::foreign", ""),
            ("C::grouped", "#Marker"),
            ("C::local", ""),
            ("C::mine", ""),
            ("C::old", ""),
            ("C::single", "#Marker"),
        ]
    );
}

#[test]
fn php_function_names_ignore_case() {
    let tmp = tempfile::TempDir::new().unwrap();
    let d = tmp.path();
    write(
        d,
        "a.php",
        r"<?php
function helper() {}
function t($s) { HELPER(); return STRLEN($s) + strlen($s) + \StrLen($s) + Unknown_Fn($s); }
",
    );
    assert_eq!(edges(d), ["t -> helper@a.php high"]);
    let doc = json(
        d,
        &[
            "--externals=all",
            "--externals-format",
            "json",
            "--no-graph",
        ],
    );
    let text = doc.to_string();
    assert!(text.contains("Unknown_Fn"), "{text}");
    assert!(
        !text.contains("STRLEN") && !text.contains("StrLen"),
        "{text}"
    );
    let std = &doc["libraries"]
        .as_array()
        .unwrap()
        .iter()
        .find(|l| l["kind"] == "stdlib")
        .unwrap_or_else(|| panic!("{text}"))["symbols"];
    assert_eq!(std.as_array().unwrap().len(), 1, "{text}");
    assert_eq!(std[0]["sites"], 3, "{text}");
}
