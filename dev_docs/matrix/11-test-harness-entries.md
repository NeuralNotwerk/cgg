# 11. Test harness entries

> **Re-checked against 0.17.0 (2026-12-08).** Still 86 `TrustKind::Test` rules (`grep -c 'kind: TrustKind::Test' rules.rs`; the only rule added since 0.15.1, `nestjs-middleware`, is `network`). `is_test_name` and `classify_test_file` have no QL arm. Added the QL row (49th language, 0.17.0) from fixture `target/scratch/docs-fx2/m06-11/ql11` (cgg 0.17.0, `--dead-code`): in `test/query-tests/T.ql` the uncalled `unusedTest` is not a finding while `lib/L.qll`'s `unusedLib` is, and `test_thing` is a `builtin:test-name` root. No other row was re-run at 0.17.0.
>
> **Re-checked against 0.15.1 (2026-12-04).** 86 `TrustKind::Test` rules now (65 at 0.13.3). New since 0.13.3: apex-test; bash shunit2, bats; c and cpp ztest; cpp qtest, boost-test; csharp and fsharp reqnroll; go testify-suite; haskell quickcheck, hedgehog; lua busted; nix nixos-test; php pest; python behave, pytest-bdd, cocotb; rust kani; scala zio-test; vhdl vunit. Fixtures `target/scratch/matrix-audit/m11/t1` (bats, busted, quickcheck, Catch2, PHP closures), `m12/*` and `target/scratch/matrix-apply/apx` (Apex). Rows changed: rust, python, c, cpp, csharp, bash, lua, php, scala, haskell, nix, vhdl, plus the new apex and sql rows. Still unverified at 0.15.1: a Pest closure in a file with Pest evidence being entered, the fully-qualified PHP `#[\…\Test]` fix by fixture, HUnit/`*-discover`, `lib.runTests`, the erlang row (not re-run), and every cell not named above; the "Rule inventory" table below is the 0.11.0 snapshot and was not regenerated.
>
> **Earlier note (0.13.3, 2026-11-25).** Written against 0.11.0. Re-verified with fixtures (`scratchpad/matrix-docs/m11/{js,jsg,gt,kt,sw,rs,gv,ps,pl}`, `cgg -t json --dead-code [--include-tests]`): the JS/TS, C++, C, Kotlin, Groovy, Rust, Perl and PowerShell rows, plus the Swift swift-testing gap (still open). The File-name column was re-checked against `classify_test_file` (testfile.rs:78-163), the Builtin-name column against `is_test_name` (roots.rs:1133-1160), and the rule list against `rules.rs` (65 `TrustKind::Test` rules at 0.13.3). Cells and gaps not mentioned in that list were not re-run; the evidence index at the end describes the 0.11.0 runs.

This category covers how cgg recognises the code that a test, benchmark or fuzz runner calls, as opposed to code the tree itself calls. A runner calls test cases, fixture hooks and data providers by convention: by annotation (`@Test`, `#[test]`, `[Fact]`), by base class (`unittest.TestCase`, `XCTestCase`), by name pattern (`Test*`, `*_test`), or by a registration DSL (`it(...)`, `test "x" do`). cgg has five mechanisms for this:

1. **Harness rules of kind `test`** (`TrustKind::Test` in `crates/cgg-core/src/frameworks/rules.rs`; 53 of them at 0.11.0, 65 at 0.13.3, 86 at 0.15.1). An enumerating rule mints one node per harness, `<framework-entry>::test::<id>`, with an `entry` edge to each case. A rule with no matchers is "detect-only": it reports a `gap` and roots nothing.
2. **Test-class members as roots** (`TEST_CLASS_MEMBERS_ARE_ROOTS`). This applies to Python, PHP and Ruby only.
3. **Built-in dead-code test roots**: the attribute list `TEST_ATTRS` (`crates/cgg-resolve/src/deadcode/roots.rs:211-225`) and the name list `is_test_name` (roots.rs:975-989).
4. **Test-file classification** (`classify_test_file`, `crates/cgg-core/src/testfile.rs:50-134`). It works by file name, by language layout, and by the generic `TEST_DIRS` directory list.
5. **In-file `TestRole` tagging** by the plugin (`PluginSignals::test_defs`). Only Go, Python and Rust declare it (go.rs:42, python.rs:50, rust.rs:44).

`--no-test-entries` turns every harness node into root marks for every language. It is a generic CLI behaviour (CLAUDE.md, phase 6), so it is not a column.

## Legend

| Mark | Meaning |
| --- | --- |
| ✅ | full: the capability works for the language's mainstream harness(es) |
| 🟡 | partial: works for some forms, over-broad, detect-only, or works by accident |
| ⬜ | none: the language has the concept and cgg does not support it |
| — | n/a: the concept does not exist in the language (or the language has no tests) |

Columns:

- **Harness node**: ✅ means an enumerating kind-`test` rule mints `<framework-entry>::test::<id>`. 🟡 means only a detect-only gap rule exists. ⬜ means no rule exists.
- **Annot.**: harness-rule cases selected by an annotation or attribute.
- **Base type**: harness-rule cases selected by a test base class (followed transitively, `find_in_base_chain`, frameworks/mod.rs:893).
- **Name pattern**: harness-rule cases selected by a name pattern (`prefix*` / `*suffix` / exact name). Name-only rules are gated to a test file or a file importing the harness (frameworks/mod.rs:1009-1021).
- **Hooks**: setup and teardown, before and after, and suite callbacks.
- **Bench/fuzz**: benchmark and fuzz harnesses.
- **Data src**: data-provider members that are named by string, `nameof` or a type (`member_sources_for`).
- **Class members**: other members of a test class become test roots (`TEST_CLASS_MEMBERS_ARE_ROOTS`).
- **Builtin attr**: a `builtin:test-attr` root from `TEST_ATTRS`. It needs the plugin to capture attributes.
- **Builtin name**: a `builtin:test-name` root from `is_test_name`. ✅ means a language-specific arm. 🟡 means the generic `test_`/`Test` default arm, or an over-broad arm.
- **File name**: a language-specific test-file name rule (testfile.rs:76-119).
- **Dir/layout**: classification by the generic `TEST_DIRS` (testfile.rs:36-46, 125-131) or a language layout (`src/test/`, Rust `tests/`/`benches/`).
- **TestRole**: in-file `TestRole` tagging (`test_defs`).
- **DSL bodies**: test bodies written as DSL blocks or closures (`it(...)`, `test "x" do`, `TEST_CASE("x")`) get a caller. ✅ means their calls are attributed to a test callable.

## The matrix

