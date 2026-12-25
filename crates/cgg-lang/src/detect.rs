//! Language detection.
//!
//! Rules, applied top-to-bottom; the first rule to name a language
//! wins:
//!
//! 1. **Shebang** — if the file starts with `#!`, the interpreter is
//!    read from the first line: the basename of the program, or of the
//!    first operand after `env` (its options and `NAME=value` settings
//!    skipped). It must equal a plugin's registered shebang keyword, or
//!    be that keyword followed by a version (`python3.11`, `lua5.4`).
//!    A keyword is never matched as a substring of the line, so
//!    `pwsh` is not `sh` and `zsh-wrapper` is nothing.
//!    `detected_via = "shebang:<word>"`.
//! 2. **File name** — an exact, case-sensitive match against each
//!    plugin's file-name list (`CMakeLists.txt`, `BUILD`, `Gemfile`):
//!    formats whose files carry no extension.
//!    `detected_via = "filename:<name>"`. Detection runs on what the
//!    walker emits, so the deny list and `.gitignore` still apply.
//! 3. **Structured API descriptors** — for `.yaml`/`.yml`/`.json`, sniff
//!    the head for a root `openapi:`/`swagger:`/`asyncapi:` key and route
//!    to the OpenAPI or AsyncAPI plugin. No match → `Unknown` (these
//!    extensions never fall through to the extension rule, so ordinary
//!    config/data YAML/JSON is left alone). `detected_via = "content:<id>"`.
//! 4. **Extension** — case-insensitive match against each plugin's
//!    extension list. `detected_via = "extension:<ext>"`.
//! 5. **`.h` ambiguity** — if the extension is `.h`, C++-only syntax in
//!    its first 256 KiB (a line beginning `virtual`, a struct with a
//!    member function, a reference parameter) picks C++
//!    (`detected_via = "header-content:cpp"`); what sits under
//!    `#ifdef __cplusplus` in a header C also reads counts only when it
//!    defines a namespace, a template or a class. Otherwise look for a
//!    sibling file with the same stem and a C++ extension
//!    (`.cpp`, `.cc`, `.cxx`, `.hpp`, `.hh`, `.hxx`, `.C`, or CUDA/HIP
//!    `.cu`, `.cuh`, `.hip`) inside the same
//!    directory. If present, pick C++; else C.
//!    `detected_via = "header-heuristic:cpp"` or `"header-heuristic:c"`.
//! 6. **Unknown** — returns [`DetectVerdict::Unknown`], which callers
//!    translate to `SkipReason::UnknownExtension` in the audit log.

use std::fs;
use std::path::Path;

use crate::header_sniff::{self, Line};
use crate::{PluginRegistry, TreeFiles};

/// Result of running the detector on a single path.
#[derive(Debug, Clone)]
pub struct DetectResult {
    pub verdict: DetectVerdict,
    /// Human-readable label for the audit log, e.g. `"extension:.py"`,
    /// `"shebang:python3"`, `"header-heuristic:cpp"`.
    pub detected_via: String,
}

/// Verdict portion of [`DetectResult`].
#[derive(Debug, Clone, Eq, PartialEq)]
pub enum DetectVerdict {
    /// Plugin id (`"rust"`, `"python"`, `"cpp"`, …) that should own
    /// the file.
    Language(&'static str),
    /// No plugin claimed the file.
    Unknown,
}

#[derive(Debug)]
pub struct LanguageDetector<'r> {
    registry: &'r PluginRegistry,
    tree_files: Option<&'r TreeFiles>,
}

impl<'r> LanguageDetector<'r> {
    pub fn new(registry: &'r PluginRegistry) -> Self {
        Self {
            registry,
            tree_files: None,
        }
    }

    /// The same detector, knowing which files the walk admitted: what
    /// tells a plain `.h` beside a C++ source from a C one. Without them
    /// such a header is C.
    #[must_use]
    pub fn with_tree_files(self, tree_files: &'r TreeFiles) -> Self {
        Self {
            tree_files: Some(tree_files),
            ..self
        }
    }

    /// Detect the language of a file at `path`. The function may read
    /// the first line of the file for shebang checks, and asks the walked
    /// files (`with_tree_files`) for a same-stem C++ sibling of a `.h`;
    /// neither opens the full file.
    pub fn detect(&self, path: &Path) -> DetectResult {
        // --- Rule 1: shebang --------------------------------------------------
        if let Some(line) = read_shebang(path)
            && let Some(interp) = shebang_interpreter(&line)
        {
            for plugin in self.registry.all() {
                for &needle in plugin.shebangs() {
                    if interpreter_matches(interp, needle) {
                        return DetectResult {
                            verdict: DetectVerdict::Language(plugin.id()),
                            detected_via: format!("shebang:{needle}"),
                        };
                    }
                }
            }
        }

        // --- Rule 1a: file name ----------------------------------------------
        // Build and task files that have no extension (`CMakeLists.txt`,
        // `BUILD`, `Gemfile`). Exact and case-sensitive:
        // `BUILD.md` and `build` are not Starlark.
        if let Some(name) = path.file_name().and_then(|n| n.to_str()) {
            for plugin in self.registry.all() {
                if plugin.filenames().contains(&name) {
                    return DetectResult {
                        verdict: DetectVerdict::Language(plugin.id()),
                        detected_via: format!("filename:{name}"),
                    };
                }
            }
        }

        // --- Rule 1b: structured API descriptors -----------------------------
        // `.yaml` / `.yml` / `.json` carry no language by extension alone, so
        // sniff their content for a root `openapi:` / `swagger:` / `asyncapi:`
        // key (required, near the top of every such document). A match routes
        // to the OpenAPI or AsyncAPI plugin; anything else stays Unknown, so
        // ordinary config/data YAML/JSON is unaffected. This deliberately does
        // not fall through to the extension rule — no other plugin owns these.
        if let Some(ext) = extension(path) {
            let lower = ext.to_ascii_lowercase();
            if matches!(lower.as_str(), ".yaml" | ".yml" | ".json") {
                let head = read_head(path, 64 << 10);
                if let Some(id) = sniff_descriptor_head(&head) {
                    return DetectResult {
                        verdict: DetectVerdict::Language(id),
                        detected_via: format!("content:{id}"),
                    };
                }
                // An AWS Systems Manager document: read as the language of
                // the scripts its steps run (`cgg_lang::ssm`).
                if let Some(id) = sniff_ssm_document(path, &head) {
                    return DetectResult {
                        verdict: DetectVerdict::Language(id),
                        detected_via: crate::ssm::DETECTED_VIA.to_string(),
                    };
                }
                return DetectResult {
                    verdict: DetectVerdict::Unknown,
                    detected_via: "none".to_string(),
                };
            }
        }

        // `.cls` is an Apex class or a LaTeX document class; the latter
        // opens with `%` comments or `\` commands.
        if extension(path).is_some_and(|e| e.eq_ignore_ascii_case(".cls"))
            && is_latex(path)
        {
            return DetectResult {
                verdict: DetectVerdict::Unknown,
                detected_via: "content:latex".to_string(),
            };
        }

        // --- Rule 2: extension ------------------------------------------------
        if let Some(ext) = extension(path) {
            // Case-sensitive match first (so `.C` stays C++).
            if let Some(lang) = self.match_ext(&ext) {
                // Rule 3: `.h` needs special handling, regardless of
                // whether extension matched C or C++ first.
                if ext.eq_ignore_ascii_case(".h") {
                    return header_verdict(path, self.tree_files);
                }
                return DetectResult {
                    verdict: DetectVerdict::Language(lang),
                    detected_via: format!("extension:{ext}"),
                };
            }

            // Case-insensitive fall-back.
            let lower = ext.to_ascii_lowercase();
            if let Some(lang) = self.match_ext(&lower) {
                if lower == ".h" {
                    return header_verdict(path, self.tree_files);
                }
                return DetectResult {
                    verdict: DetectVerdict::Language(lang),
                    detected_via: format!("extension:{lower}"),
                };
            }
        }

        DetectResult {
            verdict: DetectVerdict::Unknown,
            detected_via: "none".to_string(),
        }
    }

