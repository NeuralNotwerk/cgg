//! Calls spelled in C macro replacement lists. These belong to the
//! invocation's C scope, not the file (often a header) that spells them.

use std::collections::HashMap;
use std::path::Path;

use cgg_core::{FileFacts, FnMacro, RefRecord, facts::CMacroDirective};
use tree_sitter::{Node, Parser};

use super::{INCLUDE_DEPTH, MAX_EXPANSION_BYTES, Tok, lex, normalize};

pub(in crate::plugins) fn non_function_directive(
    node: Node,
    src: &[u8],
) -> Option<CMacroDirective> {
    let byte = node.start_byte() as u32;
    if node.kind() == "preproc_def" {
        let name = node.child_by_field_name("name")?.utf8_text(src).ok()?;
        return Some(CMacroDirective::Object {
            name: name.into(),
            byte,
        });
    }
    let directive = node.child_by_field_name("directive")?.utf8_text(src).ok()?;
    if directive.strip_prefix('#')?.trim() != "undef" {
        return None;
    }
    let arg = node.child_by_field_name("argument")?.utf8_text(src).ok()?;
    let name = lex(arg)?.into_iter().find(|t| *t != Tok::Ws)?;
    let Tok::Ident(name) = name else { return None };
    Some(CMacroDirective::Undef {
        name: name.into(),
        byte,
        conditional: conditional(node, src),
    })
}

pub(in crate::plugins) fn conditional(node: Node, src: &[u8]) -> bool {
    let mut parent = node.parent();
    while let Some(n) = parent {
        match n.kind() {
            "preproc_if" | "preproc_else" | "preproc_elif" | "preproc_elifdef" => {
                return true;
            }
            "preproc_ifdef" if !include_guard(n, src) => return true,
            _ => parent = n.parent(),
        }
    }
    false
}

/// A file-enclosing `#ifndef NAME` with a leading `#define NAME` and no
/// alternative is read as an include guard, not a configuration choice.
fn include_guard(node: Node, src: &[u8]) -> bool {
    if node.child(0).is_none_or(|n| n.kind() != "#ifndef")
        || node.parent().is_none_or(|n| n.kind() != "translation_unit")
        || node.child_by_field_name("alternative").is_some()
    {
        return false;
    }
    let mut siblings = node.parent().unwrap().walk();
    if node
        .parent()
        .unwrap()
        .named_children(&mut siblings)
        .any(|n| n != node && n.kind() != "comment")
    {
        return false;
    }
    let Some(name) = node.child_by_field_name("name") else {
        return false;
    };
    let mut next = name.next_named_sibling();
    while let Some(n) = next {
        if n.kind() != "comment" {
            return n.kind() == "preproc_def"
                && n.child_by_field_name("name")
                    .is_some_and(|d| src[d.byte_range()] == src[name.byte_range()]);
        }
        next = n.next_named_sibling();
    }
    false
}

type MacroId = (usize, usize);

#[derive(Clone, Copy)]
enum Binding {
    Function(MacroId),
    Blocked,
    Undef,
}

struct Definition {
    file: usize,
    byte: u32,
    binding: Binding,
}

struct Include {
    file: usize,
    byte: u32,
    conditional: bool,
}

struct Index<'a> {
    names: HashMap<&'a str, Vec<Definition>>,
    includes: Vec<Vec<Include>>,
}

