//! EEx, HEEx and LEEx templates (`.eex`, `.heex`, `.leex`) read as Elixir,
//! line for line.
//!
//! [`convert`] turns a template into a module `Eex_<stem>` whose function
//! [`VIEW_METHOD`]`(assigns)` holds the template's Elixir: the code of each
//! `<% … %>` / `<%= … %>` tag (shared with ERB: `crate::erb::tag_pieces`)
//! and, in HEEx, each `{…}` interpolation (in text and attribute values)
//! and each function-component tag, `<.link …>` as `link(assigns)` and
//! `<Mod.Sub.fun …>` as `Mod.Sub.fun(assigns)`. Every piece is written where
//! it stands and ended with `;`; text, comments, quoted attribute values and
//! `<script>`/`<style>` bodies are blank, so each line keeps its number.
//! The template writes its own `end`s (`<% end %>`).
//!
//! A template's calls are made in the scope of the module that renders it,
//! which the source does not write: [`settle_views`] finds that module by
//! Phoenix's conventions and gives the template its imports.
//!
//! The unencoded lines are those a `raw(…)` or `{:safe, …}` writes on.

use std::path::Path;

use crate::erb::{Piece, assemble, tag_pieces};

/// The function a template's code runs in (shared with the Ruby views).
pub const VIEW_METHOD: &str = cgg_core::HAML_VIEW_METHOD;

/// Module name prefix of an EEx template.
pub const CLASS_PREFIX: &str = cgg_core::EEX_CLASS_PREFIX;

pub fn is_eex(path: &Path) -> bool {
    matches!(
        path.extension().and_then(|e| e.to_str()),
        Some("eex" | "heex" | "leex")
    )
}

fn is_heex(path: &Path) -> bool {
    path.extension().and_then(|e| e.to_str()) == Some("heex")
}

/// `Eex_<stem>`: `show.html.heex` → `Eex_show_html`.
pub fn class_name(path: &Path) -> String {
    let name = path.file_name().and_then(|s| s.to_str()).unwrap_or("view");
    let stem = name.rsplit_once('.').map_or(name, |(s, _)| s);
    let s: String = stem
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() { c } else { '_' })
        .collect();
    format!("{CLASS_PREFIX}{s}")
}

fn raw(code: &str) -> bool {
    code.contains("raw(") || code.contains("raw ") || code.contains("{:safe")
}

/// The template's code, in order: its tags and, in HEEx, its
/// interpolations and component tags.
fn template_pieces(src: &[u8], heex: bool) -> Vec<Piece> {
    let mut pieces = tag_pieces(src, raw);
    if heex {
        let tags: Vec<(usize, usize)> = pieces.iter().map(|p| (p.start, p.end)).collect();
        pieces.extend(heex_pieces(src, &tags));
        pieces.sort_by_key(|p| p.start);
    }
    for p in &mut pieces {
        p.code = elixir_code(&p.code);
    }
    // A clause whose body is only text (`<% x -> %>` then the next head or
    // `end`) gets `nil`: the grammar wants a body.
    for k in 0..pieces.len() {
        let head = String::from_utf8_lossy(&pieces[k].code)
            .trim_end()
            .ends_with("->");
        if head
            && pieces
                .get(k + 1)
                .is_none_or(|n| crate::erb::closes_block(&n.code))
        {
            pieces[k].code.extend_from_slice(b" nil");
        }
    }
    pieces
}

/// The Elixir of a template written in a sigil (`~H`), line for line: the
/// statements a template file's function would hold.
pub(crate) fn sigil_elixir(src: &[u8], heex: bool) -> Vec<u8> {
    assemble(src, &template_pieces(src, heex), true).0
}

/// The template's Elixir (see the module docs), and the lines (1-based)
/// that write unescaped output.
pub fn convert(path: &Path, src: &[u8]) -> (Vec<u8>, Vec<u32>) {
    let src = src.strip_prefix(b"\xEF\xBB\xBF").unwrap_or(src);
    let pieces = template_pieces(src, is_heex(path));
    let (body, unescaped) = assemble(src, &pieces, true);
    let mut out = format!(
        "defmodule {} do def {VIEW_METHOD}(assigns) do ",
        class_name(path)
    )
    .into_bytes();
    out.extend_from_slice(&body);
    out.extend_from_slice(b"\nend\nend\n");
    (out, unescaped)
}

