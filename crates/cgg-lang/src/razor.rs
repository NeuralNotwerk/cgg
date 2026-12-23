//! Razor views (`.cshtml`) as C#.
//!
//! A Razor view is C# inside markup. [`to_csharp`] rewrites one into a C#
//! class the C# plugin extracts as it does any other, keeping every line
//! on its original line number (markup is dropped, every newline kept):
//!
//! - the view is a class `Razor_<stem>` with a method `Execute()`
//!   holding its code ([`cgg_core::RAZOR_PAGE_METHOD`]);
//! - `@{ … }` blocks and `@if`/`@foreach`/`@for`/`@while`/`@using (…)`/
//!   `@switch`/`@lock`/`@try` statements are statements of that method,
//!   markup lines inside them dropped (a line opening with `<` or `@`, and
//!   every line until the tags it opened close; `@:` lines);
//! - `@expr` (`@Model.Name`, `@Html.ActionLink(…)`, `@await x`) and
//!   `@(expr)` are expression statements (`_ = expr;`);
//! - `@using X` is a `using X;` ahead of the class (on the first line);
//! - `@functions { … }` / `@code { … }` close the method around their
//!   members (continuations `Execute_N`), and `@model T` / `@inject T N`
//!   are fields (`T Model;`, `T N;`) on the first line;
//! - a partial view (`Html.Partial("X")`, `Html.RenderPartial`, the
//!   `…Async` forms, `<partial name="X" />`) calls that view
//!   (`new Razor_X().Execute()`);
//! - output written without encoding (`@Html.Raw(…)`) is listed on the
//!   page method as `[UnencodedOutput("…")]`: metadata, not a taint claim.

/// File extensions read as Razor views.
pub const EXTENSIONS: &[&str] = &["cshtml"];

/// Whether `path` names a Razor view.
pub fn is_razor(path: &std::path::Path) -> bool {
    path.extension()
        .and_then(|e| e.to_str())
        .is_some_and(|e| EXTENSIONS.contains(&e))
}

/// The class a view at `path` becomes.
pub fn class_name(path: &std::path::Path) -> String {
    let stem = path.file_stem().and_then(|s| s.to_str()).unwrap_or("view");
    format!("Razor_{}", sanitize(stem))
}

fn sanitize(s: &str) -> String {
    s.chars()
        .map(|c| if c.is_ascii_alphanumeric() { c } else { '_' })
        .collect()
}

/// Directives that take the rest of their line and make no code.
const LINE_DIRECTIVES: &[&str] = &[
    "using",
    "inherits",
    "page",
    "layout",
    "addTagHelper",
    "removeTagHelper",
    "tagHelperPrefix",
    "namespace",
    "implements",
    "attribute",
    "preservewhitespace",
    "rendermode",
    "typeparam",
    "helper",
];

/// Statements whose body follows a `{`.
const CONTROL: &[&str] = &[
    "if", "foreach", "for", "while", "using", "switch", "lock", "try",
];

/// HTML elements that never close.
const VOID_ELEMENTS: &[&str] = &[
    "area", "base", "br", "col", "embed", "hr", "img", "input", "link", "meta", "param",
    "source", "track", "wbr", "!doctype", "!DOCTYPE",
];

struct Rw<'a> {
    src: &'a [u8],
    out: String,
    line: usize,
    unencoded: Vec<usize>,
    fields: Vec<String>,
    usings: Vec<String>,
    methods: usize,
}

/// What the `@using` directives of a view open, as written after the
/// keyword.
pub fn usings(src: &[u8]) -> Vec<String> {
    rewrite(src).usings
}

fn rewrite(src: &[u8]) -> Rw<'_> {
    let src = src.strip_prefix(b"\xEF\xBB\xBF").unwrap_or(src);
    let mut rw = Rw {
        src,
        out: String::with_capacity(src.len() / 2 + 256),
        line: 1,
        unencoded: Vec::new(),
        fields: Vec::new(),
        usings: Vec::new(),
        methods: 1,
    };
    rw.markup(0, src.len());
    rw
}

