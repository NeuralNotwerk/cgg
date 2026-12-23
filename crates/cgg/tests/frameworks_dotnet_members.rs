//! ASP.NET pipeline, test harness, Unity, app-model and markup entries in
//! C#, and router, workflow and job registrations in Go. Every fixture
//! holds look-alikes beside the real thing: a type or attribute of the
//! framework's name declared or used without it, a callback's name on a
//! class that does not derive the framework's base.

use std::collections::BTreeSet;
use std::fs;
use std::path::Path;

use assert_cmd::prelude::*;
use std::process::Command;
use tempfile::TempDir;

fn json(dir: &Path, args: &[&str]) -> serde_json::Value {
    let out = Command::cargo_bin("cgg")
        .unwrap()
        .args(["--jobs", "1"])
        .args(args)
        .arg(dir)
        .assert()
        .success();
    serde_json::from_slice(&out.get_output().stdout).expect("json")
}

fn tree(files: &[(&str, &str)]) -> TempDir {
    let dir = TempDir::new().unwrap();
    for (rel, body) in files {
        let p = dir.path().join(rel);
        fs::create_dir_all(p.parent().unwrap()).unwrap();
        fs::write(p, body).unwrap();
    }
    dir
}

/// `from -> to` of every edge, with its confidence.
fn edges(dir: &Path) -> Vec<(String, String, String)> {
    let doc = json(dir, &["-t", "json"]);
    let name = |id: &serde_json::Value| {
        doc["callables"][id.as_str().unwrap_or_default()]["qualified_name"]
            .as_str()
            .unwrap_or_default()
            .to_string()
    };
    doc["edges"]
        .as_array()
        .unwrap()
        .iter()
        .map(|e| {
            let c = e["confidence"].as_str().unwrap_or_default();
            (name(&e["src"]), name(&e["dst"]), c.to_string())
        })
        .collect()
}

/// `kind::rule::key -> handler` of every entry edge, all of them `low`.
fn entries(dir: &Path) -> BTreeSet<String> {
    edges(dir)
        .into_iter()
        .filter_map(|(s, d, c)| {
            let s = s.strip_prefix("<framework-entry>::")?.to_string();
            assert_eq!(c, "low", "{s} -> {d}");
            Some(format!("{s} -> {d}"))
        })
        .collect()
}

/// The names `--dead-code` roots.
fn roots(dir: &Path) -> BTreeSet<String> {
    let args = ["--dead-code", "--no-graph", "--dead-code-format", "json"];
    json(dir, &args)["roots"]
        .as_array()
        .unwrap()
        .iter()
        .map(|r| r["qualified_name"].as_str().unwrap_or_default().to_string())
        .collect()
}

/// The entries of `files` are `entered`; `rooted` are roots and `not` are
/// not.
fn check(files: &[(&str, &str)], entered: &[&str], rooted: &[&str], not: &[&str]) {
    let dir = tree(files);
    let got = entries(dir.path());
    let want: BTreeSet<String> = entered.iter().map(|e| e.to_string()).collect();
    assert_eq!(got, want);
    let got = roots(dir.path());
    for r in rooted {
        assert!(got.contains(*r), "{r} is no root: {got:?}");
    }
    for n in not {
        assert!(!got.contains(*n), "{n} is a root: {got:?}");
    }
}

/// Filters, middleware by interface and by `UseMiddleware<T>`, endpoint
/// filters and view components; not a class nothing hands to the pipeline,
/// nor an interface of the framework's name in a file not importing it.
#[test]
fn aspnet_pipeline_members_enter_and_look_alikes_do_not() {
    check(
        &[
            (
                "pipe/P.cs",
                r##"using Microsoft.AspNetCore.Mvc.Filters;
using Microsoft.AspNetCore.Http;
using Microsoft.AspNetCore.Builder;
using Microsoft.AspNetCore.Mvc;
namespace App;
public class WizardFilter : IAsyncActionFilter {
  private readonly ISvc _s;
  public WizardFilter(ISvc s) { _s = s; }
  public async Task OnActionExecutionAsync(ActionExecutingContext c, ActionExecutionDelegate n) { Help(); }
  private void Help() { }
  public void Extra() { }
}
public class Audit : ActionFilterAttribute { public override void OnActionExecuting(ActionExecutingContext c) { } public void Other() { } }
public class ValidF : IEndpointFilter { public async ValueTask<object> InvokeAsync(EndpointFilterInvocationContext c, EndpointFilterDelegate n) => null; }
public class FacMw : IMiddleware { public Task InvokeAsync(HttpContext c, RequestDelegate n) => n(c); }
public class ConvMw { private readonly RequestDelegate _n; public ConvMw(RequestDelegate n) { _n = n; } public Task Invoke(HttpContext c) => _n(c); public void Spare() { } }
public class ConvMw2 { public ConvMw2(RequestDelegate n) { } public Task InvokeAsync(HttpContext c) => null; }
public class NotUsed { public NotUsed(RequestDelegate n) { } public Task InvokeAsync(HttpContext c) => null; }
public class Cart : ViewComponent { public IViewComponentResult Invoke(int n) => View(); public void Spare() { } }
public static class Ext { public static IApplicationBuilder UseConv(this IApplicationBuilder a) => a.UseMiddleware<ConvMw>(); public static void X(IApplicationBuilder a) { a.UseMiddleware(typeof(ConvMw2)); } }
"##,
            ),
            (
                "pipe/Look.cs",
                r##"using Workflow.Core;
namespace Shop;
public class Step : IActionFilter { public void OnActionExecuting(object c) { } }
public class Pipe : IMiddleware { public Task InvokeAsync(object c) => null; }
public class W { public void OnActionExecuted(object o) { } public Task InvokeAsync(object c) => null; }
"##,
            ),
        ],
        &[
            "network::aspnet-filters::WizardFilter.OnActionExecutionAsync -> WizardFilter.OnActionExecutionAsync",
            "network::aspnet-filters::Audit.OnActionExecuting -> Audit.OnActionExecuting",
            "network::aspnet-middleware::ValidF.InvokeAsync -> ValidF.InvokeAsync",
            "network::aspnet-middleware::FacMw.InvokeAsync -> FacMw.InvokeAsync",
            "network::aspnet-middleware::ConvMw.Invoke -> ConvMw.Invoke",
            "network::aspnet-middleware::ConvMw2.InvokeAsync -> ConvMw2.InvokeAsync",
            "network::aspnet-middleware::Cart.Invoke -> Cart.Invoke",
        ],
        &[
            "WizardFilter.WizardFilter",
            "ConvMw.ConvMw",
            "ConvMw2.ConvMw2",
        ],
        &[
            "WizardFilter.Extra",
            "Audit.Other",
            "ConvMw.Spare",
            "NotUsed.InvokeAsync",
            "NotUsed.NotUsed",
            "Cart.Spare",
            "Step.OnActionExecuting",
            "Pipe.InvokeAsync",
            "W.InvokeAsync",
        ],
    );
}

