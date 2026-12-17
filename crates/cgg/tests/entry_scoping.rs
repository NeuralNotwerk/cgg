//! Entries and roots a framework row or a builtin root table must not
//! take: private helpers of a base-type host, parameterised XCTest
//! selectors, member calls named like a C library registrar, declarative
//! HTTP clients, contract lifecycle names on classes with no contract,
//! Go test names outside `_test.go`. Each test pins both sides: what is
//! still entered and what no longer is.

use std::collections::BTreeSet;
use std::fs;
use std::path::Path;

use assert_cmd::prelude::*;
use std::process::Command;
use tempfile::TempDir;

fn cgg() -> Command {
    Command::cargo_bin("cgg").expect("cgg binary")
}

fn write(dir: &Path, rel: &str, body: &str) {
    let p = dir.join(rel);
    if let Some(parent) = p.parent() {
        fs::create_dir_all(parent).unwrap();
    }
    fs::write(p, body).unwrap();
}

/// `(entry node, target)` for every entry edge of a run, and stderr.
fn entry_edges(dir: &Path) -> (BTreeSet<(String, String)>, String) {
    let out = cgg()
        .args(["-t", "json", "--jobs", "1"])
        .arg(dir)
        .assert()
        .success();
    let output = out.get_output();
    let doc: serde_json::Value =
        serde_json::from_slice(&output.stdout).expect("json graph");
    let name = |id: &serde_json::Value| -> String {
        let id = id.as_str().unwrap_or_default();
        match &doc["callables"] {
            serde_json::Value::Object(o) => o
                .get(id)
                .and_then(|c| c["qualified_name"].as_str())
                .unwrap_or_default()
                .to_string(),
            _ => String::new(),
        }
    };
    let edges = doc["edges"]
        .as_array()
        .unwrap()
        .iter()
        .map(|e| (name(&e["src"]), name(&e["dst"])))
        .filter(|(s, _)| s.starts_with("<framework-entry>"))
        .collect();
    (edges, String::from_utf8_lossy(&output.stderr).to_string())
}

fn targets(edges: &BTreeSet<(String, String)>) -> BTreeSet<String> {
    edges.iter().map(|(_, d)| d.clone()).collect()
}

/// The callables `--dead-code` reports at any confidence, and the roots
/// (qualified name, rule label).
fn dead_code(dir: &Path) -> (BTreeSet<String>, Vec<(String, String)>) {
    let out = cgg()
        .args([
            "--dead-code",
            "--no-graph",
            "--dead-code-format",
            "json",
            "--dead-code-confidence",
            "low",
            "--jobs",
            "1",
        ])
        .arg(dir)
        .assert()
        .success();
    let doc: serde_json::Value =
        serde_json::from_slice(&out.get_output().stdout).expect("json report");
    let findings = doc["findings"]
        .as_array()
        .unwrap()
        .iter()
        .map(|f| f["qualified_name"].as_str().unwrap().to_string())
        .collect();
    let roots = doc["roots"]
        .as_array()
        .unwrap()
        .iter()
        .map(|r| {
            (
                r["qualified_name"].as_str().unwrap_or_default().to_string(),
                r["rule"].as_str().unwrap_or_default().to_string(),
            )
        })
        .collect();
    (findings, roots)
}

fn rooted(roots: &[(String, String)], qn: &str) -> bool {
    roots.iter().any(|(q, _)| q == qn)
}

// ---------------------------------------------------------------------
// Base-type hosts: public members only
// ---------------------------------------------------------------------

#[test]
fn grpc_java_and_kotlin_enter_public_rpcs_not_private_helpers() {
    let tmp = TempDir::new().unwrap();
    write(
        tmp.path(),
        "S.java",
        "import io.grpc.stub.StreamObserver;\n\
         class S extends GreeterGrpc.GreeterImplBase {\n\
         \x20 @Override public void sayHello(Req r, StreamObserver<Rep> o) { helper(); }\n\
         \x20 private void helper() {}\n\
         \x20 public static S make() { return new S(); }\n}\n",
    );
    write(
        tmp.path(),
        "K.kt",
        "import io.grpc.Status\n\
         class K : GreeterGrpcKt.GreeterCoroutineImplBase() {\n\
         \x20 override suspend fun sayHi(r: Req): Rep = build()\n\
         \x20 private fun build(): Rep = Rep()\n}\n",
    );
    let (edges, err) = entry_edges(tmp.path());
    let t = targets(&edges);
    assert!(t.contains("S.sayHello"), "{t:?}\n{err}");
    assert!(!t.contains("S.helper"), "{t:?}");
    assert!(!t.contains("S.make"), "{t:?}");
    assert!(t.iter().any(|n| n.ends_with("K.sayHi")), "{t:?}");
    assert!(!t.iter().any(|n| n.ends_with("K.build")), "{t:?}");
}

