//! Per-file framework gating in the languages that had none: a rule's
//! bare registrars and base types count only in a file carrying its
//! evidence (Ruby, PHP, Dart, Elixir, Perl, Erlang, Haskell, C#), and where two
//! rules of one kind claim one site the rule whose evidence the file
//! carries wins (every language, C# included). Each test pins both sides:
//! the real entry stays, the borrowed one goes.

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

/// The qualified names `--dead-code` roots through a framework rule (a
/// rule that marks roots without minting entry nodes).
fn rule_roots(dir: &Path) -> BTreeSet<String> {
    let out = Command::cargo_bin("cgg")
        .unwrap()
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
    doc["roots"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|r| r["rule"] == "framework:rule")
        .map(|r| r["qualified_name"].as_str().unwrap_or_default().to_string())
        .collect()
}

/// Whether some entry of framework `fw` (`::sinatra::`) enters a target
/// whose name ends with `target`.
fn enters(v: &BTreeSet<String>, fw: &str, target: &str) -> bool {
    v.iter()
        .any(|e| e.contains(&format!("::{fw}")) && e.ends_with(target))
}

#[test]
fn ruby_sinatra_routes_need_a_file_requiring_sinatra() {
    let d = TempDir::new().unwrap();
    write(
        d.path(),
        "app.rb",
        "require 'sinatra'\n\nget '/hello' do\n  greet\nend\n\ndef greet\n  'hi'\nend\n",
    );
    // A Rake-like DSL in another file of the same tree: `get` here is
    // not Sinatra's.
    write(
        d.path(),
        "lib/fetcher.rb",
        "class Fetcher\n  def run\n    get '/remote' do\n      parse\n    end\n  end\n\n  \
         def parse\n  end\nend\n",
    );
    let v = entries(d.path());
    assert!(
        v.iter().any(|e| e.contains("::sinatra::get(\"/hello\")")),
        "{v:#?}"
    );
    assert!(
        !v.iter().any(|e| e.contains("::sinatra::get(\"/remote\")")),
        "{v:#?}"
    );
}

#[test]
fn ruby_rails_routes_drawn_from_config_routes_files_stay() {
    let d = TempDir::new().unwrap();
    write(
        d.path(),
        "config/application.rb",
        "require 'rails/all'\nmodule Demo\n  class Application < Rails::Application\n  end\nend\n",
    );
    write(
        d.path(),
        "config/routes.rb",
        "Rails.application.routes.draw do\n  draw(:admin)\nend\n",
    );
    write(
        d.path(),
        "config/routes/admin.rb",
        "namespace :admin do\n  get 'stats', to: 'stats#show'\nend\n",
    );
    write(
        d.path(),
        "app/controllers/admin/stats_controller.rb",
        "module Admin\n  class StatsController < ApplicationController\n    def show\n    end\n\n    \
         def export\n    end\n  end\nend\n",
    );
    write(
        d.path(),
        "app/controllers/application_controller.rb",
        "class ApplicationController < ActionController::Base\nend\n",
    );
    let v = entries(d.path());
    assert!(enters(&v, "rails", "StatsController::show"), "{v:#?}");
}

#[test]
fn php_laravel_command_base_is_not_a_symfony_console_command() {
    let d = TempDir::new().unwrap();
    write(
        d.path(),
        "routes/web.php",
        "<?php\nuse Illuminate\\Support\\Facades\\Route;\nRoute::get('/', fn () => 'x');\n",
    );
    write(
        d.path(),
        "app/Console/Commands/Prune.php",
        "<?php\nnamespace App\\Console\\Commands;\n\nuse Illuminate\\Console\\Command;\n\n\
         class Prune extends Command\n{\n    public function handle()\n    {\n    }\n}\n",
    );
    write(
        d.path(),
        "src/Command/Remind.php",
        "<?php\nnamespace Acme\\Command;\n\nuse Symfony\\Component\\Console\\Command\\Command;\n\n\
         class Remind extends Command\n{\n    public function handle()\n    {\n    }\n\n    \
         protected function execute($input, $output): int\n    {\n        return 0;\n    }\n}\n",
    );
    let v = entries(d.path());
    assert!(enters(&v, "laravel", "Prune::handle"), "{v:#?}");
    assert!(!enters(&v, "laravel", "Remind::handle"), "{v:#?}");
    assert!(enters(&v, "symfony-console", "Remind::execute"), "{v:#?}");
}

