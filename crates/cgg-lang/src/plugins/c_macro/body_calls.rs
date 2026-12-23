//! Calls spelled in C macro replacement lists. These belong to the
//! invocation's C scope, not the file (often a header) that spells them.

use std::collections::HashMap;
use std::path::Path;

use cgg_core::{FileFacts, FnMacro, RefRecord, facts::CMacroDirective};
use tree_sitter::{Node, Parser};

use super::{INCLUDE_DEPTH, MAX_EXPANSION_BYTES, Tok, lex, normalize};

/// C23's `__VA_OPT__(…)`: its contents vanish when the invocation has no
/// variadic arguments, so a call inside it is not unconditional.
const VA_OPT: &str = "__VA_OPT__";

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

/// A call being walked, as the C and C++ walkers keep them on a stack:
/// what a call nested in its arguments needs to know about it (see
/// [`arg_nesting`]).
pub(in crate::plugins) struct ArgFrame {
    /// The callee, when it is a plain identifier (a possible macro).
    name: Option<String>,
    /// The argument list's byte range.
    start: u32,
    end: u32,
    /// The first byte of each argument, in order.
    arg_starts: Vec<u32>,
}

impl ArgFrame {
    pub(in crate::plugins) fn of(call: Node, src: &[u8]) -> Self {
        let name = call
            .child_by_field_name("function")
            .filter(|f| f.kind() == "identifier")
            .and_then(|f| f.utf8_text(src).ok())
            .map(str::to_string);
        let args = call
            .child_by_field_name("arguments")
            .filter(|a| a.kind() == "argument_list");
        let (start, end, arg_starts) = match (&name, args) {
            (Some(_), Some(args)) => {
                let mut c = args.walk();
                let starts = args
                    .named_children(&mut c)
                    .filter(|a| a.kind() != "comment")
                    .map(|a| a.start_byte() as u32)
                    .collect();
                (args.start_byte() as u32, args.end_byte() as u32, starts)
            }
            _ => (0, 0, Vec::new()),
        };
        Self {
            name,
            start,
            end,
            arg_starts,
        }
    }
}

/// The calls whose argument lists hold the call starting at `byte`,
/// innermost first: each identifier callee with the index of the argument
/// the call sits in, read off the walker's stack of enclosing calls.
/// Empty for a call no other call's arguments hold. Read by [`expand`]: a
/// macro invocation passed to a macro that drops or stringizes that
/// argument (`DISCARD(INNER())`) is never expanded, so its replacement
/// list calls nothing.
pub(in crate::plugins) fn arg_nesting(
    frames: &[ArgFrame],
    byte: u32,
) -> Vec<(String, u32)> {
    frames
        .iter()
        .rev()
        .filter(|f| f.start < byte && byte < f.end)
        .filter_map(|f| {
            let index = f
                .arg_starts
                .partition_point(|&s| s <= byte)
                .checked_sub(1)?;
            Some((f.name.clone()?, index as u32))
        })
        .collect()
}

