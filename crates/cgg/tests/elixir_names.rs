//! What a name means in Elixir: arity, `import` lists, private functions,
//! what a `use` expands to, protocols, `~H` templates, functions named by an
//! atom, and the clauses of one function.

use super::everyday_calls::{dead, edges, run};
use std::collections::BTreeSet;

fn set(v: &[&str]) -> BTreeSet<String> {
    v.iter().map(|s| s.to_string()).collect()
}

/// The callees (with confidence) of `caller`.
fn from(files: &[(&str, &str)], caller: &str) -> BTreeSet<String> {
    let head = format!("{caller} -> ");
    edges(files)
        .iter()
        .filter_map(|e| e.strip_prefix(&head).map(str::to_string))
        .collect()
}

/// The callee's first line per call of `caller`: tells the arities of one
/// name apart.
fn lines(files: &[(&str, &str)], caller: &str) -> Vec<u64> {
    let doc = run(files, &["-t", "json", "--no-entry-nodes"]);
    let node = |id: &serde_json::Value| &doc["callables"][id.as_str().unwrap()];
    let mut out: Vec<u64> = doc["edges"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|e| node(&e["src"])["qualified_name"] == caller)
        .map(|e| node(&e["dst"])["start_line"].as_u64().unwrap())
        .collect();
    out.sort_unstable();
    out
}

const HELPERS: &str = "defmodule App.H do\n  def fmt(x), do: x\n  \
     def fmt(x, y), do: {x, y}\n  def skip(x), do: x\n  \
     defp hidden(x), do: x\nend\n";

#[test]
fn an_import_brings_in_the_functions_its_list_names() {
    let other = (
        "lib/g.ex",
        "defmodule App.G do\n  def fmt(x), do: x\n  def skip(x), do: x\nend\n",
    );
    let user = (
        "lib/u.ex",
        "defmodule App.U do\n  import App.H, only: [fmt: 1]\n  \
         import App.G, except: [fmt: 1]\n  def a, do: fmt(1)\n  \
         def b, do: skip(1)\n  def c, do: fmt(1, 2)\n  def d, do: hidden(1)\nend\n",
    );
    let files = [("lib/h.ex", HELPERS), other, user];
    assert_eq!(from(&files, "App.U.a"), set(&["App.H.fmt high"]));
    assert_eq!(from(&files, "App.U.b"), set(&["App.G.skip high"]));
    assert_eq!(from(&files, "App.U.c"), set(&[]), "not in the list");
    assert_eq!(from(&files, "App.U.d"), set(&[]), "private");
    // `import A.{B, C}`, and an import inside one function.
    let group = (
        "lib/v.ex",
        "defmodule App.V do\n  import App.{H, Nope}\n  def a, do: 1 |> fmt(2)\nend\n\
         defmodule App.W do\n  def a do\n    import App.H\n    fmt(1)\n  end\n  \
         def b, do: fmt(1)\nend\n",
    );
    let files = [("lib/h.ex", HELPERS), group];
    assert_eq!(lines(&files, "App.V::a"), [3]);
    assert_eq!(lines(&files, "App.W::a"), [2]);
    assert_eq!(lines(&files, "App.W::b"), [0u64; 0]);
}

#[test]
fn a_call_binds_the_arity_it_writes() {
    let d = (
        "lib/d.ex",
        "defmodule App.D do\n  def f(a, b \\\\ 1)\n  def f(a, b) when a > 0, do: a + b\n  \
         def f(a, b), do: {a, b}\n  def f(a, b, c), do: {a, b, c}\n  \
         def mail(to, from: x, name: y), do: {to, x, y}\n  \
         def sep(?,, [h | _], \"a,b\"), do: h\nend\n",
    );
    let u = (
        "lib/u.ex",
        "defmodule App.U do\n  alias App.D\n  def a, do: D.f(1)\n  \
         def b, do: 1 |> D.f(2)\n  def c, do: D.f(1, 2, 3)\n  \
         def d, do: D.f(1, 2, 3, 4)\n  \
         def e, do: D.mail(1, from: 2, name: 3)\n  \
         def g, do: D.sep(?,, [1], \"a,b\")\nend\n",
    );
    let files = [d, u];
    assert_eq!(lines(&files, "App.U::a"), [2]);
    assert_eq!(lines(&files, "App.U::b"), [2]);
    assert_eq!(lines(&files, "App.U::c"), [5]);
    assert_eq!(lines(&files, "App.U::d"), [0u64; 0]);
    assert_eq!(from(&files, "App.U.e"), set(&["App.D.mail high"]));
    assert_eq!(from(&files, "App.U.g"), set(&["App.D.sep high"]));
}

