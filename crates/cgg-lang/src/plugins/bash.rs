//! Shell/Bash plugin — function definitions and command calls.

use crate::LanguagePlugin;
use cgg_core::{DefRecord, DefVariant, FileFacts, ImportRecord, RefRecord, ids::FileId};
use std::collections::{HashMap, HashSet};
use std::path::Path;
use tree_sitter::{Node, Tree};

#[derive(Debug)]
pub struct BashPlugin;

impl LanguagePlugin for BashPlugin {
    fn id(&self) -> &'static str {
        "bash"
    }
    fn extensions(&self) -> &'static [&'static str] {
        // `.bats`: bats-core test files, Bash plus `@test` blocks.
        &[".sh", ".bash", ".bats"]
    }
    fn shebangs(&self) -> &'static [&'static str] {
        &["bash", "sh", "zsh", "dash", "ksh", "mksh", "ash", "bats"]
    }
    /// makepkg's build script has no extension or shebang.
    fn filenames(&self) -> &'static [&'static str] {
        &["PKGBUILD"]
    }
    /// bats-core's `@test "description" {` opens a test body the Bash
    /// grammar reads as a command named `@test` followed by loose
    /// statements. bats itself rewrites the line into a function
    /// definition before running it; this does the same, same length, so
    /// the body parses as one function the walker names
    /// `handler_at_<line>` (see [`bats_test_header`]).
    fn parse_source(&self, _path: &Path, source: &[u8]) -> Option<Vec<u8>> {
        if !source.windows(5).any(|w| w == b"@test") {
            return None;
        }
        let mut out = source.to_vec();
        let mut changed = false;
        let mut start = 0;
        while start < source.len() {
            let end = source[start..]
                .iter()
                .position(|&b| b == b'\n')
                .map_or(source.len(), |i| start + i);
            if let Some((at, brace, _)) = bats_test_header(&source[start..end]) {
                // `@test "d" {` -> `t______(){`: a name, `()`, the brace kept.
                let (from, to) = (start + at, start + brace);
                out[from] = b't';
                for b in &mut out[from + 1..to - 2] {
                    *b = b'_';
                }
                out[to - 2] = b'(';
                out[to - 1] = b')';
                changed = true;
            }
            start = end + 1;
        }
        changed.then_some(out)
    }
    fn signals(&self) -> crate::PluginSignals {
        crate::PluginSignals {
            dyn_uses: true,
            ..Default::default()
        }
    }
    fn ts_language(&self) -> tree_sitter::Language {
        tree_sitter_bash::LANGUAGE.into()
    }

    fn extract(
        &self,
        ctx: &crate::ExtractCtx<'_>,
        file: FileId,
        path: &Path,
        tree: &Tree,
        source: &[u8],
    ) -> FileFacts {
        let mut facts = FileFacts::new(file, path.to_path_buf(), "bash");
        let bats = path.extension().is_some_and(|e| e == "bats")
            || source.split(|&b| b == b'\n').next().is_some_and(|l| {
                l.starts_with(b"#!") && l.windows(4).any(|w| w == b"bats")
            });
        let mut w = BashWalker {
            source,
            facts: &mut facts,
            bats,
            helper: path.extension().is_some_and(|e| e == "bash"),
            assigned: Default::default(),
            own: Default::default(),
            exported: Default::default(),
            branches: Vec::new(),
        };
        w.collect(tree.root_node(), false);
        w.walk(tree.root_node());
        if ctx.deadcode_signals {
            w.record_dynamic_names(tree.root_node());
        }
        facts
    }
}

/// [`DefRecord::preproc_branches`] index of a definition written inside
/// another function: it exists once that function has run.
pub const IN_FUNCTION: u32 = u32::MAX;

/// What a file's own functions say about calls of them.
#[derive(Default)]
struct OwnFunction {
    /// Written outside every condition, loop and function.
    unconditional: bool,
    /// The function runs its own arguments (`"$@"`), from this one on
    /// (after its `shift`s). `None` when it does not, or when two
    /// definitions disagree.
    runs_args_from: Option<usize>,
    definitions: usize,
}

/// `"work"`, `'work'` and `\work` are the command `work`; `None` when an
/// expansion or anything but a plain name is left.
fn plain_command(written: &str) -> Option<&str> {
    let name = ['"', '\'']
        .iter()
        .find_map(|q| written.strip_prefix(*q)?.strip_suffix(*q))
        .or_else(|| written.strip_prefix('\\'))
        .unwrap_or(written);
    (!name.is_empty()
        && name.chars().all(|c| {
            c.is_alphanumeric() || matches!(c, '_' | '-' | ':' | '.' | '+' | '/')
        }))
    .then_some(name)
}

