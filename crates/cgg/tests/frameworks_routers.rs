//! Rails, Phoenix and the Ruby block DSLs: which callables a routes file, a
//! Gemfile or a harness block enters, and the look-alikes it does not.

use std::collections::BTreeSet;
use std::fs;
use std::process::Command;

use assert_cmd::prelude::*;
use tempfile::TempDir;

/// What a run over one tree says.
struct Seen {
    /// `<entry node name> -> <target>`, less `<framework-entry>::`.
    entries: Vec<String>,
    /// Qualified names the dead-code report lists.
    dead: BTreeSet<String>,
}

impl Seen {
    fn enters(&self, needle: &str) -> bool {
        self.entries.iter().any(|e| e.contains(needle))
    }

    /// The entries a route names. A controller's REST-named methods are
    /// entered by its base class as well, route or not.
    fn routed(&self) -> usize {
        self.entries.iter().filter(|e| e.contains("(\"")).count()
    }
}

fn run(files: &[(&str, &str)]) -> Seen {
    let d = TempDir::new().unwrap();
    let tree = d.path().join("tree");
    for (rel, body) in files {
        let p = tree.join(rel);
        fs::create_dir_all(p.parent().unwrap()).unwrap();
        fs::write(p, body).unwrap();
    }
    let json = |args: &[&str]| -> serde_json::Value {
        let out = Command::cargo_bin("cgg")
            .unwrap()
            .args(args)
            .arg(&tree)
            .assert()
            .success();
        serde_json::from_slice(&out.get_output().stdout).unwrap()
    };
    let g = json(&["-t", "json"]);
    let qn = |id: &serde_json::Value| {
        g["callables"][id.as_str().unwrap()]["qualified_name"]
            .as_str()
            .unwrap()
            .to_string()
    };
    let mut entries: Vec<String> = g["edges"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|e| e["via"]["kind"] == "framework_entry")
        .map(|e| {
            let from = qn(&e["src"]);
            let from = from.strip_prefix("<framework-entry>::").unwrap_or(&from);
            format!("{from} -> {}", qn(&e["dst"]))
        })
        .collect();
    entries.sort();
    let report = json(&[
        "--dead-code",
        "--no-graph",
        "--dead-code-format",
        "json",
        "--dead-code-confidence",
        "low",
    ]);
    let dead = report["findings"]
        .as_array()
        .unwrap()
        .iter()
        .map(|f| f["qualified_name"].as_str().unwrap().to_string())
        .collect();
    Seen { entries, dead }
}

const APP_CONTROLLER: &str =
    "class ApplicationController < ActionController::Base\nend\n";

fn controller(class: &str, actions: &[&str]) -> String {
    let body: String = actions
        .iter()
        .map(|a| format!("  def {a}\n  end\n"))
        .collect();
    format!(
        "class {class} < ApplicationController\n{body}  private\n  def edit\n  end\nend\n"
    )
}

fn rails(routes: &str, controllers: &[(&str, String)]) -> Seen {
    let routes = format!("Rails.application.routes.draw do\n{routes}end\n");
    let mut files = vec![
        ("Gemfile", "source 'https://rubygems.org'\ngem 'rails'\n"),
        ("config/routes.rb", routes.as_str()),
        ("app/controllers/application_controller.rb", APP_CONTROLLER),
    ];
    files.extend(controllers.iter().map(|(p, b)| (*p, b.as_str())));
    run(&files)
}

#[test]
fn rails_resources_enter_only_the_actions_a_controller_defines() {
    let s = rails(
        "  resources :photos\n",
        &[
            (
                "app/controllers/photos_controller.rb",
                controller("PhotosController", &["index", "show", "archive"]),
            ),
            (
                "app/controllers/albums_controller.rb",
                controller("AlbumsController", &["index"]),
            ),
        ],
    );
    assert!(
        s.enters("rails::get(\"/photos\") -> PhotosController::index"),
        "{:?}",
        s.entries
    );
    assert!(
        s.enters("rails::get(\"/photos/:id\") -> PhotosController::show"),
        "{:?}",
        s.entries
    );
    // `edit` is private and `archive` has no route.
    assert_eq!(s.routed(), 2, "{:?}", s.entries);
    assert!(s.dead.contains("PhotosController::archive"), "{:?}", s.dead);
}

