//! Rust dead-code roots and framework entries: functions an attribute
//! names (`value_parser = f`), RTIC attributes outside an RTIC app, actix's runtime `main`, and
//! GraphQL members the schema skips.

use assert_cmd::Command;
use std::fs;
use tempfile::TempDir;

fn run(files: &[(&str, &str)], args: &[&str]) -> (TempDir, std::process::Output) {
    let tmp = TempDir::new().unwrap();
    for (name, body) in files {
        let p = tmp.path().join(name);
        fs::create_dir_all(p.parent().unwrap()).unwrap();
        fs::write(p, body).unwrap();
    }
    let out = Command::cargo_bin("cgg")
        .unwrap()
        .args(args)
        .arg(tmp.path())
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    (tmp, out)
}

/// `(qualified name, confidence)` of every dead-code finding.
fn dead(files: &[(&str, &str)]) -> Vec<(String, String)> {
    let tmp = TempDir::new().unwrap();
    for (name, body) in files {
        fs::write(tmp.path().join(name), body).unwrap();
    }
    let out_dir = TempDir::new().unwrap();
    let out = Command::cargo_bin("cgg")
        .unwrap()
        .args([
            "--dead-code",
            "--dead-code-format",
            "json",
            "--no-graph",
            "-o",
        ])
        .arg(out_dir.path().join("g.json"))
        .arg(tmp.path())
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let d: serde_json::Value = serde_json::from_str(
        &fs::read_to_string(out_dir.path().join("g.json.deadcode.json")).unwrap(),
    )
    .unwrap();
    d["findings"]
        .as_array()
        .unwrap()
        .iter()
        .map(|f| {
            (
                f["qualified_name"].as_str().unwrap_or("").to_string(),
                f["confidence"].as_str().unwrap_or("").to_string(),
            )
        })
        .collect()
}

/// `(framework, target qualified name)` of every entry edge.
fn entries(files: &[(&str, &str)]) -> Vec<(String, String)> {
    let (_t, out) = run(files, &["-t", "json"]);
    let g: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    let qn = |id: &str| {
        g["callables"][id]["qualified_name"]
            .as_str()
            .unwrap_or("")
            .to_string()
    };
    let mut v: Vec<(String, String)> = g["edges"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|e| qn(e["src"].as_str().unwrap()).starts_with("<framework-entry>"))
        .map(|e| {
            let src = qn(e["src"].as_str().unwrap());
            let fw = src
                .trim_start_matches("<framework-entry>::")
                .split("::")
                .nth(1)
                .unwrap_or("")
                .to_string();
            (fw, qn(e["dst"].as_str().unwrap()))
        })
        .collect();
    v.sort();
    v
}

#[test]
fn attribute_named_functions_are_live() {
    let found = dead(&[(
        "main.rs",
        r#"
use clap::Parser;
#[derive(Parser)]
struct Cli {
    #[arg(long, value_parser = parse_level)]
    level: u8,
    #[arg(long, default_value_t = default_name())]
    name: String,
}
fn parse_level(s: &str) -> Result<u8, String> { s.parse().map_err(|_| String::new()) }
fn default_name() -> String { String::new() }
fn unused_helper() {}
fn main() { let _ = Cli::parse(); }
"#,
    )]);
    let names: Vec<&str> = found.iter().map(|(n, _)| n.as_str()).collect();
    assert!(
        !names.iter().any(|n| n.ends_with("parse_level")),
        "{found:?}"
    );
    assert!(
        !names.iter().any(|n| n.ends_with("default_name")),
        "{found:?}"
    );
    assert!(
        names.iter().any(|n| n.ends_with("unused_helper")),
        "{found:?}"
    );
}

#[test]
fn attribute_values_do_not_change_the_default_graph() {
    let src = r#"
#[derive(Parser)]
struct Cli {
    #[arg(long, value_parser = parse_level)]
    level: u8,
}
fn parse_level(s: &str) -> u8 { 0 }
fn main() {}
"#;
    let (_t, out) = run(&[("main.rs", src)], &["-t", "json", "--no-entry-nodes"]);
    let g: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    assert!(g["edges"].as_array().unwrap().is_empty(), "{g}");
}

#[test]
fn rtic_attributes_count_only_inside_an_rtic_app() {
    let app = r#"
#[rtic::app(device = pac)]
mod app {
    #[init]
    fn init(cx: init::Context) {}
    #[task]
    async fn blink(cx: blink::Context) {}
}
"#;
    let cfg_app = r#"
#[cfg_attr(feature = "a", rtic::app(device = pac))]
#[cfg_attr(feature = "b", rtic::app(device = pac, backend = H0))]
mod app {
    #[idle]
    fn idle(cx: idle::Context) -> ! { loop {} }
}
"#;
    let other = r#"
#[task]
async fn worker() {}
#[init]
fn setup() {}
"#;
    let e = entries(&[("app.rs", app), ("cfg.rs", cfg_app), ("other.rs", other)]);
    let rtic: Vec<&str> = e
        .iter()
        .filter(|(f, _)| f == "rtic")
        .map(|(_, t)| t.as_str())
        .collect();
    assert!(rtic.iter().any(|t| t.ends_with("app::init")), "{e:?}");
    assert!(rtic.iter().any(|t| t.ends_with("app::blink")), "{e:?}");
    assert!(rtic.iter().any(|t| t.ends_with("app::idle")), "{e:?}");
    assert!(!rtic.iter().any(|t| t.ends_with("worker")), "{e:?}");
    assert!(!rtic.iter().any(|t| t.ends_with("setup")), "{e:?}");
}

#[test]
fn actix_main_is_not_a_network_handler() {
    let e = entries(&[(
        "main.rs",
        r#"
use actix_web::{get, App, HttpServer};
#[get("/")]
async fn index() -> &'static str { "" }
#[actix_web::main]
async fn main() -> std::io::Result<()> { Ok(()) }
"#,
    )]);
    assert!(
        e.iter()
            .any(|(f, t)| f == "actix-web" && t.ends_with("index")),
        "{e:?}"
    );
    assert!(
        !e.iter()
            .any(|(f, t)| f == "actix-web" && t.ends_with("main")),
        "{e:?}"
    );
}

#[test]
fn graphql_skipped_members_are_not_entries() {
    let e = entries(&[(
        "schema.rs",
        r#"
use async_graphql::Object;
use juniper::graphql_object;
pub struct Query;
#[Object]
impl Query {
    async fn users(&self) -> u32 { 0 }
    #[graphql(skip)]
    fn helper(&self) -> u32 { 0 }
}
pub struct J;
#[graphql_object]
impl J {
    fn name(&self) -> u32 { 0 }
    #[graphql(ignore)]
    fn internal(&self) -> u32 { 0 }
}
"#,
    )]);
    assert!(e.iter().any(|(_, t)| t.ends_with("Query::users")), "{e:?}");
    assert!(
        !e.iter().any(|(_, t)| t.ends_with("Query::helper")),
        "{e:?}"
    );
    assert!(e.iter().any(|(_, t)| t.ends_with("J::name")), "{e:?}");
    assert!(!e.iter().any(|(_, t)| t.ends_with("J::internal")), "{e:?}");
}
