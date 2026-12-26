//! `--externals` side-channel extraction shared by every language.
//!
//! One walk over the tree, run only when the run asks for externals
//! (`ExtractCtx::externals`). It finds calls of the process-spawning and
//! library-loading APIs in `cgg_core::stdlib::{PROCESS_SPAWN_APIS,
//! LIBRARY_LOAD_APIS}` and keeps the program or library their first
//! string literal argument names, plus shell-out literals that are not
//! calls at all (Ruby/Perl/PHP backticks). Like `plugins::dynuse`, it
//! keeps only the extracted strings, never nodes.
//!
//! The records land in `FileFacts::external_uses`, which no resolver
//! reads.

use cgg_core::externals::{ExternalUse, ExternalUseKind};
use cgg_core::stdlib::{
    LIBRARY_LOAD_APIS, PROCESS_FORK_APIS, PROCESS_SPAWN_APIS, externals_table,
};
use tree_sitter::{Node, Tree};

pub mod ffi;
mod library_handles;
pub mod spawn;

/// Whether `needle` occurs in `hay`.
pub(crate) fn memmem(hay: &[u8], needle: &[u8]) -> bool {
    if needle.is_empty() {
        return false;
    }
    // `str::contains` is Two-Way; the byte-window fallback only runs on a
    // file that is not UTF-8.
    match (std::str::from_utf8(hay), std::str::from_utf8(needle)) {
        (Ok(h), Ok(n)) => h.contains(n),
        _ => hay.windows(needle.len()).any(|w| w == needle),
    }
}

/// Unify separators so `Command::new`, `os.system` and `os:cmd` compare
/// alike.
fn unify(s: &str) -> String {
    s.replace("::", ".")
        .replace("->", ".")
        .replace(['/', ':', '\\'], ".")
        .chars()
        .filter(|c| !c.is_whitespace())
        .collect()
}

/// Whether the callee text, as written, ends with the table entry.
#[cfg(test)]
fn callee_matches(entry: &str, callee: &str) -> bool {
    let e = unify(entry);
    let c = unify(callee);
    c == e || (c.ends_with(&e) && c[..c.len() - e.len()].ends_with('.'))
}

/// The callee of a call node, as written.
fn callee<'t>(n: Node<'t>) -> Option<Node<'t>> {
    for f in [
        "function",
        "name",
        "method",
        "macro",
        "callee",
        "constructor",
        "type",
        "target",
    ] {
        if let Some(c) = n.child_by_field_name(f) {
            return Some(c);
        }
    }
    n.named_child(0)
}

fn is_call(kind: &str) -> bool {
    kind.contains("call")
        || kind.contains("invocation")
        || matches!(
            kind,
            "new_expression"
                | "object_creation_expression"
                | "command"
                | "normal_command"
                | "apply"
                | "apply_expression"
                | "list_lit"
                | "application"
                | "application_expression"
                | "macro_invocation"
                | "instance_creation_expression"
        )
}

/// Node kinds that run a shell command with no call around them.
const SHELL_LITERALS: &[&str] = &[
    "subshell",
    "shell_command_expression",
    "command_string",
    "backtick_string",
    "shell_command",
];

/// Languages whose backtick literals run as they are evaluated (Julia's
/// build a `Cmd` that runs only when handed to `run`).
const RUNNING_BACKTICKS: &[&str] = &["ruby", "perl", "php"];

/// Strip quotes and string prefixes, and stop at an interpolation.
fn literal_text(raw: &str) -> String {
    spawn::literal_text(raw)
}

/// The literal a call's first argument is: a string, or the first
/// element of a list/array/tuple when that is a string. Anything else (a
/// variable, a macro, a concatenation) is not a literal.
fn first_arg_literal(args: Node, src: &[u8]) -> Option<String> {
    let mut c = args.walk();
    let first = args
        .named_children(&mut c)
        .find(|n| !n.kind().contains("comment"))?;
    fn unwrap(n: Node<'_>) -> Node<'_> {
        let k = n.kind();
        if matches!(
            k,
            "argument"
                | "value_argument"
                | "value_arguments"
                | "arguments"
                | "argument_list"
                | "expression_statement"
        ) {
            n.named_child(0).unwrap_or(n)
        } else {
            n
        }
    }
    let first = unwrap(unwrap(first));
    let k = first.kind();
    let is_str = |k: &str| {
        (k.contains("string") || k == "interpreted_string_literal")
            && !k.contains("content")
    };
    if is_str(k) {
        return first_string(first, src, 0);
    }
    if k.contains("list")
        || k.contains("array")
        || k.contains("tuple")
        || k.contains("initializer")
        || k.contains("collection")
    {
        let mut c = first.walk();
        let el = first
            .named_children(&mut c)
            .find(|n| !n.kind().contains("comment"))?;
        let el = unwrap(el);
        if is_str(el.kind()) {
            return first_string(el, src, 0);
        }
    }
    None
}

/// Node kinds that declare a named type, across grammars.
fn declares_type(kind: &str) -> bool {
    matches!(
        kind,
        "struct_item"
            | "enum_item"
            | "union_item"
            | "type_item"
            | "trait_item"
            | "class_declaration"
            | "interface_declaration"
            | "enum_declaration"
            | "record_declaration"
            | "struct_declaration"
            | "protocol_declaration"
            | "object_declaration"
            | "class_definition"
            | "type_alias_declaration"
            | "type_definition"
            | "class_specifier"
            | "struct_specifier"
            | "enum_specifier"
            | "union_specifier"
            | "type_alias"
            | "typealias_declaration"
            | "class"
            | "module"
            | "trait_definition"
            | "object_definition"
            | "enum_definition"
    )
}

/// The first string literal inside `n`, depth-limited.
fn first_string(n: Node, src: &[u8], depth: usize) -> Option<String> {
    if depth > 5 {
        return None;
    }
    let k = n.kind();
    if (k.contains("string")
        || k.contains("char_literal")
        || k == "interpreted_string_literal")
        && !k.contains("content")
        || k == "atom" && depth > 0
    {
        let t = std::str::from_utf8(&src[n.byte_range()]).ok()?;
        let lit = literal_text(t);
        return (!lit.is_empty()).then_some(lit);
    }
    let mut c = n.walk();
    for ch in n.named_children(&mut c) {
        if let Some(s) = first_string(ch, src, depth + 1) {
            return Some(s);
        }
    }
    None
}

/// CMake writes the program after `COMMAND`, unquoted.
fn cmake_command(n: Node, src: &[u8]) -> Option<String> {
    let t = std::str::from_utf8(&src[n.byte_range()]).ok()?;
    let mut words = t.split(|c: char| c.is_whitespace() || c == '(');
    while let Some(w) = words.next() {
        if w == "COMMAND" {
            return words
                .find(|w| !w.is_empty())
                .map(|w| literal_text(w.trim_end_matches(')')));
        }
    }
    None
}

/// `ExternalUse::form` of a [`ExternalUseKind::CallbackArg`] naming its
/// callable bare (`on_tick`, `&f`, Kotlin `::f`, Scala `f _`, PHP `'f'`).
pub const HANDOFF_BARE: &str = "callback-argument";
/// `ExternalUse::form` of a hand-off naming a member of the object itself
/// (`self.m`, `this::m`, Go `s.m` through the method's receiver, Ruby
/// `method(:m)`, PHP `[$this, 'm']`).
pub const HANDOFF_OWN: &str = "callback-member";
/// `ExternalUse::form` of a hand-off naming its callable through a module,
/// package, type or path (`handlers.on_tick`, `Handlers::onTick`,
/// `log_request::log_requests`); `ExternalUse::alias` holds that
/// qualifier as written.
pub const HANDOFF_PATH: &str = "callback-path";
/// Opens the `ExternalUse::alias` of an own-member hand-off in a class
/// with no name: the method's first byte follows.
pub const HANDOFF_AT: &str = "@";

/// `ExternalUse::form` of a constructor reference (Java `T::new`, Kotlin
/// `::T`), named by its class: the only form whose callable is a
/// constructor named like its class (`typeid(T)` hands over a type).
pub const HANDOFF_NEW: &str = "callback-constructor";

/// What the hand-off reading of a file needs: the file's own callables
/// (simple names) and the names its imports bind. Both empty skips it.
#[derive(Debug, Default)]
pub struct HandoffNames<'a> {
    pub callables: std::collections::HashSet<&'a str>,
    pub imported: std::collections::HashSet<&'a str>,
    /// Python: the file takes every name of some module (`from m import
    /// *`), so any bare name may be one of its functions.
    pub star_import: bool,
    /// What the file declares or constructs an object in (`svc`,
    /// `this.svc`; see [`object_names`]).
    pub objects: std::collections::HashSet<&'a str>,
}

/// The variables, fields and typed parameters of a Python, JavaScript or
/// TypeScript file, which may hold an object: a member handed over through one
/// (`svc.handle`) may be a method of an in-tree class. Elsewhere a member
/// of a value is written in a syntax of its own (Java `svc::handle`) or
/// not read.
pub fn object_names<'a>(
    language: &str,
    bindings: &'a [cgg_core::ReceiverBinding],
    definitions: &'a [cgg_core::DefRecord],
) -> std::collections::HashSet<&'a str> {
    if !matches!(language, "python" | "javascript" | "typescript") {
        return Default::default();
    }
    let mut out: std::collections::HashSet<&str> =
        bindings.iter().map(|b| b.target.as_str()).collect();
    // Parameters with a type (`svc: Svc`).
    for d in definitions {
        let mut parts = d.signature_hint.split(':');
        let mut before = parts.next().unwrap_or("");
        for after in parts {
            let name = before.trim_end().trim_end_matches('?');
            let start = name
                .rfind(|c: char| !(c.is_alphanumeric() || c == '_' || c == '$'))
                .map_or(0, |i| {
                    i + name[i..].chars().next().map_or(1, char::len_utf8)
                });
            if start < name.len() {
                out.insert(&name[start..]);
            }
            before = after;
        }
    }
    out
}

/// The local names a file's imports may bind, generously: every alias
/// item (`a as b` is `b`) and the first and last segment of every path
/// (`import pkg.handlers` binds `pkg`, `import "x/handlers"` `handlers`).
/// Only a filter on which hand-off arguments are worth recording; the
/// resolver decides what each names.
pub fn import_names(
    imports: &[cgg_core::ImportRecord],
) -> std::collections::HashSet<&str> {
    let mut out = std::collections::HashSet::new();
    let seg = |s: &str| {
        !s.is_empty()
            && s.chars()
                .all(|c| c.is_alphanumeric() || c == '_' || c == '$')
    };
    for i in imports {
        for item in i.alias.split(',') {
            let item = item.trim().trim_matches(['{', '}', ' ']);
            let local = item.rsplit_once(" as ").map_or(item, |(_, a)| a).trim();
            if seg(local) {
                out.insert(local);
            }
        }
        let path = i.path.trim().trim_matches(['"', '\'', '`', '<', '>']);
        let mut parts = path.split(['/', '.', ':', '\\']).filter(|s| !s.is_empty());
        if let Some(first) = parts.next() {
            if seg(first) {
                out.insert(first);
            }
            if let Some(last) = parts.next_back()
                && seg(last)
            {
                out.insert(last);
            }
        }
    }
    out
}

/// [`ExternalUse::form`] of a name a destructured `require` binds.
pub const FORM_DESTRUCTURED_REQUIRE: &str = "destructured-require";