/// A name built around one or more expansions, as `prefix*suffix`
/// (`"${root}_add"` is `*_add`): `None` without two letters or digits of
/// literal text, or when it is a path.
fn affixes(written: &str) -> Option<String> {
    let w: String = written
        .chars()
        .filter(|c| !matches!(c, '"' | '\''))
        .collect();
    let first = w.find('$')?;
    let mut rest = &w[first..];
    while let Some(at) = rest.find('$') {
        let e = &rest[at + 1..];
        let end = if let Some(inner) = e.strip_prefix('{') {
            inner.find('}')? + 2
        } else if e.starts_with(|c: char| c.is_ascii_digit()) {
            1
        } else {
            let end = e
                .find(|c: char| !c.is_alphanumeric() && c != '_')
                .unwrap_or(e.len());
            if end == 0 {
                return None;
            }
            end
        };
        rest = &e[end..];
    }
    let (prefix, suffix) = (&w[..first], rest);
    let named = |s: &str| {
        s.chars()
            .all(|c| c.is_alphanumeric() || matches!(c, '_' | '-' | ':' | '.'))
    };
    let letters = prefix
        .chars()
        .chain(suffix.chars())
        .filter(|c| c.is_alphanumeric())
        .count();
    (named(prefix) && named(suffix) && letters >= 2).then(|| format!("{prefix}*{suffix}"))
}

/// A bats-core test header line, `@test "description" {` (leading blanks
/// allowed, anything after the brace kept by bats as the body's first
/// line): the byte offsets of the `@`, of the opening `{`, and the
/// description unquoted. The rewrite needs at least three bytes before
/// the brace for `t()`, which `@test ` alone provides.
fn bats_test_header(line: &[u8]) -> Option<(usize, usize, String)> {
    let at = line.iter().position(|b| !b.is_ascii_whitespace())?;
    let rest = line.get(at..)?;
    if !rest.starts_with(b"@test")
        || !rest.get(5).is_some_and(|b| *b == b' ' || *b == b'\t')
    {
        return None;
    }
    // The last `{` preceded by a blank opens the body (bats' own rule).
    let brace = (at + 6..line.len())
        .rev()
        .find(|&i| line[i] == b'{' && (line[i - 1] == b' ' || line[i - 1] == b'\t'))?;
    let desc = std::str::from_utf8(&line[at + 5..brace]).ok()?.trim();
    let desc = super::registrar::unquote(desc);
    Some((at, brace, desc))
}

/// Common builtins, never user functions.
fn is_builtin(name: &str) -> bool {
    matches!(
        name,
        "echo"
            | "printf"
            | "cd"
            | "exit"
            | "return"
            | "export"
            | "local"
            | "readonly"
            | "unset"
            | "set"
            | "shift"
            | "test"
            | "["
            | "[["
            | "true"
            | "false"
            | ":"
            | "eval"
            | "exec"
            | "trap"
            | "wait"
            | "kill"
            | "read"
            | "declare"
            | "typeset"
            | "let"
            | "pushd"
            | "popd"
            | "dirs"
    )
}

/// The words at command position in shell code held in a string
/// (`cleanup; exit 1` of a `trap`): each could name a function.
fn command_words(code: &str) -> Vec<String> {
    code.split([';', '&', '|', '\n', '{', '}', '(', ')'])
        .filter_map(|cmd| cmd.split_whitespace().next())
        .filter(|w| {
            w.chars()
                .all(|c| c.is_alphanumeric() || matches!(c, '_' | '-' | ':' | '.' | '+'))
        })
        .map(str::to_string)
        .collect()
}

struct BashWalker<'a> {
    source: &'a [u8],
    facts: &'a mut FileFacts,
    /// A bats-core test file, where `run cmd …` calls `cmd`.
    bats: bool,
    /// Every value the file assigns each variable, as written: what
    /// `source "$DIR/x.sh"` reads `DIR` from.
    assigned: super::include_path::Assigned,
    /// A `.bash` file: a bats helper may `load` others.
    helper: bool,
    /// The functions the file defines.
    own: HashMap<String, OwnFunction>,
    /// Functions a child shell sees (`export -f f`).
    exported: HashSet<String>,
    /// The conditions, loops and functions around the node being walked,
    /// outermost first ([`DefRecord::preproc_branches`]).
    branches: Vec<(u32, u32)>,
}

impl<'a> BashWalker<'a> {
    fn text(&self, n: Node) -> &str {
        n.utf8_text(self.source).unwrap_or("")
    }

    fn walk(&mut self, node: Node) {
        match node.kind() {
            "function_definition" => {
                self.record_function(node);
                self.branches.push((node.start_byte() as u32, IN_FUNCTION));
                self.walk_children(node);
                self.branches.pop();
                return;
            }
            "command" => {
                self.record_command(node);
            }
            _ => {}
        }
        self.walk_children(node);
    }