#[test]
fn rails_only_except_nesting_member_and_collection() {
    let all = &[
        "index", "show", "create", "update", "destroy", "search", "publish",
    ];
    let s = rails(
        r#"  resources :posts, only: [:index, :show] do
    member { post :publish }
    collection do
      get :search
    end
    resources :comments, except: %i[update destroy]
  end
  resource :profile, only: :show
"#,
        &[
            (
                "app/controllers/posts_controller.rb",
                controller("PostsController", all),
            ),
            (
                "app/controllers/comments_controller.rb",
                controller("CommentsController", all),
            ),
            (
                "app/controllers/profiles_controller.rb",
                controller("ProfilesController", all),
            ),
        ],
    );
    let want = [
        "get(\"/posts\") -> PostsController::index",
        "get(\"/posts/:id\") -> PostsController::show",
        "post(\"/posts/:id/publish\") -> PostsController::publish",
        "get(\"/posts/search\") -> PostsController::search",
        "get(\"/posts/:post_id/comments\") -> CommentsController::index",
        "get(\"/posts/:post_id/comments/:id\") -> CommentsController::show",
        "post(\"/posts/:post_id/comments\") -> CommentsController::create",
        "get(\"/profile\") -> ProfilesController::show",
    ];
    for w in want {
        assert!(s.enters(w), "{w} {:?}", s.entries);
    }
    assert_eq!(s.routed(), want.len(), "{:?}", s.entries);
}

#[test]
fn rails_namespace_and_scope_pick_the_controller_of_their_module() {
    let s = rails(
        r#"  namespace :admin do
    resources :users, only: :index
  end
  scope module: "v2", path: "next" do
    resources :users, only: :index
  end
"#,
        &[
            (
                "app/controllers/users_controller.rb",
                controller("UsersController", &["index"]),
            ),
            (
                "app/controllers/admin/users_controller.rb",
                controller("Admin::UsersController", &["index"]),
            ),
            (
                "app/controllers/v2/users_controller.rb",
                controller("V2::UsersController", &["index"]),
            ),
        ],
    );
    assert!(
        s.enters("get(\"/admin/users\") -> Admin::UsersController::index"),
        "{:?}",
        s.entries
    );
    assert!(
        s.enters("get(\"/next/users\") -> V2::UsersController::index"),
        "{:?}",
        s.entries
    );
    assert_eq!(s.routed(), 2, "{:?}", s.entries);
}

#[test]
fn rails_reads_routes_only_from_a_routes_file() {
    let s = run(&[
        ("Gemfile", "gem 'rails'\n"),
        (
            "lib/registry.rb",
            "class Registry\n  def build\n    resources :photos\n  end\nend\n",
        ),
        (
            "app/controllers/photos_controller.rb",
            "class PhotosController < ApplicationController\n  def index\n  end\nend\n",
        ),
    ]);
    assert_eq!(s.routed(), 0, "{:?}", s.entries);
}

const ROUTER: &str = r#"defmodule ShopWeb.Router do
  use Phoenix.Router

  scope "/", ShopWeb do
    get "/", PageController, :index
    resources "/carts", CartController, only: [:index, :show]
    forward "/health", HealthPlug
  end
end
"#;

const HEALTH: &str = "defmodule ShopWeb.HealthPlug do\n  def init(o), do: o\n  def call(conn, _), do: conn\n  def helper(x), do: x\nend\n";

