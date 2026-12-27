//! Where the parts of an Objective-C file are, read from its text: the
//! grammar loses a class whose body it cannot parse, and reads no C++.

use cgg_core::{DefRecord, FileFacts, ids::FileId};
use std::path::Path;

/// A C++ tree deeper than this is not read, as a file's own is not.
const MAX_DEPTH: usize = 4000;

/// `@implementation`, `@interface` or `@protocol` … `@end`.
#[derive(Debug, Clone)]
pub(super) struct Region {
    pub(super) start: usize,
    pub(super) end: usize,
    pub(super) name: String,
    pub(super) protocol: bool,
    /// An `@implementation` of the class itself, not of a category.
    pub(super) main: bool,
}

pub(super) struct Regions {
    pub(super) list: Vec<Region>,
    /// The bodies at file scope: `{ … }`, but not those of `extern "C"`
    /// and namespaces.
    bodies: Vec<(usize, usize)>,
}

impl Regions {
    pub(super) fn read(source: &[u8]) -> Self {
        let text = super::objc::blank_comments_and_strings(source);
        let word = |b: u8| b.is_ascii_alphanumeric() || b == b'_' || b == b'$';
        let mut list = Vec::new();
        let mut i = 0;
        while let Some(p) = text[i..].iter().position(|&b| b == b'@') {
            let at = i + p;
            i = at + 1;
            let kind = text[i..].iter().take_while(|b| word(**b)).count();
            let (protocol, implementation) = match &text[i..i + kind] {
                b"implementation" => (false, true),
                b"interface" => (false, false),
                b"protocol" => (true, false),
                _ => continue,
            };
            let ws = |i: usize| {
                i + text[i..]
                    .iter()
                    .take_while(|b| b.is_ascii_whitespace())
                    .count()
            };
            let from = ws(i + kind);
            let len = text[from..].iter().take_while(|b| word(**b)).count();
            let after = text.get(ws(from + len));
            // `@protocol P;` declares nothing; `@protocol(P)` is a value.
            if len == 0 || protocol && matches!(after, Some(b';' | b',')) {
                continue;
            }
            let end = text[from..]
                .windows(4)
                .position(|w| w == b"@end")
                .map_or(text.len(), |p| from + p + 4);
            list.push(Region {
                start: at,
                end,
                name: String::from_utf8_lossy(&text[from..from + len]).into_owned(),
                protocol,
                main: implementation && after != Some(&b'('),
            });
            i = end;
        }
        let mut bodies = Vec::new();
        let (mut depth, mut open, mut item) = (0usize, 0usize, 0usize);
        for (i, b) in text.iter().enumerate() {
            match b {
                b'{' if depth == 0 => {
                    let head = &text[item..i];
                    let has = |w: &[u8]| head.windows(w.len()).any(|x| x == w);
                    if !head.contains(&b'(') && (has(b"namespace") || has(b"extern")) {
                        item = i + 1;
                    } else {
                        depth = 1;
                        open = i;
                    }
                }
                b'{' => depth += 1,
                b'}' if depth > 0 => {
                    depth -= 1;
                    if depth == 0 {
                        bodies.push((open, i));
                        item = i + 1;
                    }
                }
                b';' | b'}' if depth == 0 => item = i + 1,
                _ => {}
            }
        }
        Self { list, bodies }
    }

    pub(super) fn at(&self, byte: usize) -> Option<&Region> {
        let i = self.list.partition_point(|r| r.end <= byte);
        self.list.get(i).filter(|r| r.start <= byte)
    }

    /// Whether `byte` is in a body of the file.
    pub(super) fn in_body(&self, byte: usize) -> bool {
        let i = self.bodies.partition_point(|b| b.1 <= byte);
        self.bodies.get(i).is_some_and(|b| b.0 < byte)
    }
}