/// A template expression as Elixir the grammar reads: an assign written
/// `@name?` (valid in templates, not as a module attribute) loses its `?`,
/// and a bare generator (`:for={x <- xs}`) becomes `for x <- xs, do: nil`.
fn elixir_code(code: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(code.len());
    let mut i = 0;
    while i < code.len() {
        let b = code[i];
        out.push(b);
        i += 1;
        if b == b'"' {
            while i < code.len() && code[i] != b'"' {
                if code[i] == b'\\' && i + 1 < code.len() {
                    out.push(code[i]);
                    i += 1;
                }
                out.push(code[i]);
                i += 1;
            }
            continue;
        }
        if b == b'@'
            && code
                .get(i)
                .is_some_and(|c| c.is_ascii_lowercase() || *c == b'_')
        {
            while i < code.len() && (code[i].is_ascii_alphanumeric() || code[i] == b'_') {
                out.push(code[i]);
                i += 1;
            }
            if code.get(i) == Some(&b'?') {
                i += 1;
            }
        }
    }
    // A generator at the top level (outside brackets).
    let mut depth = 0i32;
    let mut generator = false;
    for (k, c) in out.iter().enumerate() {
        match c {
            b'(' | b'[' | b'{' => depth += 1,
            b')' | b']' | b'}' => depth -= 1,
            b'<' if depth == 0 && out.get(k + 1) == Some(&b'-') => generator = true,
            _ => {}
        }
    }
    let text = String::from_utf8_lossy(&out);
    let head = text.trim_start();
    if generator
        && !head.starts_with("for ")
        && !head.starts_with("with ")
        && !text.trim_end().ends_with("do")
    {
        let lead = &text[..text.len() - head.len()];
        let mut w = lead.as_bytes().to_vec();
        w.extend_from_slice(b"for ");
        w.extend_from_slice(head.trim_end().as_bytes());
        w.extend_from_slice(b", do: nil");
        return w;
    }
    out
}

/// The `view_refs` kind of a template a Phoenix template renders.
pub const RENDER_KIND: &str = "phoenix-render";

/// The templates an EEx template's Elixir renders by literal name in its
/// own view (`render "_form.html", f: f`, `render("show.html", assigns)`).
pub fn render_refs(elixir: &[u8]) -> Vec<cgg_core::ViewRef> {
    crate::erb::render_refs(elixir)
        .into_iter()
        .filter(|v| !v.name.contains('/'))
        .map(|mut v| {
            v.kind = RENDER_KIND.into();
            v
        })
        .collect()
}

/// [`convert`]'s Elixir alone.
pub fn to_elixir(path: &Path, src: &[u8]) -> Vec<u8> {
    convert(path, src).0
}

/// [`convert`]'s unescaped-output lines alone.
pub fn unencoded_lines(path: &Path, src: &[u8]) -> Vec<u32> {
    convert(path, src).1
}

/// The end (exclusive) of the `{…}` opening at `open`, skipping strings.
fn balanced(src: &[u8], open: usize) -> Option<usize> {
    let mut depth = 0usize;
    let mut i = open;
    while i < src.len() {
        match src[i] {
            b'{' => depth += 1,
            b'}' => {
                depth -= 1;
                if depth == 0 {
                    return Some(i + 1);
                }
            }
            b'"' => {
                i += 1;
                while i < src.len() && src[i] != b'"' {
                    if src[i] == b'\\' {
                        i += 1;
                    }
                    i += 1;
                }
            }
            _ => {}
        }
        i += 1;
    }
    None
}

fn starts_with_ci(src: &[u8], at: usize, word: &[u8]) -> bool {
    src.get(at..at + word.len())
        .is_some_and(|s| s.eq_ignore_ascii_case(word))
}