    fn match_ext(&self, ext: &str) -> Option<&'static str> {
        for plugin in self.registry.all() {
            for &e in plugin.extensions() {
                if e == ext {
                    return Some(plugin.id());
                }
            }
        }
        None
    }
}

fn extension(path: &Path) -> Option<String> {
    path.extension()
        .and_then(|e| e.to_str())
        .map(|e| format!(".{e}"))
}

/// Sniff a YAML/JSON file for an OpenAPI/Swagger or AsyncAPI root key.
///
/// Returns the owning plugin id (`"openapi"` or `"asyncapi"`) or `None`.
/// `openapi:` and `swagger:` (Swagger 2.0) both map to the OpenAPI plugin.
/// These are required root keys, so they appear near the top of the
/// document; we read only a small head. Two matchers cover both layouts:
/// a line-leading `key:` (block YAML and pretty-printed JSON) and a quoted
/// `"key"` near the start of brace-led (minified) JSON.
/// Whether the file's first meaningful line is LaTeX: a `%` comment or a
/// `\command`.
fn is_latex(path: &Path) -> bool {
    use std::io::Read;
    let Ok(mut f) = fs::File::open(path) else {
        return false;
    };
    let mut buf = [0u8; 2048];
    let n = f.read(&mut buf).unwrap_or(0);
    let head = String::from_utf8_lossy(&buf[..n]);
    head.lines()
        .map(str::trim_start)
        .find(|l| !l.is_empty())
        .is_some_and(|l| l.starts_with('%') || l.starts_with('\\'))
}

/// The script language of an SSM document at `path`: a `schemaVersion` in
/// its first 64 KiB, then the whole document read.
fn sniff_ssm_document(path: &Path, head: &[u8]) -> Option<&'static str> {
    if !crate::ssm::may_be_document(head) {
        return None;
    }
    if fs::metadata(path).ok()?.len() > crate::ssm::MAX_DOCUMENT_BYTES as u64 {
        return None;
    }
    crate::ssm::language(&fs::read(path).ok()?)
}

/// Up to `limit` leading bytes of `path` (empty when unreadable).
fn read_head(path: &Path, limit: u64) -> Vec<u8> {
    use std::io::Read;
    let mut head = Vec::new();
    if let Ok(f) = fs::File::open(path) {
        let _ = f.take(limit).read_to_end(&mut head);
    }
    head
}

#[cfg(test)]
fn sniff_structured_descriptor(path: &Path) -> Option<&'static str> {
    sniff_descriptor_head(&read_head(path, 64 << 10))
}

/// The API-descriptor language a YAML/JSON file's head names: its first
/// 8 KiB, as before the head was shared with the SSM sniff.
fn sniff_descriptor_head(head: &[u8]) -> Option<&'static str> {
    let head = String::from_utf8_lossy(&head[..head.len().min(8192)]);

    const KEYS: &[(&str, &str)] = &[
        ("openapi", "openapi"),
        ("swagger", "openapi"),
        ("asyncapi", "asyncapi"),
    ];

    // Line-leading `key:` — YAML, and JSON with one key per line.
    for line in head.lines().take(64) {
        let t = line.trim_start().trim_start_matches(['"', '\'']);
        for (key, id) in KEYS {
            if let Some(rest) = t.strip_prefix(key) {
                let rest = rest.trim_start_matches(['"', '\'']).trim_start();
                if rest.starts_with(':') {
                    return Some(id);
                }
            }
        }
    }

    // Minified JSON: a quoted root key within the opening object.
    if head.trim_start().starts_with('{') {
        // Byte-slicing a `str` panics unless the index lands on a char
        // boundary, and 2048 lands mid-codepoint in any file whose first
        // 2 KiB contain non-ASCII text — a translation catalogue, say.
        // Walking back to the nearest boundary costs at most three bytes
        // of window and cannot fail.
        let mut end = head.len().min(2048);
        while end > 0 && !head.is_char_boundary(end) {
            end -= 1;
        }
        let window = &head[..end];
        for (key, id) in KEYS {
            if window.contains(&format!("\"{key}\"")) {
                return Some(id);
            }
        }
    }
    None
}

/// Read up to the first 256 bytes; if it starts with `#!`, return the
/// first line.
fn read_shebang(path: &Path) -> Option<String> {
    use std::io::Read;
    let mut f = fs::File::open(path).ok()?;
    let mut buf = [0u8; 256];
    let n = f.read(&mut buf).ok()?;
    let head = &buf[..n];
    if !head.starts_with(b"#!") {
        return None;
    }
    let end = head.iter().position(|&b| b == b'\n').unwrap_or(head.len());
    std::str::from_utf8(&head[..end])
        .ok()
        .map(|s| s.to_string())
}

/// The interpreter a shebang line names: the basename of the program
/// (`/usr/bin/perl -w` → `perl`), or, when that program is `env`, of
/// its first operand. `env`'s options (`-S`, `-i`, `-u NAME`,
/// `-C DIR`, `--split-string=…`) and `NAME=value` settings are skipped,
/// so `#!/usr/bin/env -S deno run` names `deno`. A Windows `.exe`
/// suffix is dropped.
fn shebang_interpreter(line: &str) -> Option<&str> {
    let rest = line.strip_prefix("#!")?;
    let mut toks = rest.split_whitespace();
    let prog = basename(toks.next()?);
    if prog != "env" {
        return Some(prog).filter(|p| !p.is_empty());
    }
    while let Some(t) = toks.next() {
        if let Some(v) = t.strip_prefix("--split-string=") {
            return Some(basename(v)).filter(|p| !p.is_empty());
        }
        if t.starts_with("--") {
            // `--unset NAME` / `--chdir DIR` take the next word unless
            // it is attached with `=`.
            if matches!(t, "--unset" | "--chdir") {
                toks.next();
            }
            continue;
        }
        if let Some(flags) = t.strip_prefix('-') {
            // `-Sdeno`: `-S` with its string attached.
            if let Some(attached) = flags.strip_prefix('S')
                && !attached.is_empty()
            {
                return Some(basename(attached));
            }
            // `-u NAME`, `-C DIR` and `-P PATH` take an argument; the
            // rest (`-i`, `-S`, `-v`, a bare `-`) do not.
            if matches!(flags, "u" | "C" | "P") {
                toks.next();
            }
            continue;
        }
        if t.contains('=') {
            continue;
        }
        return Some(basename(t)).filter(|p| !p.is_empty());
    }
    None
}

