//! Registrations that are not the framework's must mint no entry, and the
//! real ones beside them must stay (the 0.19.2 round).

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

/// `family entry-qn -> target-qn` for every framework entry edge.
fn entries(dir: &Path) -> Vec<String> {
    let out = dir.join("g.json");
    Command::cargo_bin("cgg")
        .unwrap()
        .args(["-t", "json", "-o"])
        .arg(&out)
        .arg(dir)
        .assert()
        .success();
    let g: serde_json::Value =
        serde_json::from_str(&fs::read_to_string(&out).unwrap()).unwrap();
    let qn = |id: &serde_json::Value| -> String {
        g["callables"][id.as_str().unwrap()]["qualified_name"]
            .as_str()
            .unwrap_or_default()
            .to_string()
    };
    let mut v: Vec<String> = g["edges"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|e| e["via"]["kind"] == "framework_entry")
        .map(|e| {
            format!(
                "{} {} -> {}",
                e["via"]["family"].as_str().unwrap_or_default(),
                qn(&e["src"]),
                qn(&e["dst"])
            )
        })
        .filter(|s| !s.contains("::test::"))
        .collect();
    v.sort();
    v
}

fn has(v: &[String], needle: &str) -> bool {
    v.iter().any(|e| e.contains(needle))
}

#[test]
fn go_package_registrars_count_only_through_their_import() {
    let d = TempDir::new().unwrap();
    write(d.path(), "go.mod", "module demo\ngo 1.21\n");
    write(
        d.path(),
        "main.go",
        "package main\n\nimport (\n\t\"context\"\n\t\"github.com/aws/aws-lambda-go/lambda\"\n)\n\n\
         type Server struct{}\n\nfunc (s *Server) Start(f func()) {}\n\n\
         func work() {}\n\n\
         func HandleRequest(ctx context.Context, e string) (string, error) { return e, nil }\n\n\
         func main() {\n\tsrv := &Server{}\n\tsrv.Start(work)\n\tlambda.Start(HandleRequest)\n}\n",
    );
    let v = entries(d.path());
    assert!(has(&v, "-> main.HandleRequest"), "{v:#?}");
    assert!(!has(&v, "-> main.work"), "{v:#?}");
}

#[test]
fn a_dash_apps_flask_server_routes_are_entries() {
    let d = TempDir::new().unwrap();
    write(
        d.path(),
        "app.py",
        "import dash\n\napp = dash.Dash(__name__)\n\n\
         @app.server.route(\"/health\")\ndef health():\n    return \"ok\"\n\n\
         @app.server.errorhandler(Exception)\ndef oops(e):\n    return \"x\"\n",
    );
    let v = entries(d.path());
    assert!(has(&v, "-> app.health"), "{v:#?}");
    assert!(has(&v, "-> app.oops"), "{v:#?}");
}

#[test]
fn a_symfony_handler_is_one_entry_and_a_console_command_a_cli_one() {
    let d = TempDir::new().unwrap();
    write(
        d.path(),
        "src/Handler.php",
        "<?php\nnamespace App;\n\nuse Symfony\\Component\\Messenger\\Attribute\\AsMessageHandler;\nuse Symfony\\Component\\HttpFoundation\\Response;\n\n\
         #[AsMessageHandler]\nclass Handler {\n    public function __invoke(Msg $m): void {}\n}\n",
    );
    write(
        d.path(),
        "src/Cmd.php",
        "<?php\nnamespace App;\n\nuse Symfony\\Component\\Console\\Command\\Command;\nuse Symfony\\Component\\Console\\Attribute\\AsCommand;\n\n\
         #[AsCommand(name: 'app:x')]\nclass Cmd extends Command {\n    protected function execute($in, $out): int { return 0; }\n}\n",
    );
    let v = entries(d.path());
    let handler: Vec<&String> = v
        .iter()
        .filter(|e| e.contains("Handler::__invoke"))
        .collect();
    assert_eq!(handler.len(), 1, "{v:#?}");
    assert!(handler[0].contains("symfony-messenger"), "{v:#?}");
    assert!(has(&v, "symfony-console"), "{v:#?}");
    assert!(has(&v, "-> Cmd::execute"), "{v:#?}");
    assert!(!v.iter().any(|e| e.contains("::symfony::")), "{v:#?}");
}