    fn walk_children(&mut self, node: Node) {
        let mut c = node.walk();
        let kind = node.kind();
        let (mut branch, mut first) = (0, true);
        if c.goto_first_child() {
            loop {
                let child = c.node();
                // Which of the node's branches the child sits in: two
                // arms of one `if` or `case` never both run.
                let conditional = match kind {
                    "if_statement" | "case_statement" => {
                        if matches!(
                            child.kind(),
                            "elif_clause" | "else_clause" | "case_item"
                        ) {
                            branch += 1;
                        }
                        true
                    }
                    "for_statement"
                    | "c_style_for_statement"
                    | "while_statement"
                    | "subshell" => true,
                    // `cmd || f() { … }`.
                    "list" => !first,
                    _ => false,
                };
                if conditional {
                    self.branches.push((node.start_byte() as u32, branch));
                }
                self.walk(child);
                if conditional {
                    self.branches.pop();
                }
                first = false;
                if !c.goto_next_sibling() {
                    break;
                }
            }
        }
    }

    /// The first pass: assignments, and what the file's functions are.
    /// `conditional` when an ancestor is a condition, loop or function.
    fn collect(&mut self, node: Node, conditional: bool) {
        match node.kind() {
            "variable_assignment" => {
                if let Some(name) = node.child_by_field_name("name")
                    && let Some(value) = node.child_by_field_name("value")
                    && name.kind() == "variable_name"
                {
                    let (name, value) =
                        (self.text(name).to_string(), self.text(value).to_string());
                    self.assigned.entry(name).or_default().push(value);
                }
            }
            "function_definition" => {
                if let Some(name) = node.child_by_field_name("name") {
                    let name = self.text(name).to_string();
                    let from = node
                        .child_by_field_name("body")
                        .filter(|b| {
                            self.text(*b).contains("$@") || self.text(*b).contains("${@")
                        })
                        .and_then(|b| self.runs_args_from(b));
                    let own = self.own.entry(name).or_default();
                    own.unconditional |= !conditional;
                    if own.definitions == 0 {
                        own.runs_args_from = from;
                    } else if own.runs_args_from != from {
                        own.runs_args_from = None;
                    }
                    own.definitions += 1;
                }
            }
            "declaration_command" => {
                let words: Vec<&str> = self.text(node).split_whitespace().collect();
                if let ["export", "-f", names @ ..] = words.as_slice() {
                    let names: Vec<String> =
                        names.iter().map(|n| n.to_string()).collect();
                    self.exported.extend(names);
                }
            }
            _ => {}
        }
        let conditional = conditional
            || matches!(
                node.kind(),
                "function_definition"
                    | "if_statement"
                    | "case_statement"
                    | "for_statement"
                    | "c_style_for_statement"
                    | "while_statement"
                    | "subshell"
                    | "list"
            );
        let mut c = node.walk();
        for k in node.named_children(&mut c) {
            self.collect(k, conditional);
        }
    }

    /// The position of the argument a function body runs as a command
    /// (`"$@"`): one more for each `shift` before it. `None` when the body
    /// runs none, or a `shift` sits in a condition or takes no literal
    /// count, or `set` replaces the arguments.
    fn runs_args_from(&self, body: Node) -> Option<usize> {
        /// Whether the search goes on.
        fn visit(
            w: &BashWalker<'_>,
            n: Node,
            nested: bool,
            shifted: &mut Option<usize>,
            found: &mut Option<usize>,
        ) -> bool {
            match n.kind() {
                "function_definition" => return true,
                "command" => {
                    let name = n.child_by_field_name("name").map_or("", |c| w.text(c));
                    let bare = name.trim_matches('"');
                    let from = match bare {
                        "$@" | "${@}" => Some(0),
                        _ => bare
                            .strip_prefix("${@:")
                            .and_then(|r| r.strip_suffix('}'))
                            .and_then(|k| k.trim().parse::<usize>().ok())
                            .and_then(|k| k.checked_sub(1)),
                    };
                    if let Some(from) = from {
                        *found = shifted.map(|s| s + from);
                        return false;
                    }
                    if name == "shift" {
                        let by = match n.child_by_field_name("argument") {
                            None => Some(1),
                            Some(a) => w.text(a).parse::<usize>().ok(),
                        };
                        *shifted = match (nested, *shifted, by) {
                            (false, Some(s), Some(by)) => Some(s + by),
                            _ => None,
                        };
                    } else if name == "set" {
                        *shifted = None;
                    }
                }
                _ => {}
            }
            let nested = nested
                || matches!(
                    n.kind(),
                    "if_statement"
                        | "case_statement"
                        | "for_statement"
                        | "c_style_for_statement"
                        | "while_statement"
                        | "list"
                        | "subshell"
                        | "command_substitution"
                );
            let mut c = n.walk();
            n.named_children(&mut c)
                .all(|k| visit(w, k, nested, shifted, found))
        }
        let (mut shifted, mut found) = (Some(0), None);
        visit(self, body, false, &mut shifted, &mut found);
        found
    }

