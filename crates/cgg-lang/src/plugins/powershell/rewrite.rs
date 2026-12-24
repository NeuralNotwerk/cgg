//! Same-length rewrites of the forms the PowerShell grammar cannot read.

/// The bytes one `param ( … )` list may span: a longer one is left alone, so
/// a stray quote cannot make every list of a file scan to its end.
const MAX_PARAM_BYTES: usize = 64 * 1024;

/// `source` with three forms rewritten, when it holds any:
///
/// * A statement on the line of a `param(…)` block (`function F { param($x)
///   Get-Y $x }`). The grammar wants a line end or `;` there, and reads the
///   statement's command as part of the error, so the call was lost. The
///   blank after the list becomes `;`.
/// * A line continuation before a closing bracket (`` @( 'a' ` `` and `)` on
///   the next line): the backtick is blanked.
/// * The type arguments of a generic method call (`$n.GetValue[string]()`,
///   PowerShell 7.3), written as part of the method's name: the error they
///   made ran on into the functions below.
pub(super) fn rewrite(source: &[u8]) -> Option<Vec<u8>> {
    let mut out: Option<Vec<u8>> = None;
    let mut i = 0;
    while let Some(at) = source[i..]
        .iter()
        .position(|b| matches!(b, b'`' | b'p' | b'P' | b'['))
        .map(|p| p + i)
    {
        i = at + 1;
        if source[at] == b'`' {
            if closes_after_continuation(&source[at + 1..]) {
                out.get_or_insert_with(|| source.to_vec())[at] = b' ';
            }
        } else if source[at] == b'[' {
            if let Some(end) = type_arguments(source, at) {
                out.get_or_insert_with(|| source.to_vec())[at..end].fill(b'_');
                i = end;
            }
        } else if let Some(open) = param_list(source, at) {
            let Some(end) = list_end(source, open) else {
                continue;
            };
            // A backtick inside the list is still to be read.
            if let Some(&next) = source[end..]
                .iter()
                .find(|b| !matches!(b, b' ' | b'\t' | b'\r'))
                && matches!(source.get(end), Some(b' ' | b'\t'))
                && !matches!(next, b'\n' | b';' | b'}' | b'#' | b')')
            {
                out.get_or_insert_with(|| source.to_vec())[end] = b';';
            }
        }
    }
    out
}

/// Whether what follows a backtick is a line end and then a closing `)` or
/// `}`.
fn closes_after_continuation(rest: &[u8]) -> bool {
    let rest = rest.strip_prefix(b"\r").unwrap_or(rest);
    let Some(rest) = rest.strip_prefix(b"\n") else {
        return false;
    };
    rest.iter()
        .find(|b| !b.is_ascii_whitespace())
        .is_some_and(|b| matches!(b, b')' | b'}'))
}

/// The end of the type arguments that open at `at`, when they stand between
/// a member's name and its argument list.
fn type_arguments(source: &[u8], at: usize) -> Option<usize> {
    let word = |b: &u8| b.is_ascii_alphanumeric() || *b == b'_';
    let name = source[..at].iter().rev().take_while(|b| word(b)).count();
    if name == 0
        || !matches!(source.get((at - name).checked_sub(1)?), Some(b'.' | b':'))
        || !source.get(at + 1)?.is_ascii_alphabetic()
    {
        return None;
    }
    let mut depth = 0usize;
    for (i, b) in source[at..].iter().enumerate().take(256) {
        match b {
            b'[' => depth += 1,
            b']' => {
                depth -= 1;
                if depth == 0 {
                    let end = at + i + 1;
                    return (source.get(end) == Some(&b'(')).then_some(end);
                }
            }
            b'.' | b',' | b' ' => {}
            b if word(b) => {}
            _ => return None,
        }
    }
    None
}

/// The byte after the `(` of a `param (` keyword written at `at`.
fn param_list(source: &[u8], at: usize) -> Option<usize> {
    if !source.get(at..at + 5)?.eq_ignore_ascii_case(b"param")
        || at.checked_sub(1).is_some_and(|p| {
            let b = source[p];
            b.is_ascii_alphanumeric()
                || b >= 0x80
                || matches!(b, b'_' | b'$' | b'-' | b'.' | b':' | b'@' | b'\\' | b'/')
        })
    {
        return None;
    }
    let open = source[at + 5..]
        .iter()
        .position(|b| !b.is_ascii_whitespace())?
        + at
        + 5;
    (source[open] == b'(').then_some(open + 1)
}

