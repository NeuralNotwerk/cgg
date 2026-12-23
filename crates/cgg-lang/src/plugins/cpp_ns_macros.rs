//! C++ namespaces a macro opens and closes.
//!
//! ```text
//! #define LIB_BEGIN_NAMESPACE namespace lib { inline namespace v1 {
//! #define LIB_END_NAMESPACE   }}
//! ```
//!
//! The grammar reads `LIB_BEGIN_NAMESPACE namespace detail {` as one broken
//! declaration, and every name after it misses `lib`. What such a macro does
//! is known once the whole tree is read: each file records the macros it
//! writes alone on a line ([`record_uses`]) and those it defines to do with
//! namespaces and braces ([`record_defines`]); [`read`] then says what the
//! tree's own `#define`s make of them, and the files using one are extracted
//! again with the macro blanked for the grammar ([`blank`]) and its
//! namespaces open around what follows. A macro the tree does not define
//! changes nothing.

use std::collections::HashMap;

use cgg_core::{CppMacroLine, CppScopeMacro, FileFacts};
use tree_sitter::Node;

use super::c_family::is_macro_case;

/// One line of a file that opens or closes namespaces.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NamespaceEvent {
    pub start: u32,
    /// The end of the macro and its arguments.
    pub end: u32,
    pub change: Change,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Change {
    /// The namespaces opened, outermost first, and whether each is inline;
    /// none for a macro that opens only what has no name to read.
    Open(Vec<(String, bool)>),
    /// The innermost group a macro opened ends.
    Close,
    /// The macro stands for nothing in some configuration.
    Nothing,
}

/// Records the `#define`s of a file that open a namespace, only close
/// braces, name something else, or stand for nothing. Read from the text: the grammar ends some
/// of them early, and loses others in what it cannot parse.
pub(super) fn record_defines(src: &[u8], facts: &mut FileFacts) {
    let mut at = 0;
    for line in src.split_inclusive(|b| *b == b'\n') {
        let start = at;
        at += line.len();
        let Some(directive) = line.trim_ascii_start().strip_prefix(b"#") else {
            continue;
        };
        let Some(rest) = directive.trim_ascii_start().strip_prefix(b"define") else {
            continue;
        };
        if !rest.first().is_some_and(|b| matches!(b, b' ' | b'\t')) {
            continue;
        }
        let begin = start + line.len() - rest.trim_ascii_start().len();
        let Ok(text) = std::str::from_utf8(logical_line(&src[begin..])) else {
            continue;
        };
        let end = text
            .find(|c: char| !(c.is_ascii_alphanumeric() || c == '_'))
            .unwrap_or(text.len());
        let (name, rest) = text.split_at(end);
        let (params, body) = match rest.strip_prefix('(') {
            Some(list) => match list.split_once(')') {
                Some((params, body)) => (
                    params.split(',').map(|p| p.trim().to_string()).collect(),
                    body,
                ),
                None => continue,
            },
            None => (Vec::new(), rest),
        };
        let opens = body.contains("namespace") && body.contains('{');
        let renames = params.is_empty() && is_macro_case(name) && is_name(body.trim());
        if !name.is_empty() && (opens || renames || closes(body).is_some()) {
            facts.cpp_scope_macros.push(CppScopeMacro {
                name: name.to_string(),
                params,
                body: body.trim().to_string(),
            });
        }
    }
}

/// The first line of `src` and those that continue it.
fn logical_line(src: &[u8]) -> &[u8] {
    let mut end = 0;
    for line in src.split_inclusive(|b| *b == b'\n') {
        end += line.len();
        if !line.trim_ascii_end().ends_with(b"\\") {
            break;
        }
    }
    src[..end].trim_ascii_end()
}

/// How many braces a replacement list that does nothing else closes.
fn closes(body: &str) -> Option<usize> {
    let toks = tokens(body);
    toks.iter()
        .all(|t| matches!(*t, "}" | ";"))
        .then(|| toks.iter().filter(|t| **t == "}").count())
}