/// The C# the view at `path` stands for (see the module docs).
pub fn to_csharp(path: &std::path::Path, src: &[u8]) -> Vec<u8> {
    let class = class_name(path);
    let mut rw = rewrite(src);
    let mut out = String::new();
    for u in &rw.usings {
        out.push_str(&format!("using {u}; "));
    }
    out.push_str(&format!("class {class} {{ "));
    for f in &rw.fields {
        out.push_str(f);
        out.push(' ');
    }
    if !rw.unencoded.is_empty() {
        rw.unencoded.sort_unstable();
        rw.unencoded.dedup();
        let lines: Vec<String> = rw.unencoded.iter().map(|l| l.to_string()).collect();
        out.push_str(&format!("[UnencodedOutput(\"{}\")] ", lines.join(",")));
    }
    out.push_str(&format!("void {}() {{ ", cgg_core::RAZOR_PAGE_METHOD));
    out.push_str(&rw.out);
    if out.ends_with('\n') {
        out.pop();
        out.push_str(" } }\n");
    } else {
        out.push_str(" } }");
    }
    out.into_bytes()
}

impl Rw<'_> {
    fn text(&self, a: usize, b: usize) -> &str {
        std::str::from_utf8(&self.src[a..b.min(self.src.len())]).unwrap_or("")
    }

    /// Keep the newlines of `a..b`, nothing else.
    fn skip(&mut self, a: usize, b: usize) {
        for &c in &self.src[a..b.min(self.src.len())] {
            if c == b'\n' {
                self.out.push('\n');
                self.line += 1;
            }
        }
    }

    /// Copy `a..b` verbatim as code.
    /// One line of a code block: C#, except an element starting where a
    /// statement may (`{<strong>@t</strong>}`, `<text>|</text>`), which is
    /// markup to its closing tag. `at_statement`: whether `a` is such a
    /// place.
    fn code_line(&mut self, a: usize, b: usize, mut at_statement: bool) {
        let src = self.src;
        let mut k = a;
        let mut from = a;
        while k < b {
            let c = src[k];
            match c {
                b'"' | b'\'' => {
                    // Skip a string or char literal on this line.
                    let verbatim = k > 0 && src[k - 1] == b'@';
                    let mut j = k + 1;
                    while j < b && src[j] != c {
                        if !verbatim && src[j] == b'\\' {
                            j += 1;
                        }
                        j += 1;
                    }
                    k = (j + 1).min(b);
                    at_statement = false;
                    continue;
                }
                b'<' if at_statement
                    && src.get(k + 1).is_some_and(|n| n.is_ascii_alphabetic()) =>
                {
                    let close = element_end(src, k, b);
                    self.code_text(from, k);
                    self.markup(k, close);
                    k = close;
                    from = close;
                    at_statement = true;
                    continue;
                }
                // `{@Html.Link(t)}`: an expression; `new { @class = x }` is
                // an escaped identifier.
                b'@' if at_statement && is_code_transition(src, k, b) => {
                    self.code_text(from, k);
                    let after = self.at(k, b).min(b);
                    k = after;
                    from = after;
                    at_statement = true;
                    continue;
                }
                b'{' | b'}' | b';' => at_statement = true,
                c if c.is_ascii_whitespace() => {}
                _ => at_statement = false,
            }
            k += 1;
        }
        self.code_text(from, b);
    }

    fn code_text(&mut self, a: usize, b: usize) {
        let s = self.text(a, b).to_string();
        self.line += s.matches('\n').count();
        self.out.push_str(&s);
    }

    /// Markup from `i` to `end`: only `@` constructs and `<partial>` tags
    /// make code.
    fn markup(&mut self, mut i: usize, end: usize) -> usize {
        while i < end {
            match self.src[i] {
                b'\n' => {
                    self.out.push('\n');
                    self.line += 1;
                    i += 1;
                }
                b'@' => i = self.at(i, end),
                b'<' if self.src[i + 1..end].starts_with(b"partial ") => {
                    let close = find(self.src, i, end, b'>').unwrap_or(end);
                    if let Some(name) = attr(self.text(i, close), "name") {
                        self.partial_call(&name);
                    }
                    self.skip(i, close);
                    i = close;
                }
                _ => i += 1,
            }
        }
        end
    }

    /// One markup line inside code, starting at `i`: to its newline, or
    /// past the `@` construct that carries it over.
    fn markup_line(&mut self, mut i: usize, end: usize) -> usize {
        while i < end && self.src[i] != b'\n' {
            if self.src[i] == b'@' {
                i = self.at(i, end);
            } else if self.src[i] == b'<' && self.src[i + 1..end].starts_with(b"partial ")
            {
                let close = find(self.src, i, end, b'>').unwrap_or(end);
                if let Some(name) = attr(self.text(i, close), "name") {
                    self.partial_call(&name);
                }
                self.skip(i, close);
                i = close;
            } else {
                i += 1;
            }
        }
        i
    }

    /// An `@` at `i` in markup.
    fn at(&mut self, i: usize, end: usize) -> usize {
        let src = self.src;
        let next = src.get(i + 1).copied().unwrap_or(b' ');
        // `user@example.com`
        if i > 0 && (src[i - 1].is_ascii_alphanumeric() || src[i - 1] == b'_') {
            return i + 1;
        }
        match next {
            b'@' => i + 2,
            b'*' => {
                let close = find_seq(src, i + 2, end, b"*@").map_or(end, |c| c + 2);
                self.skip(i, close);
                close
            }
            b'{' => {
                let close = match_close(src, i + 1, end, b'{', b'}', true).unwrap_or(end);
                self.out.push(' ');
                self.code(i + 2, close);
                (close + 1).min(end)
            }
            b'(' => {
                let close = match_close(src, i + 1, end, b'(', b')', true).unwrap_or(end);
                let expr = self.text(i + 2, close).to_string();
                self.expression(&expr);
                (close + 1).min(end)
            }
            b':' => i + 2,
            c if c.is_ascii_alphabetic() || c == b'_' => {
                let w_end = (i + 1..end)
                    .find(|&k| !(src[k].is_ascii_alphanumeric() || src[k] == b'_'))
                    .unwrap_or(end);
                let word = self.text(i + 1, w_end).to_string();
                let after = skip_ws(src, w_end, end);
                if CONTROL.contains(&word.as_str())
                    && (word == "try" || src.get(after) == Some(&b'('))
                {
                    return self.control(i + 1, end);
                }
                if word == "functions" || word == "code" {
                    let Some(open) = find(src, w_end, end, b'{') else {
                        return w_end;
                    };
                    let close =
                        match_close(src, open, end, b'{', b'}', true).unwrap_or(end);
                    self.methods += 1;
                    self.out.push_str(" } ");
                    self.code_text(open + 1, close);
                    self.out.push_str(&format!(
                        " void {}_{}() {{ ",
                        cgg_core::RAZOR_PAGE_METHOD,
                        self.methods
                    ));
                    return (close + 1).min(end);
                }
                if word == "section" {
                    let Some(open) = find(src, w_end, end, b'{') else {
                        return w_end;
                    };
                    let close =
                        match_close(src, open, end, b'{', b'}', false).unwrap_or(end);
                    self.skip(i, open + 1);
                    self.markup(open + 1, close);
                    return (close + 1).min(end);
                }
                let eol = (w_end..end).find(|&k| src[k] == b'\n').unwrap_or(end);
                if word == "model" || word == "inject" {
                    let rest = self
                        .text(w_end, eol)
                        .trim()
                        .trim_end_matches(';')
                        .to_string();
                    if word == "model" && !rest.is_empty() {
                        self.fields.push(format!("{rest} Model;"));
                    } else if let Some((ty, name)) = rest.rsplit_once(char::is_whitespace)
                    {
                        self.fields.push(format!("{} {};", ty.trim(), name.trim()));
                    }
                    return eol;
                }
                if word == "using" {
                    let ns = self
                        .text(w_end, eol)
                        .trim()
                        .trim_end_matches(';')
                        .to_string();
                    if !ns.is_empty() && !ns.contains('{') {
                        self.usings.push(ns);
                    }
                    return eol;
                }
                if LINE_DIRECTIVES.contains(&word.as_str()) {
                    return eol;
                }
                // `@await expr`
                let start = if word == "await" { after } else { i + 1 };
                let stop = implicit_end(src, start, end);
                let expr = self.text(start, stop).to_string();
                if word == "await" {
                    self.expression(&format!("await {expr}"));
                } else {
                    self.expression(&expr);
                }
                stop
            }
            _ => i + 1,
        }
    }

    /// `@if (…) { … } else { … }` and kin, from the keyword at `k`.
    fn control(&mut self, mut k: usize, end: usize) -> usize {
        loop {
            let Some(open) = brace_after_header(self.src, k, end) else {
                return k;
            };
            self.out.push(' ');
            self.code_text(k, open + 1);
            let close = match_close(self.src, open, end, b'{', b'}', true).unwrap_or(end);
            self.code(open + 1, close);
            self.out.push('}');
            if close >= end {
                return end;
            }
            let next = skip_ws(self.src, close + 1, end);
            let continues = ["else", "catch", "finally"]
                .iter()
                .any(|w| self.src[next..end].starts_with(w.as_bytes()));
            if !continues {
                return (close + 1).min(end);
            }
            self.skip(close + 1, next);
            k = next;
        }
    }

    /// A code block's body `i..end`: code lines copied, markup lines
    /// dropped with their `@` constructs read.
    fn code(&mut self, i: usize, end: usize) {
        let src = self.src;
        let mut p = i;
        let mut tags = Tags::default();
        while p < end {
            let q = skip_inline_ws(src, p, end);
            let eol = (q..end).find(|&k| src[k] == b'\n').unwrap_or(end);
            let starts_markup = src.get(q) == Some(&b'<')
                && src
                    .get(q + 1)
                    .is_some_and(|c| c.is_ascii_alphabetic() || *c == b'/' || *c == b'!');
            // `@expr }` in code: the expression, then code again.
            if !tags.in_markup()
                && src.get(q) == Some(&b'@')
                && src
                    .get(q + 1)
                    .is_some_and(|c| c.is_ascii_alphabetic() || *c == b'(')
            {
                let after = self.at(q, end);
                let eol = (after..end).find(|&k| src[k] == b'\n').unwrap_or(end);
                if after < eol {
                    self.out.push(' ');
                    self.code_line(after, eol, true);
                }
                p = eol.max(after);
            } else if (tags.in_markup() || starts_markup)
                && let Some(close) = tags.clone().closes_within(&src[q..eol])
                && src[q + close..eol].trim_ascii_start().starts_with(b"}")
                && !src[q..q + close].contains(&b'{')
            {
                // `</li>}`: the element ends, the line goes on in code.
                tags.scan(&src[q..q + close]);
                self.markup(q, q + close);
                self.code_line(q + close, eol, true);
                p = eol;
            } else if tags.in_markup() || starts_markup || src.get(q) == Some(&b'@') {
                let stop = if src[q..end].starts_with(b"@:") {
                    self.markup_line(q + 2, end)
                } else {
                    self.markup_line(q, end)
                };
                // Only the line's own markup: an `@foreach { … }` it opens is
                // code (`IEnumerable<dynamic>` is no tag).
                tags.scan(&src[q..stop.min(eol)]);
                p = stop;
            } else {
                self.code_line(q, eol, true);
                p = eol;
            }
            if p < end && src[p] == b'\n' {
                self.out.push('\n');
                self.line += 1;
                p += 1;
            }
        }
    }

    fn expression(&mut self, expr: &str) {
        let e = expr.trim();
        if e.is_empty() {
            return;
        }
        if e.starts_with("Html.Raw(") {
            self.unencoded.push(self.line);
        }
        self.out.push_str(" _ = ");
        self.code_text_str(e);
        self.out.push(';');
        // `Html.Partial("X", …)` and kin render view `X`.
        for verb in [
            "Html.Partial(",
            "Html.RenderPartial(",
            "Html.PartialAsync(",
            "Html.RenderPartialAsync(",
        ] {
            if let Some(rest) = e.strip_prefix(verb)
                && let Some(name) =
                    rest.strip_prefix('"').and_then(|r| r.split('"').next())
            {
                self.partial_call(name);
            }
        }
    }

    fn code_text_str(&mut self, s: &str) {
        self.line += s.matches('\n').count();
        self.out.push_str(s);
    }

    fn partial_call(&mut self, name: &str) {
        let stem = name
            .rsplit('/')
            .next()
            .unwrap_or(name)
            .trim_end_matches(".cshtml");
        if stem.is_empty() {
            return;
        }
        self.out.push_str(&format!(
            " new Razor_{}().{}();",
            sanitize(stem),
            cgg_core::RAZOR_PAGE_METHOD
        ));
    }
}

