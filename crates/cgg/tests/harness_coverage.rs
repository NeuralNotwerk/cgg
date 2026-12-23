//! Tests a framework rule newly enters stay live, but do not open the
//! root-coverage gate on whole-program dead-code categories.

use std::fs;

use assert_cmd::Command;
use tempfile::TempDir;

/// Whether `outer`, which nothing calls, is reported with `inner`, which
/// only `outer` calls. `inner` is a whole-program finding: it appears only
/// where the language's root coverage passes the gate. The three tests of
/// each tree reach most of its code, so the gate opens if they count.
fn gate_opens(name: &str, files: &[(&str, &str)]) -> bool {
    let dir = TempDir::new().unwrap();
    for (rel, body) in files {
        let p = dir.path().join(rel);
        fs::create_dir_all(p.parent().unwrap()).unwrap();
        fs::write(p, body).unwrap();
    }
    let out = Command::cargo_bin("cgg")
        .unwrap()
        .arg(dir.path())
        .args(["--dead-code", "--no-graph", "--dead-code-format", "json"])
        .args(["--dead-code-confidence", "low", "--include-tests"])
        .assert()
        .success();
    let doc: serde_json::Value =
        serde_json::from_slice(&out.get_output().stdout).expect("json");
    let found: Vec<(&str, &str)> = doc["findings"]
        .as_array()
        .unwrap()
        .iter()
        .map(|f| {
            (
                f["qualified_name"].as_str().unwrap(),
                f["category"].as_str().unwrap(),
            )
        })
        .collect();
    assert!(
        found.iter().any(|(q, _)| q.ends_with("outer")),
        "{name}: {found:?}"
    );
    // The tests and what they call are live either way.
    assert!(
        !found.iter().any(|(q, c)| {
            *c == "unreferenced" && !q.ends_with("outer") && !q.ends_with("inner")
        }),
        "{name}: {found:?}"
    );
    found.iter().any(|(q, _)| q.ends_with("inner"))
}

const PHP: &str = "<?php\nfunction u1() {}\nfunction u2() {}\nfunction u3() {}\n\
                   function inner() {}\nfunction outer() { inner(); }\n";
const C: &str = "void u1(void) {}\nvoid u2(void) {}\nvoid u3(void) {}\n\
                 void inner(void) {}\nvoid outer(void) { inner(); }\n";

#[test]
fn tests_that_always_counted_still_open_the_gate() {
    assert!(gate_opens(
        "phpunit",
        &[
            ("src/a.php", PHP),
            (
                "tests/ATest.php",
                "<?php\nuse PHPUnit\\Framework\\TestCase;\n\
                 class ATest extends TestCase {\n\
                 public function testA() { u1(); }\n\
                 public function testB() { u2(); }\n\
                 /** @test */\npublic function it_c() { u3(); }\n}\n",
            ),
        ],
    ));
}

#[test]
fn newly_entered_tests_do_not_open_the_gate() {
    let trees: &[(&str, &[(&str, &str)])] = &[
        (
            "phpunit-vendor",
            &[
                ("src/a.php", PHP),
                (
                    "tests/ATest.php",
                    "<?php\nuse Vendor\\Lib\\Test\\ApiTestCase;\n\
                     use PHPUnit\\Framework\\Attributes\\Group;\n\
                     class ATest extends ApiTestCase {\n\
                     public function testA() { u1(); }\n\
                     public function testB() { u2(); }\n\
                     /** @test */\npublic function it_c() { u3(); }\n}\n",
                ),
            ],
        ),
        (
            "codeception",
            &[
                ("src/a.php", PHP),
                (
                    "tests/ATest.php",
                    "<?php\nuse Codeception\\Test\\Unit;\n\
                     class ATest extends Unit {\n\
                     public function testA() { u1(); }\n\
                     public function testB() { u2(); }\n\
                     public function testC() { u3(); }\n}\n",
                ),
            ],
        ),
        (
            "behat",
            &[
                ("src/a.php", PHP),
                (
                    "features/FeatureContext.php",
                    "<?php\nuse Behat\\Behat\\Context\\Context;\n\
                     class FeatureContext implements Context {\n\
                     /** @Given a */\npublic function a() { u1(); }\n\
                     /** @When b */\npublic function b() { u2(); }\n\
                     /** @Then c */\npublic function c() { u3(); }\n}\n",
                ),
            ],
        ),
        (
            "catch2",
            &[
                ("a.cpp", C),
                (
                    "t.cpp",
                    "#include <catch2/catch_test_macros.hpp>\n\
                     void u1(void); void u2(void); void u3(void);\n\
                     TEST_CASE(\"a\") { u1(); }\n\
                     SCENARIO(\"b\") { u2(); }\n\
                     TEMPLATE_TEST_CASE(\"c\", \"[t]\", int, char) { u3(); }\n",
                ),
            ],
        ),
        (
            "doctest",
            &[
                ("a.cpp", C),
                (
                    "t.cpp",
                    "#include <doctest/doctest.h>\n\
                     void u1(void); void u2(void); void u3(void);\n\
                     TEST_CASE(\"a\") { u1(); }\n\
                     TEST_SUITE(\"s\") {\n\
                     TEST_CASE(\"b\") { u2(); }\n\
                     TEST_CASE(\"c\") { u3(); }\n}\n",
                ),
            ],
        ),
        (
            "gtest-environment",
            &[
                ("a.cpp", C),
                (
                    "t.cpp",
                    "#include <gtest/gtest.h>\n\
                     void u1(void); void u2(void); void u3(void);\n\
                     class E : public ::testing::Environment {\n\
                     void SetUp() override { u1(); }\n\
                     void TearDown() override { u2(); u3(); }\n};\n",
                ),
            ],
        ),
        (
            "unity",
            &[
                ("a.c", C),
                (
                    "t.c",
                    "#include \"unity.h\"\n\
                     void u1(void); void u2(void); void u3(void);\n\
                     void setUp(void) { u1(); }\n\
                     void tearDown(void) { u2(); }\n\
                     static void checks(void) { u3(); }\n\
                     int go(void) { RUN_TEST(checks); return 0; }\n",
                ),
            ],
        ),
        (
            "library_benchmark",
            &[
                (
                    "Cargo.toml",
                    "[package]\nname = \"k\"\nversion = \"0.1.0\"\n",
                ),
                (
                    "src/lib.rs",
                    "pub(crate) fn u1() {}\npub(crate) fn u2() {}\n\
                     pub(crate) fn u3() {}\nfn inner() {}\nfn outer() { inner(); }\n",
                ),
                (
                    "src/b.rs",
                    "use iai_callgrind::library_benchmark;\n\
                     #[library_benchmark]\nfn b1() { crate::u1(); }\n\
                     #[library_benchmark]\nfn b2() { crate::u2(); }\n\
                     #[library_benchmark]\nfn b3() { crate::u3(); }\n",
                ),
            ],
        ),
    ];
    let open: Vec<&str> = trees
        .iter()
        .filter(|(name, files)| gate_opens(name, files))
        .map(|(name, _)| *name)
        .collect();
    assert_eq!(open, Vec::<&str>::new(), "gates opened");
}