#[test]
fn phoenix_resources_and_shared_action_names_bind_by_module() {
    let actions = |m: &str| {
        format!(
            "defmodule ShopWeb.{m} do\n  use ShopWeb, :controller\n  def index(conn, _), do: conn\n  def show(conn, _), do: conn\n  def delete(conn, _), do: conn\nend\n"
        )
    };
    let (page, cart, stray) = (
        actions("PageController"),
        actions("CartController"),
        actions("StrayController"),
    );
    let s = run(&[
        ("lib/shop_web/router.ex", ROUTER),
        ("lib/shop_web/page_controller.ex", &page),
        ("lib/shop_web/cart_controller.ex", &cart),
        ("lib/shop_web/stray_controller.ex", &stray),
        ("lib/shop_web/health_plug.ex", HEALTH),
    ]);
    let want = [
        "get(\"/\") -> ShopWeb.PageController::index",
        "get(\"/carts\") -> ShopWeb.CartController::index",
        "get(\"/carts/:id\") -> ShopWeb.CartController::show",
        "forward(\"/health\") -> ShopWeb.HealthPlug::init",
        "forward(\"/health\") -> ShopWeb.HealthPlug::call",
    ];
    for w in want {
        assert!(s.enters(w), "{w} {:?}", s.entries);
    }
    assert_eq!(s.entries.len(), want.len(), "{:?}", s.entries);
    assert!(
        s.dead.contains("ShopWeb.StrayController::show"),
        "{:?}",
        s.dead
    );
    assert!(
        s.dead.contains("ShopWeb.CartController::delete"),
        "{:?}",
        s.dead
    );
}

#[test]
fn a_plug_router_forwards_to_a_module() {
    let router = "defmodule Edge.Router do\n  use Plug.Router\n  plug :match\n  plug :dispatch\n  forward \"/health\", to: ShopWeb.HealthPlug\nend\n";
    let s = run(&[("lib/router.ex", router), ("lib/health.ex", HEALTH)]);
    assert!(s.enters("-> ShopWeb.HealthPlug::call"), "{:?}", s.entries);
    assert!(s.enters("-> ShopWeb.HealthPlug::init"), "{:?}", s.entries);
    assert!(!s.enters("helper"), "{:?}", s.entries);
    // The same words outside a router are calls of something else.
    let s = run(&[
        (
            "lib/mail.ex",
            "defmodule Mail do\n  def go, do: forward(\"/health\", to: ShopWeb.HealthPlug)\nend\n",
        ),
        ("lib/health.ex", HEALTH),
    ]);
    assert!(s.entries.is_empty(), "{:?}", s.entries);
}

const ACTIONS: &str = r#"module Shop
  module Actions
    class Index < Hanami::Action
      def handle(req, res) = render
      def render; end
      def spare; end
    end
    class Action
      def handle(req, res); end
    end
    class Fake < Action
      def handle(req, res); end
    end
  end
end
"#;

#[test]
fn a_gemfile_is_evidence_of_a_framework_the_code_never_requires() {
    let job = "class PingJob\n  include Sidekiq::Job\n  def perform(id); end\n  def spare; end\nend\n";
    let with = run(&[
        ("Gemfile", "gem \"sidekiq\"\n"),
        ("app/jobs/ping_job.rb", job),
    ]);
    assert!(with.enters("PingJob::perform"), "{:?}", with.entries);
    assert!(!with.enters("PingJob::spare"), "{:?}", with.entries);
    // A commented gem is no gem.
    let without = run(&[
        ("Gemfile", "# gem \"grape\"\n"),
        (
            "api.rb",
            "class Api < Grapes::API\n  get(:x) { ping }\n  def ping; end\nend\n",
        ),
    ]);
    assert!(without.entries.is_empty(), "{:?}", without.entries);
}