#[test]
fn a_module_name_is_the_one_in_scope() {
    let files = [
        (
            "lib/enum.ex",
            "defmodule App.Enum do\n  def map(a, b), do: {a, b}\nend\n",
        ),
        (
            "lib/a.ex",
            "defmodule App.A do\n  defp secret(x), do: x\n  \
             def zero, do: 1\n  def run(x), do: secret(x)\nend\n",
        ),
        (
            "lib/u.ex",
            "defmodule App.U do\n  alias App.A\n  alias A, as: Again\n  \
             require App.A, as: Req\n  @store App.A\n  \
             def std(x), do: Enum.map(x, & &1)\n  def priv, do: App.A.secret(1)\n  \
             def twice, do: Again.run(1)\n  def req, do: Req.run(1)\n  \
             def root, do: Elixir.App.A.run(1)\n  def attr, do: @store.run(1)\n  \
             def pipe(x), do: x |> A.run\nend\n",
        ),
    ];
    assert_eq!(from(&files, "App.U.std"), set(&[]), "the standard Enum");
    assert_eq!(from(&files, "App.U.priv"), set(&[]), "private");
    for f in ["twice", "req", "root", "attr", "pipe"] {
        assert_eq!(
            from(&files, &format!("App.U.{f}")),
            set(&["App.A.run high"]),
            "{f}"
        );
    }
}

#[test]
fn a_defdelegate_calls_its_target() {
    let files = [(
        "lib/f.ex",
        "defmodule App.Impl do\n  def run(x), do: x\n  def named(x), do: x\nend\n\
         defmodule App.F do\n  alias App.Impl\n  defdelegate run(x), to: Impl\n  \
         defdelegate other(x), to: Impl, as: :named\nend\n",
    )];
    assert_eq!(from(&files, "App.F.run"), set(&["App.Impl.run high"]));
    assert_eq!(from(&files, "App.F.other"), set(&["App.Impl.named high"]));
}

const WEB: &str = "defmodule AppWeb do\n  def controller do\n    quote do\n      \
     use Phoenix.Controller\n      import AppWeb.Auth, only: [require_user: 2]\n    \
     end\n  end\n  def live_view do\n    quote do\n      use Phoenix.LiveView\n      \
     unquote(html())\n    end\n  end\n  def live(opts) do\n    quote do\n      \
     use Phoenix.LiveView, unquote(opts)\n      \
     import AppWeb.Core, only: [icon: 1]\n    end\n  end\n  defp html do\n    \
     quote do\n      import AppWeb.Core\n      alias AppWeb.Layouts\n    end\n  end\n  \
     defmacro __using__(which) when is_atom(which) do\n    \
     apply(__MODULE__, which, [])\n  end\n  \
     defmacro __using__([{which, opts}]) do\n    \
     apply(__MODULE__, which, [opts])\n  end\nend\n";

const CORE: &str = "defmodule AppWeb.Core do\n  def icon(assigns), do: assigns\n  \
     def button(assigns), do: assigns\n  def text(x), do: x\nend\n\
     defmodule AppWeb.Layouts do\n  def app(assigns), do: assigns\nend\n\
     defmodule AppWeb.Auth do\n  def require_user(c, _), do: c\n  \
     def fetch_user(c, _), do: c\nend\n";