/// JS/TS `const { a: b, c } = require('m')`: the import record names `b`
/// and `c` only, so what `m` exports each under is kept here: `symbol`
/// `a`, `alias` `b`, `site_byte` the import record's. No import of its own.
fn destructured_requires(language: &str, tree: &Tree, src: &[u8]) -> Vec<ExternalUse> {
    let mut out = Vec::new();
    if !matches!(language, "javascript" | "typescript") || !memmem(src, b"require(") {
        return out;
    }
    let text = |n: Node| std::str::from_utf8(&src[n.byte_range()]).unwrap_or("");
    let mut cursor = tree.walk();
    'walk: loop {
        let n = cursor.node();
        if n.kind() == "variable_declarator"
            && let Some(pattern) = n
                .child_by_field_name("name")
                .filter(|p| p.kind() == "object_pattern")
            && let Some(call) = n
                .child_by_field_name("value")
                .filter(|v| v.kind() == "call_expression")
            && call.child_by_field_name("function").map(text) == Some("require")
            && let Some(args) = call.child_by_field_name("arguments")
            && let Some(module) = args.named_child(0).filter(|a| a.kind() == "string")
            && let Some(decl) = n.parent()
        {
            let module = text(module).trim_matches(['\'', '"']).to_string();
            let mut c = pattern.walk();
            for prop in pattern.named_children(&mut c) {
                let (key, mut value) = match prop.kind() {
                    "shorthand_property_identifier_pattern" => (prop, prop),
                    // `{ a = fallback }`
                    "object_assignment_pattern" => {
                        let Some(left) = prop.child_by_field_name("left") else {
                            continue;
                        };
                        (left, left)
                    }
                    "pair_pattern" => match (
                        prop.child_by_field_name("key"),
                        prop.child_by_field_name("value"),
                    ) {
                        (Some(k), Some(v)) => (k, v),
                        _ => continue,
                    },
                    _ => continue,
                };
                // `{ a: b = fallback }`
                if value.kind() == "assignment_pattern"
                    && let Some(left) = value.child_by_field_name("left")
                {
                    value = left;
                }
                let key_text = match key.kind() {
                    "property_identifier" | "shorthand_property_identifier_pattern" => {
                        text(key)
                    }
                    "string" => text(key).trim_matches(['\'', '"']),
                    _ => continue,
                };
                if key_text.is_empty()
                    || !matches!(
                        value.kind(),
                        "identifier" | "shorthand_property_identifier_pattern"
                    )
                {
                    continue;
                }
                out.push(ExternalUse {
                    kind: ExternalUseKind::Import,
                    module: module.clone(),
                    symbol: key_text.to_string(),
                    alias: text(value).to_string(),
                    form: FORM_DESTRUCTURED_REQUIRE.to_string(),
                    site_line: decl.start_position().row as u32 + 1,
                    site_byte: decl.start_byte() as u32,
                });
            }
        }
        if cursor.goto_first_child() {
            continue;
        }
        while !cursor.goto_next_sibling() {
            if !cursor.goto_parent() {
                break 'walk;
            }
        }
    }
    out
}

/// The calls that load a library, by the table's entry for each.
fn library_loads(language: &str, tree: &Tree, src: &[u8]) -> Vec<ExternalUse> {
    let load: Vec<(String, &str)> = externals_table(LIBRARY_LOAD_APIS, language)
        .iter()
        .map(|e| (unify(e), *e))
        .collect();
    let mut out = Vec::new();
    if !load
        .iter()
        .any(|(u, _)| memmem(src, u.rsplit('.').next().unwrap_or("").as_bytes()))
    {
        return out;
    }
    let mut cursor = tree.walk();
    'walk: loop {
        let n = cursor.node();
        if is_call(n.kind())
            && let Some(f) = callee(n)
        {
            let args = n
                .child_by_field_name("arguments")
                .or_else(|| n.child_by_field_name("args"));
            let end = args.map_or(f.end_byte(), |a| a.start_byte());
            let written = src
                .get(n.start_byte()..end)
                .and_then(|t| std::str::from_utf8(t).ok())
                .filter(|t| t.len() <= 200)
                .map(unify)
                .unwrap_or_default();
            let entry = load.iter().find(|(e, _)| {
                written
                    .strip_suffix(e.as_str())
                    .is_some_and(|before| before.is_empty() || before.ends_with('.'))
            });
            if let Some((_, form)) = entry {
                out.push(use_at(
                    ExternalUseKind::LibraryLoad,
                    "",
                    &written,
                    form,
                    n.start_position().row as u32 + 1,
                    n.start_byte() as u32,
                ));
            }
        }
        if cursor.goto_first_child() {
            continue;
        }
        while !cursor.goto_next_sibling() {
            if !cursor.goto_parent() {
                break 'walk;
            }
        }
    }
    out
}

/// The symbols a file uses by name in a library loaded at run time, for the
/// graph itself: `lib.f()`, `dlsym(h, "f")` and the calls through what a
/// lookup returned.
pub(crate) fn library_symbols(
    language: &str,
    tree: &Tree,
    src: &[u8],
) -> Vec<cgg_core::SymbolLookup> {
    let loads = library_loads(language, tree, src);
    let calls = library_handles::library_calls(language, tree, src, &loads, true);
    // What `RTLD_NEXT` finds is the function this one stands in front of.
    let next: std::collections::HashSet<String> = calls
        .iter()
        .filter(|c| c.call.alias.contains("RTLD_NEXT"))
        .map(|c| c.call.symbol.clone())
        .collect();
    calls
        .into_iter()
        .filter(|c| !next.contains(&c.call.symbol))
        .map(|c| cgg_core::SymbolLookup {
            name: c.call.symbol,
            library: c.call.module,
            site_line: c.call.site_line,
            site_byte: c.call.site_byte,
            through: c.through,
            linked: false,
        })
        .collect()
}

/// Extract process-spawn and library-load uses.
///
/// A call handed a callable as a plain argument (`hub.register(on_tick)`)
/// is recorded as a [`ExternalUseKind::CallbackArg`] when the argument
/// names one of the file's own callables, or a name or path through an
/// import, a type or an explicit reference syntax (`Handlers::onTick`)
/// that may name one in another file. Which callable it is, if any, is
/// the resolver's to say (`cgg_resolve::handoffs`).
pub fn extract(
    language: &str,
    tree: &Tree,
    src: &[u8],
    names: &HandoffNames<'_>,
) -> Vec<ExternalUse> {
    let spawn = externals_table(PROCESS_SPAWN_APIS, language);
    let fork = externals_table(PROCESS_FORK_APIS, language);
    let load = externals_table(LIBRARY_LOAD_APIS, language);
    let shell_out = RUNNING_BACKTICKS.contains(&language);
    // Spawn forms that are not a table entry's call (`spawn::special_forms`).
    let special = match language {
        "bash" | "scala" | "groovy" | "perl" | "objc" | "powershell" => true,
        "sql" => memmem(src, b"cmdshell") || memmem(src, b"CMDSHELL"),
        "csharp" | "fsharp" => memmem(src, b"FileName"),
        "swift" => memmem(src, b"aunchPath") || memmem(src, b"executableURL"),
        "go" => memmem(src, b"exec.Cmd"),
        _ => false,
    };
    // The last segment of every entry: a call whose callee does not end in
    // one is rejected on one set probe, before any string is built.
    let last_seg = |e: &str| -> String {
        unify(e)
            .rsplit('.')
            .next()
            .unwrap_or("")
            .trim_end_matches(')')
            .to_string()
    };
    let mut tails: std::collections::HashSet<String> = spawn
        .iter()
        .chain(fork.iter())
        .chain(load.iter())
        .map(|e| last_seg(e))
        .collect();
    // Rust is the one plugin that records no declaration for an `enum`
    // or `struct` without an `impl`; the others' qualified names carry
    // their types already.
    // OCaml qualified names do not carry the nested module they sit in
    // (`module Inner = struct … end`), so its name is declared here: a
    // call through `Inner.f` or `open Inner` is the tree's.
    let want_declares = matches!(language, "rust" | "ocaml");
    // A file that never spells an API's last identifier cannot call it.
    let mentions_api = tails
        .iter()
        .any(|t| !t.is_empty() && memmem(src, t.as_bytes()));
    let handoffs = !names.callables.is_empty() || !names.imported.is_empty();
    let walk = want_declares
        || mentions_api
        || shell_out
        || special
        || handoffs
        || language == "haskell";
    // A cram test (`  $ cmd` transcripts in prose) the detector took
    // for Perl: its backticks are markup.
    let cram = language == "perl" && spawn::is_cram(src);
    let mut spawn_u: Vec<(String, &str)> = spawn.iter().map(|e| (unify(e), *e)).collect();
    // `from os import system as run`: `run(…)` is `os.system`.
    if matches!(language, "javascript" | "typescript") {
        for (alias, entry) in spawn::js_spawn_bindings_and_names(language, src, spawn).1 {
            tails.insert(alias.clone());
            spawn_u.push((alias, entry));
        }
    }
    if language == "python" {
        for (alias, entry) in spawn::python_renamed_apis(src, spawn) {
            tails.insert(alias.clone());
            spawn_u.push((alias, entry));
        }
    }
    let fork_u: Vec<(String, &str)> = fork.iter().map(|e| (unify(e), *e)).collect();
    let load_u: Vec<(String, &str)> = load.iter().map(|e| (unify(e), *e)).collect();
    let text = |n: Node| std::str::from_utf8(&src[n.byte_range()]).unwrap_or("");
    let mut out = Vec::new();
    // Pre-order over one cursor: no per-node allocation. The cursor is
    // advanced before the node is looked at, so the body may `continue`.
    let mut cursor = tree.walk();
    let mut done = !walk;
    while !done {
        let n = cursor.node();
        if !cursor.goto_first_child() {
            loop {
                if cursor.goto_next_sibling() {
                    break;
                }
                if !cursor.goto_parent() {
                    done = true;
                    break;
                }
            }
        }
        let k = n.kind();
        if special {
            spawn::special_forms(language, n, src, &mut out);
        }
        if shell_out && SHELL_LITERALS.contains(&k) && !spawn::in_error(n) && !cram {
            let lit = literal_text(text(n).trim_start_matches("%x"));
            out.push(ExternalUse {
                kind: ExternalUseKind::ProcessSpawn,
                module: lit,
                symbol: String::new(),
                alias: String::new(),
                form: spawn::FORM_BACKTICKS.to_string(),
                site_line: n.start_position().row as u32 + 1,
                site_byte: n.start_byte() as u32,
            });
            continue;
        }
        if want_declares
            && let Some(name) = if language == "ocaml" {
                // Only a module whose body the tree writes (`struct … end`,
                // a functor) declares one: an alias (`module Db =
                // Current.Db`), a functor application (`Map.Make(String)`)
                // or an unpacked value (`(val Logs.src_log src)`) holds the
                // other module's functions. A signature-only binding (an
                // `.mli`) declares the module its `.ml` writes.
                (k == "module_binding"
                    && n.child_by_field_name("body")
                        .is_none_or(|b| matches!(b.kind(), "structure" | "functor")))
                .then(|| {
                    let mut c = n.walk();
                    n.named_children(&mut c).find(|c| c.kind() == "module_name")
                })
                .flatten()
            } else if declares_type(k) {
                n.child_by_field_name("name")
            } else {
                None
            }
        {
            let t = text(name);
            if !t.is_empty() && t.len() < 128 {
                out.push(ExternalUse {
                    kind: ExternalUseKind::Declares,
                    module: t.split(['<', '(', ' ']).next().unwrap_or(t).to_string(),
                    symbol: String::new(),
                    alias: String::new(),
                    form: "declares".to_string(),
                    site_line: n.start_position().row as u32 + 1,
                    site_byte: n.start_byte() as u32,
                });
            }
        }
        // Haskell: the plugin records no call for `T.pack x`, so the
        // qualified head of an application is kept here, side channel
        // only.
        if language == "haskell"
            && k == "qualified"
            && let Some(parent) = n.parent()
            && parent.kind() == "apply"
            && parent
                .child_by_field_name("function")
                .is_some_and(|f| f.id() == n.id())
            && let (Some(m), Some(id)) =
                (n.child_by_field_name("module"), n.child_by_field_name("id"))
        {
            out.push(ExternalUse {
                kind: ExternalUseKind::QualifiedCall,
                module: text(m).to_string(),
                symbol: text(id).to_string(),
                alias: String::new(),
                form: "qualified-apply".to_string(),
                site_line: parent.start_position().row as u32 + 1,
                site_byte: parent.start_byte() as u32,
            });
            continue;
        }
        if handoffs && is_call(k) {
            callback_args(n, src, language, names, &mut out);
        }
        if !mentions_api || !is_call(k) {
            continue;
        }
        let Some(f) = callee(n) else { continue };
        // Cheap reject: the callee's own last identifier.
        {
            let t = text(f);
            let tail = t
                .rsplit(|c: char| !(c.is_alphanumeric() || c == '_' || c == '$'))
                .find(|x| !x.is_empty())
                .unwrap_or("");
            if !tails.contains(tail) && !tails.contains(t.trim()) {
                continue;
            }
        }
        let args_node = n
            .child_by_field_name("arguments")
            .or_else(|| n.child_by_field_name("args"));
        // The callee as written: everything before the argument list, so a
        // method call reads `Runtime.getRuntime().exec`, not `exec`.
        // Erlang wraps `m:f(…)` as `remote(module, call(f, args))`.
        let start = match n.parent() {
            Some(p) if p.kind() == "remote" => p.start_byte(),
            _ => n.start_byte(),
        };
        let ftext = match args_node {
            Some(a) if a.start_byte() > start => {
                std::str::from_utf8(&src[start..a.start_byte()]).unwrap_or("")
            }
            _ => text(f),
        };
        if ftext.len() > 200 {
            continue;
        }
        // A construction is named by its type: `new ProcessBuilder(…)`.
        let ftext = ftext
            .trim_start()
            .strip_prefix("new ")
            .map_or(ftext, str::trim_start);
        let c = unify(ftext);
        let hit = |(e, _): &&(String, &str)| {
            c == *e || (c.ends_with(e.as_str()) && c[..c.len() - e.len()].ends_with('.'))
        };
        // Clojure `p/process` through `(:require [babashka.process :as
        // p])`: the alias is the resolver's to judge; the literal is
        // recorded under the entry whose function name it carries, and
        // counts only where the pass binds the alias to that namespace.
        let alias_hit = |(e, _): &&(String, &str)| {
            language == "clojure"
                && c.split_once('.').is_some_and(|(q, name)| {
                    !q.is_empty()
                        && !name.contains('.')
                        && e.rsplit('.').next() == Some(name)
                        && e.contains('.')
                })
        };
        let (kind, entry) = if let Some((_, e)) = spawn_u
            .iter()
            .find(hit)
            .or_else(|| spawn_u.iter().find(alias_hit))
        {
            (ExternalUseKind::ProcessSpawn, *e)
        } else if let Some((_, e)) = fork_u.iter().find(hit) {
            // A fork runs no other program: no literal to read.
            out.push(ExternalUse {
                kind: ExternalUseKind::ProcessSpawn,
                module: String::new(),
                symbol: ftext.split_whitespace().collect::<String>(),
                alias: String::new(),
                form: (*e).to_string(),
                site_line: n.start_position().row as u32 + 1,
                site_byte: n.start_byte() as u32,
            });
            continue;
        } else if let Some((_, e)) = load_u.iter().find(hit) {
            (ExternalUseKind::LibraryLoad, *e)
        } else {
            continue;
        };
        let args = n
            .child_by_field_name("arguments")
            .or_else(|| n.child_by_field_name("args"))
            .or_else(|| n.child_by_field_name("argument"))
            .unwrap_or(n);
        let mut alias = String::new();
        let lit = if language == "cmake" {
            cmake_command(n, src)
        } else if kind == ExternalUseKind::ProcessSpawn {
            let (lit, a) = spawn::program_of_call(language, entry, n, f, ftext, src);
            alias = a;
            lit
        } else if args == n {
            // No arguments field (command-style calls): the first
            // argument is the first named child past the callee.
            let mut c = n.walk();
            let rest: Vec<Node> = n
                .named_children(&mut c)
                .filter(|ch| ch.id() != f.id())
                .collect();
            rest.first().and_then(|a| {
                let k = a.kind();
                if matches!(k, "arguments" | "argument_list" | "call_suffix") {
                    return first_arg_literal(*a, src);
                }
                ((k.contains("string") || k.contains("word")) && !k.contains("content"))
                    .then(|| {
                        first_string(*a, src, 0).unwrap_or_else(|| literal_text(text(*a)))
                    })
            })
        } else {
            first_arg_literal(args, src)
        };
        out.push(ExternalUse {
            kind,
            module: lit.unwrap_or_default(),
            symbol: ftext.split_whitespace().collect::<String>(),
            alias,
            form: entry.to_string(),
            site_line: n.start_position().row as u32 + 1,
            site_byte: n.start_byte() as u32,
        });
    }
    if language == "rust" {
        rust_foreign_blocks(tree, src, &mut out);
    }
    out.extend(scan_lines(language, src));
    out.extend(ffi::foreign_decls(language, src));
    ffi::settle_loads(&mut out);
    let handles = library_handles::extract(language, tree, src, &out);
    out.extend(handles);
    out.extend(spawn::scan_process_lines(language, src));
    out.extend(spawn::js_spawn_bindings(language, src));
    out.extend(destructured_requires(language, tree, src));
    out.sort_by_key(|u| (u.site_byte, u.kind as u8));
    out
}