#[test]
fn hanami_actions_enter_handle() {
    let s = run(&[("Gemfile", "gem \"hanami\"\n"), ("app/actions.rb", ACTIONS)]);
    assert_eq!(s.entries.len(), 1, "{:?}", s.entries);
    assert!(
        s.enters("-> Shop::Actions::Index::handle"),
        "{:?}",
        s.entries
    );
    assert!(
        s.dead.contains("Shop::Actions::Index::spare"),
        "{:?}",
        s.dead
    );
}

#[test]
fn rake_tasks_are_entries_only_in_rake_files() {
    let tasks = "namespace :db do\n  task :seed do\n    fill\n  end\nend\n\ndef fill; end\ndef drain; end\n";
    let s = run(&[("Rakefile", tasks)]);
    assert_eq!(s.entries.len(), 1, "{:?}", s.entries);
    assert!(
        s.enters("cli::rake::task(\"db:seed\") -> handler_at_2"),
        "{:?}",
        s.entries
    );
    assert!(!s.dead.contains("fill"), "{:?}", s.dead);
    assert!(s.dead.contains("drain"), "{:?}", s.dead);
    let s = run(&[("lib/queue.rb", tasks)]);
    assert!(s.entries.is_empty(), "{:?}", s.entries);
}

#[test]
fn rspec_blocks_are_test_entries_and_only_in_specs() {
    let spec = "RSpec.describe Cart do\n  let(:cart) { build_cart }\n  before { reset }\n  it \"adds\" do\n    add_line\n  end\nend\n\ndef build_cart; end\ndef reset; end\ndef add_line; end\ndef spare; end\n";
    let s = run(&[
        ("Gemfile", "group :test do\n  gem \"rspec\"\nend\n"),
        ("spec/cart_spec.rb", spec),
    ]);
    for h in ["handler_at_2", "handler_at_3", "handler_at_4"] {
        assert!(
            s.enters(&format!("test::rspec -> {h}")),
            "{h} {:?}",
            s.entries
        );
    }
    let lib = "class Form\n  def go\n    it(\"x\") { help }\n    before { help }\n  end\n  def help; end\nend\n";
    let s = run(&[("Gemfile", "gem \"rspec\"\n"), ("lib/form.rb", lib)]);
    assert!(s.entries.is_empty(), "{:?}", s.entries);
}

#[test]
fn roda_and_padrino_blocks_are_routes() {
    let roda = "class App < Roda\n  route do |r|\n    r.on \"cart\" do\n      r.get \"lines\" do\n        lines\n      end\n    end\n  end\n  def lines; end\nend\n";
    let s = run(&[("Gemfile", "gem \"roda\"\n"), ("app.rb", roda)]);
    assert!(
        s.enters("network::roda::get(\"/cart/lines\")"),
        "{:?}",
        s.entries
    );
    let s = run(&[
        ("Gemfile", "gem \"rack\"\n"),
        ("app.rb", &roda.replace("< Roda", "< Base")),
    ]);
    assert!(s.entries.is_empty(), "{:?}", s.entries);
    let padrino = "Shop::App.controllers :cart do\n  get :index do\n    lines\n  end\nend\n\ndef lines; end\n";
    let s = run(&[
        ("Gemfile", "gem \"padrino\"\n"),
        ("app/controllers/cart.rb", padrino),
    ]);
    assert!(
        s.enters("network::padrino::get(\"/cart\")"),
        "{:?}",
        s.entries
    );
    let s = run(&[("app/controllers/cart.rb", padrino)]);
    assert!(s.entries.is_empty(), "{:?}", s.entries);
}

