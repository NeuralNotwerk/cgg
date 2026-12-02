//! ERB templates (`.erb`, `.rhtml`) read as Ruby, line for line.
//!
//! [`convert`] turns a template into a class `Erb_<stem>` whose method
//! [`VIEW_METHOD`] holds the template's Ruby: the code of each `<% … %>`
//! tag and the expression of each `<%= … %>` / `<%== … %>` tag, written
//! where the tag stands and ended with `;` so tags sharing a line stay
//! separate statements. ERB writes its own `end`s (`<% end %>`), so the
//! blocks need no closing here. Text, `<%# … %>` comments and `<%%`
//! literals are blank, so each piece of Ruby keeps its line and column.
//!
//! The unencoded lines are those a `<%== … %>` tag, `raw(…)` or
//! `.html_safe` writes on.

use std::path::Path;

/// The method a template's code runs in (shared with HAML views).
pub const VIEW_METHOD: &str = cgg_core::HAML_VIEW_METHOD;

/// Class name prefix of an ERB template.
pub const CLASS_PREFIX: &str = cgg_core::ERB_CLASS_PREFIX;

pub fn is_erb(path: &Path) -> bool {
    matches!(
        path.extension().and_then(|e| e.to_str()),
        Some("erb" | "rhtml")
    )
}

/// `Erb_<stem>`: `_form.html.erb` → `Erb__form_html`.
pub fn class_name(path: &Path) -> String {
    let name = path.file_name().and_then(|s| s.to_str()).unwrap_or("view");
    let stem = name
        .strip_suffix(".erb")
        .or_else(|| name.strip_suffix(".rhtml"))
        .unwrap_or(name);
    let s: String = stem
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() { c } else { '_' })
        .collect();
    format!("{CLASS_PREFIX}{s}")
}

fn raw(code: &str) -> bool {
    code.contains("raw(") || code.contains("raw ") || code.contains(".html_safe")
}

pub(crate) fn line_of(src: &[u8], at: usize) -> u32 {
    src[..at].iter().filter(|b| **b == b'\n').count() as u32 + 1
}

/// Keep only the newlines of `s` (blanking text and comments).
pub(crate) fn blank(out: &mut Vec<u8>, s: &[u8]) {
    out.extend(s.iter().map(|b| if *b == b'\n' { b'\n' } else { b' ' }));
}

/// A piece of code in a template: its source span (`start..end`, the whole
/// tag or interpolation), where its code starts (`code_at`) and ends in the
/// source (`code_end`), the code to write there, and whether it writes
/// unescaped output. The template rewrites share it (`crate::eex`).
#[derive(Debug, Clone)]
pub(crate) struct Piece {
    pub start: usize,
    pub code_at: usize,
    pub code_end: usize,
    pub end: usize,
    pub code: Vec<u8>,
    pub unescaped: bool,
}

/// The `<% … %>` tags of an ERB/EEx template, as pieces: `<%= %>`,
/// `<%== %>` (unescaped), `<%- -%>` trims, `<% %>`. Comments (`<%# %>`,
/// `<%!-- --%>`, code starting `#`) and `<%%` literals give no piece.
/// `raw` says whether a tag's code writes unescaped output.
pub(crate) fn tag_pieces(src: &[u8], raw: fn(&str) -> bool) -> Vec<Piece> {
    let mut out = Vec::new();
    let mut i = 0;
    while let Some(open) = find(src, i, b"<%") {
        // `<%%` is a literal `<%` in the output.
        if src.get(open + 2) == Some(&b'%') {
            i = open + 3;
            continue;
        }
        // `<%!-- … --%>` (HEEx) may hold `%>`.
        if src[open..].starts_with(b"<%!--") {
            match find(src, open + 5, b"--%>") {
                Some(c) => {
                    i = c + 4;
                    continue;
                }
                None => break,
            }
        }
        let Some(close) = find(src, open + 2, b"%>") else {
            break;
        };
        i = close + 2;
        // Tag marker and trim modifiers: `<%=`, `<%==`, `<%-`, `<%#`,
        // closing `-%>` / `=%>`.
        let mut start = open + 2;
        let mut kind = b' ';
        match src.get(start) {
            Some(b'=') => {
                kind = b'=';
                start += 1;
                if src.get(start) == Some(&b'=') {
                    kind = b'!';
                    start += 1;
                }
            }
            Some(b'#' | b'!') => continue,
            Some(b'-') => start += 1,
            _ => {}
        }
        let mut end = close;
        if end > start && matches!(src[end - 1], b'-' | b'=') {
            end -= 1;
        }
        let code = &src[start..end];
        let text = String::from_utf8_lossy(code);
        if text.trim_start().starts_with('#') {
            continue;
        }
        out.push(Piece {
            start: open,
            code_at: start,
            code_end: end,
            end: close + 2,
            code: code.to_vec(),
            unescaped: kind == b'!' || raw(&text),
        });
    }
    out
}