#[test]
fn grpc_dotnet_skips_private_fsharp_and_csharp_members() {
    let tmp = TempDir::new().unwrap();
    write(
        tmp.path(),
        "G.cs",
        "using Grpc.Core;\n\
         public class G : Greeter.GreeterBase {\n\
         \x20 public override Task<Rep> SayHello(Req r, ServerCallContext c) => Help();\n\
         \x20 private Task<Rep> Help() => null;\n}\n",
    );
    write(
        tmp.path(),
        "G.fs",
        "namespace N\nopen Grpc.Core\n\
         type F() =\n  inherit Greeter.GreeterBase()\n\
         \x20 let helper x = x\n\
         \x20 member private this.Hidden() = 1\n\
         \x20 member this.Shown() = 2\n\
         \x20 override this.SayHello(r, c) = helper r\n",
    );
    let (edges, _) = entry_edges(tmp.path());
    let t = targets(&edges);
    assert!(t.contains("G.SayHello"), "{t:?}");
    assert!(!t.contains("G.Help"), "{t:?}");
    assert!(t.iter().any(|n| n.ends_with("F.Shown")), "{t:?}");
    for gone in ["F.Hidden", "F.helper"] {
        assert!(!t.iter().any(|n| n.ends_with(gone)), "{gone}: {t:?}");
    }
}

#[test]
fn thor_commands_are_public_methods_outside_no_commands() {
    let tmp = TempDir::new().unwrap();
    write(
        tmp.path(),
        "cli.rb",
        "require 'thor'\n\
         class Cli < Thor\n\
         \x20 desc 'x', 'y'\n  def x; end\n\
         \x20 no_commands do\n    def util; end\n  end\n\
         \x20 private\n  def hidden; end\n\
         \x20 public\n  def again; end\n\
         \x20 private def inline_priv; end\n\
         \x20 def later; end\n\
         \x20 protected\n  def prot; end\n\
         \x20 def named; end\n  private :named\nend\n",
    );
    let (edges, _) = entry_edges(tmp.path());
    let t = targets(&edges);
    for live in ["Cli::x", "Cli::again", "Cli::later"] {
        assert!(t.contains(live), "{live}: {t:?}");
    }
    for gone in [
        "Cli::util",
        "Cli::hidden",
        "Cli::inline_priv",
        "Cli::prot",
        "Cli::named",
    ] {
        assert!(!t.contains(gone), "{gone}: {t:?}");
    }
}

// ---------------------------------------------------------------------
// XCTest
// ---------------------------------------------------------------------

#[test]
fn xctest_takes_parameterless_test_methods_only() {
    let tmp = TempDir::new().unwrap();
    write(
        tmp.path(),
        "FooTests.m",
        "#import <XCTest/XCTest.h>\n@interface FooTests : XCTestCase\n@end\n\
         @implementation FooTests\n\
         - (void)setUpWithError:(NSError **)e {}\n\
         - (void)tearDownWithError:(NSError **)e {}\n\
         - (void)testAdds { [self testHelper:1]; }\n\
         - (void)testHelper:(int)x {}\n@end\n",
    );
    write(
        tmp.path(),
        "BarTests.swift",
        "import XCTest\nclass BarTests: XCTestCase {\n\
         \x20 func testRuns() { testCheck(x: 1) }\n\
         \x20 func testCheck(x: Int) {}\n}\n",
    );
    let (edges, _) = entry_edges(tmp.path());
    let t = targets(&edges);
    for live in [
        "FooTests::testAdds",
        "FooTests::setUpWithError",
        "FooTests::tearDownWithError",
    ] {
        assert!(t.contains(live), "{live}: {t:?}");
    }
    assert!(!t.contains("FooTests::testHelper"), "{t:?}");
    assert!(t.iter().any(|n| n.ends_with("testRuns")), "{t:?}");
    assert!(!t.iter().any(|n| n.ends_with("testCheck")), "{t:?}");
}