/// How a hand-off argument names its callable.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Through<'s> {
    /// A bare name.
    Bare,
    /// A member of the object itself.
    Own,
    /// A member through a module, package, type or path, as written.
    Path(&'s str),
    /// A constructor reference, named by its class.
    New,
}

/// A callable an argument hands over, as written.
#[derive(Clone, Copy, Debug)]
struct Passed<'s> {
    name: &'s str,
    through: Through<'s>,
    /// Written in a syntax that only ever names a callable (`T::m`,
    /// `&f`, Kotlin `::f`, a Rust or C++ `a::b` path, Ruby
    /// `X.method(:m)`, PHP `[X::class, 'm']`), not a member read.
    explicit: bool,
}

/// Languages where a bare name in argument position is never a
/// reference to a function: Java, Groovy and Apex name a method only as
/// `T::m` / `this.&m`, Kotlin only as `::f`, and a bare Ruby name is a
/// call (`register(on_tick)` passes what `on_tick` returns) or a local.
fn bare_names_are_values(language: &str) -> bool {
    matches!(
        language,
        "java" | "kotlin" | "groovy" | "apex" | "ruby"
            // No function values at all, or only through a form of their
            // own (Elixir `&f/1`, Erlang `fun f/1`).
            | "glsl" | "elixir" | "erlang" | "hcl" | "verilog" | "vhdl" | "sql" | "ql"
    )
}

/// Languages whose bare names reach another file's functions with no
/// import naming them: C, C++ and Objective-C through the `#include`
/// closure, Go through the package. Every bare argument is recorded there,
/// and the resolver says which, if any, names a function.
fn bare_names_cross_files(language: &str) -> bool {
    matches!(language, "c" | "cpp" | "objc" | "go")
}

/// The calls of a file a callable is handed to as a plain argument: an
/// identifier argument, or the value of a keyword argument, naming one
/// (see [`HandoffNames`] for which are kept). The callee is recorded by
/// its last identifier, which is how the call's audit site names it;
/// `site_byte` is the argument's, `site_line` the call's.
fn callback_args(
    call: Node,
    src: &[u8],
    language: &str,
    names: &HandoffNames<'_>,
    out: &mut Vec<ExternalUse>,
) {
    // Kotlin keeps its arguments in `call_suffix` → `value_arguments`.
    let Some(args) = call
        .child_by_field_name("arguments")
        .or_else(|| call.child_by_field_name("args"))
        .or_else(|| {
            let mut c = call.walk();
            let suffix = call
                .named_children(&mut c)
                .find(|n| n.kind() == "call_suffix")?;
            let mut c = suffix.walk();
            suffix
                .named_children(&mut c)
                .find(|n| n.kind() == "value_arguments")
        })
    else {
        return;
    };
    let text = |n: Node| std::str::from_utf8(&src[n.byte_range()]).unwrap_or("");
    // C# `nameof(M)` is an operator that yields the name as a string: it
    // hands nothing over.
    if language == "csharp"
        && call.child_by_field_name("function").map(text) == Some("nameof")
    {
        return;
    }
    // A PHP string names a function only where the callee takes a
    // callable (`array_map('f', $xs)`); elsewhere it is data
    // (`array_column($rows, 'name')`, `relationLoaded('x')`).
    let php_callback = (language == "php")
        .then(|| {
            let strip = |t: &str| t.trim_start_matches('\\').to_string();
            let name = call.child_by_field_name("name").map(text);
            let key = match (call.kind(), name) {
                ("scoped_call_expression", Some(m)) => format!(
                    "{}::{m}",
                    strip(call.child_by_field_name("scope").map(text).unwrap_or(""))
                ),
                _ => strip(call.child_by_field_name("function").map(text)?),
            };
            cgg_core::stdlib::PHP_CALLABLE_ARG_FUNCS
                .iter()
                .find(|(f, _)| f.eq_ignore_ascii_case(&key))
                .map(|&(_, pos)| pos)
        })
        .flatten();
    let mut c = args.walk();
    let mut passed: Vec<(Passed, u32)> = Vec::new();
    for (idx, a) in args.named_children(&mut c).enumerate() {
        if language == "php"
            && matches!(
                a.named_child(0).map(|v| v.kind()),
                Some("string" | "encapsed_string")
            )
            && php_callback != Some(idx)
        {
            continue;
        }
        let a = match a.kind() {
            // Python `cb=f`, Kotlin/Swift/C# labelled arguments, Go and
            // Rust have none.
            "keyword_argument" | "named_argument" | "value_argument" | "argument" => {
                match a.child_by_field_name("value") {
                    Some(v) => v,
                    None => match a
                        .named_child((a.named_child_count() as u32).saturating_sub(1))
                    {
                        Some(v) => v,
                        None => continue,
                    },
                }
            }
            _ => a,
        };
        let Some(p) = passed_name(a, src, language) else {
            continue;
        };
        if p.through == Through::Bare
            && ((!p.explicit && bare_names_are_values(language))
                || names_data(a, src, language, p.name))
        {
            continue;
        }
        let keep = match p.through {
            Through::Own => names.callables.contains(p.name),
            Through::New => true,
            Through::Bare => {
                p.explicit
                    || names.callables.contains(p.name)
                    || names.imported.contains(p.name)
                    || names.star_import
                    || bare_names_cross_files(language)
            }
            Through::Path(q) => {
                let head = q
                    .split(['.', ':', '\\', '/'])
                    .find(|s| !s.is_empty())
                    .unwrap_or("");
                let own = q.strip_prefix("self.").map(|m| format!("this.{m}"));
                p.explicit
                    || names.objects.contains(own.as_deref().unwrap_or(q))
                    || names.imported.contains(head)
                    || head.starts_with(|c: char| c.is_uppercase())
            }
        };
        if keep
            && !passed
                .iter()
                .any(|(q, _)| q.name == p.name && q.through == p.through)
        {
            passed.push((p, a.start_byte() as u32));
        }
    }
    if passed.is_empty() {
        return;
    }
    let Some(f) = callee(call) else { return };
    let callee_text = text(f);
    let symbol = callee_text
        .rsplit(|c: char| !(c.is_alphanumeric() || c == '_' || c == '$'))
        .find(|x| !x.is_empty())
        .unwrap_or("");
    if symbol.is_empty() || passed.iter().any(|(p, _)| p.name == symbol) {
        return;
    }
    // A bare name or `this.m` in a class body outside every member (a
    // field initializer) names the class the tree puts it in; the record
    // carries that class's name where the qualifier would go.
    let class = enclosing_class(call, src).unwrap_or("");
    let js = matches!(language, "javascript" | "typescript");
    let foreign_this = js
        && passed.iter().any(|(p, _)| p.through == Through::Own)
        && this_rebound(call, src);
    for (p, byte) in passed {
        if foreign_this && p.through == Through::Own {
            continue;
        }
        let (form, alias) = match p.through {
            Through::Bare => (HANDOFF_BARE, class),
            Through::Own => (HANDOFF_OWN, class),
            Through::Path(q) => (HANDOFF_PATH, q),
            Through::New => (HANDOFF_NEW, ""),
        };
        // A class with no name is no part of its methods' names: the
        // record carries the method's own position.
        let anonymous = (js && p.through == Through::Own && class.is_empty())
            .then(|| anonymous_method(call, src, p.name))
            .flatten()
            .map(|at| format!("{HANDOFF_AT}{at}"));
        out.push(ExternalUse {
            kind: ExternalUseKind::CallbackArg,
            module: p.name.to_string(),
            symbol: symbol.to_string(),
            alias: anonymous.unwrap_or_else(|| alias.to_string()),
            form: form.to_string(),
            site_line: call.start_position().row as u32 + 1,
            site_byte: byte,
        });
    }
}

