//! Shell database clients (Bash) and PowerShell database commands.
//!
//! A Bash command running a client the rows name (`psql`, `mysql`,
//! `sqlite3`, …) is a call of it, directly or behind a wrapper
//! (`sudo -u postgres psql`, `docker exec -i db psql`, `kubectl exec … --
//! psql`): its SQL is the flag argument the client reads a statement from
//! (`psql -c`, `mysql -e`, `sqlcmd -Q`, `clickhouse-client --query`, the
//! second operand of `sqlite3 db "…"`, `bq query "…"`), else a here-document
//! or here-string fed to it, else the string an `echo`/`printf` pipes into
//! it; a script file it runs (`psql -f f.sql`, `mysql < f.sql`) is labelled
//! with no text. A PowerShell command (`Invoke-Sqlcmd`, `Invoke-DbaQuery`,
//! `Invoke-SqliteQuery`) passes its text under `-Query`; ADO.NET commands
//! are constructed (`New-Object …SqlCommand("…", $c)`, `[…]::new(…)`) or
//! given `.CommandText`.

use cgg_core::stdlib::SqlTextApi;
use tree_sitter::Node;

use super::super::{Built, Cx, text};
use super::{
    LangCall, concat, descendants, formatted, named, var_name, variable, with_holes,
};

/// Commands that run the command after them.
const WRAPPERS: &[&str] = &[
    "sudo",
    "doas",
    "env",
    "exec",
    "time",
    "nice",
    "nohup",
    "command",
    "docker",
    "podman",
    "kubectl",
    "oc",
    "docker-compose",
    "su",
    "runuser",
    "chpst",
    "gosu",
    "su-exec",
    "timeout",
    "xargs",
];

/// The row callee `name` spells, if any (PowerShell ignores case).
fn row_callee(
    apis: &[&'static SqlTextApi],
    name: &str,
    fold: bool,
) -> Option<&'static str> {
    apis.iter()
        .flat_map(|a| a.calls.iter())
        .map(|c| c.callee)
        .find(|c| {
            if fold {
                c.eq_ignore_ascii_case(name)
            } else {
                *c == name
            }
        })
}

fn base(word: &str) -> &str {
    let w = word.trim().trim_matches(['"', '\'']);
    w.rsplit('/').next().unwrap_or(w)
}

/// What a client reads its SQL from, among its arguments.
enum Source<'t> {
    Text(Node<'t>),
    File,
    None,
}

/// A word's text as a flag (`-c`, `--command=`), or `""` for a value.
fn word(n: Node, src: &[u8]) -> String {
    match n.kind() {
        "word" => text(n, src).to_string(),
        "concatenation" => n
            .named_child(0)
            .filter(|c| c.kind() == "word")
            .map(|c| text(c, src).to_string())
            .unwrap_or_default(),
        _ => String::new(),
    }
}

/// The value attached to a flag in one word: `-c"…"`, `--command="…"`,
/// `--command=SELECT`.
fn attached<'t>(n: Node<'t>) -> Option<Node<'t>> {
    (n.kind() == "concatenation" && n.named_child_count() == 2)
        .then(|| n.named_child(1))
        .flatten()
}

