//! External call classification.
//!
//! Splits unresolved call sites into three buckets so the headline
//! summary reads truthfully:
//!
//!   * **unresolved** — the project defines a function with this name
//!     somewhere, but cgg couldn't bind this particular call site to
//!     it. A real gap that may indicate a resolver limitation or an
//!     incomplete scan.
//!   * **stdlib** — call site targets the language's standard library
//!     (`Vec::push`, `clone()`, `format!`, etc.). Expected; not a gap.
//!   * **external** — neither in the project nor in stdlib — third-party
//!     crates, framework methods, or anything the scan didn't see.
//!     Useful for spotting dependency surface area.
//!
//! Stdlib detection uses the per-language manifest under `stdlib/*.txt`.
//! Three matching strategies, in order:
//!   1. Exact: receiver hint or bare name equals an entry in the manifest
//!      (`Vec`, `HashMap`, `format`).
//!   2. Dotted-first-segment: for languages that emit module-qualified
//!      receivers like Python `os.path` or Go `fmt.Sprintf`, the first
//!      segment of the receiver (`os`, `fmt`) is tested too.
//!   3. Import-alias resolution: per-file alias maps from `FileFacts.imports`
//!      let `t.TypeVar` (after `import typing as t`) be recognized as a
//!      stdlib call, and bare `TypeVar(...)` (after `from typing import
//!      TypeVar`) likewise.
//!
//! When the project also defines a callable of the same name, the
//! classifier prefers the project reading over a bare-name stdlib match:
//! we'd rather surface a real `Unresolved` resolver gap than silently
//! mask it as stdlib because of a manifest entry. The stdlib bucket
//! still wins when there is positive evidence the receiver is stdlib —
//! a stdlib receiver hint, a stdlib import alias, or a `from <stdlib>
//! import name` binding.

use std::collections::{HashMap, HashSet};

use crate::audit::AuditUnresolvedCall;
use crate::facts::FileFacts;
use crate::ids::FileId;
use crate::stdlib;

/// Result of classifying unresolved calls into three buckets.
#[derive(Debug, Default)]
pub struct ClassifyResult {
    /// Calls whose target name matches a definition in the scanned files
    /// but couldn't be linked. The genuine gaps.
    pub unresolved: Vec<AuditUnresolvedCall>,
    /// Calls that target the language standard library. Expected noise.
    pub stdlib: Vec<AuditUnresolvedCall>,
    /// Calls that target neither the project nor stdlib — third-party
    /// crates, framework methods, etc.
    pub external: Vec<AuditUnresolvedCall>,
}

/// Per-file import-alias tables. Built from `FileFacts.imports`.
///
/// * `import_aliases` — locally-bound receiver name → canonical module
///   path. Populated from `import M` (M→M), `import M as A` (A→M),
///   and `import M.N as A` (A→M.N).
/// * `from_imports` — locally-bound bare name → source module. Populated
///   from `from M import X` (X→M) and `from M import X as Y` (Y→M).
///
/// Empty for languages whose plugin doesn't surface imports this way,
/// in which case classification falls back to exact + dotted-segment
/// matching only.
#[derive(Debug, Default, Clone)]
pub struct FileAliases {
    pub import_aliases: HashMap<String, String>,
    pub from_imports: HashMap<String, String>,
    /// Imports written inside a function or block
    /// ([`crate::ImportRecord::scope`]): each scope's own table, innermost
    /// (shortest span) first. They apply only to a call inside their
    /// span, where they shadow the module-level tables above.
    pub scoped: Vec<((u32, u32), FileAliases)>,
}

impl FileAliases {
    /// Build an alias table from a single file's import records.
    /// The interpretation of `ImportRecord.path` / `.alias` is the same
    /// across the language plugins that surface dotted module access
    /// (Python primarily; other plugins are tolerated — bogus entries
    /// just produce inert map keys).
    pub fn from_facts(facts: &FileFacts) -> Self {
        let mut out = Self::default();
        let mut scoped: HashMap<(u32, u32), FileAliases> = HashMap::new();
        for imp in &facts.imports {
            match imp.scope {
                None => out.add(imp),
                Some(span) => scoped.entry(span).or_default().add(imp),
            }
        }
        out.scoped = scoped.into_iter().collect();
        out.scoped
            .sort_by_key(|((start, end), _)| (end.saturating_sub(*start), *start, *end));
        out
    }

    /// The module a receiver name `rh` is bound to at byte `site`: an
    /// import scoped around the site first (innermost first), then the
    /// module-level ones.
    pub fn import_alias(&self, rh: &str, site: u32) -> Option<&str> {
        self.visible(site)
            .find_map(|t| t.import_aliases.get(rh))
            .map(String::as_str)
    }

    /// The module a bare name is `from`-imported from at byte `site`.
    pub fn from_import(&self, name: &str, site: u32) -> Option<&str> {
        self.visible(site)
            .find_map(|t| t.from_imports.get(name))
            .map(String::as_str)
    }

    /// The tables in force at `site`, innermost first.
    fn visible(&self, site: u32) -> impl Iterator<Item = &FileAliases> {
        self.scoped
            .iter()
            .filter(move |((start, end), _)| *start <= site && site < *end)
            .map(|(_, t)| t)
            .chain(std::iter::once(self))
    }