/// The template's code: each piece written where it stands and ended with
/// `;`, every other byte blank but newlines, so each line keeps its number.
/// Pieces must be in source order and not overlap. Returns the body and
/// the (1-based, deduplicated) lines that write unescaped output.
/// `elixir` picks the separator rule: Ruby ends every piece with `;` (an
/// `if x` before an `else` on the same line needs it), while Elixir's
/// grammar rejects `x -> ;` and `g() ; end`.
pub(crate) fn assemble(
    src: &[u8],
    pieces: &[Piece],
    elixir: bool,
) -> (Vec<u8>, Vec<u32>) {
    let mut body: Vec<u8> = Vec::with_capacity(src.len() + 16);
    let mut unescaped: Vec<u32> = Vec::new();
    let mut i = 0;
    for (k, p) in pieces.iter().enumerate() {
        if p.start < i {
            continue;
        }
        blank(&mut body, &src[i..p.code_at]);
        body.extend_from_slice(&p.code);
        // A written call standing for source over several lines keeps them.
        let lost = src[p.code_at..p.code_end]
            .iter()
            .filter(|b| **b == b'\n')
            .count()
            .saturating_sub(p.code.iter().filter(|b| **b == b'\n').count());
        body.extend(std::iter::repeat_n(b'\n', lost));
        if p.unescaped {
            unescaped.push(line_of(src, p.code_at));
        }
        // `;` then blanks, so a next piece on the same line is a new
        // statement; never after an opening (`do`, `->`, `else`, `fn`, `(`,
        // `,`), whose body follows, or before a closing (`end`, `else`, a
        // clause head): an Elixir `x -> ;` or `g() ; end` does not parse.
        let next = pieces[k + 1..].iter().find(|n| n.start >= p.end);
        let same_line = next.is_some_and(|n| !src[p.end..n.code_at].contains(&b'\n'));
        if !elixir
            || (same_line
                && !opens_block(&p.code)
                && !next.is_some_and(|n| closes_block(&n.code)))
        {
            body.push(b';');
        }
        blank(&mut body, &src[p.code_end..p.end]);
        i = p.end;
    }
    blank(&mut body, &src[i..]);
    unescaped.dedup();
    (body, unescaped)
}

/// Whether `code` ends by opening a block or clause whose body follows.
fn opens_block(code: &[u8]) -> bool {
    let s = String::from_utf8_lossy(code);
    let s = s.trim_end();
    s.ends_with("->")
        || s.ends_with(['(', '[', '{', ','])
        || ["do", "else", "fn"].iter().any(|w| {
            s.strip_suffix(w)
                .is_some_and(|h| h.is_empty() || h.ends_with([' ', '\t', '\n', ')', ';']))
        })
}

/// Whether `code` starts by closing a block or clause (`end`, `else`, …,
/// or a clause head `pattern ->`).
pub(crate) fn closes_block(code: &[u8]) -> bool {
    let s = String::from_utf8_lossy(code);
    let s = s.trim();
    let word = s
        .split(|c: char| !(c.is_alphanumeric() || c == '_'))
        .next()
        .unwrap_or("");
    matches!(
        word,
        "end"
            | "else"
            | "elsif"
            | "when"
            | "in"
            | "after"
            | "rescue"
            | "catch"
            | "ensure"
    ) || s.ends_with("->")
}

/// The template's Ruby (see the module docs), and the lines (1-based) that
/// write unescaped HTML.
pub fn convert(path: &Path, src: &[u8]) -> (Vec<u8>, Vec<u32>) {
    let src = src.strip_prefix(b"\xEF\xBB\xBF").unwrap_or(src);
    let (body, unescaped) = assemble(src, &tag_pieces(src, raw), false);
    let mut out = format!("class {}; def {VIEW_METHOD}; ", class_name(path)).into_bytes();
    out.extend_from_slice(&body);
    out.extend_from_slice(b"\nend; end\n");
    (out, unescaped)
}

