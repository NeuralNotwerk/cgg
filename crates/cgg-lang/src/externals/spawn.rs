//! Process exits for `--externals`: where a process API's program is
//! written, and the spawn forms that are not a call of a table entry
//! (backticks, a Perl pipe `open`, a Groovy `"cmd".execute()`, Scala's
//! `"cmd".!`, a Bash `sudo`/`sh -c` command, a property that names the
//! program a process object will run).
//!
//! Every record is an [`ExternalUseKind::ProcessSpawn`] use; the
//! resolver's `--externals` pass turns it into a `process` exit. Nothing
//! here is read by a resolver.

use cgg_core::externals::{ExternalUse, ExternalUseKind};
use cgg_core::stdlib::{
    COMMAND_WRAPPERS, PROCESS_ARGV_BUILDERS, ProgramArg, SHELL_COMMAND_FLAGS, program_arg,
};
use tree_sitter::Node;

/// `form` of a shell-out literal that runs as it is evaluated: Ruby,
/// Perl and PHP backticks, `%x(…)`, `qx(…)`.
pub const FORM_BACKTICKS: &str = "backticks";
/// `form` of a Perl `open` whose mode pipes to or from a command.
pub const FORM_OPEN_PIPE: &str = "open-pipe";
/// `form` of a Groovy `"cmd".execute()` / `["a", "b"].execute()`.
pub const FORM_STRING_EXECUTE: &str = "string-execute";
/// `form` of a Scala `scala.sys.process` operator on a command
/// (`"ls".!`, `Seq("git", "log").!!`).
pub const FORM_PROCESS_OPERATOR: &str = "process-operator";
/// `form` of a Bash command that runs the command written after it
/// (`sudo make`, `sh -c "…"`, `exec nginx`, `eval "…"`).
pub const FORM_COMMAND: &str = "command";
/// `form` of an assignment naming the program a process object will run
/// (C# `psi.FileName = "x"`, Swift `p.executableURL = URL(…)`).
/// `alias` is the object's name. Data only, never an exit by itself: a
/// process call through that name reads its program from it.
/// A launch message to a process object (`[t launch]`): a process exit
/// only when a program assignment to the same object precedes it.
pub const FORM_LAUNCH_OBJECT: &str = "launch-object";
pub const FORM_PROGRAM_ASSIGN: &str = "program-assign";

/// Forms that are process exits whatever the call's audit name says:
/// the extractor saw the whole construct.
pub const CONFIRMED_FORMS: &[&str] = &[
    FORM_BACKTICKS,
    FORM_OPEN_PIPE,
    FORM_STRING_EXECUTE,
    FORM_PROCESS_OPERATOR,
    FORM_COMMAND,
];

/// Properties that name the program a process object runs, per language.
const PROGRAM_PROPERTIES: &[(&str, &[&str])] = &[
    ("csharp", &["FileName"]),
    ("fsharp", &["FileName"]),
    ("swift", &["executableURL", "launchPath"]),
    ("objc", &["executableURL", "launchPath"]),
];

fn text<'s>(n: Node, src: &'s [u8]) -> &'s str {
    std::str::from_utf8(&src[n.byte_range()]).unwrap_or("")
}

fn use_at(n: Node, module: String, symbol: &str, form: &str, alias: &str) -> ExternalUse {
    ExternalUse {
        kind: ExternalUseKind::ProcessSpawn,
        module,
        symbol: symbol.to_string(),
        alias: alias.to_string(),
        form: form.to_string(),
        site_line: n.start_position().row as u32 + 1,
        site_byte: n.start_byte() as u32,
    }
}

/// Strip quotes and a string prefix (`L"…"`, `@"…"`, `r"…"`), and stop
/// at an interpolation. A bare word is kept as written.
pub(super) fn literal_text(raw: &str) -> String {
    let s = raw.trim();
    let s = match s.find(['"', '\'', '`']) {
        Some(i)
            if i <= 3
                && s[..i].chars().all(|c| {
                    matches!(
                        c,
                        'r' | 'b'
                            | 'f'
                            | 'u'
                            | 'R'
                            | 'B'
                            | 'F'
                            | 'U'
                            | 'L'
                            | '@'
                            | '$'
                            | '#'
                            | '8'
                    )
                }) =>
        {
            &s[i..]
        }
        _ => s,
    };
    let s = s.strip_prefix("%x").unwrap_or(s);
    let s = s.strip_prefix("qx").unwrap_or(s);
    let s = s.trim_start_matches(['"', '\'', '`', '[', '(', '{']);
    let s = s.trim_end_matches(['"', '\'', '`', ']', ')', '}', '#']);
    let s = s.split("${").next().unwrap_or(s);
    let s = s.split("#{").next().unwrap_or(s);
    let s = s.split("\\(").next().unwrap_or(s);
    s.trim().to_string()
}

fn is_comment(n: Node) -> bool {
    n.kind().contains("comment")
}