#[test]
fn a_use_brings_in_what_the_named_function_quotes() {
    let page = "defmodule AppWeb.PageLive do\n  use AppWeb, :live_view\n  \
         def render(assigns) do\n    ~H\"\"\"\n    <.button phx-click=\"go\">x</.button>\n    \
         <Layouts.app>{text(@x)}</Layouts.app>\n    <.mine />\n    \"\"\"\n  end\n  \
         defp mine(assigns), do: assigns\nend\n";
    let ctl = "defmodule AppWeb.PageController do\n  use AppWeb, :controller\n  \
         def a(c), do: require_user(c, 1)\n  def b(c), do: fetch_user(c, 1)\n  \
         def c(c), do: icon(c)\nend\n";
    let opts = "defmodule AppWeb.OptLive do\n  use AppWeb, live: [layout: false]\n  \
         def render(assigns), do: ~H\"<.icon/><.button/>\"\nend\n";
    let files = [
        ("lib/web.ex", WEB),
        ("lib/core.ex", CORE),
        ("lib/page.ex", page),
        ("lib/ctl.ex", ctl),
        ("lib/opt.ex", opts),
    ];
    assert_eq!(
        from(&files, "AppWeb.PageLive.render"),
        set(&[
            "AppWeb.Core.button high",
            "AppWeb.Core.text high",
            "AppWeb.Layouts.app high",
            "AppWeb.PageLive.mine high",
        ])
    );
    assert_eq!(
        from(&files, "AppWeb.PageController.a"),
        set(&["AppWeb.Auth.require_user high"])
    );
    // Neither in the list nor what `:controller` quotes.
    assert_eq!(from(&files, "AppWeb.PageController.b"), set(&[]));
    assert_eq!(from(&files, "AppWeb.PageController.c"), set(&[]));
    // `use AppWeb, live: opts` runs `live(opts)`.
    assert_eq!(
        from(&files, "AppWeb.OptLive.render"),
        set(&["AppWeb.Core.icon high"])
    );
}

/// The entry a framework row gives a callback needs the module's own
/// contract, not one another form of the same web module quotes.
#[test]
fn phoenix_callbacks_need_the_modules_own_contract() {
    let live = "defmodule AppWeb.L do\n  use AppWeb, :live_view\n  \
         def mount(_, _, s), do: {:ok, s}\nend\n";
    let not = "defmodule AppWeb.C do\n  use AppWeb, :controller\n  \
         def mount(c), do: c\nend\n\
         defmodule App.Telemetry do\n  def handle_event(_, _, _, _), do: :ok\nend\n";
    let doc = run(
        &[("lib/web.ex", WEB), ("lib/l.ex", live), ("lib/n.ex", not)],
        &["-t", "json"],
    );
    let node = |id: &serde_json::Value| {
        doc["callables"][id.as_str().unwrap()]["qualified_name"]
            .as_str()
            .unwrap()
            .to_string()
    };
    let entries: Vec<String> = doc["edges"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|e| node(&e["src"]).starts_with("<framework-entry>"))
        .map(|e| node(&e["dst"]))
        .collect();
    assert_eq!(entries, ["AppWeb.L::mount"]);
}

#[test]
fn functions_a_use_writes_belong_to_the_using_module() {
    let files = [(
        "lib/b.ex",
        "defmodule App.B do\n  defmacro __using__(_) do\n    quote do\n      \
         def child(x), do: x\n      def run(x), do: child(x)\n      \
         defoverridable run: 1, child: 1\n    end\n  end\n  def start(x), do: x\nend\n\
         defmodule App.U do\n  use App.B\n  def child(x), do: super(x)\n  \
         def go(x), do: run(x)\n  def no(x), do: start(x)\nend\n\
         defmodule App.T do\n  def z, do: App.U.run(1)\n  def y, do: App.U.child(1)\n  \
         def x, do: App.U.start(1)\nend\n",
    )];
    assert_eq!(from(&files, "App.U.child"), set(&["App.B.child high"]));
    assert_eq!(from(&files, "App.U.go"), set(&["App.B.run high"]));
    assert_eq!(from(&files, "App.U.no"), set(&[]), "not imported");
    assert_eq!(from(&files, "App.T.z"), set(&["App.B.run high"]));
    assert_eq!(from(&files, "App.T.y"), set(&["App.U.child high"]));
    assert_eq!(from(&files, "App.T.x"), set(&[]));
}

