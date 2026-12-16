//! Client ↔ server bridges whose keys a framework entry's route cannot
//! carry: mobile bridges (React Native native modules, Flutter method
//! channels), GWT RPC proxies, Wails bindings, Cloudflare Workers RPC
//! stubs, SignalR typed-hub client proxies, the Socket.IO clients
//! the Dart and Kotlin grammars do not hand the generic collector, and
//! CUDA/HIP kernel launches and loads by name.
//!
//! Each collector reads one file's source (comments blanked) and records
//! `channel-call` view refs (`crate::channels::CALL_KIND`) for client
//! calls and bridge serve view refs (`crate::channels::BRIDGE_SERVE_KIND`)
//! for server keys; `cgg_resolve::frameworks::channels` joins the two.
//! Like every view ref, no call resolver reads them.

use cgg_core::FileFacts;
use cgg_core::facts::ViewRef;

use crate::channels::{BRIDGE_SERVE_KIND, CALL_KIND};

pub mod flutter;
pub mod gpu;
pub mod gwt;
pub mod react_native;
pub mod shaders;
pub mod signalr;
pub mod socketio;
pub mod wails;
pub mod workers;

/// Record every bridge call and served key in a file of `language`.
pub fn collect(language: &str, src: &[u8], facts: &mut FileFacts) {
    let Ok(text) = std::str::from_utf8(src) else {
        return;
    };
    let wanted = react_native::applies(language, text)
        || flutter::applies(language, text)
        || gwt::applies(language, text)
        || wails::applies(language, text, &facts.imports)
        || workers::applies(language, text)
        || signalr::applies(language, text)
        || socketio::applies(language, &facts.imports)
        || gpu::applies(language, text)
        || shaders::applies(language, text);
    if !wanted {
        return;
    }
    let src = Source::new(text);
    let mut out = Vec::new();
    if react_native::applies(language, text) {
        react_native::collect(language, &src, &mut out);
    }
    if flutter::applies(language, text) {
        flutter::collect(language, &src, &facts.imports, &mut out);
    }
    if gwt::applies(language, text) {
        gwt::collect(&src, &mut out);
    }
    if wails::applies(language, text, &facts.imports) {
        wails::collect(language, &src, &facts.imports, &mut out);
    }
    if workers::applies(language, text) {
        workers::collect(&src, &mut out);
    }
    if signalr::applies(language, text) {
        signalr::collect(&src, &mut out);
    }
    if socketio::applies(language, &facts.imports) {
        socketio::collect(language, &src, &mut out);
    }
    if gpu::applies(language, text) {
        gpu::collect(&src, &mut out);
    }
    if shaders::applies(language, text) {
        // Inside the tree: a directory the tree sits in must not complete
        // a loader's path.
        let path = facts.path_in_tree().replace('\\', "/");
        shaders::collect(language, &path, &src, &mut out);
    }
    facts.view_refs.extend(out);
}

/// A file's text and the same text with comments blanked (byte for
/// byte, so offsets agree), with line starts for site lines.
pub(crate) struct Source<'a> {
    pub text: &'a str,
    pub masked: String,
    line_starts: Vec<usize>,
}

impl<'a> Source<'a> {
    pub(crate) fn new(text: &'a str) -> Self {
        let masked = mask_comments(text);
        let mut line_starts = vec![0];
        line_starts.extend(text.match_indices('\n').map(|(i, _)| i + 1));
        Source {
            text,
            masked,
            line_starts,
        }
    }

    /// 1-based line of byte `at`.
    pub(crate) fn line(&self, at: usize) -> u32 {
        self.line_starts.partition_point(|s| *s <= at) as u32
    }

    /// A `channel-call` ref.
    pub(crate) fn call(
        &self,
        protocol: &str,
        space: &str,
        key: &str,
        at: usize,
    ) -> Option<ViewRef> {
        valid(key).then(|| ViewRef {
            kind: CALL_KIND.into(),
            name: key.to_string(),
            site_line: self.line(at),
            site_byte: at as u32,
            detail: format!("protocol={protocol}\nspace={space}"),
        })
    }

    /// A bridge serve ref; `extra` holds further `key=value` lines.
    pub(crate) fn serve(
        &self,
        protocol: &str,
        space: &str,
        key: &str,
        at: usize,
        extra: &str,
    ) -> Option<ViewRef> {
        valid(key).then(|| ViewRef {
            kind: BRIDGE_SERVE_KIND.into(),
            name: key.to_string(),
            site_line: self.line(at),
            site_byte: at as u32,
            detail: if extra.is_empty() {
                format!("protocol={protocol}\nspace={space}")
            } else {
                format!("protocol={protocol}\nspace={space}\n{extra}")
            },
        })
    }
}

fn valid(key: &str) -> bool {
    !key.is_empty() && key.len() <= 256 && !key.contains(['\n', '\r'])
}