/// A string literal node, across grammars (not its content child).
fn is_string(n: Node) -> bool {
    let k = n.kind();
    (k.contains("string")
        || k == "str_lit"
        || k == "charlist"
        || k == "char_literal"
        || k == "command_literal"
        || k.contains("quoted"))
        && !k.contains("content")
        && !k.contains("fragment")
        && !k.contains("interpolation")
}

/// Wrappers around one argument value (`argument`, a labelled or keyword
/// argument's value, a PHP array element, parentheses).
fn unwrap(mut n: Node) -> Node {
    for _ in 0..4 {
        let k = n.kind();
        let inner = match k {
            "argument"
            | "value_argument"
            | "expression_statement"
            | "array_element_initializer"
            | "parenthesized_expression"
            | "literal_element"
            | "element"
            | "literal"
            | "const"
            | "parens" => n
                .child_by_field_name("value")
                .or_else(|| n.child_by_field_name("expression"))
                .or_else(|| last_named(n)),
            // Zig `&.{…}`, C `&x`: the operand.
            "unary_expression" if text_starts_amp(n) => n.child_by_field_name("argument"),
            _ => None,
        };
        match inner {
            Some(i) if i.id() != n.id() => n = i,
            _ => break,
        }
    }
    n
}

fn text_starts_amp(n: Node) -> bool {
    n.child(0).is_some_and(|c| c.kind() == "&")
}

fn last_named(n: Node) -> Option<Node> {
    let c = n.named_child_count();
    (c > 0).then(|| n.named_child(c as u32 - 1)).flatten()
}

fn named(n: Node) -> Vec<Node> {
    let mut c = n.walk();
    n.named_children(&mut c)
        .filter(|n| !is_comment(*n))
        .collect()
}

/// The argument nodes of a call, in order: an argument list's elements;
/// a curried application's arguments (Nix, Haskell), innermost first; or
/// a command-style call's words after its callee.
pub(super) fn arg_nodes<'t>(n: Node<'t>, callee: Node<'t>) -> Vec<Node<'t>> {
    if let Some(a) = n
        .child_by_field_name("arguments")
        .or_else(|| n.child_by_field_name("args"))
    {
        // zx `` $`ls` ``: the template is the argument.
        if matches!(a.kind(), "template_string" | "command_literal") || is_string(a) {
            return vec![a];
        }
        return named(a);
    }
    if let Some(a) = n.child_by_field_name("argument") {
        let mut v = vec![a];
        let mut cur = n;
        while let Some(p) = cur.parent() {
            if p.kind() == n.kind()
                && p.child_by_field_name("function").map(|f| f.id()) == Some(cur.id())
                && let Some(a) = p.child_by_field_name("argument")
            {
                v.push(a);
                cur = p;
            } else {
                break;
            }
        }
        return v;
    }
    let rest: Vec<Node> = named(n)
        .into_iter()
        .filter(|c| c.id() != callee.id())
        .collect();
    match rest.first().map(|r| r.kind()) {
        Some("arguments" | "argument_list" | "value_arguments") => named(rest[0]),
        // F# `Process.Start("git", "status")`: the tuple is the list.
        Some("tuple_expression") if rest.len() == 1 => named(rest[0]),
        Some("call_suffix") => named(rest[0])
            .into_iter()
            .find(|c| c.kind() == "value_arguments")
            .map(named)
            .unwrap_or_default(),
        _ => rest,
    }
}

/// Elements of a list, array, tuple or vector literal, or of an argv
/// builder call (`arrayOf("du")`, `new String[]{"curl"}`).
fn elements<'t>(n: Node<'t>, src: &[u8]) -> Option<Vec<Node<'t>>> {
    let k = n.kind();
    if k.contains("list")
        || k.contains("array")
        || k.contains("tuple")
        || k.contains("vec_lit")
        || k.contains("collection")
        || k == "initializer_expression"
        || k == "anonymous_struct_initializer"
        || k == "initializer_list"
    {
        // `new String[]{…}` / `new[] {…}`: the initializer holds them.
        if let Some(init) = named(n)
            .into_iter()
            .find(|c| c.kind().contains("initializer"))
        {
            return Some(named(init).into_iter().map(unwrap).collect());
        }
        return Some(named(n).into_iter().map(unwrap).collect());
    }
    if let Some((callee, args)) = builder_call(n, src) {
        let _ = callee;
        return Some(args.into_iter().map(unwrap).collect());
    }
    None
}

/// A call of an argv builder (`PROCESS_ARGV_BUILDERS`), with its
/// arguments.
fn builder_call<'t>(n: Node<'t>, src: &[u8]) -> Option<(Node<'t>, Vec<Node<'t>>)> {
    let k = n.kind();
    if !(super::is_call(k) || k == "apply" || k == "apply_expression") {
        return None;
    }
    let f = super::callee(n)?;
    let t = text(f, src).trim();
    let t = t.strip_prefix("new ").unwrap_or(t).trim();
    let tail = t
        .rsplit(['.', ':', ' '])
        .find(|s| !s.is_empty())
        .unwrap_or(t);
    PROCESS_ARGV_BUILDERS
        .iter()
        .any(|b| *b == t || *b == tail)
        .then(|| (f, arg_nodes(n, f)))
}