    fn add(&mut self, imp: &crate::ImportRecord) {
        let import_aliases = &mut self.import_aliases;
        let from_imports = &mut self.from_imports;
        {
            match imp.kind.as_str() {
                "import" => {
                    // `import a.b` → bind "a" (the head receiver) to "a.b".
                    // `import a.b as c` → bind "c" to "a.b".
                    let path = imp.path.trim();
                    if path.is_empty() {
                        return;
                    }
                    if !imp.alias.is_empty() {
                        import_aliases
                            .insert(imp.alias.trim().to_string(), path.to_string());
                    } else {
                        let head = path.split('.').next().unwrap_or(path);
                        import_aliases.insert(head.to_string(), path.to_string());
                    }
                }
                "from-import" => {
                    // `from m import X, Y as Z` → X→m, Z→m.
                    let module = imp.path.trim();
                    if module.is_empty() {
                        return;
                    }
                    for item in imp.alias.split(',') {
                        let item = item.trim();
                        if item.is_empty() {
                            continue;
                        }
                        let bound = if let Some((_orig, alias)) = item.split_once(" as ")
                        {
                            alias.trim()
                        } else {
                            item
                        };
                        if !bound.is_empty() && bound != "*" {
                            from_imports.insert(bound.to_string(), module.to_string());
                        }
                    }
                }
                _ => {}
            }
        }
    }
}

/// A file's alias tables as seen from one call site.
#[derive(Clone, Copy)]
struct AliasView<'a> {
    file: &'a FileAliases,
    site: u32,
}

/// Verdict for a single call.
#[derive(Debug, Eq, PartialEq, Copy, Clone)]
enum Verdict {
    Unresolved,
    Stdlib,
    External,
}

/// Classify unresolved calls into unresolved / stdlib / external buckets.
///
/// `aliases` is a per-file table of import aliases used to recognize
/// stdlib calls written through `import x as y` or `from x import y`.
/// Pass `None` when alias resolution is not available (e.g. multi-file
/// batches with no language-specific stdlib).
pub fn classify_external(
    unresolved: Vec<AuditUnresolvedCall>,
    known_names: &HashSet<&str>,
    language: &str,
    aliases: Option<&HashMap<FileId, FileAliases>>,
) -> ClassifyResult {
    classify_external_with_locals(unresolved, known_names, language, aliases, &[])
}

/// [`classify_external`] knowing which calls go through a receiver
/// headed by a parameter or local in scope at the site
/// (`local_head[i]` for `unresolved[i]`; missing entries are false). Such
/// a receiver is a value, never the module or import it is named like
/// (`func g(url *Q) { url.Parse() }`, `def f(json): json.dumps()`): the
/// module-name screens (the receiver is a stdlib module, or an import
/// alias of one) do not apply to it.
pub fn classify_external_with_locals(
    unresolved: Vec<AuditUnresolvedCall>,
    known_names: &HashSet<&str>,
    language: &str,
    aliases: Option<&HashMap<FileId, FileAliases>>,
    local_head: &[bool],
) -> ClassifyResult {
    let stdlib = stdlib::stdlib_names(language);
    let modules = stdlib::stdlib_modules(language);
    let mut result = ClassifyResult::default();
    for (i, mut call) in unresolved.into_iter().enumerate() {
        let local = local_head.get(i).copied().unwrap_or(false);
        let file_aliases =
            aliases
                .and_then(|m| m.get(&call.file))
                .map(|file| AliasView {
                    file,
                    site: call.site_byte,
                });
        let mut verdict =
            classify_one_with(&call, known_names, stdlib, modules, file_aliases, local);
        // PHP function names ignore case: `STRLEN($s)` is `strlen`.
        if verdict == Verdict::External
            && language == "php"
            && call.receiver_hint.is_empty()
            && call.name.contains(|c: char| c.is_ascii_uppercase())
        {
            let lower = AuditUnresolvedCall {
                name: call.name.to_ascii_lowercase(),
                ..call.clone()
            };
            if classify_one_with(&lower, known_names, stdlib, modules, None, local)
                == Verdict::Stdlib
            {
                verdict = Verdict::Stdlib;
            }
        }
        if language == "cmake"
            && verdict != Verdict::Stdlib
            && stdlib.is_some_and(|std| cmake_builtin(&call, known_names, std))
        {
            verdict = Verdict::Stdlib;
        }
        match verdict {
            Verdict::Unresolved => result.unresolved.push(call),
            Verdict::Stdlib => {
                // Record which name-screen fired (Issue 9 evidence).
                call.name_screen_applied = Some("stdlib".to_string());
                result.stdlib.push(call);
            }
            Verdict::External => {
                call.name_screen_applied = Some("external".to_string());
                result.external.push(call);
            }
        }
    }
    result
}

/// Whether a CMake call that no command of its file or of those it loads
/// answers runs a built-in: one replaced in some other project of the tree
/// is still the built-in here. Names ignore case, and `_message` is the
/// built-in a command `message` of the tree replaces.
fn cmake_builtin(
    call: &AuditUnresolvedCall,
    known_names: &HashSet<&str>,
    std: &HashSet<&str>,
) -> bool {
    use crate::audit::UnresolvedReason;
    if matches!(call.reason, UnresolvedReason::AmbiguousInFile { .. }) {
        return false;
    }
    let lower = call.name.to_ascii_lowercase();
    std.contains(lower.as_str())
        || !known_names.contains(call.name.as_str())
            && lower.strip_prefix('_').is_some_and(|n| std.contains(n))
}

/// Separators between a qualifier's segments: `std::fs`, `os.path`,
/// `clojure.string/join`, PHP `App\Models`.
const QUALIFIER_SEPARATORS: [&str; 4] = ["::", ".", "/", "\\"];