/// Records each `NAME` or `NAME(arg)` that is a line's whole text, or is
/// followed on it by a comment or `namespace` alone.
pub(super) fn record_uses(src: &[u8], facts: &mut FileFacts) {
    let mut at = 0;
    let mut continued = false;
    for line in src.split_inclusive(|b| *b == b'\n') {
        let start = at;
        at += line.len();
        let text = line.trim_ascii();
        let in_directive = continued;
        continued = text.ends_with(b"\\") && (in_directive || text.starts_with(b"#"));
        if in_directive || !text.first().is_some_and(u8::is_ascii_uppercase) {
            // `_LIB_BEGIN_NAMESPACE_STD`
            if in_directive || !text.starts_with(b"_") {
                continue;
            }
        }
        let name = text
            .iter()
            .position(|b| !(b.is_ascii_uppercase() || b.is_ascii_digit() || *b == b'_'))
            .unwrap_or(text.len());
        let rest = &text[name..];
        let mut end = name;
        let mut arg = None;
        let mut rest = rest;
        if rest.starts_with(b"(") {
            let Some(close) = rest.iter().position(|b| *b == b')') else {
                continue;
            };
            arg = std::str::from_utf8(&rest[1..close]).ok();
            end += close + 1;
            rest = &rest[close + 1..];
        }
        let rest = rest.trim_ascii_start();
        let alone = rest.is_empty()
            || rest.starts_with(b"//")
            || rest.starts_with(b"/*")
            || rest.starts_with(b"namespace ")
            || rest.starts_with(b"inline namespace ");
        let Ok(name) = std::str::from_utf8(&text[..name]) else {
            continue;
        };
        if !alone || !is_macro_case(name.trim_start_matches('_')) {
            continue;
        }
        let lead = line.len() - line.trim_ascii_start().len();
        facts.cpp_macro_lines.push(CppMacroLine {
            name: name.to_string(),
            arg: arg.map(|a| a.trim().to_string()),
            start: (start + lead) as u32,
            end: (start + lead + end) as u32,
        });
    }
}

/// The tokens of a replacement list: names, `::` and single characters;
/// comments, strings and line continuations left out.
fn tokens(text: &str) -> Vec<&str> {
    let b = text.as_bytes();
    let mut out = Vec::new();
    let mut i = 0;
    while i < b.len() {
        let rest = &text[i..];
        let len = if rest.starts_with("//") {
            break;
        } else if let Some(c) = rest.strip_prefix("/*") {
            i += c.find("*/").map_or(rest.len(), |e| e + 4);
            continue;
        } else if b[i] == b'"' {
            i += 1 + rest[1..].find('"').map_or(rest.len() - 1, |e| e + 1);
            continue;
        } else if b[i].is_ascii_alphanumeric() || b[i] == b'_' {
            rest.find(|c: char| !(c.is_ascii_alphanumeric() || c == '_'))
                .unwrap_or(rest.len())
        } else if rest.starts_with("::") {
            2
        } else {
            rest.chars().next().map_or(1, char::len_utf8)
        };
        let tok = &rest[..len];
        if !tok.trim().is_empty() && tok != "\\" {
            out.push(tok);
        }
        i += len;
    }
    out
}

/// The most groups of namespaces a file is taken to hold open at once.
const MAX_OPEN: usize = 3;

/// A macro of the tree as a definition says it.
#[derive(Clone, Copy)]
struct Define<'a> {
    file: usize,
    params: &'a [String],
    body: &'a str,
}

struct Reader<'a> {
    /// The macros whose definition opens a namespace.
    defines: HashMap<&'a str, Vec<Define<'a>>>,
    /// The braces the others close, by definition.
    braces: HashMap<&'a str, Vec<usize>>,
    /// The macros that stand for something else (`LIB_NAMESPACE`), by
    /// definition: file and replacement.
    names: HashMap<&'a str, Vec<(usize, &'a str)>>,
}

/// What each file's macro lines open and close, by index into `files`; only
/// files with something to read again are in the map.
pub fn read(
    files: &[Option<&FileFacts>],
) -> std::collections::BTreeMap<usize, Vec<NamespaceEvent>> {
    let mut out = std::collections::BTreeMap::new();
    let cpp = || {
        files.iter().enumerate().filter_map(|(i, f)| {
            f.filter(|f| matches!(f.language.as_str(), "c" | "cpp"))
                .map(|f| (i, f))
        })
    };
    let opens = |body: &str| body.contains("namespace") && body.contains('{');
    let any = cpp().any(|(_, f)| f.cpp_scope_macros.iter().any(|m| opens(&m.body)));
    if !any {
        return out;
    }
    let mut r = Reader {
        defines: HashMap::new(),
        braces: HashMap::new(),
        names: HashMap::new(),
    };
    for (file, f) in cpp() {
        for m in &f.cpp_scope_macros {
            if opens(&m.body) {
                r.defines.entry(&m.name).or_default().push(Define {
                    file,
                    params: &m.params,
                    body: &m.body,
                });
            } else if let Some(n) = closes(&m.body) {
                r.braces.entry(&m.name).or_default().push(n);
            } else {
                r.names.entry(&m.name).or_default().push((file, &m.body));
            }
        }
    }
    for (file, f) in cpp().filter(|(_, f)| f.language == "cpp") {
        let mut events: Vec<NamespaceEvent> = Vec::new();
        for l in &f.cpp_macro_lines {
            if let Some(change) = r.change(l, file) {
                events.push(NamespaceEvent {
                    start: l.start,
                    end: l.end,
                    change,
                });
            }
        }
        // A closing macro alone says nothing, and namespaces opened inside
        // each other without end are ones whose end was not understood.
        let opens = events
            .iter()
            .any(|e| matches!(&e.change, Change::Open(_) | Change::Nothing));
        if opens && deepest(&events) <= MAX_OPEN {
            out.insert(file, events);
        }
    }
    out
}

