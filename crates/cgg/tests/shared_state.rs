//! `--shared-state-edges`: a store writer reaches the readers of the same
//! key (react-query keys, Redux action types and slices, saga takes), and
//! without the flag nothing changes.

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

fn edges(dir: &Path, extra: &[&str]) -> Vec<(String, String, String)> {
    let out = Command::cargo_bin("cgg")
        .unwrap()
        .args(["-t", "json"])
        .args(extra)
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
        .map(|e| {
            (
                qn(&e["src"]),
                qn(&e["dst"]),
                e["resolver"].as_str().unwrap().to_string(),
            )
        })
        .collect()
}

#[test]
fn writers_reach_readers_of_the_same_key() {
    let tmp = TempDir::new().unwrap();
    write(
        tmp.path(),
        "src/todos.ts",
        "export function useTodos() { return useQuery({ queryKey: ['todos'], queryFn: load }); }\n\
         export function useSave(qc: any) { return () => qc.invalidateQueries({ queryKey: ['todos', 1] }); }\n\
         function load() { return []; }\n",
    );
    write(
        tmp.path(),
        "src/store.js",
        "export const ADD = 'todo/add';\n\
         export function addTodo(t) { return { type: ADD, t }; }\n\
         export function todos(state = [], action) {\n  switch (action.type) {\n    case ADD: return state;\n    default: return state;\n  }\n}\n\
         export const ui = createSlice({ name: 'ui', reducers: { toggle(state) { return state; } } });\n\
         export function Header(dispatch) { dispatch(ui.actions.toggle()); }\n\
         function* watch() { yield takeEvery(ADD, onAdd); }\n\
         function* onAdd() { yield 1; }\n",
    );
    let e = edges(tmp.path(), &["--shared-state-edges"]);
    let ss: Vec<(&str, &str)> = e
        .iter()
        .filter(|(_, _, r)| r == "shared-state")
        .map(|(s, d, _)| (s.as_str(), d.as_str()))
        .collect();
    for want in [
        ("useSave", "useTodos"),
        ("addTodo", "todos"),
        ("addTodo", "onAdd"),
        ("Header", "toggle"),
    ] {
        assert!(
            ss.iter()
                .any(|(s, d)| s.ends_with(want.0) && d.ends_with(want.1)),
            "{want:?} missing: {ss:?}"
        );
    }
    assert!(
        edges(tmp.path(), &[])
            .iter()
            .all(|(_, _, r)| r != "shared-state")
    );
}