#[test]
fn a_worker_runtime_enters_only_the_default_export_and_durable_objects() {
    let d = TempDir::new().unwrap();
    write(
        d.path(),
        "worker.ts",
        "import { DurableObject } from \"cloudflare:workers\";\n\
         export class Room extends DurableObject {\n  async fetch(req: Request) { return new Response(\"x\"); }\n}\n\
         class User {\n  tail(n: number) { return n; }\n}\n\
         const util = { fetch(u: string) { return u; } };\n\
         const worker = {\n  async fetch(req: Request) { return new Response(\"y\"); },\n  async scheduled(e: any) {},\n};\n\
         export default worker;\n",
    );
    write(
        d.path(),
        "api.ts",
        "export class Api { fetch(u: string) { return u; } queue() {} }\n",
    );
    let v = entries(d.path());
    let cf: Vec<&String> = v
        .iter()
        .filter(|e| e.contains("::cloudflare-workers::"))
        .collect();
    assert!(cf.iter().any(|e| e.ends_with("-> Room.fetch")), "{v:#?}");
    assert!(
        cf.iter().any(|e| e.ends_with("-> worker.scheduled")),
        "{v:#?}"
    );
    assert_eq!(
        cf.iter().filter(|e| e.ends_with("-> worker.fetch")).count(),
        1,
        "{v:#?}"
    );
    assert!(!has(&v, "-> User.tail"), "{v:#?}");
    assert!(!has(&v, "-> Api.fetch"), "{v:#?}");
    assert!(!has(&v, "-> Api.queue"), "{v:#?}");
}

#[test]
fn a_default_exported_handler_is_no_lambda() {
    let d = TempDir::new().unwrap();
    write(
        d.path(),
        "lambda.js",
        "const { S3 } = require(\"aws-lambda\");\nexports.handler = async (event) => event;\n",
    );
    write(
        d.path(),
        "pages/api/hello.js",
        "function handler(req, res) { res.status(200).json({}); }\nexport default handler;\n",
    );
    let v = entries(d.path());
    // The named export only: the API route's default export is no Lambda.
    let lambda = v
        .iter()
        .filter(|e| e.contains("aws-lambda::handler -> handler"));
    assert_eq!(lambda.count(), 1, "{v:#?}");
}

/// `(from qn, to qn, via kind)` for every edge.
fn edges(dir: &Path) -> Vec<(String, String, String)> {
    let out = dir.join("e.json");
    Command::cargo_bin("cgg")
        .unwrap()
        .args(["-t", "json", "-o"])
        .arg(&out)
        .arg(dir)
        .assert()
        .success();
    let g: serde_json::Value =
        serde_json::from_str(&fs::read_to_string(&out).unwrap()).unwrap();
    let qn = |id: &serde_json::Value| -> String {
        g["callables"][id.as_str().unwrap()]["qualified_name"]
            .as_str()
            .unwrap_or_default()
            .to_string()
    };
    g["edges"]
        .as_array()
        .unwrap()
        .iter()
        .map(|e| {
            (
                qn(&e["src"]),
                qn(&e["dst"]),
                e["via"]["kind"].as_str().unwrap_or_default().to_string(),
            )
        })
        .collect()
}