/// How many macros' namespaces are ever open at once.
fn deepest(events: &[NamespaceEvent]) -> usize {
    let mut open = 0usize;
    let mut deepest = 0;
    for e in events {
        match &e.change {
            Change::Open(_) => open += 1,
            Change::Close => open = open.saturating_sub(1),
            Change::Nothing => {}
        }
        deepest = deepest.max(open);
    }
    deepest
}

impl Reader<'_> {
    fn change(&self, line: &CppMacroLine, file: usize) -> Option<Change> {
        let name = line.name.as_str();
        let braces = self.braces.get(name).map_or(&[][..], Vec::as_slice);
        let empty = braces.contains(&0);
        let own = |f: usize| f == file;
        let all = self.defines.get(name).map_or(&[][..], Vec::as_slice);
        let mut read: Vec<Vec<(String, bool)>> = Vec::new();
        let here = all.iter().any(|d| own(d.file));
        for d in all.iter().filter(|d| !here || own(d.file)) {
            if let Some(opened) = self.opened(d, line.arg.as_deref(), file, 0)
                && !read.contains(&opened)
            {
                read.push(opened);
            }
        }
        match read.as_slice() {
            [] => {
                (all.is_empty() && braces.iter().any(|n| *n > 0)).then_some(Change::Close)
            }
            _ if empty => Some(Change::Nothing),
            [one] => Some(Change::Open(one.clone())),
            // Definitions that differ in an inline namespace alone.
            [first, rest @ ..] => {
                let named = |v: &[(String, bool)]| -> Vec<(String, bool)> {
                    v.iter().filter(|(_, inline)| !inline).cloned().collect()
                };
                let common = named(first);
                rest.iter()
                    .all(|r| named(r) == common)
                    .then_some(Change::Open(common))
            }
        }
    }

    /// The namespaces `d` opens; `None` when it does anything else.
    fn opened(
        &self,
        d: &Define<'_>,
        arg: Option<&str>,
        file: usize,
        depth: u8,
    ) -> Option<Vec<(String, bool)>> {
        if depth > 4 || !d.params.is_empty() && arg.is_none() {
            return None;
        }
        let toks = tokens(d.body);
        let mut out = Vec::new();
        let mut opened = false;
        let mut inline = false;
        let mut i = 0;
        while i < toks.len() {
            match toks[i] {
                "inline" => inline = true,
                "namespace" => {
                    let brace = i + toks[i..].iter().position(|t| *t == "{")?;
                    let path = self.path(&toks[i + 1..brace], d.params, arg, file);
                    match path {
                        Some(p) => out.extend(
                            p.split("::")
                                .filter(|s| !s.is_empty())
                                .map(|s| (s.to_string(), inline)),
                        ),
                        // `inline namespace JOIN(v, 3) {`
                        None if inline => {}
                        None => return None,
                    }
                    opened = true;
                    inline = false;
                    i = brace;
                }
                "}" | "{" | "=" | ";" => return None,
                "(" => i += closing(&toks[i..])?,
                t if is_name(t) => {
                    // Another such macro, or one that says nothing here.
                    if let Some(all) = self.defines.get(t)
                        && let Some(more) = all
                            .iter()
                            .find_map(|d| self.opened(d, None, file, depth + 1))
                    {
                        out.extend(more);
                        opened = true;
                    }
                }
                _ => return None,
            }
            i += 1;
        }
        opened.then_some(out)
    }

    /// The path a namespace's head names: its last name, attributes and
    /// macros for them before it, each segment read through the macro that
    /// stands for it.
    fn path(
        &self,
        head: &[&str],
        params: &[String],
        arg: Option<&str>,
        file: usize,
    ) -> Option<String> {
        let mut path = String::new();
        let mut joined = false;
        let mut i = 0;
        while i < head.len() {
            match head[i] {
                "::" => joined = true,
                "[" => i += head[i..].iter().rposition(|t| *t == "]")?,
                "(" => {
                    // `__attribute__((x))`; `JOIN(a, b)` names nothing here.
                    path.clear();
                    joined = false;
                    i += closing(&head[i..])?;
                }
                t if is_name(t) => {
                    let at = params.iter().position(|p| p == t);
                    let name = match at {
                        Some(0) => arg?.to_string(),
                        Some(_) => return None,
                        None => t.to_string(),
                    };
                    let name = self.expand(&name, file);
                    if !joined {
                        path.clear();
                    } else {
                        path.push_str("::");
                    }
                    path.push_str(&name);
                    joined = false;
                }
                _ => return None,
            }
            i += 1;
        }
        let named = path.split("::").all(|s| is_name(s) && !is_macro_case(s));
        named.then_some(path)
    }

    /// A name an object-like macro stands for (`LIB_NAMESPACE` → `lib`).
    fn expand(&self, name: &str, file: usize) -> String {
        let mut name = name.to_string();
        for _ in 0..4 {
            let Some(all) = self.names.get(name.as_str()) else {
                break;
            };
            let (_, body) = all.iter().find(|(f, _)| *f == file).unwrap_or(&all[0]);
            let Some(first) = tokens(body).first().copied().filter(|t| is_name(t)) else {
                break;
            };
            name = first.to_string();
        }
        name
    }
}