/// Whether an invocation of `m` evaluates its argument `index`: the
/// parameter appears in the replacement list as a plain token, not only
/// stringized (`#x`) or pasted (`a ## x`). An argument past the named
/// parameters belongs to the variadic one.
fn evaluates_argument(m: &FnMacro, index: u32) -> bool {
    let Some(param) = m
        .params
        .get(index as usize)
        .or_else(|| m.variadic.then(|| m.params.last()).flatten())
    else {
        return false;
    };
    let Some(toks) = lex(&m.body) else {
        return false;
    };
    let toks: Vec<&Tok> = toks.iter().filter(|t| **t != Tok::Ws).collect();
    toks.iter().enumerate().any(|(i, t)| {
        **t == Tok::Ident(param)
            && !matches!(
                i.checked_sub(1).map(|j| toks[j]),
                Some(Tok::Other("#" | "##"))
            )
            && !matches!(toks.get(i + 1), Some(Tok::Other("##")))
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

#[derive(Clone)]
enum Binding {
    Function(MacroId),
    /// The definitions of several preprocessor branches, or one that may
    /// not be compiled: whichever the build picks.
    Several(Vec<MacroId>),
    Blocked,
    Undef,
}

impl Binding {
    /// The function-like macros this may be.
    fn functions(&self) -> &[MacroId] {
        match self {
            Binding::Function(id) => std::slice::from_ref(id),
            Binding::Several(ids) => ids,
            Binding::Blocked | Binding::Undef => &[],
        }
    }

    /// Either of two bindings, or `Blocked` when one is no function or
    /// there are too many to follow.
    fn or(&self, other: &Binding) -> Binding {
        let mut ids = self.functions().to_vec();
        for id in other.functions() {
            if !ids.contains(id) {
                ids.push(*id);
            }
        }
        if self.functions().is_empty()
            || other.functions().is_empty()
            || ids.len() > MAX_ALTERNATIVES
        {
            return Binding::Blocked;
        }
        match (self, ids.as_slice()) {
            (Binding::Function(_), [_]) if matches!(other, Binding::Function(_)) => {
                self.clone()
            }
            _ => Binding::Several(ids),
        }
    }
}

/// How many branches' definitions of one macro are followed.
const MAX_ALTERNATIVES: usize = 8;

struct Definition {
    file: usize,
    byte: u32,
    binding: Binding,
}

struct Include {
    file: usize,
    byte: u32,
    conditional: bool,
    /// Found under an include root rather than beside the includer.
    rooted: bool,
}

struct Index<'a> {
    names: HashMap<&'a str, Vec<Definition>>,
    includes: Vec<Vec<Include>>,
}

impl Index<'_> {
    /// The definition in effect at `byte`, through the includes that name
    /// a file exactly; when those bring none, through the ones only one
    /// file of the tree matches under some include root too.
    fn lookup(&self, file: usize, byte: u32, name: &str) -> Option<Binding> {
        let defs = self.names.get(name)?;
        [false, true].into_iter().find_map(|rooted| {
            self.in_scope(
                file,
                byte,
                (defs, rooted),
                &mut [usize::MAX; INCLUDE_DEPTH as usize + 1],
                0,
                &mut 128,
            )
            // Behind a guessed include, a macro that cannot be followed
            // (a conditional `#define f z_f`) is none.
            .filter(|b| !(rooted && matches!(b, Binding::Blocked)))
        })
    }

    fn in_scope(
        &self,
        file: usize,
        byte: u32,
        (defs, rooted): (&[Definition], bool),
        path: &mut [usize],
        depth: usize,
        budget: &mut usize,
    ) -> Option<Binding> {
        if path[..depth].contains(&file) {
            return None;
        }
        if depth == path.len() || *budget == 0 {
            // Behind a guessed include the files not read are passed over.
            return (!rooted).then_some(Binding::Blocked);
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
            .map(|d| d.binding.clone());
        let first = choices.next();
        let mut found = first.map(|b| choices.fold(b, |a, b| a.or(&b)));
        if matches!(found, Some(Binding::Blocked)) {
            return found;
        }
        for inc in &self.includes[file] {
            if inc.byte >= byte || !after_reset(inc.byte) || (inc.rooted && !rooted) {
                continue;
            }
            if let Some(mut binding) =
                self.in_scope(inc.file, u32::MAX, (defs, rooted), path, depth + 1, budget)
            {
                if inc.conditional
                    && let Binding::Function(id) = binding
                {
                    binding = Binding::Several(vec![id]);
                }
                let merged = found.as_ref().map_or(binding.clone(), |f| f.or(&binding));
                if merged.functions().is_empty() {
                    return Some(Binding::Blocked);
                }
                found = Some(merged);
            }
        }
        found.or(reset.map(|_| Binding::Undef))
    }
}

/// The languages whose files share one preprocessor model here.
fn is_c_or_cpp(language: &str) -> bool {
    matches!(language, "c" | "cpp")
}

pub(super) fn expand(files: &mut [&mut FileFacts], macros: &[Vec<FnMacro>]) {
    let directives: Vec<_> = files
        .iter_mut()
        .map(|f| std::mem::take(&mut f.c_macro_directives))
        .collect();
    let mut nestings: Vec<_> = files
        .iter_mut()
        .map(|f| std::mem::take(&mut f.c_macro_arg_nesting))
        .collect();
    if !files.iter().zip(macros).any(|(f, ms)| {
        is_c_or_cpp(&f.language) && ms.iter().any(|m| m.body.contains('('))
    }) {
        return;
    }
    let mut names: HashMap<&str, Vec<Definition>> = HashMap::new();
    for (file, (facts, ms)) in files.iter().zip(macros).enumerate() {
        if !is_c_or_cpp(&facts.language) {
            continue;
        }
        for (i, m) in ms.iter().enumerate() {
            let binding = if m.conditional {
                Binding::Several(vec![(file, i)])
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
        .filter(|(_, f)| is_c_or_cpp(&f.language))
        .map(|(i, f)| (normalize(&f.path), i))
        .collect();
    let mut by_last: HashMap<&std::ffi::OsStr, Vec<usize>> = HashMap::new();
    for (path, &i) in &paths {
        if let Some(last) = path.file_name() {
            by_last.entry(last).or_default().push(i);
        }
    }
    // The one file of the tree an `#include` path can name.
    let under_a_root = |inc: &str| {
        let inc = inc.trim_start_matches("./").trim_start_matches("../");
        let last = Path::new(inc).file_name()?;
        let mut hits = by_last
            .get(last)?
            .iter()
            .copied()
            .filter(|&i| files[i].path.ends_with(inc));
        hits.next().filter(|_| hits.next().is_none())
    };
    // `<lib/x.h>`, but not the toolchain's `<string.h>`.
    let is_rooted = |i: &cgg_core::ImportRecord| {
        i.kind == "system-include" && cgg_core::stdlib::c_header_class(&i.path).is_none()
    };
    let includes = files
        .iter()
        .zip(&directives)
        .map(|(f, dirs)| {
            let dir = f.path.parent().unwrap_or(Path::new(""));
            let quoted = |i: &cgg_core::ImportRecord| i.kind == "include";
            f.imports
                .iter()
                .filter(|i| is_c_or_cpp(&f.language) && (quoted(i) || is_rooted(i)))
                .filter_map(|i| {
                    let exact = quoted(i)
                        .then(|| paths.get(&normalize(&dir.join(&i.path))))
                        .flatten();
                    let file = exact.copied().or_else(|| under_a_root(&i.path))?;
                    let conditional =
                        dirs.contains(&CMacroDirective::ConditionalInclude(i.site_byte));
                    Some(Include {
                        file,
                        byte: i.site_byte,
                        conditional,
                        rooted: exact.is_none(),
                    })
                })
                .collect()
        })
        .collect();
    let index = Index { names, includes };
    let mut cache = HashMap::new();
    // A replacement list is read in the language of the file defining
    // the macro (a C header's macros as C, even from a C++ file).
    let mut c_parser = Parser::new();
    c_parser
        .set_language(&tree_sitter_c::LANGUAGE.into())
        .expect("bundled C grammar");
    let mut cpp_parser = Parser::new();
    cpp_parser
        .set_language(&tree_sitter_cpp::LANGUAGE.into())
        .expect("bundled C++ grammar");
    let cpp_files: Vec<bool> = files.iter().map(|f| f.language == "cpp").collect();
    for (file, f) in files
        .iter_mut()
        .enumerate()
        .filter(|(_, f)| is_c_or_cpp(&f.language))
    {
        let mut refs: Vec<RefRecord> = Vec::new();
        let nesting: HashMap<u32, Vec<(String, u32)>> =
            std::mem::take(&mut nestings[file]).into_iter().collect();
        for site in &f.references {
            if !site.receiver_hint.is_empty() || site.dot_call || site.value_ref {
                continue;
            }
            let Some(binding) = index.lookup(file, site.site_byte, &site.name) else {
                continue;
            };
            if binding.functions().is_empty() {
                continue;
            }
            // An invocation handed to a macro is expanded only if that
            // macro evaluates the argument; an unknown macro may not.
            let discarded = nesting.get(&site.site_byte).is_some_and(|outer| {
                outer.iter().any(|(name, arg)| {
                    match index.lookup(file, site.site_byte, name) {
                        Some(Binding::Undef) | None => false,
                        Some(b) => !b
                            .functions()
                            .iter()
                            .any(|o| evaluates_argument(&macros[o.0][o.1], *arg)),
                    }
                })
            });
            if discarded {
                continue;
            }
            let is_macro = |name: &str| {
                matches!(
                    index.lookup(file, site.site_byte, name),
                    Some(Binding::Function(_) | Binding::Several(_) | Binding::Blocked)
                )
            };
            // A macro around a call in the body: `unlikely(f(x))` still
            // makes the call when it evaluates all it is given.
            let hides = |name: &str| {
                is_macro(name)
                    && !index.lookup(file, site.site_byte, name).is_some_and(|b| {
                        b.functions().iter().any(|o| {
                            let m = &macros[o.0][o.1];
                            !m.params.is_empty()
                                && (0..m.params.len() as u32)
                                    .all(|i| evaluates_argument(m, i))
                        })
                    })
            };
            let start = refs.len();
            for &id in binding.functions() {
                let calls = cache.entry(id).or_insert_with(|| {
                    if cpp_files[id.0] {
                        calls(&macros[id.0][id.1], &mut cpp_parser, "cpp")
                    } else {
                        calls(&macros[id.0][id.1], &mut c_parser, "c")
                    }
                });
                for (name, scope, outer) in calls {
                    if (scope.is_empty() && is_macro(name))
                        || outer.iter().any(|p| hides(p))
                        || refs[start..]
                            .iter()
                            .any(|r| r.name == *name && r.receiver_hint == *scope)
                    {
                        continue;
                    }
                    // `ns::f()` in a C++ replacement list: a scope path, read
                    // like the same call written in the function.
                    refs.push(RefRecord {
                        name: name.clone(),
                        receiver_hint: scope.clone(),
                        path_receiver: !scope.is_empty(),
                        site_byte: site.site_byte,
                        site_line: site.site_line,
                        ..Default::default()
                    });
                }
            }
        }
        f.c_macro_body_refs = refs;
    }
}

/// The outer call names matter: a macro may discard its arguments, so
/// `MACRO(helper())` does not by itself make `helper` an executable call.
/// Each call is `(name, scope, outer)`: `scope` is the path of a C++
/// qualified callee (`ns::f()`), empty for a plain name.
fn calls(
    m: &FnMacro,
    parser: &mut Parser,
    lang: &str,
) -> Vec<(String, String, Vec<String>)> {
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
    let locals = crate::locals::collect(lang, &tree, text.as_bytes());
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
            // The callee's own name, then the names of the calls whose
            // arguments hold it, innermost first: a macro among those may
            // discard the argument. A call that computes a callee
            // (`factory()()`) runs whatever the outer call is; a call
            // through a pointer (`(*fp)(x)`) evaluates its arguments.
            let mut outer = Vec::new();
            let mut scope = String::new();
            let mut scoped_name = String::new();
            let mut shadowed = false;
            let mut child = n;
            let mut cur = Some(n);
            while let Some(call) = cur {
                if call.kind() == "call_expression" {
                    let f = call.child_by_field_name("function");
                    let through_args = call == n || f.is_none_or(|f| f != child);
                    if through_args {
                        match f.filter(|f| f.kind() == "identifier") {
                            Some(f) => {
                                let name = &text[f.byte_range()];
                                let byte = f.start_byte() as u32;
                                if name == VA_OPT
                                    || m.params.iter().any(|p| p == name)
                                    || locals.iter().any(|b| {
                                        b.name == name
                                            && b.start_byte <= byte
                                            && byte < b.end_byte
                                    })
                                {
                                    shadowed = true;
                                    break;
                                }
                                outer.push(name);
                            }
                            // An indirect callee: this call is not a
                            // direct one, its arguments still run.
                            None if call == n => {
                                // A C++ qualified callee names its scope;
                                // a parameter heading it is computed.
                                let split = f
                                    .filter(|f| {
                                        lang == "cpp"
                                            && f.kind() == "qualified_identifier"
                                    })
                                    .and_then(|q| {
                                        crate::plugins::cpp::split_qualified(
                                            q,
                                            text.as_bytes(),
                                        )
                                    })
                                    .filter(|(sc, name)| {
                                        !sc.is_empty()
                                            && !m.params.iter().any(|p| {
                                                sc.split("::").any(|s| s == p)
                                                    || p == name
                                            })
                                    });
                                let Some((sc, name)) = split else {
                                    shadowed = true;
                                    break;
                                };
                                scope = sc;
                                scoped_name = name;
                                outer.push("");
                            }
                            None => {}
                        }
                    }
                }
                child = call;
                cur = call.parent().filter(|p| *p != body);
            }
            if !shadowed && let Some((name, outer)) = outer.split_first() {
                let name = if scope.is_empty() {
                    (*name).to_string()
                } else {
                    scoped_name
                };
                out.push((
                    name,
                    scope,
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
