//! Which functions of a C-family file are declared with C linkage: those
//! `extern "C"` covers, alone or in a block, and those a macro standing for
//! it introduces (`#define API extern "C" __declspec(dllexport)`).
//!
//! Read from the text, because a header writes the block's two braces in two
//! `#ifdef __cplusplus` groups, which no parse tree holds together.

use cgg_core::{CLinkage, FileFacts};

/// An `extern "C"` being read.
struct Open {
    start: usize,
    /// The brace depth it stands at.
    depth: u32,
    block: bool,
}

/// Record the linkage of the file's functions. Costs one search of the text
/// in a file that never writes `"C"`.
pub(super) fn record(source: &[u8], facts: &mut FileFacts) {
    if !source.windows(3).any(|w| w == b"\"C\"") {
        return;
    }
    let (ranges, macros) = scan(source);
    let covered = |at: u32| ranges.iter().any(|(s, e)| *s <= at && at < *e);
    let mut found = CLinkage {
        macros,
        ..Default::default()
    };
    for d in &facts.definitions {
        if d.class_member || !covered(d.start_byte) {
            continue;
        }
        if d.has_body {
            found.defined.push(d.start_byte);
        } else {
            found.declared.push(d.simple_name.clone());
        }
    }
    if found != CLinkage::default() {
        facts.c_linkage = Some(Box::new(found));
    }
}

/// The byte ranges `extern "C"` covers, and the object-like macros that
/// stand for one.
fn scan(s: &[u8]) -> (Vec<(u32, u32)>, Vec<String>) {
    let mut ranges = Vec::new();
    let mut macros = Vec::new();
    let mut open: Vec<Open> = Vec::new();
    let mut depth = 0u32;
    // The depth each `#if` was met at: its other branches start there.
    let mut branches: Vec<u32> = Vec::new();
    let mut line_start = true;
    let mut i = 0;
    while i < s.len() {
        let c = s[i];
        match c {
            b'\n' => {
                line_start = true;
                i += 1;
                continue;
            }
            b' ' | b'\t' | b'\r' => {
                i += 1;
                continue;
            }
            b'/' if s.get(i + 1) == Some(&b'/') => {
                i = line_end(s, i);
                continue;
            }
            b'/' if s.get(i + 1) == Some(&b'*') => {
                i = find(s, i + 2, b"*/").map_or(s.len(), |e| e + 2);
                continue;
            }
            b'#' if line_start => {
                let end = line_end(s, i);
                let text = String::from_utf8_lossy(&s[i + 1..end]);
                let text = text.trim_start();
                if text.starts_with("if") {
                    branches.push(depth);
                } else if text.starts_with("el") {
                    // Never out of an `extern "C" {` the branch opened.
                    let at = branches.last().copied().unwrap_or(depth);
                    let inside = open.last().map_or(0, |o| o.depth + 1);
                    depth = depth.min(at.max(inside));
                } else if text.starts_with("endif") {
                    branches.pop();
                } else if let Some(name) = stands_for_extern_c(text) {
                    macros.push(name);
                }
                i = end;
                continue;
            }
            b'"' => i = string_end(s, i),
            b'\'' if i == 0 || !s[i - 1].is_ascii_alphanumeric() => {
                i += 1;
                while i < s.len() && s[i] != b'\'' && s[i] != b'\n' {
                    i += 1 + usize::from(s[i] == b'\\');
                }
                i += 1;
            }
            b'{' => {
                depth += 1;
                i += 1;
            }
            b'}' => {
                depth = depth.saturating_sub(1);
                i += 1;
                if open.last().is_some_and(|o| depth <= o.depth) {
                    let o = open.pop().expect("just seen");
                    ranges.push((o.start as u32, i as u32));
                }
            }
            b';' => {
                i += 1;
                if open.last().is_some_and(|o| !o.block && depth == o.depth) {
                    let o = open.pop().expect("just seen");
                    ranges.push((o.start as u32, i as u32));
                }
            }
            c if c == b'_' || c.is_ascii_alphabetic() => {
                let end = (i..s.len())
                    .find(|&j| s[j] != b'_' && !s[j].is_ascii_alphanumeric())
                    .unwrap_or(s.len());
                let raw = s.get(end) == Some(&b'"')
                    && matches!(&s[i..end], b"R" | b"LR" | b"uR" | b"UR" | b"u8R");
                if raw {
                    i = raw_string_end(s, end);
                } else if &s[i..end] == b"extern"
                    && let Some(after) = extern_c(s, end)
                {
                    let block = s.get(after) == Some(&b'{');
                    open.push(Open {
                        start: i,
                        depth,
                        block,
                    });
                    depth += u32::from(block);
                    i = after + usize::from(block);
                } else {
                    i = end;
                }
            }
            _ => i += 1,
        }
        line_start = false;
    }
    // A block whose end the scan did not find runs to the end of the file.
    ranges.extend(
        open.iter()
            .filter(|o| o.block)
            .map(|o| (o.start as u32, s.len() as u32)),
    );
    (ranges, macros)
}