/// The leading string elements of a list (at most three), joined as a
/// command line: `["bash", "-c", "docker ps"]` reads `bash -c 'docker
/// ps'`, so the shell's own program is found.
fn joined(elems: &[Node], src: &[u8]) -> Option<String> {
    let mut words = Vec::new();
    for e in elems.iter().take(3) {
        if !is_string(*e) || e.kind() == "command_literal" {
            break;
        }
        let w = literal_text(text(*e, src));
        if w.is_empty() {
            break;
        }
        // Every element after the first is one argument: quote it so the
        // reader keeps it whole.
        if words.is_empty() || !w.contains(char::is_whitespace) {
            words.push(w);
        } else {
            words.push(format!("'{}'", w.replace('\'', "")));
        }
    }
    (!words.is_empty()).then(|| words.join(" "))
}

/// The literal a value is: a string, a backtick command, the leading
/// strings of a list, an argv builder's, or an Erlang/Elixir
/// `{spawn, "cmd"}` tuple's string.
fn value_literal(v: Node, src: &[u8], depth: usize) -> Option<String> {
    if depth > 3 {
        return None;
    }
    let v = unwrap(v);
    let k = v.kind();
    if is_string(v) {
        let t = literal_text(text(v, src));
        return (!t.is_empty()).then_some(t);
    }
    if k == "tuple" || k == "tuple_expression" {
        // `{spawn, "cmd"}`, `{:spawn_executable, "/bin/x"}`: the string.
        return named(v).into_iter().find_map(|e| {
            let e = unwrap(e);
            is_string(e)
                .then(|| literal_text(text(e, src)))
                .filter(|t| !t.is_empty())
        });
    }
    if let Some(elems) = elements(v, src) {
        // A builder of one non-list argument (`shlex.split("ls -l")`,
        // `arrayOf("du")` is a list already).
        if elems.len() == 1 && !is_string(elems[0]) {
            return value_literal(elems[0], src, depth + 1);
        }
        return joined(&elems, src);
    }
    None
}

/// The node a key names: a keyword argument (`executable = "gcc"`), an
/// object or dict entry (`{ cmd: [...] }`), a struct literal field
/// (`exec.Cmd{Path: "/bin/ls"}`) or a Lean structure instance field
/// (`{ cmd := "git" }`), searched a few levels into each argument.
fn keyed<'t>(nodes: &[Node<'t>], keys: &[&str], src: &[u8]) -> Option<Node<'t>> {
    let mut stack: Vec<(Node, usize)> = nodes.iter().map(|n| (*n, 0)).collect();
    stack.reverse();
    while let Some((n, d)) = stack.pop() {
        let parts = named(n);
        if parts.len() >= 2 {
            let key = text(parts[0], src)
                .trim()
                .trim_matches(['"', '\'', ':'])
                .trim_start_matches('.');
            if keys.contains(&key) {
                return parts.last().copied();
            }
        }
        if d < 4 {
            for p in parts.into_iter().rev() {
                stack.push((p, d + 1));
            }
        }
    }
    None
}

/// The program literal of a process API call, and the plain name its
/// program argument (or receiver) is written as, for a later
/// [`FORM_PROGRAM_ASSIGN`] lookup.
pub(super) fn program_of_call(
    language: &str,
    entry: &str,
    n: Node,
    callee: Node,
    ftext: &str,
    src: &[u8],
) -> (Option<String>, String) {
    if language == "powershell" {
        return (powershell_program(n, entry, src), String::new());
    }
    let args = arg_nodes(n, callee);
    let ident = |a: Node| -> Option<String> {
        let a = unwrap(a);
        (a.kind().contains("identifier")
            || a.kind() == "variable_name"
            || a.kind() == "sym_lit")
            .then(|| text(a, src).trim_start_matches('$').to_string())
    };
    match program_arg(language, entry) {
        ProgramArg::Positions(ps) => {
            for &p in ps {
                if let Some(a) = args.get(p)
                    && let Some(l) = value_literal(*a, src, 0)
                {
                    return (Some(l), String::new());
                }
            }
            let first = ps.first().and_then(|p| args.get(*p)).copied();
            let alias = first.and_then(ident).unwrap_or_else(|| {
                // `p.run()` / `p.launch()`: the receiver.
                let recv = ftext.rsplit_once('.').map_or("", |(r, _)| r).trim();
                if recv.chars().all(|c| c.is_alphanumeric() || c == '_') {
                    recv.to_string()
                } else {
                    String::new()
                }
            });
            (None, alias)
        }
        ProgramArg::Key(keys) => (
            keyed(&args, keys, src).and_then(|v| value_literal(v, src, 0)),
            String::new(),
        ),
    }
}

