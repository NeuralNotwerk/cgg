//! Process exits: the program a command line runs, and which process
//! API a call is.
//!
//! A literal command line names its program by its first word, path
//! stripped (`/usr/bin/git status` runs `git`). Two shapes run another
//! program than their first word, and are read through:
//!
//! - a shell handed a command line (`sh -c "make all"`, `cmd /c dir`,
//!   `SHELL_COMMAND_FLAGS`) runs the line's program (`make`); when the
//!   line is not a literal the shell itself is the program;
//! - a command that runs the one written after it (`sudo make`, `env A=1
//!   python3 x.py`, `nohup java -jar x`, `COMMAND_WRAPPERS`) runs that
//!   one, but only when it follows directly: an option in between
//!   (`sudo -u root make`) leaves the wrapper as the program.
//!
//! Anything built at run time (`$CMD`, `${x}`, an empty literal) is
//! `<dynamic>`.

use cgg_core::FileFacts;
use cgg_core::externals::{ExternalEvidence, ExternalKind, ExternalUse, ExternalUseKind};
use cgg_core::stdlib::{
    COMMAND_WRAPPERS, FORK_LIBRARY, PROCESS_APIS_NEEDING_COMMAND_LITERAL,
    PROCESS_FORK_APIS, PROCESS_SPAWN_APIS, SHELL_BUILTINS, SHELL_COMMAND_FLAGS,
    externals_table,
};
use cgg_lang::externals::spawn::{
    CONFIRMED_FORMS, FORM_COMMAND, FORM_LAUNCH_OBJECT, FORM_PROGRAM_ASSIGN,
};

use super::{Attributed, Pass, unify};

/// The program of an unknown command line.
pub(crate) const DYNAMIC: &str = "<dynamic>";

/// Split a command line into words, honouring `'…'` and `"…"` quoting
/// (quotes removed). A `$` inside double quotes is kept, so the word
/// still reads as built at run time.
fn shell_words(cmd: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut cur = String::new();
    let mut quote: Option<char> = None;
    let mut any = false;
    for ch in cmd.chars() {
        match quote {
            Some(q) if ch == q => quote = None,
            Some(_) => cur.push(ch),
            None if ch == '"' || ch == '\'' => {
                quote = Some(ch);
                any = true;
            }
            None if ch.is_whitespace() => {
                if !cur.is_empty() || any {
                    out.push(std::mem::take(&mut cur));
                }
                any = false;
            }
            None => cur.push(ch),
        }
        if out.len() > 64 {
            break;
        }
    }
    if !cur.is_empty() || any {
        out.push(cur);
    }
    out
}

/// A word built at run time.
fn dynamic(w: &str) -> bool {
    w.is_empty()
        || w.starts_with(['$', '{', '(', '%', '<', '`'])
        || w.contains("${")
        || w.contains("$(")
}

/// `NAME=value`, an environment assignment in front of a command.
fn env_assignment(w: &str) -> bool {
    w.split_once('=').is_some_and(|(k, _)| {
        !k.is_empty()
            && k.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
            && !k.starts_with(|c: char| c.is_ascii_digit())
    })
}

/// An assignment whose name is built at run time (`ac_env_${v}_set=x`,
/// `resolved_$dir=y`), as `eval` writes them.
fn loose_assignment(w: &str) -> bool {
    env_assignment(w)
        || w.split_once('=').is_some_and(|(k, _)| {
            k.starts_with(|c: char| c.is_ascii_alphabetic() || c == '_')
                && k.chars().all(|c| {
                    c.is_ascii_alphanumeric() || matches!(c, '_' | '$' | '{' | '}')
                })
        })
}

/// The last path segment of a program word.
fn base(w: &str) -> &str {
    w.rsplit(['/', '\\']).next().unwrap_or(w)
}

/// The program a shell command line runs.
pub(crate) fn program_of(cmd: &str) -> String {
    if cmd.contains('\n') {
        return script_program(cmd);
    }
    program_in(&shell_words(cmd), 0)
}