/// A `let` value and an attribute of no known type share their names with
/// methods of the app; a spec calls neither.
#[test]
fn a_spec_draws_no_edge_to_methods_by_a_common_name() {
    let d = TempDir::new().unwrap();
    for (rel, body) in [
        (
            "feed.rb",
            "class Feed\n  def owner; end\n  def title; end\n  def publish!; end\n  def initialize; end\nend\nclass Post\n  def title; end\nend\n",
        ),
        (
            "spec/feed_spec.rb",
            "require \"rspec\"\nRSpec.describe Feed do\n  let(:owner) { 1 }\n  it \"x\" do\n    check(owner, thing.title)\n    thing.publish!\n    Feed.new\n  end\nend\n",
        ),
    ] {
        let p = d.path().join(rel);
        fs::create_dir_all(p.parent().unwrap()).unwrap();
        fs::write(p, body).unwrap();
    }
    let out = Command::cargo_bin("cgg")
        .unwrap()
        .args(["-t", "json"])
        .arg(d.path())
        .assert()
        .success();
    let g: serde_json::Value = serde_json::from_slice(&out.get_output().stdout).unwrap();
    let called: BTreeSet<&str> = g["edges"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|e| e["via"]["kind"] == "direct")
        .map(|e| {
            g["callables"][e["dst"].as_str().unwrap()]["qualified_name"]
                .as_str()
                .unwrap()
        })
        .collect();
    assert_eq!(called, BTreeSet::from(["Feed::initialize"]), "{g:#}");
}

/// A hash key in the first call of a `def` without parentheses is no typed
/// parameter of the method.
#[test]
fn a_ruby_hash_key_types_no_local() {
    let d = TempDir::new().unwrap();
    fs::write(
        d.path().join("k.rb"),
        "class Kw\n  def to_regex; end\nend\nclass M\n  def go\n    kk = other.new(kk: 1)\n    kk.to_regex\n  end\nend\n",
    )
    .unwrap();
    let out = Command::cargo_bin("cgg")
        .unwrap()
        .arg(d.path())
        .assert()
        .success();
    let text = String::from_utf8_lossy(&out.get_output().stdout).to_string();
    assert!(text.contains("-->"), "{text}");
}

/// An action `only:` leaves out is not served, unless another route or an
/// inheriting controller reaches it.
#[test]
fn rails_enters_no_action_a_resources_leaves_out() {
    let s = rails(
        "resources :posts, only: [:index]\nresources :notes, only: [:index]\npost '/notes/:id/drop', to: 'notes#destroy'\nresources :things, only: LIST\n",
        &[
            (
                "app/controllers/posts_controller.rb",
                controller("PostsController", &["index", "destroy"]),
            ),
            (
                "app/controllers/notes_controller.rb",
                controller("NotesController", &["index", "destroy"]),
            ),
            (
                "app/controllers/things_controller.rb",
                controller("ThingsController", &["destroy"]),
            ),
        ],
    );
    assert!(!s.enters("PostsController::destroy"), "{:#?}", s.entries);
    assert!(s.dead.contains("PostsController::destroy"), "{:#?}", s.dead);
    assert!(
        s.enters("post(\"/notes/:id/drop\") -> NotesController::destroy"),
        "{:#?}",
        s.entries
    );
    // A list cgg cannot read leaves out nothing.
    assert!(s.enters("ThingsController::destroy"), "{:#?}", s.entries);
}