/// HEEx pieces outside the `<% %>` tags (`tags`, in order): `{…}`
/// interpolations in text and attribute values, and function-component tags.
fn heex_pieces(src: &[u8], tags: &[(usize, usize)]) -> Vec<Piece> {
    let mut out = Vec::new();
    let mut next_tag = 0;
    let mut i = 0;
    let mut in_tag = false;
    // The closing tag a `<script>`/`<style>` body runs to, once its tag ends.
    let mut raw_body: Option<&[u8]> = None;
    let mut pending_raw: Option<&[u8]> = None;
    while i < src.len() {
        while next_tag < tags.len() && tags[next_tag].1 <= i {
            next_tag += 1;
        }
        if let Some(&(s, e)) = tags.get(next_tag)
            && s <= i
        {
            i = e;
            continue;
        }
        if let Some(close) = raw_body {
            if src[i] == b'<' && starts_with_ci(src, i, close) {
                raw_body = None;
            } else {
                i += 1;
                continue;
            }
        }
        let b = src[i];
        if !in_tag {
            if src[i..].starts_with(b"<!--") {
                i = crate::erb::find(src, i + 4, b"-->").map_or(src.len(), |c| c + 3);
                continue;
            }
            if b == b'<' {
                let closing = src.get(i + 1) == Some(&b'/');
                let name_at = i + 1 + usize::from(closing);
                let name_end = src[name_at..]
                    .iter()
                    .position(|c| {
                        !(c.is_ascii_alphanumeric()
                            || matches!(c, b'_' | b'.' | b':' | b'-'))
                    })
                    .map_or(src.len(), |p| p + name_at);
                let name = &src[name_at..name_end];
                if name.is_empty()
                    || !(name[0].is_ascii_alphabetic() || matches!(name[0], b'.' | b':'))
                {
                    i += 1;
                    continue;
                }
                in_tag = true;
                if !closing {
                    let local = name[0] == b'.' && name.len() > 1;
                    let remote = name[0].is_ascii_uppercase() && name.contains(&b'.');
                    if local || remote {
                        let callee = if local { &name[1..] } else { name };
                        let mut code = callee.to_vec();
                        code.extend_from_slice(b"(assigns)");
                        let at = if local { name_at + 1 } else { name_at };
                        out.push(Piece {
                            start: i,
                            code_at: at,
                            code_end: name_end,
                            end: name_end,
                            code,
                            unescaped: false,
                        });
                    } else if name.eq_ignore_ascii_case(b"script") {
                        pending_raw = Some(b"</script");
                    } else if name.eq_ignore_ascii_case(b"style") {
                        pending_raw = Some(b"</style");
                    }
                }
                i = name_end;
                continue;
            }
        } else {
            match b {
                b'"' | b'\'' => {
                    i = src[i + 1..]
                        .iter()
                        .position(|c| *c == b)
                        .map_or(src.len(), |p| p + i + 2);
                    continue;
                }
                b'>' => {
                    in_tag = false;
                    raw_body = pending_raw.take();
                    i += 1;
                    continue;
                }
                _ => {}
            }
        }
        if b == b'{' {
            let Some(end) = balanced(src, i) else {
                break;
            };
            let code = &src[i + 1..end - 1];
            let text = String::from_utf8_lossy(code);
            if !text.trim().is_empty() {
                out.push(Piece {
                    start: i,
                    code_at: i + 1,
                    code_end: end - 1,
                    end,
                    code: code.to_vec(),
                    unescaped: raw(&text),
                });
            }
            i = end;
            continue;
        }
        i += 1;
    }
    out
}

