//! JVM callables the host reaches without a call, a base method or a
//! method annotation: CDI observers (a parameter annotation), constructors
//! of classes the host builds, test specs, Jenkins steps, and what
//! `META-INF/services` and Ktor's configuration name. Each test pins both
//! sides: the callable is rooted (or entered), and its look-alike is not.

use std::collections::BTreeSet;
use std::fs;
use std::path::Path;

use assert_cmd::prelude::*;
use std::process::Command;
use tempfile::TempDir;

fn write(dir: &Path, rel: &str, body: &str) {
    let p = dir.join(rel);
    if let Some(parent) = p.parent() {
        fs::create_dir_all(parent).unwrap();
    }
    fs::write(p, body).unwrap();
}

/// `entry node -> target` for every framework entry edge.
fn entries(dir: &Path) -> BTreeSet<String> {
    let out = Command::cargo_bin("cgg")
        .unwrap()
        .args(["-t", "json", "--jobs", "1"])
        .arg(dir)
        .assert()
        .success();
    let doc: serde_json::Value =
        serde_json::from_slice(&out.get_output().stdout).expect("json graph");
    let name = |id: &serde_json::Value| -> String {
        doc["callables"][id.as_str().unwrap_or_default()]["qualified_name"]
            .as_str()
            .unwrap_or_default()
            .to_string()
    };
    doc["edges"]
        .as_array()
        .unwrap()
        .iter()
        .map(|e| (name(&e["src"]), name(&e["dst"])))
        .filter(|(s, _)| s.starts_with("<framework-entry>"))
        .map(|(s, d)| format!("{s} -> {d}"))
        .collect()
}

/// The qualified names `--dead-code` reports, at any confidence, tests
/// included.
fn dead(dir: &Path) -> BTreeSet<String> {
    let out = Command::cargo_bin("cgg")
        .unwrap()
        .args([
            "--dead-code",
            "--no-graph",
            "--dead-code-format",
            "json",
            "--dead-code-confidence",
            "low",
            "--include-tests",
            "--jobs",
            "1",
        ])
        .arg(dir)
        .assert()
        .success();
    let doc: serde_json::Value =
        serde_json::from_slice(&out.get_output().stdout).expect("json report");
    doc["findings"]
        .as_array()
        .unwrap()
        .iter()
        .map(|r| r["qualified_name"].as_str().unwrap_or_default().to_string())
        .collect()
}

fn tree(files: &[(&str, &str)]) -> TempDir {
    let tmp = TempDir::new().unwrap();
    for (rel, body) in files {
        write(tmp.path(), rel, body);
    }
    tmp
}

fn set(names: &[&str]) -> BTreeSet<String> {
    names.iter().map(|n| n.to_string()).collect()
}

#[test]
fn cdi_calls_observers_producers_and_disposers() {
    let t = tree(&[
        (
            "A.java",
            "package a;\nimport jakarta.enterprise.event.Observes;\n\
             import javax.enterprise.event.ObservesAsync;\n\
             import jakarta.enterprise.inject.Disposes;\n\
             import jakarta.enterprise.inject.Produces;\nclass A {\n\
             \x20 void on(@Observes String s) {}\n\
             \x20 void late(int x, @ObservesAsync(during = P.X) final List<String> s) {}\n\
             \x20 @Produces String make() { return \"\"; }\n\
             \x20 void close(@Disposes String s) {}\n  void plain(String s) {}\n}\n",
        ),
        (
            "K.kt",
            "package a\nimport jakarta.enterprise.event.Observes\nclass K {\n\
             \x20 fun onK(@Observes e: String) { }\n  fun plainK(e: String) { }\n}\n",
        ),
        // JAX-RS's `@Produces` beside another CDI import, and a project's
        // own `@Observes`.
        (
            "Rest.java",
            "package a;\nimport jakarta.enterprise.inject.Instance;\n\
             import jakarta.ws.rs.Produces;\nclass Rest {\n\
             \x20 @Produces(\"text/plain\") String text() { return \"\"; }\n}\n",
        ),
        (
            "Own.java",
            "package b;\n@interface Observes {}\n\
             class Own { void w(@Observes String s) {} }\n",
        ),
    ]);
    assert_eq!(
        dead(t.path()),
        set(&["a.A.plain", "a.K", "a.K.plainK", "a.Rest.text", "b.Own.w"])
    );
    // Root marks, not entry nodes.
    assert!(entries(t.path()).is_empty());
}