#[test]
fn a_cypress_command_call_reaches_its_registration_not_a_same_named_method() {
    let d = TempDir::new().unwrap();
    write(
        d.path(),
        "cypress/support/commands.js",
        "Cypress.Commands.add('login', (email) => {\n  cy.visit('/login');\n});\n\
         function seed() { return 1; }\nCypress.Commands.add('seed', seed);\n\
         Cypress.Commands.overwrite('visit', (orig, url) => orig(url));\n",
    );
    write(
        d.path(),
        "cypress/support/component.js",
        "import { mount } from 'cypress/react';\nCypress.Commands.add('mount', mount);\n",
    );
    write(
        d.path(),
        "src/chainable.ts",
        "export class Chainable {\n  mount(c: unknown) { return c; }\n}\n",
    );
    write(
        d.path(),
        "src/pages/LoginPage.js",
        "export class LoginPage {\n  login(email) { return email; }\n  seed() { return 2; }\n}\n",
    );
    write(
        d.path(),
        "cypress/e2e/login.cy.js",
        "describe('login', () => {\n  it('works', () => {\n    cy.login('a@b');\n    cy.seed();\n    cy.visit('/');\n    cy.mount(1);\n  });\n});\n",
    );
    let e = edges(d.path());
    // A handler imported from a package is the library's: no method of
    // that name stands in for it.
    assert!(
        !e.iter().any(|(_, t, _)| t == "LoginPage.login"
            || t == "LoginPage.seed"
            || t == "Chainable.mount"),
        "{e:#?}"
    );
    let reached = |to: &str| {
        e.iter()
            .any(|(_, t, v)| t.starts_with(to) && v == "dispatch")
    };
    assert!(reached("handler_at_1"), "{e:#?}");
    assert!(reached("seed"), "{e:#?}");
    assert!(reached("handler_at_6"), "{e:#?}");
}

#[test]
fn codeigniter_enters_public_actions_and_its_own_lifecycle_apart() {
    let d = TempDir::new().unwrap();
    write(
        d.path(),
        "app/Controllers/Home.php",
        "<?php\nnamespace App\\Controllers;\nuse CodeIgniter\\Controller;\n\
         class Home extends BaseController {\n    public function index() { return $this->helper(); }\n\
         private function helper() { return 1; }\n    protected function prot() { return 2; }\n\
         public function initController($a, $b, $c) { parent::initController($a, $b, $c); }\n}\n",
    );
    write(
        d.path(),
        "app/Controllers/BaseController.php",
        "<?php\nnamespace App\\Controllers;\nuse CodeIgniter\\Controller;\n\
         abstract class BaseController extends Controller {\n    public function initController($request, $response, $logger) {}\n}\n",
    );
    write(
        d.path(),
        "app/Controllers/Users.php",
        "<?php\nnamespace App\\Controllers;\nclass Users extends BaseController { public function show($id) {} }\n",
    );
    write(
        d.path(),
        "app/Config/Routes.php",
        "<?php\n$routes->get('/', 'Home::index');\n$routes->get('users/(:num)', 'Users::show/$1');\n",
    );
    write(
        d.path(),
        "app/Commands/Seed.php",
        "<?php\nnamespace App\\Commands;\nuse CodeIgniter\\CLI\\BaseCommand;\n\
         class Seed extends BaseCommand {\n    public function run(array $params) {}\n}\n",
    );
    write(
        d.path(),
        "app/Filters/Auth.php",
        "<?php\nnamespace App\\Filters;\nuse CodeIgniter\\Filters\\FilterInterface;\n\
         class Auth implements FilterInterface {\n    public function before($request, $arguments = null) {}\n}\n",
    );
    let v = entries(d.path());
    assert!(has(&v, "codeigniter::get(\"/\") -> Home::index"), "{v:#?}");
    assert!(has(&v, "-> Users::show"), "{v:#?}");
    assert!(!has(&v, "Home::prot"), "{v:#?}");
    assert!(!has(&v, "Home::helper"), "{v:#?}");
    assert!(
        !v.iter()
            .any(|e| e.contains("::codeigniter::") && e.contains("initController")),
        "{v:#?}"
    );
    assert!(has(&v, "codeigniter-cli::Seed::run"), "{v:#?}");
}

