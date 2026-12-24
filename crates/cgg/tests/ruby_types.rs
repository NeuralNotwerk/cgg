//! Ruby receivers typed by what they are built with, and blocks read as the
//! methods of the class they add to (`cgg_resolve::ruby_types`).

use assert_cmd::Command;

/// `caller -> callee confidence`, lowercase and sorted, of the files written.
fn edges(files: &[(&str, &str)]) -> Vec<String> {
    let tmp = tempfile::TempDir::new().unwrap();
    for (name, body) in files {
        std::fs::write(tmp.path().join(name), body).unwrap();
    }
    let r = Command::cargo_bin("cgg")
        .unwrap()
        .arg(tmp.path())
        .args(["-t", "json", "-q", "--jobs", "1"])
        .output()
        .unwrap();
    assert!(r.status.success(), "{}", String::from_utf8_lossy(&r.stderr));
    let doc: serde_json::Value = serde_json::from_slice(&r.stdout).unwrap();
    let mut v: Vec<String> = doc["edges"]
        .as_array()
        .unwrap()
        .iter()
        .map(|e| {
            let n = |k: &str| {
                doc["callables"][e[k].as_str().unwrap()]["qualified_name"]
                    .as_str()
                    .unwrap()
            };
            let c = e["confidence"].as_str().unwrap();
            format!("{} -> {} {c}", n("src"), n("dst")).to_lowercase()
        })
        .collect();
    v.sort();
    v.dedup();
    v
}

fn from<'v>(all: &'v [String], caller: &str) -> Vec<&'v str> {
    let head = format!("{caller} -> ");
    all.iter().filter_map(|e| e.strip_prefix(&head)).collect()
}

const TWO: &str = "class Foo\n  def run; end\n  def self.go; end\nend\n\
                   class Bar\n  def run; end\n  def self.go; end\nend\n";

#[test]
fn an_enclosing_class_is_not_the_receiver_of_a_nested_one() {
    let e = edges(&[(
        "a.rb",
        "class Sel\n  class Null\n    def look; end\n    def self.make; end\n  end\nend\n\
         class U\n  def a; Sel.new.look; end\n  def b; Sel.make; end\n\
         \x20 def c; Sel::Null.new.look; end\n  def d; Sel::Null.make; end\nend\n",
    )]);
    assert_eq!(
        e,
        [
            "u::c -> sel::null::look high",
            "u::d -> sel::null::make high",
        ]
    );
}

#[test]
fn a_concerns_blocks_add_to_the_class_that_includes_it() {
    let e = edges(&[
        (
            "m.rb",
            "module Account::Mappings\n  extend ActiveSupport::Concern\n  class_methods do\n    def map_one; end\n  end\n\
             \x20 included do\n    def inst; end\n  end\n  module ClassMethods\n    def two; end\n  end\nend\n",
        ),
        ("a.rb", "class Account\n  include Account::Mappings\nend\n"),
        (
            "u.rb",
            "class U\n  def t; Account.map_one; Account.two; Account.new.inst; end\nend\n",
        ),
        (
            "hook.rb",
            "module Cfg\n  def self.included(base)\n    base.extend(Opts)\n  end\n  module Opts\n    def opt; end\n  end\nend\n\
             class Z\n  include Cfg\nend\nclass ZZ\n  def r; Z.opt; end\nend\n",
        ),
    ]);
    assert_eq!(
        from(&e, "u::t"),
        [
            "account::mappings::classmethods::two high",
            "account::mappings::inst high",
            "account::mappings::map_one high",
        ]
    );
    assert_eq!(from(&e, "zz::r"), ["cfg::opts::opt high"]);
}

#[test]
fn an_extension_block_adds_to_the_class_around() {
    let e = edges(&[(
        "a.rb",
        "class User\nend\nclass User::Dup < ActiveRecord::AssociatedObject\n  extension do\n    def rev; end\n  end\n\
         \x20 def go; user.rev; end\nend\nclass V\n  def t; User.new.rev; end\nend\n",
    )]);
    assert_eq!(from(&e, "v::t"), ["user::dup::rev high"]);
    // `user` is a convention of the outside base, not a declared method.
    assert_eq!(from(&e, "user::dup::go"), ["user::dup::rev medium"]);
}

