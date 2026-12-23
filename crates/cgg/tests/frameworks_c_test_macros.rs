//! C and C++ test and export macros: Catch2, doctest, GoogleTest's own
//! classes and spellings, Criterion, Unity and Linux's `EXPORT_SYMBOL`.
//! Each fixture holds look-alikes that must stay unrooted; both the
//! entries and the dead findings are compared whole.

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

/// Every Catch2 case form, named `<MACRO>_at_<line>`, and the functions
/// `METHOD_AS_TEST_CASE` and `REGISTER_TEST_CASE` name.
#[test]
fn catch2_cases_and_registrations_enter() {
    check(
        &[
            (
                "t/a_test.cpp",
                r##"#include <catch2/catch_test_macros.hpp>
#include <catch2/catch_template_test_macros.hpp>
#include "helpers.hpp"
static int prod() { return 1; }
static int dead_one() { return 2; }
struct Fx { int v; };
TEST_CASE("adds", "[math]") { REQUIRE(prod() == 1); }
TEST_CASE() { helper0(); }
TEST_CASE_METHOD(Fx, "fixture") { helper1(); }
SCENARIO("a scenario") { helper2(); }
SCENARIO_METHOD(Fx, "scen m") { helper2(); }
TEMPLATE_TEST_CASE("tmpl", "[t]", int, float) {
  TestType x{};
  helper3();
}
TEMPLATE_TEST_CASE("one type", "[t]", std::string) { helper4(); }
TEMPLATE_TEST_CASE("tmpl2", "[t]", (std::tuple<int, float>), std::vector<int>) { helper4(); }
TEMPLATE_PRODUCT_TEST_CASE("prod", "[p]", (std::vector, Foo), (int, float)) { helper5(); }
TEMPLATE_TEST_CASE_METHOD(Fx2, "tm", "[c]", int, float) { helper6(); }
TEMPLATE_LIST_TEST_CASE("list", "[l]", MyTypes) { helper7(); }
TEMPLATE_TEST_CASE_SIG("sig", "[s]", ((typename T, int V), T, V), (int, 5), (float, 4)) { helper8(); }
#if 0
TEST_CASE("disabled") { helper_dis(); }
#endif
// TEST_CASE("commented") { helper_dis(); }
static void ordinary() { SECTION("x") { helper0(); } }
static void reg_fn() { helper0(); }
REGISTER_TEST_CASE(reg_fn, "registered", "[r]");
class M { public: void run() { helper0(); } void other() {} };
METHOD_AS_TEST_CASE(M::run, "as method", "[m]")
"##,
            ),
            (
                "t/b_test.cpp",
                r##"#include "common.hpp"
TEST_CASE("through a header") { }
"##,
            ),
            (
                "t/common.hpp",
                r##"#include "external/catch.hpp"
"##,
            ),
            (
                "t/helpers.hpp",
                r##"#pragma once
inline int helper0() { return 0; }
inline int helper1() { return 1; }
inline int helper2() { return 2; }
inline int helper3() { return 3; }
inline int helper4() { return 4; }
inline int helper5() { return 5; }
inline int helper6() { return 6; }
inline int helper7() { return 7; }
inline int helper8() { return 8; }
inline int helper_dis() { return 9; }
"##,
            ),
        ],
        &[
            "test::cpp-test-macros -> M::run",
            "test::cpp-test-macros -> SCENARIO_METHOD_at_11",
            "test::cpp-test-macros -> SCENARIO_at_10",
            "test::cpp-test-macros -> TEMPLATE_LIST_TEST_CASE_at_20",
            "test::cpp-test-macros -> TEMPLATE_PRODUCT_TEST_CASE_at_18",
            "test::cpp-test-macros -> TEMPLATE_TEST_CASE_METHOD_at_19",
            "test::cpp-test-macros -> TEMPLATE_TEST_CASE_SIG_at_21",
            "test::cpp-test-macros -> TEMPLATE_TEST_CASE_at_12",
            "test::cpp-test-macros -> TEMPLATE_TEST_CASE_at_16",
            "test::cpp-test-macros -> TEMPLATE_TEST_CASE_at_17",
            "test::cpp-test-macros -> TEST_CASE_METHOD_at_9",
            "test::cpp-test-macros -> TEST_CASE_at_2",
            "test::cpp-test-macros -> TEST_CASE_at_7",
            "test::cpp-test-macros -> TEST_CASE_at_8",
            "test::cpp-test-macros -> reg_fn",
        ],
        &["M::other", "TEST_CASE_at_23", "dead_one", "ordinary"],
    );
}

/// A commented-out case is no callable; one under `#if 0` is dead.
#[test]
fn a_commented_or_disabled_case_does_not_enter() {
    check(
        &[(
            "a.cpp",
            r##"#include <catch2/catch_test_macros.hpp>
int used() { return 1; }
int off() { return 1; }
// TEST_CASE("line") { off(); }
/* TEST_CASE("block") { off(); } */
#if 0
TEST_CASE("disabled") { off(); }
#endif
TEST_CASE("on") { used(); }
"##,
        )],
        &["test::cpp-test-macros -> TEST_CASE_at_9"],
        &["TEST_CASE_at_7"],
    );
}