/// `text` with `//` and `/* */` comments replaced by spaces (newlines
/// kept); string literals (`"`, `'`, `` ` ``) are skipped intact.
pub(crate) fn mask_comments(text: &str) -> String {
    let b = text.as_bytes();
    let mut out = b.to_vec();
    let mut i = 0;
    while i < b.len() {
        match b[i] {
            b'"' | b'\'' | b'`' => {
                let q = b[i];
                i += 1;
                while i < b.len() && b[i] != q {
                    if b[i] == b'\\' {
                        i += 1;
                    } else if b[i] == b'\n' && q != b'`' {
                        break;
                    }
                    i += 1;
                }
                i += 1;
            }
            b'/' if b.get(i + 1) == Some(&b'/') => {
                while i < b.len() && b[i] != b'\n' {
                    out[i] = b' ';
                    i += 1;
                }
            }
            b'/' if b.get(i + 1) == Some(&b'*') => {
                let start = i;
                i += 2;
                while i + 1 < b.len() && !(b[i] == b'*' && b[i + 1] == b'/') {
                    i += 1;
                }
                let end = (i + 2).min(b.len());
                for o in &mut out[start..end] {
                    if *o != b'\n' {
                        *o = b' ';
                    }
                }
                i = end;
            }
            _ => i += 1,
        }
    }
    // Only ASCII bytes outside strings were replaced by ASCII spaces, but
    // a comment may hold multi-byte characters: blank those too.
    String::from_utf8(out).unwrap_or_else(|e| {
        let mut v = e.into_bytes();
        for x in &mut v {
            if *x >= 0x80 {
                *x = b' ';
            }
        }
        String::from_utf8(v).unwrap_or_default()
    })
}

/// The index just past the bracket closing the one at `open` (`(`, `{`,
/// `[`), skipping string literals; `None` when unbalanced.
pub(crate) fn matching(text: &str, open: usize) -> Option<usize> {
    let b = text.as_bytes();
    let (o, c) = match b.get(open)? {
        b'(' => (b'(', b')'),
        b'{' => (b'{', b'}'),
        b'[' => (b'[', b']'),
        _ => return None,
    };
    let mut depth = 0usize;
    let mut i = open;
    while i < b.len() {
        match b[i] {
            b'"' | b'\'' | b'`' => {
                let q = b[i];
                i += 1;
                while i < b.len() && b[i] != q {
                    if b[i] == b'\\' {
                        i += 1;
                    }
                    i += 1;
                }
            }
            x if x == o => depth += 1,
            x if x == c => {
                depth -= 1;
                if depth == 0 {
                    return Some(i + 1);
                }
            }
            _ => {}
        }
        i += 1;
    }
    None
}

/// The text of a string literal starting at `s` (after whitespace and an
/// ObjC `@`): `"x"`, `'x'`; `None` for anything else or an interpolated
/// string.
pub(crate) fn literal(s: &str) -> Option<String> {
    let s = s.trim_start();
    let s = s.strip_prefix('@').unwrap_or(s);
    let q = s.chars().next().filter(|c| matches!(c, '"' | '\''))?;
    let body = &s[1..];
    let end = body.find(q)?;
    let v = &body[..end];
    (!v.is_empty() && !v.contains(['$', '\\', '\n', '{'])).then(|| v.to_string())
}

/// The string an argument names: a literal, or a constant the file
/// declares with one value (`CHANNEL`, `Companion.NAME`).
pub(crate) fn string_value(arg: &str, file: &str) -> Option<String> {
    let a = arg.trim();
    if a.starts_with(['"', '\'', '@']) {
        // The whole argument, not the head of a concatenation.
        return literal(a).filter(|v| a.trim_start_matches('@').len() == v.len() + 2);
    }
    let id = a.rsplit(['.', ':']).next()?.trim();
    if id.is_empty()
        || !id.chars().all(|c| c.is_alphanumeric() || c == '_')
        || id.starts_with(|c: char| c.is_ascii_digit())
    {
        return None;
    }
    crate::channels::string_constant(file, id)
}

/// Split the inside of an argument list at top-level commas, with each
/// piece's offset into `inner`.
pub(crate) fn split_args(inner: &str) -> Vec<(usize, &str)> {
    let b = inner.as_bytes();
    let mut out = Vec::new();
    let mut depth = 0i32;
    let mut start = 0;
    let mut i = 0;
    while i < b.len() {
        match b[i] {
            b'"' | b'\'' | b'`' => {
                let q = b[i];
                i += 1;
                while i < b.len() && b[i] != q {
                    if b[i] == b'\\' {
                        i += 1;
                    }
                    i += 1;
                }
            }
            b'(' | b'[' | b'{' | b'<' => depth += 1,
            b')' | b']' | b'}' | b'>' => depth -= 1,
            b',' if depth <= 0 => {
                out.push((start, &inner[start..i]));
                start = i + 1;
            }
            _ => {}
        }
        i += 1;
    }
    if start < inner.len() && !inner[start..].trim().is_empty() {
        out.push((start, &inner[start..]));
    }
    out
}

/// Whether byte `at` of `text` starts an identifier (not preceded by a
/// word character or `.`).
pub(crate) fn word_start(text: &str, at: usize) -> bool {
    at == 0
        || !text[..at]
            .chars()
            .next_back()
            .is_some_and(|c| c.is_alphanumeric() || c == '_' || c == '$' || c == '.')
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn masks_comments_keeps_strings() {
        let t = "a // x\nb /* y */ \"//z\" c";
        let m = mask_comments(t);
        assert_eq!(m.len(), t.len());
        assert!(!m.contains('x') && !m.contains('y'));
        assert!(m.contains("\"//z\""));
    }

    #[test]
    fn brackets_and_args() {
        let t = "f(a, g(b, c), \")\", [d, e])";
        assert_eq!(matching(t, 1), Some(t.len()));
        let inner = &t[2..t.len() - 1];
        let args: Vec<&str> = split_args(inner).iter().map(|(_, a)| a.trim()).collect();
        assert_eq!(args, vec!["a", "g(b, c)", "\")\"", "[d, e]"]);
        assert_eq!(literal(" @\"x\"").as_deref(), Some("x"));
        assert_eq!(literal("'a$b'"), None);
        assert_eq!(
            string_value("NAME", "const val NAME = \"Toast\"").as_deref(),
            Some("Toast")
        );
    }
}
