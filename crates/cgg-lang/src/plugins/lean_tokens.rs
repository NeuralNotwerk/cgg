//! The words of a Lean 4 file.
//!
//! Lean's syntax is extensible and depends on layout, so the tree-sitter
//! grammar gives up on much of an ordinary file (`mutual`, `where`
//! functions, `₁` in a name) and often loses the declarations after it.
//! Its lexical syntax is fixed; `lean_read` works from the words.

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Kind {
    /// One part of a name, `«…»` included.
    Word,
    /// `` `name `` or ``` ``name ```.
    NameLit,
    Number,
    Str,
    /// An operator, a bracket or any other character.
    Symbol,
}

#[derive(Clone, Copy, Debug)]
pub(super) struct Token<'a> {
    pub(super) kind: Kind,
    pub(super) text: &'a str,
    pub(super) start: u32,
    pub(super) line: u32,
    /// In characters, from 0.
    pub(super) col: u32,
    /// The first word of its line.
    pub(super) first: bool,
    /// No space stands before it.
    pub(super) glued: bool,
}

impl Token<'_> {
    pub(super) fn end(&self) -> u32 {
        self.start + self.text.len() as u32
    }
    /// The symbol or keyword `t`; never a name in `«»`.
    pub(super) fn is(&self, t: &str) -> bool {
        self.text == t && matches!(self.kind, Kind::Symbol | Kind::Word)
    }
    /// The name it is, without `«»`.
    pub(super) fn name(&self) -> &str {
        self.text
            .strip_prefix('«')
            .and_then(|t| t.strip_suffix('»'))
            .unwrap_or(self.text)
    }
}

/// `isLetterLike` of Lean's `Init.Meta`, and ASCII letters.
fn starts_word(c: char) -> bool {
    c.is_ascii_alphabetic()
        || c == '_'
        || matches!(c,
            '\u{3b1}'..='\u{3c9}' | '\u{391}'..='\u{3a9}' | '\u{3ca}'..='\u{3fb}'
            | '\u{1f00}'..='\u{1ffe}' | '\u{2100}'..='\u{214f}'
            | '\u{1d49c}'..='\u{1d59f}' | '\u{c0}'..='\u{17f}')
            && !matches!(c, 'λ' | 'Π' | 'Σ' | '×' | '÷')
}

fn in_word(c: char) -> bool {
    starts_word(c)
        || c.is_ascii_digit()
        || matches!(c, '\'' | '!' | '?')
        || matches!(c,
            '\u{2080}'..='\u{2089}' | '\u{2090}'..='\u{209c}'
            | '\u{1d62}'..='\u{1d6a}' | '\u{2c7c}')
}

/// Operators read as one symbol, longest first.
const SYMBOLS: &[&str] = &[
    "|>.", "<;>", "...", "<$>", "<*>", ">>=", ":=", "=>", "<|", "|>", "<-", "->", "..",
    "::", "//", "||", "&&", "==", "!=", "++", "?_", "$>",
];

struct Lexer<'a> {
    src: &'a str,
    at: usize,
    line: u32,
    line_start: usize,
    out: Vec<Token<'a>>,
    last_line: u32,
    last_end: usize,
}

/// The words of `src` between its bytes `from` and `to`, comments left out.
/// An interpolated string's expressions follow the string, in parentheses
/// that stand where its braces do.
pub(super) fn tokens(src: &str) -> Vec<Token<'_>> {
    let mut lx = Lexer {
        src,
        at: 0,
        line: 1,
        line_start: 0,
        out: Vec::new(),
        last_line: 0,
        last_end: usize::MAX,
    };
    lx.run(src.len());
    lx.out
}