#[test]
fn php_same_namespace_base_is_judged_where_it_is_declared() {
    let d = TempDir::new().unwrap();
    write(
        d.path(),
        "app/Http/Controllers/Controller.php",
        "<?php\nnamespace App\\Http\\Controllers;\n\n\
         use Illuminate\\Routing\\Controller as BaseController;\n\n\
         abstract class Controller extends BaseController\n{\n}\n",
    );
    // No `use`: `Controller` is the file's own namespace's.
    write(
        d.path(),
        "app/Http/Controllers/UserController.php",
        "<?php\nnamespace App\\Http\\Controllers;\n\n\
         class UserController extends Controller\n{\n    public function index()\n    {\n    }\n}\n",
    );
    let v = entries(d.path());
    assert!(enters(&v, "laravel", "UserController::index"), "{v:#?}");
}

#[test]
fn elixir_router_through_an_app_module_use_stays_and_plug_router_wins_its_own_module() {
    let d = TempDir::new().unwrap();
    write(
        d.path(),
        "lib/demo_web.ex",
        "defmodule DemoWeb do\n  def router do\n    quote do\n      use Phoenix.Router\n    \
         end\n  end\n\n  defmacro __using__(which) when is_atom(which) do\n    \
         apply(__MODULE__, which, [])\n  end\nend\n",
    );
    write(
        d.path(),
        "lib/demo_web/router.ex",
        "defmodule DemoWeb.Router do\n  use DemoWeb, :router\n\n  \
         get \"/pages\", DemoWeb.PageController, :index\nend\n",
    );
    write(
        d.path(),
        "lib/demo_web/page_controller.ex",
        "defmodule DemoWeb.PageController do\n  def index(conn, _params), do: conn\nend\n",
    );
    // A bare Plug.Router that also `use`s an in-tree module whose file
    // carries Phoenix's evidence: the route is Plug.Router's alone.
    write(
        d.path(),
        "lib/health.ex",
        "defmodule Health do\n  use Plug.Router\n  use DemoWeb, :router\n\n  \
         get \"/health\" do\n    send_resp(conn, 200, \"ok\")\n  end\nend\n",
    );
    let v = entries(d.path());
    assert!(enters(&v, "phoenix", "PageController::index"), "{v:#?}");
    assert!(
        v.iter()
            .any(|e| e.contains("::plug-router::get(\"/health\")")),
        "{v:#?}"
    );
    assert!(
        !v.iter().any(|e| e.contains("::phoenix::get(\"/health\")")),
        "{v:#?}"
    );
}

#[test]
fn perl_dancer_routes_need_a_file_using_dancer() {
    let d = TempDir::new().unwrap();
    write(
        d.path(),
        "lib/App.pm",
        "package App;\nuse Dancer2;\n\nget '/' => sub {\n    return home();\n};\n\n\
         sub home { 'hi' }\n\n1;\n",
    );
    write(
        d.path(),
        "lib/Client.pm",
        "package Client;\nuse strict;\n\nsub fetch {\n    get '/remote' => sub {\n        \
         return 1;\n    };\n}\n\n1;\n",
    );
    let v = entries(d.path());
    assert!(
        v.iter().any(|e| e.contains("::dancer2::get(\"/\")")),
        "{v:#?}"
    );
    assert!(
        !v.iter().any(|e| e.contains("::dancer2::get(\"/remote\")")),
        "{v:#?}"
    );
}

#[test]
fn dart_args_command_base_needs_the_args_import() {
    let d = TempDir::new().unwrap();
    write(
        d.path(),
        "tool/cli.dart",
        "import 'package:args/command_runner.dart';\n\n\
         class Build extends Command {\n  final name = 'build';\n  final description = 'b';\n  \
         void run() {}\n}\n\nvoid main() {}\n",
    );
    // The app's own `Command` (an undo stack's), in a file that imports
    // nothing from package:args.
    write(
        d.path(),
        "lib/undo.dart",
        "abstract class Command {\n  void run();\n}\n\nclass Rename extends Command {\n  \
         void run() {}\n}\n",
    );
    let v = entries(d.path());
    assert!(enters(&v, "dart-args", "Build::run"), "{v:#?}");
    assert!(!enters(&v, "dart-args", "Rename::run"), "{v:#?}");
}