    /// A call of a function of this file, named somewhere else than at
    /// the start of a command.
    fn push_own_call(&mut self, name: &str, at: Node) {
        if !self.own.contains_key(name) {
            return;
        }
        self.facts.references.push(RefRecord {
            name: name.to_string(),
            site_line: (at.start_position().row as u32) + 1,
            site_byte: at.start_byte() as u32,
            ..Default::default()
        });
    }

    /// The functions of this file a command runs through its arguments:
    /// `run_quietly work x` where `run_quietly` runs `"$@"`, `eval "work
    /// x"`, `coproc work`, and `bash -c 'work {}'` of an exported one.
    fn record_run_arguments(&mut self, node: Node, name: &str) {
        let shell = matches!(name, "bash" | "xargs" | "find" | "parallel" | "timeout")
            && !self.exported.is_empty();
        let from = self.own.get(name).and_then(|o| o.runs_args_from);
        if from.is_none() && !shell && !matches!(name, "eval" | "coproc") {
            return;
        }
        let mut c = node.walk();
        let args: Vec<(Node, String)> = node
            .children_by_field_name("argument", &mut c)
            .map(|a| (a, self.text(a).to_string()))
            .collect();
        if let Some(from) = from {
            // An argument that may be several words moves the rest.
            let fixed = args
                .iter()
                .take(from)
                .all(|(_, t)| !t.contains(['@', '*']) && !t.contains("{"));
            if let Some((a, t)) = args.get(from).filter(|_| fixed)
                && let Some(f) = plain_command(t)
            {
                self.push_own_call(f, *a);
            }
            return;
        }
        if name == "coproc" {
            if let Some((a, t)) = args.first()
                && let Some(f) = plain_command(t)
            {
                self.push_own_call(f, *a);
            }
            return;
        }
        let code = if name == "eval" {
            args.first()
        } else {
            let shell_at = if name == "bash" {
                Some(0)
            } else {
                args.iter().position(|(_, t)| t == "bash").map(|i| i + 1)
            };
            shell_at
                .filter(|&i| i == 0 || args.get(i).is_some_and(|(_, t)| t == "-c"))
                .and_then(|i| match args.get(i) {
                    Some((_, t)) if t == "-c" => args.get(i + 1),
                    _ => None,
                })
        };
        let Some((a, t)) = code else { return };
        let inner = ['"', '\'']
            .iter()
            .find_map(|q| t.strip_prefix(*q)?.strip_suffix(*q));
        // A quote inside the string may hold a `;`, and a substitution is
        // read as code of its own: only the first word is then sure to be
        // a command.
        let words = match inner {
            Some(i) => {
                let mut words = command_words(i);
                if i.contains(['"', '\'', '`']) || i.contains("$(") {
                    words.truncate(usize::from(
                        words.first().is_some_and(|w| i.trim_start().starts_with(w)),
                    ));
                }
                words
            }
            None => plain_command(t).map(str::to_string).into_iter().collect(),
        };
        let (a, mut seen) = (*a, HashSet::new());
        for w in words {
            if (name == "eval" || self.exported.contains(&w)) && seen.insert(w.clone()) {
                self.push_own_call(&w, a);
            }
        }
    }

    /// `--dead-code` only: function names built at run time. A command word
    /// with literal text around an expansion (`"${root}_add"`), or a
    /// variable the file assigns such a string, or a plain name, may be any
    /// function so named. Never an edge.
    fn record_dynamic_names(&mut self, root: Node) {
        let mut stack = vec![root];
        let mut found: Vec<(String, Node)> = Vec::new();
        let mut looped: HashMap<String, Vec<String>> = HashMap::new();
        let mut commands = Vec::new();
        while let Some(n) = stack.pop() {
            match n.kind() {
                "command" => {
                    if let Some(name) = n.child_by_field_name("name") {
                        commands.push(name);
                    }
                }
                "for_statement" => {
                    if let Some(v) = n.child_by_field_name("variable") {
                        let mut c = n.walk();
                        let values: Vec<String> = n
                            .children_by_field_name("value", &mut c)
                            .map(|v| self.text(v).to_string())
                            .collect();
                        looped
                            .entry(self.text(v).to_string())
                            .or_default()
                            .extend(values);
                    }
                }
                _ => {}
            }
            let mut c = n.walk();
            stack.extend(n.named_children(&mut c));
        }
        for name in commands {
            let written = self.text(name);
            if !written.contains('$') || written.contains("$(") {
                continue;
            }
            let bare = written.trim_matches('"');
            let variable = bare
                .strip_prefix("${")
                .and_then(|r| r.strip_suffix('}'))
                .or_else(|| bare.strip_prefix('$'))
                .filter(|v| v.chars().all(|c| c.is_alphanumeric() || c == '_'));
            let Some(variable) = variable else {
                found.extend(affixes(written).map(|a| (a, name)));
                continue;
            };
            for value in self
                .assigned
                .get(variable)
                .into_iter()
                .chain(looped.get(variable))
                .flatten()
            {
                let named = match plain_command(value) {
                    Some(p) => (!p.contains('/')).then(|| p.to_string()),
                    None => affixes(value),
                };
                found.extend(named.map(|a| (a, name)));
            }
        }
        for (name, at) in found {
            self.facts.dyn_uses.push(cgg_core::DynUse {
                name,
                via: cgg_core::DYN_NAME_PATTERN.to_string(),
                site_line: (at.start_position().row as u32) + 1,
                site_byte: at.start_byte() as u32,
            });
        }
        self.facts
            .dyn_uses
            .sort_by(|a, b| a.site_byte.cmp(&b.site_byte).then(a.name.cmp(&b.name)));
        self.facts.dyn_uses.dedup();
    }