/// Where nothing in the routes files is computed, a REST-named action no
/// route reaches is not served; a controller deriving a gem's keeps its
/// actions, as that gem draws their routes.
#[test]
fn rails_enters_no_unrouted_action_once_every_route_is_read() {
    let controllers = [
        (
            "app/controllers/posts_controller.rb",
            controller("PostsController", &["index", "show"]),
        ),
        (
            "app/controllers/news_controller.rb",
            controller("NewsController", &["index"]),
        ),
        (
            "app/controllers/errors_controller.rb",
            controller("ErrorsController", &["show"]),
        ),
        (
            "app/controllers/sessions_controller.rb",
            "class SessionsController < Devise::SessionsController\n  def create\n  end\nend\nclass MineController < SessionsController\n  def new\n  end\nend\n".to_string(),
        ),
        (
            "config/environments/production.rb",
            "Rails.application.configure do\n  config.exceptions_app = ->(e) { ErrorsController.action(:show).call(e) }\nend\n".to_string(),
        ),
        (
            "gems/x/app/controllers/other_controller.rb",
            controller("OtherController", &["index"]),
        ),
    ];
    let whole = "  devise_for :users\n  resources :posts, only: [:index]\n  resources :articles, controller: 'news'\n";
    let s = rails(whole, &controllers);
    assert!(!s.enters("PostsController::show"), "{:#?}", s.entries);
    assert!(s.dead.contains("PostsController::show"), "{:#?}", s.dead);
    for kept in [
        "NewsController::index",
        "ErrorsController::show",
        "OtherController::index",
    ] {
        assert!(s.enters(kept), "{kept}: {:#?}", s.entries);
    }
    // One computed route may reach anything.
    let part =
        "  resources :articles, only: [:index]\n  KINDS.each { |k| resources k }\n";
    let s = rails(part, &controllers);
    assert!(s.enters("NewsController::index"), "{:#?}", s.entries);
    let part = "  resources :articles, only: [:index]\n";
    let s = rails(part, &controllers);
    assert!(!s.enters("NewsController::index"), "{:#?}", s.entries);
}

/// Rails routes to public instance methods, whatever makes them private.
#[test]
fn rails_enters_no_private_action() {
    let s = rails(
        "  KINDS.each { |k| resources k }\n",
        &[(
            "app/controllers/posts_controller.rb",
            "class PostsController < ApplicationController\n  def index; end\n  def show; end\n  private :show\n  private def update; end\n  protected\n  def create; end\n  def self.new; end\nend\n"
                .to_string(),
        )],
    );
    assert!(s.enters("PostsController::index"), "{:#?}", s.entries);
    for hidden in ["show", "update", "create", "new"] {
        let name = format!("PostsController::{hidden}");
        assert!(!s.enters(&name), "{name}: {:#?}", s.entries);
    }
}

const HIDES_EDIT: &str =
    "  def index; end\n  def show; end\n  private\n  def edit; end\nend\n";

/// `only:` as a symbol or a list, `module:` and a file `draw` loads leave
/// out what they say, and no route serves a private method.
#[test]
fn rails_routes_serve_only_the_public_actions_they_select() {
    let run_with = |routes: &str, admin: &str| {
        let posts =
            format!("class PostsController < ApplicationController\n{HIDES_EDIT}");
        let users =
            format!("class Admin::UsersController < ApplicationController\n{HIDES_EDIT}");
        let routes = format!("Rails.application.routes.draw do\n{routes}\nend\n");
        let mut files = vec![
            ("Gemfile", "gem 'rails'\n"),
            ("config/routes.rb", routes.as_str()),
            ("app/controllers/application_controller.rb", APP_CONTROLLER),
            ("app/controllers/posts_controller.rb", posts.as_str()),
            ("app/controllers/admin/users_controller.rb", users.as_str()),
        ];
        if !admin.is_empty() {
            files.push(("config/routes/admin.rb", admin));
        }
        run(&files)
    };
    let selected = "resources :posts, only: :index\nresources :users, module: :admin, only: [:index]\n";
    let gem =
        format!("devise_for :users, controllers: {{ sessions: 'posts' }}\n{selected}");
    for s in [run_with(selected, ""), run_with("draw(:admin)", selected)] {
        assert_eq!(s.entries.len(), 2, "{:#?}", s.entries);
        assert!(s.enters("get(\"/posts\") -> PostsController::index"));
        assert!(s.enters("get(\"/users\") -> Admin::UsersController::index"));
    }
    let all = "resources :posts\nnamespace(:admin) { resources :users }\n";
    for (routes, file) in [
        (gem.as_str(), ""),
        (all, ""),
        ("draw(:admin)", all),
        ("instance_eval(File.read('x.rb'))", all),
        ("resources :posts\nresources :users, module: name", ""),
        ("get 'e', to: 'posts#edit'\nresources(*KINDS)", ""),
    ] {
        let s = run_with(routes, file);
        assert!(!s.enters("::edit"), "{routes}: {:#?}", s.entries);
        assert!(
            s.enters("PostsController::index"),
            "{routes}: {:#?}",
            s.entries
        );
    }
    // A routes file in a form cgg does not read routes no one knows what.
    let s = run(&[
        ("Gemfile", "gem 'rails'\n"),
        ("config/routes.rb", "Shop.boot_routes(self)\n"),
        ("app/controllers/application_controller.rb", APP_CONTROLLER),
        (
            "app/controllers/notes_controller.rb",
            "class NotesController < ApplicationController\n  def show; end\nend\n",
        ),
    ]);
    assert!(s.enters("NotesController::show"), "{:#?}", s.entries);
    // The file `draw` names is not in the tree: it may route anything.
    let s = run_with("resources :posts, only: :index\ndraw(:gone)", "");
    assert!(s.enters("UsersController::show"), "{:#?}", s.entries);
}