/// Scala stays tree-scoped: a table class reaches Slick through an
/// in-tree self-type's value (`import profile.api._`), which no import of
/// its own file names.
#[test]
fn scala_slick_tables_through_a_self_type_profile_stay_roots() {
    let d = TempDir::new().unwrap();
    write(
        d.path(),
        "src/main/scala/db/Profile.scala",
        "package db\n\nimport slick.jdbc.JdbcProfile\n\n\
         trait Profile {\n  val profile: JdbcProfile\n}\n",
    );
    write(
        d.path(),
        "src/main/scala/db/AccountComponent.scala",
        "package db\n\ntrait AccountComponent { self: Profile =>\n  import profile.api._\n\n  \
         class Accounts(tag: Tag) extends Table[(Int, String)](tag, \"accounts\") {\n    \
         def id = column[Int](\"id\")\n    def * = (id, id)\n  }\n}\n",
    );
    // Slick marks roots and mints no node.
    let r = rule_roots(d.path());
    assert!(r.iter().any(|q| q.ends_with("Accounts::id")), "{r:#?}");
}

#[test]
fn haskell_property_belongs_to_the_harness_the_file_imports() {
    let d = TempDir::new().unwrap();
    write(
        d.path(),
        "test/HedgehogSpec.hs",
        "module Main where\n\nimport Hedgehog\n\nprop_reverse :: Property\n\
         prop_reverse = property $ success\n\nmain :: IO ()\nmain = pure ()\n",
    );
    write(
        d.path(),
        "test/QuickSpec.hs",
        "module QuickSpec where\n\nimport Test.QuickCheck\n\nprop_id :: Int -> Bool\n\
         prop_id x = x == x\n",
    );
    let v = entries(d.path());
    assert!(enters(&v, "hedgehog", "prop_reverse"), "{v:#?}");
    assert!(!enters(&v, "quickcheck", "prop_reverse"), "{v:#?}");
    assert!(enters(&v, "quickcheck", "prop_id"), "{v:#?}");
}

#[test]
fn csharp_theory_is_the_harness_the_file_uses() {
    let d = TempDir::new().unwrap();
    write(
        d.path(),
        "tests/XTests.cs",
        "using Xunit;\n\nnamespace Demo.Tests\n{\n    public class XTests\n    {\n        \
         [Theory]\n        public void Adds(int a) { }\n    }\n}\n",
    );
    write(
        d.path(),
        "tests/NTests.cs",
        "using NUnit.Framework;\n\nnamespace Demo.Tests\n{\n    public class NTests\n    {\n        \
         [Test]\n        public void Works() { }\n    }\n}\n",
    );
    let v = entries(d.path());
    assert!(enters(&v, "xunit", "XTests.Adds"), "{v:#?}");
    assert!(!enters(&v, "nunit-runner", "XTests.Adds"), "{v:#?}");
    assert!(enters(&v, "nunit-runner", "NTests.Works"), "{v:#?}");
}

#[test]
fn dart_part_files_share_their_library_imports() {
    let d = TempDir::new().unwrap();
    write(
        d.path(),
        "lib/state/session.dart",
        "import 'package:equatable/equatable.dart';\n\npart 'session_event.dart';\n",
    );
    write(
        d.path(),
        "lib/state/session_event.dart",
        "part of 'session.dart';\n\nclass SessionEvent extends Equatable {\n  \
         List<Object?> get props => [];\n}\n",
    );
    // Not a part, and no import of package:equatable.
    write(
        d.path(),
        "lib/other/plain.dart",
        "abstract class Equatable {\n  List<Object?> get props;\n}\n\n\
         class Plain extends Equatable {\n  List<Object?> get props => [];\n}\n",
    );
    let r = rule_roots(d.path());
    assert!(
        r.iter().any(|q| q.ends_with("SessionEvent::props")),
        "{r:#?}"
    );
    assert!(!r.iter().any(|q| q.ends_with("Plain::props")), "{r:#?}");
}