/// Gives the C++ of an Objective-C++ file the definitions the C++ plugin
/// reads in it (classes and their members, out-of-line members, namespaces),
/// where the Objective-C grammar has a free function or nothing. The
/// Objective-C regions and the messages are blanked for that parse.
pub(super) fn merge_cpp(
    ctx: &crate::ExtractCtx<'_>,
    (file, path): (FileId, &Path),
    source: &[u8],
    regions: &Regions,
    facts: &mut FileFacts,
) {
    use crate::LanguagePlugin;
    if !path
        .extension()
        .is_some_and(|e| e.eq_ignore_ascii_case("mm"))
    {
        return;
    }
    let mut out = source.to_vec();
    for r in &regions.list {
        blank(&mut out, r.start, r.end, b"");
    }
    let code = super::objc::blank_comments_and_strings(&out);
    if code.iter().all(|b| *b != b'{') {
        return;
    }
    blank_objc_tokens(&code, &mut out);
    let plugin = super::cpp::CppPlugin;
    let mut parser = tree_sitter::Parser::new();
    if parser.set_language(&plugin.ts_language()).is_err() {
        return;
    }
    let rewritten = plugin.parse_source(path, &out);
    let Some(tree) = parser.parse(rewritten.as_deref().unwrap_or(&out), None) else {
        return;
    };
    if crate::exceeds_depth(&tree, MAX_DEPTH) {
        return;
    }
    let read = plugin.extract(ctx, file, path, &tree, &out);
    facts.member_scopes = read.member_scopes;
    let (mut found, rest): (Vec<DefRecord>, Vec<DefRecord>) = read
        .definitions
        .into_iter()
        .filter(|d| regions.at(d.start_byte as usize).is_none())
        .partition(|d| {
            d.qualified_name.contains("::")
                && (d.class_member
                    || crate::c_units::names_scope(&d.signature_hint, &d.simple_name))
        });
    for d in &mut found {
        d.cpp_member = true;
    }
    found.sort_by_key(|d| (d.start_byte, d.end_byte));
    let bodies: Vec<(u32, u32)> = found
        .iter()
        .filter(|d| d.has_body)
        .map(|d| (d.start_byte, d.end_byte))
        .collect();
    let starts: std::collections::HashSet<u32> =
        found.iter().map(|d| d.start_byte).collect();
    facts.definitions.retain(|d| {
        if regions.at(d.start_byte as usize).is_some() {
            return true;
        }
        // Bodies nest only as class members in local classes.
        let i = bodies.partition_point(|b| b.0 <= d.start_byte);
        let inside = i > 0 && d.end_byte <= bodies[i - 1].1;
        !inside && !starts.contains(&d.start_byte)
    });
    let function = |d: &DefRecord| {
        !d.class_member
            && matches!(
                d.variant,
                cgg_core::DefVariant::FreeFunction | cgg_core::DefVariant::InherentMethod
            )
    };
    let free = |d: &DefRecord| d.has_body && function(d);
    // The Objective-C grammar reads a class before an unnamed namespace, and
    // all up to the next function, as that function's return type.
    for d in rest.iter().filter(|d| free(d)) {
        if let Some(o) = facts.definitions.iter_mut().find(|o| {
            o.end_byte == d.end_byte
                && o.start_byte < d.start_byte
                && o.simple_name == d.simple_name
                && !o.signature_hint.contains('(')
        }) {
            (o.start_byte, o.start_line) = (d.start_byte, d.start_line);
            o.signature_hint = d.signature_hint.clone();
        }
    }
    // A function of a namespace, which the Objective-C grammar reads through,
    // or its prototype.
    // Where the two end it apart, the C++ grammar is right.
    let mut scoped: std::collections::HashMap<(u32, &str, bool), &DefRecord> =
        std::collections::HashMap::new();
    for d in rest.iter().filter(|d| function(d)) {
        scoped.insert((d.start_byte, &d.simple_name, d.has_body), d);
        scoped.insert((d.end_byte, &d.simple_name, d.has_body), d);
    }
    for o in &mut facts.definitions {
        if o.variant == cgg_core::DefVariant::FreeFunction
            && let Some(d) = scoped
                .get(&(o.end_byte, &o.simple_name, o.has_body))
                .or_else(|| scoped.get(&(o.start_byte, &o.simple_name, o.has_body)))
        {
            o.qualified_name.clone_from(&d.qualified_name);
            o.declared_return.clone_from(&d.declared_return);
            (o.end_byte, o.end_line) = (d.end_byte, d.end_line);
        }
    }
    // A function whose return type (`std::map<A, B>`) the Objective-C
    // grammar cannot read, or one of a namespace it lost.
    let kept: std::collections::HashSet<&str> = facts
        .definitions
        .iter()
        .map(|d| d.simple_name.as_str())
        .collect();
    let mut lost: Vec<DefRecord> = rest
        .into_iter()
        .filter(|d| {
            free(d)
                && d.attributes.is_empty()
                && d.simple_name.bytes().any(|b| b.is_ascii_lowercase())
                && d.signature_hint.contains(&format!("{}(", d.simple_name))
                && !kept.contains(d.simple_name.as_str())
        })
        .collect();
    for d in &mut lost {
        d.variant = cgg_core::DefVariant::FreeFunction;
    }
    // The head of one of these, or of a member, read as a call of it.
    let named = |d: &DefRecord, r: &cgg_core::RefRecord, len: usize| {
        d.simple_name.trim_start_matches('~') == r.name
            && (d.start_byte..d.start_byte + len as u32).contains(&r.site_byte)
    };
    facts.references.retain(|r| {
        let i = found.partition_point(|d| d.start_byte <= r.site_byte);
        let head = |d: &DefRecord| {
            let sig = &d.signature_hint;
            named(d, r, sig.find('(').unwrap_or(sig.len()))
        };
        let in_head = i > 0 && head(&found[i - 1]);
        !in_head && !lost.iter().any(|d| named(d, r, d.signature_hint.len()))
    });
    facts.definitions.extend(found);
    facts.definitions.extend(lost);
}

