//! JVM classes and functions named only in configuration: the providers a
//! `META-INF/services/<interface>` file lists, and the functions a HOCON or
//! YAML file lists under a framework's key
//! (`cgg_core::frameworks::rules::CONFIG_ENTRIES`, Ktor's
//! `ktor.application.modules`).
//!
//! The files come from trees nobody has vetted. They are read only through
//! [`crate::TreeFiles`], up to [`MAX_BYTES`]; every reader is one pass
//! without recursion, expands nothing (`include`, `${…}`, YAML anchors),
//! and returns only text that is a dotted JVM name. A name is looked up
//! among the tree's own callables and opens no file.

use std::path::{Path, PathBuf};

use cgg_core::frameworks::rules::{CONFIG_ENTRIES, ConfigEntries};

/// Larger files are not read. Real ones are a few KiB.
pub const MAX_BYTES: u64 = 256 * 1024;

/// Deeper nesting than this ends the read: no configuration has it.
const MAX_DEPTH: usize = 64;

/// The longest name kept.
const MAX_NAME: usize = 512;

/// The names one file lists.
#[derive(Debug)]
pub struct NamedEntries {
    pub path: PathBuf,
    /// The key the names were listed under; `None` for service providers.
    pub entries: Option<&'static ConfigEntries>,
    pub names: Vec<String>,
}

/// What `path` may list, by its name alone.
fn entries_for(path: &Path) -> Option<Option<&'static ConfigEntries>> {
    let dir = |n: usize| path.ancestors().nth(n).and_then(Path::file_name);
    if dir(1).is_some_and(|d| d == "services") && dir(2).is_some_and(|d| d == "META-INF")
    {
        return Some(None);
    }
    let name = path.file_name()?.to_str()?;
    if !matches!(
        path.extension().and_then(|e| e.to_str()),
        Some("conf" | "yaml" | "yml")
    ) {
        return None;
    }
    CONFIG_ENTRIES
        .iter()
        .find(|c| name.starts_with(c.file_prefix))
        .map(Some)
}

/// Whether [`read`] would open `path`.
pub fn is_candidate(path: &Path) -> bool {
    entries_for(path).is_some()
}

/// The names the walked file `path` lists; `None` when it lists none.
pub fn read(files: &crate::TreeFiles, path: &Path) -> Option<NamedEntries> {
    let entries = entries_for(path)?;
    let text = files.read_text(path, MAX_BYTES)?;
    let names = match entries {
        None => service_providers(&text),
        Some(e) if path.extension().is_some_and(|x| x == "conf") => {
            hocon_list(&text, e.key)
        }
        Some(e) => yaml_list(&text, e.key),
    };
    (!names.is_empty()).then(|| NamedEntries {
        path: path.to_path_buf(),
        entries,
        names,
    })
}

/// `name` when it is a dotted JVM name (`a.b.Outer$Inner`).
fn dotted_name(name: &str) -> Option<&str> {
    let name = name.trim();
    (name.len() <= MAX_NAME
        && name.split('.').all(|seg| {
            seg.starts_with(|c: char| c.is_alphabetic() || c == '_' || c == '$')
                && seg
                    .chars()
                    .all(|c| c.is_alphanumeric() || c == '_' || c == '$')
        }))
    .then_some(name)
}

fn push(out: &mut Vec<String>, name: &str) {
    if let Some(n) = dotted_name(name) {
        out.push(n.to_string());
    }
}

/// Sorted, each name once.
fn sorted(mut names: Vec<String>) -> Vec<String> {
    names.sort();
    names.dedup();
    names
}

/// A provider-configuration file: one class per line, `#` to the end of
/// the line a comment (`java.util.ServiceLoader`).
fn service_providers(text: &str) -> Vec<String> {
    let mut out = Vec::new();
    for line in text.trim_start_matches('\u{feff}').lines() {
        push(&mut out, line.split('#').next().unwrap_or(""));
    }
    sorted(out)
}

#[derive(Debug, PartialEq)]
enum Token<'t> {
    /// A quoted string's content, or unquoted text.
    Quoted(&'t str),
    Bare(&'t str),
    Punct(char),
    /// `+=`.
    Append,
    Newline,
}

/// HOCON's tokens, comments dropped. A substitution `${x}` is one bare
/// token.
struct Tokens<'t> {
    text: &'t str,
    at: usize,
}

impl<'t> Iterator for Tokens<'t> {
    type Item = Token<'t>;