/// The end of an implicit expression starting at `i`: `a.b(c)[d]?.e`.
fn implicit_end(src: &[u8], i: usize, end: usize) -> usize {
    let ident = |k: usize| {
        (k..end)
            .find(|&x| !(src[x].is_ascii_alphanumeric() || src[x] == b'_'))
            .unwrap_or(end)
    };
    let mut k = ident(i);
    while k < end {
        match src[k] {
            b'(' => k = match_close(src, k, end, b'(', b')', true).map_or(end, |c| c + 1),
            b'[' => k = match_close(src, k, end, b'[', b']', true).map_or(end, |c| c + 1),
            b'.' if src
                .get(k + 1)
                .is_some_and(|c| c.is_ascii_alphabetic() || *c == b'_') =>
            {
                k = ident(k + 1)
            }
            b'?' if src.get(k + 1) == Some(&b'.') => k = ident(k + 2),
            _ => break,
        }
    }
    k
}

/// The `{` opening a control statement's body: after its parenthesised
/// header (if any).
fn brace_after_header(src: &[u8], k: usize, end: usize) -> Option<usize> {
    let mut x = k;
    while x < end {
        match src[x] {
            b'(' => x = match_close(src, x, end, b'(', b')', true)? + 1,
            b'{' => return Some(x),
            b';' => return None,
            _ => x += 1,
        }
    }
    None
}