fn basename(p: &str) -> &str {
    let b = p.rsplit(['/', '\\']).next().unwrap_or(p);
    b.strip_suffix(".exe").unwrap_or(b)
}

/// `interp` is `needle`, or `needle` followed by a version made only of
/// digits and dots (`python3.11`, `lua5.4`, `perl5.36.0`). Anything
/// else after the keyword (`zsh-wrapper`, `nodemon`) is another program.
fn interpreter_matches(interp: &str, needle: &str) -> bool {
    match interp.strip_prefix(needle) {
        Some("") => true,
        Some(rest) => {
            rest.starts_with(|c: char| c.is_ascii_digit() || c == '.')
                && rest.chars().all(|c| c.is_ascii_digit() || c == '.')
        }
        None => false,
    }
}

/// Disambiguate `.h`: prefer C++ when the file content contains
/// C++-only syntax or a sibling source file with the same stem is C++.
fn header_verdict(path: &Path, tree_files: Option<&TreeFiles>) -> DetectResult {
    // Rule 3a: content sniffing — C++-only constructs in the first 8 KiB.
    if has_cpp_content(path) {
        return DetectResult {
            verdict: DetectVerdict::Language("cpp"),
            detected_via: "header-content:cpp".into(),
        };
    }

    // Rule 3b: sibling heuristic — `foo.h` next to `foo.cpp`.
    // CUDA and HIP sources are C++ (nvcc and hipcc compile them as such).
    // Only a sibling the walk admitted counts: the directory itself is
    // never listed.
    const CPP_EXTS: &[&str] = &[
        "cpp", "cc", "cxx", "hpp", "hh", "hxx", "C", "cu", "cuh", "hip",
    ];
    if let Some(files) = tree_files
        && CPP_EXTS
            .iter()
            .any(|ext| files.contains(&path.with_extension(ext)))
    {
        return DetectResult {
            verdict: DetectVerdict::Language("cpp"),
            detected_via: "header-heuristic:cpp".into(),
        };
    }

    // Rule 3c: an `@interface` or `@protocol` no C reader is kept from.
    if crate::plugins::objc::is_objc_header(&read_head(path, HEADER_SNIFF_BYTES)) {
        return DetectResult {
            verdict: DetectVerdict::Language("objc"),
            detected_via: "header-content:objc".into(),
        };
    }

    DetectResult {
        verdict: DetectVerdict::Language("c"),
        detected_via: "header-heuristic:c".into(),
    }
}

/// Read a `.h` file for C++-only syntax.
///
/// Returns `true` when the file almost certainly needs the C++ grammar.
/// Comments and string literals are stripped first, so a keyword inside
/// either does not count. Of what only a C++ compiler reads (`#ifdef
/// __cplusplus`) in a header C also reads, a definition counts
/// ([`defines_cpp`]) and the rest does not.
/// `extern "C"` is deliberately not a trigger — it is a C-linkage
/// declaration that is valid (and common) in headers consumed by both
/// languages.
fn has_cpp_content(path: &Path) -> bool {
    use std::io::Read;
    let Ok(f) = fs::File::open(path) else {
        return false;
    };
    let mut buf = Vec::new();
    if f.take(HEADER_SNIFF_BYTES).read_to_end(&mut buf).is_err() || buf.is_empty() {
        return false;
    }
    is_cpp_text(&String::from_utf8_lossy(&buf))
}

/// How much of a `.h` file is read for C++ syntax.
const HEADER_SNIFF_BYTES: u64 = 256 * 1024;

fn is_cpp_text(text: &str) -> bool {
    let (stripped, saw_raw_string) = strip_c_lexemes(text);
    // `R"(…)"` is C++. The stripper stops at it so the contents cannot
    // also be matched as code.
    if saw_raw_string {
        return true;
    }
    let Some((lines, guarded)) = header_sniff::code_lines(&stripped) else {
        return true;
    };
    lines.iter().any(|l| match l {
        // A trailing comment has already been removed, so
        // `#include <vector> // note` still matches, and a
        // commented-out include does not.
        Line::Include(t) => has_cpp_include(t),
        Line::Code(t) => is_cpp_line(t),
        Line::Macro(t) => has_scope_operator(t),
        _ => false,
    }) || header_sniff::declares_cpp(&lines)
        || guarded.iter().any(|t| defines_cpp(t))
}

/// Whether a line opens a C++ definition: a namespace, a template, a class
/// with a base, an access specifier or a virtual member. Under `#ifdef
/// __cplusplus` that is a body the C grammar cannot read, where a `using`,
/// a `noexcept` or a `#include <cstdint>` only dresses up the C API.
fn defines_cpp(t: &str) -> bool {
    if t.starts_with("namespace ") || t == "namespace" {
        return true;
    }
    if let Some(rest) = t.strip_prefix("template")
        && !rest.starts_with(|c: char| c.is_ascii_alphanumeric() || c == '_')
        && rest.trim_start().starts_with('<')
    {
        return true;
    }
    has_enum_class(t)
        || has_cxx_base_clause(t)
        || has_access_specifier(t)
        || has_virtual_member(t)
}

/// Whether a line of code opens with, or holds, something only C++ has.
fn is_cpp_line(t: &str) -> bool {
    defines_cpp(t)
        || t.starts_with("using ")
        // CUDA/HIP execution-space qualifiers: a header holding kernels or
        // device functions is compiled as C++ by nvcc and hipcc.
        || contains_word(t, "__global__")
        || contains_word(t, "__device__")
        || contains_word(t, "constexpr")
        || contains_word(t, "noexcept")
        || has_scope_operator(t)
}

/// `a::b`, `::b`: the scope operator, and not the two empty operand lists
/// of an inline assembly statement (`asm("…" :: "r"(x))`) or an
/// attribute's vendor (`[[gnu::packed]]`, which C23 has too).
fn has_scope_operator(line: &str) -> bool {
    line.match_indices("::").any(|(i, _)| {
        let attribute = line[..i]
            .rfind("[[")
            .is_some_and(|open| !line[open..i].contains("]]"));
        !attribute
            && line[i + 2..]
                .trim_start()
                .starts_with(|c: char| c.is_alphabetic() || matches!(c, '_' | '~' | '*'))
    })
}