/// Test whether a module path (possibly qualified) belongs to stdlib.
///
/// Checks the full path against the manifest and against the language's
/// [`stdlib::stdlib_modules`] (`POSIX`, `File::Spec`, `clojure.string`;
/// exact names only, since `IO::Socket` being core says nothing of
/// `IO::Socket::SSL`), then its head segment — split on `::`, `.`, `/`
/// or `\` — against the manifest (`std::fs` → `std`, `os.path` → `os`).
/// A `::`, `/` or `\` head is only read off a plain path: a receiver
/// that is a value expression (`std::forward<T>(j)`,
/// `Command::new("git")`) names whatever that expression returns, not a
/// module. (The first `.` segment is read off any receiver, as before.)
/// A leading `\` or `::` (the global namespace) and a trailing `:` (left
/// by a split at `::`) are not part of the name.
///
/// `qualifier` is true for a call's own receiver or qualifier (rule (a)).
/// For an import's resolved module path it is false: only the exact path
/// and its first `.` segment count, never a `::`/`/`/`\` head.
pub fn module_is_stdlib(
    path: &str,
    std: &HashSet<&str>,
    modules: &[&str],
    qualifier: bool,
) -> bool {
    let path = path.trim_start_matches('\\');
    let path = path.strip_prefix("::").unwrap_or(path);
    let path = path.trim_end_matches(':');
    if path.is_empty() {
        return false;
    }
    if std.contains(path) || modules.contains(&path) {
        return true;
    }
    // The first dotted segment, read off any receiver (`os.path`), as
    // it always was.
    let dotted_head = path.split('.').next().unwrap_or(path);
    if dotted_head != path && std.contains(dotted_head) {
        return true;
    }
    // An import's module path (`test/utils/x`, `testing/fixtures.zig`)
    // names a file, whose first directory says nothing about stdlib; and a
    // class literal (`String::class`) is a value, not a module path.
    if !qualifier
        || path.ends_with("::class")
        || !path
            .chars()
            .all(|c| c.is_alphanumeric() || matches!(c, '_' | ':' | '.' | '/' | '\\'))
    {
        return false;
    }
    let head_end = QUALIFIER_SEPARATORS
        .iter()
        .filter_map(|sep| path.find(sep))
        .min();
    head_end.is_some_and(|i| i > 0 && std.contains(&path[..i]))
}

/// Split a receiver-less qualified name into (qualifier, name) at its
/// last separator: Lua `table.insert`, Perl `POSIX::floor` (qualifier
/// `POSIX:`, as it always was), Clojure `clojure.string/join`, PHP
/// `App\helper`. A `/` or `\` splits only between identifier
/// characters, so an operator such as Haskell's `</>` stays whole. A
/// leading `\` (PHP's global namespace) is dropped first. The third
/// value is the separator split at; a `.` in R and Julia is part of an
/// ordinary name (`grid.draw`) rather than a module qualifier.
pub fn split_qualified_name(name: &str) -> (&str, &str, Option<char>) {
    let n = name.trim_start_matches('\\');
    let ident = |c: char| c.is_alphanumeric() || c == '_';
    let slash = n.rfind(['/', '\\']).filter(|&i| {
        i > 0
            && i < n.len() - 1
            && n[..i].chars().next_back().is_some_and(ident)
            && n[i + 1..].chars().next().is_some_and(ident)
    });
    let dot = n.rfind(['.', ':']).filter(|&i| i > 0 && i < n.len() - 1);
    match slash.max(dot) {
        Some(i) => (&n[..i], &n[i + 1..], n[i..].chars().next()),
        None => ("", n, None),
    }
}

/// A receiver hint as an exit leaf names it: the path the call goes
/// through, never the expression a call site wrote. Argument lists,
/// indexes and blocks are elided (`File::open(path)` is `File::open(…)`,
/// `xs.map { it.id }` is `xs.map{…}`), string and character literals are
/// `"…"`, comments and layout are dropped, and a receiver that is no one
/// path at all (an operator expression, a conditional, a lambda, a regular
/// expression) is `(…)`.
pub fn leaf_receiver(hint: &str) -> String {
    if is_plain_path(hint) {
        return hint.to_string();
    }
    let s = elide(hint, true);
    let path = s.strip_prefix("new ").unwrap_or(&s);
    if is_leaf_path(path) {
        s
    } else {
        "(…)".to_string()
    }
}

/// A callee name as an exit leaf names it: like [`leaf_receiver`], but a
/// name is a name (`->>`, `operator+`, `` `[<-` ``, `$cargo`): only the
/// bracketed groups of a callee that is an expression are elided
/// (`handlers[key]`, `target.call{value: v}`, `(fun () -> … end)`).
pub fn leaf_name(name: &str) -> String {
    let expression = !name.starts_with(['"', '\'', '`'])
        && !name.starts_with("${")
        && !name.starts_with("$(")
        && !name.starts_with("operator")
        && name.contains(['(', '[', '{']);
    if !expression {
        return name.to_string();
    }
    let s = elide(name, false);
    // Erlang's `(fun(X) -> … end)(Y)`, its parentheses gone.
    if s.ends_with(" end") {
        "(…)".to_string()
    } else {
        s
    }
}

fn is_plain_path(s: &str) -> bool {
    s.chars()
        .all(|c| c.is_alphanumeric() || matches!(c, '_' | '.' | ':' | '$' | '@' | '\\'))
}

/// Whether an elided receiver is one path: no operator, separator or
/// second word outside its groups.
fn is_leaf_path(s: &str) -> bool {
    let chars: Vec<char> = s.chars().collect();
    let mut angle = 0i32;
    for (i, &c) in chars.iter().enumerate() {
        let prev = i.checked_sub(1).map(|j| chars[j]);
        let next = chars.get(i + 1).copied();
        let ok = match c {
            // Type arguments, never a comparison.
            '<' => {
                angle += 1;
                prev.is_some_and(|p| p.is_alphanumeric() || matches!(p, '_' | ':' | '.'))
            }
            // `->` is a member operator; `=>` opens a lambda's body.
            '>' if prev == Some('-') => true,
            '>' => {
                angle -= 1;
                angle >= 0
            }
            '-' => next == Some('>') || angle > 0,
            ',' | '&' | ' ' | '|' | '=' => angle > 0,
            // A pointer, an optional chain, a forced or spread one.
            '*' => angle > 0 || i == 0 || next == Some('.'),
            '?' | '!' => {
                angle > 0 || next.is_none_or(|n| matches!(n, '.' | '?' | '!' | ':' | '('))
            }
            '+' | '/' | '%' | '^' | ';' => false,
            _ => true,
        };
        if !ok {
            return false;
        }
    }
    angle == 0
}

