//! HAML views (`.haml`) read as Ruby, line for line.
//!
//! [`to_ruby`] turns a view into a class `Haml_<stem>` whose method
//! [`VIEW_METHOD`] holds the view's Ruby: `- code` lines, the expressions
//! of `=`, `!=`, `&=` and `~` (alone or after a tag), a tag's `{…}`
//! attribute hash and `[…]` object reference, and every `#{…}` in text.
//! HAML closes blocks by indentation, so the rewrite writes Ruby's `end`
//! where a block's body dedents. Comments (`-#`, `/`) and filter bodies
//! (`:javascript`, …; `#{…}` kept) are blank. Every other line is blank
//! too, so each piece of Ruby keeps its line.
//!
//! [`unencoded_lines`] lists the lines that write HTML unescaped: `!=`,
//! and `raw(…)` / `.html_safe` in code.

use std::path::Path;

/// The method a view's code runs in.
pub const VIEW_METHOD: &str = cgg_core::HAML_VIEW_METHOD;

/// Class name prefix of a view.
pub const CLASS_PREFIX: &str = cgg_core::HAML_CLASS_PREFIX;

/// Rails mixes every helper module of the application into its views
/// (HAML and ERB alike)
/// (`include_all_helpers`, the default): give each view class the modules
/// Ruby files under a `helpers/` directory declare (named `…Helper`) as
/// bases, so a view's bare `person_image_link(…)` reaches
/// `PeopleHelper::person_image_link` through its ancestry.
pub fn settle_helpers(facts: &mut [&mut cgg_core::FileFacts]) {
    let mut helpers: std::collections::BTreeSet<String> =
        std::collections::BTreeSet::new();
    for f in facts.iter() {
        // Below the root: a `helpers/` directory the tree sits in is not
        // the tree's.
        let path = f.path_below_root().replace('\\', "/");
        if !path.ends_with(".rb")
            || !(path.contains("/helpers/") || path.starts_with("helpers/"))
        {
            continue;
        }
        for d in &f.definitions {
            if let Some((owner, _)) = d.qualified_name.rsplit_once("::")
                && owner
                    .rsplit("::")
                    .next()
                    .is_some_and(|o| o.ends_with("Helper"))
            {
                helpers.insert(owner.to_string());
            }
        }
    }
    if helpers.is_empty() {
        return;
    }
    let helpers: Vec<String> = helpers.into_iter().collect();
    for f in facts.iter_mut() {
        if !is_haml(&f.path) && !crate::erb::is_erb(&f.path) {
            continue;
        }
        for d in f
            .definitions
            .iter_mut()
            .filter(|d| cgg_core::is_ruby_view_class(&d.qualified_name))
        {
            for h in &helpers {
                if !d.base_types.contains(h) {
                    d.base_types.push(h.clone());
                }
            }
        }
        for c in f
            .classes
            .iter_mut()
            .filter(|c| cgg_core::is_ruby_view_class(&c.class_qn))
        {
            for h in &helpers {
                if !c.base_types.contains(h) {
                    c.base_types.push(h.clone());
                }
            }
        }
    }
}

pub fn is_haml(path: &Path) -> bool {
    path.extension().and_then(|e| e.to_str()) == Some("haml")
}

/// `Haml_<stem>`: `_show.mobile.haml` → `Haml__show_mobile`.
pub fn class_name(path: &Path) -> String {
    let name = path.file_name().and_then(|s| s.to_str()).unwrap_or("view");
    let stem = name.strip_suffix(".haml").unwrap_or(name);
    let s: String = stem
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() { c } else { '_' })
        .collect();
    format!("{CLASS_PREFIX}{s}")
}

/// Keywords whose `- …` line opens a block HAML closes by dedent.
const OPENERS: &[&str] = &["if", "unless", "case", "while", "until", "for", "begin"];

/// Clauses that continue the block above at the same indent.
const CLAUSES: &[&str] = &["else", "elsif", "when", "in", "rescue", "ensure"];

fn first_word(s: &str) -> &str {
    let end = s
        .find(|c: char| !(c.is_ascii_alphanumeric() || c == '_'))
        .unwrap_or(s.len());
    &s[..end]
}