/// JS/TS: whether `this` at `n`, inside a class, is another object than
/// the class's (`function () { … }` within a method).
fn this_rebound(n: Node, src: &[u8]) -> bool {
    let mut cur = n.parent();
    let mut rebound = false;
    while let Some(p) = cur {
        if p.kind() == "class_body" {
            return rebound;
        }
        rebound |= crate::receiver_bindings::rebinds_this(p, src);
        cur = p.parent();
    }
    false
}

/// JS/TS: the first byte of the one method `name` the class expression
/// around `n` declares (`export default class { … }`, `return class { … }`).
fn anonymous_method(n: Node, src: &[u8], name: &str) -> Option<usize> {
    let mut cur = n.parent();
    while let Some(p) = cur {
        match p.kind() {
            "class" | "class_declaration" | "abstract_class_declaration" => {
                let body = p.child_by_field_name("body")?;
                let mut c = body.walk();
                let mut found = body.named_children(&mut c).filter(|m| {
                    m.kind() == "method_definition"
                        && node_is(m.child_by_field_name("name"), src, name)
                });
                let one = found.next()?;
                return found.next().is_none().then(|| one.start_byte());
            }
            _ => cur = p.parent(),
        }
    }
    None
}

/// The name of the class, struct or object whose body holds `n`, nearest
/// first; `None` inside an anonymous class body (`this` is that class) or
/// where no named type encloses it.
fn enclosing_class<'a>(n: Node, src: &'a [u8]) -> Option<&'a str> {
    let mut cur = n.parent();
    while let Some(p) = cur {
        match p.kind() {
            "class_declaration"
            | "class_definition"
            | "class"
            | "abstract_class_declaration"
            | "class_specifier"
            | "struct_specifier"
            | "struct_declaration"
            | "record_declaration"
            | "enum_declaration"
            | "interface_declaration"
            | "object_declaration"
            | "object_definition"
            | "trait_definition"
            | "mixin_declaration" => {
                let name = p.child_by_field_name("name").or_else(|| {
                    let mut c = p.walk();
                    p.named_children(&mut c).find(|k| {
                        matches!(k.kind(), "type_identifier" | "simple_identifier")
                    })
                })?;
                return std::str::from_utf8(&src[name.byte_range()]).ok();
            }
            // Java/C# `new T() { … }`, Kotlin `object : T { … }`.
            "object_creation_expression"
            | "anonymous_object_creation_expression"
            | "object_literal" => return None,
            _ => cur = p.parent(),
        }
    }
    None
}

/// Whether a bare argument name is data the tree itself shows, where
/// the resolver's tables do not: an Objective-C parameter of the
/// enclosing function or method (the ObjC plugin records no locals), or
/// a field or property a class enclosing the site declares (C#, Swift,
/// Dart, Scala and C++, whose bare names reach their class's members;
/// `FileFacts::data_members` holds these only under reference sites). A
/// C++ method defined outside its class (`void A::go()`) sees the fields
/// of the class `A` this file declares.
fn names_data(arg: Node, src: &[u8], language: &str, name: &str) -> bool {
    match language {
        "objc" => objc_parameter(arg, src, name),
        "csharp" | "swift" | "dart" | "scala" | "cpp" => {
            let mut p = arg.parent();
            while let Some(n) = p {
                if member_data_in(n, src, language, name) {
                    return true;
                }
                if language == "cpp"
                    && n.kind() == "function_definition"
                    && let Some(class) = cpp_out_of_class_owner(n, src)
                    && cpp_class_declares(n, src, class, name)
                {
                    return true;
                }
                p = n.parent();
            }
            false
        }
        _ => false,
    }
}

fn node_is(n: Option<Node>, src: &[u8], name: &str) -> bool {
    n.is_some_and(|n| std::str::from_utf8(&src[n.byte_range()]).ok() == Some(name))
}

/// Whether `body`, when it is a class body, declares the field or
/// property `name`.
fn member_data_in(body: Node, src: &[u8], language: &str, name: &str) -> bool {
    fn kids(n: Node<'_>) -> Vec<Node<'_>> {
        let mut c = n.walk();
        n.named_children(&mut c).collect()
    }
    match (language, body.kind()) {
        ("csharp", "declaration_list")
            if body.parent().is_some_and(|p| {
                matches!(
                    p.kind(),
                    "class_declaration"
                        | "struct_declaration"
                        | "record_declaration"
                        | "record_struct_declaration"
                        | "interface_declaration"
                )
            }) =>
        {
            // A primary constructor's parameters are in scope in the body.
            let ctor = body
                .parent()
                .into_iter()
                .flat_map(kids)
                .filter(|k| k.kind() == "parameter_list");
            let params = ctor
                .flat_map(kids)
                .filter(|k| k.kind() == "parameter")
                .any(|p| node_is(p.child_by_field_name("name"), src, name));
            params
                || kids(body).into_iter().any(|m| match m.kind() {
                    "field_declaration" | "event_field_declaration" => kids(m)
                        .into_iter()
                        .filter(|v| v.kind() == "variable_declaration")
                        .flat_map(kids)
                        .filter(|d| d.kind() == "variable_declarator")
                        .any(|d| {
                            node_is(
                                d.child_by_field_name("name")
                                    .or_else(|| d.named_child(0)),
                                src,
                                name,
                            )
                        }),
                    "property_declaration" | "event_declaration" => {
                        node_is(m.child_by_field_name("name"), src, name)
                    }
                    _ => false,
                })
        }
        ("swift", "class_body" | "enum_class_body" | "protocol_body") => {
            kids(body).into_iter().any(|m| {
                m.kind() == "property_declaration" && {
                    let mut c = m.walk();
                    m.children_by_field_name("name", &mut c).any(|pat| {
                        node_is(pat.child_by_field_name("bound_identifier"), src, name)
                    })
                }
            })
        }
        ("dart", "class_body" | "extension_body" | "enum_body") => {
            kids(body).into_iter().any(|member| {
                kids(member).into_iter().any(|ch| match ch.kind() {
                    "declaration" => kids(ch)
                        .into_iter()
                        .filter(|l| {
                            matches!(
                                l.kind(),
                                "initialized_identifier_list"
                                    | "static_final_declaration_list"
                            )
                        })
                        .flat_map(kids)
                        .any(|item| {
                            node_is(
                                item.child_by_field_name("name")
                                    .or_else(|| item.named_child(0))
                                    .filter(|n| n.kind() == "identifier"),
                                src,
                                name,
                            )
                        }),
                    // A getter reads as data.
                    "method_declaration" => ch
                        .child_by_field_name("signature")
                        .into_iter()
                        .flat_map(kids)
                        .filter(|g| g.kind() == "getter_signature")
                        .any(|g| node_is(g.child_by_field_name("name"), src, name)),
                    _ => false,
                })
            })
        }
        ("scala", "template_body") => {
            // Class parameters, `val`/`var` members.
            let params = body
                .parent()
                .and_then(|c| c.child_by_field_name("class_parameters"))
                .into_iter()
                .flat_map(kids)
                .filter(|p| p.kind() == "class_parameter")
                .any(|p| node_is(p.child_by_field_name("name"), src, name));
            params
                || kids(body).into_iter().any(|m| match m.kind() {
                    "val_definition" | "var_definition" => {
                        node_is(m.child_by_field_name("pattern"), src, name)
                    }
                    "val_declaration" | "var_declaration" => {
                        node_is(m.child_by_field_name("name"), src, name)
                    }
                    _ => false,
                })
        }
        ("cpp", "field_declaration_list") => cpp_fields_declare(body, src, name),
        _ => false,
    }
}

/// Whether a C++ `field_declaration_list` declares the data member
/// `name` (a function pointer included, a method declaration not).
fn cpp_fields_declare(list: Node, src: &[u8], name: &str) -> bool {
    let mut c = list.walk();
    list.named_children(&mut c)
        .filter(|m| m.kind() == "field_declaration")
        .any(|m| {
            let mut c = m.walk();
            m.children_by_field_name("declarator", &mut c).any(|mut d| {
                loop {
                    match d.kind() {
                        "field_identifier" | "identifier" => {
                            break node_is(Some(d), src, name);
                        }
                        // `void go();` declares a method: its name sits right
                        // under the function declarator.
                        "function_declarator" => {
                            match d.child_by_field_name("declarator") {
                                Some(inner)
                                    if !matches!(
                                        inner.kind(),
                                        "field_identifier" | "identifier"
                                    ) =>
                                {
                                    d = inner;
                                }
                                _ => break false,
                            }
                        }
                        _ => match d.child_by_field_name("declarator").or_else(|| {
                            let mut c = d.walk();
                            d.named_children(&mut c).find(|k| {
                                k.kind().ends_with("declarator")
                                    || k.kind() == "field_identifier"
                            })
                        }) {
                            Some(inner) => d = inner,
                            None => break false,
                        },
                    }
                }
            })
        })
}

/// The class a C++ function definition written outside it belongs to
/// (`void A::go() {…}` is `A`'s).
fn cpp_out_of_class_owner<'s>(def: Node, src: &'s [u8]) -> Option<&'s str> {
    let mut d = def.child_by_field_name("declarator")?;
    while d.kind() != "function_declarator" {
        d = d.child_by_field_name("declarator")?;
    }
    let q = d.child_by_field_name("declarator")?;
    if q.kind() != "qualified_identifier" {
        return None;
    }
    let scope = q.child_by_field_name("scope")?;
    let t = std::str::from_utf8(&src[scope.byte_range()]).ok()?;
    let last = t.rsplit("::").next()?.trim();
    (!last.is_empty()).then_some(last)
}

/// Whether a class or struct named `class` that this file declares
/// (outside any function body) has the data member `name`.
fn cpp_class_declares(from: Node, src: &[u8], class: &str, name: &str) -> bool {
    let mut root = from;
    while let Some(p) = root.parent() {
        root = p;
    }
    let mut stack = vec![root];
    while let Some(n) = stack.pop() {
        match n.kind() {
            "compound_statement" | "function_definition" => continue,
            "class_specifier" | "struct_specifier" | "union_specifier"
                if node_is(n.child_by_field_name("name"), src, class)
                    && n.child_by_field_name("body")
                        .is_some_and(|b| cpp_fields_declare(b, src, name)) =>
            {
                return true;
            }
            _ => {}
        }
        let mut c = n.walk();
        stack.extend(n.named_children(&mut c));
    }
    false
}

/// Whether `name` is a parameter of the Objective-C function or method
/// enclosing `arg` (the ObjC plugin records no locals).
fn objc_parameter(arg: Node, src: &[u8], name: &str) -> bool {
    let mut p = arg.parent();
    while let Some(n) = p {
        if matches!(n.kind(), "function_definition" | "method_definition") {
            break;
        }
        p = n.parent();
    }
    let Some(f) = p else { return false };
    // Every identifier a parameter declaration of the function holds:
    // C's `parameter_declaration` (through its declarator), an ObjC
    // method's `method_parameter`.
    let mut stack = vec![f];
    while let Some(n) = stack.pop() {
        if n.kind() == "compound_statement" {
            continue;
        }
        if matches!(n.kind(), "parameter_declaration" | "method_parameter") {
            let mut inner = vec![n];
            while let Some(m) = inner.pop() {
                if m.kind() == "identifier"
                    && std::str::from_utf8(&src[m.byte_range()]).ok() == Some(name)
                {
                    return true;
                }
                let mut c = m.walk();
                inner.extend(m.named_children(&mut c));
            }
            continue;
        }
        let mut c = n.walk();
        stack.extend(n.named_children(&mut c));
    }
    false
}

/// A qualifier written as a plain dotted path of identifiers (`pkg.mod`,
/// `Handlers`), never a call, index or literal.
fn plain_path<'s>(n: Node, src: &'s [u8]) -> Option<&'s str> {
    let t = std::str::from_utf8(&src[n.byte_range()]).ok()?;
    (!t.is_empty()
        && t.len() < 200
        && t.split('.').all(|s| {
            !s.is_empty()
                && s.chars()
                    .all(|c| c.is_alphanumeric() || c == '_' || c == '$')
        }))
    .then_some(t)
}