#[test]
fn rails_routes_name_controllers_never_models() {
    let d = TempDir::new().unwrap();
    write(
        d.path(),
        "Gemfile",
        "source 'https://rubygems.org'\ngem 'rails'\ngem 'devise'\n",
    );
    write(d.path(), "config/application.rb", "require \"rails/all\"\n");
    write(
        d.path(),
        "config/routes.rb",
        "Rails.application.routes.draw do\n\
         \x20 resources :schedules, only: [:index] do\n\
         \x20   get \"/day/:date\", action: :show, on: :collection, as: :day\n\
         \x20 end\n\
         \x20 get \"about\", controller: \"pages\", action: \"about\"\n\
         \x20 match \"help\", controller: :pages, action: :help, via: :get\n\
         \x20 devise_for :users, controllers: { omniauth_callbacks: \"users/omniauth_callbacks\" }\n\
         end\n",
    );
    write(
        d.path(),
        "app/controllers/pages_controller.rb",
        "class PagesController < ApplicationController\n  def about; end\n  def help; end\nend\n",
    );
    write(
        d.path(),
        "app/controllers/other_controller.rb",
        "class OtherController < ApplicationController\n  def about; end\n  def help; end\nend\n",
    );
    write(
        d.path(),
        "app/controllers/schedules_controller.rb",
        "class SchedulesController < ApplicationController\n  def index; end\n  def show; end\nend\n",
    );
    write(
        d.path(),
        "app/controllers/users/omniauth_callbacks_controller.rb",
        "class Users::OmniauthCallbacksController < Devise::OmniauthCallbacksController\n  def github; end\n  def failure; end\n  private\n  def helper; end\nend\n",
    );
    write(
        d.path(),
        "app/models/collection.rb",
        "class Collection\n  def create(a = nil); end\n  def destroy(r); end\n  def show; end\nend\n",
    );
    let v = entries(d.path());
    assert!(!has(&v, "-> Collection::"), "{v:#?}");
    assert!(
        has(&v, "rails::get(\"/about\") -> PagesController::about"),
        "{v:#?}"
    );
    assert!(
        has(&v, "rails::get(\"/help\") -> PagesController::help"),
        "{v:#?}"
    );
    assert!(!has(&v, "\") -> OtherController::"), "{v:#?}");
    assert!(
        has(
            &v,
            "devise-omniauth::Users::OmniauthCallbacksController::github"
        ),
        "{v:#?}"
    );
    assert!(!has(&v, "OmniauthCallbacksController::helper"), "{v:#?}");
}

#[test]
fn routeless_middleware_counts_in_a_file_importing_the_router() {
    let d = TempDir::new().unwrap();
    write(
        d.path(),
        "server.js",
        "import polka from 'polka';\nfunction logger(req, res, next) { next(); }\n\
         function home(req, res) { res.end('x'); }\nconst app = polka();\n\
         app.use(logger);\napp.get('/', home);\napp.listen(3000);\n",
    );
    write(
        d.path(),
        "main.go",
        "package main\nimport \"github.com/gin-gonic/gin\"\nfunc mw(c *gin.Context) {}\n\
         func main() {\n\tr := gin.New()\n\tr.Use(mw)\n\tr.Run()\n}\n",
    );
    write(
        d.path(),
        "other.js",
        "function plugin() {}\nexport function setup(store) { store.use(plugin); }\n",
    );
    // A tRPC procedure's or an HTTP client's verb in a Hono file is
    // not middleware.
    write(
        d.path(),
        "trpc.ts",
        "import { Hono } from 'hono';\nimport { t } from './t';\n\
         async function guard(opts: unknown) {}\nasync function body() {}\n\
         export const publicProcedure = t.procedure;\npublicProcedure.use(guard);\n\
         export function send(client: any) { client.api('/me').post(body); }\n\
         function auth(c: unknown, next: () => void) { next(); }\n\
         const app = new Hono();\napp.use(auth);\n",
    );
    let v = entries(d.path());
    assert!(has(&v, "hono::auth -> auth"), "{v:#?}");
    assert!(!has(&v, "-> guard"), "{v:#?}");
    assert!(!has(&v, "-> body"), "{v:#?}");
    assert!(has(&v, "polka::logger -> logger"), "{v:#?}");
    assert!(has(&v, "gin::main.mw -> main.mw"), "{v:#?}");
    assert!(!has(&v, "-> plugin"), "{v:#?}");
}