/// `UseStartup<T>()`: the methods the host calls by name, on `T` alone.
#[test]
fn the_startup_class_named_is_built_and_configured() {
    check(
        &[
            (
                "startup/Program.cs",
                r##"using Microsoft.AspNetCore.Hosting;
using Microsoft.Extensions.Hosting;
class Program { static void Main(string[] a) { Host.CreateDefaultBuilder(a).ConfigureWebHostDefaults(b => { b.UseStartup<Startup>(); }).Build().Run(); } }
"##,
            ),
            (
                "startup/Startup.cs",
                r##"using Microsoft.AspNetCore.Builder;
using Microsoft.Extensions.DependencyInjection;
public class Startup {
  public Startup(IConfiguration c) { }
  public void ConfigureServices(IServiceCollection s) { Helper(); }
  public void Configure(IApplicationBuilder app) { }
  public void ConfigureDevelopmentServices(IServiceCollection s) { }
  public void ConfigureStagingX(IServiceCollection s) { }
  void Helper() { }
}
public class Other { public void Configure(IApplicationBuilder app) { } public void ConfigureServices(IServiceCollection s) { } }
"##,
            ),
        ],
        &[],
        &[
            "Startup.Startup",
            "Startup.Configure",
            "Startup.ConfigureServices",
            "Startup.ConfigureDevelopmentServices",
        ],
        &[
            "Startup.ConfigureStagingX",
            "Other.Configure",
            "Other.ConfigureServices",
        ],
    );
}

/// `Map` is AutoMapper's verb and any map's: with a path, in a file
/// importing ASP.NET, and never the builder of a pipeline branch.
#[test]
fn minimal_api_map_and_fallback_need_a_path_or_the_framework() {
    check(
        &[
            (
                "minimal/Program.cs",
                r##"using Microsoft.AspNetCore.Builder;
using AutoMapper;
class P {
  static void Main() { var app = WebApplication.Create(); app.Map("/m", Handlers.Any); app.MapFallback(Handlers.Miss); app.MapFallback("/z/{*p}", Handlers.MissZ); app.Map("/branch", Handlers.Branch); }
  void M(IMapper mapper, object Src) { mapper.Map(Src, Handlers.Conv); mapper.Map<Dto>(Src); }
}
static class Handlers { public static void Any() { } public static void Miss() { } public static void MissZ() { } public static object Conv() => null; public static void Branch(IApplicationBuilder b) { } }
"##,
            ),
            (
                "minimal/Grid.cs",
                r##"using Tiles;
class Grid { void Go(Atlas a) { a.Map("/t", Cells.Draw); } }
static class Cells { public static void Draw() { } }
"##,
            ),
        ],
        &[
            r#"network::aspnet-minimal::map("/m") -> Handlers.Any"#,
            "network::aspnet-minimal::Handlers.Miss -> Handlers.Miss",
            r#"network::aspnet-minimal::mapfallback("/z/{*p}") -> Handlers.MissZ"#,
        ],
        &[],
        &[],
    );
}

/// `[SkippableFact]` and kin count in a file importing xUnit, an attribute
/// of the tree when it derives `FactAttribute` whatever its name; a
/// `BogusFactAttribute : Attribute` of the tree does not.
#[test]
fn xunit_extensions_fixtures_and_test_classes() {
    check(
        &[
            (
                "tests/X.cs",
                r##"using Xunit;
namespace T;
public class Db : IAsyncLifetime { public Db() { } public Task InitializeAsync() => null; public Task DisposeAsync() => null; public void Spare() { } }
public class XT : IClassFixture<Db> {
  public XT(Db d) { }
  [SkippableFact] public void A() { }
  [WpfTheory] public void B() { }
  [Artifact] public void C() { }
  [IntegrationFact] public void D() { }
  [NightlyRun] public void E() { }
  [BogusFact] public void F() { }
  public void Helper() { }
}
public class IntegrationFactAttribute : FactAttribute { }
public class NightlyRunAttribute : FactAttribute { public NightlyRunAttribute() { } }
public class BogusFactAttribute : Attribute { }
public class Plain { public Plain(int n) { } public void Q() { } }
"##,
            ),
            (
                "tests/Av.cs",
                r##"using Avalonia.Headless.XUnit;
public class AvT { [AvaloniaFact] public void A() { } [AvaloniaTheory] public void B() { } }
"##,
            ),
            (
                "tests/Look.cs",
                r##"using Trivia;
public class Quiz { [FunFact] public void A() { } [Conspiracy_Theory] public void B() { } }
public class Life : IAsyncLifetime { public Task InitializeAsync() => null; }
"##,
            ),
        ],
        &[
            "test::xunit -> AvT.A",
            "test::xunit -> AvT.B",
            "test::xunit-lifetime -> Db.InitializeAsync",
            "test::xunit-lifetime -> Db.DisposeAsync",
            "test::xunit -> XT.A",
            "test::xunit -> XT.B",
            "test::xunit -> XT.D",
            "test::xunit -> XT.E",
        ],
        &["Db.Db", "XT.XT"],
        &[
            "Quiz.A",
            "Quiz.B",
            "Life.InitializeAsync",
            "XT.C",
            "XT.F",
            "XT.Helper",
            "Plain.Plain",
            "Db.Spare",
        ],
    );
}