#[test]
fn an_implementation_is_not_its_modules_own_function() {
    let files = [(
        "lib/s.ex",
        "defprotocol App.Size do\n  def size(data)\nend\n\
         defimpl App.Size, for: BitString do\n  def size(s), do: helper(s)\n  \
         defp helper(s), do: s\nend\n\
         defmodule App.St do\n  defstruct [:a]\n  defimpl String.Chars do\n    \
         def to_string(s), do: conv(s)\n    defp conv(s), do: s.a\n  end\n  \
         def go, do: helper(1)\n  defp helper(x), do: App.Size.size(x)\nend\n\
         defimpl Jason.Encoder, for: App.St do\n  def encode(s, o), do: enc(s, o)\n  \
         defp enc(s, _), do: s\nend\n",
    )];
    assert_eq!(from(&files, "App.St.go"), set(&["App.St.helper high"]));
    assert_eq!(from(&files, "App.St.helper"), set(&["App.Size.size high"]));
    // A protocol the tree does not declare is the library's to call; one
    // it declares is reached through its own function.
    let dead = dead(&files);
    for live in [
        "String.Chars.App.St.to_string",
        "String.Chars.App.St.conv",
        "Jason.Encoder.App.St.encode",
        "Jason.Encoder.App.St.enc",
    ] {
        assert!(!dead.contains_key(live), "{live}: {dead:?}");
    }
    assert!(dead.contains_key("App.Size.BitString.size"), "{dead:?}");
}

#[test]
fn a_function_named_by_an_atom_is_used() {
    let files = [
        (
            "lib/m.ex",
            "defmodule App.M do\n  use GenServer\n  alias App.Jobs\n  \
             def init(_) do\n    Tool.new(callback: {Jobs, :run})\n    \
             Tool.new(callback: {App.Jobs, :two, [1]})\n    \
             Task.start(Jobs, :three, [1, 2])\n    \
             apply(Jobs, :four, [1])\n    Tool.new({Jobs, :nope})\n  end\nend\n",
        ),
        (
            "lib/j.ex",
            "defmodule App.Jobs do\n  def run(x), do: x\n  def two(x), do: x\n  \
             def three(a, b), do: {a, b}\n  def four(x), do: x\n  def unused(x), do: x\nend\n",
        ),
        (
            "lib/c.ex",
            "defmodule App.C do\n  use Plug.Builder\n  plug :own when true\n  \
             plug Other, x: 1\n  defp own(c, _), do: c\nend\n",
        ),
        (
            "test/t_test.exs",
            "defmodule App.T do\n  use ExUnit.Case\n  setup :mk\n  setup [:a, :b]\n  \
             test \"t\", do: :ok\n  defp mk(_), do: :ok\n  defp a(_), do: :ok\n  \
             defp b(_), do: :ok\n  defp c(_), do: :ok\nend\n",
        ),
    ];
    assert_eq!(from(&files, "App.M.init"), set(&["App.Jobs.four high"]));
    let dead: Vec<String> = dead(&files).into_keys().collect();
    assert_eq!(dead, ["App.Jobs.unused"]);
}

