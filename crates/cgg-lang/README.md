# cgg-lang — Language plugins for cgg

An internal crate of [**cgg**](https://github.com/NeuralNotwerk/cgg), an
offline, deterministic call-graph generator for 50 languages.

The language layer: detection by shebang, exact file name, OpenAPI/AsyncAPI
and AWS Systems Manager content sniff, extension and `.h` header heuristic; a
tree-sitter parser pool; and 49 `LanguagePlugin` implementations that pull
callables and raw call sites out of a syntax tree.

## You probably want `cgg` instead

This crate is published so that `cgg` can depend on it by version. Its API is
**pre-1.0 and changes freely between minor releases** to serve that one
consumer — it is not designed as a standalone library.

To generate call graphs, use the [`cgg`](https://crates.io/crates/cgg) crate
or the CLI:

```bash
cargo install cgg
cgg ./src -o graph.mmd
```

Licensed Apache-2.0 OR MIT.
