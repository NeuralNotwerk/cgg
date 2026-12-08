# ql

> 0.17.1 (`integrate/0171`, 2026-12-08): types and modules named apart from their files resolve (a bare type from another in-tree file, `Inner::deep()`, `Make<Cfg>::inst()`, `module N = M<…>; N::r()`, `class A = B;`), primitive types are a stdlib table (`stdlib/ql.txt`, library `ql-builtins` under `--externals`), signature predicates are types and signature members abstract, a signature-typed receiver never binds an instantiation at `high`, locals are typed per predicate, and an `import` inside `module M { … }` is that module's (§04, §05, §06, §13, §16). Evidence: tests `ql_types_and_modules_named_apart_from_their_files` and `ql_signature_typed_receivers_are_never_high` (`crates/cgg/tests/resolve.rs`), the `ql` row of `crates/cgg/tests/scoped_imports.rs`, fixtures `target/scratch/fx0171docs/ql` and `fx0171docs/sc/ql`.
>
> Re-checked against 0.17.0 (2026-12-08) by fixture: a receiver typed with a bare class name from another file is refused (§05, §16), the `uncertain` causes are listed (§14) and imports are not block-scoped (§04).
>
> Written for the plugin's first release (0.17.0, PR #31 with maintainer fixups). Claims are checked against the plugin's unit tests (`crates/cgg-lang/src/plugins/ql.rs`, `tests::*`), the integration tests `ql_*` in `crates/cgg/tests/resolve.rs` and `ql_qualified_super_is_identical_every_run_and_thread_count` in `crates/cgg/tests/determinism.rs`, and measured over the `.ql`/`.qll` files of github/codeql at 30795091 (no CodeQL execution). No category matrix under `matrix/` has a QL row yet.

The QL plugin (`QlPlugin`, `crates/cgg-lang/src/plugins/ql.rs`) covers CodeQL's query language: `.ql` queries and `.qll` libraries. The grammar is tree-sitter/tree-sitter-ql at d9d6c85, vendored in `crates/cgg-lang/vendor/ql` (provenance and refresh steps in its `PROVENANCE.md`): the crates.io 0.23.1 predates current QL syntax. One recursive walker records callables, predicate calls, variable declarations and imports. Before it, cgg analyzed no QL at all: `shared/dataflow` was 0 of 100 files (all `unknown-extension`); it is now its 12 `.qll` files, 2,051 callables and 2,893 edges (17 cross-file: most of its calls go through module parameters, whose signatures are not concrete predicates), `java/ql/lib` is 495 files, 7,911 callables and 9,099 edges (4,138 cross-file), and the whole CodeQL tree (13,479 `.ql`/`.qll` files) 105,667 callables and 134,443 edges, 59% `high`, in 12.1 s at `--jobs 1`.

## 01. Detection & parsing

- **Extensions `.ql`, `.qll`.** No file names, shebangs or content detection.
- **One grammar**, no dialects: the vendored d9d6c85 grammar (ABI 15, no scanner). It reads `overlay[…]`, a bare header `module;`, `private`/`override`/`abstract`/`pragma[…]`/`signature`, `instanceof` and parameterised modules; the crates.io 0.23.1 it replaced left 20% of the CodeQL tree as error trees.
- **Skip conditions:** only the generic ones.

## 02. Callables extracted

- **Names:** a QL file is a module named after the file, so every name is qualified by the file's stem, then by each enclosing `module M { … }`: `Flow::step`, `Flow::Inner::deep`, `DataFlowImpl::MakeImpl::Impl::MkStage::Stage::fwdFlow`.
- **Classless predicates** (`predicate p(…)`, `int p(…)`): `FreeFunction`.
- **Member predicates** of `class C`: `InherentMethod`, `<module path>::C::name`.
- **Characteristic predicates** (`C() { … }`): `Constructor`, `<module path>::C::C`.
- **`newtype` branches** (`TFancy(int n) { … }`): `FreeFunction` named for the branch.
- **The `select` clause** of a query (`from … where … select …`): `FreeFunction` `<stem>::select`, where evaluation starts. The grammar also names the `select` and `module` keywords with those kinds; childless nodes are skipped (a query once produced two `select` callables).
- **Predicate aliases** (`predicate p = q/1;`) are callables, exactly once: the grammar puts an alias body on the same `classlessPredicate` node as a declaration.
- **Not callables:** signatures, fields, `abstract`/`override` markers (the predicate itself is extracted), module parameters. Since 0.17.1 signature predicates (`signature predicate pick(int x);`) and signature classes are types, not callables, and a bodiless member of a signature module or class carries `abstract` (test `ql_types_and_modules_named_apart_from_their_files`: no `Flow::pick` callable, `Flow::Sig::cfgp` abstract).
- **Classes** are recorded as `ClassDecl` with their `extends` and `instanceof` types as bases (`Flow::Sink` extends `Node` for `extends DataFlow::Node`).

