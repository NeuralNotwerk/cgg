//! A token estimate for a rendered graph, close to what a modern BPE
//! tokenizer charges for it, with no vocabulary.
//!
//! The `--rollup` budget is compared against this number for every rung of
//! the ladder, in whatever format is being written, so it has to track a
//! real tokenizer on each format in turn. A byte ratio cannot: JSON costs
//! about 3.1 bytes a token, mermaid 2.2–3.0, dot under 2 when its hashed
//! ids dominate. The 0.20.0 estimate (`max(words × 2.5, bytes ÷ 1.8)`)
//! read JSON at 1.55–1.96× its real size and mermaid at 1.0–2.05×, so
//! under one budget a JSON document was folded rungs further than the
//! mermaid of the same graph.
//!
//! # How
//!
//! A BPE tokenizer first splits text into pieces with a regular expression
//! and then encodes each piece on its own, so a piece's cost depends only
//! on the piece. This module splits the text the way `o200k_base`'s
//! pre-tokenizer does (letter runs split at case changes, digits in runs
//! of at most three, punctuation runs, whitespace, a single leading space
//! or symbol folded into the next piece) and charges each piece from a
//! table fitted to what `o200k_base` charged for pieces of that shape over
//! 516 cgg outputs — all four formats, four rungs, one repository per
//! language plus four more (offline, with `tiktoken`; nothing here runs a
//! tokenizer). A letter run touching a digit is a fragment of a hashed id
//! (`nhve8vehbgm`), which tokenizes far worse than a word, and is charged
//! as one.
//!
//! # Error
//!
//! Over those 516 documents (estimate ÷ `o200k_base` count, documents of
//! 200 tokens and more):
//!
//! ```text
//! format    min    median  max      0.20.0 min / median / max
//! json      1.06   1.09    1.15     1.55 / 1.63 / 1.96
//! mermaid   0.97   1.08    1.20     1.00 / 1.30 / 2.05
//! dot       1.00   1.11    1.19     1.08 / 1.30 / 1.72
//! ```
//!
//! The table is scaled 6% up so the estimate errs high: erring high costs
//! a caller at most one rung of extra folding, erring low hands back an
//! artifact over the budget they asked for. The worst under-count seen is
//! 3%, on a mermaid diagram dense with one repeated six-letter word that
//! the tokenizer happens to split; a vocabulary would be needed to see
//! that, and cgg ships none. `o200k_base` is a proxy for whichever
//! tokenizer a model charges, so treat the budget as a bound with slack.

/// Thousandths of a token for a letter run of `n` ASCII letters that is
/// part of a word, indexed by `n` (≤ 12; longer runs cost `n / 4`).
const WORD_MILLI: [u64; 13] = [
    0, 1000, 1050, 1150, 1150, 1200, 1500, 1500, 1500, 1600, 1600, 3000, 3000,
];

/// Estimated tokens `rendered` costs. Deterministic and pure.
pub fn estimate(rendered: &str) -> u64 {
    let chars: Vec<char> = rendered.chars().collect();
    let mut milli: u64 = 0;
    let mut i = 0;
    let n = chars.len();
    while i < n {
        let (end, cost) = next_piece(&chars, i);
        milli += cost;
        i = end;
    }
    // Scaled 6% up (see the module notes), rounded up.
    (milli * 106).div_ceil(100_000)
}

fn is_letter(c: char) -> bool {
    c.is_alphabetic()
}

fn is_digit(c: char) -> bool {
    c.is_numeric()
}

fn is_newline(c: char) -> bool {
    c == '\r' || c == '\n'
}

fn is_symbol(c: char) -> bool {
    !c.is_whitespace() && !is_letter(c) && !is_digit(c)
}

/// End of the letter run starting at `j`: upper-case letters then
/// lower-case ones (`HTTPServer` splits as `HTTPS`+`erver` in the
/// tokenizer too), at least one letter.
fn word_end(chars: &[char], j: usize) -> usize {
    let n = chars.len();
    let mut u = j;
    while u < n && chars[u].is_uppercase() {
        u += 1;
    }
    let mut l = u;
    while l < n && is_letter(chars[l]) && !chars[l].is_uppercase() {
        l += 1;
    }
    if l > u {
        l
    } else if u > j {
        u
    } else {
        j + 1
    }
}

/// The cost of a word piece whose letters are `chars[core..end]`, the
/// piece starting at `start` (one earlier when a space or symbol leads).
fn word_cost(chars: &[char], start: usize, core: usize, end: usize) -> u64 {
    let mut ascii = 0u64;
    let mut wide = 0u64;
    for &c in &chars[core..end] {
        if c.is_ascii() {
            ascii += 1;
        } else {
            wide += c.len_utf8() as u64;
        }
    }
    // A run touching a digit is a fragment of a hashed id, not a word.
    let hashed = (start > 0 && is_digit(chars[start - 1]))
        || chars.get(end).copied().is_some_and(is_digit);
    let mut cost = match ascii {
        0 => 0,
        a if hashed && a <= 10 => 1000 + (a - 1) * 450,
        a if hashed => a * 250 + 1000,
        a if (a as usize) < WORD_MILLI.len() => WORD_MILLI[a as usize],
        a => a * 250,
    };
    // Letters outside ASCII: about a token per three bytes.
    cost += wide * 1100 / 3;
    cost.max(1000)
}

