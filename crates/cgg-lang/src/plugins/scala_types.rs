//! Which Scala type a position is written in, read from the text.
//!
//! A construct the grammar cannot read (an XML literal, `←`, a query of
//! quoted columns) can break the type around it apart: its header and
//! members become siblings under an `ERROR` node, and the members have no
//! owner. Types are delimited by braces, so their bodies are read here
//! without the grammar, in one pass, for the files whose tree has errors.

/// A type with a braced body.
#[derive(Debug, PartialEq)]
pub(super) struct TypeBody {
    pub name: String,
    /// `class`, `trait` or `object`.
    pub kind: &'static str,
    /// The keyword, the `{` and the offset after the `}`.
    pub start: usize,
    pub open: usize,
    pub end: usize,
}

#[derive(Clone, Copy, PartialEq)]
enum Token {
    /// An identifier or keyword; an operator character is [`Token::Other`].
    Word(usize, usize),
    /// A bracket, comma or other single character.
    Other(u8, usize),
    Newline,
    /// A string or character literal.
    Literal,
}

/// The braced types of `src`, in source order. Empty when the braces do not
/// balance, which means they were misread.
pub(super) fn type_bodies(src: &[u8]) -> Vec<TypeBody> {
    let mut tokens = Vec::new();
    lex(src, 0, 0, &mut tokens);
    let mut out: Vec<TypeBody> = Vec::new();
    // The open brackets, with the type a brace is the body of.
    let mut open: Vec<(u8, Option<usize>)> = Vec::new();
    let mut i = 0;
    while let Some(&t) = tokens.get(i) {
        i += 1;
        match t {
            Token::Other(b @ (b'{' | b'(' | b'['), _) => open.push((b, None)),
            Token::Other(b @ (b'}' | b')' | b']'), at) => {
                let want = match b {
                    b'}' => b'{',
                    b')' => b'(',
                    _ => b'[',
                };
                match open.pop() {
                    Some((b, of)) if b == want => {
                        if let Some(of) = of {
                            out[of].end = at + 1;
                        }
                    }
                    _ => return Vec::new(),
                }
            }
            Token::Word(from, to) => {
                let kind = match &src[from..to] {
                    b"class" => "class",
                    b"trait" => "trait",
                    b"object" => "object",
                    _ => continue,
                };
                let package = i >= 2
                    && matches!(tokens[i - 2], Token::Word(a, b) if &src[a..b] == b"package");
                let Some(&Token::Word(a, b)) = tokens.get(i) else {
                    continue;
                };
                if package {
                    continue;
                }
                if let Some(brace) = body_brace(src, &tokens, i + 1)
                    && let Token::Other(_, at) = tokens[brace]
                {
                    // The header holds whole bracket groups only.
                    open.push((b'{', Some(out.len())));
                    out.push(TypeBody {
                        name: String::from_utf8_lossy(&src[a..b]).into_owned(),
                        kind,
                        start: from,
                        open: at,
                        end: at,
                    });
                    i = brace + 1;
                }
            }
            _ => {}
        }
    }
    if open.is_empty() { out } else { Vec::new() }
}

/// The index of the `{` opening the body of the type whose name ends before
/// token `i`; `None` for a type written without one.
fn body_brace(src: &[u8], tokens: &[Token], mut i: usize) -> Option<usize> {
    let mut depth = 0usize;
    // Whether the header may go on after a line break.
    let mut unfinished = false;
    while let Some(t) = tokens.get(i) {
        match *t {
            Token::Other(b'{', _) if depth == 0 => return Some(i),
            Token::Other(b'(' | b'[' | b'{', _) => depth += 1,
            Token::Other(b')' | b']' | b'}', _) => {
                depth = depth.checked_sub(1)?;
                unfinished = false;
            }
            Token::Newline if depth == 0 => {
                let next = tokens[i..].iter().find(|t| **t != Token::Newline)?;
                let goes_on = match *next {
                    Token::Word(a, b) => matches!(
                        &src[a..b],
                        b"extends" | b"with" | b"derives" | b"private" | b"protected"
                    ),
                    Token::Other(b, _) => matches!(b, b'(' | b'[' | b'{' | b'@'),
                    _ => false,
                };
                if !goes_on && !unfinished {
                    return None;
                }
            }
            Token::Word(a, b) if depth == 0 => match &src[a..b] {
                b"extends" | b"with" => unfinished = true,
                b"class" | b"trait" | b"object" | b"def" | b"val" | b"var" | b"case"
                | b"import" | b"package" | b"type" => return None,
                _ => unfinished = false,
            },
            Token::Other(b';' | b'=', _) if depth == 0 => return None,
            _ => {}
        }
        i += 1;
    }
    None
}

/// Interpolations nested deeper than this are read as text.
const MAX_NESTED: u32 = 32;