/// `s` with each bracketed group written `(…)`, `[…]` or `{…}`, comments
/// dropped, whitespace dropped or, between two words, kept as one space,
/// and each literal written `"…"` when `literals`.
fn elide(s: &str, literals: bool) -> String {
    let word = |c: char| c.is_alphanumeric() || matches!(c, '_' | '$' | '@');
    let mut out = String::with_capacity(s.len());
    let mut chars = s.chars().peekable();
    let mut gap = false;
    while let Some(c) = chars.next() {
        let last = out.chars().last();
        if c.is_whitespace() {
            gap = true;
            continue;
        }
        if c == '/' && chars.peek() == Some(&'/') && (gap || last.is_none()) {
            chars.by_ref().find(|&d| d == '\n');
            gap = true;
            continue;
        }
        if c == '/' && chars.peek() == Some(&'*') {
            let mut star = false;
            for d in chars.by_ref().skip(1) {
                if star && d == '/' {
                    break;
                }
                star = d == '*';
            }
            gap = true;
            continue;
        }
        if gap && word(c) && last.is_some_and(|l| word(l) || matches!(l, ')' | ']' | '}'))
        {
            out.push(' ');
        }
        gap = false;
        // `foldl'` and a lifetime are no character literal.
        let opens = c == '"'
            // A template string, not a quoted identifier (`` `when` ``,
            // F#'s ``` ``a.b`` ```, Lean's ``` ``Name ```).
            || c == '`'
                && last != Some('`')
                && chars.clone().take_while(|&d| d != '`').any(|d| !word(d) && d != '.')
                && chars.clone().any(|d| d == '`')
            || c == '\''
                && !last.is_some_and(word)
                && chars.clone().take(80).any(|d| d == '\'');
        match c {
            '(' | '[' | '{' => {
                let close = match c {
                    '(' => ')',
                    '[' => ']',
                    _ => '}',
                };
                let content = skip_group(&mut chars);
                // An array type (`[]const T`) and an operator's name
                // (`O.( >>= )`) are no argument list.
                let content = content.trim();
                out.push(c);
                if !literals && !content.chars().any(|d| d.is_alphanumeric() || d == '"')
                {
                    out.push_str(content);
                } else {
                    out.push('…');
                }
                out.push(close);
            }
            _ if literals && opens => {
                let mut escaped = false;
                for d in chars.by_ref() {
                    if !escaped && d == c {
                        break;
                    }
                    escaped = !escaped && d == '\\';
                }
                out.push_str("\"…\"");
            }
            _ => out.push(c),
        }
    }
    out
}

/// Consume a bracketed group after its opening bracket, quoted text in it
/// skipped, and return what it held.
fn skip_group(chars: &mut std::iter::Peekable<std::str::Chars>) -> String {
    let mut content = String::new();
    let mut depth = 1usize;
    let mut quote: Option<char> = None;
    while let Some(d) = chars.next() {
        if let Some(q) = quote {
            if d == '\\' {
                chars.next();
            } else if d == q {
                quote = None;
            }
            continue;
        }
        match d {
            '"' | '`' => {
                quote = Some(d);
                content.push('"');
            }
            // Not a lifetime or a primed name.
            '\'' if chars.clone().take(80).any(|e| e == '\'') => {
                quote = Some(d);
                content.push('"');
            }
            '(' | '[' | '{' => depth += 1,
            ')' | ']' | '}' => {
                depth -= 1;
                if depth == 0 {
                    break;
                }
            }
            _ => {}
        }
        content.push(d);
    }
    content
}

#[cfg(test)]
fn classify_one(
    call: &AuditUnresolvedCall,
    known_names: &HashSet<&str>,
    stdlib: Option<&HashSet<&str>>,
    modules: &[&str],
    aliases: Option<AliasView<'_>>,
) -> Verdict {
    classify_one_with(call, known_names, stdlib, modules, aliases, false)
}

/// `local_head`: the receiver's head is a parameter or local in scope at
/// the site, so it names no module: neither the standard-library module
/// screen nor the file's import aliases apply to it.
fn classify_one_with(
    call: &AuditUnresolvedCall,
    known_names: &HashSet<&str>,
    stdlib: Option<&HashSet<&str>>,
    modules: &[&str],
    aliases: Option<AliasView<'_>>,
    local_head: bool,
) -> Verdict {
    if !call.receiver_hint.is_empty() {
        return classify_parts(
            &call.receiver_hint,
            &call.name,
            false,
            known_names,
            stdlib,
            modules,
            aliases,
            local_head,
        );
    }
    // Some language plugins emit qualified callable names like Lua
    // `table.insert`, Perl `POSIX::floor` or Clojure `clojure.string/join`
    // as the bare `name` field with an empty receiver. Split on the last
    // separator so the rules below apply to (qualifier, name) uniformly.
    //
    // The split at `.`/`:` is the one this function always made. The
    // split at `/` or `\` (and the PHP global-namespace `\strlen`) is
    // read only as stdlib evidence: when it does not show a stdlib call,
    // the call is classified exactly as before, so the new separators
    // move sites from `external` to `stdlib` and nowhere else.
    let n = call.name.as_str();
    let (qual, name, sep) = split_qualified_name(n);
    let whole = n.trim_start_matches('\\');
    let slash = matches!(sep, Some('/' | '\\'));
    // A manifest entry written qualified (Clojure `io/copy`, `str/join`)
    // is read whole, as it always was.
    let manifest_entry = slash && stdlib.is_some_and(|s| s.contains(whole));
    if (slash || n.starts_with('\\')) && !manifest_entry {
        let global_function = n.starts_with('\\') && qual.is_empty();
        let v = classify_parts(
            qual,
            name,
            global_function,
            known_names,
            stdlib,
            modules,
            aliases,
            false,
        );
        if v == Verdict::Stdlib {
            return v;
        }
    }
    let (rh, name) = match n.rfind(['.', ':']).filter(|&i| i > 0 && i < n.len() - 1) {
        Some(i) => (&n[..i], &n[i + 1..]),
        None => ("", n),
    };
    // In R and Julia a `.` is part of an ordinary name (`grid.draw`), so
    // a dotted qualifier is never looked up as a module.
    let modules = if n[rh.len()..].starts_with('.') {
        &[][..]
    } else {
        modules
    };
    classify_parts(
        rh,
        name,
        false,
        known_names,
        stdlib,
        modules,
        aliases,
        false,
    )
}

