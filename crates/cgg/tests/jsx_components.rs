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

/// Event props are reference edges, hook bodies belong to their callbacks,
/// and unencoded HTML writes are attributes of the function holding them.
#[test]
fn event_props_hooks_and_html_sinks() {
    let tmp = TempDir::new().unwrap();
    write(
        tmp.path(),
        "src/Panel.tsx",
        "import { useEffect, useCallback } from 'react';\n\
         function load() { return 1; }\n\
         function track(e: unknown) { return e; }\n\
         export function Panel({ html }: { html: string }) {\n\
         \x20 useEffect(() => { load(); }, []);\n\
         \x20 const onSave = useCallback(() => { track('s'); }, []);\n\
         \x20 function handleClick(e: unknown) { track(e); }\n\
         \x20 return <div><button onClick={handleClick} onDoubleClick={onSave}>a</button>\n\
         \x20   <div dangerouslySetInnerHTML={{ __html: html }} /></div>;\n\
         }\n\
         export function raw(el: HTMLElement, s: string) { el.innerHTML = s; el.insertAdjacentHTML('beforeend', s); document.write(s); }\n",
    );
    let out = Command::cargo_bin("cgg")
        .unwrap()
        .args(["-t", "json", "--reference-edges"])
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
    let e: Vec<(String, String, String)> = g["edges"]
        .as_array()
        .unwrap()
        .iter()
        .map(|e| (qn(&e["src"]), qn(&e["dst"]), e["via"].to_string()))
        .collect();
    let has =
        |s: &str, d: &str| e.iter().any(|(a, b, _)| a.ends_with(s) && b.ends_with(d));
    assert!(
        has("Panel.closure_at_5_13", "load"),
        "useEffect body: {e:?}"
    );
    assert!(
        has("Panel.closure_at_6_30", "track"),
        "useCallback body: {e:?}"
    );
    assert!(!has("Panel", "load") && !has("Panel", "track"), "{e:?}");
    assert!(
        e.iter().any(|(a, b, v)| a.ends_with("Panel")
            && b.ends_with("handleClick")
            && v.contains("reference")),
        "onClick prop: {e:?}"
    );
    let attrs = |name: &str| -> Vec<String> {
        c.values()
            .find(|v| {
                v["qualified_name"]
                    .as_str()
                    .is_some_and(|q| q.ends_with(name))
            })
            .and_then(|v| v["attributes"].as_array())
            .map(|a| {
                a.iter()
                    .filter_map(|x| x.as_str().map(String::from))
                    .collect()
            })
            .unwrap_or_default()
    };
    assert_eq!(attrs("Panel"), ["unencoded-output:dangerouslySetInnerHTML"]);
    assert_eq!(
        attrs("raw"),
        [
            "unencoded-output:innerHTML",
            "unencoded-output:insertAdjacentHTML",
            "unencoded-output:document.write"
        ]
    );
    assert!(attrs("handleClick").is_empty());
}
