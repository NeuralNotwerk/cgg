# Vendored SQL token grammar (`sqlproc`)

Written for cgg: `grammar.js` is a dialect-agnostic token grammar
(comments, strings, quoted identifiers, numbers, words, punctuation) that
Db2 SQL PL, PL/pgSQL, T-SQL and MySQL share. The SQL plugin
(`src/plugins/sql.rs`) reads definitions and calls off the token stream,
so one small grammar serves every dialect.

Why not a full SQL grammar: `tree-sitter-sequel` (derekstride) parses
standard SQL but not procedural bodies, and adds ~12 MB to the binary;
dialect grammars exist one per dialect.

`parser.c` and `tree_sitter/*.h` are generated with
`npx tree-sitter-cli@0.26 generate --abi 14` from `grammar.js`, then moved
out of `src/`. To refresh, edit `grammar.js`, regenerate, and move them
again. Same license as cgg.