/// The first program a multi-line script runs (a Nix `runCommand` or
/// `writeShellScript` body, a heredoc): lines that only set the shell up
/// (`set -euo pipefail`, `export X=1`, `cd dir`, comments) are skipped.
fn script_program(script: &str) -> String {
    for line in script.lines().take(64) {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let words = shell_words(line);
        let p = program_in(&words, 0);
        let first = words.first().map(String::as_str).unwrap_or("");
        if p != DYNAMIC
            && SHELL_BUILTINS.contains(&p.as_str())
            && !COMMAND_WRAPPERS.contains(&first)
        {
            continue;
        }
        if p == DYNAMIC && words.iter().all(|w| env_assignment(w)) {
            continue;
        }
        return p;
    }
    DYNAMIC.to_string()
}

fn program_in(words: &[String], depth: usize) -> String {
    let mut i = 0;
    while words.get(i).is_some_and(|w| env_assignment(w)) {
        i += 1;
    }
    let Some(w) = words.get(i) else {
        return DYNAMIC.to_string();
    };
    if dynamic(w) {
        return DYNAMIC.to_string();
    }
    let prog = base(w).trim_matches(['"', '\'', '`', '|', ';', '&', '(', ')']);
    if prog.is_empty() || dynamic(prog) {
        return DYNAMIC.to_string();
    }
    if depth >= 4 {
        return prog.to_string();
    }
    let rest = &words[i + 1..];
    // `sh -c "…"`: the line the shell is handed.
    let shell_flag = SHELL_COMMAND_FLAGS.iter().any(|(s, f)| {
        s.eq_ignore_ascii_case(prog)
            && rest.first().is_some_and(|r| r.eq_ignore_ascii_case(f))
    });
    if shell_flag {
        return match rest.get(1) {
            // The line as one quoted word, or the words after the flag.
            Some(line) => {
                let words = if rest.len() == 2 {
                    shell_words(line)
                } else {
                    rest[1..].to_vec()
                };
                match program_in(&words, depth + 1) {
                    p if p == DYNAMIC => prog.to_string(),
                    p => p,
                }
            }
            None => prog.to_string(),
        };
    }
    if COMMAND_WRAPPERS.contains(&prog) {
        // `eval "make all"` hands a line; the others a program.
        let next = match rest.first() {
            Some(n) if !n.starts_with('-') && !n.is_empty() => n,
            _ => return prog.to_string(),
        };
        let words = if prog == "eval" && rest.len() == 1 {
            shell_words(next)
        } else {
            rest.to_vec()
        };
        // `env A=1 x`: the assignments are skipped by the next level.
        let _ = next;
        return program_in(&words, depth + 1);
    }
    prog.to_string()
}

/// A wrapper or `eval` whose words after it are only redirections and
/// assignments (`exec 2>&1`, `exec 3>&-`, `eval x=\$y`): it runs no
/// program.
pub(crate) fn runs_nothing(cmd: &str) -> bool {
    let words = shell_words(cmd);
    let rest: Vec<String> = match words.split_first() {
        Some((w, r)) if base(w) == "eval" && r.len() == 1 => shell_words(&r[0]),
        Some((_, r)) => r.to_vec(),
        None => return true,
    };
    rest.iter().all(|w| {
        let r = w.trim_start_matches(|c: char| c.is_ascii_digit());
        loose_assignment(w) || r.starts_with(['<', '>']) || r.starts_with("&>")
    })
}

/// Whether a shell command written through a wrapper (`exec`, `eval`,
/// `sudo`, `command`) runs a program: not when the words after it are only
/// redirections and assignments, nor when what it runs is a shell builtin
/// (`eval set --`, `builtin printf`), the wrapper's own name aside.
pub(crate) fn shell_wrapper_runs(wrapper: &str, cmd: &str) -> bool {
    if runs_nothing(cmd) {
        return false;
    }
    // `command -v x` looks a program up; it runs nothing.
    let words = shell_words(cmd);
    if base(wrapper) == "command"
        && words
            .get(1)
            .is_some_and(|w| matches!(w.as_str(), "-v" | "-V"))
    {
        return false;
    }
    let prog = program_of(cmd);
    // `exec 3>&0` split at `&`, `as_var+=2`, `eval 'f ()` defining a
    // function: no program word.
    let word = prog == DYNAMIC
        || prog.starts_with(|c: char| {
            c.is_ascii_alphabetic() || matches!(c, '_' | '.' | '/')
        }) && !prog.contains(['=', '(']);
    let defines =
        cmd.contains(&format!("{prog} ()")) || cmd.contains(&format!("{prog}()"));
    word && !defines
        && (prog == base(wrapper) || !SHELL_BUILTINS.contains(&prog.as_str()))
}