    /// The files a `source`d word names: each value of the `for` loop
    /// around it whose variable the word is built from.
    fn sourced_words(&self, node: Node, written: &str) -> Vec<String> {
        let mut at = node.parent();
        while let Some(n) = at {
            if n.kind() == "for_statement"
                && let Some(v) = n.child_by_field_name("variable")
            {
                let v = self.text(v);
                let forms = [format!("${{{v}}}"), format!("${v}")];
                let used = forms.iter().find(|f| {
                    written.match_indices(f.as_str()).any(|(i, m)| {
                        !written[i + m.len()..]
                            .starts_with(|c: char| c.is_alphanumeric() || c == '_')
                    })
                });
                if let Some(form) = used {
                    let mut c = n.walk();
                    return n
                        .children_by_field_name("value", &mut c)
                        .take(64)
                        .map(|value| {
                            let value = self.text(value).replace('"', "");
                            written.replace('"', "").replace(form.as_str(), &value)
                        })
                        .collect();
                }
            }
            if n.kind() == "function_definition" {
                break;
            }
            at = n.parent();
        }
        vec![written.to_string()]
    }

    /// `source f`, and the bats forms of it: `load helper` (`helper.bash`
    /// beside the test) and `bats_load_library name` (`name/load.bash` on
    /// the library path).
    fn record_source(&mut self, node: Node, command: &str) {
        let Some(arg) = node.child_by_field_name("argument") else {
            return;
        };
        let written = self.text(arg).to_string();
        for word in self.sourced_words(node, &written) {
            let word = match command {
                "load" => {
                    let bare = word.replace(['"', '\''], "");
                    let last = bare.rsplit('/').next().unwrap_or("");
                    if last.is_empty() || bare.starts_with('/') {
                        continue;
                    }
                    if last.ends_with(".bash") || last.ends_with(".sh") {
                        bare
                    } else {
                        format!("{bare}.bash")
                    }
                }
                "bats_load_library" => {
                    let bare = word.replace(['"', '\''], "");
                    if bare.contains(['$', '`']) || bare.starts_with('/') {
                        continue;
                    }
                    format!("$BATS_LIB_PATH/{bare}/load.bash")
                }
                _ => word,
            };
            let (kind, path) = super::include_path::bash(&word, &self.assigned)
                .unwrap_or_else(|| {
                    let kind = if command == "load" {
                        super::include_path::OWN_DIR_KIND
                    } else {
                        "source"
                    };
                    (kind, word.trim_matches(['"', '\'']).to_string())
                });
            if path.is_empty() {
                continue;
            }
            self.facts.imports.push(ImportRecord {
                scope: None,
                kind: kind.into(),
                path,
                alias: String::new(),
                site_line: (node.start_position().row as u32) + 1,
                site_byte: node.start_byte() as u32,
            });
        }
    }

