//! Dart primary constructors and the shorter constructor forms that came
//! with them, which the grammar does not know:
//!
//! ```dart
//! class const Tile({required final Db db, super.key}) extends Widget {
//!   this : assert(db.open);
//!   const new wide(Db db) : this(db: db);
//! }
//! ```
//!
//! [`rewrite`] hands the grammar a same-length source in the older syntax
//! (`LanguagePlugin::parse_source`); [`primary`] reads what was blanked, the
//! declared fields and the bases of a class without a body, from the source.

use std::ops::Range;

/// The primary constructor in a class header.
pub(crate) struct Primary {
    /// `const`, where the header starts with it.
    konst: Option<Range<usize>>,
    /// `._` of `class Tile._(…)`.
    suffix: Option<Range<usize>>,
    /// The parameter list, parentheses included; empty after a bare `const`.
    pub(crate) params: Range<usize>,
    /// The `;` that ends a class with no body.
    semicolon: Option<usize>,
}

const CLASS_MODIFIERS: &[&[u8]] = &[
    b"abstract",
    b"augment",
    b"base",
    b"final",
    b"interface",
    b"mixin",
    b"sealed",
];

fn is_word(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b == b'_' || b == b'$'
}

/// The end of the word at `i`, `i` itself when there is none.
fn word_end(src: &[u8], i: usize) -> usize {
    i + src[i..].iter().take_while(|b| is_word(**b)).count()
}

fn skip_space(src: &[u8], i: usize) -> usize {
    i + src[i..]
        .iter()
        .take_while(|b| b.is_ascii_whitespace())
        .count()
}

/// Past the comment or string literal at `i`; `None` when neither starts
/// there. Interpolations are read over as text.
fn skip_opaque(src: &[u8], i: usize) -> Option<usize> {
    let rest = &src[i..];
    let until = |from: usize, end: &[u8]| {
        rest[from..]
            .windows(end.len())
            .position(|w| w == end)
            .map_or(src.len(), |p| i + from + p + end.len())
    };
    if rest.starts_with(b"//") {
        return Some(until(2, b"\n"));
    }
    if rest.starts_with(b"/*") {
        return Some(until(2, b"*/"));
    }
    let q = *rest.first().filter(|b| matches!(b, b'"' | b'\''))?;
    if rest.starts_with(&[q, q, q]) {
        return Some(until(3, &[q, q, q]));
    }
    let mut j = i + 1;
    while j < src.len() && src[j] != q && src[j] != b'\n' {
        j += if src[j] == b'\\' { 2 } else { 1 };
    }
    Some((j + 1).min(src.len()))
}

/// Past the bracket closing the one at `i`.
fn skip_group(src: &[u8], i: usize) -> Option<usize> {
    let (open, close) = match src.get(i)? {
        b'(' => (b'(', b')'),
        b'<' => (b'<', b'>'),
        _ => return None,
    };
    let mut depth = 0usize;
    let mut j = i;
    while j < src.len() {
        if let Some(next) = skip_opaque(src, j) {
            j = next;
            continue;
        }
        if src[j] == open {
            depth += 1;
        } else if src[j] == close {
            depth -= 1;
            if depth == 0 {
                return Some(j + 1);
            }
        }
        j += 1;
    }
    None
}

/// Where the class whose primary constructor's parameters end at `i` has that
/// constructor's body (`this {…}`, `this : …;`).
fn body_of(src: &[u8], i: usize) -> Option<usize> {
    let mut i = i;
    // The depth of the brackets around `i`, the class's own the first.
    let mut depth = 0usize;
    let mut member = false;
    while i < src.len() {
        if let Some(next) = skip_opaque(src, i) {
            i = next;
            continue;
        }
        match src[i] {
            b'{' | b'(' | b'[' if depth > 0 || src[i] == b'{' => {
                depth += 1;
                member = depth == 1;
            }
            b'}' | b')' | b']' if depth > 0 => {
                depth -= 1;
                if depth == 0 {
                    return None;
                }
                member = depth == 1 && src[i] == b'}';
            }
            b';' => member = depth == 1,
            b if b.is_ascii_whitespace() => {}
            b if is_word(b) => {
                let end = word_end(src, i);
                let next = src.get(skip_space(src, end));
                if member && &src[i..end] == b"this" && matches!(next, Some(b'{' | b':'))
                {
                    return Some(i);
                }
                member = false;
                i = end;
                continue;
            }
            _ => member = false,
        }
        i += 1;
    }
    None
}