fn is_name(t: &str) -> bool {
    t.starts_with(|c: char| c.is_ascii_alphabetic() || c == '_')
        && t.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
}

/// How far the `)` closing the `(` that `toks` starts with is.
fn closing(toks: &[&str]) -> Option<usize> {
    let mut depth = 0;
    toks.iter().position(|t| {
        match *t {
            "(" => depth += 1,
            ")" => depth -= 1,
            _ => {}
        }
        depth == 0
    })
}

/// `src` with the macros of `events` blanked, offsets kept.
pub fn blank(src: &[u8], events: &[NamespaceEvent]) -> Vec<u8> {
    let mut out = src.to_vec();
    for e in events {
        if let Some(span) = out.get_mut(e.start as usize..e.end as usize) {
            span.iter_mut()
                .filter(|b| **b != b'\n')
                .for_each(|b| *b = b' ');
        }
    }
    out
}

/// The scopes `events` hold open while a file is walked in order.
#[derive(Clone, Debug, Default)]
pub(super) struct Open<'a> {
    events: &'a [NamespaceEvent],
    next: usize,
    /// How deep the scope was before each group still open.
    groups: Vec<usize>,
}

impl<'a> Open<'a> {
    pub(super) fn new(events: &'a [NamespaceEvent]) -> Self {
        Self {
            events,
            ..Self::default()
        }
    }

    /// Brings `scope` to what it is at `node`. Returns what the inline
    /// namespaces opened on the way are and the scopes they are in.
    pub(super) fn advance(
        &mut self,
        node: Node,
        scope: &mut Vec<String>,
    ) -> Vec<(String, String)> {
        let mut inlined = Vec::new();
        while let Some(e) = self
            .events
            .get(self.next)
            .filter(|e| e.start as usize <= node.start_byte())
        {
            self.next += 1;
            match &e.change {
                Change::Open(names) => {
                    self.groups.push(scope.len());
                    for (name, inline) in names {
                        if *inline {
                            inlined.push((name.clone(), scope.join("::")));
                        }
                        scope.push(name.clone());
                    }
                }
                Change::Close => {
                    if let Some(depth) = self.groups.pop() {
                        scope.truncate(depth);
                    }
                }
                Change::Nothing => {}
            }
        }
        inlined
    }

    /// The scope that was `depth` deep ends: so does what a macro opened
    /// in it.
    pub(super) fn leave(&mut self, scope: &mut Vec<String>, depth: usize) {
        scope.truncate(depth);
        self.groups.retain(|d| *d <= depth);
    }
}

/// The names open around byte `at`.
pub(super) fn open_at(events: &[NamespaceEvent], at: u32) -> Vec<String> {
    let mut groups: Vec<&[(String, bool)]> = Vec::new();
    for e in events.iter().take_while(|e| e.start <= at) {
        match &e.change {
            Change::Open(names) => groups.push(names),
            Change::Close => {
                groups.pop();
            }
            Change::Nothing => {}
        }
    }
    groups.concat().into_iter().map(|(n, _)| n).collect()
}