/// The byte after the `)` closing the list that starts at `from`, with
/// strings and comments read over.
fn list_end(source: &[u8], from: usize) -> Option<usize> {
    let limit = source.len().min(from + MAX_PARAM_BYTES);
    let s = &source[..limit];
    let find = |from: usize, what: &[u8]| -> Option<usize> {
        s.get(from..)?
            .windows(what.len())
            .position(|w| w == what)
            .map(|p| from + p + what.len())
    };
    let mut depth = 1usize;
    let mut i = from;
    while i < limit {
        match s[i] {
            b'(' => depth += 1,
            b')' => {
                depth -= 1;
                if depth == 0 {
                    return Some(i + 1);
                }
            }
            b'`' => i += 1,
            b'<' if s.get(i + 1) == Some(&b'#') => {
                i = find(i + 2, b"#>")?;
                continue;
            }
            b'#' if s[i - 1].is_ascii_whitespace()
                || matches!(s[i - 1], b',' | b'(' | b')' | b']' | b';') =>
            {
                i = find(i, b"\n")?;
                continue;
            }
            // A here-string: `@"` at a line's end to `"@` at one's start.
            b'@' if matches!(s.get(i + 1), Some(b'"' | b'\''))
                && matches!(s.get(i + 2), Some(b'\r' | b'\n')) =>
            {
                i = find(i + 2, &[b'\n', s[i + 1], b'@'])?;
                continue;
            }
            q @ (b'"' | b'\'') => {
                i += 1;
                while i < limit && s[i] != q {
                    i += 1 + usize::from(q == b'"' && s[i] == b'`');
                }
            }
            _ => {}
        }
        i += 1;
    }
    None
}

#[cfg(test)]
mod tests {
    use super::rewrite;

    fn rewritten(src: &str) -> String {
        let out = rewrite(src.as_bytes()).unwrap_or_else(|| src.as_bytes().to_vec());
        assert_eq!(out.len(), src.len());
        String::from_utf8(out).unwrap()
    }

    #[test]
    fn a_statement_after_a_param_list_gets_its_separator() {
        assert_eq!(rewritten("{ param($x) Get-Y }"), "{ param($x);Get-Y }");
        assert_eq!(
            rewritten("{ Param ([string]$x = \"a)\", $y = (1)) $x.Run() }"),
            "{ Param ([string]$x = \"a)\", $y = (1));$x.Run() }"
        );
        assert_eq!(
            rewritten("{ param($x, # the ) one\n $y) A }"),
            "{ param($x, # the ) one\n $y);A }"
        );
        assert_eq!(
            rewritten("{ param($x <# ) #>, $y = 'it''s )') A }"),
            "{ param($x <# ) #>, $y = 'it''s )');A }"
        );
    }

    #[test]
    fn a_param_list_that_needs_no_separator_is_left() {
        for src in [
            "{ param($x)\n A }",
            "{ param($x) }",
            "{ param($x); A }",
            "{ param($x) # c\n A }",
            "{ param($x) \r\n A }",
            "$param ($x) A",
            "$m.Param($x) + 1",
            "Get-Param ($x) A",
            "{ param($x",
        ] {
            assert!(rewrite(src.as_bytes()).is_none(), "{src:?}");
        }
    }

    #[test]
    fn type_arguments_join_the_name_of_a_generic_method() {
        assert_eq!(rewritten("$n.Get[string]()"), "$n.Get________()");
        assert_eq!(
            rewritten("[A]::Of[Map[string, int]](1)"),
            "[A]::Of__________________(1)"
        );
        // Near misses: an index, a type, a call of what an index gives.
        for src in ["$x.Items[0]", "[string]($x)", "$x.Get[$k]()", "a[b](c)"] {
            assert!(rewrite(src.as_bytes()).is_none(), "{src:?}");
        }
    }

    #[test]
    fn a_continuation_before_a_closing_bracket_is_blanked() {
        assert_eq!(rewritten("@( 'a' `\r\n  )"), "@( 'a'  \r\n  )");
        assert_eq!(rewritten("{ A `\n}"), "{ A  \n}");
        // Near misses: a continued argument, and an escape.
        assert!(rewrite(b"A `\n -B 1").is_none());
        assert!(rewrite(b"\"`n)\"").is_none());
    }
}
