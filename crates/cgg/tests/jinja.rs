//! Jinja/Django templates read as Python: a view renders its template, a
//! template includes and imports others, imported macros are called, and
//! `|safe` output is an attribute. Templates are read only in a run that
//! holds Python.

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

fn graph(dir: &Path) -> serde_json::Value {
    let out = Command::cargo_bin("cgg")
        .unwrap()
        .args(["-t", "json"])
        .arg(dir)
        .output()
        .unwrap();
    assert!(out.status.success());
    serde_json::from_slice(&out.stdout).unwrap()
}

#[test]
fn views_render_templates_and_templates_call_macros() {
    let tmp = TempDir::new().unwrap();
    let d = tmp.path();
    write(
        d,
        "app/views.py",
        "from flask import render_template\n\
         def fmt(u):\n    return u\n\
         def users():\n    return render_template('users/list.html', users=[])\n",
    );
    write(
        d,
        "app/templates/users/list.html",
        "{% extends 'base.html' %}\n\
         {% from '_macros.html' import row as r %}\n\
         {% import '_macros.html' as m %}\n\
         {% for u in users %}\n\
         \x20 {{ r(u) }} {{ m.cell(fmt(u)) }} {{ u.bio|safe }}\n\
         {% endfor %}\n",
    );
    write(
        d,
        "app/templates/_macros.html",
        "<!-- macros -->\n\
         {% macro row(u) %}<tr>{{ u.name }}</tr>{% endmacro %}\n\
         {% macro cell(x) %}\n  <td>{{ x }}</td>\n{% endmacro %}\n\
         {% macro unused() %}{% endmacro %}\n",
    );
    write(
        d,
        "app/templates/base.html",
        "<html>{% block body %}{% endblock %}</html>\n",
    );
    let g = graph(d);
    let c = g["callables"].as_object().unwrap();
    let qn = |id: &serde_json::Value| {
        c[id.as_str().unwrap()]["qualified_name"]
            .as_str()
            .unwrap()
            .to_string()
    };
    let e: Vec<(String, String, String)> = g["edges"]
        .as_array()
        .unwrap()
        .iter()
        .map(|e| {
            (
                qn(&e["src"]),
                qn(&e["dst"]),
                e["resolver"].as_str().unwrap().to_string(),
            )
        })
        .collect();
    let has = |s: &str, d: &str, r: &str| {
        e.iter()
            .any(|(a, b, x)| a.ends_with(s) && b.ends_with(d) && x == r)
    };
    assert!(has("users", "Jinja_list_html", "jinja-render"), "{e:#?}");
    assert!(
        has("Jinja_list_html", "Jinja_base_html", "jinja-include"),
        "{e:#?}"
    );
    assert!(
        has("Jinja_list_html", "Jinja__macros_html.row", "jinja-macro"),
        "{e:#?}"
    );
    // `m.cell` may also bind through the receiver; either way it is linked.
    assert!(
        e.iter().any(|(a, b, _)| a.ends_with("Jinja_list_html")
            && b.ends_with("Jinja__macros_html.cell")),
        "{e:#?}"
    );
    // A name from the render context is not an import: never guessed.
    assert!(!e.iter().any(|(_, b, _)| b.ends_with("fmt")), "{e:#?}");
    let list = c
        .values()
        .find(|v| v["simple_name"] == "Jinja_list_html")
        .unwrap();
    assert!(
        list["attributes"]
            .as_array()
            .unwrap()
            .iter()
            .any(|a| a == "unencoded-output:5"),
        "{list}"
    );

    // Dead code: templates are rendered by the engine; only the macro no
    // template imports is reported.
    let out = Command::cargo_bin("cgg")
        .unwrap()
        .args([
            "--dead-code",
            "--dead-code-format",
            "json",
            "--no-graph",
            "-o",
        ])
        .arg(d.join("g.json"))
        .arg(d)
        .output()
        .unwrap();
    assert!(out.status.success());
    let dead: serde_json::Value = serde_json::from_str(
        &fs::read_to_string(d.join("g.json.deadcode.json")).unwrap(),
    )
    .unwrap();
    let found: Vec<&str> = dead["findings"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|f| f["qualified_name"].as_str())
        .collect();
    assert!(
        found
            .iter()
            .any(|q| q.ends_with("Jinja__macros_html.unused")),
        "{found:?}"
    );
    assert!(
        !found
            .iter()
            .any(|q| q.ends_with(".row") || q.ends_with(".cell")),
        "{found:?}"
    );
    assert!(
        !found.iter().any(|q| q.ends_with("Jinja_base_html")),
        "{found:?}"
    );
}

#[test]
fn templates_are_not_read_without_python() {
    let tmp = TempDir::new().unwrap();
    write(tmp.path(), "src/main.rs", "fn main() {}\n");
    write(tmp.path(), "prompts/system.j2", "{{ greet(name) }}\n");
    write(
        tmp.path(),
        "templates/a.html",
        "{% if x %}{{ y() }}{% endif %}\n",
    );
    let g = graph(tmp.path());
    assert!(
        g["callables"]
            .as_object()
            .unwrap()
            .values()
            .all(|v| v["language"] == "rust"),
        "{g}"
    );
}