// ---------------------------------------------------------------------
// C and C++ library registrars
// ---------------------------------------------------------------------

#[test]
fn c_library_registrars_count_bare_or_through_std_only() {
    let tmp = TempDir::new().unwrap();
    write(
        tmp.path(),
        "a.cpp",
        "#include <csignal>\n#include <cstdlib>\n\
         struct Bus { void signal(int, void (*)(int)); };\n\
         static void on_event(int) {}\nstatic void on_sig(int) {}\n\
         static void on_sig2(int) {}\nstatic void bye() {}\n\
         int main() {\n  Bus bus;\n  bus.signal(3, on_event);\n\
         \x20 std::signal(SIGINT, on_sig);\n  ::signal(SIGTERM, on_sig2);\n\
         \x20 std::atexit(bye);\n  return 0;\n}\n",
    );
    write(
        tmp.path(),
        "b.c",
        "#include <signal.h>\nstruct bus { void (*signal)(int, void (*)(int)); };\n\
         static void on_member(int x) {}\nstatic void on_c(int x) {}\n\
         void go(struct bus *b) { b->signal(3, on_member); signal(SIGINT, on_c); }\n",
    );
    let (_, roots) = dead_code(tmp.path());
    for live in ["on_sig", "on_sig2", "bye", "on_c"] {
        assert!(rooted(&roots, live), "{live}: {roots:?}");
    }
    for gone in ["on_event", "on_member"] {
        assert!(!rooted(&roots, gone), "{gone}: {roots:?}");
    }
}

// ---------------------------------------------------------------------
// JVM rows
// ---------------------------------------------------------------------

#[test]
fn async_is_not_a_spring_job_but_scheduled_is() {
    let tmp = TempDir::new().unwrap();
    write(
        tmp.path(),
        "J.java",
        "import org.springframework.scheduling.annotation.*;\n\
         class J {\n  @Scheduled(fixedRate = 1000) public void tick() {}\n\
         \x20 @Async public void later() {}\n}\n",
    );
    let (edges, _) = entry_edges(tmp.path());
    let t = targets(&edges);
    assert!(t.contains("J.tick"), "{t:?}");
    assert!(!t.contains("J.later"), "{t:?}");
}

#[test]
fn declarative_http_clients_are_not_routes_and_abstract_routes_move_to_overrides() {
    let tmp = TempDir::new().unwrap();
    write(
        tmp.path(),
        "Client.java",
        "import org.springframework.cloud.openfeign.FeignClient;\n\
         import org.springframework.web.bind.annotation.GetMapping;\n\
         @FeignClient(name = \"pets\")\ninterface PetsClient {\n\
         \x20 @GetMapping(\"/remote\") String remote();\n}\n",
    );
    write(
        tmp.path(),
        "Mp.java",
        "import org.eclipse.microprofile.rest.client.inject.RegisterRestClient;\n\
         import jakarta.ws.rs.*;\n\
         @RegisterRestClient\n@Path(\"/mp\")\ninterface MpClient {\n\
         \x20 @GET String fetch();\n}\n",
    );
    write(
        tmp.path(),
        "Api.java",
        "import org.springframework.web.bind.annotation.*;\n\
         interface PetsApi {\n  @GetMapping(\"/pets/{id}\") Pet getPet(long id);\n}\n\
         @RestController\nclass PetsController implements PetsApi {\n\
         \x20 @Override public Pet getPet(long id) { return null; }\n}\n",
    );
    let (edges, _) = entry_edges(tmp.path());
    let t = targets(&edges);
    assert!(!t.contains("PetsClient.remote"), "{t:?}");
    assert!(!t.contains("MpClient.fetch"), "{t:?}");
    assert!(!t.contains("PetsApi.getPet"), "{t:?}");
    assert!(t.contains("PetsController.getPet"), "{t:?}");
}