#[test]
fn an_empty_subclass_inherits() {
    let e = edges(&[
        (
            "base.rb",
            "class Base\n  def run; end\n  def self.build; end\nend\n",
        ),
        ("mid.rb", "class Mid < Base; end\n"),
        (
            "u.rb",
            "class U\n  def a; Mid.new.run; end\n  def b; m = Mid.new; m.run; end\n  def c; Mid.build; end\nend\n",
        ),
    ]);
    assert_eq!(from(&e, "u::a"), ["base::run high"]);
    assert_eq!(from(&e, "u::b"), ["base::run high"]);
    assert_eq!(from(&e, "u::c"), ["base::build high"]);
}

#[test]
fn a_module_reaches_the_modules_it_includes() {
    let e = edges(&[
        (
            "b.rb",
            "module B\n  def helper; end\nend\nmodule Z\n  def helper; end\nend\n",
        ),
        (
            "a.rb",
            "module A\n  include B\n  def go; helper; end\nend\n",
        ),
        ("c.rb", "class C\n  include A\n  def t; helper; end\nend\n"),
    ]);
    assert_eq!(from(&e, "a::go"), ["b::helper high"]);
    assert_eq!(from(&e, "c::t"), ["b::helper high"]);
}

#[test]
fn values_have_the_class_they_were_built_with() {
    let e = edges(&[
        ("foo.rb", TWO),
        (
            "u.rb",
            "class U\n  K = Foo.new.freeze\n  attr_reader :a\n\
             \x20 def initialize; @a = Foo.new; @m ||= Bar.new; end\n\
             \x20 def ivar; @a.run; end\n  def ivar2; @m.run; end\n  def const; K.run; end\n\
             \x20 def make; Foo.new; end\n  def self.smake; Bar.new; end\n\
             \x20 def res; make.run; end\n  def loc; x = make; x&.run; end\n\
             \x20 def memo; @memo ||= Foo.new; end\n  def res4; memo.run; end\nend\n\
             class W\n  def r; U.new.make.run; end\n  def s; U.smake.run; end\n\
             \x20 def t; U.new.a.run; end\n  def g; U::K.run; end\nend\n",
        ),
    ]);
    for (caller, want) in [
        ("u::ivar", "foo::run high"),
        ("u::ivar2", "bar::run high"),
        ("u::const", "foo::run high"),
        ("u::res", "foo::run high"),
        ("u::loc", "foo::run high"),
        ("u::res4", "foo::run high"),
        ("w::r", "foo::run high"),
        ("w::s", "bar::run high"),
        ("w::t", "foo::run high"),
        ("w::g", "foo::run high"),
    ] {
        let got = from(&e, caller);
        assert!(got.contains(&want), "{caller}: {got:?}");
        assert_eq!(
            got.iter().filter(|t| t.contains("::run ")).count(),
            1,
            "{caller}: {got:?}"
        );
    }
}

/// What several assignments, returns or a rebinding leave open is unknown.
#[test]
fn a_value_of_two_classes_is_unknown() {
    let e = edges(&[
        ("foo.rb", TWO),
        (
            "u.rb",
            "class U\n  attr_accessor :dep\n  def initialize; @dep = Foo.new; @z = Foo.new; end\n\
             \x20 def swap; @z = Bar.new; end\n  def a; @z.run; end\n\
             \x20 def early; return Bar.new if @x; Foo.new; end\n  def b; early.run; end\n\
             \x20 def c; [1].each { |x| x.run }; end\n  def d; dep.run; end\n\
             \x20 def over; Foo.new; end\n  def e; over.run; end\nend\n\
             class Sub < U\n  def over; Bar.new; end\nend\n\
             class T\n  def r; u = U.new; u.dep = Bar.new; Sub.new.over.run; end\nend\n",
        ),
    ]);
    for caller in ["u::a", "u::b", "u::c", "u::d", "u::e"] {
        let got = from(&e, caller);
        assert!(
            !got.iter().any(|t| t.contains("::run high")),
            "{caller}: {got:?}"
        );
    }
    assert!(from(&e, "t::r").contains(&"bar::run high"));
}