#[test]
fn ruby_rails_autoloaded_models_keep_callbacks_and_migrations_outside_db_migrate() {
    let d = TempDir::new().unwrap();
    write(
        d.path(),
        "config/application.rb",
        "require 'rails/all'\nmodule Demo\n  class Application < Rails::Application\n  end\nend\n",
    );
    write(
        d.path(),
        "app/models/account.rb",
        "class Account < ApplicationRecord\n  before_save :normalize\n\n  \
         def normalize\n  end\nend\n",
    );
    write(
        d.path(),
        "db/post_migrate/20260101000000_add_index.rb",
        "class AddIndex < ActiveRecord::Migration[8.0]\n  def change\n  end\nend\n",
    );
    let r = rule_roots(d.path());
    assert!(r.contains("Account::normalize"), "{r:#?}");
    assert!(r.contains("AddIndex::change"), "{r:#?}");
}

#[test]
fn php_serializer_normalizers_are_symfonys_not_api_platforms() {
    let d = TempDir::new().unwrap();
    write(
        d.path(),
        "src/State/BookProvider.php",
        "<?php\nnamespace App\\State;\n\nuse ApiPlatform\\State\\ProviderInterface;\n\n\
         class BookProvider implements ProviderInterface\n{\n    \
         public function provide($op, array $vars = [], array $ctx = []): object|array|null\n    \
         {\n        return null;\n    }\n}\n",
    );
    write(
        d.path(),
        "src/Serializer/MoneyNormalizer.php",
        "<?php\nnamespace App\\Serializer;\n\n\
         use Symfony\\Component\\Serializer\\Normalizer\\NormalizerInterface;\n\n\
         class MoneyNormalizer implements NormalizerInterface\n{\n    \
         public function normalize($data, ?string $format = null, array $ctx = []): array\n    \
         {\n        return [];\n    }\n}\n",
    );
    // Symfony's row marks roots; API Platform's mints entry nodes.
    let r = rule_roots(d.path());
    assert!(r.contains("MoneyNormalizer::normalize"), "{r:#?}");
    let v = entries(d.path());
    assert!(
        enters(&v, "api-platform", "BookProvider::provide"),
        "{v:#?}"
    );
    assert!(
        !enters(&v, "api-platform", "MoneyNormalizer::normalize"),
        "{v:#?}"
    );
}

/// C#: a base type counts through the file's `using`s, its project's
/// `global using`s and what the SDK or a package of the project opens.
#[test]
fn a_csharp_base_type_needs_its_files_evidence() {
    let dir = TempDir::new().unwrap();
    let d = dir.path();
    let hub = |ns: &str, c: &str, m: &str| {
        format!(
            "namespace {ns};\npublic class {c} : Hub {{ public void {m}(int n) {{ }} }}\n"
        )
    };
    let using = "using Microsoft.AspNetCore.SignalR;\n";
    write(
        d,
        "a/Chat.cs",
        &format!("{using}{}", hub("App", "Chat", "Send")),
    );
    write(d, "b/b.csproj", "<Project/>");
    write(d, "b/G.cs", &format!("global {using}"));
    write(d, "b/Room.cs", &hub("Desk", "Room", "Join"));
    write(d, "c/c.csproj", "<Project/>");
    write(
        d,
        "c/Wheel.cs",
        &format!("using Wheels.Parts;\n{}", hub("Car", "Front", "Spin")),
    );
    let got = entries(d);
    let want: BTreeSet<String> = ["Chat.Send", "Room.Join"]
        .iter()
        .map(|m| format!("<framework-entry>::network::signalr::{m} -> {m}"))
        .collect();
    assert_eq!(got, want);
}