/// Read a client's arguments.
fn client_source<'t>(client: &str, args: &[Node<'t>], src: &[u8]) -> Source<'t> {
    // (flags taking the statement, flags taking a script file)
    let (text_flags, file_flags): (&[&str], &[&str]) = match client {
        "psql" => (&["-c", "--command"], &["-f", "--file"]),
        "mysql" | "mariadb" => (&["-e", "--execute"], &[]),
        "sqlcmd" => (&["-Q", "-q"], &["-i"]),
        "clickhouse-client" | "clickhouse" => (&["--query", "-q"], &["--queries-file"]),
        "duckdb" => (&["-c", "-cmd"], &["-f"]),
        "sqlite3" => (&["-cmd"], &[]),
        _ => (&[], &[]),
    };
    let mut positional = Vec::new();
    let mut i = 0;
    while i < args.len() {
        let a = args[i];
        let w = word(a, src);
        if w.starts_with('-') {
            for f in text_flags {
                if w == *f && a.kind() == "concatenation" {
                    if let Some(v) = attached(a) {
                        return Source::Text(v);
                    }
                } else if w == *f {
                    if let Some(v) = args.get(i + 1) {
                        return Source::Text(*v);
                    }
                } else if (w.starts_with(&format!("{f}="))
                    || f.len() == 2 && w.starts_with(f))
                    && let Some(v) = attached(a)
                {
                    return Source::Text(v);
                }
            }
            for f in file_flags {
                if w == *f
                    || w.starts_with(&format!("{f}="))
                    || f.len() == 2 && w.starts_with(f)
                {
                    return Source::File;
                }
            }
            i += 1;
            continue;
        }
        positional.push(a);
        i += 1;
    }
    match client {
        // `sqlite3 db "SQL"`, `duckdb db "SQL"`.
        "sqlite3" | "duckdb" => {
            positional.get(1).map_or(Source::None, |n| Source::Text(*n))
        }
        // `bq query [flags] "SQL"`.
        "bq" => match positional.first() {
            Some(p) if text(*p, src) == "query" => {
                positional.get(1).map_or(Source::None, |n| Source::Text(*n))
            }
            _ => Source::None,
        },
        _ => Source::None,
    }
}

/// A Bash command running a database client.
pub(super) fn bash_call<'t>(
    node: Node<'t>,
    src: &[u8],
    apis: &[&'static SqlTextApi],
) -> Option<LangCall<'t>> {
    if node.kind() != "command" {
        return None;
    }
    let name = node.child_by_field_name("name")?;
    let mut c = node.walk();
    let args: Vec<Node> = node.children_by_field_name("argument", &mut c).collect();
    let first = base(text(name, src));
    // The client and the arguments it is handed.
    let (client, rest) = match row_callee(apis, first, false) {
        Some(cl) => (cl, &args[..]),
        None if WRAPPERS.contains(&first) => {
            let at = args.iter().position(|a| {
                matches!(a.kind(), "word")
                    && row_callee(apis, base(text(*a, src)), false).is_some()
            })?;
            (
                row_callee(apis, base(text(args[at], src)), false)?,
                &args[at + 1..],
            )
        }
        None => return None,
    };
    // `clickhouse client …` / `clickhouse local …`.
    let rest = if client == "clickhouse" {
        match rest.first() {
            Some(s) if matches!(text(*s, src), "client" | "local") => &rest[1..],
            _ => return None,
        }
    } else {
        rest
    };
    let mut call = LangCall::new(client, "", node);
    if client != first {
        call.claim = Some(text(name, src).trim().to_string());
    }
    match client_source(client, rest, src) {
        Source::Text(n) => return Some(call.positional([n])),
        Source::File => {
            call.script_file = true;
            return Some(call);
        }
        Source::None => {}
    }
    // `bq` needs `query`; the others read standard input.
    if client == "bq" && rest.first().is_none_or(|p| text(*p, src) != "query") {
        return None;
    }
    // `psql <<< "…"`.
    let mut cur = node.walk();
    for r in node.children_by_field_name("redirect", &mut cur) {
        if r.kind() == "herestring_redirect"
            && let Some(s) = r.named_child(0)
        {
            return Some(call.positional([s]));
        }
    }
    // `psql <<SQL … SQL`, `mysql < f.sql`.
    if let Some(p) = node.parent()
        && p.kind() == "redirected_statement"
    {
        let mut cur = p.walk();
        for r in p.children_by_field_name("redirect", &mut cur) {
            match r.kind() {
                "heredoc_redirect" => {
                    if let Some(b) =
                        named(r).into_iter().find(|x| x.kind() == "heredoc_body")
                    {
                        return Some(call.positional([b]));
                    }
                }
                "herestring_redirect" => {
                    if let Some(s) = r.named_child(0) {
                        return Some(call.positional([s]));
                    }
                }
                "file_redirect" if text(r, src).trim_start().starts_with('<') => {
                    let dest = r.child_by_field_name("destination").map(|d| text(d, src));
                    if dest.is_some_and(|d| !d.starts_with("/dev/")) {
                        call.script_file = true;
                        return Some(call);
                    }
                }
                _ => {}
            }
        }
    }
    // `echo "SELECT …" | psql`.
    if let Some(p) = node.parent()
        && p.kind() == "pipeline"
    {
        let cmds = named(p);
        let me = cmds.iter().position(|x| x.id() == node.id())?;
        let prev = *cmds.get(me.checked_sub(1)?)?;
        if prev.kind() == "command"
            && let Some(n) = prev.child_by_field_name("name")
            && matches!(text(n, src), "echo" | "printf")
        {
            let mut cur = prev.walk();
            let s = prev
                .children_by_field_name("argument", &mut cur)
                .find(|a| !text(*a, src).starts_with('-'))?;
            return Some(call.positional([s]));
        }
    }
    None
}