impl<'a> Lexer<'a> {
    fn rest(&self) -> &'a str {
        &self.src[self.at..]
    }

    /// Step over `n` bytes, counting lines.
    fn skip(&mut self, n: usize) {
        let to = (self.at + n).min(self.src.len());
        for (i, b) in self.src.as_bytes()[self.at..to].iter().enumerate() {
            if *b == b'\n' {
                self.line += 1;
                self.line_start = self.at + i + 1;
            }
        }
        self.at = to;
    }

    fn push(&mut self, kind: Kind, len: usize) {
        let col = self.src[self.line_start..self.at].chars().count() as u32;
        self.out.push(Token {
            kind,
            text: &self.src[self.at..self.at + len],
            start: self.at as u32,
            line: self.line,
            col,
            first: self.last_line != self.line,
            glued: self.last_end == self.at,
        });
        self.last_line = self.line;
        self.skip(len);
        // A string ends on a later line than it began.
        self.last_line = self.line;
        self.last_end = self.at;
    }

    fn run(&mut self, to: usize) {
        while self.at < to {
            let rest = self.rest();
            let Some(c) = rest.chars().next() else { return };
            if c.is_whitespace() {
                self.skip(c.len_utf8());
            } else if rest.starts_with("--") {
                self.skip(rest.find('\n').unwrap_or(rest.len()));
            } else if rest.starts_with("/-") {
                self.skip(comment_len(rest));
            } else if c == '"' {
                self.string(0);
            } else if let Some(hashes) = raw_string(rest) {
                let close = format!("\"{}", "#".repeat(hashes));
                let body = 2 + hashes;
                let len = rest[body..]
                    .find(&close)
                    .map_or(rest.len(), |i| body + i + close.len());
                self.push(Kind::Str, len);
            } else if c == '\'' {
                match char_len(rest) {
                    Some(n) => self.push(Kind::Str, n),
                    None => self.push(Kind::Symbol, 1),
                }
            } else if starts_word(c) || c == '«' {
                let len = word_len(rest);
                // `s!"…"`, `m!"…"`.
                if rest[len..].starts_with('"') && rest[..len].ends_with('!') {
                    self.string(len);
                } else {
                    self.push(Kind::Word, len);
                }
            } else if c.is_ascii_digit() {
                let len = rest
                    .find(|c: char| !c.is_ascii_alphanumeric() && c != '_')
                    .unwrap_or(rest.len());
                self.push(Kind::Number, len);
            } else if c == '`' {
                let ticks = rest.bytes().take_while(|b| *b == b'`').count();
                let after = &rest[ticks..];
                if after.starts_with(|c| starts_word(c) || c == '«') {
                    let mut len = ticks + word_len(after);
                    while rest[len..].starts_with('.')
                        && rest[len + 1..].starts_with(|c| starts_word(c) || c == '«')
                    {
                        len += 1 + word_len(&rest[len + 1..]);
                    }
                    self.push(Kind::NameLit, len);
                } else {
                    self.push(Kind::Symbol, ticks);
                }
            } else if c == '#' && rest[1..].starts_with(starts_word) {
                self.push(Kind::Word, 1 + word_len(&rest[1..]));
            } else {
                let len = SYMBOLS
                    .iter()
                    .find(|s| rest.starts_with(**s))
                    .map_or(c.len_utf8(), |s| s.len());
                self.push(Kind::Symbol, len);
            }
        }
    }

    /// A string whose quote stands `prefix` bytes on; `s!"… {e} …"` when it
    /// has a prefix.
    fn string(&mut self, prefix: usize) {
        let bytes = self.src.as_bytes();
        let mut i = self.at + prefix + 1;
        let mut holes: Vec<(usize, usize)> = Vec::new();
        while i < bytes.len() {
            match bytes[i] {
                b'\\' => i += 1,
                b'"' => break,
                b'{' if prefix > 0 => {
                    let open = i;
                    let mut depth = 0usize;
                    while i < bytes.len() {
                        match bytes[i] {
                            b'{' => depth += 1,
                            b'}' => {
                                depth -= 1;
                                if depth == 0 {
                                    break;
                                }
                            }
                            b'"' => {
                                // A string inside the expression.
                                i += 1;
                                while i < bytes.len() && bytes[i] != b'"' {
                                    i += 1 + usize::from(bytes[i] == b'\\');
                                }
                            }
                            _ => {}
                        }
                        i += 1;
                    }
                    holes.push((open, i.min(bytes.len())));
                }
                _ => {}
            }
            i += 1;
        }
        let end = (i + 1).min(bytes.len());
        if holes.is_empty() {
            let end = (end..=bytes.len())
                .find(|e| self.src.is_char_boundary(*e))
                .unwrap_or(bytes.len());
            self.push(Kind::Str, end - self.at);
            return;
        }
        self.push(Kind::Str, holes[0].0 - self.at);
        for (open, close) in holes {
            self.skip(open - self.at);
            self.push(Kind::Symbol, 1);
            self.run(close);
            self.skip(close.saturating_sub(self.at));
            if self.at < bytes.len() {
                self.push(Kind::Symbol, 1);
            }
        }
        self.skip(end.saturating_sub(self.at));
        self.last_line = self.line;
    }
}