## 03. Call-site forms

- **`p(x)`:** `call_or_unqual_agg_expr` with an `aritylessPredicateExpr` and a `call_body`; a bare reference.
- **`M::p(x)`:** the qualifier is the receiver hint (`DataFlow`), with any `<…>` instantiation cut.
- **`x.p()`, `this.p()`, `super.p()`, `X.super.p()`:** `qualified_expr`; the receiver is the variable's text, `this`, or the whole `super_ref` (`super`, `X.super`). The qualifier is kept so a base whose short name collides with the caller's own is still chosen correctly. A receiver that is an expression (`f().p()`) is recorded with `dot_call` and no hint.
- **Casts:** `x.(T).p()` and `((T)x).p()` are typed receivers of `T` (`<…>` cut); a chained receiver (`a.b().p()`) is a `dot_call` with the receiver's text, and each call of a chain has its own site (the member's name).
- **Arity:** every call records its argument count; predicates are overloaded by arity, so `p(x)` binds only overloads of one parameter.
- **Not recorded:** aggregates without a call body (`count(…)`), `instanceof` tests, and a paren-less field read `x.f`.

## 04. Imports & module resolution

- `import a.b.C` (and `import a.b.C as D`, `private import …`) is an `include` of the file `a/b/C.qll`, the path relative to the importer, else the files whose path ends with it, narrowed to those sharing the longest directory prefix with the importer; several copies none of which is nearer than the analyzed root (every language's `Config.qll`) are none of them, and so is a one-segment `import X` matching only another pack's file when some file declares a module `X` (`import Aliases`). An `import M` naming a module, module parameter or import alias the file declares (`import Input`, `import SsaImplCommon::Make<…>`) is that module, not a file (import kind `ql-local-module`). QL re-exports what a file imports, so the whole import closure is in scope: it is computed once per run (`QlScope`, strongly-connected components over the import graph, a bitset per file), and every QL candidate — bare, qualified, typed or inherited — must be in the caller's file or its closure. This makes a `private import` visible further than QL does.
- `import X::Inner` imports `X.qll` and binds `Inner`; `import M<P>` imports `M`.
- **Aliases are resolved, not just parsed.** `import a.b.C as D` makes `D::p()` the exact path of `C`'s `p`. The alias (or the `::Inner` name) is bound to the file stem, and a missing target is attributed external rather than matched onto a same-named predicate elsewhere. A `module Impl = Make<Input>;` module alias is recorded too, so `Impl::C.super.m()` reaches `Make`'s `C` and its bases, and since 0.17.1 `module N = MakeP<q/1>; N::r(1)` resolves through the alias target (`Flow::MakeP::r`, high). Module aliases are read per file.
- **Types and modules named apart from their files** (0.17.1). The plugin records the type names a file declares (classes, modules, newtypes and their branches, module parameters, signature predicates), and `heads.rs` treats a head the tree declares as in-workspace. Through 0.17.0 every capitalised receiver that was not a `.qll` file stem was refused as `external-module`, so calls through a class, module, newtype or alias of another name (`Inner::deep()`, `Make<Cfg>::inst()`, casts) bound nothing. Test `ql_types_and_modules_named_apart_from_their_files`: `Inner::deep()` and `Make<Cfg>::inst()` bind high; fixture `fx0171docs/ql`: `Inner::deep()` from `Q.ql` through `import A` binds `A::Inner::deep` high. A QL import is recorded as its file, and binds its module name (`import semmle.M` … `M::f()` is semmle's `M`).
- **Scoped to its module** (0.17.1). An `import` inside `module M { … }` is that module's: `QlScope` keeps such imports out of the transitive closure and adds them only for call sites inside the module, and a bare call sees what every import of its file reaches minus only the file's own module imports away from the call. Row `ql` of `crates/cgg/tests/scoped_imports.rs`; fixture `target/scratch/fx0171docs/sc/ql`: `main::A::a` (`import m`) → `m::f`, `main::B::b` (`import n.n`) → `n::f`, both high, and `main::c` binds neither. `import` is never inside a predicate. Through 0.17.0 a nested module's import was read file-wide.
- **Packs are not resolved.** A module of a CodeQL pack outside the tree (`import java` with no `java.qll` present) binds nothing and is reported as a `third-party` library; `qlpack.yml` is a manifest and cgg reads none.

## 05. Type inference & receiver typing

- **Declared variables:** every `varDecl` (`Expr e`) — parameters, `from` variables, quantified variables, fields — records a local type in the callable declaring it. `s.describe()` with `Sink s` binds to `Sink::describe` (`high`, integration test).
- **A bare type declared in another file binds** (0.17.1): with `import A` and `Mid m`, where `A.qll` declares `class Mid extends Root` and `Root` declares `who`, `m.who()` binds `A::Root::who` (`medium`, `name-only`; fixture `fx0171docs/ql`). Through 0.17.0 it was recorded `external-module` and bound nothing (fixture `docs-fx/a/ql/f3`).
- **Locals are typed per predicate** (0.17.1): QL locals and `result` are typed in the enclosing predicate, not file-wide, and `self`/`Self`/`cls` are ordinary variables. A top-level `class A = B;` gives a receiver typed `A` the members of `B`, through the aliases the caller's imports reach (`a.describe()` with `SinkAlias a` → `Flow::Sink::describe`, high, in the test above).
- **Module and predicate parameters** (0.17.1): `Cfg::p()` in `Make<Sig Cfg>` reads through the signature (`Flow::Make::inst -> Flow::Sig::cfgp` high in the test), and parameter types come from the plugin's locals, which see through module parameters (`P::Ap` is `StageParam::Ap`). A predicate parameter (`MakeP<pick/1 q>`) shadows `q(…)` inside the module, whatever the arity.
- **Primitive receivers** (0.17.1): a member call on `string`, `int`, `float`, `boolean` or `date` (`t.toString()`) is built in: it goes to the stdlib bucket and never binds a tree predicate, and a member call never binds a classless predicate.
- `result` has the predicate's declared result type (`Expr getE() { result.getKind() … }`), and casts type their receiver (§03). `this` inside a class is the calling class (`member_of_calling_class`).
- A typed lookup that finds members outside the import closure keeps those in it; when none is in it, the same qualified name in a file the caller sees; when neither, nothing. Over `--fanout-cap` it is refused (`fanout-cap-exceeded`).

## 06. Inheritance, dispatch & overloading

- Class bases are recorded as `ClassDecl` with their written qualifier, read through a sorted index (`QlBasePaths`) so the walk is deterministic. A subclass-typed receiver reaches an inherited member when its type is declared in the calling file or written qualified (`B::Container c`; §05). `super.p()` binds every base that declares `p` at the nearest level, dropping a base that is an ancestor of another candidate's class; two unrelated bases make it `medium`. `X.super.p()` is `X`'s own `p` if `X` declares one, else the nearest declaring ancestor of `X`, resolved to the class at `X`'s path in the caller's file or import closure; over the cap it is refused. `ql` is in the dead-code inheritance set. Virtual dispatch over subclasses is not modelled beyond what `--dynamic-dispatch` does for every language.
- **Overloading:** QL is in `OVERLOAD_ARITY_LANGS` and `binds_same_name_set`; one file's same-named predicates are one overload set, narrowed by arity.
- **Signature-typed receivers** (0.17.1): a receiver typed by a signature class (`Ap` through `import Param` in `Stage<StageParam Param>`) binds the signature's declaration; when a same-named body also survives, the set binds whole at `medium` (`uncertain: candidates`) within the fan-out cap, never one instantiation at `high` (test `ql_signature_typed_receivers_are_never_high`). Through 0.17.0 intra-file dropped the bodiless declaration and bound the one instantiation's body (`Stage2Param::Ap::length`) at `high`.

## 07. Scoping & shadowing

- **An unqualified call takes the innermost enclosing declaration.** Inside `module Stage1`, `fwdFlow(…)` binds `Stage1`'s predicate, not a sibling module's; a name the module does not declare reaches the next enclosing one. Across files, a bare call reaches only top-level predicates (or the members of a module alias) of files in the import closure.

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

- **Primitive types** (0.17.1): `crates/cgg-core/src/stdlib/ql.txt` lists `QlBuiltins`, `boolean`, `date`, `float`, `int` and `string`; a member call on a receiver of one of them is a stdlib call, and `--externals` names the library `ql-builtins` (`STDLIB_LIBRARY_NAMES`, `crates/cgg-core/src/stdlib.rs`; fixture `fx0171docs/ql`: `s.toString()` with `string s` is in `stdlib_calls`). Built-in classless predicates and aggregates (`count`, `strictcount`) have no table and are unresolved or external.

## 14. Confidence & certainty

- Generic. Same-file and import-bound unique names are `high`; fan-out among same-named predicates is `medium`.
- Since 0.17.0 a `medium`/`low` edge in `-t json` carries an `uncertain` cause (`Uncertainty`, `crates/cgg-core/src/graph.rs`). For QL the usual one is `candidates` (a bare `help(x)` with `help` in two imported files binds both at `medium`, fixture `docs-fx/a/ql/f3`); `overloads` arises when arity does not narrow a same-file set.

## 15. Dynamic use & reflection

- Not applicable.

## 16. Known gaps & limitations

1. Pack imports outside the tree bind nothing; they are attributed external (§04).
2. `private import` is re-exported (§04).
3. Built-in classless predicates have no table (§13); primitive types do since 0.17.1.
4. No category-matrix rows in `dev_docs/matrix/` yet.
5. A paren-less field read `x.f` is not a call.
6. `import M<P>` records `M` only; a call through `P`'s members is not resolved.
7. ~~A receiver typed with a bare class name declared in another in-tree file is refused as `external-module`~~: binds since 0.17.1 (§05).
8. On the full CodeQL tree about 40% of edges are `medium`, mostly calls through an untyped chained receiver or a module parameter's signature, which name-match within the import closure.
9. Module aliases are read per file, and an alias nested inside a module is ignored (0.17.1).
10. A predicate parameter shadows every same-named call in its module whatever its arity (§05).
11. The `DataFlow::Node` re-export gap is open (BACKLOG.md, QL).

## Summary scorecard

| section | support | note |
| --- | --- | --- |
| 01. Detection & parsing | full | `.ql`, `.qll`; vendored current grammar |
| 02. Callables extracted | full | classless, member and characteristic predicates, newtype branches, `select`, predicate aliases; module-qualified names |
| 03. Call-site forms | partial | `p()`, `M::p()`, `x.p()`, `this.p()`, `super.p()`, casts, arity; no aggregates without a body |
| 04. Imports & module resolution | partial | in-tree imports and aliases transitive, every candidate import-scoped; packs external; `private` re-exported |
| 05. Type inference & receiver typing | partial | declared variables per predicate, `result`, casts, class aliases, module parameters, primitives (0.17.1) |
| 06. Inheritance, dispatch & overloading | partial | bases, `super`, qualified super, arity overloads; no virtual fan-out |
| 07. Scoping & shadowing | partial | innermost enclosing module; import closure |
| 08. Macros, preprocessor & codegen | n/a | |
| 09. FFI & cross-language links | none | |
| 10. Frameworks & entry points | none | |
| 11. Test harness entries | none | |
| 12. Dead-code analysis | minimal | generic |
| 13. Builtins & stdlib tables | minimal | primitive types only (`stdlib/ql.txt`, 0.17.1) |
| 14. Confidence & certainty | partial | generic |
| 15. Dynamic use & reflection | n/a | |
| 16. Known gaps & limitations | n/a | listed above |