/// The callable an argument hands over, when it names one: a bare name
/// (`f`), a member of the object itself (`self.m`, `this.m`, C#
/// `this.M`, Swift `self.m`, Scala `this.m`), a method reference
/// (`this::m`, `T::m`, Kotlin `::f`), an address (`&f`, `&T::m`), a Rust
/// or C++ path (`m::f`), any of these bound (`f.bind(x)`,
/// `this.m.bind(this)`), a Go method value through the enclosing
/// method's receiver (`s.m`), a Scala method value (`m _`), Ruby
/// `method(:m)` (and `&method(:m)`, `X.method(:m)`), PHP callables
/// (`'f'`, `[$this, 'm']`, `[self::class, 'm']`, `[X::class, 'm']`,
/// `f(...)`, `$this->m(...)`, `X::m(...)`), and a member through a
/// plain path (`handlers.on_tick`, `Handlers.OnTick`). A member through
/// any other receiver (`o.h`, `make().h`) is not read: which callable it
/// names is not in the file.
fn passed_name<'s>(a: Node, src: &'s [u8], language: &str) -> Option<Passed<'s>> {
    let text = |n: Node| std::str::from_utf8(&src[n.byte_range()]).ok();
    let is_self = |n: Node| {
        matches!(
            n.kind(),
            "this" | "self" | "this_expression" | "self_expression"
        ) || (n.kind() == "identifier" && matches!(text(n), Some("self" | "this")))
    };
    let bare = |name: &'s str| Passed {
        name,
        through: Through::Bare,
        explicit: false,
    };
    let own = |name: &'s str| Passed {
        name,
        through: Through::Own,
        explicit: false,
    };
    let path = |q: &'s str, name: &'s str, explicit: bool| Passed {
        name,
        through: Through::Path(q),
        explicit,
    };
    match a.kind() {
        "identifier" | "simple_identifier" => text(a).map(bare),
        // `self.m` (Python), `this.m` (JS/TS, Dart), never `other.m`; a
        // member through a plain path (`handlers.on_tick`). Not Rust's
        // `self.m`, a field read.
        "attribute" | "member_expression" => {
            let obj = a.child_by_field_name("object")?;
            let member = a
                .child_by_field_name("attribute")
                .or_else(|| a.child_by_field_name("property"))?;
            let name = text(member)?;
            if is_self(obj) {
                Some(own(name))
            } else {
                Some(path(plain_path(obj, src)?, name, false))
            }
        }
        // Java `this::m`, `T::m`, `super::m`, `T::new`; Kotlin `::f`,
        // `T::f`, `::T`.
        "method_reference" | "callable_reference" => {
            let mut c = a.walk();
            let tokens: Vec<&str> = a.children(&mut c).map(|n| n.kind()).collect();
            // A class literal (`T::class`) names a class, not a callable.
            if tokens.contains(&"class") {
                return None;
            }
            let name = last_named(a)?;
            if !matches!(name.kind(), "identifier" | "simple_identifier") {
                return None;
            }
            let name = text(name)?;
            if tokens.contains(&"new") {
                // Java `T::new`: the class's constructor.
                return Some(Passed {
                    name,
                    through: Through::New,
                    explicit: true,
                });
            }
            let first = a.named_child(0)?;
            if first.id() == last_named(a)?.id() {
                // Only Kotlin's `::f` has no receiver.
                if tokens.first() != Some(&"::") {
                    return None;
                }
                // Kotlin `::f`; `::T` is `T`'s constructor.
                return Some(Passed {
                    name,
                    through: if language == "kotlin"
                        && name.starts_with(|ch: char| ch.is_uppercase())
                    {
                        Through::New
                    } else {
                        Through::Bare
                    },
                    explicit: true,
                });
            }
            if is_self(first) || first.kind() == "super" {
                return Some(own(name));
            }
            let q = plain_path(first, src)?;
            Some(path(q, name, true))
        }
        // Kotlin `this::m`: a navigation through `this` with a `::` suffix.
        // Swift `self.m`, and a member through a plain path (`T.m`).
        "navigation_expression" => {
            let obj = a.named_child(0)?;
            let suffix = last_named(a)?;
            let colons = suffix.child(0).is_some_and(|c| c.kind() == "::");
            let dot = suffix.child(0).is_some_and(|c| c.kind() == ".");
            let name = last_named(suffix).and_then(text)?;
            // A Kotlin `this.m` is a property read; only `this::m` names
            // a method.
            let swift = language == "swift";
            if is_self(obj) {
                return (colons || obj.kind() == "self_expression").then(|| own(name));
            }
            if swift && dot {
                return Some(path(plain_path(obj, src)?, name, false));
            }
            None
        }
        // C/C++ `&f`, `&T::m`.
        "pointer_expression" => {
            if a.child_by_field_name("operator").map(|o| o.kind()) != Some("&") {
                return None;
            }
            let arg = a.child_by_field_name("argument")?;
            match arg.kind() {
                "identifier" => text(arg).map(|name| Passed {
                    name,
                    through: Through::Bare,
                    explicit: true,
                }),
                "qualified_identifier" => qualified(arg, src),
                _ => None,
            }
        }
        // C++ `ns::f`, Rust `m::f`, `crate::m::f`, `T::f`.
        "qualified_identifier" if language == "cpp" => qualified(a, src),
        "scoped_identifier" if language == "rust" => {
            let name = a.child_by_field_name("name").and_then(text)?;
            let q = a.child_by_field_name("path").and_then(text)?;
            Some(path(q, name, true))
        }
        // JS/TS `f.bind(x)`, `this.m.bind(this)`.
        "call_expression" => {
            let f = a.child_by_field_name("function")?;
            if f.kind() != "member_expression"
                || f.child_by_field_name("property").and_then(text) != Some("bind")
            {
                return None;
            }
            passed_name(f.child_by_field_name("object")?, src, language)
        }
        // C# `this.M` (a method group through the object itself), or
        // through a plain path (`Handlers.OnTick`).
        "member_access_expression" => {
            let obj = a.child_by_field_name("expression")?;
            let name = a.child_by_field_name("name").and_then(text)?;
            if is_self(obj) {
                Some(own(name))
            } else {
                Some(path(plain_path(obj, src)?, name, false))
            }
        }
        // Scala `this.m`, `X.m`. Rust's `self.m` is a field read (its
        // `self` is a `self` node, never an identifier), and C's field
        // has no value.
        "field_expression" if language == "scala" => {
            let obj = a.child_by_field_name("value")?;
            let name = a.child_by_field_name("field").and_then(text)?;
            if obj.kind() == "identifier" && text(obj) == Some("this") {
                Some(own(name))
            } else {
                Some(path(plain_path(obj, src)?, name, false))
            }
        }
        // Scala `m _`, `X.m _`: eta-expansion of a method.
        "postfix_expression" if language == "scala" => {
            let inner = a.named_child(0)?;
            let last = last_named(a)?;
            if last.id() == inner.id() || text(last) != Some("_") {
                return None;
            }
            let p = passed_name(inner, src, language)?;
            Some(Passed {
                explicit: !matches!(p.through, Through::Own),
                ..p
            })
        }
        // Go `s.m` where `s` is the enclosing method's receiver, or a
        // member through a package (`handlers.OnTick`).
        "selector_expression" if language == "go" => {
            let obj = a.child_by_field_name("operand")?;
            if obj.kind() != "identifier" {
                return None;
            }
            let name = a.child_by_field_name("field").and_then(text)?;
            let mut p = a.parent();
            while let Some(n) = p {
                if matches!(n.kind(), "method_declaration" | "function_declaration") {
                    break;
                }
                p = n.parent();
            }
            let receiver = p
                .filter(|n| n.kind() == "method_declaration")
                .and_then(|n| n.child_by_field_name("receiver"))
                .and_then(|recv| {
                    let mut c = recv.walk();
                    recv.named_children(&mut c)
                        .find(|n| n.kind() == "parameter_declaration")
                })
                .and_then(|d| d.child_by_field_name("name"))
                .and_then(text);
            if receiver.is_some() && receiver == text(obj) {
                Some(own(name))
            } else {
                Some(path(text(obj)?, name, false))
            }
        }
        // Lua `m.f` through a module table.
        "dot_index_expression" if language == "lua" => {
            let table = a.child_by_field_name("table")?;
            let name = a.child_by_field_name("field").and_then(text)?;
            Some(path(plain_path(table, src)?, name, false))
        }
        // Ruby `&method(:m)`.
        "block_argument" if language == "ruby" => {
            passed_name(a.named_child(0)?, src, language)
        }
        // Ruby `method(:m)`, `self.method(:m)`, `instance_method(:m)`,
        // `X.method(:m)`.
        "call" if language == "ruby" => {
            let m = a.child_by_field_name("method").and_then(text)?;
            if !cgg_core::stdlib::RUBY_METHOD_NAMING_CALLS
                .iter()
                .any(|(n, i)| *n == m && *i == 0)
            {
                return None;
            }
            let args = a.child_by_field_name("arguments")?;
            let sym = args.named_child(0)?;
            if sym.kind() != "simple_symbol" {
                return None;
            }
            let name = text(sym).map(|t| t.trim_start_matches(':'))?;
            match a.child_by_field_name("receiver") {
                None => Some(own(name)),
                Some(r) if is_self(r) => Some(own(name)),
                Some(r) if matches!(r.kind(), "constant" | "scope_resolution") => {
                    Some(path(text(r)?, name, true))
                }
                Some(_) => None,
            }
        }
        // Groovy `this.&m`, `T.&m`, and Groovy 3 `this::m`, `T::m`,
        // `T::new`.
        "method_pointer_expression" | "method_reference_expression"
            if language == "groovy" =>
        {
            let obj = a
                .child_by_field_name("object")
                .or_else(|| a.child_by_field_name("target"))?;
            let name = a
                .child_by_field_name("method")
                .or_else(|| a.child_by_field_name("name"));
            if name.is_none_or(|n| n.kind() == "new") {
                // `T::new`: the reference names only its class.
                return (a.kind() == "method_reference_expression"
                    && obj.kind() == "identifier")
                    .then(|| text(obj))
                    .flatten()
                    .map(|name| Passed {
                        name,
                        through: Through::New,
                        explicit: true,
                    });
            }
            let name = name?;
            if name.kind() != "identifier" {
                return None;
            }
            let name = text(name)?;
            if is_self(obj) {
                Some(own(name))
            } else {
                Some(path(plain_path(obj, src)?, name, true))
            }
        }
        // Dart `T.new`: a tear-off of the class's unnamed constructor.
        "constructor_tearoff" if language == "dart" && a.named_child_count() == 1 => {
            let ty = a.named_child(0)?;
            text(ty).map(|name| Passed {
                name,
                through: Through::New,
                explicit: true,
            })
        }
        // PHP `'f'`: a function named by a string.
        // A namespaced `'App\f'` names `f`, and `'App\C::m'` `m` through
        // `App\C`, as the plugin's own value reference reads them.
        "string" | "encapsed_string" if language == "php" => {
            let t = php_string(a, src)?;
            match t.rsplit_once("::") {
                Some((class, m)) => {
                    let class = class.trim_start_matches('\\');
                    (!class.is_empty() && !m.is_empty()).then(|| path(class, m, true))
                }
                // `'App\f'` only in the namespace it names: anywhere else
                // the bare reading would be another namespace's `f`.
                None => match t.trim_start_matches('\\').rsplit_once('\\') {
                    Some((ns, name)) => (!name.is_empty()
                        && php_file_namespace(a, src)
                            .is_some_and(|f| f.eq_ignore_ascii_case(ns)))
                    .then(|| bare(name)),
                    None => (!t.is_empty()).then(|| bare(t)),
                },
            }
        }
        // PHP `[$this, 'm']`, `[self::class, 'm']`, `[static::class, 'm']`,
        // `[X::class, 'm']`.
        "array_creation_expression" if language == "php" => {
            let mut c = a.walk();
            let els: Vec<Node> = a
                .named_children(&mut c)
                .filter(|n| n.kind() == "array_element_initializer")
                .collect();
            let [obj, name] = els.as_slice() else {
                return None;
            };
            let obj = obj.named_child(0)?;
            let name = php_string(name.named_child(0)?, src)?;
            match obj.kind() {
                "variable_name" if text(obj) == Some("$this") => Some(own(name)),
                "class_constant_access_expression" => match text(obj)? {
                    "self::class" | "static::class" => Some(own(name)),
                    t => {
                        let class = t.strip_suffix("::class")?;
                        Some(path(class, name, true))
                    }
                },
                _ => None,
            }
        }
        // PHP first-class callables `f(...)`, `$this->m(...)`,
        // `self::m(...)`, `X::m(...)`.
        "function_call_expression"
        | "member_call_expression"
        | "scoped_call_expression"
            if language == "php" =>
        {
            let args = a.child_by_field_name("arguments")?;
            let mut c = args.walk();
            let placeholder = args
                .named_children(&mut c)
                .any(|n| n.kind() == "variadic_placeholder");
            if !placeholder {
                return None;
            }
            match a.kind() {
                "function_call_expression" => {
                    let f = a.child_by_field_name("function")?;
                    (f.kind() == "name")
                        .then(|| text(f))
                        .flatten()
                        .map(|name| Passed {
                            name,
                            through: Through::Bare,
                            explicit: true,
                        })
                }
                "member_call_expression" => {
                    let obj = a.child_by_field_name("object")?;
                    if text(obj) != Some("$this") {
                        return None;
                    }
                    a.child_by_field_name("name").and_then(text).map(own)
                }
                _ => {
                    let scope = a.child_by_field_name("scope").and_then(text)?;
                    let name = a.child_by_field_name("name").and_then(text)?;
                    if matches!(scope, "self" | "static") {
                        Some(own(name))
                    } else if scope == "parent" {
                        None
                    } else {
                        Some(path(scope, name, true))
                    }
                }
            }
        }
        _ => None,
    }
}

