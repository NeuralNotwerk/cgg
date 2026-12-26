//! Perl source as the grammar can read it.
//!
//! tree-sitter-perl gives up on a number of everyday forms (`sub f($)`,
//! `try { } catch ($e) { }`, `{s}` and `y =>` hash keys, a `/[#!]/`
//! match, `split /=/`, a heredoc whose statement goes on after its body)
//! and what follows them, often every sub to the end of the file, is
//! lost. [`parse_rewrite`] walks the tokens once and replaces those forms,
//! byte for byte, with ones the grammar reads. The tree's offsets stay the
//! file's own and every name and text is read from the file itself, so a
//! replaced byte is never seen in a graph.

/// Operators spelled like names, which a hash key or `=>` word may be.
const QUOTE_LIKE: &[&[u8]] = &[b"s", b"y", b"m", b"q", b"tr", b"qq", b"qw", b"qr", b"qx"];

/// Other words the grammar reads as an operator where a hash key stands.
const KEY_WORDS: &[&[u8]] = &[
    b"and", b"not", b"my", b"our", b"local", b"goto", b"bless", b"x",
];

/// Operator words the grammar refuses as a sub's name (`sub or { … }`).
const SUB_WORDS: &[&[u8]] = &[
    b"and", b"cmp", b"eq", b"for", b"foreach", b"ge", b"gt", b"if", b"isa", b"le", b"lt",
    b"ne", b"or", b"unless", b"until", b"when", b"while", b"x", b"xor",
];

/// Words an operand follows: a `/` after them starts a match, a `<` a
/// read.
const BEFORE_OPERAND: &[&[u8]] = &[
    b"and", b"or", b"not", b"xor", b"x", b"lt", b"gt", b"le", b"ge", b"eq", b"ne",
    b"cmp", b"if", b"unless", b"while", b"until", b"elsif", b"return", b"print", b"say",
    b"split", b"grep", b"map", b"join", b"push", b"unshift", b"die", b"warn", b"when",
    b"for", b"foreach", b"chomp",
];

/// What stands before the byte being read.
#[derive(Clone, Copy, PartialEq)]
enum Prev {
    /// An operator, an opening bracket or a statement's start: an operand
    /// comes next.
    Operator,
    Operand,
    /// A `}`: an operand (`$h{x} / 2`), or a block's end when the next
    /// token is on another line.
    Brace,
}

struct Rewriter<'a> {
    src: &'a [u8],
    out: Vec<u8>,
    at: usize,
    prev: Prev,
    /// After `=~`, `!~` or `split`: a match may run over several lines.
    binds_match: bool,
    /// The heredocs opened on this line: the terminator, and whether it may
    /// be indented (`<<~`).
    heredocs: Vec<(Vec<u8>, bool)>,
    /// The file uses `try`/`catch ($e)` (the feature, not a module's
    /// `catch { … };`).
    try_feature: bool,
}

fn is_word(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b == b'_' || b >= 0x80
}

fn closer(open: u8) -> u8 {
    match open {
        b'(' => b')',
        b'[' => b']',
        b'{' => b'}',
        b'<' => b'>',
        c => c,
    }
}

/// The source to parse in place of `src`, or `None` when nothing needs
/// replacing, or when a string or heredoc does not end (the reading went
/// astray, so the file is parsed as it is).
pub(super) fn parse_rewrite(src: &[u8]) -> Option<Vec<u8>> {
    let mut r = Rewriter {
        src,
        out: src.to_vec(),
        at: 0,
        prev: Prev::Operator,
        binds_match: false,
        heredocs: Vec::new(),
        try_feature: has_try_feature(src),
    };
    r.run()?;
    (r.out != src).then_some(r.out)
}

fn find(src: &[u8], needle: &[u8]) -> Option<usize> {
    src.windows(needle.len()).position(|w| w == needle)
}

fn has_try_feature(src: &[u8]) -> bool {
    let mut at = 0;
    while let Some(i) = find(&src[at..], b"catch") {
        at += i + 5;
        let rest = src[at..].trim_ascii_start();
        if rest.starts_with(b"(") && rest[1..].trim_ascii_start().starts_with(b"$") {
            return true;
        }
    }
    false
}

/// The text of the heredoc a `<<X` at `start..` opens: what lies between
/// its line and its terminator, as a byte range, and whether it
/// interpolates.
pub(crate) fn heredoc_text(src: &[u8], start: usize) -> Option<(usize, usize, bool)> {
    let (word, indented, _, quote) = heredoc_start(src, start)?;
    let from = line_end(src, start) + 1;
    let (end, _) = heredoc_end(src, from, &word, indented)?;
    Some((from, end, quote != b'\''))
}