/// C++ standard-library headers that have no `.h` suffix. Matched on
/// the leaf of an angle-bracket include, so `<vector>` and
/// `<experimental/filesystem>` count and `<stdio.h>` / `<MyHeader>` do
/// not. Sorted for binary search.
const CPP_STDLIB_HEADERS: &[&str] = &[
    "algorithm",
    "any",
    "array",
    "atomic",
    "barrier",
    "bit",
    "bitset",
    "cassert",
    "ccomplex",
    "cctype",
    "cerrno",
    "cfenv",
    "cfloat",
    "charconv",
    "chrono",
    "cinttypes",
    "ciso646",
    "climits",
    "clocale",
    "cmath",
    "codecvt",
    "compare",
    "complex",
    "concepts",
    "condition_variable",
    "coroutine",
    "csetjmp",
    "csignal",
    "cstdalign",
    "cstdarg",
    "cstdbool",
    "cstddef",
    "cstdint",
    "cstdio",
    "cstdlib",
    "cstring",
    "ctgmath",
    "ctime",
    "cuchar",
    "cwchar",
    "cwctype",
    "debugging",
    "deque",
    "exception",
    "execution",
    "expected",
    "filesystem",
    "flat_map",
    "flat_set",
    "format",
    "forward_list",
    "fstream",
    "functional",
    "future",
    "generator",
    "hazard_pointer",
    "initializer_list",
    "inplace_vector",
    "iomanip",
    "ios",
    "iosfwd",
    "iostream",
    "istream",
    "iterator",
    "latch",
    "limits",
    "linalg",
    "list",
    "locale",
    "map",
    "mdspan",
    "memory",
    "memory_resource",
    "mutex",
    "new",
    "numbers",
    "numeric",
    "optional",
    "ostream",
    "print",
    "queue",
    "random",
    "ranges",
    "ratio",
    "rcu",
    "regex",
    "scoped_allocator",
    "semaphore",
    "set",
    "shared_mutex",
    "source_location",
    "span",
    "spanstream",
    "sstream",
    "stack",
    "stacktrace",
    "stdexcept",
    "stdfloat",
    "stop_token",
    "streambuf",
    "string",
    "string_view",
    "strstream",
    "syncstream",
    "system_error",
    "text_encoding",
    "thread",
    "tuple",
    "type_traits",
    "typeindex",
    "typeinfo",
    "unordered_map",
    "unordered_set",
    "utility",
    "valarray",
    "variant",
    "vector",
    "version",
];

fn is_cpp_stdlib_header(name: &str) -> bool {
    CPP_STDLIB_HEADERS.binary_search(&name).is_ok()
}

/// `#include <vector>`, `#include <experimental/filesystem>`,
/// `#include <bits/stdc++.h>`. `#include_next` is a different directive.
/// Any other extensionless name (`<MyHeader>`) is not a signal: C
/// projects include those too.
fn has_cpp_include(line: &str) -> bool {
    let Some(rest) = line.strip_prefix("#include") else {
        return false;
    };
    if rest.starts_with(|c: char| c.is_ascii_alphanumeric() || c == '_') {
        return false;
    }
    let rest = rest.trim_start();
    let Some(rest) = rest.strip_prefix('<') else {
        return false;
    };
    let Some(end) = rest.find('>') else {
        return false;
    };
    let inner = &rest[..end];
    if inner.contains("++") {
        return true;
    }
    // HIP's kernel-language header is C++ only (its C API is
    // `hip_runtime_api.h`).
    if inner == "hip/hip_runtime.h" {
        return true;
    }
    let leaf = inner.rsplit('/').next().unwrap_or(inner);
    is_cpp_stdlib_header(leaf)
}

/// `enum class` / `enum struct`, but not `enum classification`.
fn has_enum_class(line: &str) -> bool {
    let Some(rest) = line.strip_prefix("enum") else {
        return false;
    };
    if !rest.starts_with(|c: char| c.is_whitespace()) {
        return false;
    }
    let rest = rest.trim_start();
    for kw in ["class", "struct"] {
        if let Some(after) = rest.strip_prefix(kw)
            && (after.is_empty()
                || after.starts_with(|c: char| !c.is_ascii_alphanumeric() && c != '_'))
        {
            return true;
        }
    }
    false
}

/// `class Foo: public Bar`, `class Foo :public Bar`, `struct S final`.
/// A colon inside the brace (`struct Foo { int x : 3; }`) is a bitfield.
/// A single colon is required, so `::` alone does not count here.
fn has_cxx_base_clause(line: &str) -> bool {
    let rest = if let Some(r) = line.strip_prefix("class ") {
        r
    } else if let Some(r) = line.strip_prefix("struct ") {
        r
    } else {
        return false;
    };
    let head = match rest.find('{') {
        Some(i) => &rest[..i],
        None => rest,
    };
    if contains_word(head, "final") {
        return true;
    }
    let b = head.as_bytes();
    let mut i = 0;
    while i < b.len() {
        if b[i] == b':' {
            let prev = i > 0 && b[i - 1] == b':';
            let next = i + 1 < b.len() && b[i + 1] == b':';
            if !prev && !next {
                return true;
            }
            if next {
                i += 1;
            }
        }
        i += 1;
    }
    false
}

/// `public:`, `public :`, `public: void draw();`.
fn has_access_specifier(line: &str) -> bool {
    for kw in ["public", "private", "protected"] {
        let Some(rest) = line.strip_prefix(kw) else {
            continue;
        };
        if rest.starts_with(|c: char| c.is_ascii_alphanumeric() || c == '_') {
            continue;
        }
        if rest.trim_start().starts_with(':') {
            return true;
        }
    }
    false
}

/// `virtual` introducing a member declaration (`virtual void f() = 0;`,
/// `virtual ~Shape()`): the keyword at the start of the line, followed by
/// a name or a destructor's `~`. C has no `virtual`; a C identifier of
/// that name is never followed by another name.
fn has_virtual_member(line: &str) -> bool {
    line.strip_prefix("virtual").is_some_and(|rest| {
        rest.starts_with(char::is_whitespace)
            && rest
                .trim_start()
                .starts_with(|c: char| c.is_ascii_alphabetic() || c == '_' || c == '~')
    })
}

fn contains_word(line: &str, word: &str) -> bool {
    let b = line.as_bytes();
    let w = word.as_bytes();
    if w.is_empty() || b.len() < w.len() {
        return false;
    }
    let mut i = 0;
    while i + w.len() <= b.len() {
        if &b[i..i + w.len()] == w {
            let before_ok = i == 0 || !is_ident_byte(b[i - 1]);
            let after = i + w.len();
            let after_ok = after == b.len() || !is_ident_byte(b[after]);
            if before_ok && after_ok {
                return true;
            }
        }
        i += 1;
    }
    false
}

fn is_ident_byte(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b == b'_'
}

