//! Top-level Kotlin declarations the grammar reads as an infix expression.
//!
//! Kotlin's modifiers are soft keywords, so at the top level, where the
//! grammar also takes statements, `internal abstract class X { … }` can be
//! the infix chain `internal abstract class` `X` `{ … }`: an odd run of
//! names and a lambda. The class is lost and its members take the package
//! as their owner. The same goes for `data object X { … }`, `internal
//! actual inline fun f() { … }` and, behind an annotation (which shifts the
//! count by one), `@A sealed interface X<T> { … }` and `@A private fun
//! T.f() { … }`; a comment between a class's name and its `constructor`
//! is an error. A header with a constructor or a supertype on it cannot be
//! such a chain.
//!
//! [`blanks`] names what the parse leaves out so that only the declaration
//! reading is left. Extraction reads the file's own text, so signatures
//! keep every modifier, and [`left_out`] reads the ones a node's tree
//! lacks.

use std::ops::Range;

use tree_sitter::Node;

fn is_ident(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b == b'_' || b >= 0x80
}

/// The offset after the blanks at `i`, line breaks not included.
fn skip_blanks(s: &[u8], mut i: usize) -> usize {
    while matches!(s.get(i), Some(b' ' | b'\t')) {
        i += 1;
    }
    i
}

/// The word at `i`, a backquoted name included; empty when none starts there.
fn word(s: &[u8], i: usize) -> Range<usize> {
    let mut j = i;
    if s.get(i) == Some(&b'`') {
        while j + 1 < s.len() && s[j + 1] != b'\n' {
            j += 1;
            if s[j] == b'`' {
                return i..j + 1;
            }
        }
        return i..i;
    }
    while s.get(j).is_some_and(|&b| is_ident(b)) {
        j += 1;
    }
    i..j
}

/// The offset after the bracket opening at `i`, when it closes on its line.
fn close_on_line(s: &[u8], i: usize) -> Option<usize> {
    let mut depth = 0usize;
    let mut j = i;
    while j < s.len() && s[j] != b'\n' {
        match s[j] {
            b'(' | b'<' | b'[' => depth += 1,
            // `() -> R` in type arguments.
            b'>' if s[j - 1] == b'-' => {}
            b')' | b'>' | b']' => {
                depth = depth.saturating_sub(1);
                if depth == 0 {
                    return Some(j + 1);
                }
            }
            b'"' => {
                j += 1;
                while j < s.len() && s[j] != b'"' && s[j] != b'\n' {
                    j += if s[j] == b'\\' { 2 } else { 1 };
                }
            }
            _ => {}
        }
        j += 1;
    }
    None
}

/// The offset after the annotation at `i` (`@a.B("x")`, `@get:C`), when it
/// ends on its line.
fn annotation(s: &[u8], i: usize) -> Option<usize> {
    let mut j = i + 1;
    while s
        .get(j)
        .is_some_and(|&b| is_ident(b) || matches!(b, b'.' | b':'))
    {
        j += 1;
    }
    match s.get(j) {
        Some(b'(' | b'<' | b'[') => close_on_line(s, j),
        _ => Some(j),
    }
}

/// The offset of the first thing after `i` that is neither blank nor
/// comment, and the comments passed.
fn skip_comments(s: &[u8], mut i: usize) -> (usize, Vec<Range<usize>>) {
    let mut comments = Vec::new();
    loop {
        while s.get(i).is_some_and(u8::is_ascii_whitespace) {
            i += 1;
        }
        let end = match s.get(i..i + 2) {
            Some(b"//") => s[i..].iter().position(|&b| b == b'\n'),
            Some(b"/*") => s[i..].windows(2).position(|w| w == b"*/").map(|p| p + 2),
            _ => return (i, comments),
        }
        .map_or(s.len(), |p| i + p);
        comments.push(i..end);
        i = end;
    }
}