/// The primary constructor of the class (or enum) whose header goes on at
/// `i`, right after the `class` keyword or after its name.
pub(crate) fn primary(src: &[u8], i: usize) -> Option<Primary> {
    let mut at = skip_space(src, i);
    let mut end = word_end(src, at);
    let mut konst = None;
    if &src[at..end] == b"const" {
        konst = Some(at..end);
        at = skip_space(src, end);
        end = word_end(src, at);
    }
    if end > at {
        at = end;
    }
    let mut next = skip_space(src, at);
    if src.get(next) == Some(&b'<') {
        next = skip_space(src, skip_group(src, next)?);
    }
    let mut suffix = None;
    if src.get(next) == Some(&b'.') {
        let end = word_end(src, next + 1);
        suffix = Some(next..end);
        next = skip_space(src, end);
    }
    if src.get(next) != Some(&b'(') {
        return konst.map(|k| Primary {
            konst: Some(k),
            suffix: None,
            params: next..next,
            semicolon: None,
        });
    }
    let close = skip_group(src, next)?;
    let mut j = close;
    let semicolon = loop {
        if let Some(over) = skip_opaque(src, j) {
            j = over;
            continue;
        }
        match src.get(j) {
            Some(b';') => break Some(j),
            Some(b'{') | None => break None,
            _ => j += 1,
        }
    };
    Some(Primary {
        konst,
        suffix,
        params: next..close,
        semicolon,
    })
}

impl Primary {
    /// The name of a named one (`Tile._(…)`).
    pub(crate) fn name<'s>(&self, src: &'s [u8]) -> Option<&'s str> {
        let suffix = self.suffix.as_ref()?;
        std::str::from_utf8(&src[suffix.start + 1..suffix.end]).ok()
    }

    /// The types a class with no body names as its bases, which the rewrite
    /// leaves out of the tree.
    pub(crate) fn bases(&self, src: &[u8]) -> Vec<String> {
        pieces(self.clauses(src).unwrap_or_default(), true)
    }

    /// The `extends`, `with` and `implements` clauses of a class with no
    /// body.
    pub(crate) fn clauses<'s>(&self, src: &'s [u8]) -> Option<&'s str> {
        std::str::from_utf8(&src[self.params.end..self.semicolon?]).ok()
    }

    /// `(name, type)` of each parameter that declares a field (`final Db
    /// db`); the type is empty where none is written.
    pub(crate) fn fields(&self, src: &[u8]) -> Vec<(String, String)> {
        let inner = self.params.start + 1..self.params.end.saturating_sub(1);
        let text = src.get(inner).and_then(|s| std::str::from_utf8(s).ok());
        let mut out = Vec::new();
        for piece in pieces(text.unwrap_or_default(), false) {
            let words: Vec<&str> = piece.split(' ').collect();
            let Some(at) = words
                .iter()
                .position(|w| !matches!(*w, "required" | "covariant"))
                .filter(|at| matches!(words[*at], "final" | "var"))
            else {
                continue;
            };
            if let [ty @ .., name] = &words[at + 1..]
                && name.bytes().all(is_word)
            {
                out.push((name.to_string(), ty.join(" ")));
            }
        }
        out
    }
}

/// The types the `with` clause in `clauses` names.
pub(super) fn mixins(clauses: &str) -> Vec<String> {
    let words = |w: &str| {
        let at = clauses.match_indices(w).map(|(i, _)| i).find(|&i| {
            let word =
                |c: Option<char>| c.is_some_and(|c| c.is_alphanumeric() || c == '_');
            !word(clauses[..i].chars().next_back())
                && !word(clauses[i + w.len()..].chars().next())
        })?;
        Some((at, at + w.len()))
    };
    let Some((_, from)) = words("with") else {
        return Vec::new();
    };
    let to = words("implements")
        .map(|(at, _)| at)
        .filter(|at| *at > from)
        .unwrap_or(clauses.len());
    pieces(&clauses[from..to], false)
}

