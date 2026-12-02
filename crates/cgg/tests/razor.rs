//! Razor views (`.cshtml`): read as C#, rendered by `View()` from MVC
//! controllers, and partial views called from their parents.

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
fn views_are_read_and_dispatched_from_controllers() {
    let tmp = TempDir::new().unwrap();
    write(
        tmp.path(),
        "Web/Controllers/CatalogController.cs",
        "using System.Web.Mvc;\nnamespace Web.Controllers {\n\
         public class CatalogController : Controller {\n\
         \x20 public ActionResult Index() { return View(); }\n\
         \x20 public ActionResult Edit(int id) { return View(\"Details\", id); }\n\
         \x20 public ActionResult Gone() { return View(\"Missing\"); }\n\
         \x20 public ActionResult Back() { return RedirectToAction(\"Index\"); }\n\
         }\n}\n",
    );
    write(
        tmp.path(),
        "Web/Helpers/Format.cs",
        "namespace Web.Helpers { public static class Format { public static string Price(decimal p) => p.ToString(); } }\n",
    );
    write(
        tmp.path(),
        "Web/Views/Catalog/Index.cshtml",
        "@using Web.Helpers\n@model Web.Models.Item\n<h1>@Format.Price(Model.Price)</h1>\n@Html.Partial(\"_Row\", Model)\n<p>@Html.Raw(Model.Blurb)</p>\n",
    );
    write(
        tmp.path(),
        "Web/Views/Shared/Details.cshtml",
        "<p>@Model</p>\n",
    );
    write(
        tmp.path(),
        "Web/Views/Catalog/_Row.cshtml",
        "<td>@Model.Name</td>\n",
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
    let edges: Vec<(String, String, String)> = g["edges"]
        .as_array()
        .unwrap()
        .iter()
        .map(|e| {
            (
                qn(&e["src"]),
                qn(&e["dst"]),
                e["via"]["kind"].as_str().unwrap_or("").to_string(),
            )
        })
        .collect();
    let has = |s: &str, d: &str, k: &str| {
        edges.iter().any(|(a, b, v)| a == s && b == d && v == k)
    };
    assert!(
        has(
            "Web.Controllers.CatalogController.Index",
            "Razor_Index.Execute",
            "dispatch"
        ),
        "{edges:?}"
    );
    // A named view falls back to Views/Shared.
    assert!(
        has(
            "Web.Controllers.CatalogController.Edit",
            "Razor_Details.Execute",
            "dispatch"
        ),
        "{edges:?}"
    );
    // The view's code calls into the app, and renders its partial.
    assert!(
        has("Razor_Index.Execute", "Web.Helpers.Format.Price", "direct"),
        "{edges:?}"
    );
    assert!(
        has("Razor_Index.Execute", "Razor__Row.Execute", "direct"),
        "{edges:?}"
    );
    // No view, no edge; a redirect renders nothing.
    assert!(
        !edges
            .iter()
            .any(|(a, _, v)| v == "dispatch"
                && (a.ends_with(".Gone") || a.ends_with(".Back"))),
        "{edges:?}"
    );
    let index = c
        .as_object()
        .unwrap()
        .values()
        .find(|v| v["qualified_name"] == "Razor_Index.Execute")
        .unwrap();
    assert_eq!(index["start_line"], 1);
    let attrs = index["attributes"].to_string();
    assert!(attrs.contains("UnencodedOutput(\\\"5\\\")"), "{attrs}");
}
