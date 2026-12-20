//! Conditional-compilation directives the grammars cannot read in place.
//!
//! C#, Swift and F# write `#if`/`#else`/`#endif` on lines of their own,
//! anywhere — inside a type body, between two members, around an
//! attribute. Their tree-sitter grammars accept a directive only in some
//! of those places, and where they do not, error recovery throws away the
//! enclosing declaration: a Swift `extension T { #if … init(…) … #endif }`
//! closed its body at the `#if` and left the initializers at file scope,
//! named bare `init` with no type.
//!
//! The remedy is the same in each language: when the tree has errors,
//! re-parse a copy with the directive lines blanked (byte offsets and line
//! numbers unchanged), keeping every branch; if that still does not parse,
//! keep only the first branch of each group. Each branch is a complete
//! declaration in the overwhelming majority of real code, so keeping both
//! reads both definitions, as a reader of either configuration would.
//! When neither copy parses cleanly the original tree stands.
//!
//! C and C++ have a preprocessor model of their own (`plugins/preproc.rs`)
//! and are not handled here.

use tree_sitter::{Language, Tree};

/// The directive words of one language's conditional groups.
#[derive(Clone, Copy, Debug)]
pub(super) struct Directives {
    /// Opens a group.
    pub open: &'static [&'static str],
    /// Starts another branch of the open group.
    pub branch: &'static [&'static str],
    /// Closes a group.
    pub close: &'static [&'static str],
}

/// C# `#if`/`#elif`/`#else`/`#endif`.
pub(super) const CSHARP: Directives = Directives {
    open: &["if"],
    branch: &["elif", "else"],
    close: &["endif"],
};

/// Swift `#if`/`#elseif`/`#else`/`#endif`.
pub(super) const SWIFT: Directives = Directives {
    open: &["if"],
    branch: &["elseif", "else"],
    close: &["endif"],
};

/// F# `#if`/`#else`/`#endif` (F# has no `#elif`).
pub(super) const FSHARP: Directives = Directives {
    open: &["if"],
    branch: &["else"],
    close: &["endif"],
};

/// Re-parse a file whose tree has errors after blanking its
/// conditional-compilation directives — first keeping every branch, then,
/// if that still does not parse, keeping only the first branch of each
/// group. Returns `None` when the original tree is error-free, has no
/// group, or neither copy parses cleanly (the original stands).
pub(super) fn reparse_without_conditionals(
    tree: &Tree,
    source: &[u8],
    language: &Language,
    words: Directives,
) -> Option<(Tree, Vec<u8>)> {
    if !tree.root_node().has_error() {
        return None;
    }
    let parse = |src: &[u8]| {
        let mut p = tree_sitter::Parser::new();
        p.set_language(language).ok()?;
        p.parse(src, None).filter(|t| !t.root_node().has_error())
    };
    for first_branch_only in [false, true] {
        let masked = mask_conditionals(source, first_branch_only, words)?;
        if let Some(t) = parse(&masked) {
            return Some((t, masked));
        }
    }
    None
}

/// The directive word of a line (`#if`, `# endif`), if any.
fn directive(line: &[u8]) -> Option<&[u8]> {
    let t = line.trim_ascii_start();
    let rest = t.strip_prefix(b"#")?.trim_ascii_start();
    let end = rest
        .iter()
        .position(|b| !b.is_ascii_alphabetic())
        .unwrap_or(rest.len());
    Some(&rest[..end])
}

/// A copy of `source` with every directive line of a conditional group
/// replaced by spaces; with `first_branch_only`, the lines of every later
/// branch too. Newlines are kept, so every byte offset and line number is
/// the original's. `None` when there is no group.
fn mask_conditionals(
    source: &[u8],
    first_branch_only: bool,
    words: Directives,
) -> Option<Vec<u8>> {
    let is = |set: &[&str], w: &[u8]| set.iter().any(|s| s.as_bytes() == w);
    let mut out = source.to_vec();
    // Per open group: whether it has reached a later branch.
    let mut groups: Vec<bool> = Vec::new();
    let mut saw_open = false;
    let mut start = 0usize;
    while start < source.len() {
        let end = source[start..]
            .iter()
            .position(|&b| b == b'\n')
            .map_or(source.len(), |i| start + i);
        let line = &source[start..end];
        let skipping = first_branch_only && groups.iter().any(|&in_else| in_else);
        let blank = match directive(line) {
            Some(w) if is(words.open, w) => {
                saw_open = true;
                groups.push(false);
                true
            }
            Some(w) if is(words.branch, w) => {
                if let Some(g) = groups.last_mut() {
                    *g = true;
                }
                true
            }
            Some(w) if is(words.close, w) => {
                groups.pop();
                true
            }
            _ => skipping,
        };
        if blank {
            for b in &mut out[start..end] {
                if *b != b'\r' {
                    *b = b' ';
                }
            }
        }
        start = end + 1;
    }
    saw_open.then_some(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn masking_keeps_offsets_and_lines() {
        let src = b"a\n#if X\nb\n#elseif Y\nc\n#else\nd\n#endif\ne\n";
        let all = mask_conditionals(src, false, SWIFT).unwrap();
        assert_eq!(all.len(), src.len());
        assert_eq!(
            String::from_utf8(all).unwrap(),
            "a\n     \nb\n         \nc\n     \nd\n      \ne\n"
        );
        let first = mask_conditionals(src, true, SWIFT).unwrap();
        assert_eq!(
            String::from_utf8(first).unwrap(),
            "a\n     \nb\n         \n \n     \n \n      \ne\n"
        );
    }

    #[test]
    fn other_hash_words_are_not_directives() {
        // `#selector`, `#available` and `#warning` open no group.
        let src = b"let s = #selector(f)\n#warning(\"x\")\n";
        assert!(mask_conditionals(src, false, SWIFT).is_none());
    }
}