#[test]
fn a_nested_constant_hides_the_top_level_one_only_in_its_scope() {
    let e = edges(&[(
        "a.rb",
        "class Result\n  def ok; end\nend\nmodule App\n  class Result\n    def ok; end\n  end\n\
         \x20 class Client\n    def go; Result.new.ok; end\n    def top; ::Result.new.ok; end\n  end\nend\n\
         class App::Late\n  def go; Result.new.ok; end\nend\n",
    )]);
    assert_eq!(from(&e, "app::client::go"), ["app::result::ok high"]);
    assert_eq!(from(&e, "app::client::top"), ["result::ok high"]);
    // `class App::Late` does not open `App`.
    assert_eq!(from(&e, "app::late::go"), ["result::ok high"]);
}

#[test]
fn class_and_instance_methods_of_one_name_are_told_apart() {
    let e = edges(&[(
        "a.rb",
        "class Foo\n  def initialize(a); end\n  def self.build; new(1); end\n  def again; self.class.new(2); end\n\
         \x20 class << self\n    def only; end\n  end\n  def only; one; end\n  def one; end\nend\n\
         class U\n  def t; Foo.new(1).only; end\nend\n",
    )]);
    assert_eq!(from(&e, "foo::build"), ["foo::initialize high"]);
    assert_eq!(from(&e, "foo::again"), ["foo::initialize high"]);
    assert_eq!(from(&e, "u::t"), ["foo::initialize high", "foo::only high"]);
}

#[test]
fn the_method_order_is_rubys() {
    let e = edges(&[(
        "a.rb",
        "module Pre\n  def hi; end\nend\nclass R\n  prepend Pre\n  def hi; end\nend\n\
         class Base\n  def say; end\nend\nmodule Loud\n  def say; end\nend\n\
         class Kid < Base\n  include Loud\n  def say; super; end\nend\n\
         class D\n  delegate :hi, to: :r\n  alias_method :hey, :own\n  def r; R.new; end\n  def own; end\nend\n\
         class U\n  def t; R.new.hi; end\n  def d; D.new.hi; D.new.hey; end\nend\n",
    )]);
    assert_eq!(from(&e, "u::t"), ["pre::hi high"]);
    assert_eq!(from(&e, "kid::say"), ["loud::say high"]);
    assert_eq!(from(&e, "u::d"), ["d::own high", "pre::hi high"]);
}

#[test]
fn a_struct_with_a_block_is_a_class() {
    let e = edges(&[(
        "a.rb",
        "Pt = Struct.new(:x, :y) do\n  def dist; norm; end\n  def norm; end\nend\n\
         class U\n  def t; Pt.new(1, 2).dist; end\nend\n",
    )]);
    assert_eq!(e, ["pt::dist -> pt::norm high", "u::t -> pt::dist high"]);
}

/// `initialize` of a base in another namespace is the class's own; a module
/// outside the tree prepended to it may answer first.
#[test]
fn a_constructor_is_the_one_the_class_inherits() {
    let e = edges(&[
        (
            "base.rb",
            "module Other\n  class Base\n    def initialize(a); end\n  end\nend\n\
             class Pre\n  prepend Outside::Enc\n  def initialize(a); end\nend\n",
        ),
        (
            "kid.rb",
            "module Lib\n  class Kid < Other::Base; end\nend\nclass PKid < Pre; end\n",
        ),
        (
            "u.rb",
            "class U\n  def a; Lib::Kid.new(1); end\n  def b; PKid.new(1); end\nend\n",
        ),
    ]);
    assert_eq!(from(&e, "u::a"), ["other::base::initialize high"]);
    assert_eq!(from(&e, "u::b"), ["pre::initialize medium"]);
}

#[test]
fn a_spec_that_reopens_a_class_does_not_change_the_program() {
    let e = edges(&[
        ("foo.rb", TWO),
        (
            "store.rb",
            "class Store\n  attr_accessor :dep\n  def initialize; @dep = Foo.new; @log = Foo.new; end\n\
             \x20 def a; @log.run; end\n  def b; dep.run; end\n  def c; extra; end\nend\n",
        ),
        (
            "store_spec.rb",
            "class Store\n  def swap; @log = Bar.new; end\n  def extra; end\nend\n\
             describe Store do\n  it('x') { s = Store.new; s.dep = Bar.new; s.a }\nend\n",
        ),
    ]);
    assert_eq!(from(&e, "store::a"), ["foo::run high"]);
    assert_eq!(from(&e, "store::b"), ["foo::run high"]);
}