/// Whether Ruby code opens a block: `… do`, `… do |x|`, or a leading
/// `if`/`unless`/`case`/….
fn opens_block(code: &str) -> bool {
    let c = strip_comment(code).trim_end();
    if OPENERS.contains(&first_word(c.trim_start())) {
        return true;
    }
    if c.ends_with(" do") || c == "do" {
        return true;
    }
    // `… do |a, b|`
    if c.ends_with('|')
        && let Some(open) = c[..c.len() - 1].rfind('|')
    {
        return c[..open].trim_end().ends_with(" do") || c[..open].trim_end() == "do";
    }
    false
}

/// Code without a trailing `# comment` (outside strings).
fn strip_comment(code: &str) -> &str {
    let b = code.as_bytes();
    let mut q: Option<u8> = None;
    let mut i = 0;
    while i < b.len() {
        match (q, b[i]) {
            (Some(_), b'\\') => i += 1,
            (Some(c), x) if c == x => q = None,
            (None, b'\'' | b'"') => q = Some(b[i]),
            (None, b'#') if b.get(i + 1) != Some(&b'{') => return &code[..i],
            _ => {}
        }
        i += 1;
    }
    code
}

/// The `#{…}` interpolations of text, as Ruby statements.
fn interpolations(text: &str) -> String {
    let mut out = String::new();
    let mut rest = text;
    while let Some(i) = rest.find("#{") {
        let body = &rest[i + 2..];
        let mut depth = 1;
        let mut end = None;
        for (k, c) in body.char_indices() {
            match c {
                '{' => depth += 1,
                '}' => {
                    depth -= 1;
                    if depth == 0 {
                        end = Some(k);
                        break;
                    }
                }
                _ => {}
            }
        }
        let Some(e) = end else { break };
        let inner = body[..e].trim();
        if !inner.is_empty() {
            out.push_str("_ = (");
            out.push_str(inner);
            out.push_str("); ");
        }
        rest = &body[e + 1..];
    }
    out
}

/// The end of a balanced group opening at `open` (`{`, `(`, `[`) in `s`,
/// skipping strings; `None` when it does not close on this text.
fn group_end(s: &str, open: usize) -> Option<usize> {
    let b = s.as_bytes();
    let (o, c) = match b[open] {
        b'{' => (b'{', b'}'),
        b'(' => (b'(', b')'),
        _ => (b'[', b']'),
    };
    let mut depth = 0;
    let mut q: Option<u8> = None;
    let mut i = open;
    while i < b.len() {
        let x = b[i];
        match q {
            Some(_) if x == b'\\' => i += 1,
            Some(qq) if x == qq => q = None,
            Some(_) => {}
            None if x == b'\'' || x == b'"' => q = Some(x),
            None if x == o => depth += 1,
            None if x == c => {
                depth -= 1;
                if depth == 0 {
                    return Some(i);
                }
            }
            None => {}
        }
        i += 1;
    }
    None
}

/// What a line leaves open for the next.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Pending {
    None,
    /// Code ending with `,` (or `|` multiline): the next line goes on.
    Comma,
    /// An attribute hash not yet closed: (depth of `{` still open).
    Hash(i32),
}

/// Ruby statements of a tag line's remainder (after `%p`, `.a#b`): its
/// attribute hash, object reference, then `= expr` or text. Returns the
/// code, whether it writes unescaped, and what stays open.
fn tag_rest(rest: &str) -> (String, bool, Pending) {
    let mut out = String::new();
    let mut r = rest;
    loop {
        match r.as_bytes().first() {
            Some(b'{') => match group_end(r, 0) {
                Some(e) => {
                    // A hash literal, or code returning one (`{dropdown_css}`).
                    let inner = &r[1..e];
                    if inner.contains(':')
                        || inner.contains("=>")
                        || inner.trim().is_empty()
                    {
                        out.push_str("_ = ");
                        out.push_str(&r[..=e]);
                    } else {
                        out.push_str("_ = (");
                        out.push_str(inner);
                        out.push(')');
                    }
                    out.push_str("; ");
                    r = &r[e + 1..];
                }
                None => {
                    let depth = brace_depth(r);
                    out.push_str("_ = ");
                    out.push_str(r);
                    return (out, false, Pending::Hash(depth));
                }
            },
            Some(b'[') => match group_end(r, 0) {
                Some(e) => {
                    out.push_str("_ = ");
                    out.push_str(&r[..=e]);
                    out.push_str("; ");
                    r = &r[e + 1..];
                }
                None => return (out, false, Pending::None),
            },
            // HTML-style attributes: values are names or strings.
            Some(b'(') => match group_end(r, 0) {
                Some(e) => r = &r[e + 1..],
                None => return (out, false, Pending::None),
            },
            Some(b'<' | b'>' | b'/') => r = &r[1..],
            _ => break,
        }
    }
    let (code, unescaped, pending) = output(r.trim_start());
    out.push_str(&code);
    (out, unescaped, pending)
}