#[test]
fn the_host_constructs_components_providers_and_listeners() {
    let t = tree(&[
        (
            "M.kt",
            "package a\nimport android.app.Service\nimport android.content.BroadcastReceiver\n\
             import androidx.fragment.app.Fragment\nimport androidx.work.Worker\n\
             import jakarta.ws.rs.ext.ExceptionMapper\n\
             import org.springframework.context.ApplicationListener\n\
             class Sync : Service()\nclass Boot : BroadcastReceiver()\n\
             class Job(c: Ctx) : Worker(c)\n\
             abstract class Base(val x: Int) : Fragment()\nclass Home : Base(1)\n\
             abstract class Unused : Fragment()\n\
             class L : ApplicationListener<E> { override fun onApplicationEvent(e: E) {} }\n\
             class M : ExceptionMapper<Exception> { override fun toResponse(e: Exception) = null }\n\
             class Plain(val y: Int)\n",
        ),
        // A project's own `Service`.
        (
            "Own.kt",
            "package b\nopen class Service\nclass Mine : Service()\n",
        ),
        (
            "J.java",
            "package a;\nimport android.app.Fragment;\nclass J extends Fragment {\n\
             \x20 public J() {}\n  public J(int x) {}\n}\n",
        ),
    ]);
    let dead = dead(t.path());
    assert_eq!(
        dead,
        set(&["a.J.J", "a.Plain", "a.Unused", "b.Mine", "b.Service"])
    );
    assert!(entries(t.path()).iter().all(|e| !e.ends_with("a.M")));
}

/// Rows that mix classes the host builds with classes the program does
/// root the constructors of the former only.
#[test]
fn view_models_plugins_and_ide_extensions_are_constructed_by_the_host() {
    let t = tree(&[
        (
            "M.kt",
            "package a\nimport androidx.lifecycle.ViewModel\nimport androidx.lifecycle.ViewModelProvider\n\
             import com.intellij.openapi.actionSystem.AnAction\nimport com.intellij.openapi.fileTypes.FileType\n\
             class Vm : ViewModel()\nclass Fac : ViewModelProvider.Factory\n\
             class Act : AnAction()\nclass Ft : FileType\n",
        ),
        (
            "P.java",
            "package b;\nimport org.bukkit.plugin.java.JavaPlugin;\nimport org.bukkit.command.CommandExecutor;\n\
             class P extends JavaPlugin { public P() {} }\n\
             class Cmd implements CommandExecutor { public Cmd() {} }\n",
        ),
    ]);
    assert_eq!(dead(t.path()), set(&["a.Fac", "a.Ft", "b.Cmd.Cmd"]));
}

#[test]
fn kotest_and_spek_specs_are_entered_through_their_constructors() {
    let t = tree(&[
        (
            "S.kt",
            "package a\nimport io.kotest.core.spec.style.FunSpec\n\
             import io.kotest.core.spec.style.StringSpec\n\
             class Lambda : FunSpec({ test(\"x\") { h1() } })\n\
             abstract class Base : StringSpec()\n\
             class Sub : Base() {\n  init { \"q\" { h2() } }\n\
             \x20 override suspend fun beforeTest(t: Any) { }\n  fun extra() { }\n}\n\
             fun h1() { }\nfun h2() { }\nclass Other\n",
        ),
        (
            "P.kt",
            "package b\nimport org.spekframework.spek2.Spek\nclass Calc : Spek({ })\n",
        ),
        (
            "Own.kt",
            "package c\nopen class FunSpec\nclass Mine : FunSpec()\n",
        ),
    ]);
    let e = |n: &str| format!("<framework-entry>::test::kotest -> {n}");
    assert_eq!(
        entries(t.path()),
        [
            e("a.Lambda"),
            e("a.Sub"),
            e("a.Sub.beforeTest"),
            e("b.Calc")
        ]
        .into_iter()
        .collect()
    );
    let dead = dead(t.path());
    for live in ["a.Base", "a.h1", "a.h2"] {
        assert!(!dead.contains(live), "{live}: {dead:?}");
    }
    assert!(
        dead.contains("a.Other") && dead.contains("c.Mine"),
        "{dead:?}"
    );
}