/// `text` split at its commas outside every bracket, comments, annotations
/// and default values left out, whitespace folded. Braces and square
/// brackets around optional parameters count as commas, as do the words
/// opening a base clause when `clauses`.
pub(crate) fn pieces(text: &str, clauses: bool) -> Vec<String> {
    let src = text.as_bytes();
    let mut out: Vec<String> = Vec::new();
    let mut piece: Vec<u8> = Vec::new();
    let mut depth = 0usize;
    let mut value = false;
    let mut i = 0;
    let mut flush = |piece: &mut Vec<u8>| {
        let words = String::from_utf8_lossy(piece);
        let words = words.split_whitespace().collect::<Vec<_>>().join(" ");
        if !words.is_empty() {
            out.push(words);
        }
        piece.clear();
    };
    while i < src.len() {
        if let Some(next) = skip_opaque(src, i) {
            piece.push(b' ');
            i = next;
            continue;
        }
        let b = src[i];
        if depth == 0 && b == b'@' {
            let mut end = i + 1;
            while end < src.len() && (is_word(src[end]) || src[end] == b'.') {
                end += 1;
            }
            i = skip_group(src, end)
                .filter(|_| src[end] == b'(')
                .unwrap_or(end);
            continue;
        }
        let word = word_end(src, i);
        if clauses
            && depth == 0
            && matches!(&src[i..word], b"extends" | b"with" | b"implements")
        {
            flush(&mut piece);
            i = word;
            continue;
        }
        match b {
            b'{' | b'}' | b'[' | b']' | b',' if depth == 0 && (!value || b == b',') => {
                flush(&mut piece);
                value = false;
            }
            b'=' if depth == 0 => value = true,
            _ => {
                match b {
                    b'(' | b'<' | b'[' | b'{' => depth += 1,
                    b')' | b'>' | b']' | b'}' => depth = depth.saturating_sub(1),
                    _ => {}
                }
                if !value {
                    let end = word.max(i + 1);
                    piece.extend_from_slice(&src[i..end]);
                    i = end;
                    continue;
                }
            }
        }
        i += 1;
    }
    flush(&mut piece);
    out
}

