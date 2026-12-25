//! Calls spelled in C macro replacement lists. These belong to the
//! invocation's C scope, not the file (often a header) that spells them.

use std::collections::{BTreeSet, HashMap, HashSet};
use std::path::Path;

use cgg_core::{
    FileFacts, FnMacro, RefRecord,
    facts::{CMacroDirective, CMacroUse},
};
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
            alias_of: node
                .child_by_field_name("value")
                .and_then(|v| v.utf8_text(src).ok())
                .and_then(alias_target)
                .filter(|t| t != name),
            conditional: conditional(node, src),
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

/// The name an object-like macro stands for when its replacement list is
/// one: `helper`, `(helper)`, C++ `ns::helper`.
fn alias_target(body: &str) -> Option<String> {
    // Most object-like macros are numbers and strings.
    if !body
        .trim_start_matches(|c: char| c.is_ascii_whitespace() || c == '(')
        .starts_with(|c: char| c.is_ascii_alphabetic() || c == '_')
    {
        return None;
    }
    let toks: Vec<Tok> = lex(body)?.into_iter().filter(|t| *t != Tok::Ws).collect();
    let mut toks = toks.as_slice();
    while let [Tok::Other("("), inner @ .., Tok::Other(")")] = toks {
        toks = inner;
    }
    let (Tok::Ident(first), mut rest) = toks.split_first()? else {
        return None;
    };
    let mut out = (*first).to_string();
    while let [Tok::Other(":"), Tok::Other(":"), Tok::Ident(n), tail @ ..] = rest {
        out.push_str("::");
        out.push_str(n);
        rest = tail;
    }
    rest.is_empty().then_some(out)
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

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
enum MacroId {
    /// A function-like macro: its file and its index there.
    Call(usize, usize),
    /// An object-like macro that stands for one name: its index in the
    /// run's list of them.
    Alias(usize),
}

#[derive(Clone)]
enum Binding {
    /// The one macro this is, whatever the build configures.
    One(MacroId),
    /// The definitions of several preprocessor branches, or one that may
    /// not be compiled: whichever the build picks.
    Several(Vec<MacroId>),
    Blocked,
    Undef,
}

impl Binding {
    /// The macros this may be, when it can be followed.
    fn choices(&self) -> &[MacroId] {
        match self {
            Binding::One(id) => std::slice::from_ref(id),
            Binding::Several(ids) => ids,
            Binding::Blocked | Binding::Undef => &[],
        }
    }

    /// Either of two bindings, or `Blocked` when one cannot be followed or
    /// there are too many to follow.
    fn or(&self, other: &Binding) -> Binding {
        let mut ids = self.choices().to_vec();
        for id in other.choices() {
            if !ids.contains(id) {
                ids.push(*id);
            }
        }
        if self.choices().is_empty()
            || other.choices().is_empty()
            || ids.len() > MAX_ALTERNATIVES
        {
            return Binding::Blocked;
        }
        match (self, ids.as_slice()) {
            (Binding::One(_), [_]) if matches!(other, Binding::One(_)) => self.clone(),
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

/// How surely an `#include` names its file.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Found {
    /// The file its path names beside the includer.
    Beside,
    /// The one file of the tree the path ends.
    Only,
    /// The nearest of several.
    Nearest,
}

struct Include {
    file: usize,
    byte: u32,
    conditional: bool,
    how: Found,
}

struct Index<'a> {
    names: HashMap<&'a str, Vec<Definition>>,
    includes: Vec<Vec<Include>>,
}

impl Index<'_> {
    /// The definition in effect at `byte`, through the includes that name
    /// a file exactly; when those bring none, through the ones only one
    /// file of the tree matches under some include root too, then through
    /// the ones the nearest of several matches.
    fn lookup(&self, file: usize, byte: u32, name: &str) -> Option<Binding> {
        let defs = self.names.get(name)?;
        [Found::Beside, Found::Only, Found::Nearest]
            .into_iter()
            .find_map(|trust| {
                self.in_scope(
                    file,
                    byte,
                    (defs, trust),
                    &mut [usize::MAX; INCLUDE_DEPTH as usize + 1],
                    0,
                    &mut 128,
                )
                // Behind a guessed include, a macro that cannot be followed
                // (a conditional `#define f z_f`) is none.
                .filter(|b| trust == Found::Beside || !matches!(b, Binding::Blocked))
            })
    }

    fn in_scope(
        &self,
        file: usize,
        byte: u32,
        (defs, trust): (&[Definition], Found),
        path: &mut [usize],
        depth: usize,
        budget: &mut usize,
    ) -> Option<Binding> {
        if path[..depth].contains(&file) {
            return None;
        }
        if depth == path.len() || *budget == 0 {
            // Behind a guessed include the files not read are passed over.
            return (trust == Found::Beside).then_some(Binding::Blocked);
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
            if inc.byte >= byte || !after_reset(inc.byte) || inc.how > trust {
                continue;
            }
            if let Some(mut binding) =
                self.in_scope(inc.file, u32::MAX, (defs, trust), path, depth + 1, budget)
            {
                if inc.conditional
                    && let Binding::One(id) = binding
                {
                    binding = Binding::Several(vec![id]);
                }
                let merged = found.as_ref().map_or(binding.clone(), |f| f.or(&binding));
                if merged.choices().is_empty() {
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
    matches!(language, "c" | "cpp" | "objc")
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
    let aliased = |ds: &Vec<CMacroDirective>| {
        ds.iter().any(|d| {
            matches!(
                d,
                CMacroDirective::Object {
                    alias_of: Some(_),
                    ..
                }
            )
        })
    };
    if !files.iter().zip(macros).any(|(f, ms)| {
        is_c_or_cpp(&f.language) && ms.iter().any(|m| m.body.contains('('))
    }) && !directives.iter().any(aliased)
    {
        return;
    }
    let mut aliases: Vec<&str> = Vec::new();
    let mut alias_names: HashSet<&str> = HashSet::new();
    // How many `#define`s of a name the tree holds.
    let mut defined: HashMap<&str, usize> = HashMap::new();
    let mut names: HashMap<&str, Vec<Definition>> = HashMap::new();
    for (file, (facts, ms)) in files.iter().zip(macros).enumerate() {
        if !is_c_or_cpp(&facts.language) {
            continue;
        }
        for (i, m) in ms.iter().enumerate() {
            let binding = if m.conditional {
                Binding::Several(vec![MacroId::Call(file, i)])
            } else {
                Binding::One(MacroId::Call(file, i))
            };
            *defined.entry(&m.name).or_default() += 1;
            names.entry(&m.name).or_default().push(Definition {
                file,
                byte: m.start_byte,
                binding,
            });
        }
        for d in &directives[file] {
            let (name, byte, binding) = match d {
                CMacroDirective::Object {
                    name,
                    byte,
                    alias_of,
                    conditional,
                } => {
                    *defined.entry(name).or_default() += 1;
                    let binding = match alias_of {
                        Some(target) => {
                            aliases.push(target);
                            alias_names.insert(name);
                            let id = MacroId::Alias(aliases.len() - 1);
                            if *conditional {
                                Binding::Several(vec![id])
                            } else {
                                Binding::One(id)
                            }
                        }
                        None => Binding::Blocked,
                    };
                    (name, *byte, binding)
                }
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
    // The file of the tree an `#include` path names under some include
    // root, and how surely. Of several
    // the nearest root's is taken, as the resolver ranks them: one that
    // holds the includer first, then the fewest directories up and down.
    // Two equally near name none.
    let mut picked: HashMap<(&Path, &str), Option<(usize, Found)>> = HashMap::new();
    let under_a_root = |dir: &Path, inc: &str| {
        let suffix = inc.trim_start_matches("./").trim_start_matches("../");
        let last = Path::new(suffix).file_name()?;
        let hits: Vec<usize> = by_last
            .get(last)?
            .iter()
            .copied()
            .filter(|&i| files[i].path.ends_with(suffix))
            .collect();
        if let [] | [_] = hits.as_slice() {
            return hits.first().map(|&i| (i, Found::Only));
        }
        let depth = Path::new(suffix).components().count();
        let mut ranked: Vec<((bool, usize, usize), usize)> = hits
            .into_iter()
            .filter_map(|i| {
                let root = files[i].path.ancestors().nth(depth)?;
                let common = dir
                    .components()
                    .zip(root.components())
                    .take_while(|(a, b)| a == b)
                    .count();
                let down = root.components().count() - common;
                let up = dir.components().count() - common;
                Some(((down > 0, up, down), i))
            })
            .collect();
        ranked.sort_unstable();
        match ranked.as_slice() {
            [a, b, ..] if a.0 == b.0 => None,
            [a, ..] => Some((a.1, Found::Nearest)),
            [] => None,
        }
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
                    let (file, how) = match exact {
                        Some(file) => (*file, Found::Beside),
                        None => {
                            (*picked
                                .entry((dir, i.path.as_str()))
                                .or_insert_with(|| under_a_root(dir, &i.path)))?
                        }
                    };
                    // What a guess brings in may not be what is compiled.
                    let conditional = how == Found::Nearest
                        || dirs
                            .contains(&CMacroDirective::ConditionalInclude(i.site_byte));
                    Some(Include {
                        file,
                        byte: i.site_byte,
                        conditional,
                        how,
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
    let known = Definitions::of(files, &aliases, &alias_names);
    let expander = Expander {
        index: &index,
        macros,
        aliases: &aliases,
        defined: &defined,
        known: &known,
    };
    let file_paths: Vec<std::sync::Arc<Path>> =
        files.iter().map(|f| f.path.as_path().into()).collect();
    // Each macro expanded somewhere, with a macro its replacement list
    // invoked there.
    let mut nested: BTreeSet<((usize, usize), (usize, usize))> = BTreeSet::new();
    for (file, f) in files
        .iter_mut()
        .enumerate()
        .filter(|(_, f)| is_c_or_cpp(&f.language))
    {
        let mut refs: Vec<RefRecord> = Vec::new();
        let mut uses: Vec<CMacroUse> = Vec::new();
        // Calls and value references written through an alias that means
        // one name, with that name.
        let mut renames: Vec<(usize, &str)> = Vec::new();
        let mut replaced: Vec<usize> = Vec::new();
        let nesting: HashMap<u32, Vec<(String, u32)>> =
            std::mem::take(&mut nestings[file]).into_iter().collect();
        for (ri, site) in f.references.iter().enumerate() {
            let value = site.receiver_hint == cgg_core::VALUE_REF_HINT;
            if site.dot_call
                || !value && (!site.receiver_hint.is_empty() || site.value_ref)
            {
                continue;
            }
            let at = (file, site.site_byte);
            let Some(binding) = index.lookup(at.0, at.1, &site.name) else {
                continue;
            };
            if binding.choices().is_empty() {
                continue;
            }
            let mut reached = Reached::default();
            expander.follow_binding(at, &site.name, &binding, 0, &mut reached);
            let through_alias = binding
                .choices()
                .iter()
                .any(|id| matches!(id, MacroId::Alias(_)));
            let renamed = (through_alias && !reached.guessed)
                .then(
                    || match (reached.calls.as_slice(), reached.macros.as_slice()) {
                        ([one], []) => Some(*one),
                        ([], [(f, i)]) => Some(macros[*f][*i].name.as_str()),
                        _ => None,
                    },
                )
                .flatten()
                .filter(|n| *n != site.name);
            if let Some(name) = renamed {
                renames.push((ri, name));
            }
            if value {
                if renamed.is_none() {
                    f.name_mentions.extend(
                        reached.calls.iter().filter(|n| **n != site.name).map(|n| {
                            cgg_core::NameMention {
                                name: n.to_string(),
                                via: "macro-alias".into(),
                                site_line: site.site_line,
                                site_byte: site.site_byte,
                            }
                        }),
                    );
                }
                continue;
            }
            // An invocation handed to a macro is expanded only if that
            // macro evaluates the argument; an unknown macro may not.
            let discarded = nesting.get(&site.site_byte).is_some_and(|outer| {
                outer
                    .iter()
                    .any(|(name, arg)| !expander.evaluates(at, name, *arg, 0))
            });
            if discarded {
                continue;
            }
            // A macro around a call in the body: `unlikely(f(x))` still
            // makes the call when it evaluates all it is given.
            let hides = |name: &str| expander.hides(at, name);
            let start = refs.len();
            let push = |refs: &mut Vec<RefRecord>, name: &str, scope: &str| {
                if refs[start..]
                    .iter()
                    .any(|r| r.name == name && r.receiver_hint == scope)
                {
                    return;
                }
                // `ns::f()` in a C++ replacement list: a scope path, read
                // like the same call written in the function.
                refs.push(RefRecord {
                    name: name.to_string(),
                    receiver_hint: scope.to_string(),
                    path_receiver: !scope.is_empty(),
                    site_byte: site.site_byte,
                    site_line: site.site_line,
                    ..Default::default()
                });
            };
            // The macros to expand. The resolver binds those the site itself
            // names, but not those an alias leads to.
            let mut queue = reached.macros.clone();
            if through_alias && renamed.is_none() {
                for name in reached.calls.iter().filter(|n| **n != site.name) {
                    let (scope, name) = name.rsplit_once("::").unwrap_or(("", name));
                    push(&mut refs, name, scope);
                }
                uses.extend(queue.iter().map(|id| CMacroUse {
                    site_byte: site.site_byte,
                    site_line: site.site_line,
                    file: file_paths[id.0].clone(),
                    def_byte: macros[id.0][id.1].start_byte,
                }));
                // The name is a macro's and no function's, so the call is
                // to what it stands for.
                if !(reached.calls.contains(&site.name.as_str())
                    || known.any.contains(site.name.as_str())
                    || known.macros.contains(site.name.as_str()))
                    && (refs.len() > start || !queue.is_empty())
                {
                    replaced.push(ri);
                }
            }
            let mut next = 0;
            while let Some(&id) = queue.get(next) {
                next += 1;
                let calls = cache.entry(id).or_insert_with(|| {
                    if cpp_files[id.0] {
                        calls(&macros[id.0][id.1], &mut cpp_parser, "cpp")
                    } else {
                        calls(&macros[id.0][id.1], &mut c_parser, "c")
                    }
                });
                for (name, scope, outer) in calls.iter() {
                    if outer.iter().any(|p| hides(p)) {
                        continue;
                    }
                    if !scope.is_empty() {
                        push(&mut refs, name, scope);
                        continue;
                    }
                    let mut inner = Reached::default();
                    expander.follow(at, name, 0, &mut inner);
                    for n in inner.calls {
                        let (scope, n) = n.rsplit_once("::").unwrap_or(("", n));
                        push(&mut refs, n, scope);
                    }
                    for callee in inner.macros {
                        if callee != id {
                            nested.insert((id, callee));
                        }
                        if queue.len() < MAX_NESTED && !queue.contains(&callee) {
                            queue.push(callee);
                        }
                    }
                }
            }
        }
        let renames: Vec<(usize, String)> = renames
            .into_iter()
            .map(|(ri, name)| (ri, name.to_string()))
            .collect();
        f.c_macro_body_refs = refs;
        f.c_macro_uses = uses;
        for (ri, name) in renames {
            let r = &mut f.references[ri];
            match name.rsplit_once("::") {
                Some((scope, last)) if r.receiver_hint.is_empty() => {
                    r.receiver_hint = scope.to_string();
                    r.path_receiver = true;
                    r.name = last.to_string();
                }
                Some((_, last)) => r.name = last.to_string(),
                None => r.name = name,
            }
        }
        for ri in replaced.into_iter().rev() {
            f.references.remove(ri);
        }
    }
    for (caller, callee) in nested {
        files[caller.0].c_macro_uses.push(CMacroUse {
            site_byte: macros[caller.0][caller.1].start_byte,
            site_line: 0,
            file: file_paths[callee.0].clone(),
            def_byte: macros[callee.0][callee.1].start_byte,
        });
    }
}

/// How many macros one invocation is followed into.
const MAX_NESTED: usize = 32;
/// How many names a chain of aliases goes through.
const MAX_ALIAS_CHAIN: u8 = 8;

/// What the tree defines, of the names aliases are made between.
struct Definitions {
    /// With a body, or a macro.
    bodies: HashSet<String>,
    /// In any form, prototypes included.
    any: HashSet<String>,
    /// Function-like macros that share a name with an alias.
    macros: HashSet<String>,
}

impl Definitions {
    fn of(
        files: &[&mut FileFacts],
        aliases: &[&str],
        alias_names: &HashSet<&str>,
    ) -> Self {
        let mut out = Definitions {
            bodies: HashSet::new(),
            any: HashSet::new(),
            macros: HashSet::new(),
        };
        if aliases.is_empty() {
            return out;
        }
        let targets: HashSet<&str> = aliases
            .iter()
            .map(|t| t.rsplit("::").next().unwrap_or(t))
            .collect();
        for d in files.iter().flat_map(|f| &f.definitions) {
            let name = d.simple_name.as_str();
            let is_macro = d.attributes.iter().any(|a| a == "macro");
            let aliased = alias_names.contains(name);
            if is_macro && aliased {
                out.macros.insert(name.to_string());
            }
            if !targets.contains(name) && (is_macro || !aliased) {
                continue;
            }
            if d.has_body || is_macro {
                out.bodies.insert(name.to_string());
            }
            out.any.insert(name.to_string());
        }
        out
    }
}

/// What a name written at a call site comes to.
#[derive(Default)]
struct Reached<'a> {
    calls: Vec<&'a str>,
    macros: Vec<(usize, usize)>,
    /// Some `#define` on the way is one of several, or may not be compiled.
    guessed: bool,
}

struct Expander<'a> {
    index: &'a Index<'a>,
    macros: &'a [Vec<FnMacro>],
    aliases: &'a [&'a str],
    defined: &'a HashMap<&'a str, usize>,
    known: &'a Definitions,
}

impl<'a> Expander<'a> {
    /// Follows `name` through the aliases in effect at `at`. An alias of a
    /// name the tree does not define (`#define log printf`, a prefix header
    /// that is not compiled) says nothing here, and the name stands.
    fn follow<'n>(
        &self,
        at: (usize, u32),
        name: &'n str,
        depth: u8,
        out: &mut Reached<'n>,
    ) where
        'a: 'n,
    {
        match self.index.lookup(at.0, at.1, name) {
            Some(b) if !matches!(b, Binding::Undef) => {
                self.follow_binding(at, name, &b, depth, out)
            }
            _ if out.calls.contains(&name) => {}
            _ => out.calls.push(name),
        }
    }

    /// [`Expander::follow`] for a name whose definition in effect is known.
    fn follow_binding<'n>(
        &self,
        at: (usize, u32),
        name: &'n str,
        binding: &Binding,
        depth: u8,
        out: &mut Reached<'n>,
    ) where
        'a: 'n,
    {
        out.guessed |= !matches!(binding, Binding::One(_))
            || self.defined.get(name).is_none_or(|n| *n != 1);
        for id in binding.choices() {
            match *id {
                MacroId::Call(f, i) => {
                    if !out.macros.contains(&(f, i)) {
                        out.macros.push((f, i));
                    }
                }
                MacroId::Alias(a) => {
                    let target = self.aliases[a];
                    if depth < MAX_ALIAS_CHAIN && self.stands_for(at, name, target, depth)
                    {
                        self.follow(at, target, depth + 1, out);
                    } else if !out.calls.contains(&name) {
                        out.calls.push(name);
                    }
                }
            }
        }
    }

    /// Whether the tree says what `target` is: a function or a macro it
    /// defines, itself or through another alias. A prototype is enough only
    /// when no function is written under the alias, whose own body would be
    /// the target's (`#define lex calc_lex` before `int lex(void) {`).
    fn stands_for(&self, at: (usize, u32), name: &str, target: &str, depth: u8) -> bool {
        let last = target.rsplit("::").next().unwrap_or(target);
        if self.known.bodies.contains(last) {
            return true;
        }
        if self.known.any.contains(last) && !self.known.any.contains(name) {
            return true;
        }
        depth < MAX_ALIAS_CHAIN
            && self.index.lookup(at.0, at.1, target).is_some_and(|b| {
                b.choices().iter().any(|id| match *id {
                    MacroId::Call(..) => true,
                    MacroId::Alias(a) => {
                        self.stands_for(at, name, self.aliases[a], depth + 1)
                    }
                })
            })
    }

    /// Whether `name(…)` evaluates its argument `arg`: a function does, a
    /// macro when its replacement list uses it, and one that cannot be
    /// followed may not.
    fn evaluates(&self, at: (usize, u32), name: &str, arg: u32, depth: u8) -> bool {
        match self.index.lookup(at.0, at.1, name) {
            None | Some(Binding::Undef) => true,
            Some(b) => b.choices().iter().any(|id| match *id {
                MacroId::Call(f, i) => evaluates_argument(&self.macros[f][i], arg),
                MacroId::Alias(a) => {
                    depth < MAX_ALIAS_CHAIN
                        && self.evaluates(at, self.aliases[a], arg, depth + 1)
                }
            }),
        }
    }

    /// Whether `name(…)` around a call may keep it from being made: a
    /// macro that does not evaluate everything it is given.
    fn hides(&self, at: (usize, u32), name: &str) -> bool {
        match self.index.lookup(at.0, at.1, name) {
            None | Some(Binding::Undef) => false,
            Some(b) => !b.choices().iter().any(|id| match *id {
                MacroId::Call(f, i) => {
                    let m = &self.macros[f][i];
                    !m.params.is_empty()
                        && (0..m.params.len() as u32).all(|i| evaluates_argument(m, i))
                }
                // One step: an alias of an alias is not worth the walk.
                MacroId::Alias(a) => matches!(
                    self.index.lookup(at.0, at.1, self.aliases[a]),
                    None | Some(Binding::Undef)
                ),
            }),
        }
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