/// Client meta-command lines in fed-in text (`\set x 1`, `.mode csv`):
/// not SQL, dropped so the statement after them reads.
fn drop_meta_lines(t: &str) -> String {
    t.lines()
        .filter(|l| {
            let l = l.trim_start();
            !(l.starts_with('\\') || l.starts_with('.'))
        })
        .collect::<Vec<_>>()
        .join("\n")
}

/// Kinds that are expansions in Bash text.
const BASH_HOLES: &[&str] = &[
    "simple_expansion",
    "expansion",
    "command_substitution",
    "arithmetic_expansion",
];

pub(super) fn eval_bash(cx: &Cx, n: Node, site: usize, depth: u8) -> Option<Built> {
    let src = cx.src;
    match n.kind() {
        // `"… $X …"`: a variable is read through its assignment.
        "string" => {
            let (from, to) = (
                n.start_byte() + 1,
                n.end_byte().saturating_sub(1).max(n.start_byte() + 1),
            );
            let mut out = Built::default();
            let mut at = from;
            for ch in named(n) {
                if ch.start_byte() < at || ch.end_byte() > to {
                    continue;
                }
                let gap = String::from_utf8_lossy(&src[at..ch.start_byte()]).into_owned();
                out = out.join(Built {
                    text: gap,
                    ..Default::default()
                });
                let part = match ch.kind() {
                    "simple_expansion" | "expansion" => eval_bash(cx, ch, site, depth)
                        .unwrap_or_else(|| Built::hole(false)),
                    k if BASH_HOLES.contains(&k) => {
                        Built::hole(super::names_param(cx, ch, site))
                    }
                    _ => Built {
                        text: text(ch, src).to_string(),
                        ..Default::default()
                    },
                };
                out = out.join(part);
                at = ch.end_byte();
            }
            if at < to {
                out = out.join(Built {
                    text: String::from_utf8_lossy(&src[at..to]).into_owned(),
                    ..Default::default()
                });
            }
            Some(out)
        }
        "raw_string" => Some(Built {
            text: text(n, src).trim_matches('\'').to_string(),
            ..Default::default()
        }),
        "ansi_c_string" => Some(Built {
            text: text(n, src)
                .trim_start_matches('$')
                .trim_matches('\'')
                .to_string(),
            ..Default::default()
        }),
        "word" | "number" => Some(Built {
            text: text(n, src).to_string(),
            ..Default::default()
        }),
        "heredoc_body" => {
            let mut b = with_holes(cx, n, n.start_byte(), n.end_byte(), BASH_HOLES, site);
            b.text = drop_meta_lines(&b.text);
            Some(b)
        }
        "concatenation" => Some(concat(cx, named(n), site, depth)),
        "simple_expansion" | "expansion" => {
            let v = descendants(n, 8).into_iter().find(|x| {
                matches!(x.kind(), "variable_name" | "special_variable_name")
            })?;
            variable(cx, &var_name("bash", text(v, src)), n, site, depth)
        }
        "command_substitution" => Some(Built::hole(super::names_param(cx, n, site))),
        _ => None,
    }
}