/// The last identifier of a callee or qualified name.
pub(crate) fn name_tail(s: &str) -> &str {
    let s = s.trim_end_matches(['(', ')', ' ']);
    s.rsplit(['.', ':', '/', '>', '\\', '#'])
        .find(|x| !x.is_empty())
        .unwrap_or(s)
}

/// Languages whose bare process and fork APIs are built in (libc, the
/// language's core): a bare call of one no audit site carried is the
/// API. Elsewhere a bare name needs the import the resolver reads.
const BUILTIN_BARE_APIS: &[&str] = &[
    "c",
    "cpp",
    "objc",
    "swift",
    "php",
    "perl",
    "ruby",
    "r",
    "fortran",
    "julia",
    "erlang",
    "cmake",
    "starlark",
    "nix",
    "sql",
    "powershell",
];

/// The program a [`FORM_PROGRAM_ASSIGN`] in the same callable names for
/// the process object a call at `site_byte` is handed or called through
/// (`Process.Start(psi)`, `p.run()`): the last assignment before the
/// call, through the object's name.
pub(crate) fn assigned_program(
    f: &FileFacts,
    site_byte: u32,
    site_line: u32,
    name: &str,
    same_caller: impl Fn(u32) -> bool,
) -> Option<String> {
    let tail = name_tail(name);
    let object = f
        .external_uses
        .iter()
        .filter(|u| u.kind == ExternalUseKind::ProcessSpawn && !u.alias.is_empty())
        .find(|u| {
            u.form != FORM_PROGRAM_ASSIGN
                && (u.site_byte == site_byte
                    || (u.site_line == site_line && name_tail(&u.symbol) == tail))
        })
        .map(|u| u.alias.as_str())
        .or_else(|| {
            // A receiver type propagation rewrote (`p.run()` read as
            // `Process.run()`): the name as written.
            f.written_receivers
                .iter()
                .find(|(b, n, _)| *b == site_byte && n == name)
                .map(|(_, _, w)| w.as_str())
        })?;
    let object = object
        .trim_start_matches("self.")
        .trim_start_matches("this.");
    f.external_uses
        .iter()
        .filter(|u| {
            u.form == FORM_PROGRAM_ASSIGN
                && u.alias == object
                && u.site_byte < site_byte
                && same_caller(u.site_byte)
        })
        .max_by_key(|u| u.site_byte)
        .map(|u| program_of(&u.module))
        .filter(|p| p != DYNAMIC)
}