/// A controller deriving a gem's keeps the actions the gem may route, and
/// a class of an engine that defines nothing does not stand for the
/// application's.
#[test]
fn rails_keeps_the_actions_of_gem_controllers_and_namesakes() {
    let c = |class: &str, base: &str, body: &str| {
        format!("class {class} < {base}\n{body}end\n")
    };
    let s = rails(
        "  devise_for :users, module: :auth\n  namespace(:admin) { resource :registrations, only: [:show] }\n  \
         Avo::Engine.routes.draw do\n    get 'd', to: 'tools#d'\n  end\n  resources :notes, only: [:index]\n",
        &[
            (
                "app/controllers/auth/registrations_controller.rb",
                c(
                    "Auth::RegistrationsController",
                    "Devise::RegistrationsController",
                    "  def update; end\n  protected\n  def edit; end\n",
                ),
            ),
            (
                "app/controllers/admin/registrations_controller.rb",
                c(
                    "Admin::RegistrationsController",
                    "ApplicationController",
                    "  def show; end\n",
                ),
            ),
            (
                "app/controllers/notes_controller.rb",
                c(
                    "NotesController",
                    "ApplicationController",
                    "  def index; end\n",
                ),
            ),
            (
                "app/controllers/avo/notes_controller.rb",
                c("Avo::NotesController", "Avo::ResourcesController", ""),
            ),
        ],
    );
    for kept in [
        "Auth::RegistrationsController::update",
        "get(\"/admin/registrations\") -> Admin::RegistrationsController::show",
        "get(\"/notes\") -> NotesController::index",
    ] {
        assert!(s.enters(kept), "{kept}: {:#?}", s.entries);
    }
    assert!(!s.enters("::edit"), "{:#?}", s.entries);
}

/// `public :edit` in a subclass makes the inherited method an action, and
/// `private :index` there leaves it one of the class defining it.
#[test]
fn rails_keeps_an_action_a_subclass_makes_public() {
    let s = rails(
        "  resources :posts, only: [:edit]\n  resources :notes, only: [:index]\n",
        &[
            (
                "app/controllers/base_controller.rb",
                "class BaseController < ApplicationController\n  def index; end\n  private\n  def edit; end\nend\n".to_string(),
            ),
            (
                "app/controllers/posts_controller.rb",
                "class PostsController < BaseController\n  public :edit\n  private :index\nend\n".to_string(),
            ),
            (
                "app/controllers/notes_controller.rb",
                "class NotesController < BaseController\n  def show; end\nend\n".to_string(),
            ),
        ],
    );
    for kept in ["BaseController::edit", "BaseController::index"] {
        assert!(s.enters(kept), "{kept}: {:#?}", s.entries);
    }
}