// ---------------------------------------------------------------- PowerShell

/// Single-child expression wrappers PowerShell's grammar nests.
fn ps_peel(mut n: Node) -> Node {
    for _ in 0..24 {
        let k = n.kind();
        let wrapper = k.ends_with("_expression")
            || k.ends_with("argument_expression")
            || matches!(
                k,
                "pipeline"
                    | "pipeline_chain"
                    | "string_literal"
                    | "argument_expression_list"
            );
        if wrapper
            && n.named_child_count() == 1
            && !matches!(k, "parenthesized_expression" | "sub_expression")
            && let Some(c) = n.named_child(0)
        {
            n = c;
            continue;
        }
        break;
    }
    n
}

/// A PowerShell database command, ADO.NET construction or `CommandText`
/// assignment.
pub(super) fn powershell_call<'t>(
    node: Node<'t>,
    src: &[u8],
    apis: &[&'static SqlTextApi],
) -> Option<LangCall<'t>> {
    match node.kind() {
        "command" => {
            let name = node.child_by_field_name("command_name")?;
            let name = text(name, src).trim();
            let elems = node
                .child_by_field_name("command_elements")
                .map(named)
                .unwrap_or_default()
                .into_iter()
                .filter(|e| e.kind() != "command_argument_sep")
                .collect::<Vec<_>>();
            if name.eq_ignore_ascii_case("New-Object") {
                // `New-Object [-TypeName] T(args)` / `-ArgumentList a, b`.
                let ty = elems
                    .iter()
                    .find(|e| e.kind() == "generic_token")
                    .map(|t| text(*t, src))?;
                let last = ty.rsplit('.').next().unwrap_or(ty);
                let callee = row_callee(apis, last, true)?;
                let args: Vec<Node> =
                    match elems.iter().find(|e| e.kind() == "argument_list") {
                        Some(l) => descendants(*l, 64)
                            .into_iter()
                            .filter(|x| x.kind() == "argument_expression")
                            .collect(),
                        None => {
                            let at = elems.iter().position(|e| {
                                e.kind() == "command_parameter"
                                    && text(*e, src).eq_ignore_ascii_case("-ArgumentList")
                            })?;
                            let v = ps_peel(*elems.get(at + 1)?);
                            if v.kind() == "array_literal_expression" {
                                named(v)
                            } else {
                                vec![v]
                            }
                        }
                    };
                let mut c = LangCall::new(callee, "", node).positional(args);
                c.construct = true;
                c.claim = Some(name.to_string());
                return Some(c);
            }
            let callee = row_callee(apis, name, true)?;
            let mut c = LangCall::new(callee, "", node);
            if callee != name {
                c.claim = Some(name.to_string());
            }
            let mut i = 0;
            while i < elems.len() {
                let e = elems[i];
                if e.kind() == "command_parameter" {
                    let p = text(e, src)
                        .trim_start_matches('-')
                        .trim_end_matches(':')
                        .to_ascii_lowercase();
                    if p == "inputfile" {
                        c.script_file = true;
                        return Some(c);
                    }
                    if let Some(v) = elems.get(i + 1)
                        && v.kind() != "command_parameter"
                    {
                        c.args.push((Some(p), *v));
                        i += 2;
                        continue;
                    }
                    i += 1;
                    continue;
                }
                c.args.push((None, e));
                i += 1;
            }
            Some(c)
        }
        // `[System.Data.SqlClient.SqlCommand]::new("…", $c)`.
        "invokation_expression" => {
            let kids = named(node);
            let ty = kids.iter().find(|k| k.kind() == "type_literal")?;
            let member = kids.iter().find(|k| k.kind() == "member_name")?;
            if !text(*member, src).eq_ignore_ascii_case("new") {
                return None;
            }
            let ty = text(*ty, src).trim_matches(['[', ']']);
            let callee = row_callee(apis, ty.rsplit('.').next().unwrap_or(ty), true)?;
            let args = kids
                .iter()
                .find(|k| k.kind() == "argument_list")
                .map(|l| {
                    descendants(*l, 64)
                        .into_iter()
                        .filter(|x| x.kind() == "argument_expression")
                        .collect::<Vec<_>>()
                })
                .unwrap_or_default();
            let mut c = LangCall::new(callee, "", node).positional(args);
            c.construct = true;
            Some(c)
        }
        // `$cmd.CommandText = "…"`.
        "assignment_expression" => {
            let l = named(node)
                .into_iter()
                .find(|n| n.kind() == "left_assignment_expression")?;
            let lt = text(l, src).trim();
            let (recv, member) = lt.rsplit_once('.')?;
            let callee = row_callee(apis, member.trim(), true)?;
            let v = node.child_by_field_name("value")?;
            Some(LangCall::new(callee, recv, node).positional([v]))
        }
        _ => None,
    }
}

