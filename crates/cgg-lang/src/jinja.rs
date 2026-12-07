//! Jinja (and Django) templates read as Python, line for line.
//!
//! A template is a `.j2`/`.jinja`/`.jinja2` file, or an `.html`/`.htm`/
//! `.xml`/`.txt` file under a `templates/` directory whose first 8 KiB
//! hold a `{%` or `{{` tag; either is read only when the run holds Python
//! (`crates/cgg/src/lib.rs`). [`to_python`] turns it into one function
//! `Jinja_<stem>` ([`cgg_core::JINJA_FUNCTION_PREFIX`], a dead-code root)
//! holding the template's expressions where they stand:
//!
//! - `{{ e }}` is `_ = (e)`; `{% if c %}`/`{% elif c %}` are `_ = (c)`;
//!   `{% for x in xs %}` is `for x in xs: pass` (binding `x`);
//!   `{% set x = e %}` is `x = e`; `{% with a = b %}` is `a = b`;
//!   `{% call m(a) %}` is `_ = m(a)`;
//! - `{% macro m(a) %}` … `{% endmacro %}` is a nested `def m(a):` whose
//!   body is the lines up to the `endmacro`;
//! - filters (`|e`, `|default('x')`, Django's `|date:"Y"`) are dropped,
//!   `~` is `+` and a test (`is defined`, `is divisibleby(3)`) is
//!   `is None`; every other tag, text and `{# … #}` comments are blank.
//!
//! Line 1 holds the header, `def Jinja_<stem>(_=(…)):`, with line 1's
//! expressions as the default value, so their calls stay in the function.
//!
//! [`include_refs`] records `{% extends/include/import/from 'x' %}` as
//! `jinja-include` view refs; [`render_refs`] records, in Python, the
//! template a call renders by name (`render_template('x.html')`, Django's
//! `render(request, 'x.html')`, `TemplateResponse`, `get_template`,
//! `render_to_string`) as `jinja-render`; `cgg_resolve::frameworks::jinja`
//! links both. [`unencoded_lines`] are the lines a `|safe` filter, a
//! `Markup(…)` or an `{% autoescape false %}` region writes on.

use std::path::Path;

use cgg_core::ViewRef;

pub const FUNCTION_PREFIX: &str = cgg_core::JINJA_FUNCTION_PREFIX;
pub const DETECTED_VIA: &str = "content:jinja";
pub const INCLUDE_KIND: &str = "jinja-include";
pub const RENDER_KIND: &str = "jinja-render";

fn ext(path: &Path) -> &str {
    path.extension().and_then(|e| e.to_str()).unwrap_or("")
}

/// Whether `path` could be a template, by name alone: a Jinja extension,
/// or a markup file under a `templates/` directory.
pub fn is_candidate_path(path: &Path) -> bool {
    match ext(path) {
        "j2" | "jinja" | "jinja2" => true,
        "html" | "htm" | "xml" | "txt" => {
            path.components().any(|c| c.as_os_str() == "templates")
        }
        _ => false,
    }
}

/// Whether a file's head holds a template tag.
pub fn has_tags(head: &[u8]) -> bool {
    head.windows(2).any(|w| w == b"{%" || w == b"{{")
}

/// `Jinja_<stem>`: `admin/user_list.html` → `Jinja_user_list_html`.
pub fn function_name(path: &Path) -> String {
    let name = path.file_name().and_then(|s| s.to_str()).unwrap_or("t");
    let s: String = name
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() { c } else { '_' })
        .collect();
    format!("{FUNCTION_PREFIX}{s}")
}

/// One tag of a template.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Tag {
    /// `{{ … }}`: the expression.
    Expr(String),
    /// `{% … %}`: the statement.
    Stmt(String),
}

