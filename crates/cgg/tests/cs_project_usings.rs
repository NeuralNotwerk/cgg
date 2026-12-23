//! C# `using`s a project declares for all its files: `global using` in
//! every form, `<Using>` items, and the SDK's implicit namespaces. Each
//! reaches every file of its project and no file of another one.

use std::collections::BTreeSet;
use std::fs;
use std::path::Path;

use cgg::{RunOptions, analyze};

const TOOLS: (&str, &str) = (
    "lib/T.cs",
    "namespace N { public static class T { public static void Go() {} } }\n",
);
const USER: &str = "class U { void C() { Go(); } }\n";

fn tree(files: &[(&str, &str)]) -> tempfile::TempDir {
    let td = tempfile::TempDir::new().unwrap();
    for (name, body) in files {
        let p = td.path().join(name);
        fs::create_dir_all(p.parent().unwrap()).unwrap();
        fs::write(&p, body).unwrap();
    }
    td
}

/// `(caller file, callee, confidence)` of every call edge.
fn edges_of(root: &Path) -> BTreeSet<(String, String, String)> {
    let g = analyze(&RunOptions::new(vec![root.to_path_buf()]))
        .expect("analyze")
        .graph;
    g.edges
        .iter()
        .filter_map(|e| {
            let s = g.callables.get(&e.src)?;
            let d = g.callables.get(&e.dst)?;
            let file = g.files.get(&s.file)?;
            Some((
                file.path_below_root().into_owned(),
                d.qualified_name.clone(),
                format!("{:?}", e.confidence).to_lowercase(),
            ))
        })
        .collect()
}

fn edges(files: &[(&str, &str)]) -> BTreeSet<(String, String, String)> {
    edges_of(tree(files).path())
}

fn edge(file: &str, callee: &str) -> (String, String, String) {
    (file.into(), callee.into(), "high".into())
}

/// The framework coverage the run reports, one `id` per detected rule.
fn detected(files: &[(&str, &str)]) -> String {
    let td = tree(files);
    let out = assert_cmd::Command::cargo_bin("cgg")
        .unwrap()
        .args(["--jobs", "1"])
        .arg(td.path())
        .output()
        .unwrap();
    String::from_utf8_lossy(&out.stderr).into_owned()
}

#[test]
fn a_static_global_using_opens_the_type_in_every_file_of_its_project() {
    for directive in [
        "global using static N.T;",
        "global  using static global::N.T ;",
        "// header\n#nullable enable\nglobal using System;\nglobal using static N.T;",
    ] {
        let es = edges(&[TOOLS, ("app/G.cs", directive), ("app/U.cs", USER)]);
        assert!(
            es.contains(&edge("app/U.cs", "N.T.Go")),
            "{directive}: {es:?}"
        );
    }
}

#[test]
fn a_static_using_reaches_a_type_of_a_file_scoped_namespace() {
    let scoped = "namespace N;\npublic static class T { public static void Go() {} }\n";
    for (g, u) in [
        ("global using static N.T;", USER.to_string()),
        ("", format!("using static N.T;\n{USER}")),
    ] {
        let es = edges(&[("T.cs", scoped), ("G.cs", g), ("U.cs", &u)]);
        assert!(es.contains(&edge("U.cs", "T.Go")), "{es:?}");
    }
    // Another namespace's `T`: not the one named.
    let es = edges(&[
        (
            "T.cs",
            "namespace M;\npublic static class T { public static void Go() {} }\n",
        ),
        ("U.cs", &format!("using static N.T;\n{USER}")),
    ]);
    assert!(es.is_empty(), "{es:?}");
}

#[test]
fn a_global_using_stops_at_its_project() {
    let files = [
        TOOLS,
        ("a/A.csproj", "<Project Sdk=\"Microsoft.NET.Sdk\"/>"),
        ("a/Properties/G.cs", "global using static N.T;"),
        ("a/x/U.cs", USER),
        ("b/B.csproj", "<Project Sdk=\"Microsoft.NET.Sdk\"/>"),
        ("b/U.cs", USER),
        ("c/U.cs", USER),
    ];
    assert_eq!(edges(&files), BTreeSet::from([edge("a/x/U.cs", "N.T.Go")]));
    // A namespace too: `b` sees no `Acme.Util`, so its `Path` is not that.
    let user = "class V { void C() { Path.Join2(); } }\n";
    let es = edges(&[
        (
            "lib/P.cs",
            "namespace Acme.Util { public static class Path { public static void Join2() {} } }\n",
        ),
        ("a/A.csproj", "<Project/>"),
        ("a/G.cs", "global using Acme.Util;"),
        ("a/V.cs", user),
        ("b/B.csproj", "<Project/>"),
        ("b/V.cs", user),
    ]);
    assert_eq!(es, BTreeSet::from([edge("a/V.cs", "Acme.Util.Path.Join2")]));
}