/// `[Test]` is NUnit's beside a class `Test<T>` in scope: only an attribute
/// can be written as one. The tree's own `Test : Attribute` still wins.
#[test]
fn a_plain_class_named_like_the_attribute() {
    let file = |ns: &str| {
        format!(
            "using NUnit.Framework;\nusing {ns}.Objects;\nnamespace {ns}.Cases {{\n\
             public class C {{ [Test] public void A() {{ }} }} }}\n"
        )
    };
    check(
        &[
            ("a/C.cs", &file("Plain")),
            (
                "a/Test.cs",
                "namespace Plain.Objects { public abstract class Test<T> { public abstract T X(); } }\n",
            ),
            ("b/C.cs", &file("Own")),
            (
                "b/Test.cs",
                "using System;\nnamespace Own.Objects { public class Test : Attribute { } }\n",
            ),
        ],
        &["test::nunit-runner -> Plain.Cases.C.A"],
        &[],
        &[],
    );
}

/// `Controller<T> : Controller` names an outside `Controller`, so the bare
/// name still means the framework's; beside a `Controller` of the tree's
/// own it does not.
#[test]
fn a_generic_class_beside_the_frameworks() {
    let file = "using Microsoft.AspNetCore.Mvc;\nnamespace Web {\n\
         public abstract class Controller<T> : Controller { }\n\
         public class HomeController : Controller { public int Index() => 1; }\n\
         public class ItemController : Controller<int> { public int List() => 1; } }\n";
    check(
        &[("C.cs", file)],
        &[
            "network::aspnet-mvc::Web.HomeController.Index -> Web.HomeController.Index",
            "network::aspnet-mvc::Web.ItemController.List -> Web.ItemController.List",
        ],
        &[],
        &[],
    );
    let own = "namespace Web { public class Controller { } }\n";
    check(&[("C.cs", file), ("B.cs", own)], &[], &[], &[]);
}

/// `[TestFixtureSource]` on the class, data points, Unity's and Avalonia's
/// test attributes.
#[test]
fn nunit_sources_unity_and_avalonia_tests() {
    check(
        &[
            (
                "nunit/N.cs",
                r##"using NUnit.Framework;
[TestFixtureSource(nameof(Args))]
public class NT { public NT(int n) { } public static IEnumerable Args() { yield return 1; } [Test] public void A() { } [DatapointSource] public int[] Pts() => null; [TestCaseSource(typeof(Prov), nameof(Prov.Cs))] public void B() { } }
public class Prov { public static IEnumerable Cs() => null; public static IEnumerable Not() => null; }
"##,
            ),
            (
                "nunit/U.cs",
                r##"using NUnit.Framework;
using UnityEngine.TestTools;
public class UT { [UnitySetUp] public IEnumerator S() { yield return null; } [UnityTearDown] public IEnumerator TD() { yield return null; } [UnityTest] public IEnumerator Go() { yield return null; } }
"##,
            ),
            (
                "nunit/AvN.cs",
                r##"using Avalonia.Headless.NUnit;
public class AN { [AvaloniaTest] public void A() { } [AvaloniaTheory] public void B() { } }
"##,
            ),
        ],
        &[
            "test::nunit-runner -> AN.A",
            "test::nunit-runner -> AN.B",
            "test::nunit-runner -> NT.Args",
            "test::nunit-runner -> NT.A",
            "test::nunit-runner -> NT.B",
            "test::nunit-runner -> NT.Pts",
            "test::nunit-runner -> Prov.Cs",
            "test::nunit-runner -> UT.S",
            "test::nunit-runner -> UT.TD",
            "test::nunit-runner -> UT.Go",
        ],
        &["NT.NT"],
        &["Prov.Not"],
    );
}

/// `[ValueSource]` sits on a parameter and names a member of the test's own
/// class, or of the type it gives.
#[test]
fn nunit_value_sources_name_the_members_that_feed_a_parameter() {
    check(
        &[(
            "N.cs",
            r##"using NUnit.Framework;
public class VT {
 [Test] public void A([ValueSource("Sizes")] int n, [Values(1, 2)] int m, [ValueSource(nameof(Names))] string s) { }
 [Test] public void B([ValueSource(typeof(Src), nameof(Src.Rows))] int n) { }
 public static IEnumerable Sizes() => null; public static IEnumerable Names() => null; public static IEnumerable Spare() => null; }
public class Src { public static IEnumerable Rows() => null; public static IEnumerable Sizes() => null; }
"##,
        )],
        &[
            "test::nunit-runner -> VT.A",
            "test::nunit-runner -> VT.B",
            "test::nunit-runner -> VT.Sizes",
            "test::nunit-runner -> VT.Names",
            "test::nunit-runner -> Src.Rows",
        ],
        &[],
        &["VT.Spare", "Src.Sizes"],
    );
}

/// An attribute under `#if` is the member's in the builds that take that
/// branch, in whichever branch it stands.
#[test]
fn attributes_under_a_condition_count() {
    check(
        &[(
            "N.cs",
            r##"using NUnit.Framework;
public class CT {
#if NET8_0
 [Test]
#else
 [Explicit]
#endif
 public void A() { }
#if NET8_0
 [Explicit]
#else
 [Test]
#endif
 public void B() { }
#if NET8_0
 [Explicit]
#endif
 public void C() { } }
"##,
        )],
        &["test::nunit-runner -> CT.A", "test::nunit-runner -> CT.B"],
        &[],
        &["CT.C"],
    );
}

/// WCF calls the class implementing an operation contract; a `ClientBase`
/// proxy of the same interface sends the request, and a contract nothing
/// serves enters nothing.
#[test]
fn wcf_operations_enter_the_service_and_not_its_proxy() {
    check(
        &[(
            "S.cs",
            r##"using System.ServiceModel;
[ServiceContract] public interface ICalc { [OperationContract] int Add(int a, int b); int Local(); }
public class Calc : ICalc { public int Add(int a, int b) => a + b; public int Local() => 1; }
public class CalcClient : ClientBase<ICalc>, ICalc { public int Add(int a, int b) => Channel.Add(a, b); public int Local() => 2; }
public class CalcSoap : System.Web.Services.Protocols.SoapHttpClientProtocol, ICalc { public int Add(int a, int b) => 0; public int Local() => 3; }
[ServiceContract] public class Direct { [OperationContract(IsOneWay = true)] public void Ping() { } public void Spare() { } }
[ServiceContract] public interface IRemote { [OperationContract] int Far(); }
public class RemoteClient : ClientBase<IRemote>, IRemote { public int Far() => Channel.Far(); }
[System.ServiceModel.ServiceContractAttribute()] public interface IGen { [System.ServiceModel.OperationContractAttribute(Action = "u")] int Gen(); }
public class Mock : IGen { public int Gen() => 1; }
"##,
        )],
        &[
            "network::wcf::Calc.Add -> Calc.Add",
            "network::wcf::Direct.Ping -> Direct.Ping",
        ],
        &[],
        &["Direct.Spare"],
    );
}

