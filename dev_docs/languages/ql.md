# ql

> Written for the plugin's first version (unreleased, after 0.16.0). Claims are checked against the plugin's unit tests (`crates/cgg-lang/src/plugins/ql.rs`, `tests::*`), the frozen golden oracle `four-pr-packets/oracles/02-ql-pairs.md` and the integration test `ql_golden_resolver_edges_and_forbidden_pairs` (`crates/cgg/tests/resolve.rs`), and classified over the pinned CodeQL 2.27 java library (`semmle/code/java`, no CodeQL execution). No category matrix under `matrix/` has a QL row yet.

The QL plugin (`QlPlugin`, `crates/cgg-lang/src/plugins/ql.rs`) covers CodeQL's query language: `.ql` queries and `.qll` libraries. The grammar is the crates.io crate `tree-sitter-ql` 0.23.1, loaded as `tree_sitter_ql::LANGUAGE`; nothing is vendored. One recursive walker records callables, predicate calls, variable declarations and imports. Before it, cgg analyzed no QL at all: `shared/dataflow` was 0 of 100 files (all `unknown-extension`); it is now its 12 `.qll` files, 2,051 callables and 5,484 edges (1,659 cross-file), and `java/ql/lib` is 497 files, 7,902 callables and 50,821 edges.

## 01. Detection & parsing

- **Extensions `.ql`, `.qll`.** No file names, shebangs or content detection.
- **One grammar**, no dialects: `tree-sitter-ql` 0.23.1, pinned exactly (`=0.23.1`). The crate predates `overlay[…]`, a bare header `module;` and the `private` / `override` / `abstract` / `pragma[…]` / `signature` keywords. On the pinned CodeQL 2.27 `semmle/code/java` tree (450 analyzed `.qll` files) 366 are `error` trees (81.3%), 84 parse clean; 7,161 callables and 9,125 edges (4,740 cross-file) come out of the 450. Extraction runs on the error-recovered tree: 345 of the 366 errors still yield definitions (**recovered**, 94.3% of errors); 21 yield none (**failing**, 5.7% of errors). This is grammar recovery, not an edge-accuracy claim: the 16-file integration fixture is exact-edge-tested, the 84 clean files are the supported syntax class, and no per-file corpus edge oracle exists.
- **Skip conditions:** only the generic ones.

## 02. Callables extracted

- **Names:** a QL file is a module named after the file, so every name is qualified by the file's stem, then by each enclosing `module M { … }`: `Flow::step`, `Flow::Inner::deep`, `DataFlowImpl::MakeImpl::Impl::MkStage::Stage::fwdFlow`.
- **Classless predicates** (`predicate p(…)`, `int p(…)`): `FreeFunction`.
- **Member predicates** of `class C`: `InherentMethod`, `<module path>::C::name`.
- **Characteristic predicates** (`C() { … }`): `Constructor`, `<module path>::C::C`.
- **`newtype` branches** (`TFancy(int n) { … }`): `FreeFunction` named for the branch.
- **The `select` clause** of a query (`from … where … select …`): `FreeFunction` `<stem>::select`, where evaluation starts. The grammar also names the `select` and `module` keywords with those kinds; childless nodes are skipped (a query once produced two `select` callables).
- **Predicate aliases** (`predicate p = q/1;`) are callables, exactly once: the grammar puts an alias body on the same `classlessPredicate` node as a declaration.
- **Not callables:** signatures, fields, `abstract`/`override` markers (the predicate itself is extracted), module parameters.
- **Classes** are recorded as `ClassDecl` with their `extends` and `instanceof` types as bases (`Flow::Sink` extends `Node` for `extends DataFlow::Node`).

## 03. Call-site forms

- **`p(x)`:** `call_or_unqual_agg_expr` with an `aritylessPredicateExpr` and a `call_body`; a bare reference.
- **`M::p(x)`:** the qualifier is the receiver hint (`DataFlow`), with any `<…>` instantiation cut.
- **`x.p()`, `this.p()`, `super.p()`, `X.super.p()`:** `qualified_expr`; the receiver is the variable's text, `this`, or the whole `super_ref` (`super`, `X.super`). The qualifier is kept so a base whose short name collides with the caller's own is still chosen correctly. A receiver that is an expression (`f().p()`) is recorded with `dot_call` and no hint.
- **Not recorded:** aggregates without a call body (`count(…)`), casts `x.(T)`, `instanceof` tests, and a paren-less field read `x.f` (this grammar has no rule for it).

## 04. Imports & module resolution