#[test]
fn project_files_declare_usings() {
    let project =
        "<Project Sdk=\"Microsoft.NET.Sdk\">\n<ItemGroup>%</ItemGroup></Project>";
    let case = |item: &str, props: &str, extra: (&str, &str)| {
        edges(&[
            TOOLS,
            ("src/app/App.csproj", &project.replace('%', item)),
            ("src/app/U.cs", USER),
            ("Directory.Build.props", props),
            extra,
        ])
    };
    let none = ("src/none.txt", "");
    let want = edge("src/app/U.cs", "N.T.Go");
    let using = "<Using Include=\"N.T\" Static=\"true\" />";
    let props = format!("<Project><ItemGroup>{using}</ItemGroup></Project>");
    assert!(case(using, "<Project/>", none).contains(&want));
    assert!(case("", &props, none).contains(&want));
    // Commented out, removed again, or not static.
    assert!(case(&format!("<!-- {using} -->"), "<Project/>", none).is_empty());
    assert!(case("<Using Remove=\"N.T\" />", &props, none).is_empty());
    assert!(case("<Using Include=\"N.T\" />", "<Project/>", none).is_empty());
    // A nearer props file replaces the one above, unless it imports it.
    let near = "src/Directory.Build.props";
    assert!(case("", &props, (near, "<Project/>")).is_empty());
    let chained = "<Project><Import Project=\"$([MSBuild]::GetPathOfFileAbove('Directory.Build.props', '$(MSBuildThisFileDirectory)../'))\" /></Project>";
    assert!(case("", &props, (near, chained)).contains(&want));
    // A source file linked in from another directory.
    let link = "<Compile Include=\"..\\shared\\G.cs\" Link=\"G.cs\" />";
    let shared = ("src/shared/G.cs", "global using static N.T;");
    assert!(case(link, "<Project/>", shared).contains(&want));
    assert!(case("", "<Project/>", shared).is_empty());
}

#[test]
fn a_project_file_the_walk_did_not_admit_is_not_read() {
    let td = tree(&[
        ("repo/lib/T.cs", TOOLS.1),
        ("repo/app/U.cs", USER),
        (
            "Directory.Build.props",
            "<Project><ItemGroup><Using Include=\"N.T\" Static=\"true\"/></ItemGroup></Project>",
        ),
        ("repo/app/App.csproj", "<Project/>"),
    ]);
    assert!(edges_of(&td.path().join("repo")).is_empty());
    assert!(!edges_of(td.path()).is_empty());
}

#[test]
fn a_projects_usings_are_framework_evidence() {
    let api = "app.MapGet(\"/x\", H.Get);\nstatic class H { public static string Get() => \"\"; }\n";
    let program = ("web/Program.cs", api);
    let web = |implicit: &str| {
        format!(
            "<Project Sdk=\"Microsoft.NET.Sdk.Web\"><PropertyGroup>\
             <ImplicitUsings>{implicit}</ImplicitUsings></PropertyGroup></Project>"
        )
    };
    let on = detected(&[("web/Web.csproj", &web("enable")), program]);
    assert!(on.contains("aspnet-minimal"), "{on}");
    let off = detected(&[("web/Web.csproj", &web("disable")), program]);
    assert!(!off.contains("aspnet-minimal"), "{off}");
    // The host it builds names it, with no project file in sight.
    let built =
        format!("var app = WebApplication.CreateSlimBuilder(args).Build();\n{api}");
    let named = detected(&[("Program.cs", &built)]);
    assert!(named.contains("aspnet-minimal"), "{named}");
    let other = built.replace("WebApplication", "ReportWriter");
    let unrelated = detected(&[("Program.cs", &other)]);
    assert!(!unrelated.contains("aspnet-minimal"), "{unrelated}");

    let tests = (
        "t/A.cs",
        "public class A { [Fact] public void Works() {} }\n",
    );
    for global in [
        ("t/Usings.cs", "global using Xunit;"),
        (
            "t/t.csproj",
            "<Project><ItemGroup><Using Include=\"Xunit\"/></ItemGroup></Project>",
        ),
    ] {
        let err = detected(&[global, tests]);
        assert!(err.contains("xunit (test, 1 entry)"), "{global:?}: {err}");
    }
}

