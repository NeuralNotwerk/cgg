//! PHP docblock annotations and the Symfony, Laravel, WordPress, Behat,
//! Bref, Cloud Functions and PHPUnit rows. Entries and dead findings are
//! compared whole, so each look-alike must stay reported.

use std::collections::BTreeSet;
use std::fs;
use std::process::Command;

use assert_cmd::prelude::*;
use tempfile::TempDir;

fn json(dir: &TempDir, args: &[&str]) -> serde_json::Value {
    let out = Command::cargo_bin("cgg")
        .unwrap()
        .args(args)
        .args(["--jobs", "1"])
        .arg(dir.path())
        .assert()
        .success();
    serde_json::from_slice(&out.get_output().stdout).expect("json")
}

/// Write `files`, then compare every framework entry (`rule -> target`)
/// and every dead-code finding, tests included, with what is expected.
fn check(files: &[(&str, &str)], entries: &[&str], dead: &[&str]) {
    let dir = TempDir::new().unwrap();
    for (rel, body) in files {
        let p = dir.path().join(rel);
        fs::create_dir_all(p.parent().unwrap()).unwrap();
        fs::write(p, body).unwrap();
    }
    let doc = json(&dir, &["-t", "json"]);
    let name = |id: &serde_json::Value| {
        doc["callables"][id.as_str().unwrap()]["qualified_name"]
            .as_str()
            .unwrap()
            .to_string()
    };
    let got: BTreeSet<String> = doc["edges"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|e| {
            let src = name(&e["src"]);
            let entry = src.strip_prefix("<framework-entry>::")?;
            assert_eq!(e["confidence"], "low", "{src}");
            Some(format!("{entry} -> {}", name(&e["dst"])))
        })
        .collect();
    let want: BTreeSet<String> = entries.iter().map(|s| s.to_string()).collect();
    assert_eq!(got, want, "entries");
    let doc = json(
        &dir,
        &[
            "--dead-code",
            "--no-graph",
            "--dead-code-format",
            "json",
            "--dead-code-confidence",
            "low",
            "--include-tests",
        ],
    );
    let got: BTreeSet<String> = doc["findings"]
        .as_array()
        .unwrap()
        .iter()
        .map(|f| f["qualified_name"].as_str().unwrap().to_string())
        .collect();
    let want: BTreeSet<String> = dead.iter().map(|s| s.to_string()).collect();
    assert_eq!(got, want, "dead findings");
}

/// Unread: a mention in prose, a line or `/*` comment, an annotation no
/// `use` names, another library's `@OA\\Get`, and `@test` or `@Then` in a
/// class that is no test and no context.
#[test]
fn docblock_annotations_are_read_through_the_file_s_uses() {
    check(
        &[
            (
                "src/Ctl.php",
                r##"<?php
namespace App\Controller;
use Symfony\Component\Routing\Annotation\Route;
use OpenApi\Annotations as OA;
use FOS\RestBundle\Controller\Annotations as Rest;
class Ctl {
  /**
   * Shows it.
   * @Route(
   *     "/show/{id}",
   *     name="show"
   * )
   */
  public function show() { return 1; }
  /** @Rest\Get("/api/x") */
  public function apiX() {}
  /** @OA\Get(path="/doc") */
  public function deadOa() {}
  /** Like {@see Route}, see @Route("/x") in the docs. */
  public function deadMention() {}
  // @Route("/c")
  public function deadLineComment() {}
  /* @Route("/c") */
  public function deadBlock() {}
}
"##,
            ),
            (
                "src/Ent.php",
                r##"<?php
namespace App\Entity;
use Doctrine\ORM\Mapping as ORM;
class Ent {
  /** @ORM\PrePersist */
  public function stamp() {}
  /** @ORM\Column(type="string") */
  public function deadCol() {}
}
"##,
            ),
            (
                "src/FeatureContext.php",
                r##"<?php
use Behat\Behat\Context\Context;
class FeatureContext implements Context {
  /** @Given /^I am here$/ */
  public function iAmHere() { }
  /**
   * @beforeScenario @javascript
   */
  public function reset() {}
  /** Then something. */
  public function deadStep() {}
}
"##,
            ),
            (
                "src/Other.php",
                r##"<?php
namespace App\Other;
class Other {
  /** @Route("/x") */
  public function deadUnimported() {}
  /** @test */
  public function deadTestTag() {}
  /** @Then it works */
  public function deadThen() {}
}
"##,
            ),
            (
                "tests/ATest.php",
                r##"<?php
namespace Tests;
use PHPUnit\Framework\TestCase;
class ATest extends TestCase {
  /** @test */
  public function it_works() {}
}
"##,
            ),
        ],
        &[
            "network::symfony::Get(\"/api/x\") -> Ctl::apiX",
            "network::symfony::Route(\"/show/{id}\") -> Ctl::show",
            "test::behat -> FeatureContext::iAmHere",
            "test::behat -> FeatureContext::reset",
            "test::phpunit -> ATest::it_works",
        ],
        &[
            "Ctl::deadBlock",
            "Ctl::deadLineComment",
            "Ctl::deadMention",
            "Ctl::deadOa",
            "Ent::deadCol",
            "FeatureContext::deadStep",
            "Other::deadTestTag",
            "Other::deadThen",
            "Other::deadUnimported",
        ],
    );
}