/// A JAX-RS interface's class `@Path` and its methods' `@GET`/`@DELETE`
/// still apply once the entries move to the implementation in another
/// file, so an HTTP client keeps reaching the right method.
#[test]
fn moved_interface_routes_keep_their_class_prefix() {
    let tmp = TempDir::new().unwrap();
    write(
        tmp.path(),
        "api/IEngine.java",
        r#"package api;
import jakarta.ws.rs.*;
@Path("/engine")
public interface IEngine {
    @POST @Path("/start") String start();
    @POST String create(String body);
    @GET @Path("/{id}") String read(@PathParam("id") String id);
    @DELETE @Path("/{id}") void drop(@PathParam("id") String id);
    @GET @Path("/list") String list(@QueryParam("q") String q, @QueryParam("s") @DefaultValue("") String s);
    @POST @Path("/list") String list(@QueryParam("q") String q, Boolean all);
}
"#,
    );
    write(
        tmp.path(),
        "impl/Engine.java",
        r#"package impl;
import api.IEngine;
public class Engine implements IEngine {
    @Override public String start() { return ""; }
    @Override public String create(String body) { return body; }
    @Override public String read(String id) { return id; }
    @Override public void drop(String id) { }
    @Override public String list(String q, String s) { return q; }
    @Override public String list(String q, Boolean all) { return q; }
}
"#,
    );
    write(
        tmp.path(),
        "web/client.js",
        "export async function go() { return fetch('/engine/start', { method: 'POST' }); }\n\
         export async function get(id) { return fetch(`/engine/${id}`); }\n\
         export async function all() { return fetch('/engine/list'); }\n\
         export async function make() { return fetch('/engine', { method: 'POST' }); }\n",
    );
    let out = cgg()
        .args(["-t", "json", "--jobs", "1"])
        .arg(tmp.path())
        .assert()
        .success();
    let doc: serde_json::Value =
        serde_json::from_slice(&out.get_output().stdout).unwrap();
    let name = |id: &serde_json::Value| {
        doc["callables"][id.as_str().unwrap()]["qualified_name"]
            .as_str()
            .unwrap_or_default()
            .to_string()
    };
    let http: BTreeSet<(String, String)> = doc["edges"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|e| e["resolver"] == "channel")
        .map(|e| (name(&e["src"]), name(&e["dst"])))
        .collect();
    let want: BTreeSet<(String, String)> = [
        ("all", "impl.Engine.list"),
        ("get", "impl.Engine.read"),
        ("go", "impl.Engine.start"),
        ("make", "impl.Engine.create"),
    ]
    .into_iter()
    .map(|(a, b)| (a.to_string(), b.to_string()))
    .collect();
    assert_eq!(http, want);
}

#[test]
fn compose_enters_previews_not_every_composable() {
    let tmp = TempDir::new().unwrap();
    write(
        tmp.path(),
        "Ui.kt",
        "import androidx.compose.runtime.Composable\n\
         import androidx.compose.ui.tooling.preview.Preview\n\
         @Composable fun Greeting(n: String) {}\n\
         @Composable fun Orphan() {}\n\
         @Preview @Composable fun GreetingPreview() { Greeting(\"a\") }\n",
    );
    let (dead, roots) = dead_code(tmp.path());
    assert!(
        roots.iter().any(|(q, _)| q.ends_with("GreetingPreview")),
        "{roots:?}"
    );
    assert!(
        !roots.iter().any(|(q, _)| q.ends_with("Orphan")),
        "{roots:?}"
    );
    assert!(dead.iter().any(|q| q.ends_with("Orphan")), "{dead:?}");
    assert!(!dead.iter().any(|q| q.ends_with("Greeting")), "{dead:?}");
}

#[test]
fn swing_enters_listener_callbacks_not_every_member() {
    let tmp = TempDir::new().unwrap();
    write(
        tmp.path(),
        "W.java",
        "import javax.swing.*;\nimport java.awt.event.*;\n\
         class L implements ActionListener {\n\
         \x20 public void actionPerformed(ActionEvent e) { tidy(); }\n\
         \x20 void tidy() {}\n  void spare() {}\n}\n\
         class Model extends javax.swing.table.AbstractTableModel {\n\
         \x20 public int getRowCount() { return 0; }\n  int unused() { return 1; }\n}\n",
    );
    let (dead, roots) = dead_code(tmp.path());
    assert!(rooted(&roots, "L.actionPerformed"), "{roots:?}");
    assert!(rooted(&roots, "Model.getRowCount"), "{roots:?}");
    for gone in ["L.spare", "Model.unused"] {
        assert!(!rooted(&roots, gone), "{gone}: {roots:?}");
        assert!(dead.contains(gone), "{gone}: {dead:?}");
    }
    assert!(!dead.contains("L.tidy"), "{dead:?}");
}