/// The rows are the named type's, the display name the test class's.
#[test]
fn mstest_dynamic_data_names_its_rows_and_display_name() {
    check(
        &[(
            "mstest/M.cs",
            r##"using Microsoft.VisualStudio.TestTools.UnitTesting;
[TestClass]
public class MT { public MT() { } [STATestMethod] public void A() { } [UITestMethod] public void U() { }
 [TestMethod, DynamicData(nameof(Rows), typeof(Data), DynamicDataSourceType.Method, DynamicDataDisplayName = nameof(Name))] public void B(int n) { }
 [TestMethod, DynamicData("Own", DynamicDataSourceType.Method)] public void C(int n) { }
 public static IEnumerable<object[]> Own() => null; public static string Name(MethodInfo m, object[] d) => ""; public static void Spare() { } }
public static class Data { public static IEnumerable<object[]> Rows() => null; public static void Own() { } public static void Name() { } }
"##,
        )],
        &[
            "test::mstest -> MT.A",
            "test::mstest -> MT.U",
            "test::mstest -> MT.B",
            "test::mstest -> MT.C",
            "test::mstest -> MT.Own",
            "test::mstest -> MT.Name",
            "test::mstest -> Data.Rows",
        ],
        &["MT.MT"],
        &["MT.Spare", "Data.Own", "Data.Name"],
    );
}

/// Import hooks and window callbacks, private as they are written; not on a
/// class of another library's `AssetPostprocessor`.
#[test]
fn unity_editor_callbacks_and_attributes() {
    check(
        &[
            (
                "unity/E.cs",
                r##"using UnityEngine;
using UnityEditor;
using UnityEditor.ShortcutManagement;
public class Imp : AssetPostprocessor { void OnPreprocessTexture() { } static void OnPostprocessAllAssets(string[] a, string[] b, string[] c, string[] d) { } void Start() { } void OnPostprocessThing() { } }
public class Win : EditorWindow { void CreateGUI() { } void OnHierarchyChange() { } void OnSelectionChange() { } void OnInspectorUpdate() { } void OnProjectChange() { } void ModifierKeysChanged() { } void Mine() { }
 [Shortcut("a/b")] static void Key() { } [ClutchShortcut("c")] static void Cl() { } [SettingsProvider] static SettingsProvider SP() => null; [SettingsProviderGroup] static SettingsProvider[] SG() => null; [InitializeOnEnterPlayMode] static void Ep() { } }
public class Drawer : PropertyDrawer { public override VisualElement CreatePropertyGUI(SerializedProperty p) => null; }
public class Insp : Editor { public override VisualElement CreateInspectorGUI() => null; }
"##,
            ),
            (
                "unity/L.cs",
                r##"using MyTools;
public class Look : AssetPostprocessor { void OnPreprocessTexture() { } [Shortcut] void K() { } }
public class Bus { void Go() { SendMessage("Heard"); Invoke("Do", 1); } void Do() { } void SendMessage(string s) { } }
"##,
            ),
        ],
        &[
            r#"ui::unity-editor::Shortcut("a/b") -> Win.Key"#,
            r#"ui::unity-editor::ClutchShortcut("c") -> Win.Cl"#,
            "ui::unity-editor::Win.SP -> Win.SP",
            "ui::unity-editor::Win.SG -> Win.SG",
            "ui::unity-editor::Win.Ep -> Win.Ep",
        ],
        &[
            "Imp.OnPreprocessTexture",
            "Imp.OnPostprocessAllAssets",
            "Win.CreateGUI",
            "Win.OnHierarchyChange",
            "Win.OnSelectionChange",
            "Win.OnInspectorUpdate",
            "Win.OnProjectChange",
            "Win.ModifierKeysChanged",
            "Drawer.CreatePropertyGUI",
            "Insp.CreateInspectorGUI",
        ],
        &[
            "Imp.Start",
            "Imp.OnPostprocessThing",
            "Win.Mine",
            "Look.OnPreprocessTexture",
            "Look.K",
        ],
    );
}

/// `IHostedLifecycleService`'s six methods, `ModelSnapshot.BuildModel` and,
/// a lifecycle root of the language, a finalizer.
#[test]
fn hosted_lifecycle_and_model_snapshots() {
    check(
        &[
            (
                "appmodel/H.cs",
                r##"using Microsoft.Extensions.Hosting;
public class Hx : IHostedLifecycleService { public Task StartAsync(CancellationToken c) => null; public Task StartingAsync(CancellationToken c) => null; public Task StartedAsync(CancellationToken c) => null; public Task StoppingAsync(CancellationToken c) => null; public Task StoppedAsync(CancellationToken c) => null; public Task StopAsync(CancellationToken c) => null; public void Spare() { } }
public class NotHost { public Task StartingAsync() => null; }
public class Fin { ~Fin() { Rel(); } void Rel() { } static Fin() { } void Zap() { } }
"##,
            ),
            (
                "appmodel/Snap.cs",
                r##"using Microsoft.EntityFrameworkCore.Infrastructure;
partial class DbSnap : ModelSnapshot { protected override void BuildModel(ModelBuilder b) { } void Spare() { } }
"##,
            ),
        ],
        &[],
        &[
            "Hx.StartAsync",
            "Hx.StartingAsync",
            "Hx.StartedAsync",
            "Hx.StoppingAsync",
            "Hx.StoppedAsync",
            "Hx.StopAsync",
            "DbSnap.BuildModel",
        ],
        &[
            "Hx.Spare",
            "NotHost.StartingAsync",
            "DbSnap.Spare",
            "Fin.Zap",
        ],
    );
}