#[test]
fn a_vapor_use_handler_is_a_route_only_where_vapor_is_imported() {
    let d = TempDir::new().unwrap();
    write(
        d.path(),
        "Sources/App/TodoController.swift",
        "import Vapor\n\nstruct TodoController: RouteCollection {\n\
         \x20   func boot(routes: RoutesBuilder) throws {\n\
         \x20       let todos = routes.grouped(\"todos\")\n\
         \x20       todos.get(use: index)\n\
         \x20   }\n\
         \x20   func index(req: Request) async throws -> [String] { return [] }\n}\n",
    );
    write(
        d.path(),
        "Sources/App/routes.swift",
        "import Vapor\nfunc hello(req: Request) -> String { \"hi\" }\n\
         func routes(_ app: Application) throws {\n    app.get(\"hello\", use: hello)\n}\n",
    );
    write(
        d.path(),
        "Sources/App/Other.swift",
        "struct Cache { func get(_ k: String, use: (String) -> Int) -> Int { 0 } }\n\
         func fallback(_ s: String) -> Int { 0 }\nfunc other(c: Cache) { _ = c.get(\"k\", use: fallback) }\n",
    );
    let v = entries(d.path());
    assert!(has(&v, "vapor::get(\"hello\") -> hello"), "{v:#?}");
    assert!(has(&v, "-> TodoController.index"), "{v:#?}");
    assert!(!has(&v, "-> fallback"), "{v:#?}");
}

#[test]
fn a_registrar_value_a_parameter_holds_names_no_function() {
    let d = TempDir::new().unwrap();
    write(
        d.path(),
        "src/routes.js",
        "const express = require('express');\nconst router = express.Router();\n\
         function mount(handler) {\n  router.get('/h', handler);\n}\n\
         function local() {\n  const cb = () => 1;\n  router.get('/cb', cb);\n}\n\
         module.exports = { mount, local };\n",
    );
    write(
        d.path(),
        "src/handler.js",
        "function handler(req, res) { res.end(); }\nfunction cb() {}\nmodule.exports = { handler, cb };\n",
    );
    write(
        d.path(),
        "app.py",
        "from flask import Flask\napp = Flask(__name__)\n\n\
         def make_view(name):\n    def view():\n        return name\n    return view\n\n\
         def setup():\n    view = make_view('x')\n    app.add_url_rule('/v', 'v', view)\n",
    );
    write(
        d.path(),
        "views.py",
        "from flask import Flask\nfrom flask.views import MethodView\napp = Flask(__name__)\n\n\
         class ItemView(MethodView):\n    def get(self):\n        return 'x'\n\n\
         def register():\n    item_view = ItemView.as_view('items')\n\
         \x20   app.add_url_rule('/items/', view_func=item_view)\n",
    );
    let v = entries(d.path());
    assert!(!has(&v, "get(\"/h\") -> handler"), "{v:#?}");
    assert!(has(&v, "get(\"/cb\") -> cb"), "{v:#?}");
    // A local set from the call of the function a same-named nested
    // definition sits in is that definition.
    assert!(has(&v, "-> app.make_view.view"), "{v:#?}");
    // A local holding `Cls.as_view(…)` is that view class.
    assert!(
        has(&v, "add_url_rule(\"/items/\") -> views.ItemView.get"),
        "{v:#?}"
    );
}

#[test]
fn a_php_or_rust_registrar_through_another_librarys_use_is_not_a_route() {
    let d = TempDir::new().unwrap();
    write(
        d.path(),
        "routes/web.php",
        "<?php\nuse Illuminate\\Support\\Facades\\Route;\nuse Vendor\\Http\\Client;\n\
         Route::get('/', 'Pages@home');\nClient::get('/x', 'Pages@other');\n",
    );
    write(
        d.path(),
        "app/Pages.php",
        "<?php\nnamespace App;\nclass Pages {\n    public function home() {}\n    public function other() {}\n}\n",
    );
    write(
        d.path(),
        "src/main.rs",
        "use axum::{routing::get, Router};\nuse reqwest::Client;\n\
         async fn home() {}\nasync fn other() {}\n\
         fn app() -> Router { Router::new().route(\"/\", get(home)) }\n\
         fn call() { Client::route(\"/x\", other); }\n",
    );
    let v = entries(d.path());
    assert!(has(&v, "-> Pages::home"), "{v:#?}");
    assert!(!has(&v, "-> Pages::other"), "{v:#?}");
    assert!(has(&v, "-> crate::home"), "{v:#?}");
    assert!(!has(&v, "-> crate::other"), "{v:#?}");
}

