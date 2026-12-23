//! URL paths a file writes through its own constants: a mount prefix
//! (`app.use(BASE + '/v1', r)`, `url_prefix=f"/{v}"`) or the base of a
//! client's URL (`` `${BASE}/users` ``), read from the source text.
//!
//! A name is read only when the file gives it one value: every assignment
//! of it agrees, none appends to it, and it is no parameter where it is
//! used. Anything else is an unknown part, and the path then says that it
//! starts at one ([`Path::open`]): nothing is guessed about the rest.

use std::cell::RefCell;
use std::collections::HashMap;

use cgg_core::facts::LocalBinding;

/// How many constants naming other constants are followed.
const MAX_DEPTH: u8 = 4;

/// A path read from an expression.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct Path {
    /// The text after the last unknown part (the whole path without one).
    pub text: String,
    /// An unknown part comes before `text`.
    pub open: bool,
    /// The unknown part when it is a single name at the front, which
    /// another file may declare.
    pub name: Option<String>,
}

impl Path {
    /// `text` from its first whole segment: what is written against an
    /// unknown part (`base + "x/y"`) may be the end of that part's own
    /// last segment.
    pub(crate) fn whole_segments(&self) -> &str {
        if !self.open || self.text.starts_with('/') {
            return &self.text;
        }
        self.text.find('/').map_or("", |i| &self.text[i..])
    }
}

/// The constants of one file, looked up by name.
pub(crate) struct Constants<'a> {
    pub(crate) language: &'a str,
    whole: &'a str,
    locals: &'a [LocalBinding],
    values: RefCell<HashMap<String, Option<String>>>,
}

enum Piece {
    Text(String),
    Unknown(Option<String>),
}

impl<'a> Constants<'a> {
    pub(crate) fn new(
        language: &'a str,
        whole: &'a str,
        locals: &'a [LocalBinding],
    ) -> Self {
        Self {
            language,
            whole,
            locals,
            values: RefCell::default(),
        }
    }

    /// The path `expr`, written at byte `at`, stands for.
    pub(crate) fn path(&self, expr: &str, at: usize) -> Path {
        let mut out = Path::default();
        for piece in self.pieces(expr, at, MAX_DEPTH) {
            match piece {
                Piece::Text(t) => out.text.push_str(&t),
                Piece::Unknown(name) => {
                    out.name = name.filter(|_| !out.open && out.text.is_empty());
                    out.open = true;
                    out.text.clear();
                }
            }
        }
        out
    }

    /// The name `expr` starts with (`BASE` of `f"{BASE}/x"`), when this file
    /// gives it no value.
    pub(crate) fn path_from(&self, expr: &str, at: usize) -> Option<String> {
        let term = split(expr, self.concatenation()).first()?.trim();
        let first = literal(term, self.language)
            .unwrap_or_else(|| vec![Piece::Unknown(name_of(term))])
            .into_iter()
            .find(|p| !matches!(p, Piece::Text(t) if t.is_empty()))?;
        match first {
            Piece::Unknown(Some(name)) if self.value(&name, at).is_none() => {
                // A parameter or local of the name hides the import.
                let head = name.split('.').next().unwrap_or(&name);
                let at = at as u32;
                let hidden = self
                    .locals
                    .iter()
                    .any(|l| l.name == head && l.start_byte <= at && at <= l.end_byte);
                (!hidden).then_some(name)
            }
            _ => None,
        }
    }

