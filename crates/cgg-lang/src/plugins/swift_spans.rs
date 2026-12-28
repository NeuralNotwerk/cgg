//! Where the types of a Swift file begin and end, read off its braces.
//!
//! Around some errors the grammar ends a type early, or reads no type at
//! all, and leaves the members below as declarations of the file's own
//! level. The braces still say which type they are in.

/// A type declaration and the body its braces enclose.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct TypeSpan {
    /// `class`, `struct`, `enum`, `actor`, `extension` or `protocol`.
    pub keyword: String,
    /// As written, an extension's path included.
    pub name: String,
    pub name_byte: usize,
    pub open: usize,
    /// The types it derives from or conforms to, without type arguments.
    pub bases: Vec<String>,
}

/// The braces of a file.
#[derive(Debug, Default)]
pub(super) struct Braces {
    /// Its types, outermost first.
    pub types: Vec<TypeSpan>,
    /// Each pair by where it opens.
    pairs: Vec<Pair>,
}

#[derive(Debug)]
struct Pair {
    open: usize,
    close: usize,
    /// The pair around it.
    outer: Option<usize>,
    /// The type whose body it is.
    of: Option<usize>,
}

impl Braces {
    /// The places in [`Braces::types`] of the types around `at`, innermost
    /// first, and whether the braces next to it are a type's.
    pub(super) fn around(&self, at: usize) -> (Vec<usize>, bool) {
        let before = self.pairs.partition_point(|p| p.open < at);
        let mut pair = before.checked_sub(1);
        let mut out = Vec::new();
        let mut member = None;
        while let Some(i) = pair {
            let p = &self.pairs[i];
            if at < p.close {
                member.get_or_insert(p.of.is_some());
                out.extend(p.of);
            }
            pair = p.outer;
        }
        (out, member == Some(true))
    }
}

const KEYWORDS: &[&str] = &["actor", "class", "enum", "extension", "protocol", "struct"];

/// Words after `class` that make it a modifier (`class func make()`).
const MEMBERS: &[&str] = &[
    "async",
    "final",
    "func",
    "init",
    "internal",
    "let",
    "nonisolated",
    "override",
    "private",
    "public",
    "subscript",
    "var",
];

struct Header<'s> {
    keyword: &'s str,
    name: &'s str,
    name_byte: usize,
}

fn is_word(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b == b'_' || b >= 0x80
}

/// The braces of `src`; none where they do not match.
pub(super) fn braces(src: &str) -> Braces {
    let b = src.as_bytes();
    let mut out: Vec<TypeSpan> = Vec::new();
    let mut pairs: Vec<Pair> = Vec::new();
    let mut inside: Option<usize> = None;
    let mut header: Option<Header> = None;
    let mut i = 0;
    while i < b.len() {
        match b[i] {
            b'/' if matches!(b.get(i + 1), Some(b'/' | b'*')) => {
                i = after_comment(b, i);
                continue;
            }
            b'"' => {
                i = after_string(b, i, 0);
                header = None;
                continue;
            }
            b'#' => {
                let quote = i + b[i..].iter().take_while(|c| **c == b'#').count();
                if b.get(quote) == Some(&b'"') {
                    i = after_string(b, quote, quote - i);
                    header = None;
                    continue;
                }
                i = quote;
                continue;
            }
            b'{' => {
                let of = header.take().map(|h| {
                    out.push(TypeSpan {
                        keyword: h.keyword.to_string(),
                        name: h.name.to_string(),
                        name_byte: h.name_byte,
                        open: i,
                        bases: bases(&src[h.name_byte + h.name.len()..i]),
                    });
                    out.len() - 1
                });
                pairs.push(Pair {
                    open: i,
                    close: 0,
                    outer: inside,
                    of,
                });
                inside = Some(pairs.len() - 1);
            }
            b'}' => {
                let Some(pair) = inside.map(|p| &mut pairs[p]) else {
                    return Braces::default();
                };
                pair.close = i;
                inside = pair.outer;
                header = None;
            }
            b';' | b'=' if header.is_some() && b.get(i + 1) != Some(&b'=') => {
                // `where A == B` goes on.
                if b[i] == b';' || b[i - 1] != b'=' {
                    header = None;
                }
            }
            c if is_word(c) => {
                let end = i + b[i..].iter().take_while(|c| is_word(**c)).count();
                let word = &src[i..end];
                let member = i > 0 && matches!(b[i - 1], b'.' | b'`');
                if !member && KEYWORDS.contains(&word) {
                    if let Some(h) = header_at(src, word, end) {
                        i = h.name_byte + h.name.len();
                        header = Some(h);
                        continue;
                    }
                } else if matches!(word, "func" | "var" | "let" | "case" | "init") {
                    header = None;
                }
                i = end;
                continue;
            }
            _ => {}
        }
        i += 1;
    }
    match inside {
        None => Braces { types: out, pairs },
        Some(_) => Braces::default(),
    }
}

