//! A JSX element naming a component is a call of that component.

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

fn edges(dir: &Path) -> Vec<(String, String)> {
    let out = Command::cargo_bin("cgg")
        .unwrap()
        .args(["-t", "json"])
        .arg(dir)
        .output()
        .unwrap();
    assert!(out.status.success());
    let g: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    let qn = |id: &serde_json::Value| {
        g["callables"][id.as_str().unwrap()]["qualified_name"]
            .as_str()
            .unwrap()
            .to_string()
    };
    g["edges"]
        .as_array()
        .unwrap()
        .iter()
        .map(|e| (qn(&e["src"]), qn(&e["dst"])))
        .collect()
}

#[test]
fn rendering_a_component_calls_it_and_dom_elements_do_not() {
    let tmp = TempDir::new().unwrap();
    write(
        tmp.path(),
        "src/preview.tsx",
        "export const MDPreview = ({ value }: { value: string }) => <div>{value}</div>;\n\
         export function div() { return 1; }\n",
    );
    write(
        tmp.path(),
        "src/ui.tsx",
        "export function Button() { return <button />; }\n",
    );
    write(
        tmp.path(),
        "src/list.tsx",
        "import { MDPreview } from './preview';\nimport * as UI from './ui';\n\
         export function CommentsList() {\n  return (\n    <section>\n      <MDPreview value=\"x\" />\n      <UI.Button />\n    </section>\n  );\n}\n",
    );
    let e = edges(tmp.path());
    assert!(
        e.iter()
            .any(|(s, t)| s == "CommentsList" && t == "MDPreview"),
        "{e:?}"
    );
    assert!(
        e.iter()
            .any(|(s, t)| s == "CommentsList" && t.ends_with("Button")),
        "{e:?}"
    );
    assert!(
        !e.iter().any(|(_, t)| t == "div"),
        "a DOM element calls nothing: {e:?}"
    );
}