/// What an object runs when it is first used has a caller, the object's
/// `<clinit>`, and a spec written as an object is entered through it.
#[test]
fn an_object_spec_is_entered_through_its_initializer() {
    let t = tree(&[(
        "S.kt",
        "package a\nimport io.kotest.core.spec.style.FunSpec\n\
         import org.spekframework.spek2.Spek\n\
         object One : FunSpec({\n  test(\"x\") { h1() }\n})\n\
         object Two : FunSpec() {\n  init { test(\"y\") { h2() } }\n}\n\
         object Three : Spek({\n  describe(\"z\") { h3() }\n})\n\
         object Plain {\n  val v = h4()\n  fun unused() {}\n}\n\
         object Quiet {\n  fun silent() {}\n}\n\
         fun h1() { }\nfun h2() { }\nfun h3() { }\nfun h4() = 1\n",
    )]);
    let e = |n: &str| format!("<framework-entry>::test::kotest -> a.{n}.<clinit>");
    assert_eq!(
        entries(t.path()),
        [e("One"), e("Two"), e("Three")].into_iter().collect()
    );
    let dead = dead(t.path());
    for live in ["a.h1", "a.h2", "a.h3", "a.h4", "a.Plain.<clinit>"] {
        assert!(!dead.contains(live), "{live}: {dead:?}");
    }
    assert!(!dead.iter().any(|d| d.contains("Quiet.<clinit>")));
    assert!(dead.contains("a.Plain.unused"), "{dead:?}");
}

#[test]
fn a_spock_feature_is_known_by_its_blocks_and_through_an_in_tree_base() {
    let t = tree(&[
        (
            "Base.groovy",
            "package a\nimport spock.lang.Specification\n\
             abstract class Base extends Specification { }\n",
        ),
        (
            "T.groovy",
            "package a\nclass T extends Base {\n  def setup() { }\n\
             \x20 def \"does x\"() { expect: true }\n  def named() { expect: true }\n\
             \x20 def both() {\n    given: def x = 1\n    when: x = 2\n    then: x == 2\n  }\n\
             \x20 def helper() { 1 }\n\
             \x20 def loops() { outer: for (i in 1..2) { break outer } }\n}\n",
        ),
        (
            "N.groovy",
            "package a\nclass N extends Thing { def notOne() { expect: true } }\n",
        ),
        // A JUnit test in a test file, labelling its statements.
        (
            "src/test/groovy/JTest.groovy",
            "package a\nimport org.junit.Test\nclass JTest extends Thing {\n\
             \x20 @Test void labelled() { when: go() }\n}\n",
        ),
    ]);
    let e = |n: &str| format!("<framework-entry>::test::spock -> a.T.{n}");
    let spock: BTreeSet<String> = entries(t.path())
        .into_iter()
        .filter(|e| e.contains("::spock"))
        .collect();
    let want = ["setup", "does x", "named", "both"].map(e);
    assert_eq!(spock, want.into_iter().collect());
    let dead = dead(t.path());
    for n in ["a.T.helper", "a.T.loops", "a.N.notOne"] {
        assert!(dead.contains(n), "{n}: {dead:?}");
    }
}