/// `src` with every form above in the syntax the grammar reads, byte for
/// byte in place, or `None` when it has none:
///
/// * a primary constructor is blanked, the bodiless class's bases with it,
///   and its parentheses are the class's body;
/// * `this {…}` and `this : …;`, the primary constructor's body, become the
///   constructor `x() …`;
/// * a constructor written `new(…)` or `new named(…)` becomes `xxx(…)` or
///   `xxx.named(…)`.
pub(super) fn rewrite(src: &[u8]) -> Option<Vec<u8>> {
    let mut out: Option<Vec<u8>> = None;
    let blank = |out: &mut Vec<u8>, range: Range<usize>| {
        for b in &mut out[range] {
            if *b != b'\n' && *b != b'\r' {
                *b = b' ';
            }
        }
    };
    // Whether the line before may end a member, so that one starts here.
    let mut member = false;
    let mut start = 0;
    for line in src.split_inclusive(|b| *b == b'\n') {
        let at = start + line.iter().take_while(|b| b.is_ascii_whitespace()).count();
        start += line.len();
        let text = line.trim_ascii();
        if text.is_empty() {
            continue;
        }
        let begins = std::mem::replace(
            &mut member,
            text.starts_with(b"//")
                || text.starts_with(b"@")
                || text.ends_with(b"*/")
                || matches!(text.last(), Some(b'{' | b'}' | b';')),
        );
        let mut end = word_end(src, at);
        let mut word = &src[at..end];
        let mut from = at;
        while CLASS_MODIFIERS.contains(&word) {
            from = skip_space(src, end);
            end = word_end(src, from);
            word = &src[from..end];
        }
        if matches!(word, b"class" | b"enum") {
            let Some(p) = primary(src, end) else { continue };
            let out = out.get_or_insert_with(|| src.to_vec());
            for r in p.konst.into_iter().chain(p.suffix) {
                blank(out, r);
            }
            blank(out, p.params.clone());
            match p.semicolon {
                Some(end) => {
                    blank(out, p.params.end..end + 1);
                    out[p.params.start] = b'{';
                    out[p.params.end - 1] = b'}';
                }
                None => {
                    if let Some(this) = body_of(src, p.params.end) {
                        out[this..this + 4].copy_from_slice(b"x() ");
                    }
                }
            }
            continue;
        }
        if !begins {
            continue;
        }
        let konst = word == b"const";
        if konst {
            from = skip_space(src, end);
            end = word_end(src, from);
            word = &src[from..end];
        }
        let next = skip_space(src, end);
        if word == b"this" && !konst && matches!(src.get(next), Some(b'{' | b':')) {
            let out = out.get_or_insert_with(|| src.to_vec());
            out[from..end].copy_from_slice(b"x() ");
        } else if word == b"new" {
            let named = word_end(src, next);
            let lower = src
                .get(next)
                .is_some_and(|b| b.is_ascii_lowercase() || *b == b'_');
            if src.get(next) == Some(&b'(') {
                let out = out.get_or_insert_with(|| src.to_vec());
                out[from..end].copy_from_slice(b"xxx");
            } else if lower
                && src.get(end) == Some(&b' ')
                && src.get(named) == Some(&b'(')
            {
                let out = out.get_or_insert_with(|| src.to_vec());
                out[from..end].copy_from_slice(b"xxx");
                out[end] = b'.';
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rewritten(src: &str) -> String {
        let out = rewrite(src.as_bytes()).expect("rewritten");
        assert_eq!(out.len(), src.len());
        String::from_utf8(out).unwrap()
    }

    #[test]
    fn headers_are_blanked_in_place() {
        assert_eq!(
            rewritten("class const X({final int a = 1}) extends Y {}\n"),
            "class       X                    extends Y {}\n"
        );
        assert_eq!(
            rewritten("final class X<T>._(var int a,\n  int b) {}\n"),
            "final class X<T>             \n         {}\n"
        );
        assert_eq!(
            rewritten("class M() extends N implements O<P>;\n"),
            "class M{}                           \n"
        );
        assert_eq!(
            rewritten("enum const E(int a) { b(1) }"),
            "enum       E        { b(1) }"
        );
    }

    #[test]
    fn member_shorthands_take_the_older_form() {
        assert_eq!(
            rewritten(
                "class X {\n  this : super(1);\n  const new(int a);\n  new of(int a);\n}\n"
            ),
            "class X {\n  x()  : super(1);\n  const xxx(int a);\n  xxx.of(int a);\n}\n"
        );
        assert_eq!(
            rewritten("  int a;\n  this {\n  }\n"),
            "  int a;\n  x()  {\n  }\n"
        );
    }

    #[test]
    fn a_body_beside_its_class_is_read() {
        assert_eq!(
            rewritten("class X(int a) { int b = f({1}); this { g(); } void h() {} }\n"),
            "class X        { int b = f({1}); x()  { g(); } void h() {} }\n"
        );
        assert_eq!(
            rewritten("class X(int a) { var b = c ? this : 1; }\n"),
            "class X        { var b = c ? this : 1; }\n"
        );
    }

    #[test]
    fn older_dart_is_left_alone() {
        for src in [
            "class X extends Y<int> with Z {\n  const X(this.a);\n  X.b() : a = 1;\n}\n",
            "/// class X (see Y)\nclass X {}\n",
            "void f() {\n  new Foo(1);\n  a ?\n  this : b;\n  this.m();\n}\n",
        ] {
            assert!(rewrite(src.as_bytes()).is_none(), "{src}");
        }
    }

    #[test]
    fn fields_and_bases_are_read_from_the_source() {
        let src = "class X(final Db db, int n, {\n  /// a, b\n  required final Map<A, B> m,\n  \
                   @Old('x') var Log? log = const Log(1, 2), super.key, final k,\n}) \
                   extends Y<A, B> with M implements I, J;";
        let p = primary(src.as_bytes(), 5).unwrap();
        let fields = p.fields(src.as_bytes());
        let fields: Vec<(&str, &str)> = fields
            .iter()
            .map(|(n, t)| (n.as_str(), t.as_str()))
            .collect();
        assert_eq!(
            fields,
            [("db", "Db"), ("m", "Map<A, B>"), ("log", "Log?"), ("k", "")]
        );
        assert_eq!(p.bases(src.as_bytes()), ["Y<A, B>", "M", "I", "J"]);
    }
}
