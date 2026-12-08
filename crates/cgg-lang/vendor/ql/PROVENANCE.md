# Vendored QL tree-sitter grammar

`parser.c` and `tree_sitter/*.h` are generated from
[`tree-sitter/tree-sitter-ql`](https://github.com/tree-sitter/tree-sitter-ql)
(grammar ABI 15), MIT licensed (see `LICENSE`). The QL plugin
(`src/plugins/ql.rs`, CodeQL's `.ql`/`.qll`) parses with it.

**Source:** branch `main`, commit
`d9d6c853caf0f882e6371e4d4da5817c48c8a8d8` ("build: support ABI 15
bindings", 2026-10-01), the revision `github/codeql`'s own extractor pins.
The files are copied unchanged from that commit's `src/`; the exported
symbol keeps its upstream name `tree_sitter_ql`.

The crates.io `tree-sitter-ql` stopped at 0.23.1, which rejects
`overlay[...]` annotations and a bare `module;` header: over the 2,487
`.ql`/`.qll` files of `github/codeql` HEAD it parses 79.8% without an
error, against 100% for this commit. It cannot be a git dependency
either (`scripts/docs-check.py` check 14: crates.io drops git
dependencies on publish).

`grammar.js` is kept for reference only; it is not compiled. The grammar
has no external scanner.

To refresh: from a checkout of the upstream repository at the new commit,

```bash
V=/path/to/cgg/crates/cgg-lang/vendor/ql
cp src/parser.c "$V/"
cp src/tree_sitter/*.h "$V/tree_sitter/"
cp grammar.js LICENSE "$V/"
```

then update the commit above and rerun the QL tests
(`cargo test -p cgg-lang ql`).