#[test]
fn a_closure_taking_a_router_sets_routes_up_and_serves_none() {
    let d = TempDir::new().unwrap();
    write(d.path(), "go.mod", "module example.com/w\ngo 1.21\n");
    write(
        d.path(),
        "main.go",
        "package main\n\nimport \"github.com/go-martini/martini\"\n\n\
         func list() string { return \"\" }\n\n\
         func main() {\n\tm := martini.Classic()\n\
         \tm.Group(\"/books\", func(r martini.Router) {\n\t\tr.Get(\"/\", list)\n\t})\n\tm.Run()\n}\n",
    );
    let v = entries(d.path());
    assert!(has(&v, "-> main.list"), "{v:#?}");
    assert!(!has(&v, "handler_at_"), "{v:#?}");
}

#[test]
fn a_typed_local_handed_to_a_router_names_its_types_handler() {
    let d = TempDir::new().unwrap();
    write(d.path(), "go.mod", "module example.com/w\ngo 1.21\n");
    write(
        d.path(),
        "srv/srv.go",
        "package srv\n\nimport (\n\t\"net/http\"\n\t\"github.com/go-chi/chi/v5\"\n)\n\n\
         type Iface interface {\n\tCreate(w http.ResponseWriter, r *http.Request)\n}\n\n\
         type Unimplemented struct{}\n\n\
         func (Unimplemented) Create(w http.ResponseWriter, r *http.Request) {}\n\n\
         type Wrapper struct{ H Iface }\n\n\
         func (w *Wrapper) Create(rw http.ResponseWriter, r *http.Request) { w.H.Create(rw, r) }\n\n\
         func Mount(si Iface, base string) http.Handler {\n\tr := chi.NewRouter()\n\
         \twrapper := Wrapper{H: si}\n\tr.Post(\"/create\", wrapper.Create)\n\treturn r\n}\n",
    );
    // The same generated types in a second package: each router names
    // the copy beside it.
    write(
        d.path(),
        "srv/v3/srv.go",
        "package v3\n\nimport (\n\t\"net/http\"\n\t\"github.com/go-chi/chi/v5\"\n)\n\n\
         type Iface interface {\n\tCreate(w http.ResponseWriter, r *http.Request)\n}\n\n\
         type Unimplemented struct{}\n\n\
         func (Unimplemented) Create(w http.ResponseWriter, r *http.Request) {}\n\n\
         type Wrapper struct{ H Iface }\n\n\
         func (w *Wrapper) Create(rw http.ResponseWriter, r *http.Request) { w.H.Create(rw, r) }\n\n\
         func Mount(si Iface, base string) http.Handler {\n\tr := chi.NewRouter()\n\
         \twrapper := Wrapper{H: si}\n\tr.Post(\"/v3/create\", wrapper.Create)\n\treturn r\n}\n",
    );
    write(
        d.path(),
        "ipn/listener.go",
        "package ipn\n\nimport \"net/http\"\n\n\
         type Listener struct{}\n\n\
         func (l *Listener) ServeHTTP(w http.ResponseWriter, r *http.Request) {}\n",
    );
    write(
        d.path(),
        "srv/main.go",
        "package srv\n\nimport (\n\t\"net/http\"\n\t\"example.com/w/ipn\"\n)\n\n\
         func Serve() {\n\tlistener := &ipn.Listener{}\n\tmux := http.NewServeMux()\n\
         \tmux.Handle(\"/ipn\", listener)\n}\n",
    );
    // A handler built by a constructor of another package keeps its
    // routes.
    write(
        d.path(),
        "todo/handler.go",
        "package todo\n\nimport \"github.com/gofiber/fiber/v2\"\n\n\
         type TodoHandler struct{}\n\n\
         func NewTodoHandler() *TodoHandler { return &TodoHandler{} }\n\n\
         func (h *TodoHandler) GetAllTodos(c *fiber.Ctx) error { return nil }\n",
    );
    write(
        d.path(),
        "cmd/main.go",
        "package main\n\nimport (\n\t\"github.com/gofiber/fiber/v2\"\n\t\"example.com/w/todo\"\n)\n\n\
         func main() {\n\tapp := fiber.New()\n\ttodoHandler := todo.NewTodoHandler()\n\
         \tapp.Get(\"/todos\", todoHandler.GetAllTodos)\n\tapp.Listen(\":3000\")\n}\n",
    );
    let v = entries(d.path());
    assert!(
        has(&v, "get(\"/todos\") -> todo.TodoHandler.GetAllTodos"),
        "{v:#?}"
    );
    assert!(has(&v, "post(\"/create\") -> srv.Wrapper.Create"), "{v:#?}");
    assert!(
        has(&v, "post(\"/v3/create\") -> v3.Wrapper.Create"),
        "{v:#?}"
    );
    assert!(!has(&v, "Unimplemented"), "{v:#?}");
    assert!(!has(&v, "Iface"), "{v:#?}");
    assert!(
        has(&v, "handle(\"/ipn\") -> ipn.Listener.ServeHTTP"),
        "{v:#?}"
    );
}