/// Blanks in `out` what C++ has no syntax for, reading `code` (`out` with its
/// comments and literals blank): `@class A;`, `@available(…)`, the `@` of a
/// literal, the ownership qualifiers, and a block's `^(…)`, which becomes
/// the head of a lambda.
fn blank_objc_tokens(code: &[u8], out: &mut [u8]) {
    const QUALIFIERS: &[&[u8]] = &[
        b"__bridge",
        b"__bridge_retained",
        b"__bridge_transfer",
        b"__weak",
        b"__strong",
        b"__block",
        b"__unsafe_unretained",
    ];
    let close = pairs(code);
    let word = |i: usize| {
        code[i..]
            .iter()
            .take_while(|b| b.is_ascii_alphanumeric() || **b == b'_')
            .count()
    };
    let past = |open: usize| {
        (code.get(open) == Some(&b'('))
            .then(|| close.get(&open))
            .flatten()
            .map(|c| c + 1)
    };
    // `SOME_MACRO` on a line of its own, before a declaration.
    let alone = |from: usize, to: usize| {
        code[from..to]
            .iter()
            .all(|b| b.is_ascii_uppercase() || b.is_ascii_digit() || *b == b'_')
            && (from == 0 || code[from - 1] == b'\n')
            && code.get(to) == Some(&b'\n')
            && code[to..]
                .iter()
                .find(|b| !b.is_ascii_whitespace())
                .is_some_and(u8::is_ascii_alphabetic)
    };
    let mut i = 0;
    while i < code.len() {
        let to = match code[i] {
            b'@' => {
                let n = word(i + 1);
                let after = i + 1 + n;
                match &code[i + 1..after] {
                    b"class" | b"import" | b"protocol" => {
                        let end = code[i..].iter().position(|&b| b == b';');
                        let end = end.map_or(after, |p| i + p + 1);
                        blank(out, i, end, b"");
                        end
                    }
                    // A value: `@selector(…)`, `@available(…)`.
                    b"selector" | b"available" | b"encode" => {
                        let end = past(after).unwrap_or(after);
                        blank(out, i, end, b"0");
                        end
                    }
                    b"synchronized" | b"catch" => {
                        let open = after
                            + code[after..].iter().take_while(|b| **b == b' ').count();
                        let end = past(open).unwrap_or(after);
                        blank(out, i, end, b"");
                        end
                    }
                    // `@"…"`, `@[…]`, `@autoreleasepool {`, `@try {`.
                    _ => {
                        blank(out, i, after, b"");
                        after
                    }
                }
            }
            b'^' => {
                let at = i + 1 + code[i + 1..].iter().take_while(|b| **b == b' ').count();
                match (code.get(at), past(at)) {
                    // `(^name)(…)` declares one.
                    (Some(b'('), Some(end)) => blank(out, i, end, b"[]"),
                    (Some(b'{'), _) if i > 0 && code[i - 1] == b' ' => {
                        blank(out, i - 1, i + 1, b"[]");
                    }
                    (Some(b'{'), _) => blank(out, i, i + 1, b""),
                    _ => {}
                }
                i + 1
            }
            b'_' | b'a'..=b'z' | b'A'..=b'Z' => {
                let end = i + word(i);
                if QUALIFIERS.contains(&&code[i..end]) || alone(i, end) {
                    blank(out, i, end, b"");
                } else if &code[i..end] == b"for" {
                    // `for (id x in xs)`
                    let open = end
                        + code[end..]
                            .iter()
                            .take_while(|b| b.is_ascii_whitespace())
                            .count();
                    let head = past(open).map_or(&[][..], |to| &code[open..to]);
                    if let Some(p) = head.windows(4).position(|w| {
                        w[0].is_ascii_whitespace()
                            && &w[1..3] == b"in"
                            && !(w[3].is_ascii_alphanumeric() || w[3] == b'_')
                    }) && !head.contains(&b';')
                    {
                        blank(out, open + p + 1, open + p + 3, b":");
                    }
                }
                end
            }
            b'[' => match close.get(&i) {
                Some(&c) if is_message(code, &close, i, c) => {
                    blank(out, i, c + 1, b"0");
                    c + 1
                }
                _ => i + 1,
            },
            b'0'..=b'9' => i + word(i).max(1),
            _ => i + 1,
        };
        i = to;
    }
}