/// Reads `src` from `i` into `out`; with `nested` interpolations around it,
/// up to the `}` closing the innermost, whose offset is returned.
fn lex(src: &[u8], mut i: usize, nested: u32, out: &mut Vec<Token>) -> usize {
    let word = |b: u8| b.is_ascii_alphanumeric() || b == b'_' || b == b'$' || b >= 0x80;
    let mut depth = 0usize;
    while let Some(&b) = src.get(i) {
        match b {
            b'\n' => out.push(Token::Newline),
            b'/' if src.get(i + 1) == Some(&b'/') => {
                while src.get(i).is_some_and(|b| *b != b'\n') {
                    i += 1;
                }
                continue;
            }
            b'/' if src.get(i + 1) == Some(&b'*') => {
                let mut open = 0usize;
                while i < src.len() {
                    if src[i..].starts_with(b"/*") {
                        open += 1;
                        i += 2;
                    } else if src[i..].starts_with(b"*/") {
                        open -= 1;
                        i += 2;
                        if open == 0 {
                            break;
                        }
                    } else {
                        i += 1;
                    }
                }
                continue;
            }
            b'"' => {
                let interpolated = i > 0 && word(src[i - 1]);
                i = string_end(src, i, interpolated && nested < MAX_NESTED, nested);
                out.push(Token::Literal);
                continue;
            }
            b'\'' => {
                // `'{'`, `'\n'`; a symbol (`'name`) or a quote in XML text
                // is one character of no interest.
                let rest = &src[i + 1..src.len().min(i + 9)];
                let from = match rest.first() {
                    Some(b'\\') => 2,
                    // The bytes of one character.
                    Some(_) => {
                        1 + rest[1..].iter().take_while(|b| **b & 0xc0 == 0x80).count()
                    }
                    None => 0,
                };
                let close = rest.iter().skip(from).position(|b| *b == b'\'');
                let end = close
                    .filter(|n| *n == 0 || from == 2)
                    .map(|n| i + 1 + from + n);
                i = end.map_or(i + 1, |e| e + 1);
                out.push(Token::Literal);
                continue;
            }
            b'`' => {
                let from = i;
                i += 1;
                while src.get(i).is_some_and(|b| !matches!(b, b'`' | b'\n')) {
                    i += 1;
                }
                i += 1;
                out.push(Token::Word(from, i.min(src.len())));
                continue;
            }
            b'{' => {
                depth += 1;
                out.push(Token::Other(b, i));
            }
            b'}' => {
                if nested > 0 && depth == 0 {
                    return i;
                }
                depth = depth.saturating_sub(1);
                out.push(Token::Other(b, i));
            }
            _ if word(b) => {
                let from = i;
                while src.get(i).is_some_and(|b| word(*b)) {
                    i += 1;
                }
                out.push(Token::Word(from, i));
                continue;
            }
            _ if b.is_ascii_whitespace() => {}
            _ => out.push(Token::Other(b, i)),
        }
        i += 1;
    }
    i
}

/// The offset after the string literal opening at `i`.
fn string_end(src: &[u8], mut i: usize, interpolated: bool, nested: u32) -> usize {
    let triple = src[i..].starts_with(b"\"\"\"");
    i += if triple { 3 } else { 1 };
    while let Some(&b) = src.get(i) {
        match b {
            b'"' if !triple => return i + 1,
            b'"' if src[i..].starts_with(b"\"\"\"") => {
                // `""""` ends with a quote of its own.
                while src.get(i) == Some(&b'"') {
                    i += 1;
                }
                return i;
            }
            b'\n' if !triple => return i,
            b'\\' if !triple => i += 2,
            b'$' if interpolated && src.get(i + 1) == Some(&b'{') => {
                // The expression's brackets close within it.
                i = lex(src, i + 2, nested + 1, &mut Vec::new()) + 1;
            }
            b'$' if interpolated && src.get(i + 1) == Some(&b'"') => i += 2,
            _ => i += 1,
        }
    }
    src.len()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn bodies(src: &str) -> Vec<(String, String)> {
        type_bodies(src.as_bytes())
            .into_iter()
            .map(|t| (t.name, src[t.open..t.end].to_string()))
            .collect()
    }

    fn names(src: &str) -> Vec<String> {
        bodies(src).into_iter().map(|(n, _)| n).collect()
    }

    #[test]
    fn bodies_are_matched_past_literals_and_comments() {
        let src = "class A { val s = \"}\"; val c = '}'; val d = '\\''; /* } /* } */ */ // }\n \
                   val t = \"\"\" } \"x\" \"\"\"\"; val i = s\"${ Map(\"}\" -> \"{\") } $\"}\" }\n\
                   object B { val x = <a b=\"}\">it's {y}</a> }\n";
        let b = bodies(src);
        assert_eq!(b.len(), 2, "{b:?}");
        assert_eq!(b[0].0, "A");
        assert!(b[0].1.ends_with("$\"}\" }"), "{b:?}");
        assert_eq!(b[1].0, "B");
    }

    #[test]
    fn a_header_ends_with_its_line_unless_it_goes_on() {
        assert_eq!(
            names(
                "case class P(x: Int = { 1 })\n\"it\" should { }\nclass Q\n  extends R(1)\n  \
                 with S {\n}\ntrait T[A <: B] {}\nclass U extends\n V {}\nobject W { class X { } }"
            ),
            ["Q", "T", "U", "W", "X"]
        );
        assert!(names("package object p { def f = 1 }").is_empty());
        assert!(names("val c = classOf[A]; type T = B { }").is_empty());
    }

    #[test]
    fn unbalanced_braces_name_no_type() {
        assert!(names("class A { def f = (1 }").is_empty());
        assert!(names("class A { ").is_empty());
        assert!(names("class A { } }").is_empty());
        for s in [
            "'", "'\\", "\"\\", "s\"${", "`", "/*", "class", "class A(", "'é",
        ] {
            assert!(names(s).is_empty());
        }
        assert!(names(&"s\"${".repeat(200_000)).is_empty());
    }
}