/// Overrides of WPF, WinForms, MAUI and Avalonia's reactive bases, and
/// value converters; not a `Form` of a geometry library.
#[test]
fn desktop_and_mobile_overrides_and_converters() {
    check(
        &[
            (
                "wpf/App.xaml.cs",
                r##"using System.Windows;
using System.Windows.Data;
using System.Windows.Controls;
public partial class App : Application { protected override void OnStartup(StartupEventArgs e) { } protected override void OnExit(ExitEventArgs e) { } void Mine() { } }
public class Conv : IValueConverter { public object Convert(object v, Type t, object p, CultureInfo c) => null; public object ConvertBack(object v, Type t, object p, CultureInfo c) => null; public void Spare() { } }
public class Win : Window { protected override void OnClosed(EventArgs e) { } void OnLoad() { } }
"##,
            ),
            (
                "wpf/F.cs",
                r##"using System.Windows.Forms;
public class F1 : Form { protected override void OnPaint(PaintEventArgs e) { } protected override void OnLoad(EventArgs e) { } protected override void WndProc(ref Message m) { } void Mine() { } }
"##,
            ),
            (
                "wpf/L.cs",
                r##"using Geometry;
public class Shape : Form { protected void OnPaint(object o) { } public object Convert(object o) => null; }
public class Deg : IValueConverter { public object Convert(object o) => null; }
"##,
            ),
            (
                "maui/M.cs",
                r##"using Microsoft.Maui.Controls;
public partial class Home : ContentPage { protected override void OnAppearing() { } protected override void OnDisappearing() { } void Mine() { } }
public partial class App : Application { protected override void OnStart() { } protected override Window CreateWindow(IActivationState s) => null; protected override void OnSleep() { } protected override void OnResume() { } }
"##,
            ),
            (
                "avalonia/W.cs",
                r##"using Avalonia.ReactiveUI;
public partial class MW : ReactiveWindow<VM> { protected override void OnOpened(EventArgs e) { } void OnLoaded() { } void Mine() { } }
public partial class UC : ReactiveUserControl<VM> { protected override void OnKeyDown(KeyEventArgs e) { } }
"##,
            ),
        ],
        &[],
        &[
            "App.OnStartup",
            "App.OnExit",
            "Win.OnClosed",
            "Conv.Convert",
            "Conv.ConvertBack",
            "F1.OnPaint",
            "F1.OnLoad",
            "F1.WndProc",
            "Home.OnAppearing",
            "Home.OnDisappearing",
            "App.OnStart",
            "App.CreateWindow",
            "App.OnSleep",
            "App.OnResume",
            "MW.OnOpened",
            "UC.OnKeyDown",
        ],
        &[
            "App.Mine",
            "Win.OnLoad",
            "Conv.Spare",
            "F1.Mine",
            "Home.Mine",
            "Shape.OnPaint",
            "Shape.Convert",
            "Deg.Convert",
            "MW.OnLoaded",
            "MW.Mine",
        ],
    );
}

/// An underscore override with no declaration in the tree, whatever node
/// type the class derives; not one of a type of the tree, nor another
/// engine's.
#[test]
fn godot_virtuals_of_any_node_type() {
    check(
        &[
            (
                "godot/G.cs",
                r##"using Godot;
public partial class Hud : CanvasLayer { public override void _Ready() { } public override void _Process(double d) { } void _Mine() { } }
public partial class Mesh : MeshInstance3D { public override void _Ready() { } }
public partial class Sub : Hud { public override void _Ready() { } }
public class Loose { public void _Ready() { } }
public class VirtBase { public virtual void _Ready() { } }
public class VirtDer : VirtBase { public override void _Ready() { } }
"##,
            ),
            (
                "godot/N.cs",
                r##"using Engine;
public class Foreign : Thing { public override void _Ready() { } }
"##,
            ),
            (
                "godot/Own.cs",
                r##"namespace Tools { public class Sprite { public virtual void _Ready() { } } }
"##,
            ),
            (
                "godot/S.cs",
                r##"using Godot;
namespace Game { public partial class Hero : Sprite { public override void _Ready() { } } }
"##,
            ),
        ],
        &[],
        &[
            "Hud._Ready",
            "Hud._Process",
            "Mesh._Ready",
            "Game.Hero._Ready",
        ],
        &[
            "Hud._Mine",
            "Loose._Ready",
            "VirtBase._Ready",
            "VirtDer._Ready",
            "Foreign._Ready",
        ],
    );
}

/// `{x:Bind Go}` names a method of the page whatever its shape; a
/// `.razor.cs` beside its `.razor` is a component without saying so.
#[test]
fn compiled_bindings_and_component_code_behind() {
    check(
        &[
            (
                "markup/Main.xaml",
                r##"<Page><Button Click="{x:Bind Go}" Text="{x:Bind Title}"/><Button Click="{x:Bind Save, Mode=OneWay}"/><T V="{x:Bind Fmt(Name), Mode=OneWay}" Z="{Binding Plain}" Q="{x:Bind Vm.Deep}"/>
<B Click="{x:Bind local:Util.Stat}" Text="Go2"/></Page>
"##,
            ),
            (
                "markup/Main.xaml.cs",
                r##"using Windows.UI.Xaml.Controls;
namespace A;
public sealed partial class Main : Page { public string Title { get; set; } void Go() { } void Save() { } string Fmt(string s) => s; void Plain() { } void Go2() { } void Mine() { } void Stat() { } void Deep() { } }
"##,
            ),
            (
                "blazor/Counter.razor",
                r##"@page "/c"
<button @onclick="Inc">x</button>
"##,
            ),
            (
                "blazor/Counter.razor.cs",
                r##"namespace A.Pages;
public partial class Counter { protected override void OnInitialized() { } void Inc() { } void Mine() { } }
public class Aux { void OnInitialized() { } }
"##,
            ),
            (
                "blazor/Inh.razor",
                r##"@inherits MyBase
<p/>
"##,
            ),
            (
                "blazor/Inh.razor.cs",
                r##"namespace A.Pages;
public partial class Inh { protected void OnInitialized() { } }
"##,
            ),
            (
                "blazor/Lone.razor.cs",
                r##"namespace A.Pages;
public partial class Lone { protected void OnInitialized() { } }
"##,
            ),
        ],
        &[
            "ui::xaml::Click -> Main.Go",
            "ui::xaml::Click -> Main.Save",
            "ui::xaml::V -> Main.Fmt",
            "ui::razor::@onclick -> Counter.Inc",
        ],
        &["Counter.OnInitialized", "Inh.OnInitialized"],
        &[
            "Main.Go2",
            "Main.Plain",
            "Main.Deep",
            "Main.Stat",
            "Main.Mine",
            "Counter.Mine",
            "Aux.OnInitialized",
            "Lone.OnInitialized",
        ],
    );
}