impl Index<'_> {
    /// An exact quoted include can contribute one definition. Do not pick
    /// one of several active candidates or resolve through a guessed path.
    fn lookup(&self, file: usize, byte: u32, name: &str) -> Option<Binding> {
        let defs = self.names.get(name)?;
        self.in_scope(
            file,
            byte,
            defs,
            &mut [usize::MAX; INCLUDE_DEPTH as usize + 1],
            0,
            &mut 128,
        )
    }

    fn in_scope(
        &self,
        file: usize,
        byte: u32,
        defs: &[Definition],
        path: &mut [usize],
        depth: usize,
        budget: &mut usize,
    ) -> Option<Binding> {
        if path[..depth].contains(&file) {
            return None;
        }
        if depth == path.len() || *budget == 0 {
            return Some(Binding::Blocked);
        }
        *budget -= 1;
        path[depth] = file;
        let defs_here = || defs.iter().filter(|d| d.file == file && d.byte < byte);
        let reset = defs_here()
            .filter(|d| matches!(d.binding, Binding::Undef))
            .map(|d| d.byte)
            .max();
        let after_reset = |b| reset.is_none_or(|r| r < b);
        let mut choices = defs_here()
            .filter(|d| after_reset(d.byte))
            .map(|d| d.binding);
        let local = choices.next();
        if choices.next().is_some() || matches!(local, Some(Binding::Blocked)) {
            return Some(Binding::Blocked);
        }
        let mut found = local;
        for inc in &self.includes[file] {
            if inc.byte >= byte || !after_reset(inc.byte) {
                continue;
            }
            if let Some(binding) =
                self.in_scope(inc.file, u32::MAX, defs, path, depth + 1, budget)
            {
                if inc.conditional || !matches!(binding, Binding::Function(_)) {
                    return Some(Binding::Blocked);
                }
                if let (Some(Binding::Function(a)), Binding::Function(b)) =
                    (found, binding)
                    && a != b
                {
                    return Some(Binding::Blocked);
                }
                found = Some(binding);
            }
        }
        found.or(reset.map(|_| Binding::Undef))
    }
}

pub(super) fn expand(files: &mut [&mut FileFacts], macros: &[Vec<FnMacro>]) {
    let directives: Vec<_> = files
        .iter_mut()
        .map(|f| std::mem::take(&mut f.c_macro_directives))
        .collect();
    if !files.iter().zip(macros).any(|(f, ms)| {
        f.language == "c" && ms.iter().any(|m| !m.conditional && m.body.contains('('))
    }) {
        return;
    }
    let mut names: HashMap<&str, Vec<Definition>> = HashMap::new();
    for (file, (facts, ms)) in files.iter().zip(macros).enumerate() {
        if facts.language != "c" {
            continue;
        }
        for (i, m) in ms.iter().enumerate() {
            let binding = if m.conditional {
                Binding::Blocked
            } else {
                Binding::Function((file, i))
            };
            names.entry(&m.name).or_default().push(Definition {
                file,
                byte: m.start_byte,
                binding,
            });
        }
        for d in &directives[file] {
            let (name, byte, binding) = match d {
                CMacroDirective::Object { name, byte } => (name, *byte, Binding::Blocked),
                CMacroDirective::Undef {
                    name,
                    byte,
                    conditional,
                } => (
                    name,
                    *byte,
                    if *conditional {
                        Binding::Blocked
                    } else {
                        Binding::Undef
                    },
                ),
                CMacroDirective::ConditionalInclude(_) => continue,
            };
            names.entry(name).or_default().push(Definition {
                file,
                byte,
                binding,
            });
        }
    }
    let paths: HashMap<_, _> = files
        .iter()
        .enumerate()
        .filter(|(_, f)| f.language == "c")
        .map(|(i, f)| (normalize(&f.path), i))
        .collect();
    let includes = files
        .iter()
        .zip(&directives)
        .map(|(f, dirs)| {
            let dir = f.path.parent().unwrap_or(Path::new(""));
            f.imports
                .iter()
                .filter(|i| i.kind == "include")
                .filter_map(|i| {
                    let &file = paths.get(&normalize(&dir.join(&i.path)))?;
                    let conditional =
                        dirs.contains(&CMacroDirective::ConditionalInclude(i.site_byte));
                    Some(Include {
                        file,
                        byte: i.site_byte,
                        conditional,
                    })
                })
                .collect()
        })
        .collect();
    let index = Index { names, includes };
    let mut cache = HashMap::new();
    let mut parser = Parser::new();
    parser
        .set_language(&tree_sitter_c::LANGUAGE.into())
        .expect("bundled C grammar");
    for (file, f) in files
        .iter_mut()
        .enumerate()
        .filter(|(_, f)| f.language == "c")
    {
        let mut refs: Vec<RefRecord> = Vec::new();
        for site in &f.references {
            if !site.receiver_hint.is_empty() || site.dot_call || site.value_ref {
                continue;
            }
            let Some(Binding::Function(id)) =
                index.lookup(file, site.site_byte, &site.name)
            else {
                continue;
            };
            let calls = cache
                .entry(id)
                .or_insert_with(|| calls(&macros[id.0][id.1], &mut parser));
            let is_macro = |name| {
                matches!(
                    index.lookup(file, site.site_byte, name),
                    Some(Binding::Function(_) | Binding::Blocked)
                )
            };
            let start = refs.len();
            for (name, outer) in calls {
                if is_macro(name.as_str())
                    || outer.iter().any(|p| is_macro(p))
                    || refs[start..].iter().any(|r| r.name == *name)
                {
                    continue;
                }
                refs.push(RefRecord {
                    name: name.clone(),
                    site_byte: site.site_byte,
                    site_line: site.site_line,
                    ..Default::default()
                });
            }
        }
        f.c_macro_body_refs = refs;
    }
}