/// The module that renders the template at `path`, by Phoenix's
/// conventions, from `modules` (each module's full name and its file):
///
/// * a LiveView or component file beside it with the template's stem
///   (`diff_live.ex` for `diff_live.html.heex`);
/// * the module of a `<x>_html.ex` beside a `<x>_html/` directory holding
///   it (Phoenix 1.7 `embed_templates`), named `…XHTML`;
/// * under a `templates/` directory (`Phoenix.View`), the view module whose
///   name ends in the template's directory path, camel-cased, plus `View`
///   (`templates/dashboard/admin/x.html.eex` → `….Dashboard.AdminView`).
pub fn owner_modules(path: &str, modules: &[(String, String)]) -> Vec<String> {
    let (dir, file) = path.rsplit_once('/').unwrap_or(("", path));
    let stem = file.split('.').next().unwrap_or(file);
    let parent_of = |p: &str| {
        p.rsplit_once('/')
            .map_or(String::new(), |(d, _)| d.to_string())
    };
    let ex_stem = |p: &str| {
        let f = p.rsplit('/').next().unwrap_or(p);
        f.strip_suffix(".ex").map(str::to_string)
    };
    let camel = |s: &str| -> String {
        s.split('_')
            .map(|w| {
                let mut c = w.chars();
                c.next()
                    .map(|f| f.to_ascii_uppercase().to_string() + c.as_str())
                    .unwrap_or_default()
            })
            .collect()
    };
    let pick = |pred: &dyn Fn(&str, &str) -> bool| -> Vec<String> {
        modules
            .iter()
            .filter(|(m, f)| pred(m, f))
            .map(|(m, _)| m.clone())
            .collect()
    };
    // Beside it, with its stem.
    let beside = pick(&|_, f| parent_of(f) == dir && ex_stem(f).as_deref() == Some(stem));
    if !beside.is_empty() {
        return beside;
    }
    // `foo_html/x.heex` beside `foo_html.ex`.
    let dir_name = dir.rsplit('/').next().unwrap_or(dir);
    let up = parent_of(dir);
    let embed = pick(&|m, f| {
        parent_of(f) == up
            && ex_stem(f).as_deref() == Some(dir_name)
            && m.rsplit('.')
                .next()
                .is_some_and(|l| l.eq_ignore_ascii_case(&camel(dir_name)))
    });
    if !embed.is_empty() {
        return embed;
    }
    // `templates/a/b/x.eex` → `….A.BView`.
    let Some(at) = dir
        .find("templates/")
        .filter(|at| *at == 0 || dir.as_bytes()[at - 1] == b'/')
    else {
        return Vec::new();
    };
    let rel = &dir[at + "templates/".len()..];
    if rel.is_empty() {
        return Vec::new();
    }
    let mut want: Vec<String> = rel.split('/').map(camel).collect();
    if let Some(last) = want.last_mut() {
        last.push_str("View");
    }
    let suffix = want.join(".");
    // Acronyms are written as the author pleases (`APIView`, `ApiView`).
    let suffix = suffix.to_ascii_lowercase();
    pick(&|m, _| {
        let m = m.to_ascii_lowercase();
        m == suffix || m.ends_with(&format!(".{suffix}"))
    })
}

