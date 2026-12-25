//! Calls everyday Objective-C, Bash, PowerShell, Groovy and Elixir write:
//! an instance call a subclass can take over, a command substitution, a
//! file included through a variable, a scoped function name, a module's
//! exports, a property read of a Java getter, a `use`d module.

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::Path;

use assert_cmd::prelude::*;
use std::process::Command;
use tempfile::TempDir;

/// The JSON `args` print over `files`.
pub(crate) fn run(files: &[(&str, &str)], args: &[&str]) -> serde_json::Value {
    let dir = TempDir::new().unwrap();
    for (rel, body) in files {
        let p = dir.path().join(rel);
        fs::create_dir_all(p.parent().unwrap_or(Path::new("."))).unwrap();
        fs::write(p, body).unwrap();
    }
    let out = Command::cargo_bin("cgg")
        .expect("cgg binary")
        .args(["--jobs", "1"])
        .args(args)
        .arg(dir.path())
        .assert()
        .success();
    serde_json::from_slice(&out.get_output().stdout).expect("json")
}

/// Every edge as `caller -> callee confidence`, `::` written as `.`.
pub(crate) fn edges(files: &[(&str, &str)]) -> BTreeSet<String> {
    let doc = run(files, &["-t", "json", "--no-entry-nodes"]);
    let name = |id: &serde_json::Value| -> String {
        doc["callables"][id.as_str().unwrap_or_default()]["qualified_name"]
            .as_str()
            .unwrap_or_default()
            .replace("::", ".")
    };
    doc["edges"]
        .as_array()
        .unwrap()
        .iter()
        .map(|e| {
            format!(
                "{} -> {} {}",
                name(&e["src"]),
                name(&e["dst"]),
                e["confidence"].as_str().unwrap_or_default()
            )
        })
        .collect()
}

/// Dead findings: qualified name (`::` as `.`) to confidence.
pub(crate) fn dead(files: &[(&str, &str)]) -> BTreeMap<String, String> {
    let doc = run(
        files,
        &[
            "--dead-code",
            "--no-graph",
            "--dead-code-format",
            "json",
            "--dead-code-confidence",
            "low",
        ],
    );
    doc["findings"]
        .as_array()
        .unwrap()
        .iter()
        .map(|f| {
            (
                f["qualified_name"]
                    .as_str()
                    .unwrap_or_default()
                    .replace("::", "."),
                f["confidence"].as_str().unwrap_or_default().to_string(),
            )
        })
        .collect()
}

#[track_caller]
fn has(es: &BTreeSet<String>, want: &[&str]) {
    for w in want {
        assert!(es.contains(*w), "missing `{w}`: {es:#?}");
    }
}

#[track_caller]
fn lacks(es: &BTreeSet<String>, prefix: &str) {
    assert!(!es.iter().any(|e| e.starts_with(prefix)), "{es:#?}");
}

const OBJC: &[(&str, &str)] = &[
    ("A.h", "@interface A : NSObject\n- (void)m;\n@end\n"),
    (
        "A.m",
        "#import \"A.h\"\n@implementation A\n- (void)m {}\n\
         - (void)key:(int)a one:(int)b {}\n- (void)solo {}\n\
         - (void)c { [self m]; [self key:1 one:2]; [self solo]; }\n\
         + (void)k { [self k2]; }\n+ (void)k2 {}\n@end\n",
    ),
    ("B.h", "#import \"A.h\"\n@interface B : A\n@end\n"),
    (
        "B.m",
        "#import \"B.h\"\n@implementation B\n- (void)m {}\n\
         - (void)key:(int)a two:(int)b {}\n+ (void)k2 {}\n@end\n",
    ),
];

#[test]
fn objc_self_call_is_open_to_a_subclass_override() {
    let es = edges(OBJC);
    has(
        &es,
        &[
            "A.c -> A.m medium",
            "A.c -> B.m medium",
            "A.k -> A.k2 medium",
            "A.k -> B.k2 medium",
            "A.c -> A.solo high",
            // `key:two:` is another selector, not an override.
            "A.c -> A.key high",
        ],
    );
    lacks(&es, "A.c -> B.key");
}