/// A C++ `ns::f` / `T::m` (also behind `&`): the scope as written and the
/// name.
fn qualified<'s>(q: Node, src: &'s [u8]) -> Option<Passed<'s>> {
    let text = |n: Node| std::str::from_utf8(&src[n.byte_range()]).ok();
    let scope = q.child_by_field_name("scope").and_then(text)?;
    let name = q.child_by_field_name("name")?;
    if name.kind() != "identifier" {
        return None;
    }
    Some(Passed {
        name: text(name)?,
        through: Through::Path(scope),
        explicit: true,
    })
}

/// The text of a PHP string literal with no interpolation.
/// The namespace a PHP file's `namespace X;` (or the `namespace X { … }`
/// holding `n`) declares.
fn php_file_namespace<'s>(n: Node, src: &'s [u8]) -> Option<&'s str> {
    let mut root = n;
    while let Some(p) = root.parent() {
        root = p;
    }
    let mut c = root.walk();
    let mut found = None;
    for d in root.named_children(&mut c) {
        if d.kind() != "namespace_definition" || d.start_byte() > n.start_byte() {
            continue;
        }
        // A braced namespace counts only around `n`.
        if d.child_by_field_name("body").is_some() && d.end_byte() < n.end_byte() {
            continue;
        }
        found = d
            .child_by_field_name("name")
            .and_then(|x| std::str::from_utf8(&src[x.byte_range()]).ok())
            .map(|x| x.trim_start_matches('\\'));
    }
    found
}

fn php_string<'s>(n: Node, src: &'s [u8]) -> Option<&'s str> {
    if !matches!(n.kind(), "string" | "encapsed_string") {
        return None;
    }
    let mut c = n.walk();
    let parts: Vec<Node> = n.named_children(&mut c).collect();
    let [content] = parts.as_slice() else {
        return None;
    };
    (content.kind() == "string_content")
        .then(|| std::str::from_utf8(&src[content.byte_range()]).ok())
        .flatten()
}

fn last_named(n: Node) -> Option<Node> {
    n.named_child((n.named_child_count() as u32).checked_sub(1)?)
}

fn use_at(
    kind: ExternalUseKind,
    module: &str,
    symbol: &str,
    form: &str,
    line: u32,
    byte: u32,
) -> ExternalUse {
    ExternalUse {
        kind,
        module: module.to_string(),
        symbol: symbol.to_string(),
        alias: String::new(),
        form: form.to_string(),
        site_line: line,
        site_byte: byte,
    }
}

/// Rust `extern "C" { fn f(); }` blocks: each item is a foreign
/// declaration of the library a preceding `#[link(name = "…")]` names.
fn rust_foreign_blocks(tree: &Tree, src: &[u8], out: &mut Vec<ExternalUse>) {
    let text = |n: Node| std::str::from_utf8(&src[n.byte_range()]).unwrap_or("");
    let mut stack = vec![tree.root_node()];
    while let Some(n) = stack.pop() {
        let mut c = n.walk();
        stack.extend(n.children(&mut c));
        if n.kind() != "foreign_mod_item" {
            continue;
        }
        // `#[link(name = "z")]` is the block's preceding sibling.
        let mut lib = String::new();
        let mut prev = n.prev_named_sibling();
        while let Some(p) = prev {
            if p.kind() != "attribute_item" {
                break;
            }
            let t = text(p);
            if t.contains("link")
                && let Some(i) = t.find("name")
            {
                let rest = &t[i..];
                if let Some(q) = rest.find('"') {
                    let rest = &rest[q + 1..];
                    lib = rest.split('"').next().unwrap_or("").to_string();
                }
            }
            prev = p.prev_named_sibling();
        }
        let abi = text(n).split('{').next().unwrap_or("").trim().to_string();
        let lib = if lib.is_empty() {
            format!("<{abi}>")
        } else {
            lib
        };
        let mut c = n.walk();
        let Some(body) = n.child_by_field_name("body") else {
            continue;
        };
        for item in body.named_children(&mut c) {
            if item.kind() == "function_signature_item"
                && let Some(name) = item.child_by_field_name("name")
            {
                // `#[link_name = "sym"]` renames the native symbol.
                let mut sym = text(name).to_string();
                let mut prev = item.prev_named_sibling();
                while let Some(p) = prev.filter(|p| p.kind() == "attribute_item") {
                    let t = text(p);
                    if let Some(rest) = t.split("link_name").nth(1)
                        && let Some(q) = quoted(rest)
                    {
                        sym = q.to_string();
                    }
                    prev = p.prev_named_sibling();
                }
                let mut u = use_at(
                    ExternalUseKind::ForeignDecl,
                    &lib,
                    &sym,
                    "extern-block",
                    item.start_position().row as u32 + 1,
                    item.start_byte() as u32,
                );
                u.alias = text(name).to_string();
                out.push(u);
            }
        }
    }
}

/// The first `"…"` or `'…'` quoted string on a line.
fn quoted(line: &str) -> Option<&str> {
    let i = line.find(['"', '\''])?;
    let q = line[i..].chars().next()?;
    let rest = &line[i + 1..];
    rest.find(q).map(|j| &rest[..j])
}

