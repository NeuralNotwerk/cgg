//! Shader loads: host code naming a GLSL shader by path reaches the
//! shader's `main` (protocol `shader-load`), and every shader's `main` is
//! a `glsl-shader` entry.

use std::collections::BTreeSet;
use std::fs;
use std::path::Path;
use std::process::Command;

use tempfile::TempDir;

fn write(root: &Path, rel: &str, body: &str) {
    let p = root.join(rel);
    fs::create_dir_all(p.parent().unwrap()).unwrap();
    fs::write(p, body).unwrap();
}

/// `(caller file:qn, shader path)` of every `shader-load` edge, and the
/// stderr.
fn run(files: &[(&str, &str)]) -> (BTreeSet<(String, String)>, String) {
    let tmp = TempDir::new().unwrap();
    for (rel, body) in files {
        write(tmp.path(), rel, body);
    }
    let out = Command::new(env!("CARGO_BIN_EXE_cgg"))
        .arg(tmp.path())
        .args(["-t", "json"])
        .output()
        .unwrap();
    let g: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    let root = tmp.path().to_string_lossy().replace('\\', "/") + "/";
    let path = |c: &serde_json::Value| {
        let id = c["file"].as_str().unwrap();
        g["files"][id]["path"]
            .as_str()
            .unwrap_or("")
            .replace('\\', "/")
            .replace(&root, "")
    };
    let mut edges = BTreeSet::new();
    for e in g["edges"].as_array().unwrap() {
        if e["via"]["family"] != "shader-load" {
            continue;
        }
        let src = &g["callables"][e["src"].as_str().unwrap()];
        let dst = &g["callables"][e["dst"].as_str().unwrap()];
        assert_eq!(dst["qualified_name"], "main");
        assert_eq!(e["confidence"], "low");
        edges.insert((
            format!("{}:{}", path(src), src["qualified_name"].as_str().unwrap()),
            path(dst),
        ));
    }
    (edges, String::from_utf8_lossy(&out.stderr).into_owned())
}

const COMP: &str = "#version 450\nlayout(local_size_x = 64) in;\nvoid main() {}\n";

#[test]
fn host_loads_reach_the_shader_whose_path_they_name() {
    let (e, err) = run(&[
        ("shaders/glsl/particles/particle.comp", COMP),
        ("shaders/glsl/blur/particle.comp", COMP),
        (
            "shaders/glsl/blur/blur.frag",
            "#version 450\nvoid main() {}\n",
        ),
        (
            "shaders/common.glsl",
            "float sq(float x) { return x * x; }\n",
        ),
        (
            "examples/particles.cpp",
            "void prepare() {\n\
               load(getShadersPath() + \"particles/particle.comp.spv\");\n\
               load(\"blur/blur.frag.spv\");\n\
               load(\"missing/none.vert.spv\");\n\
             }\n",
        ),
        (
            "app/lib/ripple.dart",
            "Future<void> init() async {\n\
               await FragmentProgram.fromAsset('shaders/glsl/blur/blur.frag');\n\
             }\n",
        ),
    ]);
    let want: BTreeSet<(String, String)> = [
        (
            "examples/particles.cpp:prepare",
            "shaders/glsl/particles/particle.comp",
        ),
        (
            "examples/particles.cpp:prepare",
            "shaders/glsl/blur/blur.frag",
        ),
        ("app/lib/ripple.dart:init", "shaders/glsl/blur/blur.frag"),
    ]
    .iter()
    .map(|(a, b)| (a.to_string(), b.to_string()))
    .collect();
    assert_eq!(e, want);
    // Every shader's `main` is an entry; a library file without one is not.
    assert!(err.contains("glsl-shader (lifecycle, 3 entries)"), "{err}");
}

#[test]
fn a_bare_spv_name_reaches_the_shader_of_that_stem_nearest_the_loader() {
    let (e, _) = run(&[
        ("a/shaders/fill.comp", COMP),
        ("b/shaders/fill.comp", COMP),
        ("a/host.c", "void run(void) { read_file(\"fill.spv\"); }\n"),
    ]);
    let want: BTreeSet<(String, String)> = [(
        "a/host.c:run".to_string(),
        "a/shaders/fill.comp".to_string(),
    )]
    .into();
    assert_eq!(e, want);
}