/// The first byte of what follows `"C"` when it comes next.
fn extern_c(s: &[u8], from: usize) -> Option<usize> {
    let skip = |i: usize| {
        (i..s.len())
            .find(|&j| !s[j].is_ascii_whitespace())
            .unwrap_or(s.len())
    };
    let at = skip(from);
    s[at..].starts_with(b"\"C\"").then(|| skip(at + 3))
}

/// The name of an object-like macro whose text is `extern "C"` and what may
/// follow it on one declaration.
fn stands_for_extern_c(directive: &str) -> Option<String> {
    let rest = directive.strip_prefix("define")?.trim_start();
    let end = rest.find(|c: char| !(c.is_alphanumeric() || c == '_'))?;
    let (name, body) = rest.split_at(end);
    let at = body.find("extern")?;
    (!name.is_empty()
        && !body.starts_with('(')
        && !body.contains('{')
        && body[at + "extern".len()..]
            .trim_start()
            .starts_with("\"C\""))
    .then(|| name.to_string())
}

/// The end of a line, continued ones joined.
fn line_end(s: &[u8], from: usize) -> usize {
    let mut i = from;
    while let Some(e) = find(s, i, b"\n") {
        let before = s[from..e].strip_suffix(b"\r").unwrap_or(&s[from..e]);
        if !before.ends_with(b"\\") {
            return e;
        }
        i = e + 1;
    }
    s.len()
}

fn find(s: &[u8], from: usize, what: &[u8]) -> Option<usize> {
    s.get(from..)?
        .windows(what.len())
        .position(|w| w == what)
        .map(|p| from + p)
}

fn string_end(s: &[u8], quote: usize) -> usize {
    let mut i = quote + 1;
    while i < s.len() && s[i] != b'"' && s[i] != b'\n' {
        i += 1 + usize::from(s[i] == b'\\');
    }
    (i + 1).min(s.len())
}

/// The end of `R"tag( … )tag"`, whose quote is at `quote`.
fn raw_string_end(s: &[u8], quote: usize) -> usize {
    let Some(paren) = find(s, quote, b"(").filter(|p| p - quote <= 17) else {
        return quote + 1;
    };
    let mut close = vec![b')'];
    close.extend_from_slice(&s[quote + 1..paren]);
    close.push(b'"');
    find(s, paren, &close).map_or(s.len(), |e| e + close.len())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn covered(src: &str) -> Vec<&str> {
        let (ranges, _) = scan(src.as_bytes());
        let mut out: Vec<&str> = src
            .split(|c: char| !c.is_alphanumeric() && c != '_')
            .filter(|w| w.starts_with("in_") || w.starts_with("out_"))
            .filter(|w| {
                let at = src.find(w).unwrap() as u32;
                ranges.iter().any(|(s, e)| *s <= at && at < *e)
            })
            .collect();
        out.sort_unstable();
        out
    }

    #[test]
    fn blocks_and_single_declarations() {
        for src in [
            "extern \"C\" { int in_a(int x) { return '}'; } int in_b(); } int out_c();",
            "extern \"C\" int in_a(); int out_c(); extern \"C\" int in_b() { if (1) {} return 0; } int out_d();",
            "#ifdef __cplusplus\nextern \"C\" {\n#endif\nint in_a();\nint in_b();\n#ifdef __cplusplus\n}\n#endif\nint out_c();",
            "// extern \"C\" {\n/* extern \"C\" { */ int out_a(); const char* s = \"extern \\\"C\\\" {\"; auto r = R\"x(extern \"C\" { )x\"; int out_b(); extern \"C\" { int in_a(), in_b(); }",
            "extern \"C\" {\nint in_a()\n{\n#if X\n  if (a) {\n#else\n  if (b) {\n#endif\n  }\n}\n}\nint out_c(); extern \"C\" int in_b();",
            "extern \"C++\" { int out_a(); } extern int out_b(); extern \"C\"\n{\nint in_a(); int in_b();}",
        ] {
            assert_eq!(covered(src), ["in_a", "in_b"], "{src}");
        }
    }

    #[test]
    fn macros_that_stand_for_it() {
        let src = "#define API extern \"C\" __attribute__((visibility(\"default\")))\n#  define LONG \\\n  extern \"C\"\n#define BEGIN extern \"C\" {\n#define F(x) extern \"C\" x\n#define N 1\nint out_a();";
        let (ranges, macros) = scan(src.as_bytes());
        assert_eq!(macros, ["API", "LONG"]);
        assert!(ranges.is_empty(), "{ranges:?}");
    }
}