/// A PowerShell command's program: `& "x.exe"`'s command name, the
/// `-FilePath`/`-Command` value, else the first argument that is not a
/// parameter (`Start-Process git`, `Invoke-Expression "ls"`).
fn powershell_program(n: Node, entry: &str, src: &[u8]) -> Option<String> {
    if entry == "&" || entry == "." {
        let name = n.child_by_field_name("command_name")?;
        let lit = super::first_string(name, src, 0)
            .unwrap_or_else(|| literal_text(text(name, src)));
        return (!lit.is_empty() && !lit.starts_with('$')).then_some(lit);
    }
    let elems: Vec<Node> = n
        .child_by_field_name("command_elements")
        .map(named)
        .unwrap_or_default()
        .into_iter()
        .filter(|e| e.kind() != "command_argument_sep")
        .collect();
    let lit = |e: Node| -> Option<String> {
        let t = text(e, src).trim();
        if t.starts_with('$') || t.starts_with('(') {
            return None;
        }
        let l = super::first_string(e, src, 0).unwrap_or_else(|| literal_text(t));
        (!l.is_empty()).then_some(l)
    };
    let mut i = 0;
    while i < elems.len() {
        let e = elems[i];
        if e.kind() == "command_parameter" {
            let p = text(e, src).trim().to_ascii_lowercase();
            if matches!(
                p.as_str(),
                "-filepath" | "-command" | "-path" | "-literalpath"
            ) {
                return elems.get(i + 1).and_then(|v| lit(*v));
            }
            i += 2;
            continue;
        }
        return lit(e);
    }
    None
}

/// Spawn forms that are not a call of a table entry, recorded at `n`.
/// Cheap on every node: each arm tests the node kind first.
pub(super) fn special_forms(
    language: &str,
    n: Node,
    src: &[u8],
    out: &mut Vec<ExternalUse>,
) {
    let k = n.kind();
    match language {
        "perl"
            if matches!(k, "backtick_quoted" | "command_qx_quoted")
                && !in_error(n)
                && !is_cram(src) =>
        {
            out.push(use_at(
                n,
                literal_text(text(n, src)),
                "qx",
                FORM_BACKTICKS,
                "",
            ));
        }
        "perl" if super::is_call(k) => perl_open_pipe(n, src, out),
        "groovy" if super::is_call(k) => groovy_execute(n, src, out),
        "scala" if matches!(k, "postfix_expression" | "field_expression") => {
            scala_operator(n, src, out)
        }
        "bash" if k == "command" => bash_command(n, src, out),
        "powershell" if k == "command" => powershell_command(n, src, out),
        "objc" if k == "message_expression" => {
            objc_message(n, src, out);
            program_assign(language, n, src, out)
        }
        "sql" if k == "word" && text(n, src).eq_ignore_ascii_case("xp_cmdshell") => {
            let prog = n
                .next_named_sibling()
                .filter(|s| s.kind() == "string")
                .map(|s| literal_text(text(s, src)))
                .unwrap_or_default();
            out.push(use_at(n, prog, "xp_cmdshell", FORM_COMMAND, ""));
        }
        "csharp" | "fsharp" | "swift" | "objc" if k.contains("assignment") => {
            program_assign(language, n, src, out)
        }
        "go" if k == "composite_literal" => {
            if let Some(t) = n.child_by_field_name("type")
                && text(t, src).trim() == "exec.Cmd"
                && let Some(body) = n.child_by_field_name("body")
            {
                let prog = keyed(&[body], &["Path"], src)
                    .and_then(|v| value_literal(v, src, 0))
                    .unwrap_or_default();
                out.push(use_at(n, prog, "exec.Cmd", "exec.Cmd", ""));
            }
        }
        _ => {}
    }
}

/// Perl `open(my $fh, "-|", "cmd")`, `open(FH, "cmd |")`,
/// `open(FH, "| cmd")`.
fn perl_open_pipe(n: Node, src: &[u8], out: &mut Vec<ExternalUse>) {
    let Some(f) = super::callee(n) else { return };
    if text(f, src).trim() != "open" {
        return;
    }
    let args = arg_nodes(n, f);
    // `open FH, "…"` without parentheses parses as one list argument.
    let args = if args.len() == 1 {
        elements(args[0], src).unwrap_or(args)
    } else {
        args
    };
    let lit = |i: usize| {
        args.get(i)
            .map(|a| unwrap(*a))
            .filter(|a| is_string(*a))
            .map(|a| literal_text(text(a, src)))
    };
    let prog = match (lit(1), args.len()) {
        (Some(m), l) if l >= 3 && matches!(m.as_str(), "-|" | "|-") => {
            Some(lit(2).unwrap_or_default())
        }
        (Some(m), 2) if m.starts_with('|') || m.ends_with('|') => {
            Some(m.trim_matches(['|', ' ']).to_string())
        }
        _ => None,
    };
    if let Some(p) = prog {
        out.push(use_at(n, p, "open", FORM_OPEN_PIPE, ""));
    }
}

