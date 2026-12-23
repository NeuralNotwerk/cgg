//! Functions that are a second name for another one.
//!
//! `extern int f(int) __attribute__((alias("impl")));` defines `f`: the
//! linker gives `impl`'s code that name too. Most C libraries write it
//! through a macro (`weak_alias(impl, f);`), which the grammar reads as a
//! call. Each becomes a definition of `f` that calls `impl`, so a call of
//! `f` anywhere reaches the body.
//!
//! The form is recognised by the attribute, in a declaration or in what a
//! macro of the tree expands to, never by the macro's name.

use std::collections::{HashMap, HashSet};

use cgg_core::{
    DefRecord, DefVariant, FileFacts, FnMacro, MacroInvocation, RefRecord,
    facts::SymbolAlias,
};

use super::super::c_family::{T, Tok, lex};
use super::substitute;

/// How many macros deep an aliasing macro may be defined.
const NESTED: usize = 3;

/// The declarations of `src` that carry an `alias` attribute.
pub(in crate::plugins) fn scan(src: &[u8]) -> Vec<SymbolAlias> {
    let words = |s: &str| s.contains("alias") && s.contains("__attribute");
    if !std::str::from_utf8(src).map_or_else(|_| true, words) {
        return Vec::new();
    }
    let toks = lex(src);
    let text = |t: &T| std::str::from_utf8(&src[t.start..t.end]).unwrap_or("");
    let ends_item = |t: &T| matches!(t.kind, Tok::Punct(b';' | b'{' | b'}'));
    let mut out = Vec::new();
    for (i, t) in toks.iter().enumerate() {
        if t.kind != Tok::Ident || !matches!(text(t), "alias" | "__alias__") {
            continue;
        }
        let [open, close, ..] = &toks[i + 1..] else {
            continue;
        };
        // The lexer drops strings, so the target sits between the two.
        if open.kind != Tok::Punct(b'(') || close.kind != Tok::Punct(b')') {
            continue;
        }
        let Some(target) = std::str::from_utf8(&src[open.end..close.start])
            .ok()
            .and_then(string_value)
        else {
            continue;
        };
        let from = toks[..i].iter().rposition(ends_item).map_or(0, |p| p + 1);
        let to = i + toks[i..]
            .iter()
            .position(ends_item)
            .unwrap_or(toks.len() - i);
        if toks.get(to).is_some_and(|t| t.kind != Tok::Punct(b';')) {
            continue;
        }
        let Some(name) = declared_name(&toks[from..to], i - from, &text) else {
            continue;
        };
        if name != target {
            out.push(SymbolAlias {
                name: name.to_string(),
                target,
                weak: toks[from..to]
                    .iter()
                    .any(|t| matches!(text(t), "weak" | "__weak__")),
                start_byte: toks[from].start as u32,
                end_byte: toks[to - 1].end as u32,
                line: 1 + src[..toks[from].start]
                    .iter()
                    .filter(|b| **b == b'\n')
                    .count() as u32,
            });
        }
    }
    out
}

/// The text of adjacent string literals (`"f"`, `"" "f"`) naming a symbol.
fn string_value(s: &str) -> Option<String> {
    let mut out = String::new();
    let mut rest = s.trim();
    while let Some(r) = rest.strip_prefix('"') {
        let (piece, tail) = r.split_once('"')?;
        out.push_str(piece);
        rest = tail.trim_start();
    }
    (rest.is_empty()
        && out.starts_with(|c: char| c.is_ascii_alphabetic() || c == '_')
        && out.bytes().all(|c| c.is_ascii_alphanumeric() || c == b'_'))
    .then_some(out)
}