#[test]
fn instance_calls_of_other_class_languages_are_open_too() {
    has(
        &edges(&[(
            "a.ps1",
            "class A {\n [void] M() { }\n [void] N() { }\n \
             [void] C() { $this.M(); $this.N() }\n}\n\
             class B : A {\n [void] M() { }\n}\n",
        )]),
        &["A.C -> A.M medium", "A.C -> B.M medium", "A.C -> A.N high"],
    );
    let es = edges(&[
        (
            "P/A.pm",
            "package P::A;\nsub m { }\nsub n { }\n\
             sub c { my $self = shift; $self->m(); $self->n(); }\n1;\n",
        ),
        (
            "P/B.pm",
            "package P::B;\nuse parent 'P::A';\nsub m { }\n1;\n",
        ),
        // Another package named `A`: its subclass overrides nothing of P::A.
        ("Q/A.pm", "package Q::A;\nsub x { }\n1;\n"),
        (
            "Q/C.pm",
            "package Q::C;\nuse parent 'Q::A';\nsub n { }\n1;\n",
        ),
    ]);
    has(
        &es,
        &[
            "P.A.c -> P.A.m medium",
            "P.A.c -> P.B.m medium",
            "P.A.c -> P.A.n high",
        ],
    );
    lacks(&es, "P.A.c -> Q");
    has(
        &edges(&[(
            "a.fs",
            "module X\ntype A() =\n  abstract member M: unit -> unit\n  \
             default this.M() = ()\n  member this.N() = ()\n  \
             member this.C() = this.M(); this.N()\n\
             type B() =\n  inherit A()\n  override this.M() = ()\n",
        )]),
        &["A.C -> A.M medium", "A.C -> B.M medium", "A.C -> A.N high"],
    );
}

#[test]
fn objc_entry_rules_read_the_class_and_the_selector() {
    let doc = run(
        &[
            (
                "Base.h",
                "#import <XCTest/XCTest.h>\n@interface Base : XCTestCase\n@end\n",
            ),
            (
                "FooTests.m",
                "#import <XCTest/XCTest.h>\n#import \"Base.h\"\n\
                 @interface Helper : NSObject\n@end\n\
                 @implementation Helper\n- (void)testLike {}\n@end\n\
                 @interface FooTests : Base\n@end\n\
                 @implementation FooTests\n- (void)testReal {}\n@end\n\
                 @implementation Unseen\n- (void)testUnknown {}\n@end\n",
            ),
        ],
        &["-t", "json"],
    );
    let entered: BTreeSet<&str> = doc["edges"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|e| e["resolver"] == "framework-entry")
        .filter_map(|e| doc["callables"][e["dst"].as_str()?]["qualified_name"].as_str())
        .collect();
    assert_eq!(
        entered,
        BTreeSet::from(["FooTests::testReal", "Unseen::testUnknown"])
    );

    // A delegate message carries its sender; `- tableView` is a getter.
    let d = dead(&[(
        "V.m",
        "#import <UIKit/UIKit.h>\n@interface V : UIViewController\n@end\n\
         @implementation V\n- (UITableView *)tableView { return 0; }\n\
         - (int)webView:(id)w didFail:(int)e { return 0; }\n@end\n",
    )]);
    assert!(d.contains_key("V.tableView"), "{d:?}");
    assert!(!d.contains_key("V.webView"), "{d:?}");
}