#[test]
fn spock_string_named_methods_need_a_spec_or_test_file() {
    let tmp = TempDir::new().unwrap();
    write(
        tmp.path(),
        "src/test/groovy/CalcSpec.groovy",
        "import spock.lang.Specification\n\
         class CalcSpec extends Specification {\n  def \"adds\"() { expect: 1 == 1 }\n}\n",
    );
    write(
        tmp.path(),
        "src/main/groovy/Dsl.groovy",
        "import spock.lang.Shared\nclass Dsl {\n  def \"label me\"() { 1 }\n}\n",
    );
    let (edges, _) = entry_edges(tmp.path());
    let t = targets(&edges);
    assert!(t.iter().any(|n| n.contains("adds")), "{t:?}");
    assert!(!t.iter().any(|n| n.contains("label me")), "{t:?}");
}

// ---------------------------------------------------------------------
// Builtin lifecycle roots
// ---------------------------------------------------------------------

#[test]
fn jvm_run_and_android_names_root_only_on_classes_with_a_contract() {
    let tmp = TempDir::new().unwrap();
    write(
        tmp.path(),
        "Job.java",
        "class Job implements Runnable {\n  public void run() {}\n}\n\
         class Plain {\n  void run() {}\n  void onCreate() {}\n}\n",
    );
    write(
        tmp.path(),
        "K.kt",
        "class T : Thread() {\n  override fun run() {}\n}\n\
         class P {\n  fun run() {}\n}\n",
    );
    let (dead, roots) = dead_code(tmp.path());
    assert!(rooted(&roots, "Job.run"), "{roots:?}");
    assert!(rooted(&roots, "T.run"), "{roots:?}");
    for gone in ["Plain.run", "Plain.onCreate", "P.run"] {
        assert!(dead.contains(gone), "{gone}: {dead:?}");
    }
}

#[test]
fn otp_callbacks_root_only_in_behaviour_modules() {
    let tmp = TempDir::new().unwrap();
    write(
        tmp.path(),
        "srv.erl",
        "-module(srv).\n-behaviour(gen_server).\n\
         handle_call(_, _, S) -> {reply, ok, S}.\n",
    );
    write(
        tmp.path(),
        "plain.erl",
        "-module(plain).\nhandle_call(_, _, S) -> S.\n",
    );
    // An older module states no behaviour and starts itself instead.
    write(
        tmp.path(),
        "old.erl",
        "-module(old).\n-export([start_link/0]).\n\
         start_link() -> gen_server:start_link({local, old}, old, [], []).\n\
         handle_call(_, _, S) -> {reply, ok, S}.\nterminate(_, _) -> ok.\n",
    );
    write(
        tmp.path(),
        "w.ex",
        "defmodule W do\n  use GenServer\n  def handle_cast(_m, s), do: {:noreply, s}\nend\n\
         defmodule Q do\n  def handle_cast(m, s), do: {m, s}\nend\n",
    );
    let (dead, roots) = dead_code(tmp.path());
    assert!(rooted(&roots, "srv:handle_call"), "{roots:?}");
    assert!(rooted(&roots, "W::handle_cast"), "{roots:?}");
    assert!(rooted(&roots, "old:handle_call"), "{roots:?}");
    assert!(rooted(&roots, "old:terminate"), "{roots:?}");
    assert!(dead.contains("plain:handle_call"), "{dead:?}");
    assert!(dead.contains("Q::handle_cast"), "{dead:?}");
}

#[test]
fn describe_is_not_a_conventional_root() {
    let tmp = TempDir::new().unwrap();
    write(
        tmp.path(),
        "a.py",
        "class A:\n    def describe(self):\n        return 1\n",
    );
    let (dead, roots) = dead_code(tmp.path());
    assert!(!rooted(&roots, "a.A.describe"), "{roots:?}");
    assert!(dead.contains("a.A.describe"), "{dead:?}");
}

