//! Framework base-type rules across the shapes a type's bases take
//! besides one header over its members: a base with no members of its own
//! (`class EmptyBase: XCTestCase {}`), a type split across declarations
//! (a Swift `extension`, a C# `partial` part, a reopened Ruby class), an
//! aliased base (Kotlin `typealias`), an object expression's own bases
//! (Kotlin `object : Base() { … }`), and generic arguments in a base
//! (`Base[int | str]`, `Base<A | B>`). Each test pins both sides.

use std::collections::{BTreeMap, BTreeSet};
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

/// Every dead-code root of a run, as qualified name -> detail.
fn roots(dir: &Path) -> BTreeMap<String, String> {
    let out = cgg()
        .args([
            "--dead-code",
            "--dead-code-format",
            "json",
            "--no-graph",
            "--jobs",
            "1",
        ])
        .arg(dir)
        .assert()
        .success();
    let doc: serde_json::Value =
        serde_json::from_slice(&out.get_output().stdout).expect("dead-code json");
    doc["roots"]
        .as_array()
        .unwrap()
        .iter()
        .map(|r| {
            (
                r["qualified_name"].as_str().unwrap_or_default().to_string(),
                r["detail"].as_str().unwrap_or_default().to_string(),
            )
        })
        .collect()
}

/// Targets of the entry edges of a run, by entry node.
fn entry_edges(dir: &Path) -> BTreeSet<(String, String)> {
    let out = cgg()
        .args(["-t", "json", "--jobs", "1"])
        .arg(dir)
        .assert()
        .success();
    let doc: serde_json::Value =
        serde_json::from_slice(&out.get_output().stdout).expect("json graph");
    let name = |id: &serde_json::Value| -> String {
        doc["callables"]
            .get(id.as_str().unwrap_or_default())
            .and_then(|c| c["qualified_name"].as_str())
            .unwrap_or_default()
            .to_string()
    };
    doc["edges"]
        .as_array()
        .unwrap()
        .iter()
        .map(|e| (name(&e["src"]), name(&e["dst"])))
        .filter(|(s, _)| s.starts_with("<framework-entry>"))
        .collect()
}

/// The callables a rule `rule` entered or root-marked.
fn rooted_by(dir: &Path, rule: &str) -> BTreeSet<String> {
    let needle = format!("`{rule}:");
    let mut out: BTreeSet<String> = roots(dir)
        .into_iter()
        .filter(|(_, d)| d.contains(&needle))
        .map(|(q, _)| q)
        .collect();
    let node = format!("::{rule}");
    for (src, dst) in entry_edges(dir) {
        if src.ends_with(&node) || src.contains(&format!("{node}::")) {
            out.insert(dst);
        }
    }
    out
}

#[test]
fn swift_test_bases_pass_through_member_less_classes_and_extensions() {
    let tmp = TempDir::new().unwrap();
    write(
        tmp.path(),
        "Sources/App/AppTests.swift",
        "import XCTest\n\
         class EmptyBase: XCTestCase {}\n\
         class FooTests: EmptyBase {\n    func testA() {}\n}\n\
         class BarTests: XCTestCase {}\n\
         extension BarTests {\n    func testB() {}\n}\n\
         struct Outer {\n    class Inner: XCTestCase {}\n}\n\
         extension Outer.Inner {\n    func testC() {}\n}\n\
         class Plain {}\n\
         extension Plain {\n    func testNotATest() {}\n}\n",
    );
    let got = rooted_by(tmp.path(), "xctest");
    for live in ["FooTests.testA", "BarTests.testB", "Outer.Inner.testC"] {
        assert!(got.contains(live), "{live}: {got:?}");
    }
    assert!(!got.contains("Plain.testNotATest"), "{got:?}");
}

#[test]
fn dart_base_chain_passes_through_a_member_less_class() {
    let tmp = TempDir::new().unwrap();
    write(
        tmp.path(),
        "lib/cmd.dart",
        "import 'package:args/command_runner.dart';\n\
         abstract class BaseCommand extends Command<int> {}\n\
         class FooCommand extends BaseCommand {\n\
         \x20 @override\n  Future<int> run() async {\n    return 0;\n  }\n}\n\
         class Plain {\n  Future<int> run() async => 1;\n}\n",
    );
    let got = rooted_by(tmp.path(), "dart-args");
    assert!(got.contains("FooCommand::run"), "{got:?}");
    assert!(!got.contains("Plain::run"), "{got:?}");
}

