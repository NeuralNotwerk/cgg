# Vendored Groovy tree-sitter grammar

`parser.c`, `scanner.c` and `tree_sitter/*.h` are generated from
[`dekobon/tree-sitter-groovy`](https://github.com/dekobon/tree-sitter-groovy)
(grammar ABI 15, `tree-sitter-cli` 0.27.2), dual licensed Apache-2.0 OR MIT.
See `LICENSE-APACHE` and `LICENSE-MIT`.

The Groovy plugin parses with it (issue #11). It replaced the unmaintained
`tree-sitter-groovy` 0.1 crate and the same-length source rewrites cgg ran
before it (`groovy_rewrite.rs`). `src/plugins/groovy_next.rs` pins the
shapes the old crate rejected.

**Source:** upstream `main` at
[`b5ddef0`](https://github.com/dekobon/tree-sitter-groovy/commit/b5ddef03c43a85824970801922d042e436bf434b),
the squash merge of PR #132 (2026-12-10), not yet in a release. Its
`src/` and `grammar.js` are identical to `25df746`, the PR's head on
branch `fix/script-field-modifiers` of the fork
[`NeuralNotwerk/tree-sitter-groovy`](https://github.com/NeuralNotwerk/tree-sitter-groovy),
whose commits are listed below (cgg 0.17.1 shipped `50bfd10`). It is
upstream release v0.7.0 (`fc6c8f5`, which carries the five fixes cgg
0.14.0 vendored, upstream PRs #127, #128 and #129) plus these commits:

| Change | Commit |
| --- | --- |
| Script fields after a modifier other than `final` (`@Field static String FOO`, `static def x = 1`); explicit type arguments after a member access (`Type.<T>of()`, also in a parenthesis-free call's receiver); methods with no body and no return type after annotations or modifiers; type annotations on supertypes; `_def_modifier` and `_var_modifier` inlined, which fixes a reparse that disagreed with a parse from scratch (introduced upstream by #128) | `123157c` |
| CHANGELOG, SPECIFICATION and divergences for the above | `50bfd10` |
| Review of #132, finding 1: `?.<T>` and `??.<T>` after an earlier access in a closure call's receiver | `ccd7117` |
| Finding 2: the next-line-parenthesis and lambda-default lookaheads skip type arguments after a dot; `..<` stays a range | `455964e` |
| Finding 3: no top-level wildcard as a member access's type argument (`_access_type_arguments`) | `4584609` |
| Finding 4: `def` and `var` after a script field's modifiers | `01d3fdd` |
| Corpus and highlight tests, comments, SPECIFICATION, divergences, CHANGELOG | `31b55d0`, `25df746` |

v0.7.0 as released is not vendored because its error recovery on a
script-level `@Field static …` (a gap since before #120) is much worse
than the previous vendored commit's: unresolved call sites in one corpus
Hubitat app went from 1,200 to 2,309.

Over 23,237 real Groovy files (the cgg corpus plus apache/groovy,
grails-core and spock), this commit has 122 more error-free files than
v0.7.0 and none newly erroring; `ERROR` bytes fall from 54,640 to
24,208 and `MISSING` nodes from 426 to 404. Against the previous
vendored commit (`59095a0`, branch `cgg/vendor-0.14.0`) it has 238 more
error-free files; 29 trees without an `ERROR` change, 26 by upstream
PR #128 and 3 by upstream PR #129 (a line break ends a parenthesis-free call
before a literal on the next line). Over the 32 corpus repositories with
Groovy, the cgg graph changes in two: `groovy-gradle` (45 edges out, 31
in: `def Type m()` methods and `Type.<T>m()` calls now read as such, so
by-name guesses give way to typed or same-file bindings) and
`app-saplib-jenkins` (5 edges in).

Against `50bfd10` the review round changes no tree over the 23,237
files and no cgg graph over the 39 corpus repositories with Groovy
files; it changes only the forms `groovy_next.rs` pins. `@Field static
Foo` followed by `bar = 1` on the next line still reads as one field
(a documented divergence upstream, like `final Foo` / `bar = 1`).

Not fixed (upstream issue #133): a reparse after typing `{ }` or `<` at
the start of the line after `var x = 1` can differ from a parse from
scratch. cgg never reparses incrementally, so it is not affected.

**Local patch** (applied to the generated C, not to `grammar.js`): every
exported symbol is renamed from `tree_sitter_groovy*` to
`tree_sitter_groovy_dekobon*`, because the `tree-sitter-groovy` crate
exported `tree_sitter_groovy` too and the two could not otherwise link into
one binary while the port was in progress. Kept so that a crate exporting
the plain name never clashes.

`grammar.js` is kept for reference only; it is not compiled.

To refresh: in the fork, `npx tree-sitter generate` (with
`TREE_SITTER_LIBDIR` set to a private directory for any `tree-sitter`
command that compiles the grammar, so a stale shared
`~/.cache/tree-sitter/lib/groovy.so` is never loaded), then from its root

```bash
V=/path/to/cgg/crates/cgg-lang/vendor/groovy
cp src/tree_sitter/*.h "$V/tree_sitter/"
cp grammar.js LICENSE-APACHE LICENSE-MIT "$V/"
for f in parser.c scanner.c; do
  sed 's/\btree_sitter_groovy\b/tree_sitter_groovy_dekobon/g;
       s/\btree_sitter_groovy_external_scanner_/tree_sitter_groovy_dekobon_external_scanner_/g' \
    "src/$f" > "$V/$f"
done
```

and update the commit above.