/// `TEST_CASE_CLASS` stays unread: the grammar breaks at it.
#[test]
fn doctest_cases_enter_inside_a_suite_too() {
    check(
        &[(
            "a.cpp",
            r##"#include "doctest.h"
int h1() { return 1; } int h2() { return 1; } int h3() { return 1; }
TEST_SUITE("s") {
TEST_CASE("in suite" * doctest::description("x")) { h1(); }
}
TEST_CASE_FIXTURE(Fx, "fx") { h2(); }
TEST_CASE_TEMPLATE("t", T, int, float) { h3(); }
TEST_CASE_TEMPLATE_DEFINE("t2", T, some_id) { h3(); }
TEST_CASE_CLASS("c") { h3(); }
DOCTEST_TEST_CASE("prefixed") { h3(); }
"##,
        )],
        &[
            "test::cpp-test-macros -> DOCTEST_TEST_CASE_at_10",
            "test::cpp-test-macros -> TEST_CASE_FIXTURE_at_6",
            "test::cpp-test-macros -> TEST_CASE_TEMPLATE_DEFINE_at_8",
            "test::cpp-test-macros -> TEST_CASE_TEMPLATE_at_7",
            "test::cpp-test-macros -> TEST_CASE_at_4",
        ],
        &[],
    );
}

/// `TEST_CASE`, `TEST` and `MATCHER` of a file that includes no test
/// library.
#[test]
fn a_macro_named_like_a_library_s_needs_its_header() {
    check(
        &[
            (
                "a.cpp",
                r##"#include "mine.h"
int used() { return 1; }
TEST_CASE("mine") { used(); }
TEST(Mine, one) { used(); }
MATCHER(IsX, "x") { return used(); }
"##,
            ),
            (
                "mine.h",
                r##"#include <cstdio>
#define SOMETHING 1
"##,
            ),
        ],
        &[],
        &["IsX", "TEST", "TEST_CASE_at_3"],
    );
}

#[test]
fn a_test_case_macro_the_file_defines_is_its_own() {
    check(
        &[(
            "a.cpp",
            r##"#define TEST_CASE(n) static void run_block()
int used() { return 1; }
TEST_CASE("mine") { used(); }
"##,
        )],
        &[],
        &["TEST_CASE", "TEST_CASE_at_3"],
    );
}

/// `GTEST_TEST`, `testing::Environment`, a listener, a fixture deriving
/// `Test` through a `using`, and gMock actions and matchers by name: an
/// unused matcher is dead, a used one is not.
#[test]
fn gtest_spellings_environments_listeners_and_using_bases() {
    check(
        &[
            (
                "a.cc",
                r##"#include <gtest/gtest.h>
#include <gmock/gmock.h>
#include "x.h"
using ::testing::Test;
int g1(){return 1;} int g2(){return 1;} int g3(){return 1;} int g4(){return 1;} int g5(){return 1;} int g6(){return 1;}
class Fix : public Test { protected: void SetUp() override { g1(); } void TearDown() override {} void helper_dead() {} };
class NotFix : public my::Test { protected: void SetUp() { } };
class Env : public ::testing::Environment { public: void SetUp() override { g2(); } void TearDown() override {} void dead_env() {} };
class L : public testing::EmptyTestEventListener { void OnTestStart(const testing::TestInfo& i) override { g3(); } void OnTestEnd(const testing::TestInfo& i) override {} void dead_l() {} };
GTEST_TEST(S, one) { g4(); }
GTEST_TEST_F(Fix, two) { g4(); }
TEST(S, three) { EXPECT_THAT(3, IsEven()); EXPECT_CALL(m, Foo()).WillOnce(Bump(3)); }
MATCHER(IsEven, "is even") { return g5() && arg % 2 == 0; }
MATCHER_P(IsMult, n, "mult") { return g5() && arg % n == 0; }
MATCHER_P2(InR, lo, hi, "in range") { return g5(); }
ACTION(Boom) { g6(); }
ACTION_P(Bump, n) { g6(); return n; }
ACTION_TEMPLATE(Tm, HAS_1_TEMPLATE_PARAMS(int, k), AND_1_VALUE_PARAMS(o)) { g6(); }
class MockT : public T { public: MOCK_METHOD(int, Foo, (), (override)); MOCK_METHOD0(Bar, int()); MOCK_CONST_METHOD1(Baz, void(int x)); };
"##,
            ),
            (
                "x.h",
                r##"struct T { virtual int Foo(); };
"##,
            ),
        ],
        &[
            "test::gtest -> GTEST_TEST",
            "test::gtest -> GTEST_TEST_F",
            "test::gtest -> TEST",
            "test::gtest-environment -> Env::SetUp",
            "test::gtest-environment -> Env::TearDown",
            "test::gtest-fixture -> Fix::SetUp",
            "test::gtest-fixture -> Fix::TearDown",
            "test::gtest-listener -> L::OnTestEnd",
            "test::gtest-listener -> L::OnTestStart",
        ],
        &[
            "Boom",
            "Env::dead_env",
            "Fix::helper_dead",
            "InR",
            "IsMult",
            "L::dead_l",
            "NotFix::SetUp",
            "Tm",
        ],
    );
}