/// `<<"X"`, `<<~'X'`, `<<X` at `at`: the terminator, whether it may be
/// indented, the end of the operator, and its quote (0 for none).
fn heredoc_start(src: &[u8], at: usize) -> Option<(Vec<u8>, bool, usize, u8)> {
    let mut i = at + 2;
    let indented = src.get(i) == Some(&b'~');
    i += usize::from(indented);
    let word = i;
    while src.get(i) == Some(&b' ') {
        i += 1;
    }
    match *src.get(i)? {
        q @ (b'"' | b'\'') => {
            let from = i + 1;
            let len = src[from..].iter().position(|b| *b == q || *b == b'\n')?;
            (src[from + len] == q)
                .then(|| (src[from..from + len].to_vec(), indented, from + len + 1, q))
        }
        b if i == word && (b.is_ascii_alphabetic() || b == b'_') => {
            let end = word_end(src, i);
            Some((src[i..end].to_vec(), indented, end, 0))
        }
        _ => None,
    }
}

/// Where the body starting at `from` ends: the start and the end of its
/// terminator's line.
fn heredoc_end(
    src: &[u8],
    from: usize,
    word: &[u8],
    indented: bool,
) -> Option<(usize, usize)> {
    let mut at = from;
    while at < src.len() {
        let end = line_end(src, at);
        let line = src[at..end].strip_suffix(b"\r").unwrap_or(&src[at..end]);
        let line = if indented {
            line.trim_ascii_start()
        } else {
            line
        };
        if line == word {
            return Some((at, end));
        }
        at = end + 1;
    }
    None
}

fn line_end(src: &[u8], at: usize) -> usize {
    src[at..]
        .iter()
        .position(|b| *b == b'\n')
        .map_or(src.len(), |i| at + i)
}

/// The end of the name at `at`, without its `::` parts.
fn word_end(src: &[u8], at: usize) -> usize {
    src[at..]
        .iter()
        .position(|b| !is_word(*b))
        .map_or(src.len(), |n| at + n)
}

/// The end of the name at `at`, `::` parts included.
fn name_end(src: &[u8], at: usize) -> usize {
    let mut i = word_end(src, at);
    while src[i..].starts_with(b"::") && src.get(i + 2).is_some_and(|b| is_word(*b)) {
        i = word_end(src, i + 2);
    }
    i
}

/// The first byte at or after `at` that is no white space.
fn skip_space(src: &[u8], at: usize) -> usize {
    src[at..]
        .iter()
        .position(|b| !b.is_ascii_whitespace())
        .map_or(src.len(), |n| at + n)
}

/// The end of the bracketed text opening at `at`, quoted text skipped:
/// the offset of the closing bracket.
fn matching(src: &[u8], at: usize) -> Option<usize> {
    let (open, close) = (src[at], closer(src[at]));
    let mut depth = 0u32;
    let mut i = at;
    while i < src.len() {
        match src[i] {
            b'\\' => i += 1,
            // A quote inside a prototype or after a `$` is a variable.
            q @ (b'"' | b'\'') if i > at && src[i - 1] != b'$' => {
                i = quoted_end(src, i + 1, q)?;
            }
            b if b == open => depth += 1,
            b if b == close => {
                depth -= 1;
                if depth == 0 {
                    return Some(i);
                }
            }
            _ => {}
        }
        i += 1;
    }
    None
}

/// The offset of the unescaped `close` at or after `at`.
fn quoted_end(src: &[u8], at: usize, close: u8) -> Option<usize> {
    let mut i = at;
    while i < src.len() {
        match src[i] {
            // First: `m\…\` is a match too.
            b if b == close => return Some(i),
            b'\\' => i += 1,
            _ => {}
        }
        i += 1;
    }
    None
}