    fn next(&mut self) -> Option<Token<'t>> {
        loop {
            let rest = &self.text[self.at..];
            let c = rest.chars().next()?;
            if c == '#' || rest.starts_with("//") {
                self.at += rest.find('\n').unwrap_or(rest.len());
                continue;
            }
            if c == '\n' {
                self.at += 1;
                return Some(Token::Newline);
            }
            if c.is_whitespace() || c == '\u{feff}' {
                self.at += c.len_utf8();
                continue;
            }
            if let Some(body) = rest.strip_prefix("\"\"\"") {
                let end = body.find("\"\"\"").unwrap_or(body.len());
                self.at = (self.at + 3 + end + 3).min(self.text.len());
                return Some(Token::Quoted(&body[..end]));
            }
            if let Some(body) = rest.strip_prefix('"') {
                let mut escaped = false;
                let end = body
                    .find(|c: char| {
                        let ends = c == '\n' || c == '"' && !escaped;
                        escaped = c == '\\' && !escaped;
                        ends
                    })
                    .unwrap_or(body.len());
                let closed = body[end..].starts_with('"');
                self.at += 1 + end + usize::from(closed);
                return Some(Token::Quoted(&body[..end]));
            }
            if rest.starts_with("+=") {
                self.at += 2;
                return Some(Token::Append);
            }
            if matches!(c, '{' | '}' | '[' | ']' | ',' | '=' | ':') {
                self.at += 1;
                return Some(Token::Punct(c));
            }
            let end = if rest.starts_with("${") {
                rest.find(['}', '\n'])
                    .map_or(rest.len(), |i| i + usize::from(rest[i..].starts_with('}')))
            } else {
                let stop = |(i, c): (usize, char)| {
                    c.is_whitespace()
                        || "{}[],=:#\"".contains(c)
                        || rest[i..].starts_with("//")
                        || rest[i..].starts_with("+=")
                        || i > 0 && rest[i..].starts_with("${")
                };
                rest.char_indices()
                    .find(|x| stop(*x))
                    .map_or(rest.len(), |(i, _)| i)
            };
            // A lone `$` or `+` still moves on.
            let end = end.max(c.len_utf8());
            self.at += end;
            return Some(Token::Bare(&rest[..end]));
        }
    }
}

/// The names in the list at `key` of a HOCON document, wherever the path
/// is split (`ktor { application { modules = […] } }`,
/// `ktor.application.modules = […]`), with those `+=` appends.
fn hocon_list(text: &str, key: &[&str]) -> Vec<String> {
    let mut out = Vec::new();
    let mut tokens = Tokens { text, at: 0 };
    // The path of the object being read, and its length before each `{`.
    let mut path: Vec<&str> = Vec::new();
    let mut opened: Vec<usize> = Vec::new();
    // The key written so far on this line.
    let mut pending: Vec<&str> = Vec::new();
    // Inside `key = value`, until the value ends.
    let mut in_value = false;
    // Brackets open around the current token, and whether the outermost is
    // the wanted list.
    let mut brackets = 0usize;
    let mut wanted = false;
    while let Some(t) = tokens.next() {
        if brackets > 0 {
            match t {
                Token::Punct('[' | '{') => brackets += 1,
                Token::Punct(']' | '}') => {
                    brackets -= 1;
                    if brackets == 0 {
                        wanted = false;
                    }
                }
                Token::Quoted(s) | Token::Bare(s) if wanted && brackets == 1 => {
                    push(&mut out, s);
                }
                _ => {}
            }
            continue;
        }
        let at_key = |pending: &[&str]| path.iter().chain(pending).eq(key.iter());
        match t {
            Token::Punct('{') => {
                if opened.len() == MAX_DEPTH {
                    break;
                }
                opened.push(path.len());
                path.append(&mut pending);
                in_value = false;
            }
            Token::Punct('}') => {
                path.truncate(opened.pop().unwrap_or(0));
                pending.clear();
                in_value = false;
            }
            Token::Punct('[') => {
                wanted = in_value && at_key(&pending);
                brackets = 1;
            }
            Token::Punct('=' | ':') => in_value = true,
            Token::Append => {
                in_value = true;
                if at_key(&pending) {
                    match tokens.next() {
                        Some(Token::Quoted(s) | Token::Bare(s)) => push(&mut out, s),
                        Some(Token::Punct('[')) => {
                            wanted = true;
                            brackets = 1;
                        }
                        _ => {}
                    }
                }
            }
            Token::Newline | Token::Punct(_) => {
                pending.clear();
                in_value = false;
            }
            Token::Quoted(s) if !in_value => pending.push(s),
            Token::Bare(s) if !in_value => {
                pending.extend(s.split('.').filter(|p| !p.is_empty()));
            }
            _ => {}
        }
    }
    sorted(out)
}

/// A YAML scalar's text: a trailing comment and quotes dropped.
fn yaml_scalar(s: &str) -> &str {
    let s = s.trim();
    let cut = match s.find(" #") {
        _ if s.starts_with('#') => 0,
        Some(i) => i,
        None => s.len(),
    };
    s[..cut].trim().trim_matches(['"', '\''])
}