#[test]
fn csharp_partial_parts_share_their_bases() {
    let tmp = TempDir::new().unwrap();
    // EF writes a migration as `partial class Init : Migration` with
    // `Up`/`Down`, plus an `Init.Designer.cs` part with no base holding
    // `BuildTargetModel`.
    write(
        tmp.path(),
        "Migrations/Init.cs",
        "using Microsoft.EntityFrameworkCore.Migrations;\n\
         namespace App.Migrations\n{\n\
         \x20   public partial class Init : Migration\n    {\n\
         \x20       protected override void Up(MigrationBuilder b) {}\n    }\n}\n",
    );
    write(
        tmp.path(),
        "Migrations/Init.Designer.cs",
        "using Microsoft.EntityFrameworkCore;\n\
         using Microsoft.EntityFrameworkCore.Migrations;\n\
         namespace App.Migrations\n{\n\
         \x20   [Migration(\"20200101_Init\")]\n    partial class Init\n    {\n\
         \x20       protected override void BuildTargetModel(ModelBuilder m) {}\n    }\n}\n",
    );
    // A Blazor code-behind split from the part naming `ComponentBase`.
    write(
        tmp.path(),
        "Pages/Counter.razor.cs",
        "using Microsoft.AspNetCore.Components;\n\
         namespace App.Pages\n{\n    public partial class Counter : ComponentBase {}\n}\n",
    );
    write(
        tmp.path(),
        "Pages/Counter.Logic.cs",
        "using Microsoft.AspNetCore.Components;\n\
         namespace App.Pages\n{\n    public partial class Counter\n    {\n\
         \x20       protected override void OnInitialized() {}\n    }\n}\n",
    );
    // Same simple name, another namespace, no base: not a component.
    write(
        tmp.path(),
        "Other/Counter.cs",
        "using Microsoft.AspNetCore.Components;\n\
         namespace App.Other\n{\n    public partial class Counter\n    {\n\
         \x20       protected void OnInitialized() {}\n    }\n}\n",
    );
    // File-scoped namespaces: two unrelated classes of one simple name,
    // one a gRPC service, are not parts of one type.
    write(
        tmp.path(),
        "Basket.API/BasketService.cs",
        "using Grpc.Core;\nnamespace Shop.Basket.API.Grpc;\n\
         public class BasketService : Basket.BasketBase\n{\n\
         \x20   public override Task<Reply> GetBasket(Req r, ServerCallContext c) => null;\n}\n",
    );
    write(
        tmp.path(),
        "WebApp/BasketService.cs",
        "using Grpc.Core;\nnamespace Shop.WebApp.Services;\n\
         public class BasketService\n{\n\
         \x20   public Task GetBasketAsync() => null;\n}\n",
    );
    let grpc = rooted_by(tmp.path(), "grpc-dotnet");
    assert!(
        grpc.iter().any(|q| q.ends_with("BasketService.GetBasket")),
        "{grpc:?}"
    );
    assert!(
        !grpc.iter().any(|q| q.ends_with("GetBasketAsync")),
        "{grpc:?}"
    );
    let ef = rooted_by(tmp.path(), "ef-core");
    for live in [
        "App.Migrations.Init.Up",
        "App.Migrations.Init.BuildTargetModel",
    ] {
        assert!(ef.contains(live), "{live}: {ef:?}");
    }
    let blazor = rooted_by(tmp.path(), "blazor-lifecycle");
    assert!(
        blazor.contains("App.Pages.Counter.OnInitialized"),
        "{blazor:?}"
    );
    assert!(
        !blazor.contains("App.Other.Counter.OnInitialized"),
        "{blazor:?}"
    );
}

#[test]
fn csharp_base_chain_passes_through_a_member_less_class() {
    let tmp = TempDir::new().unwrap();
    write(
        tmp.path(),
        "Jobs.cs",
        "using Quartz;\nnamespace App.Jobs\n{\n\
         \x20   public abstract class EmptyJob : IJob {}\n\
         \x20   public class RealJob : EmptyJob\n    {\n\
         \x20       public Task Execute(IJobExecutionContext ctx) { return null; }\n    }\n}\n",
    );
    let got = rooted_by(tmp.path(), "quartz");
    assert!(got.contains("App.Jobs.RealJob.Execute"), "{got:?}");
}

#[test]
fn ruby_reopened_class_keeps_its_base() {
    let tmp = TempDir::new().unwrap();
    write(tmp.path(), "Gemfile", "gem \"rails\"\n");
    write(
        tmp.path(),
        "app/jobs/hard_job.rb",
        "class HardJob < ActiveJob::Base\nend\n\n\
         class HardJob\n  def perform(x)\n    x\n  end\nend\n\n\
         class Unrelated\n  def perform(x)\n    x\n  end\nend\n",
    );
    let got = rooted_by(tmp.path(), "activejob");
    assert!(
        got.iter()
            .any(|q| q.ends_with("perform") && q.contains("HardJob")),
        "{got:?}"
    );
    assert!(!got.iter().any(|q| q.contains("Unrelated")), "{got:?}");
}

