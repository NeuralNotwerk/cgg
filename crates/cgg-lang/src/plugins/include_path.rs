//! The file an include statement names when its path starts with a
//! variable or an expression: Bash `source "$DIR/x.sh"`, PowerShell
//! `. "$PSScriptRoot\x.ps1"`, R `source(file.path(d, "x.R"))`.
//!
//! An expression that is the including file's own directory
//! (`$(dirname "$0")`, `${BASH_SOURCE%/*}`, `$PSScriptRoot`, a variable
//! assigned one of these) gives a path relative to that file
//! ([`OWN_DIR_KIND`]). Any other leading variable gives only the literal
//! path after it ([`DYNAMIC_DIR_KIND`]), which the resolver matches as a
//! guess.

use std::collections::HashMap;

/// An include read relative to the including file's own directory.
pub const OWN_DIR_KIND: &str = "source-own-dir";
/// An include whose directory is unknown: `path` is what follows it.
pub const DYNAMIC_DIR_KIND: &str = "source-dynamic-dir";

/// Every file of a directory a name pattern matches (`lib/*.sh`), the
/// directory as in [`OWN_DIR_KIND`].
pub const OWN_DIR_GLOB_KIND: &str = "source-own-dir-glob";
/// The same with the directory as in [`DYNAMIC_DIR_KIND`].
pub const DYNAMIC_DIR_GLOB_KIND: &str = "source-dynamic-dir-glob";

/// A place relative to the including file.
#[derive(Clone, Debug, PartialEq)]
enum Place {
    /// The including file itself (`$0`).
    File,
    /// A path from its directory, `..` first.
    Dir(Vec<String>),
}

impl Place {
    fn parent(self) -> Place {
        match self {
            Place::File => Place::Dir(Vec::new()),
            Place::Dir(mut d) => {
                push_segment(&mut d, "..");
                Place::Dir(d)
            }
        }
    }

    /// `self` followed by the literal `rest` (`/lib/x.sh`).
    fn join(self, rest: &str) -> Option<Place> {
        let rest = rest.trim();
        if rest.is_empty() {
            return Some(self);
        }
        let Place::Dir(mut d) = self else { return None };
        if !rest.starts_with('/') || !is_literal(rest) {
            return None;
        }
        for s in rest.split('/') {
            push_segment(&mut d, s);
        }
        Some(Place::Dir(d))
    }

    /// The path, `./` first when it names no parent directory.
    fn path(self) -> Option<String> {
        match self {
            Place::Dir(d) if d.last().is_some_and(|l| l != "..") => {
                let p = d.join("/");
                Some(if p.starts_with("..") {
                    p
                } else {
                    format!("./{p}")
                })
            }
            _ => None,
        }
    }
}

fn push_segment(d: &mut Vec<String>, s: &str) {
    match s {
        "" | "." => {}
        ".." if d.last().is_some_and(|l| l != "..") => {
            d.pop();
        }
        _ => d.push(s.to_string()),
    }
}

/// No expansion, glob or quoting left.
fn is_literal(s: &str) -> bool {
    !s.contains(['$', '`', '*', '?', '(', ')', '{', '}', '\\', '|', ';', '\n'])
}

/// The variables a file assigns, each with every value written for it.
pub(super) type Assigned = HashMap<String, Vec<String>>;

/// Longest nesting of variables and command substitutions followed.
const MAX_DEPTH: u8 = 6;

/// What a Bash `source` argument names: the import kind and path, or
/// `None` for one with no expansion or no literal file name.
pub(super) fn bash(arg: &str, vars: &Assigned) -> Option<(&'static str, String)> {
    if let Some(glob) = bash_glob(arg, vars) {
        return Some(glob);
    }
    if !arg.contains(['$', '`']) {
        return None;
    }
    if let Some(p) = bash_place(arg, vars, MAX_DEPTH).and_then(Place::path) {
        return Some((OWN_DIR_KIND, p));
    }
    dynamic(&unquoted(arg))
}