    /// The function a builtin is handed to run later, as a value reference
    /// whose context is the builtin: `trap cleanup EXIT` (or every command
    /// of `trap 'cleanup; x' INT`), `complete -F _comp cmd`,
    /// `bind -x '"\C-r": widget'`, zsh's `compdef _comp cmd`.
    fn record_handlers(&mut self, node: Node, builtin: &str) {
        let mut c = node.walk();
        let args: Vec<(String, Node)> = node
            .children_by_field_name("argument", &mut c)
            .map(|a| {
                let t = self.text(a);
                (t.trim_matches(['"', '\'']).to_string(), a)
            })
            .collect();
        let after = |flag: char| {
            args.iter()
                .position(|(a, _)| {
                    a.strip_prefix('-').is_some_and(|f| {
                        f.ends_with(flag) && f.chars().all(char::is_alphabetic)
                    })
                })
                .and_then(|i| args.get(i + 1))
        };
        let (code, at, route) = match builtin {
            "trap" => {
                let mut operands = args.iter().skip_while(|(a, _)| a == "--");
                let Some((code, at)) = operands.next() else {
                    return;
                };
                // `trap - INT` resets, `trap '' INT` ignores, `trap INT`
                // resets one signal.
                let signals: Vec<&str> = operands.map(|(a, _)| a.as_str()).collect();
                if code.starts_with('-') || signals.is_empty() {
                    return;
                }
                (code.clone(), *at, signals.join(" "))
            }
            "complete" => {
                let Some((name, at)) = after('F') else { return };
                let last = args.last().map(|(a, _)| a.clone()).unwrap_or_default();
                (name.clone(), *at, last)
            }
            "bind" => {
                let Some((spec, at)) = after('x') else { return };
                let Some((keys, code)) = spec.rsplit_once(':') else {
                    return;
                };
                (code.to_string(), *at, keys.trim_matches('"').to_string())
            }
            _ => {
                let Some((name, at)) = args.first().filter(|(a, _)| !a.starts_with('-'))
                else {
                    return;
                };
                let last = args.last().map(|(a, _)| a.clone()).unwrap_or_default();
                (name.clone(), *at, last)
            }
        };
        let mut seen: Vec<String> = Vec::new();
        for name in command_words(&code) {
            if seen.contains(&name) || is_builtin(&name) {
                continue;
            }
            self.facts.references.push(RefRecord {
                name: name.clone(),
                receiver_hint: cgg_core::VALUE_REF_HINT.to_string(),
                site_line: (at.start_position().row as u32) + 1,
                site_byte: at.start_byte() as u32,
                context: builtin.to_string(),
                route: route.clone(),
                ..Default::default()
            });
            seen.push(name);
        }
    }

    fn record_function(&mut self, node: Node) {
        if self.record_bats_test(node) {
            return;
        }
        let name = node
            .child_by_field_name("name")
            .map(|n| self.text(n).to_string())
            .unwrap_or_default();
        if name.is_empty() {
            return;
        }
        let (sl, el) = (
            (node.start_position().row as u32) + 1,
            (node.end_position().row as u32) + 1,
        );
        self.facts.definitions.push(DefRecord {
            simple_name: name.clone(),
            qualified_name: name,
            variant: DefVariant::FreeFunction,
            start_line: sl,
            end_line: el,
            start_byte: node.start_byte() as u32,
            end_byte: node.end_byte() as u32,
            signature_hint: super::extract_signature(self.text(node)),
            visibility: String::new(),
            attributes: Vec::new(),
            preproc_branches: self.branches.clone(),
            ..Default::default()
        });
    }

    /// A bats `@test` block (parsed as a function through
    /// [`BashPlugin::parse_source`]): minted as `handler_at_<line>`, with a
    /// reference carrying `@test` as its registering context and the
    /// description as its route, the shape every harness rule reads.
    fn record_bats_test(&mut self, node: Node) -> bool {
        let line_start = self.source[..node.start_byte()]
            .iter()
            .rposition(|&b| b == b'\n')
            .map_or(0, |i| i + 1);
        let line_end = self.source[node.start_byte()..]
            .iter()
            .position(|&b| b == b'\n')
            .map_or(self.source.len(), |i| node.start_byte() + i);
        let Some((at, _, desc)) = bats_test_header(&self.source[line_start..line_end])
        else {
            return false;
        };
        if line_start + at != node.start_byte() {
            return false;
        }
        let line = (node.start_position().row as u32) + 1;
        let simple = format!("handler_at_{line}");
        self.facts.definitions.push(DefRecord {
            simple_name: simple.clone(),
            qualified_name: simple.clone(),
            variant: DefVariant::NamedClosure,
            start_line: line,
            end_line: (node.end_position().row as u32) + 1,
            start_byte: node.start_byte() as u32,
            end_byte: node.end_byte() as u32,
            signature_hint: super::extract_signature(self.text(node)),
            visibility: String::new(),
            attributes: vec!["synthetic".to_string()],
            ..Default::default()
        });
        self.facts.references.push(RefRecord {
            name: simple,
            receiver_hint: cgg_core::VALUE_REF_HINT.to_string(),
            site_line: line,
            site_byte: node.start_byte() as u32,
            context: "@test".to_string(),
            route: desc,
            ..Default::default()
        });
        true
    }

