//! Audit reconciliation: a call site that a later resolver bound leaves
//! the audit buckets, even when the name written at the site is not the
//! name of the callable it bound (a call through an import alias).
//! Before 0.17.1 such a site stayed in `external_calls`, so the audit
//! double-counted it and `--include-external` drew a phantom
//! `<external>::g` leaf beside the real edge.

use assert_cmd::Command;
use std::fs;
use std::path::Path;

fn write(dir: &Path, name: &str, body: &str) {
    let p = dir.join(name);
    if let Some(parent) = p.parent() {
        fs::create_dir_all(parent).unwrap();
    }
    fs::write(p, body).unwrap();
}

/// `(edges as (src simple name, dst simple name), audit records as
/// (bucket, name))` of one run over `dir`.
#[allow(clippy::type_complexity)]
fn run(dir: &Path) -> (Vec<(String, String)>, Vec<(String, String)>) {
    let out_dir = tempfile::TempDir::new().unwrap();
    let out = out_dir.path().join("g.json");
    let r = Command::cargo_bin("cgg")
        .unwrap()
        .arg(dir)
        .args(["-t", "json", "-q", "-o"])
        .arg(&out)
        .output()
        .unwrap();
    assert!(r.status.success(), "{}", String::from_utf8_lossy(&r.stderr));
    let doc: serde_json::Value =
        serde_json::from_slice(&fs::read(&out).unwrap()).unwrap();
    let callables = doc["callables"].as_object().unwrap();
    let name = |id: &serde_json::Value| {
        callables[id.as_str().unwrap()]["simple_name"]
            .as_str()
            .unwrap()
            .to_string()
    };
    let edges = doc["edges"]
        .as_array()
        .unwrap()
        .iter()
        .map(|e| (name(&e["src"]), name(&e["dst"])))
        .collect();
    let audit: serde_json::Value = serde_json::from_slice(
        &fs::read(out_dir.path().join("g.json.audit.json")).unwrap(),
    )
    .unwrap();
    let mut records = Vec::new();
    for e in audit.as_array().unwrap() {
        if e["event"] != "file_analyzed" {
            continue;
        }
        let r = if e["record"].is_object() {
            &e["record"]
        } else {
            e
        };
        for bucket in ["unresolved_calls", "external_calls", "stdlib_calls"] {
            for c in r[bucket].as_array().cloned().unwrap_or_default() {
                records
                    .push((bucket.to_string(), c["name"].as_str().unwrap().to_string()));
            }
        }
    }
    (edges, records)
}

#[test]
fn a_call_bound_through_an_import_alias_leaves_the_audit_buckets() {
    let cases: &[(&str, &[(&str, &str)])] = &[
        (
            "python",
            &[
                ("m.py", "def f():\n    pass\n"),
                ("main.py", "from m import f as g\n\ndef main():\n    g()\n"),
            ],
        ),
        (
            "typescript",
            &[
                ("m.ts", "export function f() {}\n"),
                (
                    "main.ts",
                    "import { f as g } from \"./m\";\nexport function main() { g(); }\n",
                ),
            ],
        ),
        (
            "rust",
            &[
                (
                    "Cargo.toml",
                    "[package]\nname = \"x\"\nversion = \"0.1.0\"\n",
                ),
                ("src/m.rs", "pub fn f() {}\n"),
                (
                    "src/main.rs",
                    "mod m;\nuse m::f as g;\nfn main() { g(); }\n",
                ),
            ],
        ),
        (
            "julia",
            &[
                ("a.jl", "module A\nf(x) = x\nend\n"),
                (
                    "main.jl",
                    "using A: f as g\nfunction main()\n    g(1)\nend\n",
                ),
            ],
        ),
    ];
    let mut failures = Vec::new();
    for (lang, files) in cases {
        let tmp = tempfile::TempDir::new().unwrap();
        for (n, b) in *files {
            write(tmp.path(), n, b);
        }
        let (edges, records) = run(tmp.path());
        if !edges.contains(&("main".into(), "f".into())) {
            failures.push(format!("{lang}: no main -> f edge: {edges:?}"));
        }
        if let Some(r) = records.iter().find(|(_, n)| n == "g") {
            failures.push(format!(
                "{lang}: bound alias call still in {}: {records:?}",
                r.0
            ));
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

#[test]
fn an_alias_of_an_outside_library_stays_external() {
    let tmp = tempfile::TempDir::new().unwrap();
    write(
        tmp.path(),
        "main.py",
        "from requests import get as fetch\n\ndef main():\n    fetch('u')\n",
    );
    let (edges, records) = run(tmp.path());
    assert!(edges.is_empty(), "{edges:?}");
    assert!(
        records.contains(&("external_calls".into(), "fetch".into())),
        "{records:?}"
    );
}