/// The verbs no router owns (`Connect`, `Group`, `With`, `Match`): nothing
/// in a file importing none.
#[test]
fn go_router_verbs_need_the_routers_import() {
    check(
        &[
            (
                "gorouters/gin.go",
                r##"package a
import "github.com/gin-gonic/gin"
func setup(r *gin.Engine) { r.NoRoute(miss); r.NoMethod(badm); r.Match([]string{"GET"}, "/m", multi); r.Group("/g", auth) }
func miss(c *gin.Context) {}
func badm(c *gin.Context) {}
func multi(c *gin.Context) {}
func auth(c *gin.Context) {}
"##,
            ),
            (
                "gorouters/echo.go",
                r##"package a
import "github.com/labstack/echo/v4"
func esetup(e *echo.Echo) { e.CONNECT("/c", conn); e.TRACE("/t", tr); e.RouteNotFound("/*", nf); e.Match([]string{"GET"}, "/m", em); e.Pre(pre); e.Group("/g", gm) }
func conn(c echo.Context) error { return nil }
func tr(c echo.Context) error { return nil }
func nf(c echo.Context) error { return nil }
func em(c echo.Context) error { return nil }
func pre(n echo.HandlerFunc) echo.HandlerFunc { return n }
func gm(n echo.HandlerFunc) echo.HandlerFunc { return n }
"##,
            ),
            (
                "gorouters/fiber.go",
                r##"package a
import "github.com/gofiber/fiber/v2"
func fsetup(app *fiber.App) { app.Connect("/c", fconn); app.Trace("/t", ftr); app.Group("/g", fg) }
func fconn(c *fiber.Ctx) error { return nil }
func ftr(c *fiber.Ctx) error { return nil }
func fg(c *fiber.Ctx) error { return nil }
"##,
            ),
            (
                "gorouters/chi.go",
                r##"package a
import ("github.com/go-chi/chi/v5"; "net/http"; "log/slog")
func csetup(r chi.Router, logger *slog.Logger) { r.Connect("/c", cconn); r.Trace("/t", ctr); r.NotFound(cnf); r.MethodNotAllowed(cmna); r.MethodFunc("GET", "/f", cmf); r.With(cmw).Get("/w", cw); logger.With("k", helper); r.Group(func(r chi.Router) { r.Get("/in", cin) }); slog.With(helper2) }
func cconn(w http.ResponseWriter, r *http.Request) {}
func ctr(w http.ResponseWriter, r *http.Request) {}
func cnf(w http.ResponseWriter, r *http.Request) {}
func cmna(w http.ResponseWriter, r *http.Request) {}
func cmf(w http.ResponseWriter, r *http.Request) {}
func cw(w http.ResponseWriter, r *http.Request) {}
func cin(w http.ResponseWriter, r *http.Request) {}
func cmw(n http.Handler) http.Handler { return n }
func helper() {}
func helper2() {}
"##,
            ),
            (
                "gorouters/look.go",
                r##"package a
import "example.com/x/graph"
func look(g *graph.G, t *graph.Tracer) { g.Connect("/a", edge); g.Group("/x", bucket); t.Trace("/t", probe); g.NotFound(absent); g.With(opt); g.Match("/z", pat); g.Pre(pp) }
func edge() {}
func bucket() {}
func probe() {}
func absent() {}
func opt() {}
func pat() {}
func pp() {}
"##,
            ),
        ],
        &[
            r#"network::chi::connect("/c") -> a.cconn"#,
            r#"network::chi::trace("/t") -> a.ctr"#,
            "network::chi::a.cnf -> a.cnf",
            "network::chi::a.cmna -> a.cmna",
            r#"network::chi::methodfunc("/f") -> a.cmf"#,
            r#"network::chi::get("/w") -> a.cw"#,
            r#"network::chi::get("/in") -> a.cin"#,
            r#"network::chi::with("/w") -> a.cmw"#,
            r#"network::echo::connect("/c") -> a.conn"#,
            r#"network::echo::trace("/t") -> a.tr"#,
            r#"network::echo::routenotfound("/*") -> a.nf"#,
            r#"network::echo::match("/m") -> a.em"#,
            "network::echo::a.pre -> a.pre",
            r#"network::echo::group("/g") -> a.gm"#,
            r#"network::fiber::connect("/c") -> a.fconn"#,
            r#"network::fiber::trace("/t") -> a.ftr"#,
            r#"network::fiber::group("/g") -> a.fg"#,
            "network::gin::a.miss -> a.miss",
            "network::gin::a.badm -> a.badm",
            r#"network::gin::match("/m") -> a.multi"#,
            r#"network::gin::group("/g") -> a.auth"#,
        ],
        &[],
        &[],
    );
}