/// [`classify_one`] for a call already split into receiver `rh` and
/// `name`. `global_function`: the name was written qualified with the
/// global namespace alone (PHP `\strlen()`), which only a global function
/// can be — so a workspace method of the same name is no reason to doubt
/// a stdlib reading. `local_head`: `rh` is headed by a parameter or local
/// in scope, so it names no module.
#[allow(clippy::too_many_arguments)]
fn classify_parts(
    rh: &str,
    name: &str,
    global_function: bool,
    known_names: &HashSet<&str>,
    stdlib: Option<&HashSet<&str>>,
    modules: &[&str],
    aliases: Option<AliasView<'_>>,
    local_head: bool,
) -> Verdict {
    // A local's name says nothing of a module or an import alias.
    let aliases = if local_head { None } else { aliases };
    let is_self_receiver = rh == "self" || rh == "Self" || rh == "cls" || rh == "this";

    // Owner-aware screen (Issue 6): when the project defines BOTH a
    // method of this name AND a type matching the receiver, prefer the
    // project reading over any name-based stdlib screen. A project
    // `EntityId::len` must not be siphoned into the stdlib bucket just
    // because `len` is stdlib vocabulary — and a project type that
    // happens to share a stdlib module's name (`io`, `os`) must not be
    // masked by rule (a) below either. The owner-based question is asked
    // *before* the name-based one, which is the whole point of Issue 6.
    let project_owns_pair = !is_self_receiver
        && !rh.is_empty()
        && known_names.contains(name)
        && known_names.contains(rh);

    // Stdlib detection runs first so a Vec::push or .clone() lands in
    // the stdlib bucket even when the project also defines a `push`
    // or `clone` method of its own.
    if let Some(std) = stdlib {
        if !rh.is_empty() && !is_self_receiver {
            // (a) Receiver hint matches stdlib directly, or its first
            //     dotted segment does (`os.path` → check `os`). Skipped
            //     when the project owns the (receiver type, method) pair.
            if !project_owns_pair
                && !local_head
                && module_is_stdlib(rh, std, modules, true)
            {
                return Verdict::Stdlib;
            }
            // (b) Receiver hint is a local alias for a stdlib module
            //     (`import typing as t` → check `typing`).
            if let Some(a) = aliases
                && let Some(resolved) = a.file.import_alias(rh, a.site)
                && module_is_stdlib(resolved, std, modules, false)
            {
                return Verdict::Stdlib;
            }
        }
        if rh.is_empty() {
            // (c) Bare call whose name is in stdlib AND the project does
            //     NOT define a function of that name → Stdlib. When the
            //     project also defines the name we deliberately fall
            //     through to the project rules below: the call is a real
            //     resolver gap (`Unresolved`) and we'd rather surface it
            //     than silently mask it with a stdlib reading. This is
            //     the safety net for bad manifest entries — a stray
            //     keyword like `break` in the manifest can no longer
            //     swallow every project method of the same name.
            if std.contains(name) && (!known_names.contains(name) || global_function) {
                return Verdict::Stdlib;
            }
            // (d) Bare call to a name brought in by `from <module> import
            //     name` where <module> is stdlib. Import alias is strong
            //     positive evidence the call really is stdlib, so this
            //     rule applies even when the project also defines `name`.
            if let Some(a) = aliases
                && let Some(source) = a.file.from_import(name, a.site)
                && module_is_stdlib(source, std, modules, false)
            {
                return Verdict::Stdlib;
            }
        } else if !is_self_receiver && std.contains(name) {
            // (e) Method whose name is in the stdlib manifest, called on
            //     some receiver `rh`. We classify as stdlib only when
            //     there is positive evidence `rh` is a stdlib module or
            //     a known stdlib type — receiver matches stdlib directly
            //     (already handled by rule (a) above), or `rh` is an
            //     import alias for a stdlib module. If we have no project
            //     corpus to compare against (`known_names` empty — e.g.
            //     stack-graphs reclassification path) we keep the old
            //     permissive behaviour. Otherwise we fall through so the
            //     project / external rules below decide. The previous
            //     "unknown receiver → stdlib" trade-off was too eager:
            //     it let one bad manifest entry mask hundreds of project
            //     edges through receivers whose type we simply couldn't
            //     infer.
            let receiver_aliases_stdlib = aliases
                .and_then(|a| a.file.import_alias(rh, a.site))
                .map(|resolved| module_is_stdlib(resolved, std, modules, false))
                .unwrap_or(false);
            if receiver_aliases_stdlib || known_names.is_empty() {
                return Verdict::Stdlib;
            }
        }
    }

    // Rule 1 (was external rule 1): name not defined anywhere in the
    // project AND not in stdlib → third-party / unknown.
    if !known_names.contains(name) {
        return Verdict::External;
    }

    // Rule 2: receiver is a type not defined in the project (and not
    // stdlib — that was caught above) → third-party.
    if !rh.is_empty() && !is_self_receiver && !known_names.contains(rh) {
        return Verdict::External;
    }

    // Project defines this name and either we have a project receiver
    // or no receiver at all → a real gap that cgg couldn't bind.
    Verdict::Unresolved
}