/// Groovy `"ls -l".execute()` and `["git", "status"].execute()`.
fn groovy_execute(n: Node, src: &[u8], out: &mut Vec<ExternalUse>) {
    let t = text(n, src);
    let Some(i) = t.rfind(".execute(") else {
        return;
    };
    let recv = t[..i].trim();
    if t[i..].trim_end().len() > ".execute()".len() + 200 {
        return;
    }
    let prog = if recv.starts_with(['"', '\'']) && recv.ends_with(['"', '\'']) {
        literal_text(recv)
    } else if recv.starts_with('[') && recv.ends_with(']') {
        let first = recv[1..recv.len() - 1]
            .split(',')
            .next()
            .unwrap_or("")
            .trim();
        if first.starts_with(['"', '\'']) {
            literal_text(first)
        } else {
            String::new()
        }
    } else {
        return;
    };
    out.push(use_at(n, prog, "execute", FORM_STRING_EXECUTE, ""));
}

/// Scala `scala.sys.process`: `"ls -l".!`, `Seq("git", "log").!!`,
/// `"make".lazyLines`. Only in a file that imports the package.
fn scala_operator(n: Node, src: &[u8], out: &mut Vec<ExternalUse>) {
    const OPS: &[&str] = &["!", "!!", "!<", "!!<", "lazyLines", "lazyLines_!", "run"];
    let Ok(file) = std::str::from_utf8(src) else {
        return;
    };
    if !file.contains("sys.process") {
        return;
    }
    let parts = named(n);
    let (Some(recv), Some(op)) = (parts.first(), parts.last()) else {
        return;
    };
    if parts.len() < 2 || !OPS.contains(&text(*op, src).trim()) {
        return;
    }
    let recv = unwrap(*recv);
    let prog = if is_string(recv) {
        literal_text(text(recv, src))
    } else if super::is_call(recv.kind())
        && let Some(f) = super::callee(recv)
        && matches!(text(f, src).trim(), "Seq" | "List" | "Process")
    {
        // `Process(…)` is a table call of its own, read at the same site.
        if text(f, src).trim() == "Process" {
            return;
        }
        joined(&arg_nodes(recv, f), src).unwrap_or_default()
    } else {
        return;
    };
    let op = text(*op, src).trim();
    out.push(use_at(n, prog, op, FORM_PROCESS_OPERATOR, ""));
}

/// A Bash command that runs another: a wrapper (`sudo make`, `exec x`,
/// `eval "…"`) or a shell handed a command line (`bash -c "…"`). The
/// record holds the command as written from its name on.
fn bash_command(n: Node, src: &[u8], out: &mut Vec<ExternalUse>) {
    let Some(name) = n.child_by_field_name("name") else {
        return;
    };
    let w = text(name, src).trim();
    let base = w.rsplit('/').next().unwrap_or(w);
    if !COMMAND_WRAPPERS.contains(&base)
        && !SHELL_COMMAND_FLAGS.iter().any(|(s, _)| *s == base)
    {
        return;
    }
    // The words: the name and its arguments, no redirections.
    let mut end = name.end_byte();
    let mut c = n.walk();
    for a in n.children_by_field_name("argument", &mut c) {
        end = a.end_byte();
    }
    let line = std::str::from_utf8(&src[name.start_byte()..end]).unwrap_or("");
    if line.len() > 400 {
        return;
    }
    out.push(use_at(n, line.to_string(), base, FORM_COMMAND, ""));
}

/// A PowerShell command handing a command line to a shell (`cmd /c
/// dir`, `pwsh -Command …`): recorded like a Bash one.
fn powershell_command(n: Node, src: &[u8], out: &mut Vec<ExternalUse>) {
    let Some(name) = n.child_by_field_name("command_name") else {
        return;
    };
    let w = text(name, src).trim();
    let base = w.rsplit(['/', '\\']).next().unwrap_or(w);
    if !SHELL_COMMAND_FLAGS
        .iter()
        .any(|(s, _)| s.eq_ignore_ascii_case(base))
    {
        return;
    }
    let end = n
        .child_by_field_name("command_elements")
        .map_or(name.end_byte(), |e| e.end_byte());
    let line = std::str::from_utf8(&src[name.start_byte()..end]).unwrap_or("");
    if line.len() > 400 {
        return;
    }
    out.push(use_at(n, line.to_string(), base, FORM_COMMAND, ""));
}

/// Objective-C messages of the process table (`[NSTask
/// launchedTaskWithLaunchPath:@"/bin/ls" arguments:@[]]`, `[t launch]`,
/// `[ws launchApplication:@"Safari"]`), which the call walk does not see.
fn objc_message(n: Node, src: &[u8], out: &mut Vec<ExternalUse>) {
    const SELECTORS: &[&str] = &[
        "launchedTaskWithLaunchPath",
        "launchedTaskWithExecutableURL",
        "launchApplication",
        "openApplicationAtURL",
        "launch",
        "launchAndReturnError",
    ];
    let Some(m) = n.child_by_field_name("method") else {
        return;
    };
    let sel = text(m, src).trim();
    if !SELECTORS.contains(&sel) {
        return;
    }
    let recv = n
        .child_by_field_name("receiver")
        .map(|r| text(r, src).trim().to_string())
        .unwrap_or_default();
    let prog = named(n)
        .into_iter()
        .find(|c| is_string(*c))
        .map(|c| literal_text(text(c, src)))
        .or_else(|| {
            named(n)
                .into_iter()
                .find(|c| c.kind() == "message_expression" || super::is_call(c.kind()))
                .and_then(|c| super::first_string(c, src, 0))
        })
        .unwrap_or_default();
    let alias = if recv.chars().all(|c| c.is_alphanumeric() || c == '_') {
        recv.clone()
    } else {
        String::new()
    };
    let symbol = if recv.is_empty() {
        sel.to_string()
    } else {
        format!("{recv}.{sel}")
    };
    let form = if matches!(sel, "launch" | "launchAndReturnError") {
        FORM_LAUNCH_OBJECT
    } else {
        FORM_COMMAND
    };
    out.push(use_at(n, prog, &symbol, form, &alias));
}