// ---------------------------------------------------------------------
// Go, Solidity, PowerShell, Ruby jobs
// ---------------------------------------------------------------------

#[test]
fn go_test_names_count_only_in_test_files() {
    let tmp = TempDir::new().unwrap();
    write(
        tmp.path(),
        "srv.go",
        "package srv\nimport \"testing\"\n\
         func TestServer(t testing.TB) {}\n",
    );
    write(
        tmp.path(),
        "srv_test.go",
        "package srv\nimport \"testing\"\n\
         func Test(t *testing.T) { TestServer(t) }\n\
         func BenchmarkX(b *testing.B) {}\n",
    );
    let (edges, _) = entry_edges(tmp.path());
    let t = targets(&edges);
    assert!(t.iter().any(|n| n.ends_with("Test")), "{t:?}");
    assert!(t.iter().any(|n| n.ends_with("BenchmarkX")), "{t:?}");
    assert!(!t.iter().any(|n| n.ends_with("TestServer")), "{t:?}");
}

#[test]
fn foundry_tests_are_test_entries_not_public_surface() {
    let tmp = TempDir::new().unwrap();
    write(
        tmp.path(),
        "src/Counter.sol",
        "pragma solidity ^0.8.0;\ncontract Counter {\n\
         \x20 uint public n;\n  function inc() public { n++; }\n}\n",
    );
    write(
        tmp.path(),
        "test/Counter.t.sol",
        "pragma solidity ^0.8.0;\nimport \"forge-std/Test.sol\";\n\
         contract CounterTest is Test {\n\
         \x20 function setUp() public {}\n\
         \x20 function testInc() public {}\n\
         \x20 function invariant_n() public {}\n\
         \x20 function helper() public {}\n}\n",
    );
    let (edges, err) = entry_edges(tmp.path());
    let foundry: BTreeSet<String> = edges
        .iter()
        .filter(|(s, _)| s.contains("::test::foundry"))
        .map(|(_, d)| d.clone())
        .collect();
    for live in ["setUp", "testInc", "invariant_n"] {
        assert!(
            foundry.iter().any(|n| n.ends_with(live)),
            "{live}: {foundry:?}\n{err}"
        );
    }
    let public: BTreeSet<String> = edges
        .iter()
        .filter(|(s, _)| s.contains("solidity-public"))
        .map(|(_, d)| d.clone())
        .collect();
    assert!(public.iter().any(|n| n.ends_with("inc")), "{public:?}");
    assert!(
        !public.iter().any(|n| n.contains("CounterTest")),
        "{public:?}"
    );
}

#[test]
fn a_run_ps1_alone_is_not_an_azure_function() {
    let tmp = TempDir::new().unwrap();
    write(
        tmp.path(),
        "build/run.ps1",
        "param($Target)\nWrite-Host $Target\n",
    );
    let (_, err) = entry_edges(tmp.path());
    assert!(!err.contains("azure-functions"), "{err}");
    write(
        tmp.path(),
        "HttpTrigger/run.ps1",
        "param($Request, $TriggerMetadata)\n\
         Push-OutputBinding -Name Response -Value ([HttpResponseContext]@{ Body = 'hi' })\n",
    );
    let (_, err) = entry_edges(tmp.path());
    assert!(err.contains("azure-functions"), "{err}");
}

#[test]
fn active_job_is_its_own_row_beside_sidekiq() {
    let tmp = TempDir::new().unwrap();
    write(
        tmp.path(),
        "app/jobs/mail_job.rb",
        "class MailJob < ApplicationJob\n  def perform(id); end\nend\n",
    );
    write(
        tmp.path(),
        "app/workers/sync_worker.rb",
        "class SyncWorker\n  include Sidekiq::Job\n  def perform(id); end\nend\n",
    );
    let (edges, _) = entry_edges(tmp.path());
    assert!(
        edges
            .iter()
            .any(|(s, d)| s.contains("::activejob::") && d == "MailJob::perform"),
        "{edges:?}"
    );
    assert!(
        !edges
            .iter()
            .any(|(s, d)| s.contains("::sidekiq::") && d == "MailJob::perform"),
        "{edges:?}"
    );
}

// ---------------------------------------------------------------------
// Corpus follow-ups: Unity messages, DI constructors, Kotlin
// Multiplatform
// ---------------------------------------------------------------------

