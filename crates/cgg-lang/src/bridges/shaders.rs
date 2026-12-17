//! Shader loads: host code (any language) naming a GLSL shader file by
//! path, linked to that shader's `main` (protocol `shader-load`, space
//! `shader`).
//!
//! Vulkan loads SPIR-V compiled from a shader (`"particle.comp.spv"`,
//! `loadShader(dir + "compute/particle.comp.spv", …)`), OpenGL and its
//! wrappers load the GLSL source itself (`"shaders/blur.frag"`), Rust
//! embeds either (`include_bytes!("x.comp.spv")`, vulkano's `path:
//! "src/x.comp"`), and Flutter loads a fragment program as an asset
//! (`FragmentProgram.fromAsset('shaders/ripple.frag')`). Each quoted path
//! naming a shader-stage file (optionally `.spv`), or a bare `x.spv`, is a
//! `channel-call` keyed by that path, `.spv` dropped. A GLSL file serves
//! its own path at its `main`; the linker keeps the shaders whose path
//! agrees with the call's on the most trailing segments
//! (`frameworks::channels`, `shader_load_match`).
//!
//! Generated embeddings that keep no file name (llama.cpp's
//! `add_f32_data` arrays from `vulkan-shaders-gen`) link nothing.

use std::sync::LazyLock;

use cgg_core::facts::ViewRef;
use regex::Regex;

use super::Source;
use crate::plugins::glsl::GLSL_EXTENSIONS;

pub const PROTOCOL: &str = "shader-load";
pub const SPACE: &str = "shader";

/// A quoted path ending in a shader extension (optionally `.spv`), or in
/// `.spv` alone.
static PATH: LazyLock<Regex> = LazyLock::new(|| {
    let exts: Vec<&str> = GLSL_EXTENSIONS.iter().map(|e| &e[1..]).collect();
    Regex::new(&format!(
        r#"["']([^"'\s]{{0,200}}?\.(?:(?:{})(?:\.spv)?|spv))["']"#,
        exts.join("|")
    ))
    .unwrap()
});

pub(crate) fn applies(language: &str, text: &str) -> bool {
    if language == "glsl" {
        return text.contains("main");
    }
    text.contains(".spv") || STAGE_NAMED.is_match(text)
}

/// A shader-stage extension followed by a quote or a dot, in one pass
/// (each extension starts with its only `.`, so no two occurrences of one
/// overlap and any occurrence may be the one followed so).
static STAGE_NAMED: LazyLock<Regex> = LazyLock::new(|| {
    let exts: Vec<String> = GLSL_EXTENSIONS.iter().map(|e| regex::escape(e)).collect();
    Regex::new(&format!(r#"(?:{})["'.]"#, exts.join("|"))).unwrap()
});

pub(crate) fn collect(language: &str, path: &str, src: &Source, out: &mut Vec<ViewRef>) {
    if language == "glsl" {
        serve(path, src, out);
        return;
    }
    for c in PATH.captures_iter(&src.masked) {
        let m = c.get(1).unwrap();
        if let Some(key) = load_key(m.as_str()) {
            out.extend(src.call(PROTOCOL, SPACE, &key, m.start()));
        }
    }
}

/// The key a loaded path is matched by: `/`-separated, `.spv` and a
/// leading `./` dropped, and only the segments after the last one built
/// at run time (`${dir}/x.comp`, `%s/x.comp`, `{}/x.comp`).
pub fn load_key(raw: &str) -> Option<String> {
    let p = raw.replace('\\', "/");
    let p = p.strip_suffix(".spv").unwrap_or(&p);
    let segs: Vec<&str> = p.split('/').collect();
    let start = segs
        .iter()
        .rposition(|s| s.contains(['$', '{', '}', '%', '<', '>', '*']))
        .map_or(0, |i| i + 1);
    let kept: Vec<&str> = segs[start..]
        .iter()
        .copied()
        .filter(|s| !s.is_empty() && *s != ".")
        .collect();
    let last = kept.last()?;
    // A file name needs a stem: `.spv` alone or a bare extension is none.
    if last.starts_with('.') || last.is_empty() {
        return None;
    }
    Some(kept.join("/"))
}

/// A GLSL file serves its own path, at its `main` (the callable holding
/// the ref's byte is the handler).
fn serve(path: &str, src: &Source, out: &mut Vec<ViewRef>) {
    static MAIN: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"\bvoid\s+(main)\s*\(\s*(?:void\s*)?\)\s*\{").unwrap()
    });
    let Some(c) = MAIN.captures(&src.masked) else {
        return;
    };
    let key = path.replace('\\', "/");
    out.extend(src.serve(
        PROTOCOL,
        SPACE,
        &key,
        c.get(1).unwrap().start(),
        "match=path",
    ));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn applies_needs_a_stage_extension_before_a_quote_or_dot() {
        assert!(applies("cpp", r#"load("a.vert")"#));
        assert!(applies("cpp", "load('a.frag.spv')"));
        assert!(applies("cpp", "x.spv"));
        assert!(!applies("cpp", "a.component(); b.vertex = 1;"));
        assert!(!applies("cpp", "a.comp + 1"));
        assert!(applies("glsl", "void main() {}"));
        assert!(!applies("glsl", "void f() {}"));
    }

    fn keys(src: &str) -> Vec<String> {
        let s = Source::new(src);
        let mut out = Vec::new();
        collect("cpp", "host.cpp", &s, &mut out);
        out.into_iter().map(|v| v.name).collect()
    }

    #[test]
    fn host_strings_naming_shaders_are_loads() {
        assert_eq!(
            keys(
                "auto a = loadShader(getShadersPath() + \"computeparticles/particle.comp.spv\", s);\n\
                 auto b = load(\"./shaders/blur.frag\");\n\
                 auto c = readFile(\"shader.spv\");\n\
                 auto d = fmt(\"${dir}/fx/glow.vert\");\n\
                 auto e = std::string(\"README.md\");\n\
                 // auto f = load(\"commented.comp.spv\");\n"
            ),
            vec![
                "computeparticles/particle.comp",
                "shaders/blur.frag",
                "shader",
                "fx/glow.vert",
            ]
        );
    }

    #[test]
    fn single_quotes_and_backslashes() {
        assert_eq!(
            keys("FragmentProgram.fromAsset('shaders\\\\ripple.frag');"),
            vec!["shaders/ripple.frag"]
        );
    }

    #[test]
    fn a_shader_serves_its_path_at_main() {
        let s =
            Source::new("#version 450\nvoid helper() {}\nvoid main() { helper(); }\n");
        let mut out = Vec::new();
        collect("glsl", "/r/shaders/x.comp", &s, &mut out);
        assert_eq!(out.len(), 1);
        assert_eq!(out[0].name, "/r/shaders/x.comp");
        assert_eq!(out[0].site_line, 3);
    }
}