/// Blanks `out[from..to]` but for its line ends, with `with` at its start.
fn blank(out: &mut [u8], from: usize, to: usize, with: &[u8]) {
    for b in &mut out[from..to] {
        if *b != b'\n' {
            *b = b' ';
        }
    }
    out[from..from + with.len()].copy_from_slice(with);
}

/// Each bracket's closing one.
fn pairs(code: &[u8]) -> std::collections::HashMap<usize, usize> {
    let mut open: Vec<usize> = Vec::new();
    let mut out = std::collections::HashMap::new();
    for (i, b) in code.iter().enumerate() {
        let of = match b {
            b'(' | b'[' | b'{' => {
                open.push(i);
                continue;
            }
            b')' => b'(',
            b']' => b'[',
            b'}' => b'{',
            _ => continue,
        };
        if let Some(&at) = open.last()
            && code[at] == of
        {
            open.pop();
            out.insert(at, i);
        }
    }
    out
}

/// Whether `code[open..=close]` is a message, `[receiver word]` or
/// `[receiver word:…]`, and no subscript, lambda or attribute.
fn is_message(
    code: &[u8],
    pairs: &std::collections::HashMap<usize, usize>,
    open: usize,
    close: usize,
) -> bool {
    let word = |b: &u8| b.is_ascii_alphanumeric() || *b == b'_';
    let mut i = open + 1;
    let mut spaced = false;
    while i < close {
        let b = code[i];
        if b.is_ascii_whitespace() {
            spaced = true;
            i += 1;
            continue;
        }
        if matches!(b, b'(' | b'[') {
            let Some(&c) = pairs.get(&i) else {
                return false;
            };
            i = c + 1;
            // `[(Store *)x log]`, `[[A b]c]`.
            spaced = b == b'[';
            continue;
        }
        if spaced && i > open + 1 && word(&b) && !b.is_ascii_digit() {
            let end = i + code[i..close].iter().take_while(|b| word(b)).count();
            let next = code[end..close]
                .iter()
                .position(|b| !b.is_ascii_whitespace());
            match next.map(|n| end + n) {
                None => return true,
                Some(n) if code[n] == b':' && code[n + 1] != b':' => return true,
                _ => {}
            }
        }
        if matches!(b, b',' | b';' | b'=' | b'&' | b'{') {
            return false;
        }
        spaced = false;
        i += 1;
    }
    false
}