/// Forms a line scan reads reliably and the grammars either do not
/// expose or expose only as comments: Kivy `#:import`, Verilog
/// `` `include ``, assembly `syscall`/`.extern`, Smithy `use`, Protobuf
/// `import`, OpenAPI/AsyncAPI external `$ref`, HCL `module` sources and
/// providers, Nix fetchers and Verilog DPI imports. Foreign-function
/// declarations of the other languages are read by [`ffi`].
fn scan_lines(language: &str, src: &[u8]) -> Vec<ExternalUse> {
    let Ok(text) = std::str::from_utf8(src) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    let mut byte = 0u32;
    let mut in_module_block = false;
    let mut in_providers = false;
    let mut fetcher: Option<(String, u32, u32)> = None;
    let mut owner = String::new();
    for (i, raw) in text.split_inclusive('\n').enumerate() {
        let line_no = i as u32 + 1;
        let at = byte;
        byte += raw.len() as u32;
        let line = raw.trim();
        if line.is_empty() {
            continue;
        }
        let push =
            |out: &mut Vec<ExternalUse>, kind, module: &str, symbol: &str, form: &str| {
                if !module.trim().is_empty() {
                    out.push(use_at(kind, module.trim(), symbol, form, line_no, at));
                }
            };
        match language {
            "kivy" => {
                if let Some(rest) = line.strip_prefix("#:import") {
                    let mut w = rest.split_whitespace();
                    let alias = w.next().unwrap_or("");
                    let module = w.next().unwrap_or(alias);
                    let mut u = use_at(
                        ExternalUseKind::Import,
                        module,
                        "",
                        "kv-import",
                        line_no,
                        at,
                    );
                    u.alias = alias.to_string();
                    out.push(u);
                } else if let Some(rest) = line.strip_prefix("#:include") {
                    push(
                        &mut out,
                        ExternalUseKind::Import,
                        rest.trim().trim_start_matches("force").trim(),
                        "",
                        "kv-include",
                    );
                }
            }
            "verilog" => {
                if line.starts_with("`include") {
                    if let Some(q) = quoted(line) {
                        push(&mut out, ExternalUseKind::Import, q, "", "include");
                    }
                } else if let Some(rest) = line.strip_prefix("import ") {
                    if rest.trim_start().starts_with("\"DPI") {
                        let name = rest
                            .split('(')
                            .next()
                            .unwrap_or("")
                            .split_whitespace()
                            .last()
                            .unwrap_or("");
                        push(
                            &mut out,
                            ExternalUseKind::ForeignDecl,
                            "DPI-C",
                            name,
                            "dpi-import",
                        );
                    } else {
                        let pkg = rest.split("::").next().unwrap_or("").trim();
                        push(
                            &mut out,
                            ExternalUseKind::Import,
                            pkg,
                            "",
                            "package-import",
                        );
                    }
                }
            }
            "asm" => {
                let l = line.split(['#', ';']).next().unwrap_or("").trim();
                let l = l
                    .strip_prefix(|c: char| c.is_ascii_digit())
                    .map_or(l, |r| r.trim_start());
                let mut w = l.split_whitespace();
                let first = w.next().unwrap_or("").to_ascii_lowercase();
                match first.as_str() {
                    ".extern" | "extern" | ".extrn" | "extrn" => {
                        for name in
                            l.split_whitespace().skip(1).flat_map(|x| x.split(','))
                        {
                            push(
                                &mut out,
                                ExternalUseKind::Import,
                                name.split(':').next().unwrap_or(name),
                                "",
                                "extern",
                            );
                        }
                    }
                    ".include" | "%include" | "include" => {
                        if let Some(q) = quoted(l) {
                            push(&mut out, ExternalUseKind::Import, q, "", "include");
                        }
                    }
                    m if cgg_core::stdlib::SYSCALL_MNEMONICS.contains(&m) => {
                        let operand = w.next().unwrap_or("");
                        // `int` only enters the kernel through its vector.
                        if m != "int"
                            || matches!(
                                operand,
                                "0x80"
                                    | "$0x80"
                                    | "0x2e"
                                    | "$0x2e"
                                    | "0x21"
                                    | "21h"
                                    | "80h"
                                    | "$128"
                            )
                        {
                            let sym = if operand.is_empty() {
                                m.to_string()
                            } else {
                                format!("{m} {operand}")
                            };
                            push(&mut out, ExternalUseKind::Syscall, "syscall", &sym, m);
                        }
                    }
                    _ => {}
                }
            }
            "smithy" => {
                if let Some(rest) = line.strip_prefix("use ") {
                    push(&mut out, ExternalUseKind::Import, rest, "", "use");
                }
            }
            "proto" => {
                if let Some(rest) = line.strip_prefix("import ") {
                    if let Some(q) = quoted(rest) {
                        push(&mut out, ExternalUseKind::Import, q, "", "import");
                    }
                }
            }
            "openapi" | "asyncapi" => {
                let l = line.trim_start_matches(['-', ' ', '{']);
                for key in ["$ref:", "\"$ref\":", "'$ref':"] {
                    if let Some(rest) = l.find(key).map(|i| &l[i + key.len()..]) {
                        let v = rest
                            .trim()
                            .trim_end_matches([',', '}'])
                            .trim()
                            .trim_matches(['"', '\'']);
                        if !v.starts_with('#') && !v.is_empty() {
                            let target = v.split('#').next().unwrap_or(v);
                            push(
                                &mut out,
                                ExternalUseKind::Import,
                                target,
                                v.split('#').nth(1).unwrap_or(""),
                                "$ref",
                            );
                        }
                    }
                }
            }
            "hcl" => {
                if line.starts_with("module ") && line.ends_with('{') {
                    in_module_block = true;
                } else if line.starts_with("required_providers") {
                    in_providers = true;
                } else if let Some(rest) = line.strip_prefix("provider ") {
                    if let Some(q) = quoted(rest) {
                        push(
                            &mut out,
                            ExternalUseKind::Provider,
                            q,
                            "provider",
                            "provider",
                        );
                    }
                } else if (in_module_block || in_providers) && line.starts_with("source")
                {
                    if let Some(q) = quoted(line) {
                        let form = if in_providers {
                            "required-provider"
                        } else {
                            "module-source"
                        };
                        push(
                            &mut out,
                            ExternalUseKind::Provider,
                            q,
                            if in_providers { "provider" } else { "module" },
                            form,
                        );
                    }
                }
                if line == "}" {
                    in_module_block = false;
                    if in_providers && raw.starts_with('}') {
                        in_providers = false;
                    }
                }
            }
            "nix" => {
                for f in [
                    "fetchFromGitHub",
                    "fetchFromGitLab",
                    "fetchgit",
                    "fetchGit",
                    "fetchurl",
                    "fetchTarball",
                    "fetchzip",
                    "fetchFromSourcehut",
                ] {
                    if line.contains(f)
                        && (line.contains(&format!("{f} {{"))
                            || line.contains(&format!("{f} \"")))
                    {
                        fetcher = Some((f.to_string(), line_no, at));
                        owner.clear();
                        let after = line.split(f).nth(1).unwrap_or("").trim_start();
                        if after.starts_with('"')
                            && let Some(q) = quoted(after)
                        {
                            push(&mut out, ExternalUseKind::Provider, q, f, f);
                            fetcher = None;
                        }
                    }
                }
                if let Some((f, l0, b0)) = fetcher.clone() {
                    let value = |part: &str, key: &str| -> Option<String> {
                        let (_, rest) = part.split_once(key)?;
                        let rest = rest.trim_start().strip_prefix('=')?;
                        Some(rest.trim().trim_matches(['"', '}', ' ']).to_string())
                    };
                    for part in line.split(';') {
                        if let Some(v) = value(part, "owner") {
                            owner = v;
                        }
                        if let Some(v) = value(part, "repo") {
                            let host = if f.contains("GitLab") {
                                "gitlab"
                            } else {
                                "github"
                            };
                            let m = format!("{host}:{owner}/{v}");
                            out.push(use_at(
                                ExternalUseKind::Provider,
                                &m,
                                &f,
                                &f,
                                l0,
                                b0,
                            ));
                            fetcher = None;
                        }
                        if let Some(v) = value(part, "url") {
                            out.push(use_at(
                                ExternalUseKind::Provider,
                                &v,
                                &f,
                                &f,
                                l0,
                                b0,
                            ));
                            fetcher = None;
                        }
                    }
                }
            }
            "zig" => {
                if (line.contains("@cImport") || line.contains("@cInclude"))
                    && let Some(q) = line.split("@cInclude").nth(1).and_then(quoted)
                {
                    push(&mut out, ExternalUseKind::Import, q, "", "cInclude");
                }
            }
            _ => {}
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn callee_suffixes_match_on_segment_boundaries() {
        assert!(callee_matches("subprocess.run", "subprocess.run"));
        assert!(callee_matches("Command::new", "std::process::Command::new"));
        assert!(callee_matches("os:cmd", "os:cmd"));
        assert!(!callee_matches("exec", "myexec"));
        assert!(callee_matches("exec", "child_process.exec"));
    }

    fn uses(lang: &str, src: &str) -> Vec<ExternalUse> {
        let reg = crate::PluginRegistry::with_v1_plugins();
        let p = reg.all().iter().find(|p| p.id() == lang).unwrap();
        let mut parser = tree_sitter::Parser::new();
        parser.set_language(&p.ts_language()).unwrap();
        let tree = parser.parse(src, None).unwrap();
        extract(lang, &tree, src.as_bytes(), &Default::default())
    }

    /// The hand-off records of `src`: `(callable, callee, form, qualifier)`,
    /// with `callables` the file's own callable names and `imported` the
    /// names its imports bind.
    fn handoffs(
        lang: &str,
        src: &str,
        callables: &[&str],
        imported: &[&str],
    ) -> Vec<(String, String, String, String)> {
        let reg = crate::PluginRegistry::with_v1_plugins();
        let p = reg.all().iter().find(|p| p.id() == lang).unwrap();
        let mut parser = tree_sitter::Parser::new();
        parser.set_language(&p.ts_language()).unwrap();
        let tree = parser.parse(src, None).unwrap();
        let names = HandoffNames {
            callables: callables.iter().copied().collect(),
            imported: imported.iter().copied().collect(),
            ..Default::default()
        };
        extract(lang, &tree, src.as_bytes(), &names)
            .into_iter()
            .filter(|u| u.kind == ExternalUseKind::CallbackArg)
            .map(|u| (u.module, u.symbol, u.form, u.alias))
            .collect()
    }

    #[test]
    fn callables_passed_as_arguments_are_recorded() {
        let run = |lang: &str, src: &str, names: &[&str]| -> Vec<(String, String)> {
            handoffs(lang, src, names, &[])
                .into_iter()
                .map(|(m, s, _, _)| (m, s))
                .collect()
        };
        assert_eq!(
            run(
                "python",
                "hub.register(on_tick)\nt = Thread(target=work, args=(x,))\nprint(other)\n",
                &["on_tick", "work"]
            ),
            vec![
                ("on_tick".to_string(), "register".to_string()),
                ("work".to_string(), "Thread".to_string())
            ]
        );
        assert_eq!(
            run("javascript", "emitter.on('x', handle);\n", &["handle"]),
            vec![("handle".to_string(), "on".to_string())]
        );
        // Members of the object itself, method references, addresses and
        // bound functions name the callable too; another object's member
        // does not.
        assert_eq!(
            run(
                "python",
                "class A:\n  def f(self):\n    hub.register(self.on_tick)\n    hub.register(other.on_tick)\n",
                &["on_tick"]
            ),
            vec![("on_tick".to_string(), "register".to_string())]
        );
        assert_eq!(
            run(
                "typescript",
                "class A { f() { hub.on('x', this.h); hub.on('y', g.bind(this)); hub.on('z', this.h.bind(this)); hub.on('w', o.h); } }\n",
                &["h", "g"]
            ),
            vec![
                ("h".to_string(), "on".to_string()),
                ("g".to_string(), "on".to_string()),
                ("h".to_string(), "on".to_string())
            ]
        );
        assert_eq!(
            run(
                "java",
                "class A { void f() { hub.register(this::h); hub.register(A::g); } }\n",
                &["h", "g"]
            ),
            vec![
                ("h".to_string(), "register".to_string()),
                ("g".to_string(), "register".to_string())
            ]
        );
        // A bare Kotlin name is a value: only `::g` names the function.
        assert_eq!(
            run(
                "kotlin",
                "class A { fun f() { hub.register(this::h); hub.register(::g); hub.register(cb = g) } }\n",
                &["h", "g"]
            ),
            vec![
                ("h".to_string(), "register".to_string()),
                ("g".to_string(), "register".to_string())
            ]
        );
        let pairs = |v: &[&str], sym: &str| -> Vec<(String, String)> {
            v.iter().map(|n| (n.to_string(), sym.to_string())).collect()
        };
        // C# method groups, bare and through `this`; never another object's.
        assert_eq!(
            run(
                "csharp",
                "class A { void F() { hub.Register(H); hub.Register(this.G); hub.Register(o.H); } }\n",
                &["H", "G"]
            ),
            pairs(&["H", "G"], "Register")
        );
        // Go: a bare function and a method value through the receiver.
        assert_eq!(
            run(
                "go",
                "package a\nfunc (s *S) run() { hub.Register(s.h); hub.Register(top); hub.Register(o.h) }\n",
                &["h", "top"]
            ),
            pairs(&["h", "top"], "Register")
        );
        assert_eq!(
            run(
                "swift",
                "class A { func f() { hub.register(h); hub.register(self.g); hub.register(cb: h); hub.register(o.h) } }\n",
                &["h", "g"]
            ),
            pairs(&["h", "g", "h"], "register")
        );
        assert_eq!(
            run(
                "dart",
                "class A { void f() { hub.register(h); hub.register(this.g); hub.register(cb: h); hub.register(o.h); } }\n",
                &["h", "g"]
            ),
            pairs(&["h", "g", "h"], "register")
        );
        assert_eq!(
            run(
                "scala",
                "class A { def f(): Unit = { hub.register(h); hub.register(this.g); hub.register(h _); hub.register(o.h) } }\n",
                &["h", "g"]
            ),
            pairs(&["h", "g", "h"], "register")
        );
        assert_eq!(
            run(
                "ruby",
                "class A\n  def f\n    hub.register(method(:h))\n    hub.register(&method(:g))\n    hub.register(o.method(:h))\n  end\nend\n",
                &["h", "g"]
            ),
            pairs(&["h", "g"], "register")
        );
        assert_eq!(
            run(
                "php",
                "<?php class A { function f() { $hub->register([$this, 'h']); $hub->register('top'); $hub->register($this->g(...)); $hub->register([self::class, 'g']); $hub->register([$o, 'h']); $hub->register(\"x $h\"); } }\n",
                &["h", "g", "top"]
            ),
            pairs(&["h", "g", "g"], "register")
        );
        // A PHP string is a callable only where the callee takes one.
        assert_eq!(
            run(
                "php",
                "<?php function f($rows) { array_map('top', $rows); array_column($rows, 'top'); \\array_filter($rows, 'top'); usort($rows, 'top'); $m->relationLoaded('top'); }\n",
                &["top"]
            ),
            vec![
                ("top".to_string(), "array_map".to_string()),
                ("top".to_string(), "array_filter".to_string()),
                ("top".to_string(), "usort".to_string())
            ]
        );
        // Rust's `self.h` is a field read, not a method handed over.
        assert!(
            run(
                "rust",
                "impl A { fn f(&self) { hub.register(self.h); } }\n",
                &["h"]
            )
            .is_empty()
        );
        assert_eq!(
            run("cpp", "void f() { reg(&h); reg(&A::g); }\n", &["h", "g"]),
            vec![
                ("h".to_string(), "reg".to_string()),
                ("g".to_string(), "reg".to_string())
            ]
        );
        // A name the file does not define as a callable, nor an import
        // binds, is not recorded...
        assert!(
            run("python", "def f():\n    http.handle(\"/\", h)\n", &["f"]).is_empty()
        );
        // ...except where a bare name reaches another file's function with
        // no import naming it (Go's package, C's `#include` closure).
        assert_eq!(
            run(
                "go",
                "package m\nfunc f() { http.HandleFunc(\"/\", h) }\n",
                &["f"]
            ),
            pairs(&["h"], "HandleFunc")
        );
        assert_eq!(
            run("c", "void f(void) { signal(2, on_signal); }\n", &["f"]),
            pairs(&["on_signal"], "signal")
        );
    }

    #[test]
    fn class_body_handoffs_record_their_class() {
        let one = |m: &str, form: &str, q: &str| {
            vec![(
                m.to_string(),
                "register".to_string(),
                form.to_string(),
                q.to_string(),
            )]
        };
        // A field initializer: the class the tree puts it in.
        assert_eq!(
            handoffs(
                "typescript",
                "class Page {\n  build(x) { return x; }\n  cached = hub.register(this.build);\n}\n",
                &["build"],
                &[]
            ),
            one("build", HANDOFF_OWN, "Page")
        );
        assert_eq!(
            handoffs(
                "csharp",
                "class Cb {\n  static void Begin() {}\n  static object A = Hub.register(Begin);\n}\n",
                &["Begin"],
                &[]
            ),
            one("Begin", HANDOFF_BARE, "Cb")
        );
        // `this` in an anonymous class body is that class: no name.
        assert_eq!(
            handoffs(
                "java",
                "class Svc {\n  void run() {}\n  Object o = new Object() { void f() { hub.register(this::run); } };\n}\n",
                &["run", "f"],
                &[]
            ),
            one("run", HANDOFF_OWN, "")
        );
        // `nameof(M)` hands nothing over.
        assert!(
            handoffs(
                "csharp",
                "class Cb {\n  static void Begin() {}\n  string N() { return nameof(Begin); }\n}\n",
                &["Begin", "N"],
                &[]
            )
            .is_empty()
        );
    }

    #[test]
    fn handoffs_through_imports_and_paths_record_their_qualifier() {
        let one = |m: &str, s: &str, form: &str, q: &str| {
            vec![(
                m.to_string(),
                s.to_string(),
                form.to_string(),
                q.to_string(),
            )]
        };
        // A name an import binds, bare.
        assert_eq!(
            handoffs("python", "hub.register(on_tick)\n", &[], &["on_tick"]),
            one("on_tick", "register", HANDOFF_BARE, "")
        );
        // Groovy method pointers and references; Dart `T.new`.
        assert_eq!(
            handoffs(
                "groovy",
                "class G { def f() { hub.register(this.&run); hub.register(Handlers.&onTick); hub.register(Handlers::onMsg); hub.register(Widget::new) } }\n",
                &["run", "f"],
                &[]
            ),
            vec![
                (
                    "run".to_string(),
                    "register".to_string(),
                    HANDOFF_OWN.to_string(),
                    // The class the tree puts the site in.
                    "G".to_string()
                ),
                (
                    "onTick".to_string(),
                    "register".to_string(),
                    HANDOFF_PATH.to_string(),
                    "Handlers".to_string()
                ),
                (
                    "onMsg".to_string(),
                    "register".to_string(),
                    HANDOFF_PATH.to_string(),
                    "Handlers".to_string()
                ),
                (
                    "Widget".to_string(),
                    "register".to_string(),
                    HANDOFF_NEW.to_string(),
                    String::new()
                )
            ]
        );
        assert_eq!(
            handoffs(
                "dart",
                "void f() { fancy.register(Widget.new); }\n",
                &["f"],
                &[]
            ),
            one("Widget", "register", HANDOFF_NEW, "")
        );
        // A constructor reference, named by its class.
        assert_eq!(
            handoffs(
                "java",
                "class A { void f() { Hub.register(Widget::new); } }\n",
                &["f"],
                &[]
            ),
            one("Widget", "register", HANDOFF_NEW, "")
        );
        assert_eq!(
            handoffs(
                "kotlin",
                "fun f() { hub.register(::Widget); hub.register(::onTick); hub.check(Widget::class) }\n",
                &["f"],
                &[]
            ),
            vec![
                (
                    "Widget".to_string(),
                    "register".to_string(),
                    HANDOFF_NEW.to_string(),
                    String::new()
                ),
                (
                    "onTick".to_string(),
                    "register".to_string(),
                    HANDOFF_BARE.to_string(),
                    String::new()
                )
            ]
        );
        assert_eq!(
            handoffs("typescript", "bus.on('x', onTick);\n", &[], &["onTick"]),
            one("onTick", "on", HANDOFF_BARE, "")
        );
        // Through a module, package or type.
        assert_eq!(
            handoffs(
                "python",
                "hub.register(handlers.on_tick)\n",
                &[],
                &["handlers"]
            ),
            one("on_tick", "register", HANDOFF_PATH, "handlers")
        );
        assert_eq!(
            handoffs("typescript", "bus.on('x', h.onTick);\n", &[], &["h"]),
            one("onTick", "on", HANDOFF_PATH, "h")
        );
        assert_eq!(
            handoffs(
                "go",
                "package m\nfunc f() { hub.Register(handlers.OnTick) }\n",
                &["f"],
                &["handlers"]
            ),
            one("OnTick", "Register", HANDOFF_PATH, "handlers")
        );
        assert_eq!(
            handoffs(
                "rust",
                "fn f() { let a = r.layer(from_fn(log_request::log_requests)); }\n",
                &["f"],
                &[]
            ),
            one("log_requests", "from_fn", HANDOFF_PATH, "log_request")
        );
        assert_eq!(
            handoffs(
                "java",
                "class A { void f() { hub.register(Handlers::onTick); } }\n",
                &["f"],
                &[]
            ),
            one("onTick", "register", HANDOFF_PATH, "Handlers")
        );
        assert_eq!(
            handoffs(
                "kotlin",
                "class A { fun f() { hub.register(::onTick); hub.register(Handlers::onMsg) } }\n",
                &["f"],
                &["onTick"]
            ),
            vec![
                (
                    "onTick".into(),
                    "register".into(),
                    HANDOFF_BARE.into(),
                    // The class the tree puts the site in.
                    "A".into()
                ),
                (
                    "onMsg".into(),
                    "register".into(),
                    HANDOFF_PATH.into(),
                    "Handlers".into()
                ),
            ]
        );
        assert_eq!(
            handoffs(
                "csharp",
                "class A { void F() { Hub.Register(Handlers.OnTick); } }\n",
                &["F"],
                &[]
            ),
            one("OnTick", "Register", HANDOFF_PATH, "Handlers")
        );
        assert_eq!(
            handoffs(
                "ruby",
                "class A\n  def f\n    Hub.register(Handlers.method(:on_tick))\n  end\nend\n",
                &["f"],
                &[]
            ),
            one("on_tick", "register", HANDOFF_PATH, "Handlers")
        );
        assert_eq!(
            handoffs(
                "php",
                "<?php function f() { Hub::register([Handlers::class, 'onTick']); Hub::register(Handlers::onMsg(...)); }\n",
                &["f"],
                &[]
            ),
            vec![
                (
                    "onTick".into(),
                    "register".into(),
                    HANDOFF_PATH.into(),
                    "Handlers".into()
                ),
                (
                    "onMsg".into(),
                    "register".into(),
                    HANDOFF_PATH.into(),
                    "Handlers".into()
                ),
            ]
        );
        assert_eq!(
            handoffs(
                "swift",
                "class A { func f() { hub.register(Handlers.onMsg) } }\n",
                &["f"],
                &[]
            ),
            one("onMsg", "register", HANDOFF_PATH, "Handlers")
        );
        assert_eq!(
            handoffs(
                "dart",
                "void f() { hub.register(h.onMsg); }\n",
                &["f"],
                &["h"]
            ),
            one("onMsg", "register", HANDOFF_PATH, "h")
        );
        assert_eq!(
            handoffs(
                "scala",
                "class A { def f(): Unit = hub.register(Handlers.onMsg _) }\n",
                &["f"],
                &[]
            ),
            one("onMsg", "register", HANDOFF_PATH, "Handlers")
        );
        // A path through a variable (lowercase, not an import) is not one.
        assert!(
            handoffs("python", "hub.register(obj.on_tick)\n", &["on_tick"], &[])
                .is_empty()
        );
        // `site_byte` is the argument's, so two hand-offs of one call stay
        // apart.
        let src = "hub.register(a, b)\n";
        let reg = crate::PluginRegistry::with_v1_plugins();
        let p = reg.all().iter().find(|p| p.id() == "python").unwrap();
        let mut parser = tree_sitter::Parser::new();
        parser.set_language(&p.ts_language()).unwrap();
        let tree = parser.parse(src, None).unwrap();
        let names = HandoffNames {
            callables: ["a", "b"].into_iter().collect(),
            ..Default::default()
        };
        let bytes: Vec<u32> = extract("python", &tree, src.as_bytes(), &names)
            .into_iter()
            .map(|u| u.site_byte)
            .collect();
        assert_eq!(bytes, vec![13, 16]);
    }

    #[test]
    fn data_named_like_a_function_is_not_handed_over() {
        // A bare name in Java, Kotlin, Groovy, Apex, Ruby, GLSL, Elixir and
        // Erlang is a value, never a function (the parameter `name` of the
        // method `name`).
        for (lang, src) in [
            (
                "java",
                "class Svc { String name(String name) { Assert.hasText(name, \"x\"); return name; } }\n",
            ),
            (
                "kotlin",
                "class K { fun name(name: String) { Hub.check(name) } }\n",
            ),
            ("groovy", "class G { def name(name) { Hub.check(name) } }\n"),
            (
                "ruby",
                "class R\n  def name(name)\n    Hub.check(name)\n  end\nend\n",
            ),
            (
                "glsl",
                "float scale(float x) { return x; }\nfloat f(float scale) { return max(scale, 1.0); }\n",
            ),
        ] {
            assert!(
                handoffs(lang, src, &["name", "scale"], &[]).is_empty(),
                "{lang}"
            );
        }
        // An Objective-C parameter (the plugin records no locals).
        assert!(
            handoffs(
                "objc",
                "void cb(void) {}\nvoid use1(int cb) { NSLog(@\"%d\", cb); }\n@implementation A\n- (void)go:(int)cb { NSLog(@\"%d\", cb); }\n@end\n",
                &["cb"],
                &[]
            )
            .is_empty()
        );
        assert_eq!(
            handoffs(
                "objc",
                "void cb(void) {}\nvoid use2(void) { atexit(cb); }\n",
                &["cb"],
                &[]
            )
            .len(),
            1
        );
        // A field or property of a class enclosing the site.
        for (lang, src) in [
            (
                "csharp",
                "class Svc { int a; public int B { get; set; } event E c; void Run() { Hub.Register(a); Hub.Register(B); Hub.Register(c); } }\nrecord R(int d) { void Run() { Hub.Register(d); } }\n",
            ),
            (
                "swift",
                "class A { var a: Int = 0; let b = 1; func go() { hub.register(a); hub.register(b) } }\n",
            ),
            (
                "dart",
                "class A { int a = 0; final b = 1; int get d => 1; void go() { hub.register(a); hub.register(b); hub.register(d); } }\n",
            ),
            (
                "scala",
                "class A(p: Int, val q: Int) { val a = 0; var b = 1; def go(): Unit = { hub.register(a); hub.register(b); hub.register(p); hub.register(q) } }\n",
            ),
            (
                "cpp",
                "struct A { int a; void (*b)(int); void go() { reg(a); reg(b); } void out(); };\nvoid A::out() { reg(a); }\n",
            ),
        ] {
            assert!(
                handoffs(lang, src, &["a", "b", "c", "d", "p", "q", "B"], &[]).is_empty(),
                "{lang}: {:?}",
                handoffs(lang, src, &["a", "b", "c", "d", "p", "q", "B"], &[])
            );
        }
        // A C++ method declaration is no field: a bare `go` is the method.
        assert_eq!(
            handoffs(
                "cpp",
                "struct A { void go(); void run() { reg(go); } };\n",
                &["go"],
                &[]
            )
            .len(),
            1
        );
        // The same name in another class is no field of this one.
        assert_eq!(
            handoffs(
                "csharp",
                "class O { int H; }\nclass A { void F() { Hub.Register(H); } }\n",
                &["H"],
                &[]
            )
            .len(),
            1
        );
    }

    #[test]
    fn process_literals_are_read_in_every_call_shape() {
        let prog = |lang: &str, src: &str| -> Vec<String> {
            uses(lang, src)
                .into_iter()
                .filter(|u| u.kind == ExternalUseKind::ProcessSpawn)
                .map(|u| u.module)
                .collect()
        };
        assert_eq!(
            prog("erlang", "-module(a).\nrun() -> os:cmd(\"ls -la\").\n"),
            ["ls -la"]
        );
        assert_eq!(
            prog(
                "elixir",
                "defmodule A do\n def r, do: System.cmd(\"git\", [\"s\"])\nend\n"
            ),
            ["git"]
        );
        assert_eq!(
            prog(
                "java",
                "class A { void r() { Runtime.getRuntime().exec(\"git status\"); } }"
            ),
            ["git status"]
        );
        assert_eq!(
            prog("python", "import subprocess\nsubprocess.run([cmd, '-t'])\n"),
            [""]
        );
    }

    #[test]
    fn literals_lose_quotes_and_interpolation() {
        assert_eq!(literal_text("\"git\""), "git");
        assert_eq!(literal_text("r\"libz.so\""), "libz.so");
        assert_eq!(literal_text("`ls ${dir}`"), "ls");
        assert_eq!(literal_text("@\"user32.dll\""), "user32.dll");
        assert_eq!(literal_text("L\"ntdll.dll\""), "ntdll.dll");
        assert_eq!(literal_text("Lua"), "Lua");
    }
}