impl Rewriter<'_> {
    fn byte(&self, at: usize) -> u8 {
        self.src.get(at).copied().unwrap_or(0)
    }

    fn put(&mut self, at: usize, with: &[u8]) {
        self.out[at..at + with.len()].copy_from_slice(with);
    }

    /// Replaces `from..to` by `with`, line breaks kept.
    fn fill(&mut self, from: usize, to: usize, with: u8) {
        for b in &mut self.out[from..to] {
            if *b != b'\n' {
                *b = with;
            }
        }
    }

    fn operand(&mut self, to: usize) {
        self.at = to;
        self.prev = Prev::Operand;
    }

    fn operator(&mut self, to: usize) {
        self.at = to;
        self.prev = Prev::Operator;
    }

    fn line_start(&self) -> bool {
        self.at == 0 || self.src[self.at - 1] == b'\n'
    }

    fn run(&mut self) -> Option<()> {
        while self.at < self.src.len() {
            let at = self.at;
            let b = self.src[at];
            let binds_match = std::mem::take(&mut self.binds_match);
            match b {
                b'\n' => {
                    self.at += 1;
                    if self.prev == Prev::Brace {
                        self.prev = Prev::Operator;
                    }
                    self.binds_match = binds_match;
                    for (word, indented) in std::mem::take(&mut self.heredocs) {
                        let (_, end) = heredoc_end(self.src, self.at, &word, indented)?;
                        self.fill(self.at, end, b' ');
                        self.at = (end + 1).min(self.src.len());
                    }
                }
                _ if b.is_ascii_whitespace() => {
                    self.at += 1;
                    self.binds_match = binds_match;
                }
                b'#' => self.at = line_end(self.src, at),
                b'=' if self.line_start() && self.byte(at + 1).is_ascii_alphabetic() => {
                    self.pod();
                }
                b'\'' => {
                    let end = quoted_end(self.src, at + 1, b'\'')?;
                    // `'\\'` does not end for the grammar.
                    let mut i = at + 1;
                    while i < end {
                        if self.src[i] == b'\\' {
                            self.fill(i, i + 2, b'x');
                            i += 1;
                        }
                        i += 1;
                    }
                    self.operand(end + 1);
                }
                b'"' => {
                    let end = quoted_end(self.src, at + 1, b'"')?;
                    self.interpolated(at + 1, end);
                    self.operand(end + 1);
                }
                b'`' => {
                    let end = quoted_end(self.src, at + 1, b'`')?;
                    self.operand(end + 1);
                }
                b'$' | b'@' => self.variable(),
                b'%' | b'&' | b'*' if self.prev != Prev::Operand => self.sigil(),
                b'-' => self.minus(),
                b'<' => self.less()?,
                b'/' => self.slash(binds_match),
                b'=' | b'!' if self.byte(at + 1) == b'~' => {
                    self.operator(at + 2);
                    self.binds_match = true;
                }
                b'+' if self.byte(at + 1) == b'+' => self.at += 2,
                // `::f(1)`: the main package's `f`.
                b':' if self.prev != Prev::Operand
                    && self.byte(at + 1) == b':'
                    && is_word(self.byte(at + 2)) =>
                {
                    self.fill(at, at + 2, b' ');
                    self.at += 2;
                }
                b')' | b']' => self.operand(at + 1),
                b'}' => {
                    self.at += 1;
                    self.prev = Prev::Brace;
                }
                b'0'..=b'9' => {
                    let mut i = at;
                    while is_word(self.byte(i))
                        || self.byte(i) == b'.' && self.byte(i + 1) != b'.'
                    {
                        i += 1;
                    }
                    self.operand(i.max(at + 1));
                }
                _ if is_word(b) => {
                    if !self.word()? {
                        break;
                    }
                }
                _ => self.operator(at + 1),
            }
        }
        Some(())
    }

    /// `=head1 …` to the end of its `=cut` line.
    fn pod(&mut self) {
        let from = self.at;
        let mut at = from;
        while at < self.src.len() {
            let end = line_end(self.src, at);
            let line = &self.src[at..end];
            at = (end + 1).min(self.src.len());
            if line.starts_with(b"=cut") {
                break;
            }
        }
        self.fill(from, at, b' ');
        self.at = at;
    }

    /// `"$#{ $x }"`, where the grammar takes the `#` for a comment, and
    /// `"$$.log"`, the process id.
    fn interpolated(&mut self, from: usize, to: usize) {
        for i in from..to.saturating_sub(1) {
            if self.src[i] != b'$' {
                continue;
            }
            let after = if i + 2 < to { self.src[i + 2] } else { 0 };
            let length = self.src[i + 1] == b'#' && matches!(after, b'{' | b'$');
            let pid = self.src[i + 1] == b'$'
                && !is_word(after)
                && !matches!(after, b'{' | b'$' | b':');
            if length || pid {
                self.fill(i, i + 2, b'x');
            }
        }
    }

    /// `A::B` as one plain name.
    fn join_name(&mut self, from: usize, to: usize) {
        for i in from..to {
            if self.src[i] == b':' {
                self.put(i, b"_");
            }
        }
    }

    /// A `$` or `@` at `self.at`.
    fn variable(&mut self) {
        let at = self.at;
        let next = self.byte(at + 1);
        match next {
            b'#' if self.src[at] == b'$' => match self.byte(at + 2) {
                b'$' => {
                    self.put(at + 1, b"$");
                    self.operator(at + 2);
                }
                b'{' => self.operator(at + 2),
                b'+' | b'-' => {
                    self.fill(at + 1, at + 3, b'x');
                    self.operand(at + 3);
                }
                _ => {
                    let end = name_end(self.src, at + 2);
                    self.operand(end);
                }
            },
            b'{' => {
                if self.byte(at + 2) == b'^' {
                    self.put(at + 2, b"X");
                    self.operand(word_end(self.src, at + 3));
                } else {
                    self.operator(at + 1);
                }
            }
            b'$' => {
                let after = self.byte(at + 2);
                if is_word(after) || matches!(after, b'$' | b'{' | b':') {
                    self.operator(at + 1);
                } else {
                    // `$$`, the process id.
                    self.put(at + 1, b"X");
                    self.operand(at + 2);
                }
            }
            b'^' if self.src[at] == b'$' => self.operand(at + 3),
            // `$::name`
            b':' if self.byte(at + 2) == b':' => {
                self.fill(at + 1, at + 3, b'X');
                self.operand(name_end(self.src, at + 3));
            }
            _ if is_word(next) => {
                // `$_name`: the grammar stops at `$_`.
                if next == b'_' && is_word(self.byte(at + 2)) {
                    self.put(at + 1, b"X");
                }
                let end = name_end(self.src, at + 1);
                // `$$Pkg::name`
                if at > 0 && matches!(self.src[at - 1], b'$' | b'@' | b'%') {
                    self.join_name(at + 1, end);
                }
                // `delete @h{'a', 'b'}`
                if self.src[at] == b'@' && self.byte(end) == b'{' {
                    let key = self.byte(skip_space(self.src, end + 1));
                    if matches!(key, b'\'' | b'"')
                        && self.src[..at].trim_ascii_end().ends_with(b"delete")
                    {
                        self.put(at, b"$");
                    }
                }
                self.operand(end);
            }
            _ if next.is_ascii_punctuation() => self.operand(at + 2),
            _ => self.operator(at + 1),
        }
    }

    /// A `%`, `&` or `*` where an operand stands.
    fn sigil(&mut self) {
        let at = self.at;
        let next = self.byte(at + 1);
        match (self.src[at], next) {
            // `*{"Pkg::name"} = sub { … }`, `*$name = …`
            (b'*', b'{' | b'$') => {
                self.put(at, b"$");
                self.operator(at + 1);
            }
            // `&{'Pkg::f'}(1)`
            (b'&', b'{')
                if matches!(self.byte(skip_space(self.src, at + 2)), b'\'' | b'"') =>
            {
                let close = matching(self.src, at + 1).unwrap_or(at);
                self.fill(at, close + 1, b' ');
                self.at = close + 1;
            }
            (_, b'{' | b'$') => self.operator(at + 1),
            (_, b':') => self.operand(name_end(self.src, (at + 3).min(self.src.len()))),
            _ if is_word(next) => {
                if self.src[at] == b'%' && next == b'_' && is_word(self.byte(at + 2)) {
                    self.put(at + 1, b"X");
                }
                self.operand(name_end(self.src, at + 1));
            }
            (b'%', b'+' | b'-' | b'^') => self.operand(at + 2),
            _ => self.operator(at + 1),
        }
    }

    fn minus(&mut self) {
        let at = self.at;
        match self.byte(at + 1) {
            b'>' => {
                let after = at + 2;
                match (self.byte(after), self.byte(after + 1)) {
                    // `$x->@*`, `$x->%*`: the whole of it.
                    (b'@' | b'%' | b'$' | b'&', b'*') => {
                        self.fill(at, after + 2, b' ');
                        self.operand(after + 2);
                    }
                    (b'$', b'#') if self.byte(after + 2) == b'*' => {
                        self.fill(at, after + 3, b' ');
                        self.operand(after + 3);
                    }
                    // `$x->{cb}(1)`: a call of the element, which the
                    // grammar takes only with an arrow; read as one of `$x`.
                    (b'{', _)
                        if matching(self.src, after).is_some_and(|c| {
                            self.byte(skip_space(self.src, c + 1)) == b'('
                                && self.src[after..c]
                                    .iter()
                                    .all(|b| is_word(*b) || *b == b'{')
                        }) =>
                    {
                        let close = matching(self.src, after).unwrap_or(after);
                        self.fill(after, close + 1, b' ');
                        self.operand(close + 1);
                    }
                    // `$x->@{qw(a b)}`: a slice, read as a subscript.
                    (b'@' | b'%', b'{' | b'[') => {
                        self.put(at, b" ->");
                        self.operator(after + 1);
                    }
                    _ => {
                        let name = skip_space(self.src, after);
                        if is_word(self.byte(name)) {
                            let end = name_end(self.src, name);
                            // `$self->next::method(…)`, `$x->Pkg::m(…)`
                            if !self.src[name..].starts_with(b"SUPER::") {
                                self.join_name(name, end);
                            }
                            self.operand(end);
                        } else {
                            self.operator(after);
                        }
                    }
                }
            }
            b'-' => self.at += 2,
            // `-s $file`, where `s` is no substitution (`is -s $file, 3`).
            b if (self.prev != Prev::Operand
                || self.byte(at + 2) == b' '
                    && self.src[..at].last().is_some_and(u8::is_ascii_whitespace))
                && b.is_ascii_alphabetic()
                && !is_word(self.byte(at + 2))
                && !self.src[skip_space(self.src, at + 2)..].starts_with(b"=>") =>
            {
                self.operator(at + 2);
            }
            _ => self.operator(at + 1),
        }
    }

    /// `<`: a heredoc, a read (`<$fh>`, `<$dir/*.c>`) or an operator.
    fn less(&mut self) -> Option<()> {
        let at = self.at;
        if self.byte(at + 1) == b'<'
            && let Some((word, indented, end, _)) = heredoc_start(self.src, at)
        {
            let body = line_end(self.src, at) + 1;
            if body <= self.src.len()
                && heredoc_end(self.src, body, &word, indented).is_some()
            {
                // Read as a string: a statement that goes on after the
                // body is more than the grammar takes.
                self.fill(at, end, b'x');
                self.put(at, b"'");
                self.put(end - 1, b"'");
                self.heredocs.push((word, indented));
                self.operand(end);
                return Some(());
            }
        }
        if self.prev != Prev::Operand {
            let line = &self.src[at + 1..line_end(self.src, at)];
            if let Some(n) = line.iter().position(|b| *b == b'>')
                && n > 0
                && !line[..n].contains(&b' ')
                && line[0] != b'='
            {
                let name = line[0] == b'$' && line[1..n].iter().all(|b| is_word(*b))
                    || line[..n].iter().all(|b| is_word(*b));
                if !name {
                    self.fill(at + 1, at + 1 + n, b'X');
                }
                self.operand(at + n + 2);
                return Some(());
            }
        }
        self.operator(at + 1);
        Some(())
    }

    /// `/`: a match where an operand stands, else a division.
    fn slash(&mut self, binds_match: bool) {
        let at = self.at;
        // `$h->{x}` and, on the next line, `// 80`.
        let continues = self.byte(at + 1) == b'/' || self.byte(at + 1) == b' ';
        if self.prev != Prev::Operator
            || continues && self.src[..at].trim_ascii_end().ends_with(b"}")
        {
            // Any other operator of the same rank: the grammar takes either
            // of these for the start of a match in some places.
            let double = self.byte(at + 1) == b'/';
            self.put(at, if double { b"||" } else { b"*" });
            self.operator(at + 1 + usize::from(double));
            return;
        }
        let Some(end) = quoted_end(self.src, at + 1, b'/')
            .filter(|e| binds_match || !self.src[at..*e].contains(&b'\n'))
        else {
            self.operator(at + 1);
            return;
        };
        if end == at + 1 {
            self.put(at, b"''");
        } else {
            self.fill(at + 1, end, b'x');
        }
        let flags = word_end(self.src, end + 1);
        self.fill(end + 1, flags, b' ');
        // `/x/and f()`: the word is no flag.
        if !self.src[end + 1..flags]
            .iter()
            .all(|b| b"msixpodualngc".contains(b))
        {
            let word = self.src[end + 1..flags].to_vec();
            self.put(end + 1, &word);
            self.operand(end + 1);
            return;
        }
        self.operand(flags);
    }

    /// The word at `self.at`. `false` at `__END__`.
    fn word(&mut self) -> Option<bool> {
        let src = self.src;
        let at = self.at;
        let end = word_end(src, at);
        let w = &src[at..end];
        let next = skip_space(src, end);
        let before = src[..at].trim_ascii_end();
        // `{s}`, `{-and}`, `y => 1`
        let before = before.strip_suffix(b"-").unwrap_or(before);
        if src[next..].starts_with(b"=>")
            || self.byte(next) == b'}' && before.ends_with(b"{")
        {
            if QUOTE_LIKE.contains(&w) || KEY_WORDS.contains(&w) {
                self.put(at, &[w[0].to_ascii_uppercase()]);
            }
            self.operand(end);
            return Some(true);
        }
        if w == b"sub" {
            self.sub(end);
            return Some(true);
        }
        if QUOTE_LIKE.contains(&w) && self.quote_like(w, end)? {
            return Some(true);
        }
        let statement = self.prev != Prev::Operand;
        match w {
            b"__END__" | b"__DATA__" if self.line_start() => return Some(false),
            b"__PACKAGE__" => {
                if src[next..].starts_with(b"->") {
                    self.put(at, b"$X");
                }
                self.operand(end);
            }
            b"try" | b"finally" if self.try_feature && self.byte(next) == b'{' => {
                self.fill(at, end, b' ');
                self.operator(end);
            }
            b"catch" if self.try_feature && self.byte(next) == b'(' => {
                self.put(at, b"if   ");
                self.operator(end);
            }
            // `$h{lc $x}{$y} = 1`: the key as the variable alone.
            b"lc" | b"uc" | b"lcfirst" | b"ucfirst"
                if before.ends_with(b"{") && self.byte(next) == b'$' =>
            {
                self.fill(at, end, b' ');
                self.operator(end);
            }
            b"for" | b"foreach" if self.byte(next) == b'(' => {
                self.for_header(next);
                self.operator(end);
            }
            b"use" | b"no" if statement && end < next => self.use_statement(next),
            b"format" if self.line_start() => {
                let line = &src[at..line_end(src, at)];
                if line.trim_ascii_end().ends_with(b"=")
                    && let Some(stop) = find(&src[at..], b"\n.\n")
                {
                    self.fill(at, at + stop + 2, b' ');
                    self.at = at + stop + 2;
                } else {
                    self.operand(end);
                }
            }
            // `'-' x50`: repetition, glued to its count.
            _ if w[0] == b'x'
                && w.len() > 1
                && self.prev == Prev::Operand
                && w[1..].iter().all(u8::is_ascii_digit) =>
            {
                self.put(at, b".");
                self.operand(end);
            }
            _ if BEFORE_OPERAND.contains(&w) => {
                // `grep({ … } @x)`
                if matches!(w, b"grep" | b"map")
                    && self.byte(next) == b'('
                    && self.byte(skip_space(src, next + 1)) == b'{'
                    && let Some(close) = matching(src, next)
                {
                    self.put(next, b" ");
                    self.put(close, b" ");
                }
                self.operator(end);
                self.binds_match = w == b"split";
            }
            _ => {
                let end = name_end(src, at);
                // `config->{x}`, `shift->{x}`: a call's result, which the
                // grammar reads only from a variable.
                if src[end..].starts_with(b"->")
                    && matches!(self.byte(skip_space(src, end + 2)), b'{' | b'[' | b'@')
                    && end - at > 1
                {
                    self.put(at, b"$");
                    if src[at + 1] == b'_' {
                        self.put(at + 1, b"X");
                    }
                }
                self.operand(end);
            }
        }
        Some(true)
    }

    /// `sub`, its name, attributes and parenthesized prototype or
    /// signature.
    fn sub(&mut self, after: usize) {
        let src = self.src;
        let mut at = skip_space(src, after);
        let named = is_word(self.byte(at));
        let mut attributes = false;
        if named {
            let end = name_end(src, at);
            let name = &src[at..end];
            if SUB_WORDS.contains(&name) {
                self.put(at, &[name[0].to_ascii_uppercase()]);
            }
            // `sub Pkg::name`: one name.
            self.join_name(at, end);
            at = skip_space(src, end);
        }
        loop {
            match self.byte(at) {
                // `:lvalue`, `: Chained('/') PathPart('a') Args(0)`
                b if b == b':' || attributes && is_word(b) => {
                    attributes = true;
                    let start = at;
                    at = skip_space(src, at + usize::from(b == b':'));
                    let end = word_end(src, at);
                    if end == at {
                        break;
                    }
                    at = end;
                    if self.byte(at) == b'(' {
                        let Some(close) = matching(src, at) else {
                            break;
                        };
                        at = close + 1;
                    }
                    self.fill(start, at, b' ');
                    at = skip_space(src, at);
                }
                b'(' => {
                    let Some(close) = matching(src, at) else {
                        break;
                    };
                    self.parameters(at, close, named);
                    at = skip_space(src, close + 1);
                }
                _ => break,
            }
        }
        self.operator(at);
    }

    /// The `( … )` of a sub. A prototype (`($$;@)`) and an anonymous sub's
    /// signature are dropped; of a named sub's signature with a nameless
    /// parameter (`($self, @)`) the first parameter is kept, the invocant.
    fn parameters(&mut self, open: usize, close: usize, named: bool) {
        let src = self.src;
        let text = &src[open + 1..close];
        let sigil = |b: &u8| matches!(b, b'$' | b'@' | b'%');
        let name_at = |i: usize| {
            text.get(i + 1).is_some_and(|b| {
                is_word(*b)
                    && (*b != b'_' || text.get(i + 2).is_some_and(|b| is_word(*b)))
            })
        };
        let signature = (0..text.len()).any(|i| sigil(&text[i]) && name_at(i));
        if !named || !signature {
            if !text.trim_ascii().is_empty() || !named {
                self.fill(open, close + 1, b' ');
            }
            return;
        }
        let nameless = text.split(|b| *b == b',').any(|p| {
            let p = p.trim_ascii();
            p.first().is_some_and(sigil) && !p.get(1).is_some_and(|b| is_word(*b))
        });
        if nameless {
            let first = text.iter().position(|b| *b == b',').unwrap_or(text.len());
            if text[..first].trim_ascii().len() > 1 {
                self.fill(open + 1 + first, close, b' ');
            } else {
                self.fill(open, close + 1, b' ');
            }
        }
        for i in 0..text.len() {
            if sigil(&text[i])
                && text.get(i + 1) == Some(&b'_')
                && name_at(i)
                && self.out[open + 1 + i] == text[i]
            {
                self.put(open + 2 + i, b"X");
            }
        }
    }

    /// `for (;; $i++)`: a `1` for each part left out.
    fn for_header(&mut self, open: usize) {
        let src = self.src;
        let Some(close) = matching(src, open) else {
            return;
        };
        let mut depth = 0i32;
        let mut parts = vec![open + 1];
        for (i, b) in src.iter().enumerate().take(close).skip(open + 1) {
            match b {
                b'(' | b'[' | b'{' => depth += 1,
                b')' | b']' | b'}' => depth -= 1,
                b';' if depth == 0 => parts.push(i + 1),
                _ => {}
            }
        }
        if parts.len() != 3 {
            return;
        }
        let ends = [parts[1] - 1, parts[2] - 1, close];
        let empty = |i: usize| src[parts[i]..ends[i]].trim_ascii().is_empty();
        if (0..3).all(empty) {
            return;
        }
        for i in 0..3 {
            if empty(i) && self.byte(parts[i]) == b' ' {
                self.put(parts[i], b"1");
            } else if i == 0 && empty(0) && self.byte(parts[1]) == b' ' {
                // `(; $x; …)`: the `;` moves one on.
                self.put(parts[0], b"1;");
            }
        }
    }

    /// `use M LIST;`: the grammar reads no list but `qw(…)`, a
    /// parenthesized one or one string. The rest of the list is dropped
    /// here; [`super::perl`] reads it from the file.
    fn use_statement(&mut self, module: usize) {
        let src = self.src;
        let end = name_end(src, module);
        self.operator(end);
        let name = &src[module..end];
        if name == b"overload" {
            // `use overload '""' => \&s, …;`: read as a call, whose
            // arguments the grammar knows.
            let start = src[..module].trim_ascii_end().len();
            if src[..start].ends_with(b"use") {
                self.fill(start - 3, start, b' ');
            }
            return;
        }
        if name == b"constant" {
            return;
        }
        let Some(stop) = src[end..].iter().position(|b| *b == b';').map(|n| end + n)
        else {
            return;
        };
        let tail = &src[end..stop];
        let list = tail.trim_ascii();
        let list = list
            .iter()
            .position(|b| !b.is_ascii_digit() && !b"._".contains(b))
            .map_or(&b""[..], |n| list[n..].trim_ascii());
        if list.is_empty()
            || list.starts_with(b"qw")
            || name != b"lib" && list.iter().any(|b| b"({$\\@#".contains(b))
        {
            return;
        }
        let from = end + (list.as_ptr() as usize - tail.as_ptr() as usize);
        let mut keep = from;
        if let q @ (b'"' | b'\'') = src[from] {
            let Some(close) = quoted_end(src, from + 1, q).filter(|c| *c < stop) else {
                return;
            };
            let rest = src[close + 1..stop].trim_ascii();
            if rest.is_empty() {
                return;
            }
            // A word paired with a value is an option, not a list item.
            if !rest.starts_with(b"=>") {
                keep = close + 1;
            }
        }
        self.fill(keep, stop, b' ');
        // `use parent;` is no statement of the grammar's; `use Parent;` is.
        if keep == from && name == b"parent" {
            self.put(module, b"P");
        }
        self.operator(stop);
    }

    /// `s{…}{…}`, `tr/a/b/`, `m,…,`, `qw(…)`, …: `true` when `w` is that
    /// operator here.
    fn quote_like(&mut self, w: &[u8], end: usize) -> Option<bool> {
        let src = self.src;
        let open = skip_space(src, end);
        let d = self.byte(open);
        if !d.is_ascii_punctuation()
            || matches!(d, b'=' | b';' | b')')
            || d == b',' && (open > end || matches!(w, b"q" | b"y"))
            || d == b'#' && open > end
            || d == b'_'
        {
            return Some(false);
        }
        let mut at = self.delimited(open)?;
        if matches!(w, b"s" | b"tr" | b"y") {
            if closer(d) == d {
                at = quoted_end(src, at, d)? + 1;
            } else {
                let second = skip_space(src, at);
                at = self.delimited(second)?;
            }
        }
        if w == b"qq" {
            self.interpolated(open + 1, at - 1);
        }
        // `tr/\\/\//`: an escaped backslash does not end for the grammar.
        if matches!(w, b"tr" | b"y") {
            let mut i = open + 1;
            while i < at {
                if src[i] == b'\\' {
                    if src[i + 1] == b'\\' {
                        self.fill(i, i + 2, b'x');
                    }
                    i += 1;
                }
                i += 1;
            }
        }
        let flags = word_end(src, at);
        if matches!(w, b"m") && src[at..flags].contains(&b'c') {
            self.fill(at, flags, b' ');
        }
        self.operand(if matches!(w, b"m" | b"qr" | b"s" | b"tr" | b"y") {
            flags
        } else {
            at
        });
        Some(true)
    }

    /// The end of the text delimited by the byte at `open`, brackets of
    /// its kind nested.
    fn delimited(&self, open: usize) -> Option<usize> {
        let (o, c) = (self.byte(open), closer(self.byte(open)));
        if o == c {
            return quoted_end(self.src, open + 1, c).map(|e| e + 1);
        }
        let mut depth = 0u32;
        let mut i = open;
        while i < self.src.len() {
            match self.src[i] {
                b'\\' => i += 1,
                b if b == o => depth += 1,
                b if b == c => {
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
}

#[cfg(test)]
mod tests {
    use super::*;

    const SAMPLE: &str = "package Föö; use lib 'a', \"b\"; use overload '\"\"' => \\&s;
sub f($$;@) : lvalue { $h->{cb}(1); $x->@{qw(a)}; $_name; $$; ${^X}; $#{$x} }
my $c = sub ($x, $y = '(') { try { 1 } catch ($e) { s{a}{b}e } finally { 2 } };
print <<A . <<~'B', -s $f; $x =~ m\\^é/\\; tr/a/b/; $a // 2; split /=/, 1;
it's {
A
  é
  B
=pod

don't

=cut
for (; $i; ) { $h{s} = <$d/*.c>; __PACKAGE__->m; ::g(1); *{'x'} = 1; '-' x50 }
format X =
@<<<
.
sub Pkg::late { shift->{x}; map({ $_ } @a) } -and => qq{$$.}
__END__
it's
";

    /// The offsets and the lines of the tree must be the file's, wherever
    /// the text stops.
    #[test]
    fn the_rewrite_keeps_every_offset_and_line() {
        let src = SAMPLE.as_bytes();
        assert!(parse_rewrite(src).is_some());
        for cut in 0..src.len() {
            for part in [&src[..cut], &src[cut..]] {
                let Some(out) = parse_rewrite(part) else {
                    continue;
                };
                assert_eq!(out.len(), part.len());
                let lines = |s: &[u8]| {
                    (0..s.len()).filter(|i| s[*i] == b'\n').collect::<Vec<_>>()
                };
                assert_eq!(lines(&out), lines(part), "cut {cut}");
            }
        }
    }

    #[test]
    fn plain_source_is_left_alone() {
        for src in [
            "use strict;\nmy $x = $y / 2 / 3;\nsub f { return $x % 2 & 1; }\n",
            "my %h = (a => 1); print $h{a}, $h->{b}, \"a $x b\";\n",
        ] {
            let out = parse_rewrite(src.as_bytes());
            // A division may turn into another operator of its rank.
            let kept = out.is_none_or(|o| {
                o.iter()
                    .zip(src.as_bytes())
                    .all(|(a, b)| a == b || *b == b'/')
            });
            assert!(kept, "{src}");
        }
    }
}
