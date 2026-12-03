//! .NET dependency injection: a registration links the service's members
//! to the implementation's (`csharp-di` dispatch edges) and roots the
//! implementation's constructor, for Microsoft.Extensions.DependencyInjection,
//! Autofac, Unity and Ninject.

use std::fs;
use std::path::Path;

use assert_cmd::prelude::*;
use std::process::Command;
use tempfile::TempDir;

fn write(dir: &Path, rel: &str, body: &str) {
    let p = dir.join(rel);
    fs::create_dir_all(p.parent().unwrap()).unwrap();
    fs::write(p, body).unwrap();
}

#[test]
fn registrations_link_services_to_implementations() {
    let tmp = TempDir::new().unwrap();
    write(
        tmp.path(),
        "src/Types.cs",
        "namespace App {\n\
         public interface IBase { void Close(); }\n\
         public interface IRepo : IBase { void Save(); }\n\
         public interface IMail { void Send(); }\n\
         public interface IClock { int Now(); }\n\
         public interface IJob { void Run(); }\n\
         public class Repo : IRepo { public Repo() {} public void Save() {} public void Close() {} }\n\
         public class Mail : IMail { public Mail() {} public void Send() {} }\n\
         public class Clock : IClock { public Clock() {} public int Now() { return 0; } }\n\
         public class Job : IJob { public Job() {} public void Run() {} }\n\
         public class Unused : IJob { public Unused() {} public void Run() {} }\n\
         }\n",
    );
    write(
        tmp.path(),
        "src/Boot.cs",
        "namespace App {\n\
         public static class Boot {\n\
         \x20 public static void Wire(IServiceCollection s, ContainerBuilder b, IUnityContainer u) {\n\
         \x20   s.AddScoped<IRepo, Repo>();\n\
         \x20   b.RegisterType<Mail>().AsImplementedInterfaces();\n\
         \x20   u.RegisterType<IClock, Clock>();\n\
         \x20 }\n}\n\
         public class Mod : NinjectModule { public override void Load() { Bind<IJob>().To<Job>(); } }\n\
         }\n",
    );
    let out = Command::cargo_bin("cgg")
        .unwrap()
        .args(["-t", "json"])
        .arg(tmp.path())
        .output()
        .unwrap();
    assert!(out.status.success());
    let g: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    let c = &g["callables"];
    let qn = |id: &serde_json::Value| {
        c[id.as_str().unwrap()]["qualified_name"]
            .as_str()
            .unwrap()
            .to_string()
    };
    let mut edges: Vec<(String, String)> = g["edges"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|e| e["resolver"] == "csharp-di")
        .map(|e| (qn(&e["src"]), qn(&e["dst"])))
        .collect();
    edges.sort();
    let mut want: Vec<(String, String)> = [
        ("App.IBase.Close", "App.Repo.Close"),
        ("App.IClock.Now", "App.Clock.Now"),
        ("App.IJob.Run", "App.Job.Run"),
        ("App.IMail.Send", "App.Mail.Send"),
        ("App.IRepo.Save", "App.Repo.Save"),
    ]
    .iter()
    .map(|(a, b)| (a.to_string(), b.to_string()))
    .collect();
    want.sort();
    assert_eq!(edges, want);

    let out = Command::cargo_bin("cgg")
        .unwrap()
        .args([
            "--dead-code",
            "--dead-code-format",
            "json",
            "--no-graph",
            "-o",
        ])
        .arg(tmp.path().join("g.json"))
        .arg(tmp.path())
        .output()
        .unwrap();
    assert!(out.status.success());
    let dead: serde_json::Value = serde_json::from_str(
        &fs::read_to_string(tmp.path().join("g.json.deadcode.json")).unwrap(),
    )
    .unwrap();
    let found: Vec<&str> = dead["findings"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|f| f["qualified_name"].as_str())
        .collect();
    for ctor in [
        "App.Repo.Repo",
        "App.Mail.Mail",
        "App.Clock.Clock",
        "App.Job.Job",
    ] {
        assert!(!found.contains(&ctor), "{ctor} reported dead: {found:?}");
    }
    assert!(found.contains(&"App.Unused.Unused"), "{found:?}");
}