/// A `source` of a loop over a file pattern: only the last segment may
/// hold `*`, and it must hold some literal text beside it.
fn bash_glob(arg: &str, vars: &Assigned) -> Option<(&'static str, String)> {
    let e = unquoted(arg);
    let (dir, pattern) = e.rsplit_once('/')?;
    if !pattern.contains('*')
        || dir.contains('*') && !dir.contains('$')
        || !is_literal(&pattern.replace('*', ""))
        || !pattern.chars().any(char::is_alphanumeric)
        || dir.is_empty()
    {
        return None;
    }
    // The directory is read as that of a file with a plain name.
    let (kind, path) = bash(&format!("{dir}/_"), vars)
        .or_else(|| is_literal(dir).then(|| (DYNAMIC_DIR_KIND, format!("{dir}/_"))))?;
    let dir = path.strip_suffix('_')?;
    let kind = if kind == OWN_DIR_KIND {
        OWN_DIR_GLOB_KIND
    } else {
        DYNAMIC_DIR_GLOB_KIND
    };
    Some((kind, format!("{dir}{pattern}")))
}

/// The literal path after the last expansion of `arg`.
fn dynamic(arg: &str) -> Option<(&'static str, String)> {
    let at = arg.rfind(['$', '`', '}', ')'])?;
    let tail = &arg[at..];
    let rest = &tail[tail.find('/')?..];
    if !is_literal(rest) || rest.ends_with('/') || rest.contains(char::is_whitespace) {
        return None;
    }
    let mut d = Vec::new();
    for s in rest.split('/').filter(|s| *s != "..") {
        push_segment(&mut d, s);
    }
    (!d.is_empty()).then(|| (DYNAMIC_DIR_KIND, d.join("/")))
}

fn unquoted(s: &str) -> String {
    s.chars().filter(|c| !matches!(c, '"' | '\'')).collect()
}

fn bash_place(expr: &str, vars: &Assigned, depth: u8) -> Option<Place> {
    let depth = depth.checked_sub(1)?;
    let e = unquoted(expr);
    let e = e.trim();
    if let Some(inner) = e.strip_prefix("$(") {
        let end = closing(inner, '(', ')')?;
        return bash_command(&inner[..end], vars, depth)?.join(&inner[end + 1..]);
    }
    if let Some(inner) = e.strip_prefix('`') {
        let end = inner.find('`')?;
        return bash_command(&inner[..end], vars, depth)?.join(&inner[end + 1..]);
    }
    if let Some(inner) = e.strip_prefix("${") {
        let end = closing(inner, '{', '}')?;
        return bash_parameter(&inner[..end], vars, depth)?.join(&inner[end + 1..]);
    }
    let rest = e.strip_prefix('$')?;
    let end = if rest.starts_with('0') {
        1
    } else {
        rest.find(|c: char| !c.is_alphanumeric() && c != '_')
            .unwrap_or(rest.len())
    };
    bash_parameter(&rest[..end], vars, depth)?.join(&rest[end..])
}

/// The index of the bracket closing the one before `s`.
fn closing(s: &str, open: char, close: char) -> Option<usize> {
    let mut depth = 0usize;
    for (i, c) in s.char_indices() {
        if c == open {
            depth += 1;
        } else if c == close {
            if depth == 0 {
                return Some(i);
            }
            depth -= 1;
        }
    }
    None
}

/// `${…}` / `$name`, without its sigil and braces.
fn bash_parameter(p: &str, vars: &Assigned, depth: u8) -> Option<Place> {
    const SELF: &[&str] = &[
        "0",
        "BASH_SOURCE",
        "BASH_SOURCE[0]",
        "BATS_TEST_FILENAME",
        "(%):-%x",
        "(%):-%N",
    ];
    if p == "BATS_TEST_DIRNAME" {
        return Some(Place::Dir(Vec::new()));
    }
    if SELF.contains(&p) {
        return Some(Place::File);
    }
    if let Some(file) = p.strip_suffix("%/*") {
        return SELF.contains(&file).then(|| Place::Dir(Vec::new()));
    }
    if p == "0:A:h" || p == "0:a:h" || p == "0:h" {
        return Some(Place::Dir(Vec::new()));
    }
    // `${DIR:-$(dirname "$0")}`: the default.
    if let Some((_, default)) = p.split_once(":-") {
        return bash_place(default, vars, depth);
    }
    one_place(vars.get(p)?, |v| bash_place(v, vars, depth))
}