#[test]
fn the_clauses_of_a_function_are_one() {
    let src = "defmodule App.F do\n  use GenServer\n  def init(x), do: f(x)\n  \
         def f([]), do: one()\n  def f(:b) do\n    two()\n  end\n\n  \
         # Anything else.\n  def f(_), do: three()\n  defp one, do: 1\n  \
         defp two, do: 2\n  defp three, do: 3\nend\n";
    let files = [("lib/f.ex", src)];
    assert_eq!(
        from(&files, "App.F.f"),
        set(&["App.F.one high", "App.F.three high", "App.F.two high"])
    );
    assert_eq!(lines(&files, "App.F::init"), [4]);
    assert_eq!(dead(&files).len(), 0);
    // A template's event names one clause of `handle_event/3`.
    let live = "defmodule App.L do\n  use Phoenix.LiveView\n  \
         def handle_event(\"a\", _, s), do: a(s)\n  \
         def handle_event(\"b\", _, s), do: b(s)\n  defp a(s), do: s\n  \
         defp b(s), do: s\n  def render(assigns) do\n    \
         ~H\"<b phx-click='b'/>\"\n  end\nend\n";
    let files = [("lib/l.ex", live)];
    let doc = run(&files, &["-t", "json"]);
    let node = |id: &serde_json::Value| &doc["callables"][id.as_str().unwrap()];
    let clicked: Vec<_> = doc["edges"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|e| node(&e["src"])["qualified_name"] == "App.L::render")
        .map(|e| node(&e["dst"])["start_line"].as_u64().unwrap())
        .collect();
    assert_eq!(clicked, [4]);
}

/// Clauses with others between them (Erlang and Elixir both warn, and
/// `handle_event("a", …)` stays apart) live and die together.
#[test]
fn separated_clauses_live_and_die_together() {
    let files = [(
        "lib/f.ex",
        "defmodule App.F do\n  use GenServer\n  def init(x), do: f(x)\n  \
         def f(\"a\"), do: one()\n  def f(\"b\"), do: two()\n  \
         def g(\"a\"), do: 1\n  def g(\"b\"), do: 2\n  defp one, do: 1\n  \
         defp two, do: 2\nend\n",
    )];
    let dead: Vec<String> = dead(&files).into_keys().collect();
    assert_eq!(dead, ["App.F.g"]);
}

#[test]
fn a_projects_own_default_function_is_no_definition() {
    let files = [(
        "lib/f.ex",
        "defmodule App.F do\n  def go, do: default_opts()\n  \
         defp default_opts, do: []\nend\n",
    )];
    assert_eq!(from(&files, "App.F.go"), set(&["App.F.default_opts high"]));
}

#[test]
fn an_exceptions_message_is_the_runtimes_to_call() {
    let files = [(
        "lib/e.ex",
        "defmodule App.E do\n  defexception [:a]\n  def message(e), do: text(e)\n  \
         defp text(e), do: e\n  def other(e), do: e\nend\n",
    )];
    let dead: Vec<String> = dead(&files).into_keys().collect();
    assert_eq!(dead, ["App.E.other"]);
}

/// `--externals`: an implementation of a library's protocol does not make
/// the library the tree's, and what a `use` expands to is no import site of
/// the using file.
#[test]
fn implementing_a_protocol_leaves_its_library_outside() {
    let files = [
        (
            "lib/a.ex",
            "defimpl Jason.Encoder, for: App.G do\n  \
             def encode(a, o), do: Jason.Encode.map(a, o)\nend\n\
             defmodule App.H do\n  def b(x), do: Jason.decode!(x)\nend\n",
        ),
        ("lib/web.ex", WEB),
        (
            "lib/c.ex",
            "defmodule AppWeb.C do\n  use AppWeb, :controller\n  \
             def index(c, _), do: if(c, do: c)\nend\n",
        ),
    ];
    let doc = run(
        &files,
        &["--externals", "--no-graph", "--externals-format", "json"],
    );
    let libraries = doc["libraries"].as_array().unwrap();
    let of = |name: &str| {
        libraries
            .iter()
            .find(|l| l["name"] == name)
            .unwrap_or_else(|| panic!("{name}: {doc:#}"))
    };
    assert_eq!(of("Jason")["sites"].as_array().unwrap().len(), 2);
    for import in of("Phoenix")["imports"].as_array().unwrap() {
        assert!(import["path"].as_str().unwrap().ends_with("web.ex"));
    }
}