/// The `…WithOptions` forms, local activities, child workflows and the
/// handlers a workflow sets.
#[test]
fn temporal_options_children_queries_and_updates() {
    check(
        &[
            (
                "temporal/w.go",
                r##"package a
import ("go.temporal.io/sdk/worker"; "go.temporal.io/sdk/workflow"; "go.temporal.io/sdk/activity")
type Acts struct{}
func (a *Acts) Pay(ctx workflow.Context) error { return nil }
func (a *Acts) hidden() {}
func Setup(w worker.Worker) { w.RegisterWorkflowWithOptions(Flow, workflow.RegisterOptions{Name: "f"}); w.RegisterActivityWithOptions(Act, activity.RegisterOptions{}); w.RegisterActivityWithOptions(&Acts{}, activity.RegisterOptions{Name: "A_"}) }
func Flow(ctx workflow.Context) error {
	workflow.SetQueryHandler(ctx, "state", queryState)
	workflow.SetUpdateHandler(ctx, "u", onUpdate)
	workflow.SetUpdateHandlerWithOptions(ctx, "u2", onUpdate2, workflow.UpdateHandlerOptions{Validator: check})
	workflow.SetQueryHandlerWithOptions(ctx, "q2", query2, workflow.QueryHandlerOptions{})
	workflow.ExecuteLocalActivity(ctx, Local, 1)
	workflow.ExecuteChildWorkflow(ctx, Child, arg)
	return nil
}
func Act() error { return nil }
func Local(n int) error { return nil }
func Child(ctx workflow.Context) error { return nil }
func queryState() (string, error) { return "", nil }
func query2() (string, error) { return "", nil }
func onUpdate(ctx workflow.Context) error { return nil }
func onUpdate2(ctx workflow.Context) error { return nil }
func check() error { return nil }
func unused() {}
"##,
            ),
            (
                "temporal/look.go",
                r##"package a
import "example.com/x/store"
func l(s *store.S) { s.SetQueryHandler(nil, "x", mine); s.SetUpdateHandler(nil, "x", mine2) }
func mine() {}
func mine2() {}
"##,
            ),
        ],
        &[
            "queue::temporal::a.Acts.Pay -> a.Acts.Pay",
            "queue::temporal::a.Flow -> a.Flow",
            "queue::temporal::a.Act -> a.Act",
            "queue::temporal::a.Local -> a.Local",
            "queue::temporal::a.Child -> a.Child",
            r#"queue::temporal::setqueryhandler("state") -> a.queryState"#,
            r#"queue::temporal::setqueryhandlerwithoptions("q2") -> a.query2"#,
            r#"queue::temporal::setupdatehandler("u") -> a.onUpdate"#,
            r#"queue::temporal::setupdatehandlerwithoptions("u2") -> a.onUpdate2"#,
        ],
        &[],
        &[],
    );
}

/// `funcframework.Register…`, never another package's.
#[test]
fn funcframework_registrations_through_the_package() {
    check(
        &[(
            "gcp/main.go",
            r##"package main
import ("context"; "github.com/GoogleCloudPlatform/functions-framework-go/funcframework"; "example.com/reg")
func main() { funcframework.RegisterHTTPFunctionContext(context.Background(), "/", hello); funcframework.RegisterCloudEventFunctionContext(context.Background(), "/e", ev); funcframework.RegisterEventFunction("/o", old); funcframework.RegisterHTTPFunction("/h", hh); funcframework.RegisterEventFunctionContext(nil, "/ec", ec); reg.RegisterHTTPFunction("/z", other) }
func hello() {}
func ev() {}
func old() {}
func hh() {}
func ec() {}
func other() {}
"##,
        )],
        &[
            r#"network::gcp-functions::registerhttpfunctioncontext("/") -> main.hello"#,
            r#"network::gcp-functions::registercloudeventfunctioncontext("/e") -> main.ev"#,
            r#"network::gcp-functions::registereventfunction("/o") -> main.old"#,
            r#"network::gcp-functions::registerhttpfunction("/h") -> main.hh"#,
            r#"network::gcp-functions::registereventfunctioncontext("/ec") -> main.ec"#,
        ],
        &[],
        &[],
    );
}

/// `Schedule(s, cron.FuncJob(f))` and `Schedule(s, J{})`; another
/// scheduler's `Schedule` is its own.
#[test]
fn robfig_schedule_takes_jobs_with_no_route() {
    check(
        &[
            (
                "cron/c.go",
                r##"package c
import "github.com/robfig/cron/v3"
type J struct{}
func (J) Run() {}
func (J) Other() {}
func setup(c *cron.Cron, s cron.Schedule) { c.Schedule(s, cron.FuncJob(tick)); c.Schedule(s, J{}); c.Schedule(s, &J2{}); c.AddJob("@daily", cron.FuncJob(daily)); c.Schedule(s, cron.NewChain().Then(cron.FuncJob(chained))) ; c.Schedule(parse("x"), cron.FuncJob(t2)) }
type J2 struct{}
func (*J2) Run() {}
func parse(s string) cron.Schedule { return nil }
func tick() {}
func t2() {}
func daily() {}
func chained() {}
func unused() {}
"##,
            ),
            (
                "cron/look.go",
                r##"package c
import "example.com/x/sched"
func l(s *sched.S) { s.Schedule(nil, wrap(mine)); s.Schedule(nil, J3{}); s.Schedule(nil, mine2) }
type J3 struct{}
func (J3) Run() {}
func wrap(f func()) func() { return f }
func mine() {}
func mine2() {}
"##,
            ),
        ],
        &[
            "schedule::robfig-cron::c.J.Run -> c.J.Run",
            "schedule::robfig-cron::c.J2.Run -> c.J2.Run",
            "schedule::robfig-cron::c.tick -> c.tick",
            "schedule::robfig-cron::c.t2 -> c.t2",
            r#"schedule::robfig-cron::addjob("@daily") -> c.daily"#,
            "schedule::robfig-cron::c.chained -> c.chained",
        ],
        &[],
        &[],
    );
}

/// A name in a string is looked up as Unity does: `Invoke` on the calling
/// behaviour and what it inherits, `SendMessage` on any behaviour; never
/// a delegate's `Invoke`, a class that is no behaviour, or another
/// library's `SendMessage`.
#[test]
fn unity_calls_by_name_reach_the_behaviours_method() {
    let dir = tree(&[
        (
            "B.cs",
            r##"using UnityEngine;
public class Boat : MonoBehaviour {
  void Start() { InvokeRepeating("Tick", 0f, 1f); Invoke(nameof(Boom), 2f); StartCoroutine("Fade"); this.Invoke("Late", 1f); SendMessage("Hit", 3); other.BroadcastMessage("Heard"); Evt.Invoke("NotMe", 1); StopCoroutine("Stopped"); }
  void OnJointBreak(float f) { } void OnJointBreak2D(Joint2D j) { } void OnCanvasGroupChanged() { }
  void Tick() { } void Boom() { } IEnumerator Fade() { yield return null; } void Late() { } void Hit(int n) { } void NotMe() { } void Stopped() { } void Unused() { }
}
public class Ear : MonoBehaviour { void Heard() { } void Tick() { } }
public class Plain { void Heard() { } void Tick() { } void Go() { Invoke("Tick", 1f); } }
public class Base1 : MonoBehaviour { protected void Shared() { } }
public class Der : Base1 { void Update() { Invoke("Shared", 1f); } }
"##,
        ),
        (
            "L.cs",
            r##"using MyTools;
public class Look : AssetPostprocessor { void OnPreprocessTexture() { } [Shortcut] void K() { } }
public class Bus { void Go() { SendMessage("Heard"); Invoke("Do", 1); } void Do() { } void SendMessage(string s) { } }
"##,
        ),
    ]);
    let mut got: Vec<String> = edges(dir.path())
        .into_iter()
        .filter(|(s, _, _)| !s.starts_with('<'))
        .map(|(s, d, c)| format!("{s} -> {d} {c}"))
        .collect();
    got.retain(|e| !e.contains("Bus."));
    got.sort();
    let want = [
        "Boat.Start -> Boat.Boom low",
        "Boat.Start -> Boat.Fade low",
        "Boat.Start -> Boat.Hit low",
        "Boat.Start -> Boat.Late low",
        "Boat.Start -> Boat.Tick low",
        "Boat.Start -> Ear.Heard low",
        "Der.Update -> Base1.Shared low",
    ];
    assert_eq!(got, want);
}