/// A user rule's `base_types` reaches an Objective-C class through the
/// superclass and the protocols its header writes.
#[test]
fn objc_classes_carry_bases_and_protocols_for_rules() {
    let dir = TempDir::new().unwrap();
    for (name, body) in [
        ("P.h", "@interface P : Host <Pluggable>\n@end\n"),
        (
            "P.m",
            "#import <Host/Host.h>\n#import \"P.h\"\n@implementation P\n- (void)start {}\n@end\n",
        ),
        (
            "Q.m",
            "#import <Host/Host.h>\n@interface Q : NSObject\n@end\n@implementation Q\n- (void)start {}\n@end\n",
        ),
        (
            "cgg-deadcode.toml",
            "[[framework]]\nid = \"host\"\nlanguage = \"objc\"\ndetect = [\"<Host\"]\nbase_types = [\"Pluggable\"]\nmethods = [\"start\"]\n",
        ),
    ] {
        fs::write(dir.path().join(name), body).unwrap();
    }
    let out = Command::cargo_bin("cgg")
        .unwrap()
        .args(["-t", "json", "--jobs", "1"])
        .arg(dir.path())
        .assert()
        .success();
    let text = String::from_utf8_lossy(&out.get_output().stdout).into_owned();
    let doc: serde_json::Value = serde_json::from_str(&text).unwrap();
    let to: Vec<&str> = doc["edges"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|e| doc["callables"][e["dst"].as_str()?]["qualified_name"].as_str())
        .collect();
    assert_eq!(to, ["P::start"]);
}

#[test]
fn bash_calls_in_substitutions_and_sources_through_variables() {
    let es = edges(&[
        (
            "main.sh",
            "DIR=\"$(cd \"$(dirname \"${BASH_SOURCE[0]}\")\" && pwd)\"\n\
             source \"$DIR/lib/own.sh\"\n. \"${ROOT}/lib/any.sh\"\n\
             run() { echo \"$(cap)\"; local x=$(cap2); own_fn; any_fn; }\n\
             cap() { :; }\ncap2() { :; }\n",
        ),
        ("lib/own.sh", "own_fn() { :; }\n"),
        ("lib/any.sh", "any_fn() { :; }\n"),
        ("other/own.sh", "own_fn() { :; }\n"),
        ("other/any.sh", "any_fn() { :; }\n"),
    ]);
    assert_eq!(
        es,
        BTreeSet::from(
            [
                "run -> cap high",
                "run -> cap2 high",
                // The file's own directory: exact.
                "run -> own_fn high",
                // An unknown directory: the nearest file ending so.
                "run -> any_fn medium",
            ]
            .map(String::from)
        )
    );
}

#[test]
fn bash_function_of_an_unseen_source_binds_only_a_unique_shell_name() {
    let es = edges(&[
        ("plugin.sh", "plug_add() { _debug x; deploy; twin_fn; }\n"),
        (
            "host.sh",
            "_debug() { :; }\ndeploy() { :; }\ntwin_fn() { :; }\n",
        ),
        ("copy.sh", "twin_fn() { :; }\n"),
    ]);
    assert_eq!(
        es,
        BTreeSet::from(["plug_add -> _debug medium".to_string()])
    );
}

#[test]
fn bash_builtin_handlers_are_roots() {
    let d = dead(&[(
        "a.sh",
        "on_exit() { :; }\nclean() { :; }\n_comp() { :; }\nwid() { :; }\n\
         unused() { :; }\n\
         f() { trap on_exit EXIT; }\nf\ntrap 'clean; exit 1' INT\n\
         complete -F _comp cmd\nbind -x '\"\\C-r\": wid'\n",
    )]);
    assert_eq!(d.keys().collect::<Vec<_>>(), vec!["unused"]);
}

/// R's `source()` of a computed path.
#[test]
fn r_source_of_a_computed_path() {
    let es = edges(&[
        (
            "app.R",
            "source(file.path(root, \"R\", \"x.R\"))\ngo <- function() { helper_x() }\n",
        ),
        ("R/x.R", "helper_x <- function() 1\n"),
        ("old/x.R", "helper_x <- function() 2\n"),
    ]);
    assert_eq!(es, BTreeSet::from(["go -> helper_x medium".to_string()]));
}