/// What stands at `i`, after a class's name, read as the rest of its
/// header: the modifiers of its `constructor`, none before a parameter or
/// supertype list; `None` where the header has ended.
fn header_goes_on(s: &[u8], mut i: usize) -> Option<Vec<Range<usize>>> {
    let mut modifiers = Vec::new();
    if matches!(s.get(i), Some(b'(' | b':')) {
        return Some(modifiers);
    }
    loop {
        if s.get(i) == Some(&b'@') {
            i = annotation(s, i)?;
        } else {
            let w = word(s, i);
            match &s[w.clone()] {
                b"constructor" => return Some(modifiers),
                b"public" | b"private" | b"protected" | b"internal" | b"actual"
                | b"expect" => i = w.end,
                _ => return None,
            }
            modifiers.push(w);
        }
        while s.get(i).is_some_and(u8::is_ascii_whitespace) {
            i += 1;
        }
    }
}

/// The parts of `source` the grammar must not see, in order. Only a
/// declaration starting its line is read: anything nested is a member,
/// where the grammar takes no expression.
pub(super) fn blanks(source: &[u8]) -> Vec<Range<usize>> {
    let mut out = Vec::new();
    // Whether an annotation is waiting for its declaration.
    let mut annotated = false;
    let mut next = 0;
    while next < source.len() {
        let start = next;
        next = source[start..]
            .iter()
            .position(|&b| b == b'\n')
            .map_or(source.len(), |p| start + p + 1);
        let mut at = start;
        match source[start] {
            b'@' => {
                annotated = true;
                loop {
                    match annotation(source, at) {
                        Some(end) => at = skip_blanks(source, end),
                        None => at = next,
                    }
                    if source.get(at) != Some(&b'@') || at >= next {
                        break;
                    }
                }
                if at >= next || !source.get(at).is_some_and(|&b| is_ident(b)) {
                    continue;
                }
            }
            b if is_ident(b) => {}
            // An annotation's own lines, a comment, a blank line.
            _ => continue,
        }
        header(source, at, annotated, &mut out);
        annotated = false;
    }
    out
}

/// The parts to leave out of the declaration whose modifiers start at `at`.
fn header(s: &[u8], mut at: usize, annotated: bool, out: &mut Vec<Range<usize>>) {
    let mut modifiers: Vec<Range<usize>> = Vec::new();
    let keyword = loop {
        let w = word(s, at);
        if w.is_empty() || !matches!(s.get(w.end), Some(b' ' | b'\t')) {
            return;
        }
        at = skip_blanks(s, w.end);
        if !super::kotlin::DECLARATION_MODIFIERS.contains(&&s[w.clone()]) {
            break w;
        }
        modifiers.push(w);
    };
    let is = |m: &Range<usize>, k: &[u8]| &s[m.clone()] == k;
    let mut keyword = &s[keyword];
    if keyword == b"fun" {
        let w = word(s, at);
        if is(&w, b"interface") {
            keyword = b"interface";
            at = skip_blanks(s, w.end);
        }
    }
    match keyword {
        b"class" | b"interface" | b"object" => {
            let name = word(s, at);
            if name.is_empty() {
                return;
            }
            let mut end = skip_blanks(s, name.end);
            if s.get(end) == Some(&b'<') {
                let Some(close) = close_on_line(s, end) else {
                    return;
                };
                end = close;
            }
            let (body, comments) = skip_comments(s, end);
            if let Some(of_constructor) = header_goes_on(s, body) {
                out.extend(comments);
                // Two of them on a line of their own are a chain again.
                if of_constructor.len() > 1 {
                    out.extend(of_constructor);
                }
                return;
            }
            // An enum's body is no lambda; `annotation` needs its word.
            if modifiers
                .iter()
                .any(|m| is(m, b"enum") || is(m, b"annotation"))
            {
                return;
            }
        }
        // With parameters, a return type or type parameters it reads as
        // no chain.
        b"fun" => {
            let mut i = at;
            while s
                .get(i)
                .is_some_and(|&b| is_ident(b) || matches!(b, b'.' | b'?' | b'`'))
            {
                i += 1;
            }
            if s.get(i..i + 2) != Some(b"()") {
                return;
            }
        }
        _ => return,
    }
    let lone_data =
        keyword == b"object" && modifiers.first().is_some_and(|m| is(m, b"data"));
    let kept = if annotated || lone_data { 0 } else { 1 };
    out.extend(modifiers.into_iter().skip(kept));
}