/// The one place every value names; two different ones name none.
fn one_place(values: &[String], read: impl Fn(&str) -> Option<Place>) -> Option<Place> {
    let mut out: Option<Place> = None;
    for v in values {
        let p = read(v)?;
        if out.as_ref().is_some_and(|o| *o != p) {
            return None;
        }
        out = Some(p);
    }
    out
}

/// The output of a command that prints a place.
fn bash_command(cmd: &str, vars: &Assigned, depth: u8) -> Option<Place> {
    let cmd = cmd.trim();
    let (head, rest) = cmd.split_once(char::is_whitespace)?;
    let operand = |s: &str| -> String {
        let mut s = s.trim();
        while let Some(flag) = s.strip_prefix('-') {
            s = flag
                .split_once(char::is_whitespace)
                .map_or("", |(_, r)| r.trim_start());
        }
        s.to_string()
    };
    match head {
        "cd" => {
            let (dir, then) = rest.split_once("&&").or_else(|| rest.split_once(';'))?;
            let then = then.trim();
            if !(then == "pwd" || then.starts_with("pwd ")) {
                return None;
            }
            let dir = dir.split(['>', '<']).next()?;
            // The `2` of `2>/dev/null`.
            let dir = dir.trim_end().trim_end_matches(" 2").trim_end_matches(" &");
            bash_place(&operand(dir), vars, depth)
        }
        "dirname" => bash_place(&operand(rest), vars, depth).map(Place::parent),
        "realpath" | "readlink" | "greadlink" => {
            let rest = rest.split(['>', '|', ';', '&']).next()?;
            let rest = rest.trim_end().trim_end_matches(" 2");
            bash_place(&operand(rest), vars, depth)
        }
        _ => None,
    }
}

/// What a PowerShell dot-source or `Import-Module` path names, `\` read
/// as `/`: the import kind (`None` for a literal path) and the path.
pub(super) fn powershell(
    arg: &str,
    vars: &Assigned,
) -> Option<(Option<&'static str>, String)> {
    let a = arg.trim();
    if !a.contains(['$', '(']) {
        let p = unquoted(a).replace('\\', "/");
        let p = p.strip_prefix("./").unwrap_or(&p);
        return (!p.is_empty()).then(|| (None, p.to_string()));
    }
    if let Some(p) = ps_place(a, vars, MAX_DEPTH).and_then(Place::path) {
        return Some((Some(OWN_DIR_KIND), p));
    }
    let a = ps_join_path(a)
        .map(|(base, child)| format!("{base}/{child}"))
        .unwrap_or_else(|| a.to_string());
    dynamic(&unquoted(&a).replace('\\', "/")).map(|(k, p)| (Some(k), p))
}

/// The `(base, child)` of a parenthesised or bare `Join-Path` call.
fn ps_join_path(e: &str) -> Option<(String, String)> {
    let mut e = e.trim();
    while let Some(i) = e.strip_prefix('(').and_then(|i| i.strip_suffix(')')) {
        e = i.trim();
    }
    let args = ps_command(e, "Join-Path")?;
    let (mut base, mut child, mut named) = (None, None, None::<&str>);
    for a in ps_arguments(args) {
        if let Some(flag) = a.strip_prefix('-') {
            named = Some(flag);
            continue;
        }
        match named.take() {
            Some(f) if f.eq_ignore_ascii_case("Path") => base = Some(a),
            Some(f) if f.eq_ignore_ascii_case("ChildPath") => child = Some(a),
            Some(_) => {}
            None if base.is_none() => base = Some(a),
            None if child.is_none() => child = Some(a),
            None => return None,
        }
    }
    Some((base?.to_string(), child?.to_string()))
}

/// The arguments of `name` when `e` is a call of it.
fn ps_command<'a>(e: &'a str, name: &str) -> Option<&'a str> {
    let head = e.get(..name.len())?;
    let rest = &e[name.len()..];
    (head.eq_ignore_ascii_case(name) && rest.starts_with(char::is_whitespace))
        .then(|| rest.trim())
}

