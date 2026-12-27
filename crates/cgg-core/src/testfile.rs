//! Test-file classification.
//!
//! A pure function of `(path, language)` — no I/O, so it is
//! deterministic, testable without a filesystem, and cacheable.
//!
//! It lives here rather than in `cgg-walk` because the walker runs
//! *before* language detection and so could only apply a
//! language-agnostic rule. That rule would be wrong: `*_test.go` is the
//! Go compiler's own convention and means nothing in Python, while a
//! `test/` directory is exact for Rust integration tests and routinely
//! holds fixture data in a C project.
//!
//! The patterns are deliberately narrower than the equivalents in
//! name-matching tools. vulture's `*test*.py` glob, for instance,
//! swallows `latest.py`, `contest.py` and `protest.py`; a tool that
//! claims an audit-grade trail cannot afford that.

use serde::{Deserialize, Serialize};
use std::path::Path;

/// Why a file was classified as test code, recorded so the audit can
/// justify the classification instead of merely asserting it.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum TestFileReason {
    /// A path component is a conventional test directory.
    Directory,
    /// The file name matches a language convention.
    FileName,
    /// A language-specific structural rule (Maven/Gradle `src/test/`,
    /// a Rust `tests/` or `benches/` crate container).
    LanguageRule,
}

/// Directory components that mean "test" in essentially every ecosystem.
const TEST_DIRS: &[&str] = &[
    "test",
    "tests",
    "__tests__",
    "spec",
    "specs",
    "testdata",
    "e2e",
    "Tests",
    "Test",
];

/// JS/TS directories that hold test support only: Jest's manual mocks
/// (`__mocks__`, the folder Jest reads them from), the `__fixtures__`
/// the same double-underscore family keeps test inputs in, and Cypress's
/// project folder (`cypress/e2e`, `cypress/support`, `cypress/fixtures`).
/// `.storybook/` and `*.stories.*` are deliberately absent: stories are
/// documentation and dev tooling, not tests.
const JS_TEST_DIRS: &[&str] = &["__mocks__", "__fixtures__", "cypress"];

/// JS/TS test-runner configuration and setup modules, by the start of the
/// file name (any extension, and any variant between: Vitest's
/// `vitest.config.unit.ts`). They load only under the runner.
const JS_TEST_CONFIG_PREFIXES: &[&str] = &[
    "jest.config.",
    "jest.setup.",
    // Create React App's Jest setup module.
    "setupTests.",
    "vitest.config.",
    "vitest.setup.",
    "setupVitest.",
    "vitest.workspace.",
    "playwright.config.",
    "cypress.config.",
    "karma.conf.",
    ".mocharc.",
    "ava.config.",
    "wdio.conf.",
    "nightwatch.conf.",
    "protractor.conf.",
];

/// The JS/TS test-file infixes before the extension: `a.test.ts` and
/// `a.spec.ts` (Jest, Vitest, Playwright, Mocha), Cypress's `a.cy.ts`,
/// Vitest's benchmarks (`a.bench.ts`, `a.benchmark.ts`) and type tests
/// (`a.test-d.ts`, `a.spec-d.ts`), and the NestJS CLI's end-to-end suites
/// (`app.e2e-spec.ts`).
const JS_TEST_INFIXES: &[&str] = &[
    ".test.",
    ".spec.",
    ".e2e-spec.",
    ".e2e-test.",
    ".cy.",
    ".bench.",
    ".benchmark.",
    ".test-d.",
    ".spec-d.",
];

/// The JS/TS source extensions the infixes above combine with.
const JS_TEST_EXTS: &[&str] = &["js", "jsx", "ts", "tsx", "mjs", "cjs", "mts", "cts"];

/// .NET test projects by directory name (`PrimeService.Tests`, the name
/// `dotnet new xunit`/`nunit`/`mstest` tutorials give them), whose files
/// need not end in `Tests` themselves.
const DOTNET_TEST_PROJECT_SUFFIXES: &[&str] =
    &[".Tests", ".UnitTests", ".IntegrationTests"];