    /// What the names `expr` starts with stand for (`BASE` of
    /// `` `${BASE}/x` `` and `BASE + "/x"`, `BASE + id` of
    /// `BASE + id + "/x"`), when the file gives the first one value: its
    /// text, `{}` standing for each unknown part. A default
    /// (`process.env.API || "http://localhost:80"`) is the value the file
    /// writes.
    pub(crate) fn base(&self, expr: &str, at: usize) -> Option<String> {
        let mut names = Vec::new();
        'terms: for term in split(expr, self.concatenation()) {
            let term = term.trim();
            let parts = literal(term, self.language)
                .unwrap_or_else(|| vec![Piece::Unknown(name_of(term))]);
            for part in parts {
                match part {
                    Piece::Text(t) if t.is_empty() => {}
                    Piece::Text(_) => break 'terms,
                    Piece::Unknown(name) => names.push(name),
                }
            }
        }
        let mut out = String::new();
        for (i, name) in names.into_iter().enumerate() {
            match name.and_then(|n| self.written(&n, at)) {
                Some(v) => out.push_str(&v),
                None if i == 0 => return None,
                None if out.ends_with("{}") => {}
                None => out.push_str("{}"),
            }
        }
        (!out.is_empty()).then_some(out)
    }

    /// The text of the constant `name`, a default counted as its value.
    fn written(&self, name: &str, at: usize) -> Option<String> {
        let value = self.value(name, at)?;
        let written = ["||", "??", " or ", "?:"]
            .iter()
            .fold(value.as_str(), |v, op| {
                split(v, op).pop().unwrap_or(v).trim()
            });
        let p = self.path(written, at);
        if !p.open {
            return Some(p.text);
        }
        let tail = p.whole_segments();
        (!tail.is_empty()).then(|| format!("{{}}{tail}"))
    }

    fn concatenation(&self) -> &'static str {
        match self.language {
            "php" | "perl" => ".",
            "elixir" => "<>",
            _ => "+",
        }
    }

    fn pieces(&self, expr: &str, at: usize, depth: u8) -> Vec<Piece> {
        let mut out = Vec::new();
        for term in split(expr, self.concatenation()) {
            let term = term.trim();
            let parts = literal(term, self.language)
                .unwrap_or_else(|| vec![Piece::Unknown(name_of(term))]);
            for part in parts {
                let Piece::Unknown(Some(name)) = part else {
                    out.push(part);
                    continue;
                };
                match (depth > 0).then(|| self.value(&name, at)).flatten() {
                    Some(v) => out.extend(self.pieces(&v, at, depth - 1)),
                    None => out.push(Piece::Unknown(Some(name))),
                }
            }
        }
        out
    }

    /// The expression the file assigns to `name` (`BASE`, `this.base`,
    /// `Paths.API`), when it is the only one.
    fn value(&self, name: &str, at: usize) -> Option<String> {
        let mut segs: Vec<&str> = name
            .split(['.', ':', '>', '@'])
            .map(|s| s.trim_end_matches('-'))
            .filter(|s| !s.is_empty())
            .collect();
        let last = segs.pop()?;
        match segs.last().copied() {
            None => {
                // A parameter's value is the caller's. Where no binding of
                // the file is recorded, only a name spelled as a constant
                // is trusted not to be one.
                let at = at as u32;
                if self.locals.iter().any(|l| {
                    l.param
                        && l.name.trim_start_matches('$') == last.trim_start_matches('$')
                        && l.start_byte <= at
                        && at <= l.end_byte
                }) || (!crate::locals::reads(self.language)
                    && last.chars().any(|c| c.is_lowercase()))
                {
                    return None;
                }
            }
            Some("this" | "$this" | "self" | "static" | "cls" | "Self") => {}
            Some(owner) => {
                if let Some(v) = crate::channels::object_constant(self.whole, owner, last)
                {
                    return Some(format!("\"{v}\""));
                }
                // A constant of a class this file declares.
                let declared = ["class ", "object ", "enum ", "interface "]
                    .iter()
                    .any(|k| declares(self.whole, k, owner));
                if !declared {
                    return None;
                }
            }
        }
        if let Some(v) = self.values.borrow().get(last) {
            return v.clone();
        }
        let v = only_value(self.whole, last);
        self.values.borrow_mut().insert(last.to_string(), v.clone());
        v
    }
}

fn declares(text: &str, keyword: &str, name: &str) -> bool {
    text.match_indices(keyword).any(|(i, _)| {
        text[i + keyword.len()..]
            .strip_prefix(name)
            .is_some_and(|r| !r.starts_with(is_word))
    })
}

fn is_word(c: char) -> bool {
    c.is_alphanumeric() || c == '_' || c == '$'
}