/// Whitespace-separated arguments, quotes and parentheses kept whole.
fn ps_arguments(s: &str) -> Vec<&str> {
    let mut out = Vec::new();
    let (mut start, mut depth, mut quote) = (None, 0usize, None::<char>);
    for (i, c) in s.char_indices() {
        match quote {
            Some(q) if c == q => quote = None,
            Some(_) => continue,
            None if matches!(c, '"' | '\'') => quote = Some(c),
            None if c == '(' => depth += 1,
            None if c == ')' => depth = depth.saturating_sub(1),
            None => {}
        }
        if c.is_whitespace() && depth == 0 && quote.is_none() {
            if let Some(b) = start.take() {
                out.push(&s[b..i]);
            }
        } else if start.is_none() {
            start = Some(i);
        }
    }
    out.extend(start.map(|b| &s[b..]));
    out
}

fn ps_place(expr: &str, vars: &Assigned, depth: u8) -> Option<Place> {
    let depth = depth.checked_sub(1)?;
    let mut e = expr.trim();
    while let Some(i) = e
        .strip_prefix("$(")
        .or_else(|| e.strip_prefix('('))
        .and_then(|i| i.strip_suffix(')'))
        .filter(|i| closing(i, '(', ')').is_none())
    {
        e = i.trim();
    }
    if let Some((base, child)) = ps_join_path(e) {
        let child = unquoted(&child).replace('\\', "/");
        return ps_place(&base, vars, depth)?
            .join(&format!("/{}", child.trim_start_matches('/')));
    }
    if let Some(args) = ps_command(e, "Split-Path") {
        let target = ps_arguments(args)
            .into_iter()
            .find(|a| !a.starts_with('-'))?;
        return ps_place(target, vars, depth).map(Place::parent);
    }
    if let Some(args) = ps_command(e, "Resolve-Path") {
        let target = ps_arguments(args)
            .into_iter()
            .find(|a| !a.starts_with('-'))?;
        return ps_place(target, vars, depth);
    }
    let e = unquoted(e).replace('\\', "/");
    let rest = e.strip_prefix('$')?;
    let (name, tail) = match rest.strip_prefix('{') {
        Some(r) => r.split_once('}')?,
        None => {
            let end = rest
                .find(|c: char| !c.is_alphanumeric() && !matches!(c, '_' | '.' | ':'))
                .unwrap_or(rest.len());
            (&rest[..end], &rest[end..])
        }
    };
    let lower = name.to_ascii_lowercase();
    let place = match lower.as_str() {
        "psscriptroot" => Place::Dir(Vec::new()),
        "pscommandpath"
        | "myinvocation.mycommand.definition"
        | "myinvocation.mycommand.path"
        | "script:myinvocation.mycommand.path" => Place::File,
        _ => one_place(vars.get(&lower)?, |v| ps_place(v, vars, depth))?,
    };
    place.join(tail)
}

