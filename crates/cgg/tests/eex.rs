//! EEx/HEEx templates: read as Elixir in the scope of the view module that
//! renders them (Phoenix's conventions), their calls capped at `medium`,
//! templates they render by name linked at `low`, unescaped output flagged.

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
fn templates_reach_their_view_helpers_and_components() {
    let tmp = TempDir::new().unwrap();
    write(
        tmp.path(),
        "lib/app_web.ex",
        "defmodule AppWeb do\n  def view do\n    quote do\n      import AppWeb.ViewHelpers\n    end\n  end\nend\n",
    );
    write(
        tmp.path(),
        "lib/app_web/view_helpers.ex",
        "defmodule AppWeb.ViewHelpers do\n  def money(x), do: x\nend\n",
    );
    write(
        tmp.path(),
        "lib/app_web/views/page_view.ex",
        "defmodule AppWeb.PageView do\n  use AppWeb, :view\n  def title(p), do: p\nend\n",
    );
    // Same names elsewhere: not in the template's scope.
    write(
        tmp.path(),
        "lib/other.ex",
        "defmodule Other do\n  def title(p), do: p\n  def money(x), do: x\nend\n",
    );
    write(
        tmp.path(),
        "lib/app_web/templates/page/index.html.eex",
        "<h1><%= title(@page) %></h1>\n\
         <%= for p <- @prices do %>\n\
         \x20 <%= render \"_row.html\", p: p %>\n\
         <% end %>\n\
         <%= raw(@body) %>\n",
    );
    write(
        tmp.path(),
        "lib/app_web/templates/page/_row.html.eex",
        "<td><%= money(@p) %></td>\n",
    );
    write(
        tmp.path(),
        "lib/app_web/live/cart_live.ex",
        "defmodule AppWeb.CartLive do\n  def total(c), do: c\nend\n",
    );
    write(
        tmp.path(),
        "lib/app_web/live/cart_live.html.heex",
        "<div class=\"x {nope}\">\n  {total(@cart)}\n</div>\n",
    );

    let out = Command::cargo_bin("cgg")
        .unwrap()
        .args(["-t", "json"])
        .arg(tmp.path())
        .output()
        .unwrap();
    assert!(out.status.success());
    let g: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    let c = g["callables"].as_object().unwrap();
    let qn = |id: &serde_json::Value| {
        c[id.as_str().unwrap()]["qualified_name"]
            .as_str()
            .unwrap()
            .to_string()
    };
    let index = "Eex_index_html::_render_template";
    let view = c
        .values()
        .find(|v| v["qualified_name"] == index)
        .expect("the template's body");
    assert!(
        view["attributes"]
            .to_string()
            .contains("unencoded-output:5"),
        "{view}"
    );
    let edges: Vec<(String, String, u64, String, String, String)> = g["edges"]
        .as_array()
        .unwrap()
        .iter()
        .map(|e| {
            (
                qn(&e["src"]),
                qn(&e["dst"]),
                e["site_line"].as_u64().unwrap_or(0),
                e["confidence"].as_str().unwrap_or("").to_string(),
                e["resolver"].as_str().unwrap_or("").to_string(),
                e["uncertain"].as_str().unwrap_or("").to_string(),
            )
        })
        .collect();
    let call = |src: &str, dst: &str| {
        edges
            .iter()
            .find(|(s, d, ..)| s == src && d == dst)
            .cloned()
    };
    let t = call(index, "AppWeb.PageView::title").expect("view function");
    assert_eq!(
        (t.2, t.3.as_str(), t.5.as_str()),
        (1, "medium", "name-only"),
        "{edges:#?}"
    );
    assert!(call(index, "Other::title").is_none(), "{edges:#?}");
    let r = call(index, "Eex__row_html::_render_template").expect("render");
    assert_eq!(
        (r.2, r.3.as_str(), r.4.as_str()),
        (3, "low", "phoenix-render")
    );
    // `use AppWeb, :view` brings the helpers its quote imports.
    assert!(
        call(
            "Eex__row_html::_render_template",
            "AppWeb.ViewHelpers::money"
        )
        .is_some(),
        "{edges:#?}"
    );
    assert!(call("Eex__row_html::_render_template", "Other::money").is_none());
    // A LiveView's colocated template sees the LiveView's functions.
    assert!(
        call(
            "Eex_cart_live_html::_render_template",
            "AppWeb.CartLive::total"
        )
        .is_some(),
        "{edges:#?}"
    );
    assert!(!edges.iter().any(|(s, d, ..)| s == d), "{edges:#?}");
}