/// `term` as a name: an identifier, or a path of them.
fn name_of(term: &str) -> Option<String> {
    let t = term.trim().trim_end_matches('!');
    (t.starts_with(|c: char| c.is_alphabetic() || matches!(c, '_' | '$' | '@'))
        && !t.ends_with(['.', ':', '>', '-'])
        && t.replace("->", ".")
            .chars()
            .all(|c| is_word(c) || matches!(c, '.' | ':' | '@')))
    .then(|| t.to_string())
}

/// The one expression `name` is assigned in `text`; `None` when two
/// differ, or when something is appended to it.
fn only_value(text: &str, name: &str) -> Option<String> {
    let mut found: Option<&str> = None;
    let mut from = 0;
    while let Some(i) = text[from..].find(name).map(|i| i + from) {
        from = i + name.len();
        if text[..i].chars().next_back().is_some_and(is_word)
            || text[from..].starts_with(is_word)
        {
            continue;
        }
        let mut rest = text[from..].trim_start_matches([' ', '\t']);
        if rest.starts_with("+=") || rest.starts_with(".=") || rest.starts_with("<>=") {
            return None;
        }
        // Go's `Users string = "/users"`; Elixir's `@prefix "/api"`.
        if let Some(r) = rest.strip_prefix("string ") {
            rest = r.trim_start_matches([' ', '\t']);
        }
        if text[..i].ends_with('@') && rest.starts_with('"') {
            // Falls through as the value itself.
        } else if let Some(r) = rest.strip_prefix(":=") {
            rest = r;
        } else {
            if let Some(r) = rest.strip_prefix([':', '?', '!']) {
                // A type annotation, to the `=` on the same line.
                let line = r.split('\n').next().unwrap_or("");
                let Some(eq) = line.find('=') else { continue };
                if line[..eq].contains(['"', '\'', '`', ',', '(', '{']) {
                    continue;
                }
                rest = &r[eq..];
            }
            let Some(r) = rest.strip_prefix('=') else {
                continue;
            };
            if r.starts_with(['=', '>', '~']) {
                continue;
            }
            rest = r;
        }
        let value = statement(rest.trim_start());
        if value.is_empty() || found.is_some_and(|v| v != value) {
            return None;
        }
        found = Some(value);
    }
    found.map(str::to_string)
}

/// `text` to the end of its statement: a line's end, `;`, a `,` or an
/// unopened bracket, or a comment, outside quotes and brackets.
pub(crate) fn statement(text: &str) -> &str {
    let mut depth = 0i32;
    let mut quote: Option<char> = None;
    let mut skip = false;
    let mut before = ' ';
    for (i, c) in text.char_indices() {
        if skip {
            skip = false;
        } else if let Some(q) = quote {
            match c {
                '\\' => skip = true,
                '\n' if q != '`' => return text[..i].trim_end(),
                c if c == q => quote = None,
                _ => {}
            }
        } else {
            let comment = (c == '#' && before.is_whitespace())
                || (c == '/' && before.is_whitespace() && text[i..].starts_with("//"));
            match c {
                '"' | '\'' | '`' => quote = Some(c),
                '(' | '[' | '{' => depth += 1,
                ')' | ']' | '}' if depth == 0 => return text[..i].trim_end(),
                ')' | ']' | '}' => depth -= 1,
                ';' | ',' | '\n' if depth == 0 => return text[..i].trim_end(),
                _ if comment && depth == 0 => return text[..i].trim_end(),
                _ => {}
            }
        }
        before = c;
    }
    text.trim_end()
}

/// Split `text` on `sep`, outside quotes and brackets.
pub(crate) fn split<'t>(text: &'t str, sep: &str) -> Vec<&'t str> {
    let mut out = Vec::new();
    let mut depth = 0i32;
    let mut quote: Option<char> = None;
    let mut skip = false;
    let mut start = 0;
    let mut resume = 0;
    for (i, c) in text.char_indices() {
        if i < resume {
            continue;
        }
        if skip {
            skip = false;
            continue;
        }
        if let Some(q) = quote {
            match c {
                '\\' => skip = true,
                c if c == q => quote = None,
                _ => {}
            }
            continue;
        }
        if depth == 0 && text[i..].starts_with(sep) {
            out.push(&text[start..i]);
            start = i + sep.len();
            resume = start;
            continue;
        }
        match c {
            '"' | '\'' | '`' => quote = Some(c),
            '(' | '[' | '{' => depth += 1,
            ')' | ']' | '}' => depth -= 1,
            _ => {}
        }
    }
    out.push(&text[start..]);
    out
}