/// Elements open across a code block's markup lines, and a tag whose
/// `>` has not been seen yet (`<input type="hidden"` on one line, its
/// attributes and `/>` on the next).
#[derive(Clone, Default)]
struct Tags {
    depth: i32,
    /// An unterminated tag: (closing, void, raw-text element name).
    open: Option<(bool, bool, Option<&'static str>)>,
    /// Inside `<script>`/`<style>`: text up to its closing tag.
    raw: Option<&'static str>,
}

impl Tags {
    /// Offset just past the `>` at which every open element of `s` (and
    /// of the state before it) is closed, if that happens in `s`.
    fn closes_within(mut self, s: &[u8]) -> Option<usize> {
        let mut from = 0;
        while let Some(gt) = (from..s.len()).find(|&k| s[k] == b'>') {
            self.scan(&s[from..=gt]);
            if !self.in_markup() {
                return Some(gt + 1);
            }
            from = gt + 1;
        }
        None
    }

    fn in_markup(&self) -> bool {
        self.depth > 0 || self.open.is_some() || self.raw.is_some()
    }

    fn scan(&mut self, s: &[u8]) {
        let mut i = 0;
        loop {
            if let Some(name) = self.raw {
                let close = format!("</{name}");
                let Some(at) = (i..s.len()).find(|&k| {
                    s.len() - k >= close.len()
                        && s[k..k + close.len()].eq_ignore_ascii_case(close.as_bytes())
                }) else {
                    return;
                };
                self.raw = None;
                i = at;
            }
            if let Some((closing, void, raw)) = self.open {
                let Some(gt) = s[i..].iter().position(|&c| c == b'>').map(|p| i + p)
                else {
                    return;
                };
                let self_closing = gt > 0 && s[gt - 1] == b'/';
                if closing {
                    self.depth = (self.depth - 1).max(0);
                } else if !void && !self_closing {
                    self.depth += 1;
                    self.raw = raw;
                }
                self.open = None;
                i = gt + 1;
                continue;
            }
            let Some(lt) = s[i..].iter().position(|&c| c == b'<').map(|p| i + p) else {
                return;
            };
            let closing = s.get(lt + 1) == Some(&b'/');
            let name_at = if closing { lt + 2 } else { lt + 1 };
            // `<!-- … -->`, `<![CDATA[`, `<!DOCTYPE>`: never an element.
            if s.get(name_at) == Some(&b'!') {
                i = lt + 2;
                continue;
            }
            if !s.get(name_at).is_some_and(|c| c.is_ascii_alphabetic()) {
                i = lt + 1;
                continue;
            }
            let name: String = s[name_at..]
                .iter()
                .take_while(|c| c.is_ascii_alphanumeric() || **c == b'-' || **c == b':')
                .map(|&c| c as char)
                .collect();
            let lower = name.to_ascii_lowercase();
            let void = VOID_ELEMENTS.contains(&lower.as_str());
            let raw = match lower.as_str() {
                "script" => Some("script"),
                "style" => Some("style"),
                _ => None,
            };
            self.open = Some((closing, void, raw));
            i = name_at + name.len();
        }
    }
}

/// Whether the `@` at `k` in a code line starts an expression: `@(…)` or
/// `@name` that is no escaped C# identifier (`@class = …`, `@default`).
fn is_code_transition(src: &[u8], k: usize, end: usize) -> bool {
    match src.get(k + 1) {
        Some(b'(') => true,
        Some(c) if c.is_ascii_alphabetic() => {
            let name_end = (k + 1..end)
                .find(|&j| !(src[j].is_ascii_alphanumeric() || src[j] == b'_'))
                .unwrap_or(end);
            let name = std::str::from_utf8(&src[k + 1..name_end]).unwrap_or("");
            let rest = src[name_end..end].trim_ascii_start();
            const ESCAPED: &[&str] = &[
                "class",
                "default",
                "event",
                "object",
                "string",
                "params",
                "ref",
                "out",
                "in",
                "is",
                "as",
                "operator",
                "namespace",
                "base",
                "this",
                "checked",
                "fixed",
                "lock",
                "new",
                "type",
            ];
            let assigned = rest.starts_with(b"=") && !rest.starts_with(b"==");
            !(ESCAPED.contains(&name) || assigned || rest.starts_with(b","))
        }
        _ => false,
    }
}

/// End of the element opening at `lt` (after its closing tag, or its
/// `/>`), within `end`; `end` when it does not close there.
fn element_end(src: &[u8], lt: usize, end: usize) -> usize {
    let mut tags = Tags::default();
    let mut from = lt;
    while let Some(gt) = (from..end).find(|&k| src[k] == b'>') {
        tags.scan(&src[from..=gt]);
        if !tags.in_markup() {
            return gt + 1;
        }
        from = gt + 1;
    }
    end
}

fn skip_ws(src: &[u8], mut i: usize, end: usize) -> usize {
    while i < end && src[i].is_ascii_whitespace() {
        i += 1;
    }
    i
}

fn skip_inline_ws(src: &[u8], mut i: usize, end: usize) -> usize {
    while i < end && (src[i] == b' ' || src[i] == b'\t' || src[i] == b'\r') {
        i += 1;
    }
    i
}

fn find(src: &[u8], from: usize, end: usize, c: u8) -> Option<usize> {
    (from..end).find(|&k| src[k] == c)
}

fn find_seq(src: &[u8], from: usize, end: usize, seq: &[u8]) -> Option<usize> {
    (from..end.saturating_sub(seq.len() - 1)).find(|&k| src[k..].starts_with(seq))
}

/// The index of the bracket closing the one at `open`. With `code`,
/// strings, char literals and comments are skipped.
fn match_close(
    src: &[u8],
    open: usize,
    end: usize,
    o: u8,
    c: u8,
    code: bool,
) -> Option<usize> {
    let mut depth = 0i32;
    let mut k = open;
    while k < end {
        let b = src[k];
        if code {
            if b == b'"' {
                let verbatim = k > 0 && src[k - 1] == b'@';
                k += 1;
                while k < end
                    && (src[k] != b'"' || (verbatim && src.get(k + 1) == Some(&b'"')))
                {
                    if src[k] == b'"' {
                        // `""` inside a verbatim string.
                        k += 2;
                        continue;
                    }
                    if !verbatim && src[k] == b'\\' {
                        k += 2;
                        continue;
                    }
                    if src[k] == b'\n' && !verbatim {
                        break;
                    }
                    k += 1;
                }
                k += 1;
                continue;
            }
            // A char literal closes within a few bytes; an apostrophe in
            // markup text does not.
            if b == b'\'' {
                if let Some(p) = (k + 1..(k + 5).min(end)).find(|&x| src[x] == b'\'') {
                    k = p + 1;
                    continue;
                }
            }
            if src[k..].starts_with(b"//") {
                k = (k..end).find(|&x| src[x] == b'\n').unwrap_or(end);
                continue;
            }
            if src[k..].starts_with(b"/*") {
                k = find_seq(src, k + 2, end, b"*/").map_or(end, |p| p + 2);
                continue;
            }
        }
        if b == o {
            depth += 1;
        } else if b == c {
            depth -= 1;
            if depth == 0 {
                return Some(k);
            }
        }
        k += 1;
    }
    None
}

fn attr(tag: &str, name: &str) -> Option<String> {
    let at = tag.find(&format!("{name}="))?;
    let v = &tag[at + name.len() + 1..];
    let q = v.chars().next()?;
    if q != '"' && q != '\'' {
        return None;
    }
    v[1..].find(q).map(|e| v[1..1 + e].to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::Path;

    fn cs(src: &str) -> String {
        String::from_utf8(to_csharp(
            Path::new("Views/Catalog/Index.cshtml"),
            src.as_bytes(),
        ))
        .unwrap()
    }

    #[test]
    fn keeps_lines_and_reads_code() {
        let src = "@model App.Models.Page<App.Models.Item>\n\n@{\n    ViewBag.Title = \"Index\";\n}\n<p>\n    @Html.ActionLink(\"New\", \"Create\", null, new { @class = \"btn\" })\n</p>\n@Html.Partial(\"CatalogTable\", Model.Data)\n@if (Model.ActualPage > 0)\n{\n    <span>@Model.ItemsPerPage of @(Model.ActualPage + 1)</span>\n    Helper(1);\n}\nelse\n{\n    @Html.Raw(Model.Footer)\n}\nmail me@example.com\n@* a comment\n spanning *@\n@functions {\n    void Helper(int x) { Log(x); }\n}\n";
        let out = cs(src);
        assert_eq!(out.lines().count(), src.lines().count(), "{out}");
        let line = |n: usize| out.lines().nth(n - 1).unwrap().to_string();
        assert!(line(1).starts_with("class Razor_Index { App.Models.Page<App.Models.Item> Model; [UnencodedOutput(\"17\")] void Execute() {"), "{}", line(1));
        assert!(line(4).contains("ViewBag.Title = \"Index\";"), "{out}");
        assert!(line(7).contains("_ = Html.ActionLink(\"New\", \"Create\", null, new { @class = \"btn\" });"), "{out}");
        assert!(
            line(9).contains("new Razor_CatalogTable().Execute();"),
            "{out}"
        );
        assert!(line(10).contains("if (Model.ActualPage > 0)"), "{out}");
        assert!(
            line(12).contains("_ = Model.ItemsPerPage;")
                && line(12).contains("_ = Model.ActualPage + 1;"),
            "{out}"
        );
        assert!(line(13).contains("Helper(1);"), "{out}");
        assert!(line(15).contains("else"), "{out}");
        assert!(line(17).contains("_ = Html.Raw(Model.Footer);"), "{out}");
        assert!(!line(19).contains("example"), "{out}");
        assert!(
            line(22).contains("} ") && line(23).contains("void Helper(int x)"),
            "{out}"
        );
        assert!(out.trim_end().ends_with("} }"), "{out}");
    }

    #[test]
    fn markup_inside_code_spans_lines_until_tags_close() {
        let src = "@foreach (var item in Model)\n{\n    <tr>\n        <td>\n            Don't panic\n            @Html.DisplayFor(m => item.Name)\n        </td>\n    </tr>\n    Count(item);\n}\n<partial name=\"_Footer\" />\n";
        let out = cs(src);
        assert_eq!(out.lines().count(), src.lines().count(), "{out}");
        assert!(!out.contains("panic"), "{out}");
        assert!(
            out.contains("_ = Html.DisplayFor(m => item.Name);"),
            "{out}"
        );
        assert!(out.contains("Count(item);"), "{out}");
        assert!(out.contains("new Razor__Footer().Execute();"), "{out}");
    }

    #[test]
    fn code_resumes_after_a_leading_expression() {
        let src = "@if (Model.Any()) {\n    foreach (var field in Model) {\n        @Html.EditorFor(m => field) }\n}\n";
        let out = cs(src);
        assert_eq!(out.matches('{').count(), out.matches('}').count(), "{out}");
        assert!(out.contains("_ = Html.EditorFor(m => field);  }"), "{out}");
    }

    #[test]
    fn script_and_style_bodies_are_text() {
        let src = "@using (Script.Foot()) {\n    <script>\n        //<![CDATA[\n        for (i=0;i<n;i++) { go(); }\n        //]]>\n    </script>\n}\nDone();\n";
        let out = cs(src);
        assert_eq!(out.matches('{').count(), out.matches('}').count(), "{out}");
        assert!(!out.contains("go()"), "{out}");
    }

    #[test]
    fn generics_in_a_block_opened_from_markup_are_code() {
        let src = "@foreach (var x in Model) {\n    if (a) {\n        <ul>\n        @foreach (var y in x) {\n            var z = ((IEnumerable<dynamic>)y).First();\n        }\n        </ul>\n    }\n}\n";
        let out = cs(src);
        assert_eq!(out.matches('{').count(), out.matches('}').count(), "{out}");
    }

    #[test]
    fn markup_inside_a_code_line() {
        let src = "@{\n    @(item.Type)<text>: </text>if (gone) {<strong>@title</strong>} else {@Html.Link(title)}<br />\n    var n = a < b ? 1 : 2;\n}\n";
        let out = cs(src);
        assert!(out.contains("_ = item.Type;"), "{out}");
        assert!(
            out.contains("if (gone) { _ = title;} else { _ = Html.Link(title);}"),
            "{out}"
        );
        assert!(!out.contains("strong") && !out.contains("<br"), "{out}");
        assert!(out.contains("var n = a < b ? 1 : 2;"), "{out}");
    }

    #[test]
    fn code_resumes_after_the_closing_tag() {
        let src = "@foreach (var f in Model) {\n    if (f.On) {\n        <li>\n            @f.Name\n        </li>}\n    Next();\n}\n";
        let out = cs(src);
        assert_eq!(out.matches('{').count(), out.matches('}').count(), "{out}");
        assert!(out.contains("Next();"), "{out}");
    }

    #[test]
    fn a_tag_spanning_lines_stays_markup() {
        let src = "@if (Model.Required)\n{\n    <input type=\"hidden\"\n           name=\"Scopes\"\n           value=\"@Model.Value\" />\n    Mark();\n}\n";
        let out = cs(src);
        assert!(!out.contains("name="), "{out}");
        assert!(
            out.contains("_ = Model.Value;") && out.contains("Mark();"),
            "{out}"
        );
    }
}

#[cfg(test)]
mod dump {
    /// `RAZOR_DUMP=path cargo test -p cgg-lang razor::dump -- --ignored --nocapture`
    #[test]
    #[ignore]
    fn dump() {
        let p = std::env::var("RAZOR_DUMP").unwrap();
        let src = std::fs::read(&p).unwrap();
        let out = super::to_csharp(std::path::Path::new(&p), &src);
        let mut parser = tree_sitter::Parser::new();
        parser
            .set_language(&tree_sitter_c_sharp::LANGUAGE.into())
            .unwrap();
        let text = String::from_utf8_lossy(&out).to_string();
        std::fs::write(format!("{p}.cs"), &text).unwrap();
        let tree = parser.parse(&out, None).unwrap();
        let mut stack = vec![tree.root_node()];
        while let Some(n) = stack.pop() {
            if (n.is_error() || n.is_missing()) && n.end_byte() - n.start_byte() < 300 {
                let row = n.start_position().row;
                println!(
                    "ERROR {} at {}:{} | {}",
                    n.kind(),
                    row + 1,
                    n.start_position().column,
                    text.lines().nth(row).unwrap_or("").trim()
                );
            }
            let mut c = n.walk();
            stack.extend(n.children(&mut c));
        }
    }
}