const PS_MODULE: &[(&str, &str)] = &[
    (
        "M.psd1",
        "@{ RootModule = 'M.psm1'\n FunctionsToExport = @('Get-A', 'set-*')\n \
         AliasesToExport = 'Remove-C' }\n",
    ),
    ("M.psm1", ". \"$PSScriptRoot\\Public\\A.ps1\"\n"),
    (
        "Public/A.ps1",
        "function Get-A { Get-P }\nfunction Set-B { Get-L; script:Get-L }\n\
         function Remove-C { }\nfunction script:Get-L { }\n",
    ),
    ("Private/P.ps1", "function Get-P { }\n"),
    ("tools/P.ps1", "function Get-Q { }\n"),
    ("old/tools/P.ps1", "function Get-Q { }\n"),
    (
        "tools/run.ps1",
        "$here = Split-Path -parent $MyInvocation.MyCommand.Definition\n\
         . $here\\P.ps1\nfunction Go { Get-Q; Mock-X }\n",
    ),
    ("tests/A.Tests.ps1", "function Mock-X { }\n"),
];

#[test]
fn powershell_scoped_names_and_dot_sources() {
    assert_eq!(
        edges(PS_MODULE),
        BTreeSet::from(
            [
                "Set-B -> Get-L high",
                // Another script of the module, sourced elsewhere.
                "Get-A -> Get-P medium",
                "Go -> Get-Q high",
            ]
            .map(String::from)
        )
    );
}

#[test]
fn powershell_manifest_exports_are_roots() {
    let d = dead(PS_MODULE);
    for live in ["Get-A", "Set-B", "Get-P", "Get-L"] {
        assert!(!d.contains_key(live), "{live}: {d:?}");
    }
    assert!(d.contains_key("Remove-C"), "{d:?}");
    // The manifest speaks for its own directory only, and `*` for nothing.
    let d = dead(&[
        ("m/M.psd1", "@{ FunctionsToExport = 'Get-A' }\n"),
        ("x/x.ps1", "function Get-A { }\n"),
        ("n/N.psd1", "@{ FunctionsToExport = '*' }\n"),
        ("n/n.ps1", "function Get-N { }\n"),
    ]);
    assert_eq!(d.keys().collect::<Vec<_>>(), vec!["Get-A", "Get-N"]);
}

const JVM: &[(&str, &str)] = &[
    (
        "a/b/Tool.java",
        "package a.b;\npublic class Tool {\n  public Tool() {}\n  public void run() {}\n  \
         String getName() { return \"\"; }\n  int getSize() { return 0; }\n  \
         static Tool make() { return null; }\n}\n",
    ),
    (
        "a/b/Sub.java",
        "package a.b;\npublic class Sub extends Tool { void own() {} }\n",
    ),
    (
        "g/Use.groovy",
        "package g\nimport a.b.Sub\nimport a.b.Tool as T\nimport org.ext.Widget\n\
         class Use {\n  T field\n  def one() { T t = new T(); t.run(); t.name }\n  \
         def two() { field.run() }\n  def three() { T.make() }\n  \
         def four(Sub s) { s.run(); s.own() }\n  \
         def five() { Widget w = new Widget(); w.run() }\n}\n",
    ),
    (
        "g/Other.groovy",
        "package g\nclass Other { def run() {} }\n",
    ),
    ("k/Base.kt", "package k\nopen class Base { fun kf() {} }\n"),
    (
        "k/K.kt",
        "package k\nimport a.b.*\nclass K { fun go(t: Tool) { t.run(); Sub() } }\n",
    ),
    (
        "k/J.java",
        "package k;\nclass J extends Base { void go(g.Other o) { o.run(); kf(); }\n  void kf() { super.kf(); } }\n",
    ),
];

#[test]
fn jvm_calls_cross_languages() {
    assert_eq!(
        edges(JVM),
        BTreeSet::from(
            [
                "g.Use.one -> a.b.Tool.Tool high",
                "g.Use.one -> a.b.Tool.run high",
                "g.Use.two -> a.b.Tool.run high",
                "g.Use.three -> a.b.Tool.make high",
                "g.Use.four -> a.b.Tool.run high",
                "g.Use.four -> a.b.Sub.own high",
                "k.K.go -> a.b.Tool.run high",
                "k.J.go -> g.Other.run high",
                "k.J.kf -> k.Base.kf high",
                "k.J.go -> k.J.kf high",
            ]
            .map(String::from)
        )
    );
}