/// The opening of an interpolation at the start of `rest` in a string
/// written `prefix` `quote`, as `(opening, closing)`; an empty closing is
/// a bare `$name`.
fn interpolation(
    rest: &str,
    language: &str,
    prefix: &str,
    quote: char,
) -> Option<(&'static str, &'static str)> {
    let forms: &[(&str, &str)] = match language {
        "javascript" | "typescript" if quote == '`' => &[("${", "}")],
        "python" if prefix.contains(['f', 'F']) => &[("{", "}")],
        "csharp" if prefix.contains('$') => &[("{", "}")],
        "ruby" | "elixir" if quote == '"' => &[("#{", "}")],
        "swift" => &[("\\(", ")")],
        "kotlin" | "groovy" if quote == '"' => &[("${", "}"), ("$", "")],
        "dart" => &[("${", "}"), ("$", "")],
        "scala" if !prefix.is_empty() => &[("${", "}"), ("$", "")],
        "php" if quote == '"' => &[("{$", "}"), ("${", "}"), ("$", "")],
        _ => &[],
    };
    forms.iter().copied().find(|(open, close)| {
        rest.strip_prefix(open).is_some_and(|r| {
            !close.is_empty() || r.starts_with(|c: char| c.is_alphabetic() || c == '_')
        })
    })
}