/// The outer call names matter: a macro may discard its arguments, so
/// `MACRO(helper())` does not by itself make `helper` an executable call.
fn calls(m: &FnMacro, parser: &mut Parser) -> Vec<(String, Vec<String>)> {
    if m.body.len() > MAX_EXPANSION_BYTES || !m.body.contains('(') {
        return Vec::new();
    }
    let mut text = String::with_capacity(m.body.len() + 28);
    text.push_str("void cgg_macro(void) {\n");
    // C splices physical lines before lexing, even inside an identifier.
    let mut rest = m.body.as_str();
    while let Some(i) = rest.find('\\') {
        text.push_str(&rest[..i]);
        rest = &rest[i + 1..];
        if let Some(tail) = rest
            .strip_prefix("\r\n")
            .or_else(|| rest.strip_prefix('\n'))
        {
            rest = tail;
        } else {
            text.push('\\');
        }
    }
    text.push_str(rest);
    text.push_str("\n;\n}");
    if text.contains('#')
        && lex(&text)
            .is_none_or(|ts| ts.iter().any(|t| matches!(t, Tok::Other("#" | "##"))))
    {
        return Vec::new();
    }
    let Some(tree) = parser.parse(&text, None) else {
        return Vec::new();
    };
    if tree.root_node().has_error() || crate::exceeds_depth(&tree, 4000) {
        return Vec::new();
    }
    let Some(body) = tree
        .root_node()
        .named_child(0)
        .and_then(|n| n.child_by_field_name("body"))
    else {
        return Vec::new();
    };
    let locals = crate::locals::collect("c", &tree, text.as_bytes());
    let mut out = Vec::new();
    let mut pending = vec![body];
    while let Some(n) = pending.pop() {
        if matches!(
            n.kind(),
            "sizeof_expression"
                | "alignof_expression"
                | "generic_expression"
                | "typeof_specifier"
                | "function_definition"
        ) {
            continue;
        }
        if n.kind() == "call_expression" {
            let mut outer = Vec::new();
            let mut cur = Some(n);
            let mut shadowed = false;
            while let Some(call) = cur {
                if call.kind() == "call_expression" {
                    let Some(f) = call
                        .child_by_field_name("function")
                        .filter(|f| f.kind() == "identifier")
                    else {
                        shadowed = true;
                        break;
                    };
                    let name = &text[f.byte_range()];
                    let byte = f.start_byte() as u32;
                    if m.params.iter().any(|p| p == name)
                        || locals.iter().any(|b| {
                            b.name == name && b.start_byte <= byte && byte < b.end_byte
                        })
                    {
                        shadowed = true;
                        break;
                    }
                    outer.push(name);
                }
                cur = call.parent().filter(|p| *p != body);
            }
            if !shadowed && let Some((name, outer)) = outer.split_first() {
                out.push((
                    (*name).to_string(),
                    outer.iter().map(|s| (*s).to_string()).collect(),
                ));
            }
        }
        let mut cursor = n.walk();
        pending.extend(n.named_children(&mut cursor));
    }
    out.reverse();
    out
}