| Language | Harness node | Annot. | Base type | Name pattern | Hooks | Bench/fuzz | Data src | Class members | Builtin attr | Builtin name | File name | Dir/layout | TestRole | DSL bodies | Notes (most important gap) |
| --- | --- | --- | --- | --- | --- | --- | --- | --- | --- | --- | --- | --- | --- | --- | --- |
| rust | ✅ cargo-test, cargo-bench, kani (0.14.0) | ✅ last segment + `*_test` | — | — (deliberately off, roots.rs:986) | — | 🟡 `#[bench]` and kani proof harnesses; criterion gap, no cargo-fuzz (no `fuzz_target` in rules.rs) | — | — | ✅ | — (attribute-driven) | — | ✅ `tests/`, `benches/` | ✅ `#[cfg(test)]` items (0.11.1) | 🟡 `proptest!{}` not expanded | Fixed in 0.11.1: items under `#[cfg(test)]` (outer, `all(test,…)`, `#![cfg(test)]`, nested modules) are test code (fixture `rs`: `tests::test_helper` is hidden unless `--include-tests`). Remaining: criterion gap-only, no cargo-fuzz, `proptest!{}` not expanded |
| python | ✅ py-unittest, py-unittest-module, pytest, behave, pytest-bdd, cocotb (0.14.0) | 🟡 `@pytest.fixture` only | ✅ TestCase family, Django/DRF test cases | ✅ `test*`, xunit hooks | ✅ setUp/xunit hooks, `setUpTestData`, `setUpModule`/`tearDownModule`/`load_tests`, conftest and plugin `pytest_*` hooks (P0/P1 round) | ⬜ pytest-benchmark, atheris | ⬜ `indirect=True`, fixtures-by-param | ✅ | 🟡 `pytest.mark` only | ✅ `test_*`, setUp, tearDown | ✅ `test_*.py`, `*_test.py`, conftest | ✅ | ✅ | — | `pytest11` entry-point plugins and `indirect=True` parametrize targets are not rooted (`pytest` gap) |
| kivy | — | — | — | — | — | — | — | — | — | — | — | — | — | — | No test concept in KV markup. Tests are Python. |
| javascript | ✅ jest, vitest, mocha, node-test, playwright, js-test-globals (0.11.1) | — | — | — | ✅ `beforeEach`/`afterAll`… registrars | 🟡 vitest `bench` only | — | — | — | 🟡 default arm | ✅ (`.spec.mjs`/`.cjs` added 0.11.1) | ✅ | ⬜ | ✅ `describe`/`it`/`test` callbacks are `handler_at_<line>` closures entered by the harness (fixture `js`) | Fixed in 0.11.1: the harness is chosen per file (imported harness, else the tree's globals harness, else `js-test-globals`; fixture `jsg`). Verbs gate only test files. Still no ava/jasmine/cypress rule |
| typescript | ✅ jest, vitest, mocha, node-test, playwright, js-test-globals (0.11.1) | — | — | — | ✅ registrars | 🟡 vitest `bench` only | — | — | — | 🟡 default arm | ✅ (`.test.mts/.cts`, `.spec.mts/.cts/.mjs/.cjs` added 0.11.1) | ✅ | ⬜ | ✅ as JS (fixture `jsg`, `.ts`) | Same as JS (fixed in 0.11.1) |
| go | ✅ go-testing | — | — | ✅ `Test*`/`Benchmark*`/`Fuzz*`/`Example*`/`TestMain`, gated | ✅ `TestMain` | ✅ Benchmark/Fuzz | — | — | — | ✅ `go test`'s rule since 0.11.1 (`Testing`, `FuzzyMatch` no longer rooted); still ungated by file | ✅ `_test.go` | ✅ | 🟡 `Test_under` untagged | ✅ `t.Run` closures attributed to the test | Stale gap text (rules.rs go-testing) still says Benchmark/Fuzz/Example are not root-marked |
| java | ✅ junit, testng, jmh, caliper, cucumber, junit-sources | ✅ | ✅ JUnit 3 `TestCase` | ✅ JUnit 3 `test*` (base-gated) | ✅ | 🟡 JMH, Caliper; no Jazzer `@FuzzTest` | ✅ MethodSource, ArgumentsSource, `@Parameters` | ⬜ (deliberate) | ✅ `Test` | 🟡 default arm, ungated | ✅ `*Test`/`*Tests`/`*IT.java` | ✅ `src/test/` | ⬜ | — | `@Nested`, `@RunWith(Parameterized)`, `@ExtendWith` gap-only (junit-params) |
| kotlin | ✅ junit, junit-sources, testng, jmh, caliper, cucumber (twins added 0.11.1) | ✅ | ✅ JUnit 3 `TestCase` (0.11.1) | ✅ `test*` (base-gated, 0.11.1) | ✅ | 🟡 JMH, Caliper | ✅ `@MethodSource` provider rooted by `junit-sources` (fixture `kt`, 0.11.1) | ⬜ (deliberate) | ✅ `Test` | 🟡 default arm | ✅ `*Test.kt`/`*Tests.kt` | 🟡 `src/test/` yes, `androidTest/` no | ⬜ | ⬜ Kotest/Spek lambdas | Fixed in 0.11.1 (Kotlin twins of the Java rules). Remaining: Kotest/Spek, `androidTest/` layout |
| c | ✅ ztest (0.14.0), libfuzzer (0.11.1) | — | — | 🟡 ztest; Unity/cmocka/Check/CUnit/Criterion have no rule | ⬜ | 🟡 libFuzzer `LLVMFuzzerTestOneInput` + hooks (0.11.1) | — | — | 🟡 Criterion `Test` through `builtin:test-attr` | 🟡 default arm | ✅ `*_test.c`, `test_*`, `*_unittest.*` | ✅ | ⬜ | 🟡 Criterion `Test(s, t)` and Unity `TEST(g, t)` bodies are named callables since 0.14.0 (`C_FN_DEFINING_MACROS`), but no harness rule enters them (Unity `g::t` is not rooted at all) | No Unity/cmocka/Check/CUnit/Criterion rule |
| cpp | ✅ gtest, gtest-fixture, libfuzzer (0.11.1), qtest, boost-test, ztest (0.14.0); cpp-test-macros gap-only | — | ✅ `testing::Test`/`TestWithParam` (gtest-fixture) | ✅ `TEST`/`TEST_F`/`TEST_P`/`TYPED_TEST`/`TYPED_TEST_P`, case-sensitive | ✅ `SetUp`/`TearDown`/suite hooks | 🟡 libFuzzer yes; Google Benchmark no | ⬜ `TEST_P` instantiation | ⬜ | — | 🟡 default arm | ✅ as C | ✅ | ⬜ | 🟡 gtest entered; Catch2/doctest bodies are callables (`TEST_CASE_at_<line>`, doctest `TEST_CASE_TEMPLATE`/`TEST_CASE_FIXTURE`, 0.14.0; fixture `m11/t1`) but not entered | Fixed in 0.11.1: fixture `gt` enters `TEST`, `TEST_F`, `Fix::SetUp` and `LLVMFuzzerTestOneInput`. Catch2/doctest (`cpp-test-macros`) still gap-only, so their bodies are unrooted |
| csharp | ✅ xunit, nunit-runner, mstest, benchmarkdotnet, xunit-data, reqnroll (0.14.0) | ✅ | — | — | ✅ | ✅ BenchmarkDotNet (fuzz ⬜) | 🟡 MemberData, ClassData, TestCaseSource yes; parameter `[ValueSource]` no (fixture `cs`) | ⬜ (deliberate) | ✅ `Test`/`Fact`/`Theory`/`TestMethod` | 🟡 default arm (`TestConnection()` is rooted) | ✅ `*Test.cs`/`*Tests.cs` | 🟡 `.Tests` project dirs not classified | ⬜ | — | xUnit class ctor and `IClassFixture<T>` not rooted (static constructors are lifecycle roots since 0.15.0) |
| bash | ✅ shunit2, bats (0.14.0) | — | — | ✅ shunit2 `test*` | ❔ | — | — | — | — | 🟡 `test_bar` rooted by the default arm | ✅ `_test.sh` (0.11.1), `.bats`, `setup_suite.bash` (0.14.0) | ✅ (fixture `gd`) | ⬜ | ✅ bats `@test` blocks are `handler_at_<line>` callables entered by `bats` (fixture `m11/t1`) | `.bats`, the `bats` shebang and `PKGBUILD` are detected since 0.14.0 |
| ruby | ✅ minitest | — | ✅ Minitest/Test::Unit/ActiveSupport | ✅ `test_*` | ✅ setup/teardown | ⬜ benchmark-ips | — | ✅ | — | ✅ `test_*` | ✅ `_spec.rb`, `_test.rb` | ✅ | ⬜ | ⬜ RSpec `it`, AS `test "x" do` | RSpec is gap-only |
| swift | ✅ xctest | ⬜ swift-testing `@Test`/`@Suite` gap-only | ✅ `XCTestCase` (transitive) | ✅ `test*` | 🟡 class and instance `setUp` not told apart | ⬜ `measure {}` | — | ⬜ (deliberate) | ⬜ attributes not captured (fixture `sw`: `addition` reported) | 🟡 default arm | ✅ `*Tests.swift`/`*Test.swift` | ✅ | ⬜ | ⬜ Quick/Nimble | swift-testing `@Test` functions are reported dead |
| lua | ✅ busted (0.14.0) | — | — | 🟡 busted registrars; LuaUnit no rule | ❔ | ⬜ | — | — | — | 🟡 default arm (LuaUnit `testFoo` no) | ✅ `_spec.lua`/`_test.lua` (0.11.1) | ✅ | ⬜ | ✅ busted `describe`/`it` closures are `handler_at_<line>` callables (fixture `m11/t1`: `<framework-entry>::test::busted -> handler_at_2`) | LuaUnit has no rule |
| php | ✅ phpunit | 🟡 `#[Test]`; fully qualified attribute not matched | 🟡 direct base yes; method-less intermediate base no | ✅ `test*` | ✅ setUp family | ⬜ phpbench | ⬜ `#[DataProvider]`/`@dataProvider` | ✅ | unverified (`Test` is in TEST_ATTRS; PHP attributes are captured) | 🟡 default arm | ✅ `*Test.php` | ✅ | ⬜ | 🟡 a `pest` rule (registrars `test`, `it`, `describe`, hooks, `dataset`; detect `Pest` or `tests/Pest.php`, 0.14.0) mints closures `handler_at_<line>`; in a file without Pest evidence the closure is minted but not entered (fixture `m11/t1`); with evidence unverified | DataProvider targets not rooted (kept live by the class-member root); no Behat/Codeception. The fully qualified `#[\…\Test]` miss is fixed by the 0.14.0 last-segment match (code only) |
| dart | 🟡 flutter-test gap-only | ⬜ `@isTest` | — | ⬜ | ⬜ `setUp(...)` | ⬜ | — | — | ⬜ | 🟡 default arm | ✅ `_test.dart` | ✅ | ⬜ | 🟡 closures folded into `main()` (calls reach, tests are not nodes) | No harness node. A test file's `main` is rooted as a program entry. |
| scala | 🟡 zio-test enumerates (0.14.0); scalatest, specs2 gap-only | ⬜ no JUnit rule for Scala (Java has one) | ⬜ `AnyFunSuite`/`Specification` | ⬜ | ⬜ beforeAll/afterEach | ⬜ JMH | — | ⬜ | ✅ `@Test` (fixture f3) | 🟡 default arm | ✅ `*Spec.scala`/`*Test.scala` | ✅ `src/test/` | ⬜ | ⬜ class-body `test("x"){}` | ScalaTest class-body tests belong to no callable |
| hcl | ⬜ | — | — | ⬜ `run "x" {}` | — | — | — | — | — | — | ✅ `.tftest.hcl` (0.11.1) | ✅ by code (generic) | ⬜ | ⬜ | No `terraform test` rule |
| zig | 🟡 zig-test gap-only | — | — | — | — | ⬜ `std.testing.fuzz` | — | — | — | 🟡 default arm | ✅ `_test.zig` (0.11.1) | ✅ | ⬜ | ⬜ `test "x" {}` not callables | Callees of test blocks are credited as **production** `toplevel:invocation` roots |
| objc | ✅ xctest | — | ⬜ no `XCTestCase` base check (Swift has one) | ✅ `test*` | 🟡 `+setUp`/`-setUp` not told apart | ⬜ `measureBlock:` | — | ⬜ | — | 🟡 default arm | ✅ `*Test(s).m(m)` (0.11.1) | ✅ | ⬜ | ⬜ Kiwi/Specta | `test*` in any class of an XCTest-importing file is entered |
| r | 🟡 testthat gap-only | — | — | ⬜ | ⬜ | ⬜ bench/microbenchmark | — | — | — | 🟡 default arm | ✅ `test-*`/`test_*` (0.11.1) | ✅ | ⬜ | ⬜ `test_that` blocks | Calls inside `test_that` make nothing live cross-file |
| groovy | ✅ spock (0.11.1) | ⬜ no JUnit rule for Groovy | ✅ `Specification` | ✅ string-named feature methods (`string-named` attribute) | ✅ setup/cleanup/setupSpec/cleanupSpec | ⬜ | — | ⬜ | ✅ `@Test` (fixture f9) | 🟡 default arm (`testFoo` no) | ✅ `*Spec`/`*Test(s).groovy` (0.11.1) | ✅ `src/test/` | ⬜ | ✅ feature methods `def "…"()` are callables (0.11.1) | Fixed in 0.11.1 (fixture `gv`: `FooSpec.adds numbers` and `setup` entered by spock). No JUnit rule for Groovy |
| julia | 🟡 julia-test gap-only | — | — | ⬜ | — | ⬜ BenchmarkTools | — | — | — | 🟡 default arm | ✅ `runtests.jl` (0.11.1) | ✅ | ⬜ | ⬜ `@testset` at top level has no caller | `@testset`/`@test` not enumerated |
| perl | 🟡 test-more gap-only | ⬜ Test::Class `: Test` | ⬜ Test::Class base | ⬜ | ⬜ | ⬜ | — | ⬜ | ⬜ | 🟡 default arm | ✅ `.t` (0.11.1) | 🟡 `t/` missing from TEST_DIRS (fixture `gd`) | ⬜ | ⬜ `subtest` | Fixed in 0.11.1: `t/*.t` files are test code by name (fixture `pl`). No Test::More/Test::Class harness node |
| elixir | ⬜ | — | — | ⬜ | ⬜ `setup` | ⬜ | — | — | — | 🟡 default arm | ✅ `_test.exs` | ✅ | ⬜ | ⬜ `test "x" do`; qualified calls inside make nothing live | No ExUnit rule |
| erlang | ✅ eunit, common-test | — | — | ✅ `*_test`/`*_test_` (arity unchecked) | ✅ CT `init_per_*`/`end_per_*`/`all` | ⬜ | — | — | — | 🟡 default arm (`_test` suffix not used) | ✅ `_SUITE.erl`, `_tests.erl` | ✅ | ⬜ | 🟡 CT testcases named in `all/0` not entered | Common Test cases are not entered; both gap texts are stale |
| fortran | ⬜ | ⬜ pFUnit `@test` (`.pf` undetected) | — | ⬜ test-drive registration | ⬜ | — | — | — | — | 🟡 default arm (fixture `gd`: `test_a` rooted) | ⬜ | ✅ (fixture `gd`) | ⬜ | — | No pFUnit/test-drive rule |
| clojure | 🟡 clojure-test gap-only | — | — | ⬜ | ⬜ `use-fixtures` | — | — | — | — | 🟡 default arm (kebab names never match) | ✅ `_test.clj(s/c)` (0.11.1) | ✅ | ⬜ | ⬜ `deftest` not a definition | `deftest` bodies are absent from the graph |
| haskell | ✅ hspec, tasty, quickcheck, hedgehog (0.14.0) | — | — | ✅ exact `spec`/`tests`, import-gated | — | ⬜ criterion/gauge | — | — | — | 🟡 default arm (`prop_*` no) | ✅ `*Spec`/`*Test(s).hs` (0.11.1) | ✅ | ⬜ | ✅ `it`/`describe` calls attributed to `spec` | QuickCheck `prop_*` entered since 0.14.0 (fixture `m11/t1`: `<framework-entry>::test::quickcheck -> Props.prop_rev`); HUnit and `*-discover` not checked |
| ocaml | 🟡 alcotest gap-only | — | — | ⬜ | — | ⬜ Crowbar | — | — | ⬜ `let%test` | 🟡 default arm (fixture `gd`) | ⬜ | ✅ (fixture `gd`) | ⬜ | ⬜ ppx_inline_test/ppx_expect | Alcotest cases not enumerated |
| powershell | 🟡 pester gap-only | — | — | ⬜ | ⬜ BeforeAll/BeforeEach | — | — | — | — | — (0.11.1: `Test-*` is never a test name) | ✅ `*.Tests.ps1` (0.11.1) | ✅ | ⬜ | ⬜ `Describe`/`It` (callees credited via toplevel) | Fixed in 0.11.1: `Test-Thing` is no longer a `builtin:test-name` root (fixture `ps`). Pester `Describe`/`It` still gap-only |
| solidity | ⬜ | — | — | ⬜ Foundry `test*`/`testFuzz_*`/`invariant_*` | ⬜ `setUp` (only as public) | ⬜ `testFuzz_*` | — | ⬜ internal helpers of test contracts | — | 🟡 default arm | ✅ `.t.sol` (0.11.1) | ✅ | ⬜ | — | Foundry tests are rooted only through `solidity-public` |
| fsharp | ✅ fsharp-nunit (NUnit + xUnit attributes) | ✅ (fixture `fs`) | — | — | ✅ SetUp/TearDown | ⬜ benchmarkdotnet is C#-only | ⬜ `TestCaseSource` provider by string | ⬜ | ✅ by code (attributes `full`, fixture `fs`) | 🟡 default arm | ⬜ | ✅ | ⬜ | ⬜ Expecto `testCase` values | Expecto is gap-only; unattributed fixture members are reported |
| starlark | ⬜ | — | — | ⬜ `analysistest.make`/`unittest.make` | — | — | — | — | — | 🟡 default arm | ⬜ `_test.bzl` | ✅ (fixture `gd`) | ⬜ | — | No Bazel test rule |
| cmake | ⬜ | — | — | ⬜ `add_test` | — | — | — | — | — | 🟡 default arm | ⬜ | ✅ by code (generic); unverified by fixture | ⬜ | — | CTest `add_test` not recognised |
| nix | ✅ nixos-test (0.14.0) | — | — | ❔ `lib.runTests` not checked | — | — | — | — | — | 🟡 default arm | ⬜ | ✅ by code (generic) | ⬜ | ⬜ `nixosTest` `testScript` (Python) | `lib.runTests` not checked |
| verilog | ⬜ | — | — | ⬜ UVM/SVUnit | — | — | — | ⬜ UVM `uvm_test` classes | — | 🟡 default arm (`tb_*`/`*_tb` no) | ⬜ `*_tb.v`/`tb_*.sv` | ✅ by code (generic) | ⬜ | — | Testbench naming `tb_*` not recognised |
| vhdl | ✅ vunit (0.14.0) | — | — | ❔ VUnit `run("x")` | — | — | — | — | — | 🟡 default arm | ⬜ `tb_*.vhd` | ✅ by code (generic) | ⬜ | ⬜ VUnit `run` branches | Port-less testbench entities not rooted |
| asm | — | — | — | — | — | — | — | — | — | — | — | ✅ by code (generic) | — | — | No test concept |
| smithy | ⬜ | ⬜ `@httpRequestTests`/`@httpResponseTests` traits skipped (smithy.rs:205) | — | — | — | — | — | — | — | — | — | ✅ by code (generic) | — | — | Protocol-test traits not entries |
| proto | — | — | — | — | — | — | — | — | — | — | — | — | — | — | No test constructs |
| graphql | — | — | — | — | — | — | — | — | — | — | — | — | — | — | No test constructs |
| openapi | — | — | — | — | — | — | — | — | — | — | — | — | — | — | No test constructs |
| asyncapi | — | — | — | — | — | — | — | — | — | — | — | — | — | — | No test constructs |
| lean | ⬜ | ⬜ `@[test]` captured as a string, not rooted | — | ⬜ | — | ⬜ Plausible | — | — | ⬜ `@[test]` does not match `test` | 🟡 default arm | ⬜ | ✅ by code (generic) | ⬜ | ⬜ `#guard`/LSpec | No test rules (`lean-ffi` and `lean-attributes` exist, neither for tests) |
| apex | ✅ apex-test (0.15.0) | ✅ `@IsTest` (fixture `matrix-apply/apx`: `<framework-entry>::test::apex-test -> AcctCtlTest.testNames`) | — | — | ❔ `@TestSetup` | — | — | ❔ | ❔ | 🟡 default arm | — (generic `TEST_DIRS` only) | ✅ by code (generic) | ⬜ | — | `@IsTest` classes are recognised through the rule, not by file name |
| sql | ⬜ | — | — | ⬜ tSQLt/pgTAP | — | — | — | — | — | 🟡 default arm | ⬜ | ✅ by code (generic) | ⬜ | — | No SQL test rule |
| ql | ⬜ | — | ⬜ inline-expectation tests (`import utils.test.InlineExpectationsTest`, then `import MakeTest<Impl>` with `Impl` implementing `TestSig`; 211 `.ql` files of corpus `ql-codeql` import that library) are not recognised | — | — | — | — | — | — | 🟡 default arm (fixture `ql11`: `test_thing` rooted) | ⬜ (a CodeQL test is a query beside an `.expected` file, which cgg does not read) | ✅ generic `TEST_DIRS` (fixture `ql11`: `test/query-tests/T.ql` is test code) | ⬜ | — | No rule; CodeQL query tests and inline-expectation tests are not entries (`dev_docs/languages/ql.md` §11) |

### Summary counts (from the matrix)

*At 0.11.0. At 0.17.0 the count is 24 of 49: QL (0.17.0) has no harness rule. At 0.15.1, 24 of 48 languages have an enumerating harness node: rust, python, javascript, typescript, go, java, kotlin, c, cpp, csharp, bash, ruby, swift, lua, php, objc, groovy, erlang, haskell, fsharp, nix, vhdl, apex and (through zio-test) scala; detect-only only: dart, zig, r, julia, perl, clojure, ocaml, powershell. Since 0.11.1 javascript, typescript, cpp and groovy have enumerating harness nodes and c has `libfuzzer`; the language-specific test-file arms now also cover groovy, perl, lua, powershell, solidity, objc, haskell, r, clojure, hcl, bash, zig and julia (testfile.rs:126-162); `is_test_name` has go, python, ruby, rust and powershell arms (roots.rs:1143-1158).*

- **Enumerating harness node (✅)**: rust, python, go, java, kotlin, csharp, ruby, swift, php, erlang, objc, haskell and fsharp. That is 13 of the 46 languages of 0.11.0.
- **Detect-only gap rules only (🟡)**: javascript, typescript, cpp, dart, scala, zig, r, groovy, julia, perl, clojure, ocaml and powershell. That is 13.
- **No rule but the language has tests (⬜)**: c, bash, lua, hcl, elixir, fortran, solidity, starlark, cmake, nix, verilog, vhdl, smithy and lean. That is 14.
- **n/a (—)**: kivy, asm, proto, graphql, openapi and asyncapi. That is 6.
- **In-file TestRole**: go, python and rust only (`test_defs: true` at go.rs:42, python.rs:50, rust.rs:44).
- **Language-specific `is_test_name` arm**: go, python, ruby and rust (roots.rs:977-986). Every other language uses the generic `test_`/`Test` default arm (roots.rs:987), whether or not that matches its conventions.
- **Language-specific test-file names**: go, python, js/ts, java, kotlin, csharp, ruby, php, swift, dart, elixir, erlang, c/cpp and scala (testfile.rs:76-118). Every other language falls through to `_ => false` (testfile.rs:119) and relies on `TEST_DIRS`.

### Rule inventory (all 53 `TrustKind::Test` rules)

*0.11.0 snapshot; stale (86 Test rules at 0.15.1, see the status note; the cpp `gtest`, groovy `spock`, JS/TS vitest/jest/playwright and Kotlin `junit` rows below no longer describe the code). Added or changed since (0.11.1): `gtest` (enumerates `TEST`…), `gtest-fixture`, `libfuzzer` (c, cpp); JS/TS `jest`, `vitest`, `playwright` (now registrars), `mocha`, `node-test`, `js-test-globals`; `spock` (string-named methods, `Specification` fixtures); Kotlin `junit` (adds the JUnit 3 base), and Kotlin twins `junit-sources`, `testng`, `caliper`. Still gap-only at 0.15.1 (unchanged since 0.13.3): clojure-test, cpp-test-macros, nunit, flutter-test, expecto, junit-params, julia-test, alcotest, test-more, pester, testthat, rspec, criterion, scalatest, specs2, swift-testing, zig-test.*

Extracted mechanically from rules.rs (A = attributes, B = base types, M = method patterns). "gap-only" means no A/B/M/registrars.

| Language | Rule (line) | Matchers |
| --- | --- | --- |
| clojure | clojure-test | gap-only |
| cpp | gtest, cpp-test-macros | gap-only |
| csharp | xunit | A `Fact`,`Theory` (also carries gap text) |
| csharp | nunit | gap-only (superseded by nunit-runner) |
| csharp | nunit-runner | A `Test`,`TestCase`,`TestCaseSource`,`Theory`, SetUp/TearDown/OneTime*; member sources TestCaseSource/ValueSource |
| csharp | xunit-data | member sources MemberData/ClassData |
| csharp | mstest | A `TestMethod`,`DataTestMethod`, init/cleanup… |
| csharp | benchmarkdotnet | A `Benchmark`, Global/Iteration setup and cleanup, `ArgumentsSource`, `ParamsSource` |
| dart | flutter-test | gap-only |
| erlang | common-test | M `all`,`suite`,`groups`,`init_per_*`,`end_per_*` (+ stale gap) |
| erlang | eunit | M `*_test`,`*_test_` (+ stale gap) |
| fsharp | expecto | gap-only |
| fsharp | fsharp-nunit | A NUnit + `Fact`/`Theory` (+ stale gap) |
| go | go-testing | M `Test*`,`Benchmark*`,`Fuzz*`,`Example*`,`TestMain` (+ stale gap) |
| groovy | spock | gap-only |
| haskell | tasty, hspec | M `tests` / `spec` |
| java | junit | A JUnit 4/5; B `TestCase`; M `test*`,`setUp`,`tearDown` |
| java | junit-params | gap-only |
| java | junit-sources | A `Parameters`; member sources MethodSource/ArgumentsSource |
| java | testng, jmh, caliper, cucumber | A |
| javascript | vitest, jest, playwright | gap-only |
| julia | julia-test | gap-only |
| kotlin | junit, jmh, cucumber | A only (no B, no M, no member sources) |
| objc | xctest | M `test*`,`setUp`,`tearDown`, no B (+ stale gap) |
| ocaml | alcotest | gap-only |
| perl | test-more | gap-only |
| php | phpunit | A `Test`,`Before`,`After`,…; B TestCase family; M `test*`, setUp family |
| powershell | pester | gap-only |
| python | py-unittest | B TestCase family (Django and DRF test cases too); M `test*`, setUp/tearDown/async variants, `setUpTestData` |
| python | pytest | A `fixture`,`pytest.fixture`; M `test*` + xunit hooks (+ gap) |
| r | testthat | gap-only |
| ruby | minitest | B Minitest/Test::Unit/ActiveSupport; M `test_*`, setup/teardown |
| ruby | rspec | gap-only |
| rust | cargo-test | A `test`,`*_test`,`rstest`,`test_case`,`quickcheck` |
| rust | cargo-bench | A `bench` |
| rust | criterion | gap-only |
| scala | scalatest, specs2 (5648) | gap-only |
| swift | xctest | B `XCTestCase`; M `test*`, setUp/tearDown/WithError (+ stale gap) |
| swift | swift-testing | gap-only |
| typescript | vitest, jest, playwright | gap-only |
| zig | zig-test | gap-only |

## Parity gaps

Ranked by impact: ecosystem size × how wrong the output is. "Comparable language" is the one that already has the capability.

1. *Fixed in 0.11.1 (fixtures `js`, `jsg`).* **JS/TS have no enumerating test harness at all, and test callbacks are not callables. Effort: L.** Java, Python, Go and C# each mint a harness node. JS/TS have only gap rules (vitest/jest/playwright, JS and TS), and there is no mocha, node:test, ava, jasmine or cypress rule. Calls inside `it(...)` are `no-enclosing-callable` (javascript.md §11 fixture f3; typescript.md §11 fixture f5), so cross-file helpers used only by tests stay dead findings (TS f5 `exportedButUnused`). A fix needs anonymous `it`/`test`/`describe` callbacks to become synthetic callables, plus a registrar-verb rule scoped to test files. The verb set is global per language today (typescript.md §11).
2. *Fixed in 0.11.1 (fixture `gt`: entered via `gtest`, `gtest-fixture`, `libfuzzer`).* **C++ gtest `TEST`/`TEST_F` bodies are extracted and then reported dead. Effort: S–M.** The callables exist (fixture `gt`: findings `TEST`, `TEST_F` and `Fix::SetUp`, all medium never-referenced), but `gtest` is gap-only. Java's junit and C#'s nunit-runner root the equivalent. A rule that enters callables named `TEST`, `TEST_F`, `TEST_P`, `TYPED_TEST` in gtest-including files, and `SetUp`/`TearDown` on subclasses of `::testing::Test` (B), would close it. Catch2/doctest (`cpp-test-macros`) need parsing work (L). libFuzzer `LLVMFuzzerTestOneInput` is a fixed name and is not rooted anywhere (grep of `crates/` finds no occurrence; S).
3. *Still open at 0.13.3 (fixture `sw`: `addition` is a medium finding with `language-lacks-attributes`).* **Swift's swift-testing `@Test`/`@Suite` is not rooted, because the Swift plugin captures no attributes. Effort: M.** C#, Java and Kotlin root annotated tests. Fixture `sw`: `addition` (`@Test`) is a medium never-referenced finding, and the capability row shows `attributes: none` (so `TEST_ATTRS` cannot help either). swift-testing is gap-only.
4. *Fixed in 0.11.1 (fixture `kt`: `KTest.provider` via `junit-sources`, `Legacy.testLegacy` via `junit`).* **Kotlin lacks Java's `junit-sources` and the JUnit 3 base. Effort: S.** Java roots `@MethodSource("provider")` providers (fixture `jv`: `JTest.provider` rooted by `junit-sources`). Kotlin does not (fixture `kt`: `KTest.provider` never-referenced). `member_sources_for` has no `("junit-sources","kotlin")` arm, and Kotlin `junit` has `base_types: NONE`, where Java has `TestCase` (7080).
5. *Fixed in 0.11.1 (fixture `rs`: no finding without `--include-tests`).* **Rust `#[cfg(test)]` helpers are reported as high production dead code. Effort: M.** Go and Python tag test-support code by file. Rust's in-file test modules are not tagged, despite the testfile.rs:69-71 comment saying the `#[cfg(test)]` signal handles them (rust.md §11, fixture `fx_crate::tests::test_helper`). This produces false **high** findings, the band the user prioritises.
6. *Partly fixed in 0.11.1: Spock now enumerates (fixture `gv`); Scala/Groovy JUnit and ScalaTest/specs2 are unchanged.* **Scala and Groovy have no JUnit rule, though they run on the same JVM harness as Java/Kotlin. Effort: S for JUnit, L for ScalaTest/Spock.** `@Test` reaches them only through the `builtin:test-attr` root mark (scala.md §11 f3, groovy.md §11 f9), so there is no harness node, and the hooks (`@Before*`) and data sources are missing. ScalaTest/specs2 (5631/5648) and Spock are gap-only, and their bodies are class-body statements or unextracted feature methods.
7. *Fixed for Lua busted and Bash bats in 0.14.0 (fixture `m11/t1`). Still open at 0.15.1: Ruby RSpec, Elixir ExUnit, Clojure `deftest`, Zig `test`, R `test_that`, Julia `@testset`, Pester, Perl `subtest`, Dart `test()`, Kotest.* **DSL-style test blocks have no caller in eleven languages. Effort: L, a shared mechanism.** The languages are Ruby RSpec / AS `test "x" do`, Elixir ExUnit, Clojure `deftest`, Zig `test "x" {}`, R `test_that`, Julia `@testset`, PowerShell Pester, Perl `subtest`, Lua busted, Dart `test()` and Kotlin Kotest. Go and Haskell attribute such closures to the enclosing test (go.md §11 f5 `TestA -> helperT`; haskell.md §11 f3 `Main.spec → Lib.one`). Zig is the worst case: callees are credited as **production** `toplevel:invocation` roots (zig.md §11 p1), and Elixir module-qualified calls inside tests make nothing live (elixir.md §11 f1).
8. *Partly fixed in 0.11.1: `Test` needs a word boundary, Go follows `go test`, PowerShell `Test-*` is never a test (fixture `ps`); C# `TestConnection()` is still rooted by the default arm.* **The generic `is_test_name` default arm misfires or misses for 30+ languages. Effort: S.** Only go, python, ruby and rust have arms (roots.rs:977-986). Misfires: PowerShell approved-verb `Test-*` functions are rooted as tests (fixture `ps`: `Test-Thing` → `builtin:test-name`), and C# `TestConnection()`-style production methods are rooted ungated (csharp.md §11, code). Misses: shunit2 `testFoo` (fixture `gd`: `testFoo` reported), LuaUnit `testFoo`, Groovy `testSomething`, Erlang `*_test`, QuickCheck `prop_*`, Verilog `tb_*`, Clojure kebab names. The Go arm is itself over-broad: it is ungated and has no case check, so `Testing` is rooted (go.md §11 f5/f11).
9. *Fixed in 0.11.1 for groovy, objc, haskell, lua, r, perl, powershell, solidity, clojure, hcl, bash, zig, julia (testfile.rs:126-162).* **Test-file name rules are missing for 13 languages that have conventions. Effort: S each.** testfile.rs:76-119 has no arm for groovy (`*Test.groovy`/`*Spec.groovy`, though Java/Kotlin/Scala have arms), objc (`*Tests.m`, though Swift has one), haskell (`*Spec.hs`), lua (`_spec.lua`), r (`test-*.R`), perl (`.t`; `t/` is also absent from `TEST_DIRS`, fixture `gd`: `t/basic.t` has no test_role), powershell (`*.Tests.ps1`), solidity (`.t.sol`), clojure (`*_test.clj`), hcl (`.tftest.hcl`), bash (`*_test.sh`, `.bats`), zig, or julia (`runtests.jl`). JS/TS miss `.spec.mjs`, `.spec.cjs`, `.test.mts`, `.test.cts`, `.spec.mts` and `.spec.cts` (testfile.rs:84-96).
10. **In-file `TestRole` exists only for go, python and rust. Effort: M.** Every annotation-driven language (java, kotlin, csharp, fsharp, swift, php, scala) reports `test_tagging: none` (fixtures `cs`, `fs`, `sw`, `gt` capabilities). Annotated test code outside a test-named file or directory is therefore not test scope.
11. **Objective-C XCTest has no `XCTestCase` base check, while Swift has one. Effort: S.** Swift `xctest` has `base_types: &["XCTestCase"]`. The objc rule has none, so any `test*` method in any class of an XCTest-importing file is entered (objc.md §11). Swift fixture f9 shows the base check rejecting a non-XCTestCase `testLooksLike`.
12. **Erlang Common Test testcases are not entered, and EUnit arity is unchecked. Effort: M.** Only the fixed callbacks are entered (erlang.md §11 f1: `case_one/1` not entered). Entering testcases needs reading the list `all/0` returns. Haskell's exact-name approach does not generalise here.
13. *Still open at 0.15.1 (F# gained `reqnroll`).* **F# lacks BenchmarkDotNet and data sources that C# has. Effort: S.** `benchmarkdotnet` is `language: "csharp"` only. `member_sources_for` has no F# arm, so `[<TestCaseSource("x")>]` providers stay dead. Expecto is gap-only. This is fsharp.md §11.
14. *The fully-qualified-attribute part is fixed (0.14.0, last-segment match); the provider is still not a member source but stays live through `TEST_CLASS_MEMBERS_ARE_ROOTS` (fixture `m11/t1`: `ExampleTest::cases` not reported).* **PHP `#[DataProvider]` and `@dataProvider` targets are not rooted, unlike Java MethodSource and C# MemberData. Effort: S.** There is no `("phpunit","php")` arm in `member_sources_for`. Also, a fully qualified `#[\PHPUnit\Framework\Attributes\Test]` does not match, and inheritance through a method-less intermediate class is lost (php.md §11 p2/p9).
15. *Partly fixed: `ztest` and `libfuzzer` exist (0.14.0, 0.11.1). Unity, cmocka, Check, CUnit and Criterion are still missing.* **No C test framework rule. Effort: M.** Unity, cmocka, Check, CUnit and Criterion are all missing (c.md §11). Many register tests through calls (`cmocka_unit_test(fn)`, `RUN_TEST(fn)`). Whether the registrar-argument capture already keeps those functions live is unverified.
16. *libFuzzer (C/C++) and Kotlin Caliper added in 0.11.1, Rust `kani` in 0.14.0; criterion and cargo-fuzz still missing at 0.15.1.* **Benchmark and fuzz harnesses are inconsistent. Effort: S–M each.** Go roots Benchmark/Fuzz, Java roots JMH/Caliper, and C# roots BenchmarkDotNet. Missing: Rust criterion (gap rule 9760) and cargo-fuzz `fuzz_target!`, Python pytest-benchmark and atheris, Java Jazzer `@FuzzTest`, C++ Google Benchmark and libFuzzer, Haskell criterion, Kotlin/Scala JMH beyond Kotlin's own rule (Scala has none). A grep for `FuzzTest|fuzz_target|LLVMFuzzer|atheris` in `crates/` finds nothing.
17. **Python `test*` does not take `testfoo`; the same applies to the PHP, Swift, ObjC and Java JUnit 3 `test*` patterns. Effort: S (deliberate trade-off).** `name_pattern_matches` requires a non-lowercase character after an alphanumeric-ending prefix (frameworks/mod.rs:570-579). The real runners (unittest, PHPUnit, XCTest, JUnit 3) run any `test…` method. Python's builtin `is_test_name` only catches `test_*`, so `testfoo` in a TestCase is caught by the class-member root but not entered as a case. This is documented as intended ("`Test*` does not take `Testing`", CLAUDE.md), so it is listed as a disclosed divergence, not a bug.
18. **Solidity Foundry tests are rooted only as public functions. Effort: S.** There is no `foundry` rule, so `test*`, `testFuzz_*`, `invariant_*` and `setUp` get no harness node, and `internal` helpers in test contracts stay findings (solidity.md §11 f7).
19. **Not a gap (deliberate): `TEST_CLASS_MEMBERS_ARE_ROOTS` excludes static languages.** rules.rs says "Statically typed languages (Java, Swift) bind such calls and keep their unused helpers reportable". Fixture `jv`: `JTest.helper` is a high finding. This is consistent with that intent, and is recorded so later agents do not "fix" it.

## Doc corrections

1. **c.md §11 names a flag that does not exist.** It says findings in `test_b.c` are "withheld from findings unless `--show-test-findings` is passed". `cgg --help | grep -c show-test-findings` prints 0. The flag is `--include-tests`.
2. *Superseded in 0.11.1: `gtest` now enumerates.* **cpp.md §11 says there is no gtest or Catch2 rule.** It says "No other harness has a rule … No kind-`test` rule mints a harness node for C++". The second half is right, but detect-only kind-test rules `gtest` and `cpp-test-macros` (doctest/Catch2) exist and report gaps. Separately, the `cpp-test-macros` gap text says "gtest's TEST(Suite, Name) takes identifiers and does parse, which is why gtest is enumerated". gtest is **not** enumerated: its rule has no matchers, and fixture `gt` reports `TEST`/`TEST_F` dead.
3. **csharp.md §11 gives the wrong reason for `[ValueSource]` not being covered.** `ValueSource` is in `member_sources_for` for `nunit-runner`. It is still not rooted, because the attribute sits on a parameter, which is not read. Fixture `cs`: `[Test] void T([ValueSource(nameof(MakeVals))] int x)` leaves `MakeVals` a medium `only-used-by-tests` finding, while `TestCaseSource(nameof(Cases))` on the method roots `Cases`. csharp.md also does not mention the gap-only `nunit` rule, which sits beside `nunit-runner`.
4. **Several docs say a language has no test-file gating.** fortran.md, ocaml.md ("Test-file gating — none for OCaml"), starlark.md ("`tests/` files are analyzed like any other file"), cmake.md, vhdl.md and verilog.md ("not applicable") all say so. The generic `TEST_DIRS` rule applies to every language (testfile.rs:125-131, no language guard). Fixture `gd`: `tests/a.f90` (fortran), `tests/b.ml` (ocaml), `tests/c.bzl` (starlark) and `tests/s.sh` (bash) all get `test_role: directory`. What these languages lack is a *file-name* rule, not gating. (Incidental and unverified: in the same fixture, `tests/CMakeLists.txt` was skipped as `unknown-extension`, which is a §01 detection question.)
5. *Superseded in 0.11.1: `*.Tests.ps1` now has an arm.* **powershell.md §11 leaves `*.Tests.ps1` unverified.** It can now be settled from code: `classify_test_file` has no powershell arm (testfile.rs:76-119 falls to `_ => false`). A `*.Tests.ps1` file is test code only under a `TEST_DIRS` directory.
6. **rust.md §11 says "the `proptest` attribute is listed".** It is listed in `TEST_ATTRS` (roots.rs:217) and in `rust_test_role` (rust.rs:3069-3100), but **not** in the `cargo-test` harness attributes (rules.rs: `test`, `*_test`, `rstest`, `test_case`, `quickcheck`). A `#[proptest]` function would get a `builtin:test-attr` root and TestRole, but no harness entry edge. This is from code only; unverified by fixture.
7. **Stale `gap` prose in rules.rs that cgg prints to consumers.** These are not language-doc errors, but they contradict both the code and the docs:
   - `go-testing` says Benchmark/Fuzz/Example "are not root-marked". They are (roots.rs:977-983; go.md f5).
   - `eunit` says cgg "has neither a suffix matcher nor a preprocessor, so no EUnit test is enumerable". `*_test` suffix patterns work (frameworks/mod.rs:580-581; erlang.md f1).
   - `common-test` gap says it declines to enumerate the fixed callbacks, but it does enumerate them (erlang.md §11).
   - `xctest` swift and objc say "no prefix matcher, so they cannot be enumerated". `test*` prefix patterns enumerate them (frameworks/mod.rs:571-579; fixture `sw`: `AppTests.testGreet` entered).
   - `fsharp-nunit` says "The fsharp plugin hardcodes `attributes: Vec::new()` … there is not even an attribute stream to read". Fixture `fs` shows `attributes: full` in the capability row and `MyTests.Adds` entered by `<framework-entry>::test::fsharp-nunit`.
   - `cpp-test-macros`: see item 2.
8. **Kotlin junit roots `@Ignore`.** kotlin.md §11 lists `Ignore` among the junit attributes, which is accurate. Rooting `@Ignore` as a test entry is questionable, since an ignored test is not run. This is a rule-quality note, not a doc error.
9. **elixir.md §11 states "None of the 53 `TrustKind::Test` rules … is elixir".** Confirmed: the mechanical extraction above finds 53 rules and none with `language: "elixir"`.

## Evidence index (fixtures run for this matrix)

All fixtures are under `<scratch>/parity/matrix-11/`. Each was run with `target/release/cgg <dir> --dead-code --include-tests --dead-code-format json -o <dir>.out.json`, and the results were read from `<dir>.out.json.deadcode.json` and `.audit.json`.

| Fixture | What it shows |
| --- | --- |
| `gt/tests/a_test.cpp` | gtest `TEST`, `TEST_F`, `Fix::SetUp` reported medium never-referenced; cpp `test_tagging: none`, no root rules active |
| `sw/tests/ATests.swift` | XCTest `testGreet` entered via `<framework-entry>::test::xctest`; swift-testing `@Test addition` and `notATest` reported; swift `attributes: none` |
| `fs/tests/T.fs` | `[<Test>] Adds` entered via `fsharp-nunit`; `NotATest` reported; fsharp `attributes: full` |
| `ps/tests/A.Tests.ps1` | `Test-Thing` rooted `builtin:test-name`; `Get-Other` (called in `It {}`) rooted `toplevel:invocation` |
| `cs/tests/VTests.cs` | `TestCaseSource(nameof(Cases))` roots `Cases`; parameter `[ValueSource(nameof(MakeVals))]` leaves `MakeVals` a finding |
| `kt/src/test/kotlin/KTest.kt` | `@ParameterizedTest p` entered via junit; `@MethodSource("provider")` target `provider` and `testLegacy` reported |
| `jv/src/test/java/JTest.java` | Java `provider` rooted via `<framework-entry>::test::junit-sources`; `helper` high never-referenced |
| `gd/` | generic `tests/` dir gives `test_role: directory` for fortran, ocaml, starlark, bash; `t/basic.t` (perl) has none; `test_a`/`test_x`/`test_bar` rooted `builtin:test-name`, shunit2 `testFoo` reported |