/// The annotations of `source` standing before a parenthesised type (`f:
/// @Composable (() -> Unit)? = null`, `(@Composable () -> Unit)?`): the
/// grammar reads the type as the annotation's arguments, and the error
/// swallows the declaration around it.
pub(super) fn type_annotations(source: &[u8]) -> Vec<Range<usize>> {
    let mut out = Vec::new();
    let mut i = 0;
    while let Some(off) = source[i..].iter().position(|&b| b == b'@') {
        let at = i + off;
        i = at + 1;
        let before = source[..at]
            .iter()
            .rposition(|b| !matches!(b, b' ' | b'\t'))
            .map(|p| source[p]);
        if !matches!(before, Some(b':' | b'(' | b',' | b'<')) {
            continue;
        }
        let mut end = i;
        while source.get(end).is_some_and(|&b| is_ident(b) || b == b'.') {
            end += 1;
        }
        let open = skip_blanks(source, end);
        if end > i && open > end && source.get(open) == Some(&b'(') {
            out.push(at..end);
        }
    }
    out
}

/// The modifiers of declaration `node` its tree lacks ([`blanks`]): the
/// words between its children, up to the declaring keyword.
pub(super) fn left_out<'s>(node: Node, source: &'s [u8]) -> Vec<&'s str> {
    let mut out = Vec::new();
    let mut end = node.start_byte();
    let mut c = node.walk();
    for child in node.children(&mut c) {
        if child.start_byte() > end {
            let gap = source.get(end..child.start_byte()).unwrap_or_default();
            out.extend(std::str::from_utf8(gap).unwrap_or("").split_whitespace());
        }
        end = child.end_byte();
        if !child.is_named() {
            break;
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn left(src: &str) -> Vec<&str> {
        blanks(src.as_bytes())
            .into_iter()
            .map(|r| &src[r])
            .collect()
    }

    #[test]
    fn an_annotation_before_a_parenthesised_type_is_left_out() {
        let of = |s: &str| -> Vec<String> {
            type_annotations(s.as_bytes())
                .into_iter()
                .map(|r| s[r].to_string())
                .collect()
        };
        assert_eq!(
            of("f(a: @C (() -> Unit)?, b: (@x.D () -> Unit)?, c: @E T)"),
            ["@C", "@x.D"]
        );
        assert!(of("@A (1) fun f(@B(2) a: T, b: @C(3) U) = this@A (1) @").is_empty());
    }

    #[test]
    fn only_ambiguous_headers_lose_modifiers() {
        assert_eq!(left("internal abstract class X {\n}"), ["abstract"]);
        assert_eq!(left("actual open class X\nfun f() {}"), ["open"]);
        assert_eq!(left("data object X {\n}"), ["data"]);
        assert_eq!(left("@A\nsealed interface X<T> {\n}"), ["sealed"]);
        assert_eq!(left("@A(\n  \"b\",\n)\nprivate fun T.f() {}"), ["private"]);
        assert_eq!(
            left("internal actual inline fun f() {}"),
            ["actual", "inline"]
        );
        assert_eq!(left("internal fun interface X {\n}"), [""; 0]);
        assert_eq!(
            left("open class X\n// c\ninternal constructor(a: Int) : B {\n}"),
            ["// c"]
        );
        assert_eq!(
            left("actual class X\ninternal actual constructor(\n  a: Int,\n) : B {\n}"),
            ["internal", "actual"]
        );
        for whole in [
            "class X {\n}",
            "internal class X {\n}",
            "internal data class X(val a: Int)",
            "internal open class X : B() {\n}",
            "internal open class X @Inject constructor(a: A)",
            "internal enum class X {\n}",
            "@A\nannotation class X\n",
            "@A\nfun f() {}",
            "internal actual inline fun f(a: Int) {}",
            "  internal abstract class X {\n}",
            "internal abstract val x: Int",
            "@A(\"(\") @B(",
            "internal",
            "internal abstract class ",
            "",
        ] {
            assert_eq!(left(whole), [""; 0], "{whole}");
        }
    }
}