/// Routes written in a module run in the class that mixes it in, and a
/// subclass's are its base's kind; a client's own `get` is neither.
#[test]
fn ruby_mixins_and_subclasses_carry_the_routers_evidence() {
    let s = run(&[
        ("Gemfile", "gem 'sinatra'\ngem 'grape'\n"),
        (
            "lib/app.rb",
            "require 'sinatra/base'\nclass App < Sinatra::Base\nend\n",
        ),
        (
            "lib/admin.rb",
            "class Admin < App\n  include Pages\n  get '/admin' do\n    1\n  end\nend\n",
        ),
        (
            "lib/pages.rb",
            "module Pages\n  def self.included(base)\n    base.class_eval do\n      get '/page' do\n        2\n      end\n    end\n  end\nend\n",
        ),
        (
            "lib/api.rb",
            "class Api < Grape::API\n  extend Docs\n  resource :users do\n    get do\n      3\n    end\n  end\nend\n",
        ),
        (
            "lib/docs.rb",
            "module Docs\n  def setup(path)\n    get '/doc' do\n      4\n    end\n  end\nend\n",
        ),
        (
            "lib/client.rb",
            "class Client\n  def fetch\n    get '/remote' do |r|\n      r\n    end\n  end\nend\n",
        ),
    ]);
    for e in [
        "sinatra::get(\"/admin\") -> Admin::handler_at_3",
        "sinatra::get(\"/page\") -> Pages::handler_at_4",
        "grape::get(\"/users\") -> Api::handler_at_4",
        "grape::get(\"/doc\") -> Docs::handler_at_3",
    ] {
        assert!(s.enters(e), "{e}: {:#?}", s.entries);
    }
    assert!(!s.enters("Client::handler_at_3"), "{:#?}", s.entries);
}

/// `UserMailer.with(…).welcome` calls the mailer's action, and a class
/// macro's `if:` or `layout` names a method.
#[test]
fn rails_mailers_and_macro_options_name_methods() {
    let s = rails(
        "  resources :posts, only: [:index]\n",
        &[
            (
                "app/controllers/posts_controller.rb",
                "class PostsController < ApplicationController\n  layout :pick\n  def index\n    UserMailer.with(a: 1).welcome.deliver_later\n  end\n  private\n  def pick; end\nend\n"
                    .to_string(),
            ),
            (
                "app/mailers/user_mailer.rb",
                "class UserMailer < ActionMailer::Base\n  def welcome; end\n  def unsent; end\nend\n"
                    .to_string(),
            ),
            (
                "app/models/post.rb",
                "class Post < ApplicationRecord\n  validates :a, presence: true, if: :b?\n  after_commit :ping, on: :create\n  def b?; end\n  def ping; end\n  def unused; end\nend\n"
                    .to_string(),
            ),
        ],
    );
    for live in [
        "UserMailer::welcome",
        "PostsController::pick",
        "Post::b?",
        "Post::ping",
    ] {
        assert!(!s.dead.contains(live), "{live}: {:#?}", s.dead);
    }
    for dead in ["UserMailer::unsent", "Post::unused"] {
        assert!(s.dead.contains(dead), "{dead}: {:#?}", s.dead);
    }
}

#[test]
fn a_phoenix_forward_carries_its_scope() {
    let s = run(&[
        (
            "mix.exs",
            "defmodule S.MixProject do\n  use Mix.Project\n  def project, do: [deps: [{:phoenix, \"~> 1.7\"}]]\nend\n",
        ),
        (
            "lib/router.ex",
            "defmodule W.Router do\n  use Phoenix.Router\n  scope \"/api\", W do\n    forward \"/f\", FPlug\n  end\nend\n",
        ),
        (
            "lib/f.ex",
            "defmodule W.FPlug do\n  def init(o), do: o\n  def call(c, _), do: c\nend\n",
        ),
    ]);
    assert!(
        s.enters("forward(\"/api/f\") -> W.FPlug::call"),
        "{:#?}",
        s.entries
    );
    assert!(!s.dead.contains("S.MixProject::project"), "{:#?}", s.dead);
}