/// The tags of a template with the line each starts on, and every byte of
/// the template that is not tag code blanked.
fn tags(src: &[u8]) -> Vec<(u32, Tag)> {
    let mut out = Vec::new();
    let mut i = 0;
    let mut line = 1u32;
    let n = src.len();
    let mut raw = false;
    while i < n {
        if src[i] == b'\n' {
            line += 1;
            i += 1;
            continue;
        }
        if src[i] != b'{' || i + 1 >= n || !matches!(src[i + 1], b'{' | b'%' | b'#') {
            i += 1;
            continue;
        }
        let close: &[u8] = match src[i + 1] {
            b'{' => b"}}",
            b'%' => b"%}",
            _ => b"#}",
        };
        let Some(end) = find(src, i + 2, close) else {
            break;
        };
        let start_line = line;
        line += src[i..end].iter().filter(|b| **b == b'\n').count() as u32;
        let body = String::from_utf8_lossy(&src[i + 2..end]);
        let body = body.trim_matches(|c: char| c == '-' || c == '+' || c.is_whitespace());
        let body: String = body.split_whitespace().collect::<Vec<_>>().join(" ");
        match src[i + 1] {
            b'%' => {
                let word = body.split_whitespace().next().unwrap_or("");
                if word == "raw" {
                    raw = true;
                } else if word == "endraw" {
                    raw = false;
                } else if !raw {
                    out.push((start_line, Tag::Stmt(body)));
                }
            }
            b'{' if !raw => out.push((start_line, Tag::Expr(body))),
            _ => {}
        }
        i = end + 2;
    }
    out
}

fn find(src: &[u8], from: usize, pat: &[u8]) -> Option<usize> {
    src.get(from..)?
        .windows(pat.len())
        .position(|w| w == pat)
        .map(|p| p + from)
}

/// An expression with its filters dropped, `~` as `+` and tests as
/// `is None`; and whether a `safe` filter was among them.
fn python_expr(e: &str) -> (String, bool) {
    let b: Vec<char> = e.chars().collect();
    let mut out = String::new();
    let mut safe = false;
    let mut depth = 0i32;
    let mut i = 0;
    while i < b.len() {
        let c = b[i];
        match c {
            '\'' | '"' => {
                let q = c;
                out.push(c);
                i += 1;
                while i < b.len() && b[i] != q {
                    if b[i] == '\\' && i + 1 < b.len() {
                        out.push(b[i]);
                        i += 1;
                    }
                    out.push(b[i]);
                    i += 1;
                }
                if i < b.len() {
                    out.push(b[i]);
                }
                i += 1;
                continue;
            }
            '(' | '[' | '{' => depth += 1,
            ')' | ']' | '}' => depth -= 1,
            '~' => {
                out.push('+');
                i += 1;
                continue;
            }
            '|' => {
                // A filter: its name, a `(…)` argument list or a Django
                // `:arg`.
                i += 1;
                while i < b.len() && b[i] == ' ' {
                    i += 1;
                }
                let name: String = b[i..]
                    .iter()
                    .take_while(|c| c.is_alphanumeric() || **c == '_' || **c == '.')
                    .collect();
                safe |= name == "safe";
                i += name.chars().count();
                if i < b.len() && b[i] == '(' {
                    let mut d = 0;
                    while i < b.len() {
                        match b[i] {
                            '(' => d += 1,
                            ')' => {
                                d -= 1;
                                if d == 0 {
                                    i += 1;
                                    break;
                                }
                            }
                            _ => {}
                        }
                        i += 1;
                    }
                } else if i < b.len() && b[i] == ':' {
                    i += 1;
                    if i < b.len() && (b[i] == '"' || b[i] == '\'') {
                        let q = b[i];
                        i += 1;
                        while i < b.len() && b[i] != q {
                            i += 1;
                        }
                        i += 1;
                    } else {
                        while i < b.len() && !matches!(b[i], ' ' | '|' | ')' | ']' | ',')
                        {
                            i += 1;
                        }
                    }
                }
                continue;
            }
            _ => {}
        }
        let _ = depth;
        out.push(c);
        i += 1;
    }
    (tests_to_none(&out), safe)
}

/// `x is defined`, `x is not none`, `x is divisibleby(3)` → `x is None`.
fn tests_to_none(e: &str) -> String {
    let mut out = String::new();
    let mut rest = e;
    while let Some(p) = rest.find(" is ") {
        out.push_str(&rest[..p]);
        out.push_str(" is None");
        let mut r = rest[p + 4..].trim_start();
        if let Some(x) = r.strip_prefix("not ") {
            r = x.trim_start();
        }
        let name_len = r
            .find(|c: char| !(c.is_alphanumeric() || c == '_'))
            .unwrap_or(r.len());
        r = &r[name_len..];
        if r.starts_with('(') {
            let mut d = 0;
            let mut end = r.len();
            for (k, ch) in r.char_indices() {
                match ch {
                    '(' => d += 1,
                    ')' => {
                        d -= 1;
                        if d == 0 {
                            end = k + 1;
                            break;
                        }
                    }
                    _ => {}
                }
            }
            r = &r[end..];
        }
        rest = r;
    }
    out.push_str(rest);
    out
}