    fn record_command(&mut self, node: Node) {
        let name_node = node.child_by_field_name("name");
        let Some(name_node) = name_node else { return };
        // command_name -> word
        let name = if name_node.kind() == "command_name" {
            name_node
                .child(0)
                .map(|n| self.text(n).to_string())
                .unwrap_or_default()
        } else {
            self.text(name_node).to_string()
        };
        let name = plain_command(&name).map(str::to_string).unwrap_or(name);
        if name.is_empty() {
            return;
        }

        // `source` and `.` are import-like
        if name == "source" || name == "." {
            self.record_source(node, "source");
            return;
        }

        if (self.bats || self.helper)
            && matches!(name.as_str(), "load" | "bats_load_library")
            && !self.own.contains_key(&name)
        {
            self.record_source(node, &name);
            return;
        }

        if matches!(name.as_str(), "trap" | "complete" | "bind" | "compdef") {
            self.record_handlers(node, &name);
        }

        self.record_run_arguments(node, &name);
        // A function of the file's own takes the name from the builtin.
        if is_builtin(&name) && !self.own.get(&name).is_some_and(|o| o.unconditional) {
            return;
        }

        // bats' `run [-N] [--separate-stderr] [!] cmd args…` calls `cmd`.
        let run_target = (self.bats && name == "run")
            .then(|| {
                let mut c = node.walk();
                node.children_by_field_name("argument", &mut c)
                    .find(|a| {
                        let t = self.text(*a);
                        a.kind() == "word" && !t.starts_with('-') && t != "!"
                    })
                    .map(|a| (self.text(a).to_string(), a))
            })
            .flatten();
        self.facts.references.push(RefRecord {
            name,
            receiver_hint: String::new(),
            site_line: (node.start_position().row as u32) + 1,
            site_byte: node.start_byte() as u32,
            ..Default::default()
        });
        if let Some((target, a)) = run_target {
            self.facts.references.push(RefRecord {
                name: target,
                receiver_hint: String::new(),
                site_line: (a.start_position().row as u32) + 1,
                site_byte: a.start_byte() as u32,
                ..Default::default()
            });
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use cgg_core::ids::FileId;
    use std::path::PathBuf;
    use tree_sitter::Parser;

    fn extract(src: &str) -> FileFacts {
        let mut p = Parser::new();
        p.set_language(&tree_sitter_bash::LANGUAGE.into()).unwrap();
        let tree = p.parse(src, None).unwrap();
        BashPlugin.extract(
            &crate::ExtractCtx::plain(),
            FileId::new(0),
            &PathBuf::from("/tmp/__cgg_test__/x.sh"),
            &tree,
            src.as_bytes(),
        )
    }

    fn extract_rewritten(src: &str) -> FileFacts {
        let mut p = Parser::new();
        p.set_language(&tree_sitter_bash::LANGUAGE.into()).unwrap();
        let parsed = BashPlugin
            .parse_source(Path::new("t.bats"), src.as_bytes())
            .unwrap_or_else(|| src.as_bytes().to_vec());
        assert_eq!(parsed.len(), src.len(), "the rewrite keeps every offset");
        let tree = p.parse(&parsed, None).unwrap();
        BashPlugin.extract(
            &crate::ExtractCtx::plain(),
            FileId::new(0),
            &PathBuf::from("/tmp/__cgg_test__/x.bats"),
            &tree,
            src.as_bytes(),
        )
    }

    #[test]
    fn bats_test_blocks_are_minted_as_handlers_with_their_description() {
        let src = "#!/usr/bin/env bats\nload test_helper\nsetup() {\n  x=1\n}\n\
                   @test \"adds two\" {\n  run add 1 2\n}\n\
                   \t@test 'other — é' {\n  helper\n}\n";
        let f = extract_rewritten(src);
        let defs: Vec<(&str, u32, u32)> = f
            .definitions
            .iter()
            .map(|d| (d.simple_name.as_str(), d.start_line, d.end_line))
            .collect();
        assert_eq!(
            defs,
            vec![
                ("setup", 3, 5),
                ("handler_at_6", 6, 8),
                ("handler_at_9", 9, 11)
            ]
        );
        let routes: Vec<(&str, &str)> = f
            .references
            .iter()
            .filter(|r| r.context == "@test")
            .map(|r| (r.name.as_str(), r.route.as_str()))
            .collect();
        assert_eq!(
            routes,
            vec![("handler_at_6", "adds two"), ("handler_at_9", "other — é")]
        );
        // The body's commands are calls made from the test.
        assert!(f.references.iter().any(|r| r.name == "add"));
        assert!(f.references.iter().any(|r| r.name == "helper"));
        // `@test` itself and its closing brace are not calls.
        assert!(
            !f.references
                .iter()
                .any(|r| r.name == "@test" || r.name == "}")
        );
    }

    #[test]
    fn a_file_without_bats_tests_is_parsed_as_written() {
        assert!(
            BashPlugin
                .parse_source(Path::new("t.bats"), b"echo '@test'\n")
                .is_none()
        );
        assert!(
            BashPlugin
                .parse_source(Path::new("t.bats"), b"f() { :; }\n")
                .is_none()
        );
    }

    #[test]
    fn function_definitions() {
        let src = "greet() { echo \"hi\"; }\nprocess() { greet; }\n";
        let f = extract(src);
        let names: Vec<&str> = f
            .definitions
            .iter()
            .map(|d| d.simple_name.as_str())
            .collect();
        assert!(names.contains(&"greet"), "got: {names:?}");
        assert!(names.contains(&"process"), "got: {names:?}");
    }

    #[test]
    fn function_calls_captured() {
        let src = "greet() { echo \"hi\"; }\nmain() { greet; helper_fn \"arg\"; }\n";
        let f = extract(src);
        assert!(
            f.references.iter().any(|r| r.name == "greet"),
            "refs: {:?}",
            f.references
        );
        assert!(
            f.references.iter().any(|r| r.name == "helper_fn"),
            "refs: {:?}",
            f.references
        );
    }

    #[test]
    fn source_directive_is_import() {
        let src = "source ./lib.sh\n. ./utils.sh\ngreet() { echo hi; }\n";
        let f = extract(src);
        assert!(
            f.imports
                .iter()
                .any(|i| i.kind == "source" && i.path == "./lib.sh"),
            "imports: {:?}",
            f.imports
        );
        assert!(
            f.imports
                .iter()
                .any(|i| i.kind == "source" && i.path == "./utils.sh"),
            "imports: {:?}",
            f.imports
        );
    }

    #[test]
    fn substitutions_in_arguments_and_assignments_are_calls() {
        let f = extract(
            "f() { echo \"$(a)\"; local x=$(b); export P=\"$(c \"$(d)\")\"; \
             x \"$(e)\" <<< \"$(g)\"; cat <(h); y=(\"$(i)\"); [ \"$(j)\" ]; }\n",
        );
        for n in ["a", "b", "c", "d", "e", "g", "h", "i", "j", "x"] {
            let got = f.references.iter().filter(|r| r.name == n).count();
            assert_eq!(got, 1, "{n}: {:?}", f.references);
        }
    }

    #[test]
    fn builtins_name_their_handlers() {
        let f = extract(
            "trap on_exit EXIT\ntrap 'clean -x; [ -n \"$x\" ] && killer $p' INT TERM\n\
             trap - HUP\ntrap '' QUIT\ntrap INT\ntrap -p\n\
             complete -o default -F _comp foo\ncomplete -W 'a b' bar\n\
             bind -x '\"\\C-r\": wid'\nbind '\"\\C-a\": beginning'\ncompdef _z foo\n",
        );
        let got: Vec<(&str, &str, &str)> = f
            .references
            .iter()
            .filter(|r| r.receiver_hint == cgg_core::VALUE_REF_HINT)
            .map(|r| (r.context.as_str(), r.name.as_str(), r.route.as_str()))
            .collect();
        assert_eq!(
            got,
            vec![
                ("trap", "on_exit", "EXIT"),
                ("trap", "clean", "INT TERM"),
                ("trap", "killer", "INT TERM"),
                ("complete", "_comp", "foo"),
                ("bind", "wid", "\\C-r"),
                ("compdef", "_z", "foo"),
            ]
        );
    }

    #[test]
    fn names_built_at_run_time_keep_their_literal_text() {
        for (written, want) in [
            ("\"${root}_add\"", Some("*_add")),
            ("cmd_$1", Some("cmd_*")),
            ("cmd_\"$1\"", Some("cmd_*")),
            ("hook_${a}_${b:-x}_run", Some("hook_*_run")),
            ("\"$cmd\"", None),
            ("${a}_${b}", None),
            ("\"$DIR/run\"", None),
            ("${cmd}_", None),
            ("$(x)_add", None),
        ] {
            assert_eq!(affixes(written).as_deref(), want, "{written}");
        }
        let mut p = Parser::new();
        p.set_language(&tree_sitter_bash::LANGUAGE.into()).unwrap();
        let src = "add=\"${root}_add\"\nif ! $add x; then :; fi\ncmd_$1\n\
                   for t in t_a t_b; do \"$t\"; done\necho \"${x}_no\"\nbin=/bin/ls\n$bin\n";
        let tree = p.parse(src, None).unwrap();
        let path = PathBuf::from("/tmp/__cgg_test__/x.sh");
        let mut ctx = crate::ExtractCtx::plain();
        for on in [false, true] {
            ctx.deadcode_signals = on;
            let f =
                BashPlugin.extract(&ctx, FileId::new(0), &path, &tree, src.as_bytes());
            let names: Vec<&str> = f.dyn_uses.iter().map(|d| d.name.as_str()).collect();
            let want: &[&str] = if on {
                &["*_add", "cmd_*", "t_a", "t_b"]
            } else {
                &[]
            };
            assert_eq!(names, want);
        }
    }

    #[test]
    fn builtins_filtered_out() {
        let src = "f() { echo hi; cd /tmp; my_func; }\n";
        let f = extract(src);
        assert!(!f.references.iter().any(|r| r.name == "echo"));
        assert!(!f.references.iter().any(|r| r.name == "cd"));
        assert!(f.references.iter().any(|r| r.name == "my_func"));
    }
}