#[test]
fn a_packages_own_usings_are_csharp_evidence() {
    let grain = "namespace G;\npublic interface IHello : IGrainWithIntegerKey { Task Hi(); }\n\
                 public class Hello : Grain, IHello { public Task Hi() => Task.CompletedTask; }\n";
    let project = |implicit: &str| {
        format!(
            "<Project Sdk=\"Microsoft.NET.Sdk\"><PropertyGroup>\
             <ImplicitUsings>{implicit}</ImplicitUsings></PropertyGroup><ItemGroup>\
             <PackageReference Include=\"Microsoft.Orleans.Server\" /></ItemGroup></Project>"
        )
    };
    for (implicit, entered) in [("enable", true), ("disable", false)] {
        let dir = TempDir::new().unwrap();
        let d = dir.path();
        write(d, "host/P.cs", "using Orleans;\nclass P { }\n");
        write(d, "host/host.csproj", "<Project/>");
        write(d, "g/g.csproj", &project(implicit));
        write(d, "g/Hello.cs", grain);
        let got = entries(d);
        assert_eq!(
            got.iter().any(|e| e.ends_with(" -> Hello.Hi")),
            entered,
            "{implicit}: {got:?}"
        );
    }
}

/// ABP: a service's accessors are no endpoints, and what a class
/// overrides of an ABP base is called by ABP; its own helpers are not.
#[test]
fn abp_accessors_and_overridden_hooks_are_live_without_an_entry() {
    let dir = TempDir::new().unwrap();
    let d = dir.path();
    write(
        d,
        "S.cs",
        "using Volo.Abp.Application.Services;\nnamespace App;\n\
         public abstract class Middle : CrudAppService<Book> {\n\
         \x20   protected virtual Task Inner() { return null; }\n}\n\
         public class BookAppService : Middle {\n\
         \x20   protected IRepo Repo { get; }\n\
         \x20   public string Name { get; set; }\n\
         \x20   public Task Go() { return null; }\n\
         \x20   protected override Task Filter(int n) { return Mine(); }\n\
         \x20   protected override Task Inner() { return null; }\n\
         \x20   protected Task Mine() { return null; }\n\
         \x20   protected Task Unused() { return null; }\n}\n",
    );
    write(
        d,
        "Db.cs",
        "using Volo.Abp.EntityFrameworkCore;\nnamespace App;\n\
         public class Db : AbpDbContext<Db> {\n\
         \x20   protected override void OnModelCreating(ModelBuilder b) { }\n\
         \x20   protected void Other() { }\n}\n",
    );
    let entered: Vec<String> = entries(d).into_iter().collect();
    assert_eq!(
        entered,
        [
            "<framework-entry>::network::abp-appservice::BookAppService.Go -> BookAppService.Go"
        ]
    );
    let roots = rule_roots(d);
    for live in [
        "BookAppService.get",
        "BookAppService.set",
        "BookAppService.Filter",
    ] {
        assert!(roots.contains(live), "{live}: {roots:?}");
    }
    assert!(roots.contains("Db.OnModelCreating"), "{roots:?}");
    for not in [
        "BookAppService.Inner",
        "BookAppService.Mine",
        "BookAppService.Unused",
        "Db.Other",
    ] {
        assert!(!roots.contains(not), "{not}: {roots:?}");
    }
}

/// A shared source file under no project has the `using`s of the projects
/// that compile it.
#[test]
fn a_linked_file_has_its_projects_usings() {
    let dir = TempDir::new().unwrap();
    let d = dir.path();
    write(
        d,
        "app/app.csproj",
        "<Project Sdk=\"Microsoft.NET.Sdk.Web\"><PropertyGroup>\
         <ImplicitUsings>enable</ImplicitUsings></PropertyGroup><ItemGroup>\
         <Compile Include=\"..\\shared\\Work.cs\" Link=\"Work.cs\" /></ItemGroup></Project>",
    );
    write(d, "app/P.cs", "class P { }\n");
    let worker = |c: &str| {
        format!(
            "namespace S;\npublic class {c} : BackgroundService {{\n\
             \x20 public override Task StartAsync(CancellationToken t) {{ return null; }}\n}}\n"
        )
    };
    write(d, "shared/Work.cs", &worker("Work"));
    write(d, "shared/Loose.cs", &worker("Loose"));
    let roots = rule_roots(d);
    assert!(roots.contains("Work.StartAsync"), "{roots:?}");
    assert!(!roots.contains("Loose.StartAsync"), "{roots:?}");
}