/// Where `s` closes a hash left `depth` deep, skipping strings.
fn close_at(s: &str, depth: i32) -> Option<usize> {
    let mut d = depth;
    let mut q: Option<char> = None;
    let mut prev = ' ';
    for (k, c) in s.char_indices() {
        match q {
            Some(qq) if c == qq && prev != '\\' => q = None,
            Some(_) => {}
            None if c == '\'' || c == '"' => q = Some(c),
            None if c == '{' => d += 1,
            None if c == '}' => {
                d -= 1;
                if d == 0 {
                    return Some(k);
                }
            }
            None => {}
        }
        prev = c;
    }
    None
}

fn brace_depth(s: &str) -> i32 {
    let mut d = 0;
    let mut q: Option<char> = None;
    let mut prev = ' ';
    for c in s.chars() {
        match q {
            Some(qq) if c == qq && prev != '\\' => q = None,
            Some(_) => {}
            None if c == '\'' || c == '"' => q = Some(c),
            None if c == '{' => d += 1,
            None if c == '}' => d -= 1,
            None => {}
        }
        prev = c;
    }
    d
}

/// `= expr`, `!= expr`, `&= expr`, `~ expr`, `== text`, or text.
fn output(s: &str) -> (String, bool, Pending) {
    let (code, unescaped) = if let Some(r) = s.strip_prefix("!=") {
        (r, true)
    } else if let Some(r) = s.strip_prefix("&=") {
        (r, false)
    } else if let Some(r) = s.strip_prefix("==") {
        return (interpolations(r), false, Pending::None);
    } else if let Some(r) = s.strip_prefix('=').or_else(|| s.strip_prefix('~')) {
        (r, false)
    } else {
        return (interpolations(s), false, Pending::None);
    };
    let code = code.trim();
    let pending = if strip_comment(code).trim_end().ends_with(',') {
        Pending::Comma
    } else {
        Pending::None
    };
    let unescaped = unescaped || raw(code);
    (code.to_string(), unescaped, pending)
}

fn raw(code: &str) -> bool {
    code.contains("raw(") || code.contains("raw ") || code.contains(".html_safe")
}

fn indent_of(line: &str) -> usize {
    line.chars()
        .take_while(|c| *c == ' ' || *c == '\t')
        .map(|c| if c == '\t' { 2 } else { 1 })
        .sum()
}