/// A JVM source set that holds tests (`src/<set>/…`): Android's
/// `androidTest`, Kotlin Multiplatform's `commonTest`/`jvmTest`/…, Gradle's
/// `integrationTest` and `testFixtures`. `src/test` itself has its own rule.
fn jvm_test_source_set(set: &str) -> bool {
    set == "testFixtures"
        || set.strip_suffix("Test").is_some_and(|head| {
            !head.is_empty()
                && head.bytes().all(|b| b.is_ascii_alphanumeric())
                && head.as_bytes()[0].is_ascii_lowercase()
        })
}

/// Classify a file. `language` is the detected plugin id.
///
/// `path` is the file's path below the analysis root (see
/// `stable_ids::root_relative` in the `cgg` crate): the directories a
/// tree sits in are not the tree's, so a project checked out under some
/// `test/` directory must not become test code.
///
/// Performs no I/O.
pub fn classify_test_file(path: &Path, language: &str) -> Option<TestFileReason> {
    let comps: Vec<String> = path
        .components()
        .map(|c| c.as_os_str().to_string_lossy().to_string())
        .collect();
    let name = path.file_name()?.to_string_lossy().to_string();
    let lower = name.to_lowercase();

    // Maven / Gradle layout is exact and worth checking before the
    // generic directory rule so the reason is the more specific one.
    if matches!(language, "java" | "kotlin" | "scala" | "groovy") {
        for w in comps.windows(2) {
            if w[0] == "src" && (w[1] == "test" || jvm_test_source_set(&w[1])) {
                return Some(TestFileReason::LanguageRule);
            }
        }
    }

    // Rust: only a crate-level `tests/` or `benches/` container counts.
    // A `tests` module inside a source file is handled by the in-file
    // `#[cfg(test)]` signal instead.
    if language == "rust" && comps.iter().any(|c| c == "tests" || c == "benches") {
        return Some(TestFileReason::LanguageRule);
    }

    let by_name = match language {
        // The Go compiler's own rule.
        "go" => name.ends_with("_test.go"),
        "python" => {
            lower.starts_with("test_") && lower.ends_with(".py")
                || lower.ends_with("_test.py")
                || name == "conftest.py"
                // Django's per-app test module (`startapp` writes it).
                || name == "tests.py"
        }
        "javascript" | "typescript" => {
            let js_ext = lower
                .rsplit_once('.')
                .filter(|(_, ext)| JS_TEST_EXTS.contains(ext));
            js_ext.is_some_and(|(stem, _)| {
                JS_TEST_INFIXES.iter().any(|i| {
                    stem.ends_with(&i[..i.len() - 1]) && stem.len() > i.len() - 1
                })
                // Deno's `deno test` default: `{*_,*.}test.{ts,js,…}`.
                || stem.strip_suffix("_test").is_some_and(|h| !h.is_empty())
            }) || JS_TEST_CONFIG_PREFIXES.iter().any(|p| name.starts_with(p))
        }
        "java" => {
            name.ends_with("Test.java")
                || name.ends_with("Tests.java")
                || name.ends_with("IT.java")
                // Maven Surefire's default includes.
                || name.ends_with("TestCase.java")
        }
        "kotlin" => name.ends_with("Test.kt") || name.ends_with("Tests.kt"),
        "csharp" => name.ends_with("Test.cs") || name.ends_with("Tests.cs"),
        // RSpec and minitest. minitest/test-unit's `test_*.rb` is a
        // convention only under `test/`, which the directory rule reads:
        // `app/notifiers/test_notifier.rb` is a Rails class.
        "ruby" => lower.ends_with("_spec.rb") || lower.ends_with("_test.rb"),
        "php" => name.ends_with("Test.php"),
        "swift" => name.ends_with("Tests.swift") || name.ends_with("Test.swift"),
        "dart" => lower.ends_with("_test.dart"),
        "elixir" => lower.ends_with("_test.exs"),
        "erlang" => name.ends_with("_SUITE.erl") || lower.ends_with("_tests.erl"),
        "c" | "cpp" => {
            lower.ends_with("_test.c")
                || lower.ends_with("_test.cc")
                || lower.ends_with("_test.cpp")
                || lower.starts_with("test_")
                || lower.contains("_unittest.")
        }
        "scala" => name.ends_with("Spec.scala") || name.ends_with("Test.scala"),
        // Spock specifications and JUnit-style classes.
        "groovy" => {
            name.ends_with("Spec.groovy")
                || name.ends_with("Test.groovy")
                || name.ends_with("Tests.groovy")
        }
        // `prove` runs `t/*.t`.
        "perl" => lower.ends_with(".t"),
        // busted.
        "lua" => lower.ends_with("_spec.lua") || lower.ends_with("_test.lua"),
        // Pester.
        "powershell" => lower.ends_with(".tests.ps1"),
        // Foundry.
        "solidity" => lower.ends_with(".t.sol"),
        // XCTest.
        "objc" => ["Tests.m", "Test.m", "Tests.mm", "Test.mm"]
            .iter()
            .any(|s| name.ends_with(s)),
        // hspec / tasty.
        "haskell" => ["Spec.hs", "Test.hs", "Tests.hs"]
            .iter()
            .any(|s| name.ends_with(s)),
        // testthat: `tests/testthat/test-*.R`.
        "r" => {
            (lower.starts_with("test-") || lower.starts_with("test_"))
                && lower.ends_with(".r")
        }
        // clojure.test.
        "clojure" => ["_test.clj", "_test.cljs", "_test.cljc"]
            .iter()
            .any(|s| lower.ends_with(s)),
        // `terraform test`, `tofu test`.
        "hcl" => lower.ends_with(".tftest.hcl") || lower.ends_with(".tofutest.hcl"),
        // shUnit2's `*_test.sh` and the `test_*.sh`/`*_tests.sh` suites
        // shell projects run (`.bash` alike); bats-core runs `*.bats` and
        // its `setup_suite.bash`.
        "bash" => {
            let script = lower
                .strip_suffix(".sh")
                .or_else(|| lower.strip_suffix(".bash"));
            script.is_some_and(|stem| {
                ["_test", "_tests"]
                    .iter()
                    .any(|s| stem.len() > s.len() && stem.ends_with(s))
                    || stem.len() > "test_".len() && stem.starts_with("test_")
            }) || lower.ends_with(".bats")
                || lower == "setup_suite.bash"
        }
        "zig" => lower.ends_with("_test.zig"),
        // `Pkg.test` runs `test/runtests.jl`.
        "julia" => name == "runtests.jl",
        _ => false,
    };
    if by_name {
        return Some(TestFileReason::FileName);
    }

    // Generic directory rule last: it is the weakest signal.
    let dirs = &comps[..comps.len().saturating_sub(1)];
    let language_dir = |c: &str| match language {
        "javascript" | "typescript" => JS_TEST_DIRS.contains(&c),
        "csharp" | "fsharp" => DOTNET_TEST_PROJECT_SUFFIXES
            .iter()
            .any(|s| c.len() > s.len() && c.ends_with(s)),
        // Flutter's integration tests.
        "dart" => c == "integration_test",
        // `prove` runs `t/`, and its helper modules sit in `t/lib`.
        "perl" => c == "t",
        _ => false,
    };
    if dirs
        .iter()
        .any(|c| TEST_DIRS.contains(&c.as_str()) || language_dir(c))
    {
        return Some(TestFileReason::Directory);
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    fn c(p: &str, l: &str) -> Option<TestFileReason> {
        classify_test_file(&PathBuf::from(p), l)
    }

    #[test]
    fn go_uses_the_compilers_own_rule() {
        assert_eq!(c("pkg/thing_test.go", "go"), Some(TestFileReason::FileName));
        assert_eq!(c("pkg/thing.go", "go"), None);
    }

    #[test]
    fn python_conventions_do_not_swallow_ordinary_words() {
        // vulture's `*test*.py` glob eats all three of these.
        assert_eq!(c("src/latest.py", "python"), None);
        assert_eq!(c("src/contest.py", "python"), None);
        assert_eq!(c("src/protest.py", "python"), None);
        assert_eq!(
            c("src/test_thing.py", "python"),
            Some(TestFileReason::FileName)
        );
        assert_eq!(
            c("src/thing_test.py", "python"),
            Some(TestFileReason::FileName)
        );
        assert_eq!(
            c("src/conftest.py", "python"),
            Some(TestFileReason::FileName)
        );
    }

    #[test]
    fn rust_counts_only_crate_level_containers() {
        assert_eq!(
            c("crates/x/tests/cli.rs", "rust"),
            Some(TestFileReason::LanguageRule)
        );
        assert_eq!(
            c("crates/x/benches/b.rs", "rust"),
            Some(TestFileReason::LanguageRule)
        );
        // An inline `mod tests` lives in an ordinary source file.
        assert_eq!(c("crates/x/src/lib.rs", "rust"), None);
    }

    #[test]
    fn per_language_test_file_conventions() {
        for (p, l) in [
            ("t/basic.t", "perl"),
            ("src/FooSpec.groovy", "groovy"),
            ("spec/foo_spec.lua", "lua"),
            ("Foo.Tests.ps1", "powershell"),
            ("src/Counter.t.sol", "solidity"),
            ("App/FooTests.m", "objc"),
            ("src/FooSpec.hs", "haskell"),
            ("pkg/test-foo.R", "r"),
            ("src/app/core_test.clj", "clojure"),
            ("main.tftest.hcl", "hcl"),
            ("lib/util_test.sh", "bash"),
            ("cluster_tests.sh", "bash"),
            ("scripts/test_install.sh", "bash"),
            ("lib/util_test.bash", "bash"),
            ("libexec/pyenv.bats", "bash"),
            ("suite/setup_suite.bash", "bash"),
            ("src/parse_test.zig", "zig"),
            ("runtests.jl", "julia"),
            ("src/a.test.mts", "typescript"),
            ("src/a.spec.cjs", "javascript"),
        ] {
            assert_eq!(c(p, l), Some(TestFileReason::FileName), "{p}");
        }
        // Near misses: production names that merely contain the word.
        for (p, l) in [
            ("lib/Foo.pm", "perl"),
            ("src/Inspect.groovy", "groovy"),
            ("Test-Thing.ps1", "powershell"),
            ("src/Counter.sol", "solidity"),
            ("R/latest.R", "r"),
            ("main.tf", "hcl"),
            ("src/Contest.hs", "haskell"),
            ("scripts/latest.sh", "bash"),
            ("scripts/test.sh", "bash"),
            ("scripts/run_tests_now.sh", "bash"),
            ("_test.sh", "bash"),
            ("_tests.sh", "bash"),
            ("lib/attest.rb", "ruby"),
            ("app/notifiers/test_notifier.rb", "ruby"),
        ] {
            assert_eq!(c(p, l), None, "{p}");
        }
    }

    #[test]
    fn maven_layout_is_exact() {
        assert_eq!(
            c("app/src/test/java/com/x/FooTest.java", "java"),
            Some(TestFileReason::LanguageRule)
        );
        assert_eq!(c("app/src/main/java/com/x/Foo.java", "java"), None);
    }

    #[test]
    fn js_spec_and_test_suffixes() {
        assert_eq!(
            c("src/a.test.ts", "typescript"),
            Some(TestFileReason::FileName)
        );
        assert_eq!(
            c("src/a.spec.tsx", "typescript"),
            Some(TestFileReason::FileName)
        );
        assert_eq!(c("src/attest.ts", "typescript"), None);
        assert_eq!(
            c("src/app.e2e-spec.ts", "typescript"),
            Some(TestFileReason::FileName)
        );
        assert_eq!(c("src/e2e-spec.ts", "typescript"), None);
        assert_eq!(
            c("http/server_test.ts", "typescript"),
            Some(TestFileReason::FileName)
        );
        assert_eq!(c("src/_test.ts", "typescript"), None);
    }

    #[test]
    fn generic_test_directories_are_the_weakest_signal() {
        assert_eq!(
            c("proj/tests/helper.rb", "ruby"),
            Some(TestFileReason::Directory)
        );
        assert_eq!(
            c("proj/__tests__/x.js", "javascript"),
            Some(TestFileReason::Directory)
        );
        // The directory rule must not fire on the file itself.
        assert_eq!(c("test", "rust"), None);
    }

    #[test]
    fn js_test_support_paths() {
        for p in [
            "src/__mocks__/axios.ts",
            "src/api/__mocks__/client.js",
            "src/__fixtures__/sample.ts",
            "cypress/e2e/login.ts",
            "web/cypress/support/commands.js",
            "jest.config.js",
            "packages/a/jest.config.ts",
            "jest.setup.mjs",
            "src/setupTests.js",
            "vitest.config.mts",
            "vitest.config.unit.js",
            "vitest.setup.ts",
            "test-utils/setupVitest.ts",
            "vitest.workspace.ts",
            "playwright.config.ts",
            "cypress.config.js",
            "karma.conf.js",
            ".mocharc.cjs",
            "ava.config.js",
            "wdio.conf.ts",
            "nightwatch.conf.js",
            "protractor.conf.js",
            "src/login.cy.tsx",
            "src/sort.bench.ts",
            "src/sort.benchmark.mjs",
            "src/types.test-d.ts",
            "src/types.spec-d.mts",
        ] {
            let lang = if p.contains(".ts") {
                "typescript"
            } else {
                "javascript"
            };
            assert!(c(p, lang).is_some(), "{p}");
        }
        // Stories are documentation and dev tooling, not tests; names that
        // merely start like a runner are production modules.
        for p in [
            ".storybook/main.ts",
            ".storybook/preview.js",
            "src/Button.stories.tsx",
            "src/vitest.ts",
            "src/jest-helpers.ts",
            "src/cypress.ts",
            "src/playwright.ts",
            "src/karma.js",
            "src/attest.ts",
            "src/.test.ts",
            "src/mocks/axios.ts",
            "src/fixtures/a.ts",
        ] {
            let lang = if p.contains(".ts") {
                "typescript"
            } else {
                "javascript"
            };
            assert_eq!(c(p, lang), None, "{p}");
        }
        // The JS/TS directories are JS/TS conventions.
        assert_eq!(c("app/__mocks__/m.py", "python"), None);
        assert_eq!(c("cypress/plugin.go", "go"), None);
    }

    #[test]
    fn documented_test_support_in_other_languages() {
        for (p, l, want) in [
            ("shop/tests.py", "python", TestFileReason::FileName),
            ("app/FooTestCase.java", "java", TestFileReason::FileName),
            (
                "app/src/androidTest/java/x/A.java",
                "java",
                TestFileReason::LanguageRule,
            ),
            (
                "lib/src/commonTest/kotlin/x/A.kt",
                "kotlin",
                TestFileReason::LanguageRule,
            ),
            (
                "lib/src/jvmTest/kotlin/x/A.kt",
                "kotlin",
                TestFileReason::LanguageRule,
            ),
            (
                "lib/src/testFixtures/java/x/A.java",
                "java",
                TestFileReason::LanguageRule,
            ),
            (
                "lib/src/integrationTest/groovy/A.groovy",
                "groovy",
                TestFileReason::LanguageRule,
            ),
            (
                "PrimeService.Tests/Helpers.cs",
                "csharp",
                TestFileReason::Directory,
            ),
            (
                "Api.UnitTests/Fakes.cs",
                "csharp",
                TestFileReason::Directory,
            ),
            ("Lib.Tests/Util.fs", "fsharp", TestFileReason::Directory),
            (
                "integration_test/driver.dart",
                "dart",
                TestFileReason::Directory,
            ),
            ("t/lib/Helper.pm", "perl", TestFileReason::Directory),
        ] {
            assert_eq!(c(p, l), Some(want), "{p}");
        }
        for (p, l) in [
            ("shop/testing.py", "python"),
            ("shop/tests_util.py", "python"),
            ("app/src/main/java/x/A.java", "java"),
            ("app/src/latest/java/x/A.java", "java"),
            ("Prime.Tests.Common/A.cs", "csharp"),
            ("Tests.cs/A.cs", "csharp"),
            ("lib/integration/driver.dart", "dart"),
            ("lib/t/Helper.pm", "python"),
            ("t/helper.py", "python"),
        ] {
            assert_eq!(c(p, l), None, "{p}");
        }
    }

    #[test]
    fn classification_is_pure_and_stable() {
        let p = PathBuf::from("pkg/a_test.go");
        assert_eq!(classify_test_file(&p, "go"), classify_test_file(&p, "go"));
    }
}
