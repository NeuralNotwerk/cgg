//! Functions a file uses by the C symbol another language defines: .NET
//! `[DllImport]` stubs, cgo's `C.f()`, and names looked up in a library
//! loaded at run time (`ctypes`, cffi, `dlsym`, `GetProcAddress`).
//!
//! Rust's `extern` blocks and library lookups are its plugin's.

use cgg_core::{FileFacts, ForeignDecl, SymbolLookup};
use tree_sitter::Tree;

use crate::externals::{ffi, library_symbols, memmem};

/// A file spelling none of its language's words uses no such symbol.
const WORDS: &[(&str, &[&str])] = &[
    ("csharp", &["DllImport", "LibraryImport"]),
    ("fsharp", &["DllImport"]),
    ("go", &["import \"C\"", "purego", "GetProcAddress", "DLL("]),
    ("python", &["ctypes", "CDLL", "dlopen"]),
    ("c", &["dlsym", "GetProcAddress"]),
    ("cpp", &["dlsym", "GetProcAddress"]),
    ("objc", &["dlsym"]),
    ("javascript", &["koffi", "ffi-napi", "Deno.dlopen"]),
    ("typescript", &["koffi", "ffi-napi", "Deno.dlopen"]),
    ("swift", &["dlsym"]),
];

/// Whether the file may use one.
pub fn applies(language: &str, src: &[u8]) -> bool {
    WORDS
        .iter()
        .find(|(l, _)| *l == language)
        .is_some_and(|(_, words)| words.iter().any(|w| memmem(src, w.as_bytes())))
}

/// Record them.
pub fn collect(tree: &Tree, src: &[u8], facts: &mut FileFacts) {
    match facts.language.as_str() {
        "csharp" | "fsharp" => stubs(src, facts),
        "go" => {
            facts
                .symbol_lookups
                .extend(library_symbols("go", tree, src));
            cgo_calls(src, facts);
        }
        language => {
            let found = library_symbols(language, tree, src);
            facts.symbol_lookups.extend(found);
        }
    }
}

/// `[DllImport("lib", EntryPoint = "f")] static extern T Name(...)`.
fn stubs(src: &[u8], facts: &mut FileFacts) {
    for u in ffi::foreign_decls(&facts.language, src) {
        let stub = facts.definitions.iter().find(|d| {
            d.simple_name == u.alias
                && (d
                    .start_byte
                    .min(d.decl_start.map_or(d.start_byte, |(_, b)| b))
                    ..d.end_byte)
                    .contains(&u.site_byte)
        });
        if let Some(d) = stub {
            facts.foreign_decls.push(ForeignDecl {
                start_byte: d.start_byte,
                symbol: u.symbol,
                library: u.module,
                loaded: true,
                rust_abi: false,
            });
        }
    }
}

/// `C.f(x)` in a file that imports `"C"`, but for the functions the comment
/// above the import defines itself.
fn cgo_calls(src: &[u8], facts: &mut FileFacts) {
    if !facts.imports.iter().any(|i| i.path == "C") {
        return;
    }
    let text = String::from_utf8_lossy(src);
    let preamble = text.split("import \"C\"").next().unwrap_or("");
    for r in &facts.references {
        if r.receiver_hint == "C" && !r.value_ref && !defines(preamble, &r.name) {
            facts.symbol_lookups.push(SymbolLookup {
                name: r.name.clone(),
                site_line: r.site_line,
                site_byte: r.site_byte,
                linked: true,
                ..Default::default()
            });
        }
    }
}

/// Whether C text defines a function or a macro of this name.
fn defines(c: &str, name: &str) -> bool {
    c.match_indices(name).any(|(i, _)| {
        let ident = |c: char| c.is_alphanumeric() || c == '_';
        if c[..i].ends_with(ident) {
            return false;
        }
        let rest = &c[i + name.len()..];
        let line = c[..i].rsplit('\n').next().unwrap_or("");
        if line.trim_end().ends_with("#define") {
            return !rest.starts_with(ident);
        }
        let Some(list) = rest.trim_start().strip_prefix('(') else {
            return false;
        };
        list.find([';', '{'])
            .is_some_and(|e| list[e..].starts_with('{'))
            && !line.contains(['=', '('])
    })
}

#[cfg(test)]
mod tests {
    use super::defines;

    #[test]
    fn a_preamble_defines_its_own_functions() {
        let c = "// #include <x.h>\n// #define twice(a) ((a)*2)\n\
                 // static int add(int a,\n//    int b) { return sub(a); }\n\
                 // int sub(int a);\n";
        assert!(defines(c, "add"));
        assert!(defines(c, "twice"));
        for n in ["sub", "ad", "x", "a"] {
            assert!(!defines(c, n), "{n}");
        }
    }
}