/// `dead_title`, `dead_cap` and `dead_default` are strings in other
/// places of the same calls.
#[test]
fn wordpress_callbacks_enter_and_titles_do_not() {
    check(
        &[(
            "p.php",
            r##"<?php
add_action('admin_menu', 'my_menu');
function my_menu() {
  add_menu_page('dead_title', 'Menu', 'manage_options', 'my-slug', 'render_page');
  add_submenu_page('my-slug', 'T', 'M', 'dead_cap', 'sub', [Admin::class, 'sub']);
  add_meta_box('box', 'dead_title', 'render_box', 'post');
  register_setting('grp', 'opt', ['type'=>'string','sanitize_callback'=>'clean_opt', 'default'=>'dead_default']);
  register_setting('grp', 'opt2', 'clean_opt2');
  add_settings_field('f', 'T', 'render_field', 'pg');
  register_block_type('ns/block', ['render_callback' => 'render_block_x', 'title' => 'dead_title']);
  add_options_page('T','M','c','oslug', function () { closure_target(); });
}
register_activation_hook(__FILE__, 'on_activate');
register_uninstall_hook(__FILE__, 'on_uninstall');
function render_page(){} function render_box(){} function clean_opt(){} function clean_opt2(){} function render_field(){}
function render_block_x(){} function on_activate(){} function on_uninstall(){} function closure_target(){}
function dead_title(){} function dead_cap(){} function dead_default(){} function dead_via_method(){}
class Admin { public static function sub(){} public function add_menu_page($a){} public function use_it(){ $this->add_menu_page('a','b','c','d','dead_via_method'); } }
class W extends WP_Widget { public function widget($a,$i){} public function form($i){} public function update($n,$o){} public function dead_w(){} }
class NotW extends Widget { public function widget($a,$i){} }
add_action('widgets_init', function(){ register_widget('W'); });
"##,
        )],
        &[
            "network::wordpress::add_action(\"admin_menu\") -> my_menu",
            "network::wordpress::add_action(\"widgets_init\") -> handler_at_21",
            "network::wordpress::add_menu_page(\"my-slug\") -> render_page",
            "network::wordpress::add_meta_box(\"box\") -> render_box",
            "network::wordpress::add_options_page(\"oslug\") -> handler_at_11",
            "network::wordpress::add_settings_field(\"f\") -> render_field",
            "network::wordpress::add_submenu_page(\"sub\") -> Admin::sub",
            "network::wordpress::on_activate -> on_activate",
            "network::wordpress::on_uninstall -> on_uninstall",
            "network::wordpress::register_block_type(\"ns/block\") -> render_block_x",
            "network::wordpress::register_setting(\"opt\") -> clean_opt",
            "network::wordpress::register_setting(\"opt2\") -> clean_opt2",
        ],
        &[
            "Admin::add_menu_page",
            "Admin::use_it",
            "NotW::widget",
            "W::dead_w",
            "dead_cap",
            "dead_default",
            "dead_title",
            "dead_via_method",
        ],
    );
}

