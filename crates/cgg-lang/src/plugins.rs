pub mod apex;
pub mod asm;
pub mod asyncapi;
pub(crate) mod attrs;
pub mod bash;
pub mod c;
pub(crate) mod c_family;
pub mod c_macro;
mod c_values;
pub mod cfg;
pub mod clojure;
pub mod cmake;
pub mod cpp;
pub mod csharp;
pub mod dart;
pub mod dynuse;
pub mod elixir;
pub mod erlang;
pub mod fortran;
pub mod fsharp;
mod generated;
pub mod go;
pub mod graphql;
pub mod groovy;
#[cfg(test)]
mod groovy_next;
pub mod haskell;
pub mod hcl;
pub mod java;
mod java_lombok;
pub use java_lombok::{
    DELEGATE_KIND as LOMBOK_DELEGATE_KIND,
    DELEGATE_TARGET_ATTR as LOMBOK_DELEGATE_TARGET_ATTR,
    settle_delegates as settle_lombok_delegates,
};
pub mod javascript;
pub mod julia;
pub mod kivy;
pub mod kotlin;
pub mod lean;
pub mod lua;
pub(crate) mod manifest;
mod markup;
pub mod nix;
pub mod objc;
pub mod ocaml;
pub mod openapi;
pub mod perl;
pub mod php;
pub mod powershell;
pub(crate) mod preproc;
pub mod proto;
pub mod python;
pub mod r;
pub(crate) mod registrar;
pub mod ruby;
pub mod rust;
mod rust_macro;
pub mod scala;
pub mod smithy;
pub mod solidity;
pub mod sql;
pub mod starlark;
pub mod structured;
pub mod swift;
pub mod typescript;
pub mod verilog;
pub mod vhdl;
pub mod zig;

use crate::PluginRegistry;

/// Extract the signature from a function/method node's full text.
///
/// Takes everything up to (but not including) the opening body delimiter
/// (`{`, or `:` followed by newline for Python), collapses internal
/// whitespace, and trims trailing artifacts.
/// How many arguments an argument-list node passes: its named children,
/// comments aside. For [`cgg_core::RefRecord::arity`], in languages that
/// overload by parameter count.
pub(crate) fn arg_count(args: tree_sitter::Node) -> u32 {
    let mut c = args.walk();
    args.named_children(&mut c)
        .filter(|n| !n.kind().contains("comment"))
        .count() as u32
}

pub fn extract_signature(full_text: &str) -> String {
    // Find the body start: first `{` at depth 0, or `:` at depth 0
    // that is followed by a newline (Python/Ruby body delimiter).
    let mut depth = 0i32;
    let mut sig_end = full_text.len();
    for (i, ch) in full_text.char_indices() {
        match ch {
            '(' | '[' | '<' => depth += 1,
            ')' | ']' | '>' => depth = (depth - 1).max(0),
            '{' if depth == 0 => {
                sig_end = i;
                break;
            }
            ':' if depth == 0 => {
                // Only treat as body delimiter if followed by newline/space+code
                // (not a type annotation like `x: int`)
                let rest = &full_text[i + 1..];
                let next_non_ws = rest.trim_start();
                if rest.starts_with('\n')
                    || rest.starts_with("\r\n")
                    || (next_non_ws.len() < rest.len()
                        && !next_non_ws.is_empty()
                        && !next_non_ws.starts_with(':'))
                {
                    // Check if we're past the closing paren (signature is complete)
                    let before = &full_text[..i];
                    let open = before.chars().filter(|&c| c == '(').count();
                    let close = before.chars().filter(|&c| c == ')').count();
                    if open > 0 && open == close {
                        sig_end = i;
                        break;
                    }
                }
            }
            _ => {}
        }
    }
    let raw = &full_text[..sig_end];
    // Collapse whitespace (newlines, indentation) into single spaces.
    let collapsed: String = raw.split_whitespace().collect::<Vec<_>>().join(" ");
    collapsed
        .trim_end_matches('{')
        .trim_end_matches(':')
        .trim_end_matches('=')
        .trim()
        .to_string()
}

/// Register every v1 plugin into `reg`.
pub fn register_all(reg: &mut PluginRegistry) {
    reg.register(Box::new(rust::RustPlugin));
    reg.register(Box::new(python::PythonPlugin));
    reg.register(Box::new(kivy::KivyPlugin));
    reg.register(Box::new(javascript::JavaScriptPlugin));
    reg.register(Box::new(typescript::TypeScriptPlugin));
    reg.register(Box::new(go::GoPlugin));
    reg.register(Box::new(java::JavaPlugin));
    reg.register(Box::new(apex::ApexPlugin));
    reg.register(Box::new(kotlin::KotlinPlugin));
    reg.register(Box::new(c::CPlugin));
    reg.register(Box::new(cpp::CppPlugin));
    reg.register(Box::new(csharp::CSharpPlugin));
    reg.register(Box::new(bash::BashPlugin));
    reg.register(Box::new(ruby::RubyPlugin));
    reg.register(Box::new(swift::SwiftPlugin));
    reg.register(Box::new(lua::LuaPlugin));
    reg.register(Box::new(php::PhpPlugin));
    reg.register(Box::new(dart::DartPlugin));
    reg.register(Box::new(scala::ScalaPlugin));
    reg.register(Box::new(hcl::HclPlugin));
    reg.register(Box::new(zig::ZigPlugin));
    reg.register(Box::new(objc::ObjcPlugin));
    reg.register(Box::new(r::RPlugin));
    reg.register(Box::new(groovy::GroovyPlugin));
    reg.register(Box::new(julia::JuliaPlugin));
    reg.register(Box::new(perl::PerlPlugin));
    reg.register(Box::new(elixir::ElixirPlugin));
    reg.register(Box::new(erlang::ErlangPlugin));
    reg.register(Box::new(fortran::FortranPlugin));
    reg.register(Box::new(clojure::ClojurePlugin));
    reg.register(Box::new(haskell::HaskellPlugin));
    reg.register(Box::new(ocaml::OcamlPlugin));
    reg.register(Box::new(powershell::PowerShellPlugin));
    reg.register(Box::new(solidity::SolidityPlugin));
    reg.register(Box::new(fsharp::FsharpPlugin));
    reg.register(Box::new(starlark::StarlarkPlugin));
    reg.register(Box::new(cmake::CmakePlugin));
    reg.register(Box::new(nix::NixPlugin));
    reg.register(Box::new(verilog::VerilogPlugin));
    reg.register(Box::new(vhdl::VhdlPlugin));
    reg.register(Box::new(asm::AsmPlugin));
    reg.register(Box::new(smithy::SmithyPlugin));
    reg.register(Box::new(proto::ProtoPlugin));
    reg.register(Box::new(graphql::GraphqlPlugin));
    reg.register(Box::new(openapi::OpenApiPlugin));
    reg.register(Box::new(asyncapi::AsyncApiPlugin));
    reg.register(Box::new(lean::LeanPlugin));
    reg.register(Box::new(sql::SqlPlugin));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_plugin_returns_a_language() {
        let mut reg = PluginRegistry::new();
        register_all(&mut reg);
        for p in reg.all() {
            let _ = p.ts_language();
            assert!(!p.extensions().is_empty(), "{} has no extensions", p.id());
        }
    }
}