/// The view's Ruby, line for line (see the module docs), and the lines
/// (1-based) that write unescaped HTML.
pub fn convert(path: &Path, src: &[u8]) -> (Vec<u8>, Vec<u32>) {
    let text = String::from_utf8_lossy(src);
    let text = text.strip_prefix('\u{feff}').unwrap_or(&text);
    let lines: Vec<&str> = text.split('\n').collect();
    let mut out: Vec<String> = vec![String::new(); lines.len()];
    let mut unescaped: Vec<u32> = Vec::new();
    // Open blocks: their `- …`/`= …` line's indent.
    let mut blocks: Vec<usize> = Vec::new();
    // A comment or filter: lines indented deeper than this are its body.
    let mut region: Option<(usize, bool)> = None;
    let mut pending = Pending::None;
    // The indent of the statement a continuation line belongs to.
    let mut statement_indent = 0;
    for (i, raw_line) in lines.iter().enumerate() {
        let line = raw_line.trim_end_matches('\r');
        let s = line.trim_start();
        let indent = indent_of(line);
        match pending {
            Pending::Comma => {
                out[i] = s.to_string();
                if raw(s) {
                    unescaped.push(i as u32 + 1);
                }
                if !strip_comment(s).trim_end().ends_with(',') {
                    pending = Pending::None;
                    // `= form_for x, html: {…},` / `  remote: true do |f|`
                    if opens_block(s) {
                        blocks.push(statement_indent);
                    }
                }
                continue;
            }
            Pending::Hash(d) => {
                match close_at(s, d) {
                    Some(at) => {
                        let (rest, u, p) = tag_rest(&s[at + 1..]);
                        out[i] = format!("{}; {rest}", &s[..=at]);
                        pending = p;
                        if u {
                            unescaped.push(i as u32 + 1);
                        }
                    }
                    None => {
                        out[i] = s.to_string();
                        pending = Pending::Hash(d + brace_depth(s));
                    }
                }
                continue;
            }
            Pending::None => {}
        }
        if s.is_empty() {
            continue;
        }
        if let Some((ri, filter)) = region {
            if indent > ri {
                if filter {
                    out[i] = interpolations(s);
                }
                continue;
            }
            region = None;
        }
        // Close the blocks this line dedents out of; a clause (`- else`)
        // at a block's own indent continues it.
        let clause = s
            .strip_prefix('-')
            .is_some_and(|c| CLAUSES.contains(&first_word(c.trim_start())));
        let mut prefix = String::new();
        while let Some(&top) = blocks.last() {
            if indent > top || (indent == top && clause) {
                break;
            }
            blocks.pop();
            prefix.push_str("end; ");
        }
        let mut code = String::new();
        let mut opens = false;
        if s.starts_with("-#") || s.starts_with('/') {
            region = Some((indent, false));
        } else if s.starts_with(':')
            && s[1..].starts_with(|c: char| c.is_ascii_alphabetic())
        {
            region = Some((indent, true));
        } else if let Some(c) = s.strip_prefix('-') {
            let c = c.trim();
            code = c.to_string();
            opens = opens_block(c) && !clause;
            if strip_comment(c).trim_end().ends_with(',') {
                pending = Pending::Comma;
            }
            if raw(c) {
                unescaped.push(i as u32 + 1);
            }
        } else if let Some(t) = s.strip_prefix('\\') {
            code = interpolations(t);
        } else if s.starts_with(['=', '~']) || s.starts_with("!=") || s.starts_with("&=")
        {
            let (c, u, p) = output(s);
            opens = opens_block(&c);
            code = c;
            pending = p;
            if u {
                unescaped.push(i as u32 + 1);
            }
        } else if s.starts_with('%')
            || (s.starts_with(['.', '#'])
                && s[1..].starts_with(|c: char| {
                    c.is_ascii_alphanumeric() || c == '_' || c == '-'
                }))
        {
            // `%tag.class#id` then the rest.
            let name_end = s[1..]
                .find(|c: char| {
                    !(c.is_ascii_alphanumeric()
                        || matches!(c, '_' | '-' | '.' | '#' | ':' | '%'))
                })
                .map_or(s.len(), |k| k + 1);
            let (c, u, p) = tag_rest(&s[name_end..]);
            opens = opens_block(&c);
            code = c;
            pending = p;
            if u {
                unescaped.push(i as u32 + 1);
            }
        } else {
            code = interpolations(s);
        }
        if opens {
            blocks.push(indent);
        }
        statement_indent = indent;
        out[i] = format!("{prefix}{code}");
    }
    // Close what is still open, then the method and the class, on the
    // last line.
    let last = out.len() - 1;
    for _ in &blocks {
        out[last].push_str(" end;");
    }
    out[last].push_str(" end; end");
    out[0] = format!("class {}; def {VIEW_METHOD}; {}", class_name(path), out[0]);
    (out.join("\n").into_bytes(), unescaped)
}

/// [`convert`]'s Ruby alone.
pub fn to_ruby(path: &Path, src: &[u8]) -> Vec<u8> {
    convert(path, src).0
}