/// A base or an attribute the tree declares under the framework's name is
/// the tree's, though the file imports the framework; one that derives the
/// framework's is the framework's.
#[test]
fn a_type_of_the_tree_under_a_frameworks_name_is_its_own() {
    let dir = tree(&[
        (
            "Own.cs",
            "namespace Shop;\npublic interface IMiddleware { Task InvokeAsync(object o); }\n\
             public class HttpGetAttribute : System.Attribute { }\n",
        ),
        (
            "Use.cs",
            "using Microsoft.AspNetCore.Http;\nusing Microsoft.AspNetCore.Mvc;\n\
             namespace Shop;\npublic class Step : IMiddleware { public Task InvokeAsync(object o) => null; }\n\
             public class Plain { [HttpGet] public void Read() { } }\n",
        ),
        (
            "Base.cs",
            "using Microsoft.AspNetCore.Mvc;\nnamespace Web;\n\
             public abstract class Controller : Microsoft.AspNetCore.Mvc.Controller { }\n\
             public class Home : Controller { public void Index() { } }\n",
        ),
    ]);
    let got: Vec<String> = entries(dir.path()).into_iter().collect();
    assert_eq!(got, ["network::aspnet-mvc::Home.Index -> Home.Index"]);
}

/// Go's encoders: an appender by its result, never a text buffer's
/// `AppendText(string)`.
#[test]
fn go_encoding_appenders_are_told_by_their_result() {
    let dir = tree(&[
        ("go.mod", "module ex.com/e\n\ngo 1.24\n"),
        (
            "e.go",
            r##"package e
import "encoding"
type T struct{}
func (t T) AppendText(b []byte) ([]byte, error) { return b, nil }
func (t T) AppendBinary(b []byte) ([]byte, error) { return b, nil }
func (t *T) AppendOther(b []byte) {}
func (t *T) UnmarshalTOML(v any) error { return nil }
func (t *T) MarshalBSON() ([]byte, error) { return nil, nil }
var _ encoding.TextMarshaler
"##,
        ),
        (
            "buf.go",
            "package e\n\ntype Buf struct{}\n\nfunc (b *Buf) AppendText(s string) {}\n",
        ),
    ]);
    let got = roots(dir.path());
    for r in ["AppendText", "AppendBinary", "UnmarshalTOML", "MarshalBSON"] {
        assert!(got.contains(&format!("e.T.{r}")), "{r}: {got:?}");
    }
    assert!(!got.contains("e.T.AppendOther"), "{got:?}");
    assert!(!got.contains("e.Buf.AppendText"), "{got:?}");
}

/// What a finalizer calls is live.
#[test]
fn a_finalizer_is_a_root() {
    let dir = tree(&[(
        "H.cs",
        r##"using Microsoft.Extensions.Hosting;
public class Hx : IHostedLifecycleService { public Task StartAsync(CancellationToken c) => null; public Task StartingAsync(CancellationToken c) => null; public Task StartedAsync(CancellationToken c) => null; public Task StoppingAsync(CancellationToken c) => null; public Task StoppedAsync(CancellationToken c) => null; public Task StopAsync(CancellationToken c) => null; public void Spare() { } }
public class NotHost { public Task StartingAsync() => null; }
public class Fin { ~Fin() { Rel(); } void Rel() { } static Fin() { } void Zap() { } }
"##,
    )]);
    let got = roots(dir.path());
    assert!(got.contains("Fin.~Fin"), "{got:?}");
    assert!(!got.contains("Fin.Zap"), "{got:?}");
}

/// Two projects each with a `Startup`: `UseStartup<Startup>()` names the
/// one beside it.
#[test]
fn a_startup_class_of_several_is_the_one_beside_the_call() {
    let startup =
        "namespace N;\npublic class Startup { public void Configure(object app) { } }\n";
    let program = "using Microsoft.AspNetCore.Hosting;\nnamespace N;\n\
                   class Program { static void Main() { b.UseStartup<Startup>(); } }\n";
    let dir = tree(&[
        ("one/Startup.cs", startup),
        ("one/Program.cs", program),
        ("two/Startup.cs", startup),
    ]);
    let args = ["--dead-code", "--no-graph", "--dead-code-format", "json"];
    let doc = json(dir.path(), &args);
    let dead: Vec<&str> = doc["findings"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|f| f["path"].as_str())
        .collect();
    assert_eq!(dead.len(), 1, "{dead:?}");
    assert!(dead[0].ends_with("two/Startup.cs"), "{dead:?}");
}

/// `r.Match(methods, "/x", func(…) {…})`: the path is the route though it
/// comes second, for a closure as for a name.
#[test]
fn a_gin_match_closure_is_entered_under_its_path() {
    let dir = tree(&[
        ("go.mod", "module ex.com/a\n\ngo 1.22\n"),
        (
            "a.go",
            "package a\n\nimport \"github.com/gin-gonic/gin\"\n\n\
             func A(r *gin.RouterGroup) {\n\
             \tr.Match(Methods, \"/x\", func(c *gin.Context) {})\n\
             \tr.Match([]string{\"GET\"}, \"/y\", func(c *gin.Context) {})\n}\n",
        ),
    ]);
    let got: Vec<String> = entries(dir.path()).into_iter().collect();
    assert_eq!(
        got,
        [
            r#"network::gin::match("/x") -> a.handler_at_6"#,
            r#"network::gin::match("/y") -> a.handler_at_7"#,
        ]
    );
}