/// The cost of a symbol piece whose symbols are `chars[core..end]` (a
/// leading space, when there is one, costs nothing of its own).
fn symbol_cost(chars: &[char], core: usize, end: usize) -> u64 {
    let mut ascii = 0u64;
    let mut wide = 0u64;
    for &c in &chars[core..end] {
        if c.is_ascii() {
            ascii += 1;
        } else {
            wide += c.len_utf8() as u64;
        }
    }
    let cost = match ascii {
        0 => 0,
        1..=3 => 1000,
        4 => 1500,
        a => a * 500,
    };
    // `⟨`, `⟩` and kin: most of a token per byte.
    (cost + wide * 900).max(1000)
}

/// End of a symbol run starting at `j`, with the newlines and `/` the
/// tokenizer folds onto it.
fn symbol_end(chars: &[char], j: usize) -> usize {
    let n = chars.len();
    let mut e = j;
    while e < n && is_symbol(chars[e]) {
        e += 1;
    }
    while e < n && (is_newline(chars[e]) || chars[e] == '/') {
        e += 1;
    }
    e
}

/// The piece starting at `i`: its end and cost in thousandths.
fn next_piece(chars: &[char], i: usize) -> (usize, u64) {
    let n = chars.len();
    let c = chars[i];
    if is_letter(c) {
        let e = word_end(chars, i);
        return (e, word_cost(chars, i, i, e));
    }
    if is_digit(c) {
        let mut e = i;
        while e < n && is_digit(chars[e]) && e - i < 3 {
            e += 1;
        }
        return (e, 1000);
    }
    if c.is_whitespace() {
        let mut k = i;
        while k < n && chars[k].is_whitespace() {
            k += 1;
        }
        // Through the last newline is one piece.
        if let Some(last) = (i..k).rev().find(|&t| is_newline(chars[t])) {
            return (last + 1, 1000);
        }
        // Spaces before a word or a symbol run: all but the last are one
        // piece, and the last leads the next piece.
        let next = chars.get(k).copied();
        match next {
            Some(nc) if !is_digit(nc) => {
                if k - i > 1 {
                    return (k - 1, 1000);
                }
                if is_letter(nc) {
                    let e = word_end(chars, k);
                    (e, word_cost(chars, i, k, e))
                } else {
                    let e = symbol_end(chars, k);
                    (e, symbol_cost(chars, k, e))
                }
            }
            _ => (k, 1000),
        }
    } else if !is_newline(c) && chars.get(i + 1).copied().is_some_and(is_letter) {
        // One symbol leading a word is part of it (`.name`, `"name`).
        let e = word_end(chars, i + 1);
        (e, word_cost(chars, i, i + 1, e))
    } else {
        let e = symbol_end(chars, i).max(i + 1);
        (e, symbol_cost(chars, i, e))
    }
}

#[cfg(test)]
mod tests {
    use super::estimate;

    #[test]
    fn plain_words_cost_about_one_token_each() {
        // `o200k_base`: 9 tokens.
        let t = estimate("the quick brown fox jumps over the lazy dog");
        assert!((9..=12).contains(&t), "{t}");
    }

    #[test]
    fn hashed_ids_cost_more_than_words_of_their_length() {
        // `o200k_base`: `nhve8vehbgm` is 6 tokens, `handlerName` 2.
        let id = estimate("nhve8vehbgm");
        let word = estimate("handlerName");
        assert!(id >= 6, "{id}");
        assert!(word <= 3, "{word}");
    }

    #[test]
    fn json_costs_what_it_costs_not_its_bytes() {
        // Ten cgg-shaped JSON lines. `o200k_base`: 340 tokens; the 0.20.0
        // estimate read 516.
        let line = "    {\"src\": 12, \"dst\": 40, \"site_line\": 88, \"confidence\": \
                    \"high\", \"resolver\": \"intra-file\"},\n";
        let t = estimate(&line.repeat(10));
        assert!((340..=380).contains(&t), "{t}");
    }

    #[test]
    fn empty_is_free_and_the_estimate_is_monotone_in_repetition() {
        assert_eq!(estimate(""), 0);
        let one = estimate("  N1[\"pkg.mod.fn\"] --> N2\n");
        let two = estimate(&"  N1[\"pkg.mod.fn\"] --> N2\n".repeat(2));
        assert!(two >= 2 * one - 1, "{one} {two}");
    }
}