/// Unity sends its messages by name, to private methods too: the
/// private-helper skip of base-type rows does not apply there.
#[test]
fn unity_private_messages_stay_roots() {
    let tmp = TempDir::new().unwrap();
    write(
        tmp.path(),
        "B.cs",
        "using UnityEngine;\npublic class B : MonoBehaviour {\n\
         \x20 private void Update() {}\n  void Awake() {}\n  private void Helper() {}\n}\n",
    );
    let (dead, roots) = dead_code(tmp.path());
    assert!(rooted(&roots, "B.Update"), "{roots:?}");
    assert!(rooted(&roots, "B.Awake"), "{roots:?}");
    assert!(dead.contains("B.Helper"), "{dead:?}");
}

/// A host that calls every public member of a class constructs it too.
#[test]
fn public_member_hosts_construct_their_classes() {
    let tmp = TempDir::new().unwrap();
    write(
        tmp.path(),
        "G.cs",
        "using Grpc.Core;\nnamespace D {\n\
         public class GreeterService : Greeter.GreeterBase {\n\
         \x20 public GreeterService(ILogger l) {}\n\
         \x20 public override Task<R> SayHello(Q q, ServerCallContext c) { return null; }\n\
         \x20 private void Tidy() {}\n}\n}\n",
    );
    let (edges, err) = entry_edges(tmp.path());
    let t = targets(&edges);
    assert!(t.contains("D.GreeterService.SayHello"), "{t:?}\n{err}");
    // The constructor is no RPC: a root mark, not an entry.
    assert!(!t.contains("D.GreeterService.GreeterService"), "{t:?}");
    assert!(!t.contains("D.GreeterService.Tidy"), "{t:?}");
    let (dead, roots) = dead_code(tmp.path());
    assert!(
        rooted(&roots, "D.GreeterService.GreeterService"),
        "{roots:?}"
    );
    assert!(dead.contains("D.GreeterService.Tidy"), "{dead:?}");
}

/// Kotlin Multiplatform: a call names the `expect` declaration, and each
/// platform's `actual` runs. The actuals are live through it, and a call
/// with one declaration and several actuals binds the declaration.
#[test]
fn kotlin_actuals_live_through_their_expect_declaration() {
    let tmp = TempDir::new().unwrap();
    write(
        tmp.path(),
        "src/commonMain/kotlin/a/Core.kt",
        "package a\nimport b.Other\n\nexpect fun core(x: Int)\n\nfun host() {\n    core(1)\n}\n",
    );
    for (dir, helper) in [
        ("androidMain", "helperA"),
        ("iosMain", "helperI"),
        ("jvmMain", "helperJ"),
    ] {
        write(
            tmp.path(),
            &format!("src/{dir}/kotlin/a/Core.{dir}.kt"),
            &format!(
                "package a\n\nactual fun core(x: Int) {{\n    {helper}()\n}}\n\nfun {helper}() {{}}\n"
            ),
        );
    }
    write(
        tmp.path(),
        "src/jvmMain/kotlin/a/Main.kt",
        "package a\nimport b.Other\n\nfun main() {\n    host()\n}\n",
    );
    let out = cgg()
        .args(["-t", "json", "--jobs", "1"])
        .arg(tmp.path())
        .assert()
        .success();
    let doc: serde_json::Value =
        serde_json::from_slice(&out.get_output().stdout).expect("json graph");
    let qn = |id: &serde_json::Value| -> String {
        doc["callables"][id.as_str().unwrap_or_default()]["qualified_name"]
            .as_str()
            .unwrap_or_default()
            .to_string()
    };
    let from_host: Vec<String> = doc["edges"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|e| qn(&e["src"]) == "a.host")
        .map(|e| {
            let dst = e["dst"].as_str().unwrap_or_default();
            doc["callables"][dst]["signature_hint"]
                .as_str()
                .unwrap_or_default()
                .to_string()
        })
        .collect();
    assert_eq!(from_host, vec!["expect fun core(x: Int)".to_string()]);
    let (dead, _) = dead_code(tmp.path());
    for live in ["a.core", "a.helperA", "a.helperI", "a.helperJ", "a.host"] {
        assert!(!dead.contains(live), "{live}: {dead:?}");
    }
}