/// `x.FileName = "git"`, `{ FileName = "git" }` in an initializer bound
/// to `x`, `p.executableURL = URL(fileURLWithPath: "/usr/bin/git")`,
/// `[t setLaunchPath:@"/bin/ls"]`.
fn program_assign(language: &str, n: Node, src: &[u8], out: &mut Vec<ExternalUse>) {
    let props = PROGRAM_PROPERTIES
        .iter()
        .find(|(l, _)| *l == language)
        .map_or(&[][..], |(_, p)| p);
    let parts = named(n);
    let (Some(left), Some(right)) = (parts.first(), parts.last()) else {
        return;
    };
    if parts.len() < 2 {
        return;
    }
    let (target, prop, value) = if n.kind() == "message_expression" {
        // `[t setLaunchPath:@"/bin/ls"]`.
        let t = text(n, src);
        let Some(p) = props.iter().find(|p| {
            let mut s = String::from("set");
            let mut ch = p.chars();
            if let Some(c0) = ch.next() {
                s.push(c0.to_ascii_uppercase());
                s.push_str(ch.as_str());
            }
            t.contains(&format!("{s}:"))
        }) else {
            return;
        };
        (text(*left, src).trim().to_string(), *p, *right)
    } else {
        let l = text(*left, src).trim();
        let (target, prop) = match l.rsplit_once('.') {
            Some((t, p)) => (t.trim().to_string(), p.trim()),
            None => {
                // An initializer entry: the name it is bound to.
                let mut up = n.parent();
                let mut bound = String::new();
                for _ in 0..6 {
                    let Some(u) = up else { break };
                    if matches!(
                        u.kind(),
                        "variable_declarator"
                            | "property_declaration"
                            | "value_binding_pattern"
                    ) {
                        bound = u
                            .child_by_field_name("name")
                            .or_else(|| u.named_child(0))
                            .map(|x| text(x, src).trim().to_string())
                            .unwrap_or_default();
                        break;
                    }
                    if u.kind().contains("assignment") {
                        bound = u
                            .named_child(0)
                            .map(|x| text(x, src).trim().to_string())
                            .unwrap_or_default();
                        break;
                    }
                    up = u.parent();
                }
                (bound, l)
            }
        };
        (target, prop, *right)
    };
    if !props.contains(&prop) || target.is_empty() {
        return;
    }
    let target = target
        .trim_start_matches("self.")
        .trim_start_matches("this.");
    let prog = value_literal(value, src, 0).or_else(|| {
        // `URL(fileURLWithPath: "/usr/bin/git")`: the call's string.
        super::first_string(value, src, 0)
    });
    if let Some(p) = prog {
        out.push(use_at(n, p, prop, FORM_PROGRAM_ASSIGN, target));
    }
}

/// Bindings of a JavaScript process module's functions the import table
/// does not record, as `require-member` import records (alias = the local
/// name, module = the process module, symbol = the member):
/// `const exec = require('child_process').execSync;`, a destructuring of
/// `require('m')` or `await import('m')` written inside a function, and
/// `const run = util.promisify(cp.exec)` through a name the file binds to
/// a process module. Only process modules, so a bare spawn call names its
/// module and API.
pub(super) fn js_spawn_bindings(language: &str, src: &[u8]) -> Vec<ExternalUse> {
    js_spawn_bindings_and_names(language, src, &[]).0
}