#[test]
fn groovy_property_read_caps_a_java_getter() {
    let d = dead(JVM);
    assert_eq!(
        d.get("a.b.Tool.getName").map(String::as_str),
        Some("medium")
    );
    assert_eq!(d.get("a.b.Tool.getSize").map(String::as_str), Some("high"));
}

#[test]
fn jvm_package_imports_bind_like_named_ones() {
    for (ext, open, unit) in [
        (
            "java",
            "public class Tool { public Tool() {} public void run() {} }",
            ";",
        ),
        ("groovy", "class Tool { Tool() {}\n void run() {} }", ""),
    ] {
        let tool = |p: &str| format!("package {p}{unit}\n{open}\n");
        let user = format!(
            "package b{unit}\nimport a.*{unit}\nclass Use {{ void w(Tool t) {{ t.run(); \
             new Tool(); }} }}\n"
        );
        let (a, c) = (tool("a"), tool("c"));
        let files = [
            (format!("a/Tool.{ext}"), a),
            (format!("c/Tool.{ext}"), c),
            (format!("b/Use.{ext}"), user),
        ];
        let files: Vec<(&str, &str)> = files
            .iter()
            .map(|(p, s)| (p.as_str(), s.as_str()))
            .collect();
        assert_eq!(
            edges(&files),
            BTreeSet::from(
                ["b.Use.w -> a.Tool.run high", "b.Use.w -> a.Tool.Tool high"]
                    .map(String::from)
            ),
            "{ext}"
        );
    }
    // Two packages declaring the name settle nothing.
    let e = edges(&[
        (
            "a/Tool.java",
            "package a;\npublic class Tool { public void run() {} }\n",
        ),
        (
            "c/Tool.java",
            "package c;\npublic class Tool { public void run() {} }\n",
        ),
        (
            "b/Use.java",
            "package b;\nimport a.*;\nimport c.*;\n\
             class Use { void w(Tool t) { t.run(); } }\n",
        ),
    ]);
    assert!(e.iter().all(|x| x.ends_with("medium")), "{e:?}");
}

const ELIXIR_USE: &[(&str, &str)] = &[
    (
        "web.ex",
        "defmodule MyWeb do\n  def controller do\n    1\n  end\n  def unused, do: 1\n  \
         defmacro __using__(which) when is_atom(which) do\n    \
         apply(__MODULE__, which, [])\n  end\nend\n",
    ),
    (
        "schema.ex",
        "defmodule App.Schema do\n  defmacro __using__(_) do\n    quote do\n      \
         use App.Base\n    end\n  end\n  def plain, do: 1\nend\n\
         defmodule App.Base do\n  defmacro __using__(_), do: 1\nend\n",
    ),
    (
        "page.ex",
        "defmodule App.Page do\n  alias App.Schema\n  use MyWeb, :controller\n  \
         use Schema, :plain\n  use GenServer\nend\n",
    ),
];

#[test]
fn elixir_remote_call_is_not_the_nested_modules_own() {
    let e = edges(&[
        (
            "live.ex",
            "defmodule MyWeb.Page do\n  def go(x), do: MyWeb.f(x)\n  \
             def own(x), do: MyWeb.Page.f(x)\n  def f(x), do: x\nend\n",
        ),
        ("web.ex", "defmodule MyWeb do\n  def f(x), do: x\nend\n"),
    ]);
    assert_eq!(
        e,
        BTreeSet::from(
            [
                "MyWeb.Page.go -> MyWeb.f high",
                "MyWeb.Page.own -> MyWeb.Page.f high",
            ]
            .map(String::from)
        )
    );
}

#[test]
fn elixir_use_calls_the_using_macro() {
    assert_eq!(
        edges(ELIXIR_USE),
        BTreeSet::from(
            ["App.Schema.__using__ -> App.Base.__using__ high"].map(String::from)
        )
    );
    // `plain` is no call: that `__using__` never applies its argument.
    assert_eq!(
        dead(ELIXIR_USE).keys().collect::<Vec<_>>(),
        vec!["App.Schema.plain", "MyWeb.unused"]
    );
}