impl Pass {
    /// A process exit read off a [`ExternalUseKind::ProcessSpawn`] record
    /// no audit site carried: a construct the extractor saw whole, or a
    /// table API written so it cannot be another name (qualified as the
    /// entry is, or a built-in bare name). `None` for an assignment
    /// record, a call the tree resolved to its own function
    /// (`in_tree(line, name)`), or a bare name outside the languages that
    /// build it in.
    pub(crate) fn process_use(
        &self,
        lang: &str,
        u: &ExternalUse,
        in_tree: impl Fn(u32, &str) -> bool,
    ) -> Option<Attributed> {
        if u.form == FORM_PROGRAM_ASSIGN {
            return None;
        }
        let written = u.symbol.as_str();
        let tail = name_tail(written);
        if !tail.is_empty() && in_tree(u.site_line, tail) {
            return None;
        }
        let confirmed =
            CONFIRMED_FORMS.contains(&u.form.as_str()) || u.form == FORM_LAUNCH_OBJECT;
        if u.form == FORM_COMMAND
            && lang == "bash"
            && !shell_wrapper_runs(written, &u.module)
        {
            return None;
        }
        let is_fork = externals_table(PROCESS_FORK_APIS, lang).contains(&u.form.as_str());
        if !confirmed {
            let entry = u.form.as_str();
            let is_spawn = externals_table(PROCESS_SPAWN_APIS, lang).contains(&entry);
            if !is_spawn && !is_fork {
                return None;
            }
            let e = unify(entry);
            let w = unify(written);
            let ok = if e.contains('.') {
                w == e || w.ends_with(&format!(".{e}"))
            } else {
                w == e && BUILTIN_BARE_APIS.contains(&lang)
            };
            if !ok {
                return None;
            }
            if u.module.is_empty()
                && externals_table(PROCESS_APIS_NEEDING_COMMAND_LITERAL, lang)
                    .contains(&entry)
            {
                return None;
            }
        }
        let symbol = if written.is_empty() {
            u.form.clone()
        } else {
            written.to_string()
        };
        let (library, evidence) = if is_fork {
            (FORK_LIBRARY.to_string(), ExternalEvidence::SystemInterface)
        } else {
            let p = program_of(&u.module);
            let ev = if p == DYNAMIC {
                ExternalEvidence::None
            } else {
                ExternalEvidence::LiteralArgument
            };
            (p, ev)
        };
        let _ = self;
        Some(Attributed {
            kind: ExternalKind::Process,
            language: lang.to_string(),
            library: library.clone(),
            module: library,
            symbol,
            evidence,
            confidence: evidence.confidence(),
        })
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn a_script_is_named_by_its_first_program() {
        assert_eq!(
            super::program_of(
                "\n  set -euo pipefail\n  export A=1\n  # x\n  mkdir -p $out\n"
            ),
            "mkdir"
        );
    }

    #[test]
    fn redirections_and_assignments_run_nothing() {
        assert!(super::runs_nothing("exec 2>&1"));
        assert!(super::runs_nothing("exec 3>&-"));
        assert!(super::runs_nothing("exec <\"$f\""));
        assert!(super::runs_nothing("eval ac_res=\\$$3"));
        assert!(super::runs_nothing("eval ac_env_${ac_var}_set=x"));
        assert!(super::runs_nothing("exec 5>/dev/null"));
        assert!(!super::shell_wrapper_runs("eval", "eval set -- \"$opts\""));
        assert!(super::shell_wrapper_runs("exec", "exec ocamldep \"$@\""));
        assert!(!super::shell_wrapper_runs("exec", "exec 3>&0"));
        assert!(!super::shell_wrapper_runs("command", "command -v cmake3"));
        assert!(super::shell_wrapper_runs("command", "command grep -q x"));
        assert!(!super::shell_wrapper_runs("eval", "eval 'as_fn_append ()"));
        assert!(!super::shell_wrapper_runs(
            "eval",
            "eval \"as_var=1; as_var+=2; test x\""
        ));
        assert!(super::shell_wrapper_runs("eval", "eval \"$cc_set_libc\""));
        assert!(!super::runs_nothing("exec nginx -g x"));
        assert!(!super::runs_nothing("eval \"make all\""));
    }

    use super::*;

    #[test]
    fn first_word_path_stripped() {
        assert_eq!(program_of("/usr/bin/git status"), "git");
        assert_eq!(program_of("C:\\tools\\x.exe -a"), "x.exe");
        assert_eq!(program_of("$CURL -s"), DYNAMIC);
        assert_eq!(program_of(""), DYNAMIC);
        assert_eq!(program_of("${X} a"), DYNAMIC);
    }

    #[test]
    fn shells_run_the_line_they_are_handed() {
        assert_eq!(program_of("sh -c 'rsync a b'"), "rsync");
        assert_eq!(program_of("bash -c \"docker ps\""), "docker");
        assert_eq!(program_of("cmd /c dir"), "dir");
        assert_eq!(program_of("cmd.exe /C \"del x\""), "del");
        assert_eq!(program_of("sh -c \"$CMD\""), "sh");
        assert_eq!(program_of("bash -c"), "bash");
        assert_eq!(program_of("bash script.sh"), "bash");
        assert_eq!(program_of("pwsh -Command Get-Date"), "Get-Date");
    }

    #[test]
    fn wrappers_run_the_program_after_them() {
        assert_eq!(program_of("sudo systemctl restart x"), "systemctl");
        assert_eq!(program_of("env FOO=1 python3 a.py"), "python3");
        assert_eq!(program_of("FOO=1 make"), "make");
        assert_eq!(program_of("nohup java -jar x"), "java");
        assert_eq!(program_of("sudo -u root make"), "sudo");
        assert_eq!(program_of("exec nginx -g x"), "nginx");
        assert_eq!(program_of("eval \"make all\""), "make");
        assert_eq!(program_of("sudo"), "sudo");
        assert_eq!(program_of("xargs rm"), "rm");
        assert_eq!(program_of("sudo sh -c 'apt-get update'"), "apt-get");
    }
}