/// Strip comments and string/character literals so keyword detection
/// does not match inside them. Newlines are preserved. A C++ raw
/// string (`R"delim(…)delim"`) is reported and the scan stops: the
/// file is C++, and the contents must not be read as code.
fn strip_c_lexemes(src: &str) -> (String, bool) {
    let mut out = String::with_capacity(src.len());
    let mut chars = src.chars().peekable();
    let mut prev_ident = false;
    while let Some(c) = chars.next() {
        if c == '/' && chars.peek() == Some(&'*') {
            chars.next();
            prev_ident = false;
            loop {
                match chars.next() {
                    Some('*') if chars.peek() == Some(&'/') => {
                        chars.next();
                        break;
                    }
                    Some('\n') => out.push('\n'),
                    None => break,
                    _ => {}
                }
            }
        } else if c == '/' && chars.peek() == Some(&'/') {
            prev_ident = false;
            for d in chars.by_ref() {
                if d == '\n' {
                    out.push('\n');
                    break;
                }
            }
        } else if c == 'R' && !prev_ident && chars.peek() == Some(&'"') {
            return (out, true);
        } else if c == '"' || c == '\'' {
            let quote = c;
            prev_ident = false;
            out.push(' ');
            while let Some(d) = chars.next() {
                if d == '\\' {
                    chars.next();
                    continue;
                }
                if d == '\n' {
                    out.push('\n');
                    break;
                }
                if d == quote {
                    break;
                }
            }
        } else {
            prev_ident = c == '_' || c.is_ascii_alphanumeric();
            out.push(c);
        }
    }
    (out, false)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use std::io::Write;
    use tempfile::TempDir;

    use crate::PluginRegistry;

    fn reg() -> PluginRegistry {
        PluginRegistry::with_v1_plugins()
    }

    fn write(dir: &Path, name: &str, body: &[u8]) {
        let p = dir.join(name);
        if let Some(parent) = p.parent() {
            fs::create_dir_all(parent).unwrap();
        }
        fs::File::create(&p).unwrap().write_all(body).unwrap();
    }

    #[test]
    fn each_v1_extension_detects() {
        let reg = reg();
        let det = LanguageDetector::new(&reg);
        let tmp = TempDir::new().unwrap();
        let cases: &[(&str, &str)] = &[
            ("a.rs", "rust"),
            ("b.py", "python"),
            ("c.js", "javascript"),
            ("d.mjs", "javascript"),
            ("e.ts", "typescript"),
            ("f.tsx", "typescript"),
            ("g.go", "go"),
            ("h.java", "java"),
            ("i.c", "c"),
            ("j.cpp", "cpp"),
            ("k.cc", "cpp"),
            ("l.cs", "csharp"),
        ];
        for (name, expected) in cases {
            write(tmp.path(), name, b"// noop\n");
            let r = det.detect(&tmp.path().join(name));
            assert_eq!(
                r.verdict,
                DetectVerdict::Language(expected),
                "expected {} -> {}, got {:?}",
                name,
                expected,
                r.verdict
            );
            assert!(r.detected_via.starts_with("extension:"));
        }
    }

    #[test]
    fn python_shebang_beats_extension() {
        let reg = reg();
        let det = LanguageDetector::new(&reg);
        let tmp = TempDir::new().unwrap();
        // Extension is `.txt`, unknown — but shebang says python.
        write(tmp.path(), "tool", b"#!/usr/bin/env python3\nprint(1)\n");
        let r = det.detect(&tmp.path().join("tool"));
        assert_eq!(r.verdict, DetectVerdict::Language("python"));
        assert_eq!(r.detected_via, "shebang:python3");
    }

    #[test]
    fn node_shebang_maps_to_javascript() {
        let reg = reg();
        let det = LanguageDetector::new(&reg);
        let tmp = TempDir::new().unwrap();
        write(
            tmp.path(),
            "script",
            b"#!/usr/bin/env node\nconsole.log(1)\n",
        );
        let r = det.detect(&tmp.path().join("script"));
        assert_eq!(r.verdict, DetectVerdict::Language("javascript"));
        assert_eq!(r.detected_via, "shebang:node");
    }

    fn detect_one(name: &str, body: &[u8]) -> DetectResult {
        let reg = reg();
        let det = LanguageDetector::new(&reg);
        let tmp = TempDir::new().unwrap();
        write(tmp.path(), name, body);
        det.detect(&tmp.path().join(name))
    }

    #[test]
    fn shebang_matches_the_interpreter_not_a_substring() {
        let cases: &[(&[u8], Option<&str>, &str)] = &[
            // `pwsh` and `powershell` contain `sh`; they are PowerShell.
            (b"#!/usr/bin/env pwsh\n", Some("powershell"), "shebang:pwsh"),
            (
                b"#!/usr/bin/powershell\n",
                Some("powershell"),
                "shebang:powershell",
            ),
            // `ts-node` contains `node`; it is TypeScript.
            (
                b"#!/usr/bin/env ts-node\n",
                Some("typescript"),
                "shebang:ts-node",
            ),
            (b"#!/usr/bin/env tsx\n", Some("typescript"), "shebang:tsx"),
            (
                b"#!/usr/bin/env -S deno run --allow-net\n",
                Some("typescript"),
                "shebang:deno",
            ),
            (
                b"#!/usr/bin/env --split-string=deno run\n",
                Some("typescript"),
                "shebang:deno",
            ),
            (b"#!/bin/zsh\n", Some("bash"), "shebang:zsh"),
            (b"#!/bin/sh -e\n", Some("bash"), "shebang:sh"),
            (b"#! /bin/bash\r\n", Some("bash"), "shebang:bash"),
            (b"#!/usr/bin/perl -w\n", Some("perl"), "shebang:perl"),
            (
                b"#!/usr/bin/env -i PATH=/bin lua\n",
                Some("lua"),
                "shebang:lua",
            ),
            (
                b"#!/usr/bin/env -u HOME python3\n",
                Some("python"),
                "shebang:python3",
            ),
            (
                b"#!/usr/local/bin/python3.11\n",
                Some("python"),
                "shebang:python3",
            ),
            (b"#!/usr/bin/lua5.4\n", Some("lua"), "shebang:lua"),
            (
                b"#!/usr/bin/env -S scala-cli shebang\n",
                Some("scala"),
                "shebang:scala-cli",
            ),
            (
                b"#!/usr/bin/env vpython3\n",
                Some("python"),
                "shebang:vpython3",
            ),
        ];
        for (body, lang, via) in cases {
            let r = detect_one("script", body);
            let shown = String::from_utf8_lossy(body);
            match lang {
                Some(l) => {
                    assert_eq!(r.verdict, DetectVerdict::Language(l), "{shown}");
                    assert_eq!(r.detected_via, *via, "{shown}");
                }
                None => assert_eq!(r.verdict, DetectVerdict::Unknown, "{shown}"),
            }
        }
    }

    #[test]
    fn shebang_near_misses_detect_nothing() {
        // A keyword followed by anything but a version is another program,
        // and a keyword that only appears in the line's arguments or path
        // names no interpreter.
        for body in [
            &b"#!/usr/bin/env zsh-wrapper\n"[..],
            b"#!/usr/bin/env fish\n",
            b"#!/usr/bin/env nix-shell\n",
            b"#!/usr/bin/env nodemon\n",
            b"#!/opt/shells/bin/fish -l\n",
            b"#!/usr/bin/env -S\n",
            b"#!\n",
        ] {
            let r = detect_one("script", body);
            assert_eq!(
                r.verdict,
                DetectVerdict::Unknown,
                "{}",
                String::from_utf8_lossy(body)
            );
        }
        // An unmatched shebang falls through to the extension.
        let r = detect_one("tool.py", b"#!/usr/bin/env zsh-wrapper\nprint(1)\n");
        assert_eq!(r.verdict, DetectVerdict::Language("python"));
        assert_eq!(r.detected_via, "extension:.py");
    }

    #[test]
    fn build_files_detect_by_exact_name() {
        let cases: &[(&str, &str)] = &[
            ("CMakeLists.txt", "cmake"),
            ("BUILD", "starlark"),
            ("BUILD.bazel", "starlark"),
            ("WORKSPACE", "starlark"),
            ("BUCK", "starlark"),
            ("Gemfile", "ruby"),
            ("Rakefile", "ruby"),
            ("config.ru", "ruby"),
        ];
        for (name, lang) in cases {
            let r = detect_one(&format!("sub/{name}"), b"x\n");
            assert_eq!(r.verdict, DetectVerdict::Language(lang), "{name}");
            assert_eq!(r.detected_via, format!("filename:{name}"), "{name}");
        }
        // Near misses: another extension, another case, a suffix.
        for name in [
            "BUILD.md",
            "build",
            "cmakelists.txt",
            "Gemfile.lock",
            "Jenkinsfile",
        ] {
            let r = detect_one(name, b"x\n");
            assert_eq!(r.verdict, DetectVerdict::Unknown, "{name}");
        }
        // A shebang still wins over the name.
        let r = detect_one("Rakefile", b"#!/usr/bin/env python3\n");
        assert_eq!(r.verdict, DetectVerdict::Language("python"));
    }

    #[test]
    fn header_sibling_picks_cpp() {
        let reg = reg();
        let tmp = TempDir::new().unwrap();
        write(tmp.path(), "x.h", b"#pragma once\n");
        write(tmp.path(), "x.cpp", b"#include \"x.h\"\n");
        let walked = [tmp.path().join("x.h"), tmp.path().join("x.cpp")];
        let files = TreeFiles::new(walked, &[tmp.path().to_path_buf()]);
        let det = LanguageDetector::new(&reg).with_tree_files(&files);
        let r = det.detect(&tmp.path().join("x.h"));
        assert_eq!(r.verdict, DetectVerdict::Language("cpp"));
        assert_eq!(r.detected_via, "header-heuristic:cpp");
        // A source the walk did not admit says nothing about the header.
        let files = TreeFiles::new([tmp.path().join("x.h")], &[tmp.path().to_path_buf()]);
        let det = LanguageDetector::new(&reg).with_tree_files(&files);
        let r = det.detect(&tmp.path().join("x.h"));
        assert_eq!(r.verdict, DetectVerdict::Language("c"));
    }

    #[test]
    fn header_with_virtual_members_is_cpp() {
        // A struct of pure virtuals uses no other C++-only construct.
        let reg = reg();
        let det = LanguageDetector::new(&reg);
        let tmp = TempDir::new().unwrap();
        write(
            tmp.path(),
            "shape.h",
            b"struct Shape {\n  virtual ~Shape() {}\n  virtual double area() const = 0;\n};\n",
        );
        write(
            tmp.path(),
            "plain.h",
            b"struct S { int virtual; };\nint virtual_count(void);\n",
        );
        let r = det.detect(&tmp.path().join("shape.h"));
        assert_eq!(r.verdict, DetectVerdict::Language("cpp"));
        assert_eq!(r.detected_via, "header-content:cpp");
        let r = det.detect(&tmp.path().join("plain.h"));
        assert_eq!(r.verdict, DetectVerdict::Language("c"));
    }

    #[test]
    fn header_beside_cuda_or_hip_source_is_cpp() {
        let reg = reg();
        let tmp = TempDir::new().unwrap();
        let walked = ["a.h", "a.hip", "b.h", "b.cu"].map(|f| tmp.path().join(f));
        let files = TreeFiles::new(walked, &[tmp.path().to_path_buf()]);
        let det = LanguageDetector::new(&reg).with_tree_files(&files);
        write(tmp.path(), "a.h", b"#pragma once\nint a(void);\n");
        write(tmp.path(), "a.hip", b"#include \"a.h\"\n");
        write(tmp.path(), "b.h", b"#pragma once\nint b(void);\n");
        write(tmp.path(), "b.cu", b"#include \"b.h\"\n");
        for h in ["a.h", "b.h"] {
            let r = det.detect(&tmp.path().join(h));
            assert_eq!(r.verdict, DetectVerdict::Language("cpp"), "{h}");
            assert_eq!(r.detected_via, "header-heuristic:cpp");
        }
        // Device code or HIP's kernel header makes any `.h` C++.
        write(tmp.path(), "dev.h", b"__device__ float twice(float v);\n");
        write(tmp.path(), "hip.h", b"#include <hip/hip_runtime.h>\n");
        write(tmp.path(), "api.h", b"#include <hip/hip_runtime_api.h>\n");
        for (h, lang) in [("dev.h", "cpp"), ("hip.h", "cpp"), ("api.h", "c")] {
            let r = det.detect(&tmp.path().join(h));
            assert_eq!(r.verdict, DetectVerdict::Language(lang), "{h}");
        }
    }

    #[test]
    fn header_without_cpp_sibling_is_c() {
        let reg = reg();
        let det = LanguageDetector::new(&reg);
        let tmp = TempDir::new().unwrap();
        write(tmp.path(), "y.h", b"#pragma once\n");
        write(tmp.path(), "y.c", b"#include \"y.h\"\n");
        let r = det.detect(&tmp.path().join("y.h"));
        assert_eq!(r.verdict, DetectVerdict::Language("c"));
        assert_eq!(r.detected_via, "header-heuristic:c");
    }

    #[test]
    fn unknown_extension_is_unknown() {
        let reg = reg();
        let det = LanguageDetector::new(&reg);
        let tmp = TempDir::new().unwrap();
        write(tmp.path(), "notes.txt", b"plain text\n");
        let r = det.detect(&tmp.path().join("notes.txt"));
        assert_eq!(r.verdict, DetectVerdict::Unknown);
    }

    #[test]
    fn openapi_and_swagger_yaml_json_detect_by_content() {
        let reg = reg();
        let det = LanguageDetector::new(&reg);
        let tmp = TempDir::new().unwrap();
        write(
            tmp.path(),
            "api.yaml",
            b"openapi: 3.0.0\ninfo:\n  title: x\n",
        );
        write(tmp.path(), "v2.yaml", b"swagger: \"2.0\"\npaths: {}\n");
        write(
            tmp.path(),
            "api.json",
            b"{\"openapi\":\"3.0.0\",\"paths\":{}}",
        );
        for (name, via) in [
            ("api.yaml", "content:openapi"),
            ("v2.yaml", "content:openapi"),
            ("api.json", "content:openapi"),
        ] {
            let r = det.detect(&tmp.path().join(name));
            assert_eq!(r.verdict, DetectVerdict::Language("openapi"), "{name}");
            assert_eq!(r.detected_via, via, "{name}");
        }
    }

    #[test]
    fn asyncapi_detects_by_content() {
        let reg = reg();
        let det = LanguageDetector::new(&reg);
        let tmp = TempDir::new().unwrap();
        write(
            tmp.path(),
            "events.yaml",
            b"asyncapi: 2.6.0\ninfo:\n  title: x\n",
        );
        let r = det.detect(&tmp.path().join("events.yaml"));
        assert_eq!(r.verdict, DetectVerdict::Language("asyncapi"));
        assert_eq!(r.detected_via, "content:asyncapi");
    }

    #[test]
    fn ordinary_yaml_json_stays_unknown() {
        let reg = reg();
        let det = LanguageDetector::new(&reg);
        let tmp = TempDir::new().unwrap();
        write(tmp.path(), "config.yaml", b"name: app\nversion: 1.0\n");
        write(
            tmp.path(),
            "package.json",
            b"{\"name\":\"pkg\",\"scripts\":{}}",
        );
        // a description mentioning openapi must not trip the sniff
        write(
            tmp.path(),
            "doc.yaml",
            b"title: about openapi\nbody: text\n",
        );
        for name in ["config.yaml", "package.json", "doc.yaml"] {
            let r = det.detect(&tmp.path().join(name));
            assert_eq!(
                r.verdict,
                DetectVerdict::Unknown,
                "{name} should be Unknown"
            );
        }
    }

    #[test]
    fn a_non_ascii_json_head_does_not_panic() {
        // Slicing a `str` at byte 2048 panics unless that index lands on
        // a char boundary, and it will not in any file whose first 2 KiB
        // hold non-Latin text — a translation catalogue, say. This
        // aborted the entire run on Mastodon, whose `config/locales`
        // are exactly that.
        let dir = std::env::temp_dir().join("__cgg_detect_utf8__");
        std::fs::create_dir_all(&dir).unwrap();
        let f = dir.join("el.json");
        // Pad with ASCII to exactly 2047 bytes, then start a two-byte
        // codepoint — so byte 2048 falls inside it.
        let mut body = String::from("{\n  \"about.blocks\": \"");
        while body.len() < 2047 {
            body.push('a');
        }
        body.push('έ');
        body.push_str("\",\n  \"x\": 1\n}\n");
        assert!(
            !body.is_char_boundary(2048),
            "fixture must straddle the cut"
        );
        std::fs::write(&f, &body).unwrap();
        // Must return a verdict rather than panicking. A locale
        // catalogue is not an API descriptor, so `None` is correct.
        assert_eq!(sniff_structured_descriptor(&f), None);
        std::fs::remove_file(&f).ok();
    }

    // --- .h content detection tests ------------------------------------------

    #[test]
    fn h_with_namespace_detected_as_cpp() {
        let dir = TempDir::new().unwrap();
        write(
            dir.path(),
            "util.h",
            b"#pragma once\nnamespace util {\nvoid foo();\n}\n",
        );
        let reg = reg();
        let det = LanguageDetector::new(&reg);
        let r = det.detect(&dir.path().join("util.h"));
        assert_eq!(r.verdict, DetectVerdict::Language("cpp"));
        assert_eq!(r.detected_via, "header-content:cpp");
    }

    #[test]
    fn h_with_template_detected_as_cpp() {
        let dir = TempDir::new().unwrap();
        write(
            dir.path(),
            "vec.h",
            b"template<typename T>\nclass Vec {};\n",
        );
        let reg = reg();
        let det = LanguageDetector::new(&reg);
        let r = det.detect(&dir.path().join("vec.h"));
        assert_eq!(r.verdict, DetectVerdict::Language("cpp"));
    }

    #[test]
    fn h_with_class_inheritance_detected_as_cpp() {
        let dir = TempDir::new().unwrap();
        write(
            dir.path(),
            "shape.h",
            b"class Circle : public Shape {\npublic:\n  void draw();\n};\n",
        );
        let reg = reg();
        let det = LanguageDetector::new(&reg);
        let r = det.detect(&dir.path().join("shape.h"));
        assert_eq!(r.verdict, DetectVerdict::Language("cpp"));
    }

    #[test]
    fn h_with_using_detected_as_cpp() {
        let dir = TempDir::new().unwrap();
        write(
            dir.path(),
            "types.h",
            b"#pragma once\nusing Callback = void(*)();\n",
        );
        let reg = reg();
        let det = LanguageDetector::new(&reg);
        let r = det.detect(&dir.path().join("types.h"));
        assert_eq!(r.verdict, DetectVerdict::Language("cpp"));
    }

    #[test]
    fn h_with_cpp_stdlib_include_detected_as_cpp() {
        let dir = TempDir::new().unwrap();
        write(
            dir.path(),
            "str.h",
            b"#include <string>\n#include <vector>\nvoid foo();\n",
        );
        let reg = reg();
        let det = LanguageDetector::new(&reg);
        let r = det.detect(&dir.path().join("str.h"));
        assert_eq!(r.verdict, DetectVerdict::Language("cpp"));
    }

    #[test]
    fn pure_c_header_stays_c() {
        let dir = TempDir::new().unwrap();
        write(dir.path(), "quicklz.h",
            b"#ifndef QLZ_H\n#define QLZ_H\n#include <string.h>\ntypedef unsigned int ui32;\nsize_t qlz_decompress(const char *src, void *dst);\n#endif\n");
        let reg = reg();
        let det = LanguageDetector::new(&reg);
        let r = det.detect(&dir.path().join("quicklz.h"));
        assert_eq!(r.verdict, DetectVerdict::Language("c"));
        assert_eq!(r.detected_via, "header-heuristic:c");
    }

    #[test]
    fn extern_c_header_stays_c() {
        let dir = TempDir::new().unwrap();
        write(dir.path(), "api.h",
            b"#ifdef __cplusplus\nextern \"C\" {\n#endif\nvoid init(void);\n#ifdef __cplusplus\n}\n#endif\n");
        let reg = reg();
        let det = LanguageDetector::new(&reg);
        let r = det.detect(&dir.path().join("api.h"));
        assert_eq!(r.verdict, DetectVerdict::Language("c"));
    }

    #[test]
    fn cpp_keyword_inside_comment_does_not_trigger() {
        let dir = TempDir::new().unwrap();
        write(
            dir.path(),
            "plain.h",
            b"/* namespace foo { } */\n// template<int> class X;\nvoid bar(void);\n",
        );
        let reg = reg();
        let det = LanguageDetector::new(&reg);
        let r = det.detect(&dir.path().join("plain.h"));
        assert_eq!(r.verdict, DetectVerdict::Language("c"));
    }

    fn detect_h(src: &[u8]) -> DetectResult {
        let dir = TempDir::new().unwrap();
        write(dir.path(), "t.h", src);
        let reg = reg();
        let det = LanguageDetector::new(&reg);
        det.detect(&dir.path().join("t.h"))
    }

    fn header_lang(src: &str) -> DetectVerdict {
        let dir = TempDir::new().unwrap();
        write(dir.path(), "t.h", src.as_bytes());
        let reg = reg();
        LanguageDetector::new(&reg)
            .detect(&dir.path().join("t.h"))
            .verdict
    }

    #[test]
    fn a_header_with_cpp_declarations_is_cpp() {
        for src in [
            "struct P { void wait(){} };",
            "class P { public: void wait(){} };",
            "#ifndef A\n#define A\nstruct P { void wait(){} int n; };\n#endif",
            "struct P { int n; void wait(int us); };",
            "struct P\n{\n  P();\n  int n;\n};",
            "struct P { ~P(); };",
            "struct P { static int count; };",
            "struct P { bool empty() const; };",
            "typedef struct Q : P { int n; } Q;",
            "struct Q\n  : P\n{ int n; };",
            "class Fwd;\nint use(int);",
            "struct V { int x; };\nbool operator==(V a, V b);",
            "int area(const Rect &r);",
            "void log_it(int level = 0);",
            "extern \"C\" { struct P { void wait(); }; }",
            "#ifndef __cplusplus\n#error C++ only\n#endif\nint f(int);",
            "#ifdef __cplusplus\nclass W { int n; };\n#endif",
            "#ifdef __cplusplus\nnamespace a { class B; }\ntemplate <class T> T id(T t);\n#endif\nint f(int);",
            "#if defined(__cplusplus) && !defined(CI)\nstruct I : J { virtual int f() = 0; };\n#else\ntypedef struct I { int (*f)(struct I *); } I;\n#endif",
            "#define LOG(x) app::log(x)",
        ] {
            assert_eq!(header_lang(src), DetectVerdict::Language("cpp"), "{src}");
        }
    }

    #[test]
    fn a_c_header_is_not_read_as_cpp() {
        for src in [
            "struct ops { int (*open)(int fd); void (*close)(void); };",
            "struct ops { int (WINAPI *open)(int fd); int *(*get[4])(int); };",
            "struct e { enum res (CALL *conv)(const char *p, int n); char c; };",
            "struct n { TAILQ_ENTRY(n) link; int bits : WIDTH(3); };",
            "struct a { int x __attribute__((aligned(4))); char b[SIZE(4)]; };",
            "struct a { unsigned char d[16] aligned(16); int n; };",
            "struct o { struct { int a; } in; union { int b; } u; enum { A, B } k; };",
            "struct s make(int x);\nstruct s twice(int x) { return make(x & 1); }",
            "#define DEF(T) struct T { void f(){} }; \\\n class X; \\\n template <class U>\nint f(int);",
            "/* struct P { void wait(){} }; */\n// class X;\nchar *s = \"class X { };\";",
            "#ifdef __cplusplus\nextern \"C\" {\n#endif\nint f(int);\n#ifdef __cplusplus\n}\n#endif",
            "#ifdef __cplusplus\n#include <cstdint>\nusing std::uint8_t;\nint g() noexcept;\n#else\n#include <stdint.h>\n#endif\nint f(int);",
            "#ifndef __cplusplus\ntypedef int bool;\n#endif\nbool f(void);",
            "#ifdef __CUDACC__\ntemplate<typename... A>\n__device__ constexpr void unused(A&&...) noexcept {}\n#endif\nint f(int);",
            "#ifdef A\nstruct p {\n#else\nstruct q {\n#endif\n int n;\n};\nint f(int);",
            "#ifdef A\nstruct p {\n#endif\nint f(int);",
            "static inline void b(void) { __asm__ volatile (\"\" ::: \"memory\"); }",
            "static inline int m(int a) { return a & 3; }\nint operator;",
            "[[gnu::packed]] struct a { int n; };",
            "int class;\nint old(a, b) int a; int b; { return a; }",
        ] {
            assert_eq!(header_lang(src), DetectVerdict::Language("c"), "{src}");
        }
    }

    #[test]
    fn cpp_stdlib_header_list_is_sorted() {
        assert!(
            CPP_STDLIB_HEADERS.windows(2).all(|w| w[0] < w[1]),
            "CPP_STDLIB_HEADERS must stay sorted for binary_search"
        );
        assert!(is_cpp_stdlib_header("vector"));
        assert!(is_cpp_stdlib_header("string"));
        assert!(!is_cpp_stdlib_header("stdio.h"));
        assert!(!is_cpp_stdlib_header("MyHeader"));
    }

    #[test]
    fn h_class_base_without_spaces_around_colon() {
        let r = detect_h(b"class Circle: public Shape {\n  void draw();\n};\n");
        assert_eq!(r.verdict, DetectVerdict::Language("cpp"));
    }

    #[test]
    fn h_access_specifier_with_declaration_on_same_line() {
        let r = detect_h(b"class Circle {\npublic: void draw();\n};\n");
        assert_eq!(r.verdict, DetectVerdict::Language("cpp"));
    }

    #[test]
    fn h_enum_class_detected_as_cpp() {
        let r = detect_h(b"#pragma once\nenum class Color { Red, Green };\n");
        assert_eq!(r.verdict, DetectVerdict::Language("cpp"));
    }

    #[test]
    fn h_constexpr_and_noexcept_detected_as_cpp() {
        let r = detect_h(b"inline int add(int a, int b) noexcept { return a + b; }\n");
        assert_eq!(r.verdict, DetectVerdict::Language("cpp"));
        let r = detect_h(b"constexpr int N = 3;\n");
        assert_eq!(r.verdict, DetectVerdict::Language("cpp"));
    }

    #[test]
    fn h_scope_resolution_detected_as_cpp() {
        let r = detect_h(b"void foo(std::string s);\n");
        assert_eq!(r.verdict, DetectVerdict::Language("cpp"));
    }

    #[test]
    fn h_stdcpp_header_with_dot_detected_as_cpp() {
        let r = detect_h(b"#include <bits/stdc++.h>\nvoid foo();\n");
        assert_eq!(r.verdict, DetectVerdict::Language("cpp"));
    }

    #[test]
    fn h_include_with_trailing_comment_detected_as_cpp() {
        let r = detect_h(b"#include <vector> // std::vector\nvoid foo();\n");
        assert_eq!(r.verdict, DetectVerdict::Language("cpp"));
    }

    #[test]
    fn commented_include_and_string_do_not_trigger() {
        let r = detect_h(
            b"/* #include <vector> */\n// #include <string>\nconst char *s = \"namespace foo\";\nvoid bar(void);\n",
        );
        assert_eq!(r.verdict, DetectVerdict::Language("c"));
    }

    #[test]
    fn extensionless_project_header_stays_c() {
        let r = detect_h(b"#include <MyHeader>\nvoid foo(void);\n");
        assert_eq!(r.verdict, DetectVerdict::Language("c"));
    }

    #[test]
    fn include_next_of_c_header_stays_c() {
        let r = detect_h(b"#include_next <stdio.h>\nvoid foo(void);\n");
        assert_eq!(r.verdict, DetectVerdict::Language("c"));
    }

    #[test]
    fn bitfield_struct_stays_c() {
        let r = detect_h(b"struct Flags { unsigned x : 3; unsigned y : 1; };\n");
        assert_eq!(r.verdict, DetectVerdict::Language("c"));
    }

    #[test]
    fn string_containing_comment_opener_does_not_swallow_code() {
        let r = detect_h(b"const char *s = \"/*\";\nvoid bar(void);\n");
        assert_eq!(r.verdict, DetectVerdict::Language("c"));
    }
}