- `import a.b.C` (and `import a.b.C as D`, `private import …`) is an `include` of the file `a/b/C.qll`, resolved like a C include: the path beside the importer, else the files sharing its last segment whose path ends with it. QL re-exports what a file imports, so includes are followed transitively (depth 8); this makes a `private import` visible one file further than QL does.
- `import X::Inner` imports `X.qll` and binds `Inner`; `import M<P>` imports `M`.
- **Aliases are resolved, not just parsed.** `import a.b.C as D` makes `D::p()` the exact path of `C`'s `p`. The alias (or the `::Inner` name) is bound to the file stem, and a missing target is attributed external rather than matched onto a same-named predicate elsewhere. A `module Impl = Make<Input>;` module alias is recorded too, so `Impl::C.super.m()` reaches `Make`'s `C` and its bases.
- **Packs are not resolved.** A module of a CodeQL pack outside the tree (`import java` with no `java.qll` present) binds nothing and is reported as a `third-party` library; `qlpack.yml` is a manifest and cgg reads none.

## 05. Type inference & receiver typing

- **Declared variables:** every `varDecl` (`Expr e`) — parameters, `from` variables, quantified variables, fields — records a local type in the callable declaring it. `s.describe()` with `Sink s` binds to `Sink::describe` (`high`, integration test).
- Return types (`result`), `this`'s type inside a class, and types through casts are not recorded.

## 06. Inheritance, dispatch & overloading

- Class bases are recorded as `ClassDecl` with their written qualifier. A subclass-typed receiver reaches an inherited member, `super.p()` takes the first base, and `X.super.p()` takes the first `p` up `X` — filtered to the class declared at that path, so two bases sharing a short name do not cross. `ql` is in the dead-code inheritance set. QL's virtual dispatch over subclasses is not modelled beyond what `--dynamic-dispatch` does for every language. Predicates are not overloaded by arity in the resolver.

## 07. Scoping & shadowing

- **An unqualified call is not narrowed to the nearest enclosing module.** QL resolves `fwdFlow(…)` inside `module Stage1` to `Stage1`'s predicate; cgg sees every same-named predicate of the file and its includes, so sibling modules' `fwdFlow` fan out at `medium` (`uncertain: candidates`). Seen throughout `DataFlowImplStage1.qll`.

## 08. Macros, preprocessor & codegen

- Not applicable.

## 09. FFI & cross-language links

- None. The link between a QL class and the extractor's database relation (`@expr`) is not modelled.

## 10. Frameworks & entry points

- None. A query's `select` is a callable, not a `<framework-entry>` node.

## 11. Test harness entries

- None. CodeQL's inline-expectation tests (`.expected` files, `InlineExpectationsTest`) are not recognised.

## 12. Dead-code analysis

- Generic only. A predicate called from no query in the tree is reported, which for a library is most of its API: run dead-code over the queries that use it, or treat library predicates as roots.

## 13. Builtins & stdlib tables

- None. Built-in predicates and methods (`toString`, `getLocation` on primitive types, `count`, `strictcount`) are unresolved or external.

## 14. Confidence & certainty

- Generic. Same-file and import-bound unique names are `high`; fan-out among same-named predicates is `medium` with `uncertain: candidates`.

## 15. Dynamic use & reflection

- Not applicable.

## 16. Known gaps & limitations

1. No nearest-module narrowing of unqualified calls (§07).
2. Pack imports outside the tree bind nothing; they are attributed external (§04).
3. `private import` is re-exported (§04).
4. `result` and `this` are untyped (§05).
5. Built-in predicates have no table (§13).
6. No category-matrix rows in `dev_docs/matrix/` yet.
7. Modern syntax is recovered, not parsed: `overlay[…]`, bare `module;`, `private`/`override`/`abstract`/`pragma`/`signature` (§01). A paren-less field read `x.f` is not a call at all.
8. `import M<P>` records `M` only; a call through `P`'s members is not resolved.

## Summary scorecard

| section | support | note |
| --- | --- | --- |
| 01. Detection & parsing | partial | `.ql`, `.qll`; 81.3% of the pinned corpus is an error tree (recovered) |
| 02. Callables extracted | full | classless, member and characteristic predicates, newtype branches, `select`, predicate aliases; module-qualified names |
| 03. Call-site forms | partial | `p()`, `M::p()`, `x.p()`, `this.p()`, `super.p()`; no casts, aggregates without a body |
| 04. Imports & module resolution | partial | in-tree imports and aliases transitive; packs external; `private` re-exported |
| 05. Type inference & receiver typing | partial | declared variables only |
| 06. Inheritance, dispatch & overloading | partial | bases and qualified super; no virtual fan-out |
| 07. Scoping & shadowing | minimal | no module-scope narrowing |
| 08. Macros, preprocessor & codegen | n/a | |
| 09. FFI & cross-language links | none | |
| 10. Frameworks & entry points | none | |
| 11. Test harness entries | none | |
| 12. Dead-code analysis | minimal | generic |
| 13. Builtins & stdlib tables | none | |
| 14. Confidence & certainty | partial | generic |
| 15. Dynamic use & reflection | n/a | |
| 16. Known gaps & limitations | n/a | six listed above |