/// What an R `source()` argument that is no plain string names: the
/// string literals that end a `file.path(…)`, `here(…)` or `paste0(…)`
/// call. `here("R", "x.R")` starts at the project root, which no caller
/// states either.
pub(super) fn r(arg: &str) -> Option<(&'static str, String)> {
    let (func, rest) = arg.trim().split_once('(')?;
    let func = func.trim().rsplit("::").next()?;
    let args = rest.trim_end().strip_suffix(')')?;
    let glue = match func {
        "file.path" | "here" => "/",
        "paste0" => "",
        _ => return None,
    };
    let mut tail: Vec<String> = Vec::new();
    for a in args.split(',').rev() {
        let a = a.trim();
        let lit = ['"', '\'']
            .iter()
            .find_map(|q| a.strip_prefix(*q)?.strip_suffix(*q))
            .filter(|l| !l.contains(['"', '\'']));
        let Some(l) = lit else { break };
        tail.push(l.to_string());
    }
    tail.reverse();
    let whole = tail.len() == args.split(',').count();
    let path = tail.join(glue);
    // `paste0(dir, "/x.R")`: the literal must start a segment.
    if path.is_empty()
        || !is_literal(&path)
        || (glue.is_empty() && !whole && !path.starts_with('/'))
    {
        return None;
    }
    let mut d = Vec::new();
    for s in path.split('/').filter(|s| *s != "..") {
        push_segment(&mut d, s);
    }
    (!d.is_empty()).then(|| (DYNAMIC_DIR_KIND, d.join("/")))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn vars(v: &[(&str, &str)]) -> Assigned {
        let mut out = Assigned::new();
        for (k, x) in v {
            out.entry(k.to_string()).or_default().push(x.to_string());
        }
        out
    }

    #[test]
    fn bash_own_directory_forms() {
        let v = vars(&[
            ("DIR", r#""$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)""#),
            ("ROOT", r#""$(cd "$DIR/.." >/dev/null 2>&1 && pwd -P)""#),
            ("SELF", r#"$(readlink -f "$0")"#),
            ("TWO", "$DIR"),
            ("TWO", "/opt"),
        ]);
        for (arg, want) in [
            (r#""$(dirname "$0")/lib.sh""#, "./lib.sh"),
            (r#"`dirname $0`/lib.sh"#, "./lib.sh"),
            (r#""$(dirname "$0")/../x/lib.sh""#, "../x/lib.sh"),
            (r#""${BASH_SOURCE%/*}/lib.sh""#, "./lib.sh"),
            (r#""$DIR/lib.sh""#, "./lib.sh"),
            (r#""${ROOT}/hack/lib.sh""#, "../hack/lib.sh"),
            (r#""$(dirname "$SELF")"/lib.sh"#, "./lib.sh"),
            (r#""$(dirname "$(dirname "$SELF")")/lib.sh""#, "../lib.sh"),
            (r#""${D:-$(dirname "$0")}/lib.sh""#, "./lib.sh"),
        ] {
            assert_eq!(
                bash(arg, &v),
                Some((OWN_DIR_KIND, want.to_string())),
                "{arg}"
            );
        }
        for (arg, want) in [
            (r#""$KUBE/hack/lib.sh""#, Some("hack/lib.sh")),
            (r#""${TWO}/../lib.sh""#, Some("lib.sh")),
            (r#""${SCRIPT_DIR}"/lib.sh"#, Some("lib.sh")),
            ("$CONFIG", None),
            (r#""$d/${name}.sh""#, None),
            (r#""${name}.sh""#, None),
        ] {
            assert_eq!(
                bash(arg, &v),
                want.map(|w| (DYNAMIC_DIR_KIND, w.to_string())),
                "{arg}"
            );
        }
        assert_eq!(bash("./lib.sh", &v), None);
    }

    #[test]
    fn powershell_own_directory_forms() {
        let v = vars(&[
            (
                "toolspath",
                "Split-Path -Parent $MyInvocation.MyCommand.Definition",
            ),
            ("up", "Split-Path $PSScriptRoot -Parent"),
        ]);
        for (arg, want) in [
            (r#""$PSScriptRoot\..\s\X.ps1""#, "../s/X.ps1"),
            (r"$toolsPath\helpers.ps1", "./helpers.ps1"),
            (r"(Join-Path $PSScriptRoot 'a\x.ps1')", "./a/x.ps1"),
            (
                "(Join-Path -Path (Split-Path -parent $MyInvocation.MyCommand.Path) -ChildPath 'x.ps1')",
                "./x.ps1",
            ),
            (r#""$up/x.ps1""#, "../x.ps1"),
        ] {
            assert_eq!(
                powershell(arg, &v),
                Some((Some(OWN_DIR_KIND), want.to_string())),
                "{arg}"
            );
        }
        assert_eq!(
            powershell(r"$repo\tools\x.ps1", &v),
            Some((Some(DYNAMIC_DIR_KIND), "tools/x.ps1".to_string()))
        );
        assert_eq!(
            powershell(r"(Join-Path $repo 'x.ps1')", &v),
            Some((Some(DYNAMIC_DIR_KIND), "x.ps1".to_string()))
        );
        assert_eq!(
            powershell(r"'.\lib\x.ps1'", &v),
            Some((None, "lib/x.ps1".to_string()))
        );
        assert_eq!(powershell("$configFile", &v), None);
    }

    #[test]
    fn r_computed_paths() {
        for (arg, want) in [
            (r#"file.path(root, "R", "x.R")"#, Some("R/x.R")),
            (r#"here::here("R/x.R")"#, Some("R/x.R")),
            (r#"paste0(dir, "/x.R")"#, Some("x.R")),
            (r#"paste0("x", n, ".R")"#, None),
            ("path", None),
        ] {
            assert_eq!(
                r(arg),
                want.map(|w| (DYNAMIC_DIR_KIND, w.to_string())),
                "{arg}"
            );
        }
    }
}