/// `term` as one string literal: its text and interpolated parts.
fn literal(term: &str, language: &str) -> Option<Vec<Piece>> {
    let at = term.find(['"', '\'', '`'])?;
    let prefix = &term[..at];
    if prefix.len() > 3
        || !prefix
            .chars()
            .all(|c| c.is_ascii_alphabetic() || matches!(c, '$' | '@'))
    {
        return None;
    }
    let quote = term[at..].chars().next()?;
    let mut out = Vec::new();
    let mut text = String::new();
    let mut i = at + 1;
    loop {
        let rest = &term[i..];
        let c = rest.chars().next()?;
        if c == quote {
            if i + 1 != term.len() {
                return None;
            }
            out.push(Piece::Text(text));
            return Some(out);
        }
        if let Some((open, close)) = interpolation(rest, language, prefix, quote) {
            let inner = &rest[open.len()..];
            let end = if close.is_empty() {
                inner.find(|c: char| !(c.is_alphanumeric() || c == '_'))?
            } else {
                split(inner, close).first()?.len()
            };
            if i + open.len() + end + close.len() > term.len() {
                return None;
            }
            let mut name = inner[..end].trim().to_string();
            if open == "{$" || (open == "$" && language == "php") {
                name.insert(0, '$');
            }
            if !text.is_empty() {
                out.push(Piece::Text(std::mem::take(&mut text)));
            }
            out.push(Piece::Unknown(name_of(&name)));
            i += open.len() + end + close.len();
            continue;
        }
        if c == '\\' {
            return None;
        }
        text.push(c);
        i += c.len_utf8();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn path(language: &str, whole: &str, expr: &str) -> (String, bool, Option<String>) {
        let p = Constants::new(language, whole, &[]).path(expr, 0);
        (p.whole_segments().to_string(), p.open, p.name)
    }

    #[test]
    fn constants_of_the_file_are_read_in_each_spelling() {
        for (language, whole, expr) in [
            ("javascript", "const V = '/v1'; // x", "`/api${V}/x`"),
            (
                "typescript",
                "const V: string = '/v1';",
                "'/api' + V + '/x'",
            ),
            ("python", "V = \"/v1\"  # x\n", "f\"/api{V}/x\""),
            ("go", "const V string = \"/v1\"\n", "\"/api\" + V + \"/x\""),
            ("go", "\tV := \"/v1\"\n", "\"/api\" + V + \"/x\""),
            ("rust", "const V: &str = \"/v1\";", "\"/api\" + V + \"/x\""),
            (
                "php",
                "class P { const V = '/v1'; }",
                "'/api' . self::V . '/x'",
            ),
            (
                "php",
                "class P { const V = '/v1'; }",
                "'/api' . P::V . '/x'",
            ),
            ("csharp", "const string V = \"/v1\";", "$\"/api{V}/x\""),
            ("kotlin", "const val V = \"/v1\"\n", "\"/api$V/x\""),
            ("kotlin", "const val V = \"/v1\"\n", "\"/api${V}/x\""),
            ("ruby", "V = \"/v1\"\n", "\"/api#{V}/x\""),
            ("elixir", "@V \"/v1\"\n", "\"/api\" <> @V <> \"/x\""),
            ("dart", "const V = '/v1';", "'/api$V/x'"),
            ("swift", "let V = \"/v1\"\n", "\"/api\\(V)/x\""),
            (
                "javascript",
                "const P = { V: '/v1' };",
                "'/api' + P.V + '/x'",
            ),
            (
                "javascript",
                "const A = '/v'; const V = A + '1';",
                "'/api' + V + '/x'",
            ),
        ] {
            assert_eq!(
                path(language, whole, expr),
                ("/api/v1/x".into(), false, None),
                "{language}: {expr}"
            );
        }
    }

    #[test]
    fn an_unknown_part_leaves_what_follows_it() {
        let js = |whole, expr| path("javascript", whole, expr);
        assert_eq!(js("", "P + '/x'"), ("/x".into(), true, Some("P".into())));
        assert_eq!(js("", "conf.base('/a') + '/x'"), ("/x".into(), true, None));
        // The end of an unknown segment is no segment.
        assert_eq!(js("", "P + 'x/y'"), ("/y".into(), true, Some("P".into())));
        assert_eq!(js("", "'/a/' + P + '/x'"), ("/x".into(), true, None));
        // Two values, one appended to, one computed.
        let two = "let P = '/a'; P = '/b';";
        assert_eq!(js(two, "P + '/x'"), ("/x".into(), true, Some("P".into())));
        let grows = "let P = '/a'; P += '/b';";
        assert_eq!(js(grows, "P + '/x'"), ("/x".into(), true, Some("P".into())));
        let computed = "const P = process.env.P || '/a';";
        assert_eq!(js(computed, "P + '/x'"), ("/x".into(), true, None));
        // A plain string interpolates nothing.
        assert_eq!(js("", "'/{node}/x'"), ("/{node}/x".into(), false, None));
    }

    #[test]
    fn a_parameter_is_not_the_constant_it_hides() {
        let whole = "const p = '/a'; function f(p) { use(p + '/x'); }";
        let locals = [LocalBinding {
            name: "p".into(),
            start_byte: 27,
            end_byte: 48,
            decl_byte: 27,
            param: true,
        }];
        let c = Constants::new("javascript", whole, &locals);
        assert!(c.path("p + '/x'", 36).open);
        assert!(!c.path("p + '/x'", 5).open);
    }

    #[test]
    fn a_client_base_may_be_a_default_or_sit_behind_an_unknown() {
        let base = |whole: &str, expr: &str| {
            Constants::new("typescript", whole, &[]).base(expr, 0)
        };
        let env = "const API = process.env.API ?? 'http://localhost:70';";
        assert_eq!(
            base(env, "`${API}/x`").as_deref(),
            Some("http://localhost:70")
        );
        let behind = "const USERS = `${HOST}/users`;";
        assert_eq!(base(behind, "USERS + '/x'").as_deref(), Some("{}/users"));
        let field = "class S { private url = '/api/s'; }";
        assert_eq!(base(field, "`${this.url}/x`").as_deref(), Some("/api/s"));
        assert_eq!(base("", "`${API}/x`"), None);
        assert_eq!(base(field, "'/x' + this.url"), None);
    }
}