/// The length of a `/- … -/` comment, which nests.
fn comment_len(s: &str) -> usize {
    let b = s.as_bytes();
    let (mut i, mut depth) = (0, 0usize);
    while i + 1 < b.len() {
        match (b[i], b[i + 1]) {
            (b'/', b'-') => {
                depth += 1;
                i += 2;
            }
            (b'-', b'/') => {
                depth -= 1;
                i += 2;
                if depth == 0 {
                    return i;
                }
            }
            _ => i += 1,
        }
    }
    s.len()
}

fn raw_string(s: &str) -> Option<usize> {
    let rest = s.strip_prefix('r')?;
    let hashes = rest.bytes().take_while(|b| *b == b'#').count();
    rest[hashes..].starts_with('"').then_some(hashes)
}

/// The length of a character literal.
fn char_len(s: &str) -> Option<usize> {
    let mut it = s.char_indices().skip(1);
    let (_, c) = it.next()?;
    if c == '\\' {
        let (i, _) = it.find(|(i, c)| *c == '\'' && *i > 2)?;
        return (i < 12).then_some(i + 1);
    }
    let (i, q) = it.next()?;
    (q == '\'').then_some(i + 1)
}

fn word_len(s: &str) -> usize {
    if s.starts_with('«') {
        return s.find('»').map_or(s.len(), |i| i + '»'.len_utf8());
    }
    let len = s.find(|c| !in_word(c)).unwrap_or(s.len());
    // `a!=b` is `a != b`.
    if s[..len].ends_with('!') && s[len..].starts_with('=') {
        len - 1
    } else {
        len
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn words(src: &str) -> Vec<&str> {
        tokens(src).iter().map(|t| t.text).collect()
    }

    #[test]
    fn names_comments_and_characters() {
        assert_eq!(
            words("def α₁' := «a b».get! 'x' /- a /- b -/ c -/ -- d\n  λ x => x"),
            [
                "def", "α₁'", ":=", "«a b»", ".", "get!", "'x'", "λ", "x", "=>", "x"
            ]
        );
        assert_eq!(
            words("'\\n' '\\'' r#\"a\"b\"# a!=b"),
            ["'\\n'", "'\\''", "r#\"a\"b\"#", "a", "!=", "b"]
        );
        assert_eq!(
            words("Aᵀ ``A.b `(x) p.1.y"),
            [
                "A", "ᵀ", "``A.b", "`", "(", "x", ")", "p", ".", "1", ".", "y"
            ]
        );
    }

    #[test]
    fn an_interpolated_string_holds_expressions() {
        assert_eq!(
            words("s!\"a {f x} \\{ {g \"}\"}\" h \"{k}\""),
            [
                "s!\"a ", "{", "f", "x", "}", "{", "g", "\"}\"", "}", "h", "\"{k}\""
            ]
        );
    }

    #[test]
    fn an_unfinished_file_ends() {
        for s in [
            "\"abc", "/- x", "s!\"{a", "«a", "'", "s!\"{\"", "`", "\"\\", "\"a\\é",
        ] {
            tokens(s);
        }
    }
}