/// The library-gated side channels read a file's imports while it is
/// extracted: the project's count there too.
#[test]
fn a_projects_usings_reach_the_message_channels() {
    let send =
        "public class C { IMediator m; public void Run() { m.Send(new Ping()); } }\n";
    let rest = "public class Ping : IRequest {}\n\
                public class PingHandler : IRequestHandler<Ping> { public Task Handle(Ping p, CancellationToken t) => null; }\n";
    let linked = |global: &str| {
        edges(&[("G.cs", global), ("C.cs", send), ("P.cs", rest)])
            .iter()
            .any(|(f, d, _)| f == "C.cs" && d == "PingHandler.Handle")
    };
    assert!(linked("global using MediatR;"));
    assert!(!linked(""));
}

const TEST: (&str, &str) = (
    "t/A.cs",
    "public class A { [TestMethod] public void Works() {} }\n",
);

fn enters_mstest(project: &[(&str, &str)]) -> bool {
    let mut files = project.to_vec();
    files.push(TEST);
    detected(&files).contains("mstest (test, 1 entry)")
}

/// A package's build files open its namespaces: MSTest's in the project
/// that references it and, as they are `buildTransitive`, in the projects
/// referencing that one.
#[test]
fn a_packages_usings_reach_the_projects_that_have_it() {
    let project = |sdk: &str, implicit: &str, items: &str| {
        format!(
            "<Project Sdk=\"{sdk}\"><PropertyGroup><ImplicitUsings>{implicit}\
             </ImplicitUsings></PropertyGroup><ItemGroup>{items}</ItemGroup></Project>"
        )
    };
    let net = "Microsoft.NET.Sdk";
    let mstest = "<PackageReference Include=\"MSTest.TestFramework\"/>";
    let private =
        "<PackageReference Include=\"MSTest.TestFramework\" PrivateAssets=\"all\"/>";
    let own = |p: String| enters_mstest(&[("t/t.csproj", &p)]);
    assert!(own(project(net, "enable", mstest)));
    assert!(own(project(net, "enable", private)));
    assert!(own(project("MSTest.Sdk/3.8.0", "enable", "")));
    assert!(!own(project(net, "disable", mstest)));
    assert!(!own(project(net, "enable", "")));

    let far = |t: &str, m: &str, u: &str| {
        enters_mstest(&[
            ("t/t.csproj", &project(net, "enable", t)),
            ("m/m.csproj", &project(net, "enable", m)),
            ("u/u.csproj", &project(net, "disable", u)),
        ])
    };
    let to_m = r#"<ProjectReference Include="..\m\m.csproj"/>"#;
    let to_u = r#"<ProjectReference Include="..\u\u.csproj"/>"#;
    let unlinked =
        r#"<ProjectReference Include="..\u\u.csproj" ReferenceOutputAssembly="false"/>"#;
    assert!(far(to_u, "", mstest));
    assert!(far(to_m, to_u, mstest));
    assert!(!far("", to_u, mstest));
    assert!(!far(to_u, "", private));
    assert!(!far(unlinked, "", mstest));
}

/// `_ViewImports.cshtml` opens its `@using`s in the views beside and below
/// it, up to its project, and in no source file.
#[test]
fn view_imports_reach_the_views_below_them() {
    let view = "@{ T.Go(); }\n";
    let got = edges(&[
        (TOOLS.0, TOOLS.1),
        (
            "lib/O.cs",
            "namespace O { public static class T { public static void Go() {} } }\n",
        ),
        ("web/web.csproj", "<Project/>"),
        ("web/Views/_ViewImports.cshtml", "\u{feff}@using N\n"),
        ("web/Views/Home/Index.cshtml", view),
        ("web/Views/Top.cshtml", view),
        ("web/Views/C.cs", "class C { void M() { T.Go(); } }\n"),
        ("web/Pages/Aside.cshtml", view),
        ("web/Views/sub/sub.csproj", "<Project/>"),
        ("web/Views/sub/Far.cshtml", view),
    ]);
    let high: BTreeSet<&str> = got
        .iter()
        .filter(|(_, d, c)| d == "N.T.Go" && c == "high")
        .map(|(f, _, _)| f.as_str())
        .collect();
    assert_eq!(
        high,
        BTreeSet::from(["web/Views/Home/Index.cshtml", "web/Views/Top.cshtml"]),
        "{got:?}"
    );
}