/// [`js_spawn_bindings`], plus each local name bound to a process API
/// with the `table` entry it calls (`sh` → `execSync`, `crossSpawn` →
/// `cross-spawn`), so the extractor reads the program a call of it is
/// handed.
pub(super) fn js_spawn_bindings_and_names(
    language: &str,
    src: &[u8],
    table: &'static [&'static str],
) -> (Vec<ExternalUse>, Vec<(String, &'static str)>) {
    let mut out = Vec::new();
    let mut names: Vec<(String, &'static str)> = Vec::new();
    if !matches!(language, "javascript" | "typescript") {
        return (out, names);
    }
    if !cgg_core::stdlib::JS_SPAWN_MODULES
        .iter()
        .any(|m| super::memmem(src, m.as_bytes()))
    {
        return (out, names);
    }
    let Ok(text) = std::str::from_utf8(src) else {
        return (out, names);
    };
    let is_spawn_module = |m: &str| {
        cgg_core::stdlib::JS_SPAWN_MODULES.contains(&m.trim_start_matches("node:"))
    };
    // `(require|await import)('m')` at the start of `rhs`: the module and
    // what follows the call.
    let module_call = |rhs: &str| -> Option<(String, String)> {
        let rhs = rhs.trim().trim_start_matches('(');
        let rest = rhs
            .strip_prefix("require(")
            .or_else(|| rhs.strip_prefix("await import("))
            .or_else(|| rhs.strip_prefix("import("))?;
        let q = rest
            .chars()
            .next()
            .filter(|c| matches!(c, '\'' | '"' | '`'))?;
        let end = rest[1..].find(q)? + 1;
        let module = rest[1..end].to_string();
        let after = rest[end + 1..].trim_start().strip_prefix(')')?;
        Some((
            module,
            after.trim_start().trim_start_matches(')').to_string(),
        ))
    };
    let ident = |s: &str| -> String {
        s.chars()
            .take_while(|c| c.is_alphanumeric() || *c == '_' || *c == '$')
            .collect()
    };
    let mut modules: Vec<(String, String)> = Vec::new(); // (local, module)
    let mut byte = 0u32;
    let mut lines = Vec::new();
    for (i, raw) in text.split_inclusive('\n').enumerate() {
        lines.push((i as u32 + 1, byte, raw.trim()));
        byte += raw.len() as u32;
    }
    let record = |out: &mut Vec<ExternalUse>,
                  line: u32,
                  at: u32,
                  alias: &str,
                  module: &str,
                  member: &str| {
        out.push(ExternalUse {
            kind: ExternalUseKind::Import,
            module: module.to_string(),
            symbol: member.to_string(),
            alias: alias.to_string(),
            form: "require-member".to_string(),
            site_line: line,
            site_byte: at,
        });
    };
    for &(line, at, l) in &lines {
        let Some(rest) = ["const ", "let ", "var "]
            .iter()
            .find_map(|k| l.strip_prefix(k))
        else {
            // `import * as cp from 'child_process'`, `import cp from …`.
            if let Some(r) = l.strip_prefix("import ")
                && let Some((names, m)) = r.split_once(" from ")
            {
                let m = m.trim().trim_end_matches(';').trim_matches(['\'', '"']);
                let local = names.trim().trim_start_matches("* as ").trim();
                if is_spawn_module(m) && !local.is_empty() && !local.starts_with('{') {
                    modules.push((ident(local), m.to_string()));
                }
            }
            continue;
        };
        let Some((lhs, rhs)) = rest.split_once('=') else {
            continue;
        };
        let lhs = lhs.trim();
        if let Some((module, after)) = module_call(rhs) {
            if !is_spawn_module(&module) {
                continue;
            }
            if let Some(list) = lhs.strip_prefix('{').and_then(|x| x.strip_suffix('}')) {
                for item in list.split(',') {
                    let (member, local) = match item.split_once(':') {
                        Some((a, b)) => (a.trim(), b.trim()),
                        None => (item.trim(), item.trim()),
                    };
                    let (member, local) = (ident(member), ident(local));
                    if !member.is_empty() && !local.is_empty() {
                        record(&mut out, line, at, &local, &module, &member);
                    }
                }
            } else if let Some(member) = after.strip_prefix('.') {
                let (member, local) = (ident(member), ident(lhs));
                if !member.is_empty() && !local.is_empty() {
                    record(&mut out, line, at, &local, &module, &member);
                }
            } else if after.is_empty() || after.starts_with(';') {
                let local = ident(lhs);
                if !local.is_empty() {
                    modules.push((local, module));
                }
            }
            continue;
        }
        // `const run = util.promisify(cp.exec)`.
        let r = rhs.trim();
        let Some(arg) = r
            .strip_prefix("util.promisify(")
            .or_else(|| r.strip_prefix("promisify("))
        else {
            continue;
        };
        let Some((head, member)) = arg.split_once('.') else {
            continue;
        };
        let (head, member, local) = (ident(head.trim()), ident(member), ident(lhs));
        if let Some((_, m)) = modules.iter().find(|(n, _)| *n == head)
            && !member.is_empty()
            && !local.is_empty()
        {
            let m = m.clone();
            record(&mut out, line, at, &local, &m, &member);
        }
    }
    for u in &out {
        let base = u.module.trim_start_matches("node:");
        let full = format!("{base}.{}", u.symbol);
        if let Some(e) = table.iter().find(|e| **e == full || **e == u.symbol) {
            names.push((u.alias.clone(), *e));
        }
    }
    for (local, m) in &modules {
        let base = m.trim_start_matches("node:");
        if cgg_core::stdlib::JS_CALLABLE_SPAWN_MODULES.contains(&base)
            && let Some(e) = table.iter().find(|e| **e == base)
        {
            names.push((local.clone(), *e));
        }
    }
    (out, names)
}

/// Python `from m import f as g` lines whose `m.f` is a process API:
/// `(g, entry)`, so the extractor reads `g(…)`'s program as the API's.
pub(super) fn python_renamed_apis(
    src: &[u8],
    table: &'static [&'static str],
) -> Vec<(String, &'static str)> {
    let mut out = Vec::new();
    if !super::memmem(src, b" as ") {
        return out;
    }
    let Ok(text) = std::str::from_utf8(src) else {
        return out;
    };
    for line in text.lines() {
        let Some(rest) = line.trim().strip_prefix("from ") else {
            continue;
        };
        let Some((module, names)) = rest.split_once(" import ") else {
            continue;
        };
        for item in names.trim_matches(['(', ')', ' ']).split(',') {
            let Some((a, b)) = item.split_once(" as ") else {
                continue;
            };
            let entry = format!("{}.{}", module.trim(), a.trim());
            if let Some(e) = table.iter().find(|e| **e == entry) {
                out.push((b.trim().to_string(), *e));
            }
        }
    }
    out
}

/// Process forms of languages whose grammar gives them no call node:
/// Terraform's `provisioner "local-exec" { command = "…" }` and `data
/// "external" { program = ["…", …] }`, and SystemVerilog's `$system("…")`.
pub(super) fn scan_process_lines(language: &str, src: &[u8]) -> Vec<ExternalUse> {
    let mut out = Vec::new();
    let needle: &[u8] = match language {
        "hcl" => b"local-exec",
        "verilog" => b"$system",
        _ => return out,
    };
    let external = language == "hcl" && super::memmem(src, b"\"external\"");
    if !super::memmem(src, needle) && !external {
        return out;
    }
    let Ok(text) = std::str::from_utf8(src) else {
        return out;
    };
    let quoted_first = |s: &str| -> Option<String> {
        let i = s.find('"')?;
        let rest = &s[i + 1..];
        let j = rest.find('"')?;
        Some(rest[..j].to_string())
    };
    let mut pending: Option<&str> = None;
    let mut heredoc: Option<&str> = None;
    let mut byte = 0u32;
    for (i, raw) in text.split_inclusive('\n').enumerate() {
        let at = byte;
        byte += raw.len() as u32;
        let line = raw.trim();
        let line_no = i as u32 + 1;
        let lead = (raw.len() - raw.trim_start().len()) as u32;
        let mut push = |prog: String, symbol: &str| {
            // A command built from interpolation names no program.
            let prog = if prog.starts_with("${") || prog.starts_with('$') {
                String::new()
            } else {
                prog
            };
            out.push(ExternalUse {
                kind: ExternalUseKind::ProcessSpawn,
                module: prog,
                symbol: symbol.to_string(),
                alias: String::new(),
                form: FORM_COMMAND.to_string(),
                site_line: line_no,
                site_byte: at + lead,
            });
        };
        match language {
            "hcl" => {
                if let Some(p) = heredoc.take() {
                    // The first line of a `command = <<EOT` heredoc.
                    if line.is_empty() {
                        heredoc = Some(p);
                    } else {
                        push(line.to_string(), p);
                    }
                } else if line.starts_with("provisioner")
                    && line.contains("\"local-exec\"")
                {
                    pending = Some("local-exec");
                } else if line.starts_with("data") && line.contains("\"external\"") {
                    pending = Some("external");
                } else if let Some(p) = pending {
                    let key = if p == "local-exec" {
                        "command"
                    } else {
                        "program"
                    };
                    if let Some(rest) = line.strip_prefix(key)
                        && rest.trim_start().starts_with('=')
                    {
                        let v = rest.trim_start()[1..].trim_start();
                        pending = None;
                        if v.starts_with("<<") {
                            heredoc = Some(p);
                        } else {
                            push(quoted_first(v).unwrap_or_default(), p);
                        }
                    }
                }
            }
            _ => {
                if let Some(i) = line.find("$system") {
                    let rest = line[i + 7..].trim_start();
                    if let Some(args) = rest.strip_prefix('(') {
                        let prog = args
                            .trim_start()
                            .starts_with('"')
                            .then(|| quoted_first(rest))
                            .flatten()
                            .unwrap_or_default();
                        push(prog, "$system");
                    }
                }
            }
        }
    }
    out
}

/// Inside a parse error: text the grammar could not read as code (prose
/// in a file the detector took for Perl, a cram test's transcript), where
/// a backtick is markup, not a command.
pub(super) fn in_error(n: Node) -> bool {
    let mut p = n.parent();
    let mut depth = 0;
    while let Some(x) = p {
        if x.is_error() {
            return true;
        }
        depth += 1;
        if depth > 64 {
            break;
        }
        p = x.parent();
    }
    false
}

/// A cram test transcript (`  $ dune build` command lines between prose)
/// rather than Perl: it has prompt lines and no `use`/`sub` statement (prose
/// may have a line starting with `use`).
pub(crate) fn is_cram(src: &[u8]) -> bool {
    if !super::memmem(src, b"\n  $ ") && !src.starts_with(b"  $ ") {
        return false;
    }
    let Ok(text) = std::str::from_utf8(src) else {
        return false;
    };
    !text.lines().any(|l| {
        let l = l.trim_start();
        l.starts_with("sub ") && l.contains('{')
            || (l.starts_with("use ") || l.starts_with("package "))
                && l.contains([';', '{'])
    })
}