#[test]
fn a_jenkins_step_is_the_call_of_a_vars_script() {
    let t = tree(&[
        (
            "vars/build.groovy",
            "def call(Map m = [:]) { compile(m) }\ndef compile(m) { }\n",
        ),
        ("template/other.groovy", "def call() { }\n"),
        ("src/vars/Foo.groovy", "class Foo { def call() { } }\n"),
    ]);
    assert_eq!(
        entries(t.path()),
        set(&["<framework-entry>::cli::jenkins-shared-library::/build -> call"])
    );
    assert_eq!(dead(t.path()), set(&["Foo.call", "call"]));
}

#[test]
fn a_service_file_roots_the_constructors_of_its_providers() {
    let service = "META-INF/services/com.ext.Plugin";
    let java = "package a;\npublic class Impl implements com.ext.Plugin {\n\
                \x20 public Impl() {}\n  public Impl(int x) {}\n\
                \x20 public static class In implements com.ext.Plugin { public In() {} }\n}\n";
    let kotlin = "package a\nclass K : com.ext.Plugin\nclass Unlisted : com.ext.Plugin\n";
    let t = tree(&[
        (
            service,
            "# providers\na.Impl # one\na.K\na.Impl$In\na.Gone\n",
        ),
        ("Impl.java", java),
        ("K.kt", kotlin),
    ]);
    assert_eq!(dead(t.path()), set(&["a.Impl.Impl", "a.Unlisted"]));
    assert!(entries(t.path()).is_empty());
    // The same names in a file of another place are nobody's providers.
    let t = tree(&[("services/com.ext.Plugin", "a.K\n"), ("K.kt", kotlin)]);
    assert_eq!(dead(t.path()), set(&["a.K", "a.Unlisted"]));
}

#[test]
fn ktor_calls_the_modules_its_configuration_lists() {
    let app = "package a\nimport io.ktor.server.application.*\n\
               fun main(args: Array<String>) = io.ktor.server.netty.EngineMain.main(args)\n\
               fun Application.main() { }\nfun Application.other() { }\n\
               object Holder { fun Application.third() { } }\n";
    let want = set(&[
        "<framework-entry>::lifecycle::ktor::a.Holder.third -> a.Holder.third",
        "<framework-entry>::lifecycle::ktor::a.main -> a.main",
    ]);
    for (file, text) in [
        (
            "resources/application.conf",
            "ktor {\n  # modules = [ a.AppKt.other ]\n  application {\n    \
             modules = [ a.AppKt.main, \"a.Holder.third\" ]\n  }\n}\n",
        ),
        (
            "resources/application.yaml",
            "ktor:\n  application:\n    modules:\n      - a.AppKt.main\n      \
             - a.Holder.third\nx:\n  modules:\n    - a.AppKt.other\n",
        ),
    ] {
        let t = tree(&[(file, text), ("kotlin/App.kt", app)]);
        assert_eq!(entries(t.path()), want, "{file}");
        let dead = dead(t.path());
        assert!(dead.contains("a.other"), "{file}: {dead:?}");
    }
    // `OtherKt` is the class of another file.
    let t = tree(&[
        (
            "application.conf",
            "ktor.application.modules = [a.OtherKt.main]",
        ),
        ("App.kt", app),
    ]);
    assert!(entries(t.path()).is_empty());
    // `@file:JvmName` replaces the class name the file gives.
    for (head, named) in [
        ("@file:JvmName(\"Server\")\n", "a.Server.main"),
        (
            "@file:Suppress(\"x\")\n@file:[JvmName(name = \"Server\") JvmMultifileClass]\n",
            "a.Server.main",
        ),
        ("@file:JvmName(\"Server\")\n", "a.AppKt.main"),
    ] {
        let conf = format!("ktor.application.modules = [{named}]");
        let t = tree(&[
            ("application.conf", conf.as_str()),
            ("App.kt", &format!("{head}{app}")),
        ]);
        let want = if named.contains("Server") {
            set(&["<framework-entry>::lifecycle::ktor::a.main -> a.main"])
        } else {
            set(&[])
        };
        assert_eq!(entries(t.path()), want, "{head}{named}");
    }
}
