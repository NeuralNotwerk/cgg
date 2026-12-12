//! GLSL shaders (`.glsl`, `.comp`, `.vert`, `.frag`, …): OpenGL and
//! Vulkan GPU programs.
//!
//! The grammar (`tree-sitter-glsl`) extends tree-sitter-c's, so the C
//! plugin's walker reads it as it reads C: functions, calls, `#include`
//! (`GL_GOOGLE_include_directive`) and function-like `#define`s. The facts
//! are then relabelled `glsl`: a shader is its own language, never bound
//! by name from C or C++ host code, which reaches it only by loading it
//! (`cgg_lang::bridges::shaders`). A shader's `main` is the stage's entry
//! (rule `glsl-shader`).

use std::path::Path;

use cgg_core::{FileFacts, FileId};
use tree_sitter::Tree;

use crate::LanguagePlugin;

#[derive(Debug)]
pub struct GlslPlugin;

/// Shader-stage and library extensions glslang and glslc read by
/// default (`.mesh`/`.task` are left out: other tools write text files
/// under those names).
pub const GLSL_EXTENSIONS: &[&str] = &[
    ".glsl", ".comp", ".vert", ".frag", ".geom", ".tesc", ".tese", ".rgen", ".rint",
    ".rahit", ".rchit", ".rmiss", ".rcall",
];

impl LanguagePlugin for GlslPlugin {
    fn id(&self) -> &'static str {
        "glsl"
    }
    fn extensions(&self) -> &'static [&'static str] {
        GLSL_EXTENSIONS
    }

    /// The C walker's: it is what reads the file.
    fn signals(&self) -> crate::PluginSignals {
        super::c::CPlugin.signals()
    }

    fn ts_language(&self) -> tree_sitter::Language {
        tree_sitter_glsl::LANGUAGE_GLSL.into()
    }

    fn extract(
        &self,
        ctx: &crate::ExtractCtx<'_>,
        file: FileId,
        path: &Path,
        tree: &Tree,
        source: &[u8],
    ) -> FileFacts {
        let mut facts = super::c::CPlugin.extract(ctx, file, path, tree, source);
        facts.language = "glsl".to_string();
        facts
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn facts(src: &str) -> FileFacts {
        let p = GlslPlugin;
        let mut parser = tree_sitter::Parser::new();
        parser.set_language(&p.ts_language()).unwrap();
        let tree = parser.parse(src, None).unwrap();
        p.extract(
            &crate::ExtractCtx::plain(),
            FileId(0),
            Path::new("s.comp"),
            &tree,
            src.as_bytes(),
        )
    }

    #[test]
    fn a_compute_shader_has_its_functions_calls_and_includes() {
        let f = facts(
            "#version 450\n\
             #extension GL_GOOGLE_include_directive : require\n\
             #include \"types.glsl\"\n\
             layout(local_size_x = 64) in;\n\
             layout(binding = 0) buffer Data { float d[]; };\n\
             float sq(float x) { return x * x; }\n\
             void main() {\n\
               uint i = gl_GlobalInvocationID.x;\n\
               d[i] = sq(d[i]);\n\
               barrier();\n\
             }\n",
        );
        assert_eq!(f.language, "glsl");
        let defs: Vec<&str> = f
            .definitions
            .iter()
            .map(|d| d.simple_name.as_str())
            .collect();
        assert_eq!(defs, vec!["sq", "main"]);
        let calls: Vec<&str> = f.references.iter().map(|r| r.name.as_str()).collect();
        assert!(calls.contains(&"sq"), "{calls:?}");
        assert!(calls.contains(&"barrier"), "{calls:?}");
        assert!(
            f.imports.iter().any(|i| i.path.contains("types.glsl")),
            "{:?}",
            f.imports
        );
    }
}