/// The name a declaration declares, its attributes and `asm` labels left
/// out: the one before a parameter list, else the last one
/// (`extern __typeof(impl) f`).
fn declared_name<'a>(
    item: &[T],
    alias: usize,
    text: &impl Fn(&T) -> &'a str,
) -> Option<&'a str> {
    let mut left: Vec<&T> = Vec::new();
    let mut i = 0;
    let mut saw_attribute = false;
    while i < item.len() {
        let skipped = item[i].kind == Tok::Ident
            && matches!(
                text(&item[i]),
                "__attribute__"
                    | "__attribute"
                    | "__asm__"
                    | "__asm"
                    | "asm"
                    | "__typeof"
                    | "__typeof__"
                    | "typeof"
                    | "__declspec"
            )
            && item.get(i + 1).is_some_and(|t| t.kind == Tok::Punct(b'('));
        if !skipped {
            left.push(&item[i]);
            i += 1;
            continue;
        }
        let start = i;
        let mut depth = 0usize;
        i += 1;
        while i < item.len() {
            match item[i].kind {
                Tok::Punct(b'(') => depth += 1,
                Tok::Punct(b')') => depth -= 1,
                _ => {}
            }
            i += 1;
            if depth == 0 {
                break;
            }
        }
        saw_attribute |=
            text(&item[start]).starts_with("__attribute") && (start..i).contains(&alias);
    }
    if !saw_attribute {
        return None;
    }
    let ident = |t: &&T| t.kind == Tok::Ident;
    left.windows(2)
        .find(|w| ident(&w[0]) && w[1].kind == Tok::Punct(b'('))
        .map(|w| w[0])
        .or_else(|| left.iter().rfind(|t| ident(t)).copied())
        .map(text)
}

/// Turns every alias of the run whose target the same file defines into a
/// definition that calls it.
pub(super) fn settle(
    files: &mut [&mut FileFacts],
    macros: &[Vec<FnMacro>],
    invocations: &[Vec<MacroInvocation>],
) {
    // The macros that declare one, and those that only invoke such a macro
    // (`#define strong_alias(n, a) _strong_alias (n, a)`).
    let mut aliasing: HashMap<&str, Vec<&FnMacro>> = HashMap::new();
    for m in macros.iter().flatten() {
        if m.body.contains("alias") && m.body.contains("__attribute") {
            aliasing.entry(&m.name).or_default().push(m);
        }
    }
    if !aliasing.is_empty() {
        for _ in 1..NESTED {
            let more: Vec<&FnMacro> = macros
                .iter()
                .flatten()
                .filter(|m| {
                    invoked(&m.body).is_some_and(|(n, _)| aliasing.contains_key(n))
                        && !aliasing.contains_key(m.name.as_str())
                })
                .collect();
            if more.is_empty() {
                break;
            }
            for m in more {
                aliasing.entry(&m.name).or_default().push(m);
            }
        }
    }
    let mut aliases: Vec<Vec<SymbolAlias>> = Vec::with_capacity(files.len());
    for (fi, facts) in files.iter_mut().enumerate() {
        let mut found = std::mem::take(&mut facts.symbol_aliases);
        if !aliasing.is_empty() {
            for inv in &invocations[fi] {
                let Some(ms) = aliasing.get(inv.name.as_str()) else {
                    continue;
                };
                let expanded = ms
                    .iter()
                    .filter_map(|m| expansion(m, &inv.args, &aliasing))
                    .map(|text| scan(text.as_bytes()))
                    .find(|v| !v.is_empty());
                // The invocation's first byte belongs to the reference that
                // credits the macro.
                found.extend(expanded.into_iter().flatten().map(|a| SymbolAlias {
                    start_byte: inv.start_byte + 1,
                    end_byte: inv.end_byte,
                    line: inv.line,
                    ..a
                }));
            }
        }
        aliases.push(found);
    }
    // The functions of the tree that could take a weak alias's place.
    let weak: HashSet<&str> = aliases
        .iter()
        .flatten()
        .filter(|a| a.weak)
        .map(|a| a.name.as_str())
        .collect();
    let mut strong: HashSet<String> = HashSet::new();
    if !weak.is_empty() {
        strong.extend(
            files
                .iter()
                .flat_map(|f| &f.definitions)
                .filter(|d| {
                    d.has_body && weak.contains(d.simple_name.as_str()) && !is_static(d)
                })
                .map(|d| d.simple_name.clone()),
        );
    }
    for (facts, found) in files.iter_mut().zip(aliases) {
        if !found.is_empty() {
            define(facts, found, &strong);
        }
    }
}