/// Split at top-level commas.
fn split_commas(s: &str) -> Vec<&str> {
    let mut out = Vec::new();
    let mut depth = 0;
    let mut start = 0;
    let mut quote: Option<char> = None;
    for (i, c) in s.char_indices() {
        match (quote, c) {
            (Some(q), c) if c == q => quote = None,
            (Some(_), _) => {}
            (None, '\'' | '"') => quote = Some(c),
            (None, '(' | '[' | '{') => depth += 1,
            (None, ')' | ']' | '}') => depth -= 1,
            (None, ',') if depth == 0 => {
                out.push(&s[start..i]);
                start = i + 1;
            }
            _ => {}
        }
    }
    out.push(&s[start..]);
    out
}

/// What a statement tag writes: Python code, a macro opening or closing.
enum Piece {
    Code(String),
    Open(String),
    Close,
}

fn statement(s: &str) -> Option<Piece> {
    let (word, rest) = s.split_once(' ').unwrap_or((s, ""));
    let rest = rest.trim();
    let e = |x: &str| python_expr(x).0.trim().to_string();
    Some(match word {
        "if" | "elif" => Piece::Code(format!("_ = ({})", e(rest))),
        "for" => {
            let (target, iter) = rest.split_once(" in ")?;
            // `for x in xs if cond`, `… recursive`.
            let iter = iter.trim_end_matches(" recursive");
            let iter = match iter.find(" if ") {
                Some(p) => &iter[..p],
                None => iter,
            };
            Piece::Code(format!("for {} in {}: pass", target.trim(), e(iter)))
        }
        "set" if rest.contains('=') => {
            let (l, r) = rest.split_once('=')?;
            Piece::Code(format!("{} = {}", l.trim(), e(r)))
        }
        "with" => Piece::Code(
            split_commas(rest)
                .iter()
                .filter_map(|a| a.split_once('='))
                .map(|(l, r)| format!("{} = {}", l.trim(), e(r)))
                .collect::<Vec<_>>()
                .join("; "),
        ),
        "call" => {
            // `call m(a)` / `call(x) m(a)`.
            let r = if rest.starts_with('(') {
                let close = rest.find(')')?;
                rest[close + 1..].trim()
            } else {
                rest
            };
            Piece::Code(format!("_ = {}", e(r)))
        }
        "macro" => Piece::Open(format!("def {}:", rest.trim())),
        "endmacro" => Piece::Close,
        _ => return None,
    })
}