/// Build the set of known simple names from all definitions.
/// This includes function names, method names, struct/class names,
/// trait names — anything that could be a call target or receiver type.
pub fn build_known_names(facts: &[crate::FileFacts]) -> HashSet<String> {
    let mut names = HashSet::new();
    for f in facts {
        for d in &f.definitions {
            // A Clojure `letfn` function is local to its form (WS37): its
            // name makes no other site's call known.
            if d.attributes.iter().any(|a| a == crate::CLOJURE_LETFN_ATTR) {
                continue;
            }
            names.insert(d.simple_name.clone());
            if f.language == "clojure" && d.is_clojure_type() {
                names.insert(format!("->{}", d.simple_name));
                names.insert(format!("map->{}", d.simple_name));
            }
            // Also extract the type/struct name from qualified names
            // so receiver_hint matching works.
            for seg in d.qualified_name.split("::") {
                if seg.starts_with(char::is_uppercase) {
                    names.insert(seg.to_string());
                }
            }
            for seg in d.qualified_name.split('.') {
                if seg.starts_with(char::is_uppercase) {
                    names.insert(seg.to_string());
                }
            }
        }
    }
    names
}

/// Build per-file alias tables for an entire fact set. Convenience for
/// the multi-file classification path; per-file callers can use
/// `FileAliases::from_facts` directly.
pub fn build_alias_map(facts: &[FileFacts]) -> HashMap<FileId, FileAliases> {
    facts
        .iter()
        .map(|f| (f.file, FileAliases::from_facts(f)))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::{leaf_name, leaf_receiver};

    #[test]
    fn exit_leaves_name_no_receiver_expression() {
        for (written, leaf) in [
            ("std.debug", "std.debug"),
            ("File::open(path)", "File::open(…)"),
            ("xs.map { it.id }.first", "xs.map{…}.first"),
            (
                "request(app)\n  // it's a note\n  .get(u)",
                "request(…).get(…)",
            ),
            ("a /* b */ .c()", "a.c(…)"),
            ("\"a b\"", "\"…\""),
            ("'='.code", "\"…\".code"),
            ("foldl'", "foldl'"),
            ("`when`", "`when`"),
            ("`${a}-b`", "\"…\""),
            ("``netcoreapp2.1``", "``netcoreapp2.1``"),
            (
                "new StringBuilder(x).append(y)",
                "new StringBuilder(…).append(…)",
            ),
            ("Dictionary<string, IProxy>", "Dictionary<string,IProxy>"),
            ("$self->{handle}", "$self->{…}"),
            ("a?.b!.c", "a?.b!.c"),
            ("a + b.c", "(…)"),
            ("i < n && s", "(…)"),
            ("/^[a-z]$/i", "(…)"),
            ("(e) => e.target", "(…)"),
            ("if (a) { b } else { c }", "(…)"),
        ] {
            assert_eq!(leaf_receiver(written), leaf, "{written}");
        }
        for (written, leaf) in [
            ("->>", "->>"),
            ("operator()", "operator()"),
            ("`[<-`", "`[<-`"),
            ("O.( >>= )", "O.(>>=)"),
            ("[]const T", "[]const T"),
            ("handlers[key or \"x\"]", "handlers[…]"),
            ("target.call{value: v}", "target.call{…}"),
            ("(fun () -> 1 end)", "(…)"),
            ("fun(X) -> X end", "(…)"),
            ("new Cached(a, b)", "new Cached(…)"),
        ] {
            assert_eq!(leaf_name(written), leaf, "{written}");
        }
    }

    use super::*;
    use crate::ids::FileId;

    fn mk_call(name: &str, rh: &str) -> AuditUnresolvedCall {
        AuditUnresolvedCall::new(
            None,
            FileId::new(0),
            1,
            0,
            name.to_string(),
            rh.to_string(),
            crate::audit::UnresolvedReason::NoCandidateInFile,
        )
    }

    fn names<'a>(items: &'a [&'a str]) -> HashSet<&'a str> {
        items.iter().copied().collect()
    }

    #[test]
    fn bare_stdlib_name_no_project_collision_is_stdlib() {
        let std = names(&["len"]);
        let known: HashSet<&str> = HashSet::new();
        assert_eq!(
            classify_one(&mk_call("len", ""), &known, Some(&std), &[], None),
            Verdict::Stdlib
        );
    }

    #[test]
    fn bare_stdlib_name_with_project_collision_falls_through() {
        let std = names(&["clone"]);
        let known = names(&["clone"]);
        assert_eq!(
            classify_one(&mk_call("clone", ""), &known, Some(&std), &[], None),
            Verdict::Unresolved
        );
    }

    #[test]
    fn dotted_receiver_stdlib_module_is_stdlib() {
        let std = names(&["os"]);
        let known: HashSet<&str> = HashSet::new();
        assert_eq!(
            classify_one(&mk_call("getcwd", "os.path"), &known, Some(&std), &[], None),
            Verdict::Stdlib
        );
    }

    #[test]
    fn project_owned_pair_beats_stdlib_module_name() {
        // Issue 6: a project type named like a stdlib module (`io`) with
        // its own method (`read`) must be asked about by owner *before*
        // the name-based stdlib screen — owner lookup wins.
        let std = names(&["io", "os", "read"]);
        let known = names(&["io", "read"]);
        assert_eq!(
            classify_one(&mk_call("read", "io"), &known, Some(&std), &[], None),
            Verdict::Unresolved
        );
        // But when the project does NOT own the type, the stdlib module
        // reading still applies.
        let known_empty: HashSet<&str> = HashSet::new();
        assert_eq!(
            classify_one(&mk_call("read", "io"), &known_empty, Some(&std), &[], None),
            Verdict::Stdlib
        );
    }

    #[test]
    fn import_alias_receiver_resolves_to_stdlib() {
        let std = names(&["typing"]);
        let known: HashSet<&str> = HashSet::new();
        let aliases = FileAliases {
            import_aliases: [("t".to_string(), "typing".to_string())]
                .into_iter()
                .collect(),
            from_imports: Default::default(),
            scoped: Vec::new(),
        };
        assert_eq!(
            classify_one(
                &mk_call("TypeVar", "t"),
                &known,
                Some(&std),
                &[],
                Some(AliasView {
                    file: &aliases,
                    site: 0
                })
            ),
            Verdict::Stdlib
        );
    }

    #[test]
    fn from_import_brings_name_into_stdlib_even_with_collision() {
        let std = names(&["typing"]);
        let known = names(&["TypeVar"]);
        let aliases = FileAliases {
            scoped: Vec::new(),
            import_aliases: Default::default(),
            from_imports: [("TypeVar".to_string(), "typing".to_string())]
                .into_iter()
                .collect(),
        };
        assert_eq!(
            classify_one(
                &mk_call("TypeVar", ""),
                &known,
                Some(&std),
                &[],
                Some(AliasView {
                    file: &aliases,
                    site: 0
                })
            ),
            Verdict::Stdlib
        );
    }

    #[test]
    fn unknown_receiver_no_stdlib_evidence_is_external() {
        // The tightened rule (e): name `push` is in stdlib, receiver
        // `myvec` is not a known project type AND not stdlib-shaped, so
        // we no longer eagerly call it stdlib. The project does not
        // define `push` either, so it falls through to External.
        let std = names(&["push"]);
        let known: HashSet<&str> = HashSet::new();
        let known_with_project = names(&["MyType"]);
        assert_eq!(
            classify_one(
                &mk_call("push", "myvec"),
                &known_with_project,
                Some(&std),
                &[],
                None
            ),
            Verdict::External
        );
        // But when there's no project corpus at all, we keep the
        // permissive fallback so single-file / stack-graph paths still
        // attribute reasonably.
        assert_eq!(
            classify_one(&mk_call("push", "myvec"), &known, Some(&std), &[], None),
            Verdict::Stdlib
        );
    }

    #[test]
    fn method_on_known_stdlib_receiver_is_stdlib() {
        // Rule (a): receiver itself matches stdlib directly.
        let std = names(&["Vec", "push"]);
        let known = names(&["push"]);
        assert_eq!(
            classify_one(&mk_call("push", "Vec"), &known, Some(&std), &[], None),
            Verdict::Stdlib
        );
    }

    #[test]
    fn self_receiver_skips_stdlib_match() {
        // self/Self/this/cls receivers should not be classified as
        // stdlib even when the name appears in the manifest — they're
        // calls into the enclosing project type.
        let std = names(&["clone"]);
        let known = names(&["clone", "MyType"]);
        for rh in ["self", "Self", "this", "cls"] {
            assert_eq!(
                classify_one(&mk_call("clone", rh), &known, Some(&std), &[], None),
                Verdict::Unresolved,
                "receiver={rh}"
            );
        }
    }

    #[test]
    fn dotted_first_segment_match_in_stdlib() {
        // `module_is_stdlib` should match the head segment when the
        // full dotted path isn't in the manifest.
        let std = names(&["os"]);
        assert!(module_is_stdlib("os.path", &std, &[], true));
        assert!(module_is_stdlib("os", &std, &[], true));
        assert!(!module_is_stdlib("requests.get", &std, &[], true));
    }

    #[test]
    fn qualified_heads_split_on_every_separator() {
        // Rust/C++ `std::fs`, Perl `File::Spec`, R `stats`, Clojure
        // `clojure.string`: the head (or a prefix the module table names)
        // decides.
        let rust = names(&["std"]);
        assert!(module_is_stdlib("std::fs", &rust, &[], true));
        assert!(module_is_stdlib("std::this_thread", &rust, &[], true));
        assert!(module_is_stdlib("::std::chrono", &rust, &[], true));
        assert!(!module_is_stdlib("tokio::fs", &rust, &[], true));
        assert!(!module_is_stdlib("stdx::fs", &rust, &[], true));
        // A value expression is not a module path.
        assert!(!module_is_stdlib("std::forward<T>(j)", &rust, &[], true));
        assert!(module_is_stdlib(
            "POSIX:",
            &names(&[]),
            stdlib::stdlib_modules("perl"),
            true
        ));
        let none = names(&[]);
        let perl = stdlib::stdlib_modules("perl");
        assert!(module_is_stdlib("POSIX", &none, perl, true));
        assert!(module_is_stdlib("File::Spec", &none, perl, true));
        assert!(!module_is_stdlib("IO::Socket::SSL", &none, perl, true));
        assert!(!module_is_stdlib("File", &none, perl, true));
        assert!(!module_is_stdlib("Mojo::File", &none, perl, true));
        let clj = stdlib::stdlib_modules("clojure");
        assert!(module_is_stdlib("clojure.string", &none, clj, true));
        assert!(!module_is_stdlib("clojure.tools.logging", &none, clj, true));
    }

    #[test]
    fn receiverless_qualified_names_split_for_classification() {
        let known: HashSet<&str> = HashSet::new();
        let none = names(&[]);
        let perl = stdlib::stdlib_modules("perl");
        assert_eq!(
            classify_one(
                &mk_call("POSIX::floor", ""),
                &known,
                Some(&none),
                perl,
                None
            ),
            Verdict::Stdlib
        );
        let clj = stdlib::stdlib_modules("clojure");
        assert_eq!(
            classify_one(
                &mk_call("clojure.string/join", ""),
                &known,
                Some(&none),
                clj,
                None
            ),
            Verdict::Stdlib
        );
        assert_eq!(
            classify_one(
                &mk_call("acme.util/join", ""),
                &known,
                Some(&none),
                clj,
                None
            ),
            Verdict::External
        );
        // An operator containing `/` is not a qualified name.
        assert_eq!(split_qualified_name("</>"), ("", "</>", None));
        assert_eq!(split_qualified_name("a.b/c"), ("a.b", "c", Some('/')));
        assert_eq!(split_qualified_name("A::B::c"), ("A::B:", "c", Some(':')));
        assert_eq!(
            split_qualified_name("grid.draw"),
            ("grid", "draw", Some('.'))
        );
        assert_eq!(
            split_qualified_name("\\App\\helper"),
            ("App", "helper", Some('\\'))
        );
        assert_eq!(split_qualified_name("\\strlen"), ("", "strlen", None));
        // R: a dotted name is a name, never a module qualifier.
        let r = stdlib::stdlib_modules("r");
        assert_eq!(
            classify_one(&mk_call("stats.helper", ""), &known, Some(&none), r, None),
            Verdict::External
        );
        assert_eq!(
            classify_one(&mk_call("median", "stats"), &known, Some(&none), r, None),
            Verdict::Stdlib
        );
        // A manifest entry written qualified is read whole.
        let clj_std = names(&["io/copy"]);
        assert_eq!(
            classify_one(&mk_call("io/copy", ""), &known, Some(&clj_std), clj, None),
            Verdict::Stdlib
        );
    }

    #[test]
    fn php_global_function_is_stdlib_even_with_a_workspace_method() {
        // `\strlen($s)` names the global function; a workspace class's
        // `strlen` method cannot be called that way.
        let std = names(&["strlen"]);
        let known = names(&["strlen", "Text"]);
        assert_eq!(
            classify_one(&mk_call("\\strlen", ""), &known, Some(&std), &[], None),
            Verdict::Stdlib
        );
        // Near miss: the unqualified call and the method call keep the
        // project reading.
        assert_eq!(
            classify_one(&mk_call("strlen", ""), &known, Some(&std), &[], None),
            Verdict::Unresolved
        );
        assert_eq!(
            classify_one(&mk_call("strlen", "$t"), &known, Some(&std), &[], None),
            Verdict::External
        );
        assert_eq!(
            classify_one(&mk_call("strlen", "Text"), &known, Some(&std), &[], None),
            Verdict::Unresolved
        );
    }

    #[test]
    fn import_paths_and_class_literals_are_not_split() {
        // `import { f } from "test/utils/f"` / `@import("testing/x.zig")`:
        // a module path's first directory is not a stdlib module.
        let std = names(&["test", "testing", "String", "os"]);
        assert!(!module_is_stdlib(
            "test/utils/randomString",
            &std,
            &[],
            false
        ));
        assert!(!module_is_stdlib("testing/fixtures.zig", &std, &[], false));
        assert!(module_is_stdlib("os.path", &std, &[], false));
        let known = names(&["randomString"]);
        let aliases = FileAliases {
            from_imports: [(
                "randomString".to_string(),
                "test/utils/randomString".to_string(),
            )]
            .into_iter()
            .collect(),
            ..Default::default()
        };
        assert_eq!(
            classify_one(
                &mk_call("randomString", ""),
                &known,
                Some(&std),
                &[],
                Some(AliasView {
                    file: &aliases,
                    site: 0
                })
            ),
            Verdict::Unresolved
        );
        // Kotlin `String::class.asClassName()`: a class literal is a value.
        assert!(!module_is_stdlib("String::class", &std, &[], true));
        assert!(module_is_stdlib("String", &std, &[], true));
    }

    #[test]
    fn scoped_imports_apply_only_inside_their_span() {
        // `def a(): import typing as t` / `def b(): t.cast()`: `b` does
        // not see `a`'s import; and a scoped `from os import getcwd`
        // makes `getcwd()` stdlib only inside its function.
        let mut f = FileFacts::new(FileId::new(0), "x.py".into(), "python");
        f.imports.push(crate::ImportRecord {
            kind: "import".into(),
            path: "typing".into(),
            alias: "t".into(),
            site_line: 2,
            site_byte: 10,
            scope: Some((5, 50)),
        });
        f.imports.push(crate::ImportRecord {
            kind: "from-import".into(),
            path: "os".into(),
            alias: "getcwd".into(),
            site_line: 2,
            site_byte: 60,
            scope: Some((55, 90)),
        });
        let aliases = FileAliases::from_facts(&f);
        assert!(aliases.import_aliases.is_empty() && aliases.from_imports.is_empty());
        assert_eq!(aliases.import_alias("t", 20), Some("typing"));
        assert_eq!(aliases.import_alias("t", 70), None);
        assert_eq!(aliases.from_import("getcwd", 70), Some("os"));
        assert_eq!(aliases.from_import("getcwd", 20), None);
        let known = names(&["getcwd", "cast"]);
        let mut map = HashMap::new();
        map.insert(FileId::new(0), aliases);
        let at = |name: &str, rh: &str, byte: u32| {
            let mut c = mk_call(name, rh);
            c.site_byte = byte;
            c
        };
        let r = classify_external(
            vec![at("getcwd", "", 70), at("getcwd", "", 20)],
            &known,
            "python",
            Some(&map),
        );
        assert_eq!(r.stdlib.len(), 1);
        assert_eq!(r.stdlib[0].site_byte, 70);
        assert_eq!(r.unresolved.len(), 1);
        assert_eq!(r.unresolved[0].site_byte, 20);
    }
}