/// `Environment` is the tree's own class here.
#[test]
fn a_using_directive_names_testing_test() {
    check(
        &[(
            "a.cc",
            r##"#include <gtest/gtest.h>
using namespace testing;
struct Fix : Test { void SetUp() override {} };
class Environment {};
struct Other : Environment { void SetUp() {} };
"##,
        )],
        &["test::gtest-fixture -> Fix::SetUp"],
        &["Other::SetUp"],
    );
}

#[test]
fn criterion_cases_enter_by_suite_and_case() {
    check(
        &[(
            "t.c",
            r##"#include <criterion/criterion.h>
#include <criterion/parameterized.h>
static int c1(void){return 1;} static int c2(void){return 1;} static void startup(void){ c2(); } static void dead_c(void){}
TestSuite(core, .init = startup);
Test(core, adds) { cr_assert(c1()); }
Test(core, with_opts, .init = startup, .timeout = 3) { c1(); }
ParameterizedTestParameters(core, p) { return cr_make_param_array(int, 0, 0); }
ParameterizedTest(int *x, core, p) { c1(); }
Theory((int a, int b), core, th) { c1(); }
"##,
        )],
        &[
            "test::criterion-c -> core::adds",
            "test::criterion-c -> core::p",
            "test::criterion-c -> core::p_param",
            "test::criterion-c -> core::th",
            "test::criterion-c -> core::with_opts",
        ],
        &["c1", "dead_c"],
    );
}

/// `look.c` has the same names and no `unity.h`.
#[test]
fn unity_cases_and_hooks_enter_where_unity_is_included() {
    check(
        &[
            (
                "look.c",
                r##"void setUp(void) {}
void should_sub(void) {}
void go(void) { RUN_TEST(should_sub); }
"##,
            ),
            (
                "test_a.c",
                r##"#include "unity.h"
static int u1(void){return 1;} 
void setUp(void) { u1(); }
void tearDown(void) {}
void suiteSetUp(void) {}
void should_add(void) { u1(); }
void test_x(void) { u1(); }
void never_run(void) {}
int main(void) { UNITY_BEGIN(); RUN_TEST(should_add); return UNITY_END(); }
"##,
            ),
        ],
        &[
            "test::unity -> setUp",
            "test::unity -> should_add",
            "test::unity -> suiteSetUp",
            "test::unity -> tearDown",
        ],
        &["go", "never_run", "setUp", "should_sub"],
    );
}

#[test]
fn unity_fixture_groups_enter() {
    check(
        &[(
            "t.c",
            r##"#include "unity_fixture.h"
static int f1(void){return 1;} static int f2(void){return 1;} static int f3(void){return 1;}static int f4(void){return 1;}
TEST_GROUP(Led);
TEST_SETUP(Led) { f1(); }
TEST_TEAR_DOWN(Led) { f2(); }
TEST(Led, on) { f3(); }
IGNORE_TEST(Led, off) { f3(); }
TEST_GROUP_RUNNER(Led) { RUN_TEST_CASE(Led, on); f4(); }
"##,
        )],
        &[
            "test::unity -> Led::off",
            "test::unity -> Led::on",
            "test::unity -> TEST_Led_GROUP_RUNNER",
            "test::unity -> TEST_Led_SETUP",
            "test::unity -> TEST_Led_TEAR_DOWN",
        ],
        &[],
    );
}

/// Marked live without an entry node; a commented, disabled or
/// header-less `EXPORT_SYMBOL` exports nothing.
#[test]
fn exported_linux_symbols_are_live() {
    check(
        &[
            (
                "look.c",
                r##"#include "mine.h"
int plain(void) { return 0; }
EXPORT_SYMBOL(plain);
"##,
            ),
            (
                "m.c",
                r##"#include <linux/module.h>
int my_api(void) { return 0; }
EXPORT_SYMBOL(my_api);
int my_gpl(void) { return 0; }
EXPORT_SYMBOL_GPL(my_gpl);
int my_ns(void) { return 0; }
EXPORT_SYMBOL_NS(my_ns, "NS");
int my_nsg(void) { return 0; }
EXPORT_SYMBOL_NS_GPL(my_nsg, NS);
int not_exported(void) { return 0; }
/* EXPORT_SYMBOL(not_exported); */
#if 0
EXPORT_SYMBOL(not_exported2);
#endif
int not_exported2(void) { return 0; }
int modonly(void) { return 0; }
EXPORT_SYMBOL_FOR_MODULES(modonly, "kvm");
"##,
            ),
            (
                "mine.h",
                r##"#define X 1
"##,
            ),
        ],
        &[],
        &["not_exported", "not_exported2"],
    );
}