/// The names in the list at `key` of a YAML document in block style, the
/// list itself in block (`- a.b`) or flow (`[a.b, c.d]`) style.
fn yaml_list(text: &str, key: &[&str]) -> Vec<String> {
    let mut out = Vec::new();
    // The open mappings: (indent, key).
    let mut open: Vec<(usize, &str)> = Vec::new();
    let mut in_flow = false;
    for line in text.trim_start_matches('\u{feff}').lines() {
        let body = line.trim_start_matches(' ');
        if body.trim().is_empty() || body.starts_with('#') {
            continue;
        }
        let flow = |out: &mut Vec<String>, s: &str| -> bool {
            let s = s.split(" #").next().unwrap_or(s);
            let (items, more) = match s.split_once(']') {
                Some((items, _)) => (items, false),
                None => (s, true),
            };
            for item in items.split(',') {
                push(out, yaml_scalar(item));
            }
            more
        };
        if in_flow {
            in_flow = flow(&mut out, body);
            continue;
        }
        let indent = line.len() - body.len();
        if body.starts_with("---") {
            open.clear();
            continue;
        }
        if let Some(item) = body.strip_prefix("- ") {
            // A list may sit at its key's own indent.
            while open.last().is_some_and(|(i, _)| *i > indent) {
                open.pop();
            }
            if open.iter().map(|(_, k)| k).eq(key.iter()) {
                push(&mut out, yaml_scalar(item));
            } else if open.last().is_none_or(|(_, k)| *k != "-") && open.len() < MAX_DEPTH
            {
                // What an item nests is no part of the list's own path.
                open.push((indent, "-"));
            }
            continue;
        }
        while open.last().is_some_and(|(i, _)| *i >= indent) {
            open.pop();
        }
        let Some((k, value)) = body.split_once(':') else {
            continue;
        };
        if open.len() == MAX_DEPTH {
            break;
        }
        open.push((indent, k.trim().trim_matches(['"', '\''])));
        if let Some(rest) = value.trim_start().strip_prefix('[')
            && open.iter().map(|(_, k)| k).eq(key.iter())
        {
            in_flow = flow(&mut out, rest);
        }
    }
    sorted(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    const KEY: &[&str] = &["ktor", "application", "modules"];

    #[test]
    fn a_service_file_lists_classes_and_nothing_else() {
        let text = "\u{feff}# head\na.Impl # tail\r\n\n  a.Outer$In\n../../etc/passwd\n\
                    not a name\n/abs/Path\na..b\n.a\n1a.b\n";
        assert_eq!(service_providers(text), ["a.Impl", "a.Outer$In"]);
        assert!(service_providers(&"x".repeat(MAX_NAME + 1)).is_empty());
    }

    #[test]
    fn hocon_reads_the_key_however_its_path_is_split() {
        for text in [
            "ktor { application { modules = [ a.B.c ] } }",
            "ktor.application.modules = [a.B.c]",
            "ktor.application { modules: [\n  \"a.B.c\"\n] }",
            "ktor {\n deployment { port = 1, port = ${?PORT} }\n application {\n  \
             modules = [ a.B.c // x\n ] } }",
            "ktor.application.modules += a.B.c",
            "\"ktor\" { application { modules = [\"\"\"a.B.c\"\"\"] } }",
        ] {
            assert_eq!(hocon_list(text, KEY), ["a.B.c"], "{text}");
        }
        for text in [
            "modules = [a.B.c]",
            "play.modules.enabled += a.B.c",
            "# ktor.application.modules = [a.B.c]",
            "x = \"ktor.application.modules = [a.B.c]\"",
            "ktor.application.modules = ${other}",
            "ktor.application.modules = [${a.B.c}, include \"/etc/passwd\", [a.B.c]]",
            "ktor { application { } } modules = [a.B.c]",
        ] {
            let got = hocon_list(text, KEY);
            assert!(got.iter().all(|n| n == "include"), "{text}: {got:?}");
        }
    }

    #[test]
    fn yaml_reads_block_and_flow_lists_at_the_key_alone() {
        for text in [
            "ktor:\n  application:\n    modules:\n      - a.B.c # x\n",
            "ktor:\n  application:\n    modules:\n    - 'a.B.c'\n",
            "ktor:\n  application:\n    modules: [ a.B.c ]\n",
            "ktor:\n  application:\n    modules: [\n      \"a.B.c\",\n    ]\n",
        ] {
            assert_eq!(yaml_list(text, KEY), ["a.B.c"], "{text}");
        }
        for text in [
            "modules:\n  - a.B.c\n",
            "ktor:\n  application:\n    x: 1\n  modules:\n    - a.B.c\n",
            "- ktor:\n    application:\n      modules:\n        - a.B.c\n",
            "ktor:\n  application:\n    modules: *anchor\n",
        ] {
            assert!(yaml_list(text, KEY).is_empty(), "{text}");
        }
    }

    /// Each reader finishes a maximal hostile file in one pass.
    #[test]
    fn hostile_files_are_read_in_one_pass() {
        let n = MAX_BYTES as usize;
        let started = std::time::Instant::now();
        for unit in [
            "{", "[", "}", "]", "\"", "\"\"\"", "${", "$", "+", "+=", "a.", "a:", "/",
            "\\", "- ", " ", "\n", "a:\n ", "é", "#", ",", "ktor{",
        ] {
            let text = unit.repeat(n / unit.len());
            hocon_list(&text, KEY);
            yaml_list(&text, KEY);
            service_providers(&text);
        }
        let deep: String = (0..700).map(|i| format!("{}a:\n", " ".repeat(i))).collect();
        assert!(yaml_list(&deep, KEY).is_empty());
        assert!(started.elapsed().as_secs() < 20, "{:?}", started.elapsed());
    }
}