fn is_static(d: &DefRecord) -> bool {
    d.signature_hint
        .split(|c: char| !(c.is_ascii_alphanumeric() || c == '_'))
        .take_while(|w| *w != d.simple_name)
        .any(|w| w == "static")
}

/// `text` as one macro invocation: its name and arguments.
fn invoked(text: &str) -> Option<(&str, &str)> {
    let text = text.trim().trim_end_matches(';').trim_end();
    let (name, args) = text.strip_suffix(')')?.split_once('(')?;
    let name = name.trim_end();
    (!name.is_empty() && name.bytes().all(|c| c.is_ascii_alphanumeric() || c == b'_'))
        .then_some((name, args))
}

fn expansion(
    m: &FnMacro,
    args: &str,
    aliasing: &HashMap<&str, Vec<&FnMacro>>,
) -> Option<String> {
    let mut text = substitute(m, args)?;
    for _ in 1..NESTED {
        let Some(next) = invoked(&text).and_then(|(name, args)| {
            aliasing.get(name)?.iter().find_map(|m| substitute(m, args))
        }) else {
            break;
        };
        text = next;
    }
    Some(text)
}

fn define(facts: &mut FileFacts, found: Vec<SymbolAlias>, strong: &HashSet<String>) {
    let mut bodies: HashMap<&str, usize> = HashMap::new();
    let mut seen: HashSet<&str> = HashSet::new();
    let wanted: HashSet<&str> = found
        .iter()
        .flat_map(|a| [a.target.as_str(), a.name.as_str()])
        .collect();
    for (i, d) in facts.definitions.iter().enumerate() {
        let name = d.simple_name.as_str();
        if d.has_body && d.variant == DefVariant::FreeFunction && wanted.contains(name) {
            bodies.entry(name).or_insert(i);
        }
    }
    let mut made: Vec<(DefRecord, RefRecord)> = Vec::new();
    for a in &found {
        // An alias's target is defined in its own translation unit; one
        // that is not here is a variable, or cgg does not read it.
        let chained = seen.contains(a.target.as_str());
        let Some(target) = bodies
            .get(a.target.as_str())
            .map(|i| &facts.definitions[*i])
        else {
            continue;
        };
        if bodies.contains_key(a.name.as_str()) || chained || !seen.insert(&a.name) {
            continue;
        }
        // A weak name for a private stand-in (`static void dummy(void) {}`,
        // `weak_alias(dummy, __wait_all);`) is what runs only when nothing
        // else defines it, and the tree does.
        if a.weak && strong.contains(&a.name) && is_static(target) {
            facts.name_mentions.push(cgg_core::NameMention {
                name: a.target.clone(),
                via: "symbol-alias".into(),
                site_line: a.line,
                site_byte: a.start_byte,
            });
            continue;
        }
        let params = target
            .signature_hint
            .rfind(&a.target)
            .map_or("()", |p| &target.signature_hint[p + a.target.len()..]);
        made.push((
            DefRecord {
                simple_name: a.name.clone(),
                qualified_name: a.name.clone(),
                variant: DefVariant::FreeFunction,
                start_line: a.line,
                end_line: a.line,
                start_byte: a.start_byte,
                end_byte: a.end_byte,
                signature_hint: format!("{}{}", a.name, params.trim_end()),
                attributes: vec![format!("alias:{}", a.target)],
                has_body: true,
                ..Default::default()
            },
            RefRecord {
                name: a.target.clone(),
                site_line: a.line,
                site_byte: a.start_byte,
                ..Default::default()
            },
        ));
    }
    for (d, r) in made {
        // What the grammar made of the declaration or the invocation.
        facts.definitions.retain(|p| {
            p.has_body
                || !(d.start_byte..d.end_byte).contains(&p.start_byte)
                || p.attributes.iter().any(|a| a == "macro")
        });
        facts.definitions.push(d);
        facts.references.push(r);
    }
}