/// The type the declaration `keyword` ending at `at` names.
fn header_at<'s>(src: &'s str, keyword: &'s str, at: usize) -> Option<Header<'s>> {
    let rest = &src[at..];
    let start = at + (rest.len() - rest.trim_start().len());
    let len = src[start..]
        .bytes()
        .take_while(|c| is_word(*c) || *c == b'.')
        .count();
    let name = &src[start..start + len];
    let named = start > at
        && !name.starts_with(|c: char| c.is_ascii_digit() || c == '.')
        && !name.is_empty()
        && !MEMBERS.contains(&name);
    // `actor.run()`, `struct = 1`.
    let goes_on = src[start + len..].trim_start();
    let declares = goes_on.starts_with(['{', ':', '<', '/'])
        || goes_on.starts_with("where ")
        || goes_on.starts_with('~');
    (named && declares).then_some(Header {
        keyword,
        name,
        name_byte: start,
    })
}

/// The bases a header names after its type's name.
fn bases(header: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut depth = 0usize;
    let mut one = String::new();
    let mut listed = false;
    let mut push = |one: &mut String| {
        let named = one
            .split_whitespace()
            .find(|w| !w.starts_with(['@', '~', '/']))
            .map(str::to_string);
        if let Some(n) = named.filter(|n| !out.contains(n)) {
            out.push(n);
        }
        one.clear();
    };
    let end = header.find(" where ").unwrap_or(header.len());
    for c in header[..end].chars() {
        match c {
            '<' | '(' => depth += 1,
            '>' | ')' => depth = depth.saturating_sub(1),
            _ if depth > 0 => {}
            ':' => listed = true,
            ',' | '&' => push(&mut one),
            c if listed => one.push(c),
            _ => {}
        }
    }
    push(&mut one);
    out
}

fn after_comment(b: &[u8], at: usize) -> usize {
    if b[at + 1] == b'/' {
        return at + b[at..].iter().take_while(|c| **c != b'\n').count();
    }
    let (mut depth, mut i) = (0usize, at);
    while i < b.len() {
        match (b[i], b.get(i + 1)) {
            (b'/', Some(b'*')) => {
                depth += 1;
                i += 2;
            }
            (b'*', Some(b'/')) => {
                depth -= 1;
                i += 2;
                if depth == 0 {
                    return i;
                }
            }
            _ => i += 1,
        }
    }
    i
}

/// The byte after the string whose quote is at `at`, `hashes` before it.
fn after_string(b: &[u8], at: usize, hashes: usize) -> usize {
    let long = b[at..].starts_with(b"\"\"\"");
    let quote: &[u8] = if long { b"\"\"\"" } else { b"\"" };
    let hashed = |i: usize| {
        b.get(i..i + hashes)
            .is_some_and(|h| h.iter().all(|c| *c == b'#'))
    };
    let mut i = at + quote.len();
    // The parentheses open in each interpolation around `i`.
    let mut inner = 0usize;
    while i < b.len() {
        if inner > 0 {
            match b[i] {
                b'(' => inner += 1,
                b')' => inner -= 1,
                // A string of its own; what it interpolates is read over
                // as text, which only an unbalanced quote could tell.
                b'"' => {
                    i += 1;
                    while i < b.len() && b[i] != b'"' && b[i] != b'\n' {
                        i += 1 + usize::from(b[i] == b'\\');
                    }
                }
                b'\n' if !long => return i,
                _ => {}
            }
            i += 1;
        } else if b[i] == b'\\' && hashed(i + 1) {
            i += 1 + hashes;
            inner = usize::from(b.get(i) == Some(&b'('));
            i += 1;
        } else if b[i..].starts_with(quote) && hashed(i + quote.len()) {
            return i + quote.len() + hashes;
        } else if b[i] == b'\n' && !long {
            return i;
        } else {
            i += 1;
        }
    }
    b.len()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn read(src: &str) -> Vec<(String, String, usize, usize)> {
        let line = |at: usize| src[..at].matches('\n').count() + 1;
        let read = braces(src);
        let close = |i: usize| read.pairs.iter().find(|p| p.of == Some(i)).unwrap().close;
        read.types
            .iter()
            .enumerate()
            .map(|(i, t)| {
                let (from, to) = (line(t.open), line(close(i)));
                (t.name.clone(), t.bases.join(","), from, to)
            })
            .collect()
    }

    #[test]
    fn types_end_at_their_own_brace() {
        let src = "\
@MainActor final class Store<T: P>: Base<T>, @unchecked Sendable where T: Q {
  class func make() -> Store { Store() }
  let s = \"}\\(f(\"{\"))\", r = #\"}\"\\\"#  // }
  /* } /* } */ } */
  let long = \"\"\"
    } \"quoted\" {
    \"\"\"
  enum Kind { case a, b }
  func run(actor: Actor) { let x = actor.kind; if x == .class { } }
}
extension Outer.Inner { }
protocol P: AnyObject { associatedtype T }
";
        let of = |n: &str, b: &str, o, c| (n.to_string(), b.to_string(), o, c);
        assert_eq!(
            read(src),
            [
                of("Store", "Base,Sendable", 1, 10),
                of("Kind", "", 8, 8),
                of("Outer.Inner", "", 11, 11),
                of("P", "AnyObject", 12, 12),
            ]
        );
    }

    #[test]
    fn a_file_whose_braces_do_not_match_has_none() {
        assert_eq!(read("class A { func f() {\n}\n"), []);
        assert_eq!(read("}\nclass A { }\n"), []);
    }
}