pub(crate) fn find(hay: &[u8], from: usize, needle: &[u8]) -> Option<usize> {
    hay.get(from..)?
        .windows(needle.len())
        .position(|w| w == needle)
        .map(|p| p + from)
}

/// The `view_refs` kind of a partial a view renders.
pub const RENDER_KIND: &str = "rails-render";

/// The partials a view's Ruby (an ERB or HAML view after conversion)
/// renders by literal name: `render 'shared/nav'`, `render "row", x: 1`,
/// `render partial: 'form'`, `render(:partial => "form")`. `name` is the
/// partial as written; offsets are in the converted Ruby, which is what the
/// view's callables are measured in. A name holding `#{` is not read.
pub fn render_refs(ruby: &[u8]) -> Vec<cgg_core::ViewRef> {
    let mut out = Vec::new();
    let word = b"render";
    let mut i = 0;
    while let Some(at) = find(ruby, i, word) {
        i = at + word.len();
        let before_ok = at == 0
            || !(ruby[at - 1].is_ascii_alphanumeric()
                || matches!(ruby[at - 1], b'_' | b'.' | b':' | b'@'));
        let after_ok = ruby.get(i).is_some_and(|b| matches!(b, b' ' | b'('));
        if !before_ok || !after_ok {
            continue;
        }
        let mut j = i;
        let skip_ws = |j: &mut usize| {
            while ruby
                .get(*j)
                .is_some_and(|b| matches!(b, b' ' | b'\t' | b'('))
            {
                *j += 1;
            }
        };
        skip_ws(&mut j);
        for key in [&b"partial:"[..], &b":partial =>"[..], &b":partial=>"[..]] {
            if ruby[j..].starts_with(key) {
                j += key.len();
                skip_ws(&mut j);
                break;
            }
        }
        let Some(&q) = ruby.get(j).filter(|b| matches!(b, b'\'' | b'"')) else {
            continue;
        };
        let Some(end) = ruby[j + 1..].iter().position(|b| *b == q || *b == b'\n') else {
            continue;
        };
        if ruby[j + 1 + end] != q {
            continue;
        }
        let name = String::from_utf8_lossy(&ruby[j + 1..j + 1 + end]).to_string();
        if name.is_empty() || name.contains("#{") || name.contains(' ') {
            continue;
        }
        out.push(cgg_core::ViewRef {
            kind: RENDER_KIND.into(),
            name,
            site_line: line_of(ruby, at),
            site_byte: at as u32,
            detail: String::new(),
        });
    }
    out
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

    /// The Ruby with runs of spaces collapsed, so `x %>` reads `x ;`.
    fn rb(src: &str) -> String {
        let s = String::from_utf8(to_ruby(Path::new("_form.html.erb"), src.as_bytes()))
            .unwrap();
        s.lines()
            .map(|l| l.split_whitespace().collect::<Vec<_>>().join(" "))
            .collect::<Vec<_>>()
            .join("\n")
    }

    #[test]
    fn tags_keep_their_lines() {
        let src = "<h1><%= title %></h1>\n\
                   <% @posts.each do |p| %>\n\
                   \x20 <li><%= link_to p.name, p %> <%== p.body %></li>\n\
                   <%# a comment %>\n\
                   <% end %>\n";
        let out = rb(src);
        let lines: Vec<&str> = out.lines().collect();
        assert!(
            lines[0].starts_with("class Erb__form_html; def _render_template;"),
            "{out}"
        );
        assert!(lines[0].ends_with(" title ;"), "{out}");
        assert!(lines[1].contains("@posts.each do |p| ;"), "{out}");
        assert!(lines[2].contains("link_to p.name, p ; p.body ;"), "{out}");

        assert!(!lines[3].contains("comment"), "{out}");
        assert!(lines[4].trim() == "end ;", "{out}");
        assert_eq!(
            out.split('\n').count(),
            src.split('\n').count() + 1,
            "{out}"
        );
        assert_eq!(unencoded_lines(Path::new("x.erb"), src.as_bytes()), vec![3]);
    }

    #[test]
    fn trim_markers_literals_and_raw() {
        let src = "<%- if x -%>\n<%%= not code %>\n<%= raw(y) %>\n<%= z.html_safe =%>\n<% end -%>\n<%# trailing";
        let out = rb(src);
        let lines: Vec<&str> = out.lines().collect();
        assert!(lines[0].ends_with(" if x ;"), "{out}");
        assert!(!lines[1].contains("not"), "{out}");
        assert!(lines[2].ends_with("raw(y) ;"), "{out}");
        assert!(lines[3].ends_with("z.html_safe ;"), "{out}");
        assert_eq!(
            unencoded_lines(Path::new("x.erb"), src.as_bytes()),
            vec![3, 4]
        );
    }

    #[test]
    fn multi_line_tags_and_comment_code() {
        let src = "<%= form_with model: @m,\n      url: x do |f| %>\n<% # note %><%= f.submit %>\n<% end %>\n";
        let out = rb(src);
        let lines: Vec<&str> = out.lines().collect();
        assert!(lines[1].contains("url: x do |f| ;"), "{out}");
        assert!(!lines[2].contains("note"), "{out}");
        assert!(lines[2].contains("f.submit ;"), "{out}");
    }

    /// `if x` before an `else` on the same line needs its `;` in Ruby.
    #[test]
    fn same_line_conditionals_parse() {
        let src = "<% if a %>A<% elsif b %>B<% else %>C<% end %>\n";
        let out = to_ruby(Path::new("x.erb"), src.as_bytes());
        let mut parser = tree_sitter::Parser::new();
        parser
            .set_language(&tree_sitter_ruby::LANGUAGE.into())
            .unwrap();
        let tree = parser.parse(&out, None).unwrap();
        assert!(
            !tree.root_node().has_error(),
            "{}",
            String::from_utf8_lossy(&out)
        );
    }

    #[test]
    fn partials_rendered_by_name() {
        let ruby = b"x; render 'shared/nav'; render(partial: \"form\", locals: {}); render @posts; render \"row_#{i}\"; prerender 'no'; obj.render 'no'\nrender :partial => 'old'";
        let names: Vec<String> = render_refs(ruby).into_iter().map(|v| v.name).collect();
        assert_eq!(names, vec!["shared/nav", "form", "old"]);
    }

    /// Parse census: `ERB_CENSUS=dir cargo test -p cgg-lang erb::tests::census
    /// -- --ignored --nocapture` converts every `.erb` under `dir` and prints
    /// the files whose Ruby has a parse error, with the first error line.
    #[test]
    #[ignore]
    fn census() {
        let root = std::env::var("ERB_CENSUS").unwrap();
        let mut parser = tree_sitter::Parser::new();
        parser
            .set_language(&tree_sitter_ruby::LANGUAGE.into())
            .unwrap();
        let (mut total, mut bad) = (0, 0);
        let mut stack = vec![std::path::PathBuf::from(root)];
        while let Some(d) = stack.pop() {
            let Ok(rd) = std::fs::read_dir(&d) else {
                continue;
            };
            for e in rd.flatten() {
                let p = e.path();
                if p.is_dir() {
                    if !p.ends_with("node_modules") && !p.ends_with(".git") {
                        stack.push(p);
                    }
                    continue;
                }
                if !is_erb(&p) {
                    continue;
                }
                total += 1;
                let src = std::fs::read(&p).unwrap();
                let out = to_ruby(&p, &src);
                let tree = parser.parse(&out, None).unwrap();
                if tree.root_node().has_error() {
                    bad += 1;
                    let text = String::from_utf8_lossy(&out).to_string();
                    let mut nodes = vec![tree.root_node()];
                    // The smallest error node, with its text.
                    let mut first: Option<(usize, usize, usize, usize)> = None;
                    while let Some(n) = nodes.pop() {
                        if n.is_error() || n.is_missing() {
                            let size = n.end_byte() - n.start_byte();
                            if first.is_none_or(|(s, ..)| size < s) {
                                first = Some((
                                    size,
                                    n.start_position().row,
                                    n.start_byte(),
                                    n.end_byte(),
                                ));
                            }
                        }
                        let mut c = n.walk();
                        nodes.extend(n.children(&mut c));
                    }
                    let (_, r, sb, eb) = first.unwrap_or((0, 0, 0, 0));
                    println!(
                        "  node {:?}",
                        String::from_utf8_lossy(&out[sb..eb.min(sb + 200)])
                    );
                    println!(
                        "BAD {}:{} | {}",
                        p.display(),
                        r + 1,
                        text.lines().nth(r).unwrap_or("").trim()
                    );
                }
            }
        }
        println!("census: {bad} of {total} templates have parse errors");
    }
}