/// The template's Python, line for line, and its unencoded lines.
pub fn convert(path: &Path, src: &[u8]) -> (Vec<u8>, Vec<u32>) {
    let lines = src.iter().filter(|b| **b == b'\n').count() + 1;
    // Per line: (indent depth at its start, code pieces).
    let mut code: Vec<Vec<String>> = vec![Vec::new(); lines + 1];
    let mut indent: Vec<usize> = vec![usize::MAX; lines + 1];
    let mut unencoded: Vec<u32> = Vec::new();
    let mut depth = 0usize;
    // Macros opened (true) or ignored (false, on line 1).
    let mut macros: Vec<bool> = Vec::new();
    let mut autoescape_off: Vec<bool> = Vec::new();
    for (line, tag) in tags(src) {
        let l = line as usize;
        if indent[l] == usize::MAX {
            indent[l] = depth;
        }
        match tag {
            Tag::Expr(x) => {
                let (py, safe) = python_expr(&x);
                if safe || x.contains("Markup(") || autoescape_off.last() == Some(&true) {
                    unencoded.push(line);
                }
                if !py.trim().is_empty() {
                    code[l].push(format!("_ = ({})", py.trim()));
                }
            }
            Tag::Stmt(s) => {
                let word = s.split_whitespace().next().unwrap_or("");
                match word {
                    "autoescape" => autoescape_off.push(s.contains("false")),
                    "endautoescape" => {
                        autoescape_off.pop();
                    }
                    _ => {}
                }
                match statement(&s) {
                    Some(Piece::Code(c)) if !c.is_empty() => code[l].push(c),
                    Some(Piece::Open(header)) => {
                        if l == 1 {
                            macros.push(false);
                        } else {
                            // Code written before the macro on its line
                            // cannot precede a `def`.
                            code[l].clear();
                            code[l].push(header);
                            macros.push(true);
                            depth += 1;
                        }
                    }
                    Some(Piece::Close) => {
                        let closes_macro = macros.pop() == Some(true);
                        if closes_macro {
                            code[l].push("pass".into());
                            depth = depth.saturating_sub(1);
                        }
                    }
                    _ => {}
                }
            }
        }
    }
    // Write it out: line 1 is the header.
    let mut out = String::new();
    let line1: Vec<String> = code[1]
        .iter()
        .filter_map(|c| c.strip_prefix("_ = ").map(str::to_string))
        .collect();
    out.push_str(&format!("def {}(", function_name(path)));
    if !line1.is_empty() {
        out.push_str(&format!("_=({},)", line1.join(", ")));
    }
    out.push_str("):");
    let mut cur = 0usize;
    for (l, pieces) in code.iter().enumerate().take(lines + 1).skip(2) {
        out.push('\n');
        if indent[l] != usize::MAX {
            cur = indent[l];
        }
        if pieces.is_empty() {
            continue;
        }
        let pad = "    ".repeat(cur + 1);
        // A macro header and the rest of its line: `def m(): …` inline
        // when it closes there too.
        if pieces[0].starts_with("def ") {
            if pieces.last().is_some_and(|p| p == "pass") && pieces.len() > 1 {
                out.push_str(&format!("{pad}{} {}", pieces[0], pieces[1..].join("; ")));
            } else {
                out.push_str(&format!("{pad}{}", pieces[0]));
                if pieces.len() > 1 {
                    // Body code on the header's line: next indentation.
                    out.push_str(&format!(" {}", pieces[1..].join("; ")));
                }
            }
            continue;
        }
        out.push_str(&format!("{pad}{}", pieces.join("; ")));
    }
    // A template ending inside its function needs a body.
    out.push_str("\n    pass\n");
    (out.into_bytes(), unencoded)
}

pub fn to_python(path: &Path, src: &[u8]) -> Vec<u8> {
    convert(path, src).0
}

pub fn unencoded_lines(path: &Path, src: &[u8]) -> Vec<u32> {
    convert(path, src).1
}

/// The first string literal of `s`.
fn first_string(s: &str) -> Option<&str> {
    let i = s.find(['\'', '"'])?;
    let q = s[i..].chars().next()?;
    let rest = &s[i + 1..];
    Some(&rest[..rest.find(q)?])
}

/// `{% extends/include/import/from 'x' %}` in a template.
pub fn include_refs(src: &[u8]) -> Vec<ViewRef> {
    tags(src)
        .into_iter()
        .filter_map(|(line, t)| {
            let Tag::Stmt(s) = t else {
                return None;
            };
            let word = s.split_whitespace().next()?;
            if !matches!(word, "extends" | "include" | "import" | "from") {
                return None;
            }
            let name = first_string(&s)?;
            // What the tag binds: `import 'x' as m` → `alias=m`;
            // `from 'x' import a, b as c` → `names=a,b:c` (macro:local).
            let after = |kw: &str| {
                s.find(kw)
                    .map(|p| s[p + kw.len()..].trim().trim_end_matches(" with context"))
                    .map(|r| r.trim_end_matches(" without context").trim().to_string())
            };
            let bind = match word {
                "import" => after(" as ").map(|a| format!("\nalias={a}")),
                "from" => after(" import ").map(|list| {
                    let names: Vec<String> = split_commas(&list)
                        .iter()
                        .map(|n| match n.split_once(" as ") {
                            Some((m, l)) => format!("{}:{}", m.trim(), l.trim()),
                            None => n.trim().to_string(),
                        })
                        .filter(|n| !n.is_empty())
                        .collect();
                    format!("\nnames={}", names.join(","))
                }),
                _ => None,
            };
            Some(ViewRef {
                kind: INCLUDE_KIND.into(),
                name: name.to_string(),
                site_line: line,
                site_byte: 0,
                detail: format!("tag={word}{}", bind.unwrap_or_default()),
            })
        })
        .collect()
}

/// Calls that render a template by name.
const RENDER_CALLS: &[&str] = &[
    "render_template",
    "render_template_string",
    "TemplateResponse",
    "get_template",
    "select_template",
    "render_to_string",
    "render_to_response",
    "render",
];