#[test]
fn hooks_enter_by_the_framework_s_full_class_name() {
    check(
        &[
            (
                "a.php",
                r##"<?php

use Symfony\Component\Form\AbstractType;
use Symfony\Component\Security\Core\Authorization\Voter\Voter;
use Symfony\Component\EventDispatcher\EventSubscriberInterface;
use Illuminate\Contracts\Queue\ShouldQueue;
use Illuminate\Database\Eloquent\Model;
use Illuminate\Database\Eloquent\Factories\Factory;
use Illuminate\Http\Resources\Json\JsonResource;
use Bref\Event\Kafka\KafkaHandler;
use Google\CloudFunctions\FunctionsFramework;
class T extends AbstractType { public function buildForm(){} public function dead_t(){} }
class BaseT extends AbstractType {}
class T2 extends BaseT { public function configureOptions(){} }
class V extends Voter { protected function voteOnAttribute(){} protected function supports(){} private function dead_v(){} }
class S implements EventSubscriberInterface { public static function getSubscribedEvents(){} }
class J implements ShouldQueue { public function handle(){} public function failed(){} public function dead_j(){} }
class M extends Model { protected static function booted(){} protected function casts(){} public function dead_rel(){} public function scopeDead(){} }
class F extends Factory { public function definition(){} public function dead_state(){} }
class R extends JsonResource { public function toArray($r){} public function dead_r(){} }
class K extends KafkaHandler { public function handleKafka($e,$c){} private function dead_k(){} }
FunctionsFramework::typed('fn', 'typed_fn');
function typed_fn(){}
"##,
            ),
            (
                "t.php",
                r##"<?php
namespace App\Tests;
use Vendor\Lib\Test\ApiTestCase;
use Drupal\KernelTests\Core\Entity\EntityKernelTestBase;
class ATest extends ApiTestCase { public function testA(){} }
class DTest extends EntityKernelTestBase { public function testD(){} }
"##,
            ),
        ],
        &[
            "network::aws-lambda::K::handleKafka -> K::handleKafka",
            "network::gcp-functions::typed(\"fn\") -> typed_fn",
            "queue::laravel-queue::J::handle -> J::handle",
            "test::phpunit-vendor -> ATest::testA",
            "test::phpunit-vendor -> DTest::testD",
        ],
        &[
            "F::dead_state",
            "J::dead_j",
            "K::dead_k",
            "M::dead_rel",
            "M::scopeDead",
            "R::dead_r",
            "T::dead_t",
            "V::dead_v",
        ],
    );
}

#[test]
fn classes_named_like_the_framework_s_are_the_tree_s() {
    check(
        &[
            (
                "a.php",
                r##"<?php
namespace App\Model;
interface ShouldQueue {}
interface EventSubscriberInterface {}
abstract class AbstractType {} abstract class Voter {} abstract class Model {} abstract class Factory {} abstract class JsonResource {} abstract class LoadTestCase {}
class T extends AbstractType { public function buildForm(){} }
class V extends Voter { public function voteOnAttribute(){} }
class S implements EventSubscriberInterface { public static function getSubscribedEvents(){} }
class J implements ShouldQueue { public function handle(){} public function failed(){} }
class M extends Model { public static function booted(){} }
class F extends Factory { public function definition(){} }
class R extends JsonResource { public function toArray($r){} }
class Smoke extends LoadTestCase { public function testLoad(){} }
"##,
            ),
            (
                "b.php",
                r##"<?php
namespace App\Uses;
use Symfony\Component\Form\FormBuilderInterface;
use Illuminate\Contracts\Queue\ShouldQueue;
use Illuminate\Database\Eloquent\Model;
use PHPUnit\Framework\TestCase;
class Z { public function deadz(FormBuilderInterface $b){} }
"##,
            ),
        ],
        &[],
        &[
            "F::definition",
            "J::failed",
            "J::handle",
            "M::booted",
            "R::toArray",
            "S::getSubscribedEvents",
            "Smoke::testLoad",
            "T::buildForm",
            "V::voteOnAttribute",
            "Z::deadz",
        ],
    );
}