/// A PowerShell expandable string's backtick escapes decoded: `` `n ``
/// and `` `r `` are line breaks (a `--` comment in the SQL text ends at
/// one), `` `t `` a space, `` `x `` the character itself.
fn backtick_escapes(t: &str) -> String {
    if !t.contains('`') {
        return t.to_string();
    }
    let mut out = String::with_capacity(t.len());
    let mut it = t.chars();
    while let Some(c) = it.next() {
        if c != '`' {
            out.push(c);
            continue;
        }
        match it.next() {
            Some('n' | 'r') => out.push('\n'),
            Some('t') => out.push(' '),
            Some(o) => out.push(o),
            None => out.push('`'),
        }
    }
    out
}

pub(super) fn eval_powershell(cx: &Cx, n: Node, site: usize, depth: u8) -> Option<Built> {
    let src = cx.src;
    let n = ps_peel(n);
    match n.kind() {
        "expandable_string_literal" | "expandable_here_string_literal" => {
            let t = text(n, src);
            let (open, close) = if t.starts_with('@') { (3, 3) } else { (1, 1) };
            let from = (n.start_byte() + open).min(n.end_byte());
            let to = n.end_byte().saturating_sub(close).max(from);
            let mut b =
                with_holes(cx, n, from, to, &["variable", "sub_expression"], site);
            b.text = backtick_escapes(&b.text);
            Some(b)
        }
        "verbatim_string_characters" | "verbatim_here_string_characters" => {
            let t = text(n, src);
            let t = t
                .strip_prefix("@'")
                .and_then(|t| t.strip_suffix("'@"))
                .unwrap_or(t);
            Some(Built {
                text: t.trim_matches('\'').to_string(),
                ..Default::default()
            })
        }
        "parenthesized_expression" => {
            let inner = named(n).into_iter().next()?;
            eval_powershell(cx, inner, site, depth)
        }
        "additive_expression" | "additive_argument_expression" => {
            let kids = named(n);
            if kids.len() == 2 && text(n, src).contains('+') {
                Some(concat(cx, kids, site, depth))
            } else {
                None
            }
        }
        // `"… {0}" -f $x`.
        "format_expression" | "format_argument_expression" => {
            let kids = named(n);
            let op = kids.iter().position(|k| k.kind() == "format_operator")?;
            let left = *kids.get(op.checked_sub(1)?)?;
            formatted(cx, left, &kids[op + 1..], site, depth)
        }
        "variable" => variable(cx, &var_name("powershell", text(n, src)), n, site, depth),
        "generic_token" => Some(Built {
            text: text(n, src).to_string(),
            ..Default::default()
        }),
        _ => None,
    }
}