/// Whether a name looks like a template file.
fn template_name(s: &str) -> bool {
    [".html", ".htm", ".j2", ".jinja", ".jinja2", ".xml", ".txt"]
        .iter()
        .any(|e| s.ends_with(e))
}

/// In Python source, `f('x.html', …)` for `f` in [`RENDER_CALLS`]
/// (written bare or through a receiver), as `jinja-render` view refs at
/// the call's byte.
pub fn render_refs(src: &[u8]) -> Vec<ViewRef> {
    let text = String::from_utf8_lossy(src);
    let mut out = Vec::new();
    for verb in RENDER_CALLS {
        let pat = format!("{verb}(");
        let mut from = 0;
        while let Some(p) = text[from..].find(&pat).map(|p| p + from) {
            from = p + pat.len();
            if p > 0
                && text[..p]
                    .chars()
                    .next_back()
                    .is_some_and(|c| c.is_alphanumeric() || c == '_')
            {
                continue;
            }
            // The first string argument, before the call's first `)`.
            let args = &text[from..];
            let close = args.find(')').unwrap_or(args.len());
            let Some(name) = first_string(&args[..close]) else {
                continue;
            };
            if !template_name(name) {
                continue;
            }
            out.push(ViewRef {
                kind: RENDER_KIND.into(),
                name: name.to_string(),
                site_line: text[..p].matches('\n').count() as u32 + 1,
                site_byte: p as u32,
                detail: String::new(),
            });
        }
    }
    out.sort_by_key(|v| v.site_byte);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn templates_become_python_line_for_line() {
        let src = "{% extends 'base.html' %}\n\
                   {% import 'forms.html' as forms %}\n\
                   {% macro field(f, label='x') %}\n\
                   \x20 <p>{{ f.label|e }} {{ render(f)|safe }}</p>\n\
                   {% endmacro %}\n\
                   {% for u in users if u.active %}\n\
                   \x20 {{ field(u.form) }} {{ u.name ~ '!' }}\n\
                   {% if u is defined and u.admin %}{{ url_for('admin', id=u.id)|default('x') }}{% endif %}\n\
                   {% endfor %}\n\
                   {% set total = count(users) %}{# note #}\n";
        let (py, unenc) = convert(Path::new("templates/users.html"), src.as_bytes());
        let py = String::from_utf8(py).unwrap();
        let lines: Vec<&str> = py.lines().collect();
        assert_eq!(lines[0], "def Jinja_users_html():");
        assert_eq!(lines[2], "    def field(f, label='x'):");
        assert_eq!(lines[3], "        _ = (f.label); _ = (render(f))");
        assert_eq!(lines[4], "        pass");
        assert_eq!(lines[5], "    for u in users: pass");
        assert_eq!(lines[6], "    _ = (field(u.form)); _ = (u.name + '!')");
        assert_eq!(
            lines[7],
            "    _ = (u is None and u.admin); _ = (url_for('admin', id=u.id))"
        );
        assert_eq!(lines[9], "    total = count(users)");
        assert_eq!(py.matches('\n').count(), src.matches('\n').count() + 2);
        assert_eq!(unenc, [4]);
        let inc = include_refs(src.as_bytes());
        assert_eq!(inc.len(), 2);
        assert_eq!(inc[1].name, "forms.html");
        assert_eq!(inc[1].detail, "tag=import\nalias=forms");
        let f = include_refs(b"{% from 'm.html' import a, b as c with context %}");
        assert_eq!(f[0].detail, "tag=from\nnames=a,b:c");
        let r =
            render_refs(b"def v():\n    return render_template('users.html', users=u)\n");
        assert_eq!(r.len(), 1);
        assert_eq!((r[0].name.as_str(), r[0].site_line), ("users.html", 2));
        assert!(is_candidate_path(Path::new("app/templates/a/b.html")));
        assert!(!is_candidate_path(Path::new("app/static/b.html")));
    }

    #[test]
    fn line_one_expressions_are_the_header_default() {
        let (py, _) = convert(Path::new("t.j2"), b"{{ greet(name) }}\nHi\n");
        assert_eq!(
            String::from_utf8(py).unwrap(),
            "def Jinja_t_j2(_=((greet(name)),)):\n\n\n    pass\n"
        );
    }
}