/// Give every template the scope of the module that renders it
/// ([`owner_modules`]): an `import` of that module, the imports and aliases
/// of the module's file, and those of each module that file `use`s (the
/// `use MyAppWeb, :html` that `__using__` turns into imports), one hop.
pub fn settle_views(facts: &mut [&mut cgg_core::FileFacts]) {
    use cgg_core::ImportRecord;
    if !facts.iter().any(|f| is_eex(&f.path)) {
        return;
    }
    let below_root = |f: &cgg_core::FileFacts| f.path_below_root().replace('\\', "/");
    let mut modules: Vec<(String, String)> = Vec::new();
    let mut file_of: std::collections::BTreeMap<String, usize> = Default::default();
    for (i, f) in facts.iter().enumerate() {
        if f.language != "elixir" || is_eex(&f.path) {
            continue;
        }
        for imp in f.imports.iter().filter(|r| r.kind == "elixir-module") {
            // Below the root: a `templates/` directory the tree sits in
            // is not the tree's.
            modules.push((imp.path.clone(), below_root(f)));
            file_of.entry(imp.path.clone()).or_insert(i);
        }
    }
    let scope_of = |i: usize| -> Vec<ImportRecord> {
        facts[i]
            .imports
            .iter()
            .filter(|r| matches!(r.kind.as_str(), "import" | "alias" | "use"))
            .cloned()
            .collect()
    };
    let mut adds: Vec<(usize, Vec<ImportRecord>)> = Vec::new();
    for (i, f) in facts.iter().enumerate() {
        if !is_eex(&f.path) {
            continue;
        }
        let mut add: Vec<ImportRecord> = Vec::new();
        for owner in owner_modules(&below_root(f), &modules) {
            add.push(ImportRecord {
                scope: None,
                kind: "import".into(),
                path: owner.clone(),
                alias: String::new(),
                site_line: 1,
                site_byte: 0,
            });
            let Some(&of) = file_of.get(&owner) else {
                continue;
            };
            let own = scope_of(of);
            // A `use` that `elixir::expand_uses` read has its lines beside it.
            let expanded = |u: &ImportRecord| {
                own.iter()
                    .any(|r| r.site_byte == u.site_byte && r.kind != "use")
            };
            for u in own.iter().filter(|r| r.kind == "use" && !expanded(r)) {
                if let Some(&uf) = file_of.get(u.path.trim()) {
                    add.extend(scope_of(uf).into_iter().filter(|r| r.kind != "use"));
                }
            }
            add.extend(own);
        }
        if !add.is_empty() {
            adds.push((i, add));
        }
    }
    for (i, add) in adds {
        for mut r in add {
            r.site_line = 1;
            r.site_byte = 0;
            // A template sees the module's imports throughout; the span
            // of one scoped in the module's file means nothing here.
            r.scope = None;
            if !facts[i]
                .imports
                .iter()
                .any(|x| x.kind == r.kind && x.path == r.path && x.alias == r.alias)
            {
                facts[i].imports.push(r);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ex(name: &str, src: &str) -> String {
        let s = String::from_utf8(to_elixir(Path::new(name), src.as_bytes())).unwrap();
        s.lines()
            .map(|l| l.split_whitespace().collect::<Vec<_>>().join(" "))
            .collect::<Vec<_>>()
            .join("\n")
    }

    #[test]
    fn eex_tags_keep_their_lines() {
        let src = "<h1><%= title(@page) %></h1>\n<%= for p <- @posts do %>\n  <%= render \"_row.html\", p: p %>\n<% end %>\n<%# gone %><%= raw(@body) %>\n";
        let out = ex("index.html.eex", src);
        let lines: Vec<&str> = out.lines().collect();
        assert!(lines[0].starts_with("defmodule Eex_index_html do def _render_template(assigns) do title(@page)"), "{out}");
        assert!(lines[1].contains("for p <- @posts do"), "{out}");
        assert!(lines[2].contains("render \"_row.html\", p: p"), "{out}");
        assert!(lines[3].trim() == "end", "{out}");
        assert!(!lines[4].contains("gone"), "{out}");
        assert_eq!(unencoded_lines(Path::new("x.eex"), src.as_bytes()), vec![5]);
    }

    #[test]
    fn heex_interpolations_and_components() {
        let src = "<.link\n  navigate={diff_path(@a)}\n  class=\"x {not code}\"\n>\n  {icon(:hero, \"x\")}\n</.link>\n<HexWeb.Comp.select :if={@ok} />\n<script>let a = {b: 1};</script>\n<%!-- <%= gone() %> --%>\n<!-- {gone()} -->\n";
        let out = ex("diff_live.html.heex", src);
        let lines: Vec<&str> = out.lines().collect();
        assert!(lines[0].ends_with("link(assigns)"), "{out}");
        assert!(lines[1].ends_with("diff_path(@a)"), "{out}");
        assert!(!lines[2].contains("not"), "{out}");
        assert!(lines[4].ends_with("icon(:hero, \"x\")"), "{out}");
        assert!(!lines[5].contains("link"), "{out}");
        assert!(
            lines[6].contains("HexWeb.Comp.select(assigns); @ok"),
            "{out}"
        );

        assert!(!lines[7].contains('b'), "{out}");
        assert!(!lines[8].contains("gone"), "{out}");
        assert!(!lines[9].contains("gone"), "{out}");
        assert_eq!(
            out.split('\n').count(),
            src.split('\n').count() + 2,
            "{out}"
        );
    }

    #[test]
    fn generators_and_question_assigns() {
        assert_eq!(elixir_code(b"t <- @teams"), b"for t <- @teams, do: nil");
        assert_eq!(elixir_code(b"if @replace? do"), b"if @replace do");
        assert_eq!(elixir_code(b"f(\"@a?\")"), b"f(\"@a?\")");
        assert_eq!(elixir_code(b"for x <- xs do"), b"for x <- xs do");
    }

    #[test]
    fn owners_by_phoenix_convention() {
        let mods = vec![
            (
                "HexWeb.Dashboard.AdminView".to_string(),
                "lib/hex_web/views/dashboard/admin_view.ex".to_string(),
            ),
            (
                "HexWeb.PageView".to_string(),
                "lib/hex_web/views/page_view.ex".to_string(),
            ),
            (
                "HexWeb.DiffLive".to_string(),
                "lib/hex_web/live/diff_live.ex".to_string(),
            ),
            (
                "HexWeb.UserHTML".to_string(),
                "lib/hex_web/controllers/user_html.ex".to_string(),
            ),
        ];
        assert_eq!(
            owner_modules("lib/hex_web/templates/dashboard/admin/x.html.eex", &mods),
            vec!["HexWeb.Dashboard.AdminView"]
        );
        assert_eq!(
            owner_modules("lib/hex_web/templates/page/index.html.eex", &mods),
            vec!["HexWeb.PageView"]
        );
        assert_eq!(
            owner_modules("lib/hex_web/live/diff_live.html.heex", &mods),
            vec!["HexWeb.DiffLive"]
        );
        assert_eq!(
            owner_modules("lib/hex_web/controllers/user_html/show.html.heex", &mods),
            vec!["HexWeb.UserHTML"]
        );
        assert!(owner_modules("priv/templates/phx.gen/x.ex.eex", &mods).is_empty());
    }

    /// `EEX_DUMP=file cargo test -p cgg-lang eex::tests::dump -- --ignored`
    /// writes the file's Elixir beside it as `<file>.ex.txt`.
    #[test]
    #[ignore]
    fn dump() {
        let p = std::env::var("EEX_DUMP").unwrap();
        let src = std::fs::read(&p).unwrap();
        let out = to_elixir(Path::new(&p), &src);
        std::fs::write(format!("{p}.ex.txt"), &out).unwrap();
        let mut parser = tree_sitter::Parser::new();
        parser
            .set_language(&tree_sitter_elixir::LANGUAGE.into())
            .unwrap();
        let tree = parser.parse(&out, None).unwrap();
        let mut nodes = vec![tree.root_node()];
        while let Some(n) = nodes.pop() {
            if (n.is_error() || n.is_missing()) && n.end_byte() - n.start_byte() < 400 {
                println!(
                    "{} {}:{}-{}:{} {:?}",
                    if n.is_missing() { "MISSING" } else { "ERROR" },
                    n.start_position().row + 1,
                    n.start_position().column,
                    n.end_position().row + 1,
                    n.end_position().column,
                    String::from_utf8_lossy(&out[n.start_byte()..n.end_byte()])
                        .split_whitespace()
                        .collect::<Vec<_>>()
                        .join(" ")
                );
            }
            let mut c = n.walk();
            nodes.extend(n.children(&mut c));
        }
    }

    /// Parse census: `EEX_CENSUS=dir cargo test -p cgg-lang eex::tests::census
    /// -- --ignored --nocapture`.
    #[test]
    #[ignore]
    fn census() {
        let root = std::env::var("EEX_CENSUS").unwrap();
        let mut parser = tree_sitter::Parser::new();
        parser
            .set_language(&tree_sitter_elixir::LANGUAGE.into())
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
                    if !p.ends_with("node_modules")
                        && !p.ends_with(".git")
                        && !p.ends_with("deps")
                    {
                        stack.push(p);
                    }
                    continue;
                }
                if !is_eex(&p) {
                    continue;
                }
                total += 1;
                let src = std::fs::read(&p).unwrap();
                let out = to_elixir(&p, &src);
                let tree = parser.parse(&out, None).unwrap();
                if tree.root_node().has_error() {
                    bad += 1;
                    let text = String::from_utf8_lossy(&out).to_string();
                    let mut nodes = vec![tree.root_node()];
                    // The smallest error node: the root-spanning ERROR a
                    // module-level failure makes says nothing.
                    let mut first: Option<(usize, usize)> = None;
                    while let Some(n) = nodes.pop() {
                        if n.is_error() || n.is_missing() {
                            let size = n.end_byte() - n.start_byte();
                            if first.is_none_or(|(s, _)| size < s) {
                                first = Some((size, n.start_position().row));
                            }
                        }
                        let mut c = n.walk();
                        nodes.extend(n.children(&mut c));
                    }
                    let r = first.map_or(0, |(_, r)| r);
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