#[test]
fn kotlin_typealias_base_and_object_expression_bases() {
    let tmp = TempDir::new().unwrap();
    write(
        tmp.path(),
        "src/main/kotlin/app/Src.kt",
        "package app\n\n\
         import androidx.paging.PagingSource\n\
         import androidx.paging.PagingState\n\n\
         typealias Base = PagingSource<Int, String>\n\n\
         class MySource : Base() {\n\
         \x20   override suspend fun load(params: LoadParams<Int>): LoadResult<Int, String> = TODO()\n\
         \x20   override fun getRefreshKey(state: PagingState<Int, String>): Int? = null\n}\n\n\
         open class Holder : Other() {\n\
         \x20   val src = object : PagingSource<Int, String>() {\n\
         \x20       override suspend fun load(params: LoadParams<Int>): LoadResult<Int, String> = TODO()\n\
         \x20   }\n\
         \x20   fun keep() {}\n}\n\n\
         class Sub : Holder() {\n\
         \x20   suspend fun load(params: Int): Int = 0\n}\n",
    );
    let got = rooted_by(tmp.path(), "androidx-paging");
    for live in [
        "app.MySource.load",
        "app.MySource.getRefreshKey",
        "app.Holder.load",
    ] {
        assert!(got.contains(live), "{live}: {got:?}");
    }
    // The object expression's base is not its enclosing class's.
    for gone in ["app.Holder.keep", "app.Sub.load"] {
        assert!(!got.contains(gone), "{gone}: {got:?}");
    }
}

#[test]
fn python_generic_union_and_multi_line_bases_match() {
    let tmp = TempDir::new().unwrap();
    write(
        tmp.path(),
        "custom_components/x/sensor.py",
        "from homeassistant.helpers.update_coordinator import DataUpdateCoordinator\n\n\n\
         class Coord(DataUpdateCoordinator[int | str]):\n\
         \x20   async def async_update_data(self):\n        return 1\n\n\n\
         class Multi(\n    DataUpdateCoordinator[\n        dict[str, int],\n    ]\n):\n\
         \x20   async def async_refresh_me(self):\n        return 2\n\n\n\
         class Plain:\n    async def async_other(self):\n        return 3\n",
    );
    let got = rooted_by(tmp.path(), "home-assistant-entity");
    for live in [
        "custom_components.x.sensor.Coord.async_update_data",
        "custom_components.x.sensor.Multi.async_refresh_me",
    ] {
        assert!(
            got.iter()
                .any(|q| q.ends_with(live.rsplit_once(".sensor.").unwrap().1)),
            "{live}: {got:?}"
        );
    }
    assert!(
        !got.iter().any(|q| q.ends_with("Plain.async_other")),
        "{got:?}"
    );
}

#[test]
fn typescript_generic_union_base_matches() {
    let tmp = TempDir::new().unwrap();
    write(
        tmp.path(),
        "src/commands/foo.ts",
        "import { Command } from '@oclif/core';\n\n\
         export default class Foo extends Command<A | B> {\n  async run(): Promise<void> {}\n}\n\n\
         export class Bar extends Command<\n  A |\n  B\n> {\n  async run(): Promise<void> {}\n}\n",
    );
    let got = rooted_by(tmp.path(), "oclif");
    for live in ["Foo.run", "Bar.run"] {
        assert!(got.iter().any(|q| q.ends_with(live)), "{live}: {got:?}");
    }
}

#[test]
fn kotlin_local_declared_as_a_typealias_types_its_receiver() {
    let tmp = TempDir::new().unwrap();
    write(
        tmp.path(),
        "src/A.kt",
        "package app\n\nclass Real {\n    fun go() {}\n}\n\n\
         class Other {\n    fun go() {}\n}\n\n\
         typealias R = Real\n\nfun make(): R = Real()\n\n\
         fun useLocal() {\n    val r: R = make()\n    r.go()\n}\n",
    );
    let out = cgg()
        .args(["-t", "json", "--jobs", "1"])
        .arg(tmp.path())
        .assert()
        .success();
    let doc: serde_json::Value =
        serde_json::from_slice(&out.get_output().stdout).expect("json graph");
    let name = |id: &serde_json::Value| -> String {
        doc["callables"]
            .get(id.as_str().unwrap_or_default())
            .and_then(|c| c["qualified_name"].as_str())
            .unwrap_or_default()
            .to_string()
    };
    let edges: BTreeSet<(String, String)> = doc["edges"]
        .as_array()
        .unwrap()
        .iter()
        .map(|e| (name(&e["src"]), name(&e["dst"])))
        .collect();
    assert!(
        edges.contains(&("app.useLocal".into(), "app.Real.go".into())),
        "{edges:?}"
    );
    assert!(
        !edges.contains(&("app.useLocal".into(), "app.Other.go".into())),
        "{edges:?}"
    );
}