#[test]
fn a_nestjs_queue_processor_is_an_entry_routed_by_its_queue() {
    let d = TempDir::new().unwrap();
    write(
        d.path(),
        "src/reports.processor.ts",
        "import { Processor, WorkerHost } from '@nestjs/bullmq';\n\
         import { Job } from 'bullmq';\n\n\
         @Processor('reports')\nexport class ReportProcessor extends WorkerHost {\n\
         \x20 async process(job: Job): Promise<void> {\n    this.build(job);\n  }\n\
         \x20 private build(job: Job) {}\n}\n",
    );
    write(
        d.path(),
        "src/mail.processor.js",
        "const { Processor, Process } = require('@nestjs/bull');\n\n\
         @Processor('mail')\nclass MailProcessor {\n  @Process()\n  send(job) { return job; }\n}\n\
         module.exports = { MailProcessor };\n",
    );
    // The same class shape with no NestJS import is no consumer.
    write(
        d.path(),
        "src/other.ts",
        "@Processor('x')\nexport class Other {\n  process(job: unknown) {}\n}\n",
    );
    let v = entries(d.path());
    assert!(
        has(&v, "bullmq <framework-entry>::queue::bullmq::"),
        "{v:#?}"
    );
    assert!(has(&v, "-> ReportProcessor.process"), "{v:#?}");
    assert!(!has(&v, "-> ReportProcessor.build"), "{v:#?}");
    assert!(!has(&v, "-> Other.process"), "{v:#?}");
}

#[test]
fn a_chained_axum_method_router_through_a_reexporting_crate_keeps_its_routes() {
    let d = TempDir::new().unwrap();
    write(
        d.path(),
        "Cargo.toml",
        "[package]\nname = \"snip\"\nversion = \"0.1.0\"\n[dependencies]\nshuttle-axum = \"0.1\"\n",
    );
    write(
        d.path(),
        "src/main.rs",
        "use shuttle_axum::axum::{\n    routing::{get, post},\n    Router,\n};\n\n\
         async fn create_snippet() {}\nasync fn list_snippets() {}\n\
         async fn get_snippet_full() {}\nasync fn delete_snippet() {}\n\n\
         fn main() {\n    let _r = Router::new()\n\
         \x20       .route(\"/snippets\", post(create_snippet).get(list_snippets))\n\
         \x20       .route(\"/snippets/{id}\", get(get_snippet_full).delete(delete_snippet));\n}\n",
    );
    let v = entries(d.path());
    assert!(
        has(&v, "get(\"/snippets\") -> snip::list_snippets"),
        "{v:#?}"
    );
    assert!(
        has(&v, "delete(\"/snippets/{id}\") -> snip::delete_snippet"),
        "{v:#?}"
    );
}