/// [`convert`]'s unescaped-output lines alone.
pub fn unencoded_lines(path: &Path, src: &[u8]) -> Vec<u32> {
    convert(path, src).1
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rb(src: &str) -> String {
        String::from_utf8(to_ruby(Path::new("_show.mobile.haml"), src.as_bytes()))
            .unwrap()
    }

    #[test]
    fn blocks_close_by_indentation() {
        let src = "-# a comment\n  still comment\n.reports\n  - @reports.each do |report|\n    - if report.item\n      %p= report_content(report)\n    - else\n      != t('x', person: link_to(u, path(u)))\n  %p\n    = t('done')\n";
        let out = rb(src);
        let lines: Vec<&str> = out.split('\n').collect();
        assert_eq!(lines.len(), src.split('\n').count(), "{out}");
        assert_eq!(
            lines[0], "class Haml__show_mobile; def _render_template; ",
            "{out}"
        );
        assert_eq!(lines[1], "");
        assert_eq!(lines[3], "@reports.each do |report|");
        assert_eq!(lines[5], "report_content(report)");
        assert_eq!(lines[6], "else");
        assert_eq!(lines[8], "end; end; ", "{out}");
        assert_eq!(lines[9], "t('done')");
        assert!(lines[10].ends_with(" end; end"), "{out}");
        assert_eq!(unencoded_lines(Path::new("v.haml"), src.as_bytes()), [8]);
    }

    #[test]
    fn continuations_attributes_and_text() {
        let src = ".delete\n  = link_to(raw(\"<i></i>\"), path(c),\n          method: 'delete', data: { confirm: \"#{t('.delete')}?\" })\n%a{href: user_path(u),\n   title: name(u)} Hello #{greet(u)}\n:javascript\n  var x = \"#{j(token)}\";\n%span.x[@user]\n";
        let out = rb(src);
        let lines: Vec<&str> = out.split('\n').collect();
        assert_eq!(lines[1], "link_to(raw(\"<i></i>\"), path(c),");
        assert!(lines[2].starts_with("method: 'delete'"), "{out}");
        assert_eq!(lines[3], "_ = {href: user_path(u),");
        assert_eq!(lines[4], "title: name(u)}; _ = (greet(u)); ");
        assert_eq!(lines[5], "");
        assert_eq!(lines[6], "_ = (j(token)); ");
        assert_eq!(lines[7], "_ = [@user]; ");
        assert_eq!(unencoded_lines(Path::new("v.haml"), src.as_bytes()), [2]);
    }
}

#[cfg(test)]
mod corpus {
    /// `HAML_DIR=dir cargo test -p cgg-lang haml::corpus -- --ignored --nocapture`:
    /// every `.haml` under `dir` whose Ruby has a parse error, with the
    /// first error's line.
    #[test]
    #[ignore]
    fn parse_errors() {
        let dir = std::env::var("HAML_DIR").unwrap();
        let mut stack = vec![std::path::PathBuf::from(dir)];
        let (mut n, mut bad) = (0, 0);
        while let Some(d) = stack.pop() {
            for e in std::fs::read_dir(&d).unwrap().flatten() {
                let p = e.path();
                if p.is_dir() {
                    stack.push(p);
                    continue;
                }
                if !super::is_haml(&p) {
                    continue;
                }
                n += 1;
                let out = super::to_ruby(&p, &std::fs::read(&p).unwrap());
                let mut parser = tree_sitter::Parser::new();
                parser
                    .set_language(&tree_sitter_ruby::LANGUAGE.into())
                    .unwrap();
                let tree = parser.parse(&out, None).unwrap();
                if tree.root_node().has_error() {
                    bad += 1;
                    let mut first = None;
                    let mut st = vec![tree.root_node()];
                    while let Some(x) = st.pop() {
                        if (x.is_error() || x.is_missing())
                            && first.is_none_or(|r| x.start_position().row < r)
                        {
                            first = Some(x.start_position().row);
                        }
                        let mut c = x.walk();
                        st.extend(x.children(&mut c));
                    }
                    let row = first.unwrap_or(0);
                    let text = String::from_utf8_lossy(&out);
                    println!(
                        "{}:{} | {}",
                        p.display(),
                        row + 1,
                        text.lines().nth(row).unwrap_or("").trim()
                    );
                }
            }
        }
        println!("{bad} of {n} views have parse errors");
    }
}

#[cfg(test)]
mod dump {
    /// `HAML_DUMP=f.haml cargo test -p cgg-lang haml::dump -- --ignored --nocapture`
    #[test]
    #[ignore]
    fn dump() {
        let p = std::env::var("HAML_DUMP").unwrap();
        let out = super::to_ruby(std::path::Path::new(&p), &std::fs::read(&p).unwrap());
        std::fs::write(format!("{p}.rb"), out).unwrap();
    }
}
