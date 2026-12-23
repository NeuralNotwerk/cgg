# scala

> Changed after 0.21.0, against the notes below. Locals and fields are typed from their annotation or value (`new T`, `T(…)`, `make()`, `T.member`; §05), so `val x = new A(); x.m()` is `A::m` at `high`. Import clauses are split into one record per name, renames of members included (§04). A bare `Foo(args)` reaches a companion's own `apply` (§03), `new Foo` the constructor. A class with no members takes part in inheritance. A named `def` inside a method is a node called only from its own block (§02). A receiver of an imported type from outside the tree gets no by-name edges. A chain of members of an object (`Config.db.get()`) is typed by its last member (§05). Tests: `crates/cgg/tests/value_types.rs`.
>
> 0.17.1 (`integrate/0171`, 2026-12-08): a call through a type or object an explicit import names (`import p.Util` … `Util.f()`, renamed selectors too) binds that package's type's member, up its bases, or is external when neither the import nor its package is in the tree (`LibIndex::resolve_scala_receiver`); certainty counts only the types of the kind the call picked (an object and its companion class share a name), copies of a path read packages before distance, and `--externals` reads import selectors the way the resolver does (§04). Evidence: test `scala_explicit_import_binds_only_that_package_type` (`crates/cgg/tests/resolve.rs`); re-runs of `docs-fx/c/scala/scoped2`, `scoped3`; fixture `target/scratch/fx0171docs/scala`.
>
> Re-checked against 0.17.0 (2026-12-08): an `import` in a block or a class, object or trait body now applies only there (0.16.1), inheritance fan-out (`--dynamic-dispatch`, `--dead-code`) resolves a base by package and import and drops a pair whose parameter counts cannot meet (0.16.1), and `-t json` edges below `high` carry an `uncertain` cause (0.17.0). `file:line` citations were moved with the code through the 0.15.1→0.17.0 diff; ones marked as drifted before still may be.
>
> Re-checked against 0.15.1 (2026-12-04): case-class members are synthetic `derive:scala.case` callables (0.15.0), `val`/`var` fields and class parameters type their receivers at `high` (0.15.1) while locals stay untyped, ZIO Test, `@main`, Scala.js exports, Slick, Flink and LangChain4j rules exist (18 rules), `@native` classifies as a JNI import, and gRPC stub and HTTP client links reach Scala.
>
> Revised 2026-11-25 against cgg 0.13.3: primary and auxiliary constructors are callables reached by `new`, call-form construction, `this(…)` and `extends Base(x)` (WS21/WS22), method values are references (WS26), `override` is recorded (WS20), and arity-narrowed overloads bind at `high`. `file:line` citations not otherwise revised date from the 0.11.0 audit and may have drifted.

The Scala plugin is `ScalaPlugin` in `crates/cgg-lang/src/plugins/scala.rs` (1,039 lines including inline tests). It is one recursive tree walker, `ScalaWalker::walk` (scala.rs:72-255). The walker keeps three stacks:

- a scope stack of named `class` / `object` / `trait` definitions;
- a stack of the enclosing type's bases;
- the `package` currently in effect.

The grammar is the crates.io crate `tree-sitter-scala = "0.26"` (Cargo.toml:106; `tree_sitter_scala::LANGUAGE`, scala.rs:21-23). Nothing is vendored. One grammar parses both Scala 2 and Scala 3 syntax. Fixture f3 `S3.scala` parsed `enum`, `given … with`, `extension` and indentation-based `object Runner:` with `parse_status: ok`.

Scala has no dedicated resolver kind. It runs the generic `intra_file` → `cross_file` pipeline, with Scala-only branches in these places:

| Area | Where |
| --- | --- |
| Library scope: type table, imports, bases, bare calls (WS14b) | `libscope.rs` (`build_scala`, `scala_base`, `resolve_scala_bare`, `scala_member`, `scala_import`) |
| External-head refusal, implicit packages | `heads.rs` (`scala_owners`, `scala_package_head`, `scala_import_bindings`) |
| Bare-call scope, imported objects, anchoring | `cross_file.rs` (`bare_call_reaches`, `scala_wild`, `anchored`, `narrow_owner_paths`, `super_owner_may_be_anonymous`) |
| Lexical nesting, overload sets, abstract-stub drop | `intra_file.rs` |
| `INHERITANCE_LANGS`, `free_variant_is_member` | `dispatch.rs` |
| Arity narrowing, callback types | `type_hints.rs` (`OVERLOAD_ARITY_LANGS`, `accepts_arity`, `callback_param_types`) |

The plugin overrides no `signals()`, so it declares every `PluginSignals` bit false (default at cgg-lang/src/lib.rs:677-679). From its `ExtractCtx` it reads only `reference_sites` (scala.rs:35, 45): method values (§03) and `FileFacts::data_members` (its `class_fields` names, scala.rs:45-54) are recorded only when it is set. Eighteen `RuleSpec`s in `crates/cgg-core/src/frameworks/rules.rs` have `language: "scala"` (0.15.1; twelve at 0.13.3).

Fixtures used below are `f1` … `f8` under `<scratch>/parity/scala/`. They were run with `target/release/cgg` 0.11.0 (branch `remediate/cross-language`). The dump helper is `dump.py` in the same directory: `E` lines are edges, `U` lines are audit records.

## 01. Detection & parsing

- **Extensions `.scala` and `.sc`** (scala.rs:15-17).
  - Fixture f1: `scripts/run.sc` was detected `extension:.sc`, and its `def scriptFn()` was extracted.
- **Shebang `scala`** (scala.rs:18-20; test `plugin_loads`, scala.rs:843).
  - Fixture f1: an extensionless `scripts/runme` starting `#!/usr/bin/env scala` was detected `shebang:scala`. `S::main` → `S::hello` bound `high`.
- **Content detection**: none. `crates/cgg-lang/src/detect.rs` contains no `scala` string.
- **Not detected**:
  - `.sbt` build definitions and `.mill` files: they are not in the extension list (scala.rs:16).
  - The `.scala.html` Twirl templates Play uses: not detected as Scala (unverified).
- **Grammar**: a single grammar. There is no `ts_language_for` override, so `.sc` worksheets and `.scala` files share it. The grammar accepts Scala 3 indentation syntax (fixture f3: `object Runner:` with indented `def`s; `Runner::run` → `Runner::helperIndented` bound `high`).
- **Re-parse / fallback**: none. Scala has no conditional compilation, and the plugin has no error-recovery path. A tree with errors is walked as it is.
- **Skip conditions**:
  - Depth: a tree deeper than `MAX_TREE_DEPTH` = 4000 is skipped as `TooDeep` (crates/cgg/src/lib.rs:157, 454). This applies to every language.
  - Long lines: `max_line_bytes()` is not overridden, so no `LongLine` skip applies to Scala (`crates/cgg-lang/src/lib.rs:686-688`, default `None`).
  - Minified files: `MINIFIED_LINE_BYTES` = 2000 (crates/cgg/src/lib.rs:161) gates only the generic `locals::collect`, and Scala has a locals table (section 07).
- **Test-file classification** (`cgg_core::classify_test_file`):
  - A Maven/sbt `src/test/` path counts for `java | kotlin | scala | groovy` (crates/cgg-core/src/testfile.rs:61-66).
  - File names `*Spec.scala` and `*Test.scala` count (testfile.rs:118).
  - The generic directory rule also applies.
  - `*Suite.scala`, the conventional ScalaTest name, is not matched by name (testfile.rs:118). Such a file is a test file only if it lives under `src/test` or another test directory.

## 02. Callables extracted

Qualified names join the scope stack with `::` (`qn`, scala.rs:64-70). The stack holds only named `class_definition`, `object_definition` and `trait_definition` nodes (scala.rs:133-172). **The package never enters the qualified name**: `org.y.core.Svc.handle` is `Svc::handle`. The package is recorded separately, on `TypeSpan::package` (scala.rs:150-158) and as a `scala-package` import record (scala.rs:94-100).

Every definition except an abstract one is recorded as `DefVariant::FreeFunction`. JSON shows it as `"kind": "function"`; the audit shows `freefunction`. The resolver treats an owner segment in the name as what makes it a member (`dispatch::free_variant_is_member`, dispatch.rs:522-524; `bare_call_reaches`, cross_file.rs:5764).

Supported shapes:

- **Methods of a class, object or trait.** `class Svc { def handle(x: Int): Int = x }` → `Svc::handle`.
  - Evidence: scala.rs:173-183; test `trait_methods_are_owned_by_the_trait` (scala.rs:882). Fixture f1 extracted `Square::area`, `Point::norm`, `Square::apply`, …
- **Companion objects** are a separate scope with the same name. `object Square { def apply(…) }` → `Square::apply`, which shares the `Square::` owner with the class's members in the qualified name.
  - `TypeSpan` keeps them apart by `kind` (`class` vs `object`) (test `types_packages_and_constructor_delegation`, scala.rs:615-646).
  - Fixture f1 printed `Square::area` (class) and `Square::apply` (object) under the same owner text.
- **Nested types** extend the scope stack. `object Ext { implicit class RichInt(…) { def double … } }` → `Ext::RichInt::double` (fixture f2).
- **Abstract members.** `def area(): Double` with no body is a `function_declaration`. It is recorded as `DefVariant::TraitMethod` (JSON kind `method`) tagged `abstract` (scala.rs:184-201; test `abstract_defs_are_bodiless_declarations`, scala.rs:900).
  - It is recorded only inside a type. A top-level bodiless `def` is skipped (scala.rs:194; same test).
  - `@native def nativeFn(i: Int): Int` is also a bodiless declaration, so it becomes `abstract` with attribute `@native` (fixture f4).
- **Constructors** (WS22). The primary constructor of a class with a parameter list is a `DefVariant::Constructor` named after the class (`Square::Square`), spanning the class header, its parameters and the base-constructor arguments but not the body (`record_primary_constructor`, scala.rs:602). An auxiliary `def this(…)` is also a `Constructor` named `Square::Square` (scala.rs:193-204). A class written without a parameter list has no constructor node. Test `constructors_and_constructions_are_recorded` (scala.rs:983). 0.13.3 fixture `<scratch>/lang-docs/scala/f1`: `Square::Square` at lines 3 and 4, `Point::Point` for a case class.
- **Operator methods.** `def +(o: Square)` → `Square::+`; `def unary_- : Square` → `Square::unary_-` (fixture f1).
- **Parameterless defs.** `def size: Int = 4` → `Square::size`. This is the shape paren-less sites can bind to (section 03).
- **Nested (local) defs.** `def main(…) = { def nested(x: Int) = … }` → `Main::nested`. The enclosing function is not part of the name (fixture f1; nesting is handled by span, section 07).
- **Overloads.** Two `def ov(…)` in one object both become `Ops::ov` with distinct spans (fixture f4: `Ops::ov` at lines 17, 18, 19).
- **Curried and implicit parameter lists** are kept in `signature_hint` (`super::extract_signature`, scala.rs:355). Fixture f4: `def curried(a: Int)(b: Int)` and `def implicitP(a: Int)(implicit ctx: String)` were both extracted.
- **Scala 3 top-level defs.** `def topLevel3(i: Int)` at file level → `topLevel3`, with no owner (fixture f3).
- **Script files.** `.sc` top-level `def scriptFn()` → `scriptFn` (fixture f1).
- **Attributes.** Annotations preceding a def are collected by the shared collector `attrs::collect_with_preceding` (attrs.rs:70). The attribute string keeps its arguments. Fixture f3: `@FunctionName("hello")`, `@deprecated("x", "1")`, `@Test`.
- **`override`** (WS20): the `override` modifier is recorded as the `override` attribute (`attrs::with_override_marker`, scala.rs:449; test `override_modifier_is_recorded`, scala.rs:778). It does not count as attribute capture.
- **Bases** are read by `attrs::base_types_with_ctor_args` (attrs.rs:328; scala.rs:138-139). They go on every `DefRecord::base_types` of the type (scala.rs:345-347) and on `TypeSpan::bases`.
  - A base written with constructor arguments (`extends Compactible[Entry](v, spark, p) with Mixin`) is kept with its type arguments (test `a_base_with_constructor_arguments_is_recorded`, scala.rs:969).
- **Case-class members** (0.15.0): `copy`, `apply`, `unapply`, `equals`, `hashCode` and `toString` are synthetic `derive:scala.case` callables (`plugins/generated.rs`). Fixture (0.15.1, audit `fx/m08/scala`): `c.copy` and `C.apply` bind high. Since 0.16.0 `-t json` marks these nodes `synthetic_kind: "generated"` (every `derive:` node, `graph.rs`).
- **Anonymous classes.** `new T { … }` is recorded as a `TypeSpan` of kind `anon`, with bases `T` (scala.rs:106-131). It does not get its own scope.

Not supported, or only partly:

- **No callable for a class, object or trait itself.** Since WS22 a primary constructor is a callable (above), but only for a class with a parameter list, and it spans the header only.
  - Code in a class body (field initialisers, `test("…") { … }` registrations, `lazy val`) belongs to no callable (section 03).
  - The `play-module` gap text says the same (rules.rs:5545-5561).
- **`val` / `var` / `lazy val` function values are not callables.** Examples: `val f = (i: Int) => …`, `val index = Action { … }`, `val routes: Route = …`. Only `class_fields` records them (scala.rs:207-237).
  - Evidence: fixture f3 `val f: Int => Int` has no node. The `play-mvc` and `akka-http` gap texts say the same (rules.rs:5540, 5583).
- **Lambdas and partial functions are not callables.** Their call sites are attributed to the enclosing def by span (fixture f2: a call inside `withAnimal(d => d.bark())` is an edge from `Zoo::main`).
- **Anonymous-class members are named under the enclosing class.**
  - Fixture f2: `new Runnable { def run() = speak() }` inside `Dog::run` produced a second callable also named `Dog::run`.
  - The `anon` TypeSpan does not push a scope (scala.rs:108-131).
- **Scala 3 `enum`, `given … with` and `extension` members get no owner.** These node kinds are not scopes in the walker.
  - Fixture f3: `enum Color: … def label` → `label`; `given intOrd … def compare` → `compare`; `extension (s: String) def shoutIt` → `shoutIt`.
- **`DefRecord::visibility` is always empty** (scala.rs:444, 593). `private` and `protected` are not read.
- **No `FileFacts::classes` (`ClassDecl`) records.** Scala is not in `CLASS_RECORDS_ARE_EXACT` (dispatch.rs:165). Type information exists only as `TypeSpan`s.

## 03. Call-site forms

Calls are recorded from `call_expression` (`record_call`, scala.rs:389-450) and from paren-less positions (`record_paren_less`, scala.rs:298-325; `paren_less_position`, scala.rs:745).

Supported:

- **Bare call.** `helperFn(1)` → name `helperFn`, empty receiver, with arity.
  - Test `member_calls_split_receiver_and_paren_less_sites_are_marked` (scala.rs:809).
- **Member call.** `b.m()` → `m` through receiver `b`. It is never one name `b.m` (scala.rs:401-424; same test). The CHANGELOG records the fix (CHANGELOG.md:826).
- **`this.m()`.** The receiver is `this`, which the Scala bare-call path treats as bare (cross_file.rs:6694-6696). Fixture f2: `this.speak()` → `Dog::speak` `high`.
- **Chained / dotted receivers.** `a.b.m()` keeps `a.b` as the receiver text, whitespace removed (`receiver_text`, scala.rs:334).
- **Construction as receiver.** `new Auction(1).behavior(2)` → receiver `Auction`, flagged `typed_receiver` (scala.rs:260-296; test at scala.rs:536-541). `new Box[Int]()` reads as `Box` (scala.rs:272-277).
  - Fixture f1: `(new Square(1.0)).area()` → `Square::area` `high`.
- **Cast as receiver.** `o.asInstanceOf[Foo].m()` → receiver `Foo`, typed. This uses `receiver::peel` with `generic_function` and `CAST_INTRINSICS` (receiver.rs:211-225; stdlib.rs:45).
  - Fixture f1: `s.asInstanceOf[Square].area()` → `Square::area` `high`.
- **Call-form construction as receiver.** `Foo(…).m()` is an instance of `Foo`, because Scala constructs by call (`constructs_by_call`, receiver.rs:47-51).
- **Explicit type arguments.** `f[Int](1)` and `b.m[String](2)` are recorded as `f` and `m`: the `generic_function` wrapper is unwrapped (scala.rs:393-400; test `explicit_type_argument_calls_strip_the_arguments`, scala.rs:953). Fixture f1: `generic[Int](3)` → `Main::generic` `high`.
- **Auxiliary-constructor delegation.** `this(…)` inside `def this` is recorded as a call named after the enclosing class, never `this` (test `types_packages_and_constructor_delegation`). Since WS21/WS22 it binds the primary constructor and never the constructor it is written in (`not_def`). 0.13.3 fixture `<scratch>/lang-docs/scala/f1`: `Square::Square@4 → Square::Square@3` high.
- **Constructions** (WS22). `new Box(1)` / `new Box[Int]()` / `new Base(3) { … }` are recorded as a typed call of the type's constructor with arity (`record_construction`, scala.rs:663), and a call-form `Point(1, 2)` reaches the constructor too. `extends Base(x)` in a class header is a `super` call from the primary constructor with the argument count (scala.rs:609-628). 0.13.3 fixtures: `Point(1, 2)` → `Point::Point` high; `new Kid2(1)` → `Kid2::Kid2` high; `Kid2::Kid2 → Base::Base` medium (`<scratch>/lang-docs/scala/f1`, `f2`). A construction of a type with no constructor node (a class without a parameter list, an outside class) is an unresolved site.
- **Arity.** A parenthesised argument list sets `RefRecord::arity`. A block argument (`f { … }`) leaves it unknown (`call_arity`, scala.rs:701; test `a_base_with_constructor_arguments_is_recorded` asserts `Some(2)`).
- **Paren-less sites.** These are a bare `helper` or a `b.size` in an evaluated position: a block statement, an argument, an operand, a definition value, a branch, an interpolation, a receiver (scala.rs:466-487). They are recorded with `paren_less: true` (scala.rs:316-324).
  - `value_refs::prune_paren_less` (value_refs.rs:443) keeps a site only when some parameterless `def` of that name exists (`declares_no_parameters`, value_refs.rs:91-100; test `paren_less_sites_survive_only_for_parameterless_callables`, value_refs.rs:605).
  - A paren-less site that binds nothing leaves no audit record (crates/cgg/src/lib.rs:1073-1079).
  - Fixture f1: bare `lazyThing` → `Main::lazyThing` `high`. Fixture f5: bare `size` → `A::size` `high`; `b.size` with `b: Box` a parameter → `Box::size` `high`.
- **Calls inside string interpolation.** `s"${max2(3)}"` is recorded (`interpolation` is an evaluated position for paren-less sites; call_expression is walked everywhere). Fixture f4: `max2(3)` bound at L37.
- **Calls inside lambdas, `for` comprehensions, `match` cases and `foldLeft` closures** are recorded and attributed to the enclosing def (fixture f3 L20; fixture f4 L38-39).

Not supported, or only partly:

- **Curried / multi-argument-list calls record a garbage outer name.** In `curried(1)(2)` the outer `call_expression`'s function is itself a call, and its text becomes the name.
  - Fixture f4: an external record named `curried(1)` (and `List(1).foldLeft(0)`) next to the correct inner `curried` edge.
  - Fixture f3: a ScalaTest `test("handles") { … }` produced an external record named `test("handles")`.
  - Cause: `record_call` (scala.rs:525) uses the callee's text for any non-field callee. Still reproduced on 0.13.3 (`curried(1)(2)` → external `curried(1)`).
- **Infix method calls are not recorded.** `1 max2 2`, `s + q` and `a max b` produce no reference (fixture f4 L30, fixture f1 L48; there is no `infix_expression` arm in `walk`).
- **Prefix operators are not recorded.** `-s` → `unary_-` produces no reference (fixture f1 L49).
- **`apply` sugar is not linked.** `Ops(3)` stays `no-candidate-in-file` and never reaches `Ops::apply` (fixture f4 L24). When the class has a constructor, `Square(3.0)` now binds the class's constructors (medium, two constructors of one argument each) rather than the companion's `Square::apply`, which is what Scala calls (0.13.3, `<scratch>/lang-docs/scala/f1`). `Ops.apply(4)` written out does bind (fixture f4 L25, `high`).
- **Calls through a local function value.** `val g = …; g(1)` and `val f: Int => Int; f(2)` land in the **external** bucket, not as `shadowed-by-local` (fixtures f3 L19, f4 L32). The `f(new Dog)` parameter call in fixture f2 L35 does the same.
- **Method values** (WS26, supported since 0.11.1). Under `--reference-edges` or `--dead-code`, `xs.map(parse)`, `inc _`, `obj.m _`, `f andThen g`, a `val` initializer and a returned value are `value_ref` sites, bare or through their receiver (`record_method_value`, scala.rs:386-413; `value_position`, scala.rs:731; test `method_values_are_reference_sites`, scala.rs:1057). A name in a value position is recorded both ways, and `prune_paren_less` keeps the paren-less call and drops the value reference when a parameterless `def` of that name exists. `val`/`var` members and class parameters go to `data_members` and are reads, bare or through a receiver (`MEMBER_DATA_READ_LANGS`); an `x.m` value through an untyped variable binds only through its type; a method value outside any callable credits only its own file's callables. 0.13.3 fixture `<scratch>/lang-docs/scala/f1`: `List(1).map(inc)` and `val f = inc _` give `Main::main → Main::inc` `reference` high.
- **Paren-less member access through a local `val`.**
  - `val b: Box = new Box(1); b.size` and `val c = new Box(2); c.size` bound nothing (fixture f5b).
  - In fixture f5, with an `object B` in the same file, `b.size` bound to **`B::size` at `high`**. That is a false high (see section 14). The mechanism was not confirmed.
- **Paren-less call to a def declared with `()`.** `helper` for `def helper()` is dropped as a value read, by design (fixture f5 L17; value_refs.rs:91-93). Scala 2 auto-application would call it.
- **Registrar arguments**: none. The plugin does not use `registrar.rs`, and user-supplied registrar verbs are ignored.
- **Calls in a class body, an `object` body or `.sc` top level** have no enclosing callable. They are audited `no-enclosing-callable` (fixture f1: `compute` at L20 from `val lazyVal = compute()`; `scriptFn` in `run.sc`). Dead code roots their targets (section 12).

## 04. Imports & module resolution

- **Import records.** `import_declaration` is recorded with kind `import`, and the path is the node text with `import` stripped and whitespace removed (`record_import`, scala.rs:366-387). So `import a.b.{X, Y => Z}` becomes `a.b.{X,Y=>Z}`.
- **Scoped imports** (0.16.1). An `import` inside a `block`, `indented_block`, `template_body` or `with_template_body` carries that node's span (`ImportRecord::scope`, `super::import_scope`, scala.rs `record_import`), and a call sees the file's top-level imports plus the scoped ones enclosing it; one at the top of the file or of a `package p` clause is file-wide. Fixture `docs-fx/c/scala/scoped` (0.17.0): `def a() = { import p.Util._; f() }` → `p`'s `Util::f`, a sibling `def b() = { f() }` binds nothing (it used to see `a`'s import), and `class K { import q.Util._; def c() = { f() } }` → `q`'s `Util::f`. CHANGELOG 0.16.1: over the corpus 121 Scala edges dropped and 7 added.
- **Package records.** A `package a.b` clause is recorded as an import of kind `scala-package`, and the package path is chained across successive clauses (`package org.ex` then `package sql` → `org.ex.sql`).
  - A block `package a { … }` applies only inside the block and is **not** recorded as an import (scala.rs:75-104; test `types_packages_and_constructor_delegation`).
  - The plugin does **not** write `FileFacts::packages`. The heads and libscope code read `scala-package` imports instead (heads.rs:129-143; libscope.rs:803-812).
- **Package objects.** `package object core { def pkgFn }` in `package.scala` → `pkgFn` with no owner (fixture f3).
  - An owner-less def is reachable by bare name only through an import of its package, and only from a file whose stem is `package` (cross_file.rs:5027-5038). Fixture f3: `import org.y.core._; pkgFn(4)` → `pkgFn` `medium`.
- **Import forms the binding tables understand** (`scala_import_bindings`, heads.rs:1124; test `scala_import_bindings_follow_selectors`, heads.rs:1485; `scala_import`, libscope.rs:2540):
  - `a.b.C` binds `C`.
  - `a.b.{C, D => E}` binds `C`, and binds `E` as `a.b.D`.
  - `a.b._` / `a.b.*` / `{_}` are wildcards.
  - `D => _` hides a name.
  - heads.rs splits `import a.b, c.d` into its clauses. libscope's `scala_import` does not (libscope.rs:2540 has no top-level comma split), so a multi-clause import gives libscope one mangled exact binding (code reading, not run).
- **Wildcard-imported objects.** `import a.b.Owner._` / `import a.b.Owner.m` brings an object's members, and those of its bases, into bare-name scope (`scala_wild`, cross_file.rs:2425-2436 and 4207-4237).
  - Fixture f1: `import com.ex.util.Helpers._; helperFn(1)` → `Helpers::helperFn` `medium`. `Helpers.util1()` → `high`.
  - Test `scala_bare_call_reaches_bases_and_imported_objects_only` (cross_file.rs:17394).
- **Relative imports.** `import util.X` inside `a.b` is kept as a possible tree import when its head is a declared package segment (`jvm_segments`, heads.rs:88-91 and 600-611).
- **Imports from a value.** `import spark.implicits._` is not a package root (heads.rs:613-619; test `a_scala_import_from_a_value_is_not_a_package_root`, crates/cgg/tests/resolve.rs:3363).
- **External-module refusal** (`heads.rs`). Scala is one of the `external_head` languages (heads.rs:795).
  - An import whose package the tree does not declare (`jvm_workspace`), and whose head is neither a package segment nor a Scala owner or member `val`, marks its bound names external (heads.rs:626-638).
  - Fixture f1: `import org.json4s.jackson.JsonMethods.{render}; render(1)` → external.
  - A bare call to a name explicitly imported from outside the tree is external in `resolve_scala_bare` (libscope.rs:994).
- **Implicit packages.** A receiver headed by `scala`, `java`, `javax`, `math`, `collection`, `concurrent`, `util`, `io`, `sys`, `reflect`, `annotation` or `runtime` (`SCALA_IMPLICIT_PACKAGES`, stdlib.rs:71-84) is external when nothing in the tree binds the head (`scala_package_head`, heads.rs:908). Non-root heads are reported as `scala.<head>` (`SCALA_ROOT_PACKAGES`, stdlib.rs:681).
  - Test `scala_calls_through_standard_and_dependency_packages_are_external` (crates/cgg/tests/resolve.rs:3250).
  - Fixture f1: `math.ceil(1.0)` → external. Fixture f2: `java.util.UUID.randomUUID()` and `scala.util.Try(1)` → external.
- **Workspace vocabulary.** It is built from `scala-package` imports, `class_fields` names and the owner segments of Scala qualified names (`WorkspaceVocab::build`, heads.rs:129-143 and 183-188).
- **Scoped lookup file match.** Scala imports point `ScopedSimple` at the imported package directory only when they can name a package-object member: a wildcard or a lowercase selector (cross_file.rs:2209-2227, 2411-2413).
- **Type anchoring.** A typed-receiver candidate counts as anchored when no import names the type, or when the candidate's **file path contains the imported package as a directory path** (`anchored`, cross_file.rs:5700-5717).
  - Fixture f3, with directories that mirror the package (`src/main/scala/org/y/core/Svc.scala`): `s.handle(1)` → `high`.
  - Fixture f2, with directories that do not (`a/Base.scala` for `org.x.a`): `a.speak()` → `medium`.
- **Not supported, or only partly:**
  - ~~Renamed-import receivers are not followed~~ (fixture f1 L45, through 0.17.0). At 0.17.1 `import com.ex.util.{Tools => T, Other}; T.tool()` binds `Tools::tool` `high`, as `Other.go()` does (fixture `target/scratch/fx0171docs/scala`).
  - **Scala 3 top-level defs are unreachable from other files, even when imported explicitly.** Fixture f8: `import p._; top3(1)` and `import p.top3; top3(1)` are both `candidates-in-other-files` (still so on 0.13.3, `<scratch>/lang-docs/scala/f2`). Only a file named `package.scala` qualifies (cross_file.rs:5030-5037, whose comment reads "Scala 2 has no top-level `def`").
  - **Scala → Java calls in the same tree do not resolve.** The JVM language family is commented out (crates/cgg-core/src/lang_family.rs:32).
    - Fixture f6: `j.jm()` with `j: org.v.J` (a Java class in the tree) and `J.js()` were both `no-candidate-in-file`, and the Java methods became dead-code findings.
  - **No manifest reading** (`build.sbt`, `build.sc`). `manifest.rs` has no Scala branch (grep).
  - **An unknown capitalised receiver head is reported external, not unresolved.** Fixture f2: `UnknownThing.call()` → external. The exact rule that fires was not confirmed.
  - **`not-in-imported-module`** (modules.rs) is not used for Scala: modules.rs has no Scala branch (grep for `scala` in modules.rs: none).

## 05. Type inference & receiver typing

- **Parameters.** `def go(s: Svc)` types `s` through the generic `name: Type` reader (type_hints.rs:2015 comment). `cgg_core::declared_type` strips `Foo | Null` / `Foo | Nothing` (`NULL_TYPE_MEMBERS`, stdlib.rs:136; test at annotation.rs:187; type_hints.rs:3675).
  - A union of two real types stays untyped (type_hints.rs:3675-3677).
  - `Option[Foo]` stays a container (annotation.rs:233; the stdlib.rs:99-104 comment says this is on purpose).
  - Fixture f2: `n: Animal | Null; n.speak()` → `Animal::speak`. `o: Option[Animal]; o.get.speak()` fell back to by-name fan-out over `Dog::speak` and `Cat::speak` at `medium`.
- **Top types.** `Any`, `AnyRef` and `AnyVal` say nothing about the receiver (`TOP_TYPES`, stdlib.rs:152). Fixture f7: `x: Any` → `fanout-cap-exceeded` (6).
- **Locals were untyped through 0.21.0**: annotated and constructed `val`s fan out by name (0.15.1 fixture: `val x: A = new A(); x.m()` and `val y = new A(); y.m()` each give `A::m` + `B::m` medium). The 0.11.0 reading that they were typed at `medium` (fixture f1 L36 `s.area()`, f3 L15, f2 L39) was by-name fan-out landing on one candidate.
- **Fields and constructor parameters** (0.15.1): `val`/`var` members and class parameters type `f.m()` and `this.f.m()` in the class's methods through `plugins::record_member_fields` (high). Fixture: `zp.m()`, `zq.m()` and `this.zq.m()` → `A::m` high. `class_fields` itself is still not read by type propagation.
- **Casts and constructions as receivers** are marked `typed_receiver` (section 03; scala.rs:286-296).
- **Typed closure parameters and typed patterns** are recorded by span in `FileFacts::scoped_types`. This covers `(d: Dog) => d.bark()` (lambda `bindings`) and `case d: Dog => d.bark()` (`typed_pattern`) (closure_types.rs:53-75, 131-135, 197; test `scala_typed_lambdas_and_patterns_are_scoped`, closure_types.rs:397). They win over every other binding.
  - Fixture f2 L16-17: both → `Dog::bark` `high`.
- **Untyped closures passed to a typed callback.** `withAnimal(d => d.bark())`, where `def withAnimal(f: Dog => Unit)`, takes `Dog` from the callee's `=>` type (`callback_params_of` / `callback_param_types`, type_hints.rs:1202-1273; test `an_untyped_closure_takes_the_callees_declared_callback_types`, type_hints.rs:5927).
  - A type parameter (`T => Unit`), a top type (`Any => Unit`) or an arity mismatch leaves the closure untyped (near-miss cases in the same test).
  - Fixture f2 L37: `Dog::bark` `high`.
- **Implicit receivers**: not applicable. `settle_implicit_receivers` is Kotlin-only (CLAUDE.md, cgg-resolve step list). Scala implicit conversions and implicit classes are not modelled: fixture f2 `3.double`, with `implicit class RichInt`, bound nothing. The CHANGELOG notes 741 corpus sites that reach an implicit-class extension or a Java interface method as `candidates-in-other-files` (CHANGELOG.md:1491-1493).
- **Weak receiver types** (`weak_receiver_type`): not set by the Scala plugin (grep: no `weak_receiver_type` in scala.rs).
- **Not supported:**
  - The return type of a call used as a receiver (`pick().q()`) was not typed. Fixture f7 `val w = pick(); w.q()` → `fanout-cap-exceeded`.
  - Self-types (`self: T =>`) are not supported (CHANGELOG.md:1351).
  - `MAYBE_TYPE_WRAPPERS`, `UNION_TYPE_CONSTRUCTORS` and `CALLBACK_TYPE_CONSTRUCTORS` have no Scala entries (stdlib.rs:99-147). Scala's `=>` callback syntax is parsed directly instead (type_hints.rs:1251-1273).

## 06. Inheritance, dispatch & overloading

- **Base records.** Every def carries its enclosing type's bases (scala.rs:345-347). Every type has a `TypeSpan` with its kind, its bases, its package and its dotted path (`Outer.Inner`) (scala.rs:141-159).
- **Bases resolved through imports** (WS14b). `scala_base` resolves a written base in this order (libscope.rs:883):
  1. a type of the same file;
  2. an exact import, also prefixed with each wildcard and the type's package;
  3. the type's package;
  4. a wildcard import;
  5. as a by-name fallback flagged as guessed, the single type of that simple name.
  - Companion objects are excluded as bases (libscope.rs:883-891).
  - Test `scala_base_is_resolved_through_the_declaring_files_imports` (cross_file.rs:17296).
- **Bare calls to inherited members.** `resolve_scala_bare` looks the name up in the innermost type around the site, then up its bases breadth-first to depth 8, then in the enclosing types (libscope.rs:970-1063; cross_file.rs:6690-6711). A companion object's members are not the class's.
  - Fixture f2: `greet()` in `Dog` → `Animal::greet` `high`; `shout()` → `Loud::shout` `high`.
- **A member beats an import.** A member the calling class declares or inherits outranks a wildcard or explicit import of the same name (SLS 2) (cross_file.rs:6941-6960; also `member_of_caller` in the external-head path, cross_file.rs:6433).
- **`super.m()`.** It binds through the base chain. Fixture f2: `super.common(n)` → `Animal::common`.
  - It is **never `high`**, because `super_owner_may_be_anonymous` includes Scala (cross_file.rs:5767-5773; CHANGELOG.md:56-57).
  - Scala is not in the languages that refuse `super-base-out-of-graph`; that list is Python, Kotlin, Java and C# (CLAUDE.md).
- **Trait linearization is not modelled.** With two mixins declaring `shout`, `Cat extends Animal with Quiet with Loud` binds a bare `shout()` and `c.shout()` to **both** `Quiet::shout` and `Loud::shout` at `medium` (fixture f2 L30, L40). Scala would pick `Loud` (the last mixin). `one_declaring_ancestor` keeps such a case off `high` (cross_file.rs:5722-5764).
- **`member_of_calling_class` / `overrides_below`** are Java, C# and Ruby only (cross_file.rs:6711-6725). Scala uses `resolve_scala_bare` instead.
- **Owner narrowing.** A typed receiver over several same-named owners narrows by the qualifier written, or by the caller's own nested scope (`narrow_owner_paths`, cross_file.rs:6639).
- **Abstract declarations.** These are bodiless `def`s tagged `abstract`.
  - Duck-typed fan-out drops them when a concrete candidate survives (cross_file.rs:1279-1286).
  - Intra-file prefers a concrete candidate over them (intra_file.rs:578-588).
  - Fixture f1: `r: Shape; r.area()` → `Square::area` (`medium`), not `Shape::area`.
- **`--dynamic-dispatch` / `inheritance_fanout`.** Scala is in `INHERITANCE_LANGS` (dispatch.rs:143-158). Members recorded as free functions still override (`free_variant_is_member`; test `scala_and_dart_members_recorded_as_free_functions_still_override`, dispatch.rs:936).
  - Since 0.16.1 a base is resolved by package (`class_scope.rs`, dotted space: the file's `scala-package` and its `TypeSpan`s give each class its package, then enclosing type, imports with selectors and wildcards, full names; the bare name only when nothing places it), and a pair whose parameter counts cannot meet is dropped (`ARITY_OVERRIDE_LANGS`; a paren-less `def` has no list and is never pruned). Fixture `docs-fx/c/scala/inh` (0.17.0): `Shape::draw -> Circle::draw` in `package a` only, none from `b`'s same-named `Shape::draw`; `size(x: Int)` and `size(x: Int, y: Int)` give no edge.
  - Fixture f2 with `--dynamic-dispatch`: `Animal::speak` → `Dog::speak`, `Cat::speak`; `Loud::volume` → `Dog::volume`, `Cat::volume`; `Animal::common` → `Dog::common`. All are `low`, resolver `dispatch:inheritance`, `Via::Dynamic`.
  - The pass also runs under `--dead-code`.
- **Overload sets.** Same file plus same qualified name is one callee (`binds_same_name_set`, intra_file.rs:1212).
  - Scala is in `OVERLOAD_ARITY_LANGS` (type_hints.rs:2635-2645). `accepts_arity` (type_hints.rs:2652) handles defaults, `T*` varargs and implicit / `using` lists (an implicit list takes 0 arguments).
  - Fixture f4: `ov(1)` → `Ops::ov@17` and `@18` (the second has `b: Int = 2`), excluding `@19`; `ov("a",1,2)` → `@19` only; `implicitP(1)` → bound; `varargs(1,2,3)` → bound.
  - On 0.11.0 all the overload edges were `medium`, including the one narrowed to a single overload. On 0.13.3 an overload set narrowed to one by arity binds `high`: `ov(1)` and `ov("a", 1, 2)` each → their one overload, high (`<scratch>/lang-docs/scala/f3`).
- **Interface/trait impls (`trait_impl_target`)** are not recorded (`impls` signal false). Dead code reports `dispatch: none` (fixture f1 capability row).
- **Extension methods** (Scala 3 `extension`, Scala 2 implicit classes) are not linked (fixtures f2 `3.double`, f3 `"hi".shoutIt`). C#-style step 4d is C#-only.
- **Mixins** are treated as ordinary bases (fixture f2). Self-types are not supported (CHANGELOG.md:1351).

## 07. Scoping & shadowing

- **`FileFacts::locals`** comes from the generic `locals::collect` with `SCALA_SPEC` (crates/cgg-lang/src/locals.rs:221-242, 385; test `dart_ocaml_lua_python_rust_kotlin_swift_scala_zig`, locals.rs:3975). The spec covers:
  - binders: `parameter`, `class_parameter`, lambda `parameters`, `binding`, `val` / `var` patterns and `case` patterns;
  - function scopes: `function_definition` and `lambda_expression`;
  - blocks: `block`, `case_clause` and `for_expression`;
  - patterns: tuple, case-class, typed, infix, capture and alternative.
- **`shadowed-by-local`.** `val helper = () => 5; helper()` is refused rather than bound to `A::helper` (fixture f5 L21: `shadowed-by-local`).
  - A call through a local function value whose name matches no definition lands in the external bucket instead (section 03).
- **Local receivers are not package heads.** A receiver headed by a parameter or local in scope is never read as a package (heads.rs:702-704; heads.rs:802-807 comment).
- **Member values shadow packages.** A class `val io` keeps a receiver `io.x` from reading as `scala.io` (scala.rs:207-237; heads.rs:93-95, 129-131).
- **Lexical narrowing of nested defs.** Scala is in `lexically_scoped` (intra_file.rs:145). A def nested in a function is visible by bare name only inside it.
  - Fixture f5: `three()` → its own `A::inner` `high`. `A::four` did not bind to `A::inner`, which is nested in `three`.
- **Positional shadowing**: not applied. It is OCaml, F# and Lua only (CLAUDE.md).
- **Conditional definitions**: not applicable (PHP only).
- **Known false binding.** A bare call from one object to a name declared only in **another object of the same file** binds intra-file at `high`.
  - Fixture f5: `A::four` `inner()` → `B::inner` `high`. Fixture f5b, with the object renamed `Q`: `Q::inner` `high`. Still reproduced on 0.13.3 (`<scratch>/lang-docs/scala/f1`: `Q::four → A::inner` high).
  - The CHANGELOG lists this as not covered: "Scala bare calls bound in-file to another class's same-named member" (CHANGELOG.md:708-709).
  - Across files the same call is refused (fixture f5 `C.scala`: `candidates-in-other-files`).

## 08. Macros, preprocessor & codegen

- **Case classes** (0.15.0): `copy`, `apply`, `unapply`, `equals`, `hashCode` and `toString` are minted as `derive:scala.case` synthetic targets (fixture: `c.copy`, `C.apply` high).
- **Not applicable / none.**
  - Scala 2 `def m: T = macro impl` and Scala 3 `inline` / `${ … }` quotes are not expanded or specially tagged. The plugin has no macro handling (grep: no `macro` in scala.rs).
  - No `#define` / `#if`.
  - No `macro:<name>` tagging and no `name_mentions` (grep: neither appears in scala.rs).
- **Code generated at build time is invisible.**
  - sbt source generators, the Play routes compiler and protobuf `GreeterGrpc` stubs are not in the tree, so they are not seen. The `play-mvc` gap text covers the routes compiler (rules.rs:5540).
  - Fixture f4: `extends GreeterGrpc.Greeter` names an out-of-tree generated base.

## 09. FFI & cross-language links

- **`ffi::link_ffi`**: there are no Scala-specific passes (ffi.rs:34 lists the families).
  - A Scala `@native def` carries the attribute `@native`. `classify_ffi` strips a leading `@`, so `@native` classifies as a JNI import (0.15.1 fixture `Main::nat`); imports get no peer edge, so nothing links, and `Main::nat` is a medium finding.
  - No PyO3, wasm-bindgen, napi or P/Invoke analogues apply.
- **Descriptor links** (`descriptor::link_descriptors`) are host-language-agnostic.
  - Fixture f4: proto `rpc SayHello` in `service Greeter` → `GreeterImpl::sayHello`, `low`, resolver `descriptor-linker`, `Via::Descriptor`.
  - A proto `message` never links to a Scala callable (test `a_proto_message_in_a_package_links_to_nothing`, descriptor.rs:473, which uses a Scala callable).
- **Java interop inside one tree is not linked** (section 04, fixture f6).
- **Markup code-behind**: not applicable (`markup.rs` is C#-only).
- **Scala.js exports** (0.14.0): `scalajs-export` entries are kind `ffi` (`@JSExportTopLevel`/`@JSExport`/…; fixture `<framework-entry>::ffi::scalajs-export::JSExportTopLevel("f")`).
- **Client/server links** (0.15.1): gRPC stub calls (`cgg_lang::grpc` reads Scala) and HTTP clients (sttp, http4s client, Play WS chains) link to their servers (`dispatch`, `low`, resolver `channel`).

## 10. Frameworks & entry points

Eighteen rules have `language: "scala"` in `crates/cgg-core/src/frameworks/rules.rs` at 0.15.1 (line numbers below date from 0.11.0). No rule lists Scala among several languages; every multi-runtime framework has its own per-language row (rules.rs:4231 comment). Detection is by import prefix (`detect`), except `scala-main`, whose marker is the evidence (`marker_is_the_evidence`).

| rule id | line | kind | trigger | binds? |
| --- | --- | --- | --- | --- |
| `aws-lambda` | 4189 | network | import `com.amazonaws.services.lambda` / `com.amazonaws.lambda`; `base_types` `RequestHandler`, `RequestStreamHandler`; method `handleRequest` | yes. Fixture f3: `<framework-entry>::network::aws-lambda::H::handleRequest` → `H::handleRequest`. Test `aws-lambda/scala` (crates/cgg/tests/frameworks.rs:1192) |
| `azure-functions` | 4343 | network | import `com.microsoft.azure.functions`; attribute `FunctionName` | yes. Fixture f3: `@FunctionName("hello")` entry → `App::hello`. Test `azure-functions/scala` (frameworks.rs:1313) |
| `gcp-functions` | 4898 | network | import `com.google.cloud.functions`; `base_types` `HttpFunction`, `BackgroundFunction`, `CloudEventsFunction`, `RawBackgroundFunction`, `TypedFunction`; methods `service`, `accept`, `apply` | yes. Test `gcp-functions/scala` (frameworks.rs:1331) |
| `play-mvc` | 5499 | network | import `play.api.mvc`, `play.mvc`, `play.api.routing` | **no**: gap-only (no attributes, bases, methods or registrars) |
| `play-module` | 5516 | lifecycle | import `play.api.inject`, `play.api.ApplicationLoader`, `play.api.BuiltInComponents` | **no**: gap-only |
| `akka-http` | 5537 | network | import `akka.http.scaladsl` / `javadsl`, `org.apache.pekko.http.*` | **no**: gap-only |
| `akka-scala` | 5559 | queue | import `akka.actor`, `org.apache.pekko.actor` | **no**: gap-only (`receive`, `preStart` and the like are "named too commonly") |
| `akka-typed` | 5576 | queue | import `akka.actor.typed`, `org.apache.pekko.actor.typed`, `akka.persistence.typed`, … | **no**: gap-only |
| `http4s` | 5598 | network | import `org.http4s` | **no**: gap-only |
| `spark` | 5615 | cli | import `org.apache.spark` | **no**: gap-only |
| `scalatest` | 5632 | test | import `org.scalatest`, `org.scalatestplus` | **no**: gap-only. Fixture f3 reported it under `seen_no_rules` with its gap text |
| `specs2` | 5649 | test | import `org.specs2` | **no**: gap-only |
| `langchain4j` | — | tool | `@Tool` / `ToolExecutor` | yes (0.14.0) |
| `flink` | — | queue | base types | yes (0.14.0) |
| `zio-test` | — | test | bases `ZIOSpecDefault`/`ZIOSpec`/…; methods `spec`/`bootstrap`/`aspects` | yes (0.14.0). Fixture: `<framework-entry>::test::zio-test -> MySpec::spec` |
| `slick` | — | lifecycle | bases `Table`/`AbstractTable`; method `*` | root marks (0.14.0) |
| `scalajs-export` | — | ffi | attrs `JSExportTopLevel`/`JSExport`/`JSExportAll`/`JSExportStatic` | yes (0.14.0) |
| `scala-main` | — | cli | attr `main`, no import needed | yes (0.14.0). Fixture: `<framework-entry>::cli::scala-main::Main::run` |

- A gap-only rule is still detected. It surfaces in `--framework-coverage` / the audit `framework_coverage.seen_no_rules` with its `gap` text (fixture f3).
- **Entry nodes.** These are `<framework-entry>::<kind>::<id>::…` nodes with `entry` edges at `low` (fixture f3). `--no-entry-nodes` suppresses them (generic).
- **Helper tables**: `member_sources_for`, `signature_methods_for`, `container_attributes_for`, `markup_kinds_for`, `visibility_entries_for` and `self_module_markers_for` have no Scala entries. Grep of rules.rs:11648-12151 shows only `java` keys.
- **Registrar verbs**: none (section 03).
- **Not covered**: Spring for Scala, JUnit for Scala, Finatra, ZIO apps (`ZIOAppDefault`), Cats Effect `IOApp`, Scalatra, Lift, Lagom. There is no Scala rule for any of them, and `junit` exists only for `java` and `kotlin` (rules.rs:7086, 7524).
- **Stale gap prose.** The `play-mvc` gap says "the Scala plugin records no base types and no annotations" (rules.rs:5540). Both have been recorded since 0.6.8 (scala.rs:52-55, 357-361), and fixtures f2/f3 show them. The `akka-scala` gap ("scala carries no base type cgg can constrain them with", rules.rs:5599) is stale for the same reason. The claims about classes, vals and closures in those texts are still accurate.

## 11. Test harness entries

- **Only `zio-test` enumerates** (0.14.0): it mints `<framework-entry>::test::zio-test` and roots `spec` (`framework:test-harness`). `scalatest` and `specs2` are kind `test`, but they have no attributes, methods or registrars (rules.rs:5660-5692), so they mint no node and root nothing (fixture f3: `nodes_minted` 2, both network).
  - ScalaTest bodies (`test("…") { … }`, `"x" should "y" in { … }`) are class-body statements, which belong to no callable (section 02).
  - Fixture f3: `new Svc().handle(1)` inside `test("handles")` was `no-candidate-in-file`.
  - The curried registration recorded a junk external name `test("handles")` (section 03).
- **Annotation roots.** The dead-code `TEST_ATTRS` list includes `Test` (roots.rs:211-225), so a JUnit-style `@Test def junitStyle()` in Scala becomes a `builtin:test-attr` test root (fixture f3).
- **Naming roots.** The default `is_test_name` applies: a `test_` or `Test` prefix (roots.rs:987). `testSomething` does not match, and the Spec/Suite naming conventions are not used for callables.
- **`TEST_CLASS_MEMBERS_ARE_ROOTS`**: Python, PHP and Ruby only. Scala is not covered.
- **Test-file gating** (section 01): a `src/test` path and the `*Spec.scala` / `*Test.scala` names.
  - Findings in test files, and findings used only by tests, are withheld without `--include-tests`. Fixture f3: `AppSpec::testSomething` and `AppSpec::beforeAll` were not shown.
  - `test_tagging: none` in the capability row: the plugin sets no `TestRole`.
- **Fixture hooks**: `beforeAll`, `afterEach` and `withFixture` are not rooted (no Scala `LIFECYCLE` entry, roots.rs:97-157).

## 12. Dead-code analysis

- **Capability row** (fixtures f1, f3): `class: degraded`, `visibility: none`, `value_references: none`, `dispatch: none`, `exports: none`, `test_tagging: none`, `max_confidence: medium`. Since WS26 `value_references` is measured from the run: a run that records a method value reports it, one that records none (0.13.3 `<scratch>/lang-docs/scala/f2`) still says `none`.
  - `attributes` shows `full` only when the run happens to contain an annotated def, or an `abstract`-tagged declaration (fixture f1, where only `abstract` tags existed). Capability is upgraded from observation (caps.rs:136-178), and the plugin declares nothing. Fixture f6, with no annotations, shows `language-lacks-attributes`.
- **Consequence: no Scala finding can reach `high`.** `signals_complete` needs `Analyzable`, which needs visibility, and the plugin never sets visibility (caps.rs:88-96, 168-175; scala.rs:356). Every Scala finding in fixtures f1, f3 and f6 was `medium`.
- **Roots that fire for Scala:**
  - `builtin:main`: `main` via `UNIVERSAL_ENTRY` (roots.rs:20, 740-757). Fixture f1: `Main::main`, `S::main`.
  - `builtin:lifecycle`: only through the cross-language `CONVENTIONAL_METHODS` (`toString`, `equals`, `hashCode`, `describe`, …; roots.rs:159-167). There is no Scala row in `LIFECYCLE`.
    - Fixture f1: `Shape::describe` was rooted as a lifecycle callback purely by its name.
  - `toplevel:invocation`: the target of a class-body or script-level call with no enclosing callable is rooted by name (fixture f1: `scriptFn`, `Square::compute`). This partly offsets the missing class-body callables.
  - `builtin:test-attr`: see section 11.
  - `framework:entry-node`: `aws-lambda`, `azure-functions`, `gcp-functions` (fixture f3), plus `scala-main`, `zio-test`, `scalajs-export`, `flink` and `langchain4j` entries and `slick` root marks (0.14.0).
  - `user:roots`: generic.
- **Not rooted:**
  - a hand-written `apply`/`unapply` (fixture f1: `Square::apply` and `Square::unapply` were findings); case-class ones are synthetic `derive:` members since 0.15.0, never findings;
  - Scala 3 `given` members (fixture f3: `compare`);
  - `extension` methods (`shoutIt`) and enum members (`label`);
  - operator methods (`Square::+`, `Square::unary_-`);
  - constructors that nothing constructs (since WS22 constructors are `Square::Square` callables; a construction reaches them).
- **No longer findings since WS26:** methods passed as values (`Main::inc`); the value reference keeps them live.
- **Evidence kinds seen:** `language-lacks-dispatch-model`, `language-lacks-value-references`, `language-lacks-visibility`, `no-incoming-edges`, `no-unresolved-site-with-name`, `name-matches-unresolved-site` (fixture f1 `Tools::tool`), and `implemented-trait-surface` (fixture f1 `Shape::area`).
- **Confidence caps:**
  - `implements-external-contract`: since WS20 an `override def` of an out-of-tree base carries it. 0.13.3 fixture `<scratch>/lang-docs/scala/f2`: `Impl::run` (`extends ext.Thing`) is `medium` with `implements-external-contract`.
  - `macro-generated`: not applicable.
  - `reflection`: not produced (section 15).
- **Unresolved-doubt handling**: generic. A same-name unresolved Scala site counts as doubt (fixture f1 `Tools::tool`). An unresolved Scala site does not create doubt for a Java callable of that name (fixture f6: `org.v.J.jm` had `no-unresolved-site-with-name`).

## 13. Builtins & stdlib tables

- **`crates/cgg-core/src/stdlib/scala.txt`**: 248 non-comment names (for example `Actor`, `ActorRef`, `apply`, `Array`, `ArrayBuffer`, `asInstanceOf`, `assert`, `Await`, `BigDecimal`, …), loaded at stdlib.rs:202 and 243.
  - Fixtures f1, f2 and f4: `println`, `List`, `Seq`, `Some`, `Option`, `ArrayBuffer`, `map` and `foldLeft` sites went to the `stdlib` bucket.
- **`SCALA_IMPLICIT_PACKAGES`** (stdlib.rs:201) and **`SCALA_ROOT_PACKAGES`** (stdlib.rs:96): section 04.
- **`CAST_INTRINSICS`**: `("scala", &["asInstanceOf"])` (stdlib.rs:45). `isInstanceOf` is not listed; it is a test, not a cast.
- **`CONSTRUCTING_METHODS`**: no Scala entry (Ruby `new` and Objective-C `alloc` only, stdlib.rs:59-60). Construction by call (`Foo(…)`) is handled structurally (receiver.rs:47-51).
- **`NULL_TYPE_MEMBERS`**: `Null`, `Nothing` (stdlib.rs:136). **`TOP_TYPES`**: `Any`, `AnyRef`, `AnyVal` (stdlib.rs:152).
- **No `rust_types`-like wrapper tables** for Scala (`Future`, `Option`, `Try` and similar are not seen through).
- **`--include-stdlib` / `--include-external`** mint `<stdlib>::println` and `<external>::Class::forName`-style leaves. The external leaf names the receiver text verbatim: fixture f6 printed `<external>::classOf[S.type]::getMethod` and `<external>::'abc'::length`.

## 14. Confidence & certainty

- **`high` was observed for:**
  - intra-file direct and nested-scope calls (fixtures f1, f4, f5);
  - `this.m()` and bare members of the calling type (fixture f2);
  - inherited members reached by a bare call when exactly one ancestor declares them (fixture f2 `greet`, `shout` in `Dog`);
  - object members through an imported object (`Helpers.util1()`, `Other.go()`, `Util.fmt("x")`);
  - a typed parameter whose imported type is anchored by the directory layout (fixture f3 `s.handle`);
  - casts and constructions as receivers (fixture f1);
  - typed closure parameters and typed patterns, including callback-settled closures (fixture f2).
- **`medium` was observed for:**
  - receivers through a local `val` (fixtures f1, f3; still medium on 0.15.1: `val s = new Square(2.0); s.area()`, by-name fan-out); class `val`/`var` fields and constructor parameters with a declared type are `high` since 0.15.1 (audit fixture `fx/field/scala`: `zp.m()`, `zq.m()`, `this.zq.m()` → `A::m` high);
  - typed parameters whose package is not mirrored by the directory (fixture f2);
  - `super.m()`, which is never high for Scala (cross_file.rs:5767-5773);
  - wildcard-imported object members (fixture f1 `helperFn`) and package-object members (fixture f3 `pkgFn`);
  - an overload binding with more than one survivor (fixture f4; narrowed to one it is `high` on 0.13.3);
  - two declaring mixins (fixture f2 `shout`);
  - by-name fan-out (fixture f2 `o.get.speak()`).
- **`low`**: inheritance dispatch edges, framework entry edges and descriptor edges.
- **`uncertain`** (0.17.0): a `medium`/`low` edge in `-t json` carries a cause; for Scala `overloads` (fixture `docs-fx/c/scala/unc`: `a.f(v)` over `f(x: Int)`/`f(s: String)`), `candidates` (`x.run()` on an untyped `val x = mk()` → `A::run`, `B::run`) and `name-only` (`scoped`: wildcard-imported object members); `dynamic`, entry and descriptor edges carry none.
- **False highs observed:**
  1. A bare call to another same-file object's member: fixture f5 `A::four` → `B::inner` (also CHANGELOG.md:708-709).
  2. A paren-less `b.size` through a local `val b: Box` bound to `B::size` of an unrelated `object B` (fixture f5). The mechanism was not confirmed.
- **Mermaid `?` marker**: present on arrows with no `high` site. Fixture f2 mermaid: `N8 -->|?| N2` (`Dog::common` → `Animal::common` via `super`) and `N14 -->|?2x| N0`.
- **Fan-out cap**: `fanout-cap-exceeded` with the candidate count (fixture f7: 6 candidates over the default cap of 5).

## 15. Dynamic use & reflection

- **None.** `dynuse.rs` has no Scala row (dynuse.rs:30-56 lists Python, Ruby, Java, C#, JS, TS, PHP and Go), and the plugin never calls `dynuse::extract` (grep).
  - Fixture f6: `classOf[S.type].getMethod("hidden")` and `Class.forName("org.v.S")` are plain external calls. `S::hidden` stayed a `medium` finding with no reflection evidence.
- Structural types / `Dynamic` (`selectDynamic`, `applyDynamic`) and `scala.reflect` / runtime-mirror lookups are not modelled (code reading: no handling in scala.rs or dynuse.rs).
- Module loads (`DYN_MODULE_LOADERS`) have no Scala entry (unverified beyond the dynuse table).

## 16. Known gaps & limitations

From code comments, `gap` texts and the CHANGELOG:

- Scala bare calls bound in-file to another class's same-named member (CHANGELOG.md:708-709). Reproduced as a false `high` in fixture f5.
- Scala self-types (CHANGELOG.md:1351).
- Implicit-class extensions and Java interface methods behind typed patterns are unresolved (`candidates-in-other-files`, CHANGELOG.md:1491-1493).
- The framework gap texts for `play-mvc`, `play-module`, `akka-http`, `akka-scala`, `akka-typed`, `http4s`, `spark`, `scalatest` and `specs2` (rules.rs:5527-5692) list:
  - no callable for classes, objects, `val`s or closures (constructors are callables since 0.11.1; the gap texts are stale on that point);
  - routes in `conf/routes` are not read;
  - UDFs are registered by string;
  - partial-function routes.
- "Scala 2 has no top-level `def`" (cross_file.rs:5030-5037). This makes Scala 3 top-level defs unreachable cross-file.
- The JVM family is commented out pending tests (lang_family.rs:29-32), so Scala↔Java calls in one tree do not resolve.

Found while cataloguing (fixtures):

- Curried calls record the outer call under a junk name (`curried(1)`, `test("handles")`) (fixtures f3, f4; scala.rs:425-449).
- Infix (`a max b`, `s + q`) and prefix (`-s`) operator calls are not recorded (fixtures f1, f4).
- `Foo(…)` → companion `apply` is not linked; with a constructor in the tree it binds the constructor instead (§03). Case-class construction and `this(…)` delegation bind since WS22.
- No visibility, so Scala dead code is capped at `medium` (section 12).
- Anonymous-class members collide with the enclosing class's names (fixture f2 `Dog::run` ×2).
- Scala 3 `enum`, `given` and `extension` members have no owner (fixture f3).
- Renamed-import receivers (`{Tools => T}`) are not followed (fixture f1).
- Calls through a local or parameter function value land in the external bucket rather than `shadowed-by-local` (fixtures f2, f3, f4).
- Trait linearization is not modelled; both mixins are bound (fixture f2).
- Paren-less access through a local `val` binds nothing, or binds wrong (fixtures f5, f5b).
- `*Suite.scala` is not a test-file name (testfile.rs:118).
- libscope's `scala_import` does not split multi-clause imports, while heads.rs does (libscope.rs:2540 vs heads.rs:1035-1036). This is from code reading, not run.
- ~~An object called through an explicit import is not narrowed to the imported package~~: through 0.17.0, with `p.Util` and `q.Util` both declaring `f`, `import p.Util; Util.f()` bound `q`'s `Util::f` (`medium`, `name-only`; fixtures `docs-fx/c/scala/scoped2`, `scoped3`). Since 0.17.1 it binds `p`'s `Util::f` at `high` in both fixtures (`LibIndex::resolve_scala_receiver`). An object-member import (`import p.Util._`) checks the package through the tree's type declarations, not a substring of the file path.
- The stale "records no base types and no annotations" claim in the `play-mvc` and `akka-scala` gap prose (section 10).

Ignored tests: none for Scala; the workspace's seven `#[ignore]` tests (0.17.0) are six template-rewrite tests (`razor.rs`, `erb.rs`, `eex.rs`, `haml.rs`) and one micro-benchmark (`intra_file.rs`, `enclosing_lookup_linear_vs_index_micro`).

## Summary scorecard

| section | support | one-line note |
| --- | --- | --- |
| 01 Detection & parsing | full | `.scala`/`.sc`, `scala` shebang, one grammar handles Scala 2 and 3; `.sbt` not detected |
| 02 Callables extracted | partial | defs, abstract decls, primary and aux ctors, operators, overloads, `override`; no class, `val`-function or lambda callables; Scala 3 enum/given/extension members ownerless; no visibility |
| 03 Call-site forms | partial | bare, member, generic, cast/new receivers, constructions, `this(…)`/`extends Base(x)`, arity, paren-less, method values; curried calls mangled, infix/prefix ops and `apply` sugar missing |
| 04 Imports & module resolution | partial | selectors, wildcards, renames, implicit packages, external refusal, block/template-scoped imports (0.16.1), explicit-import and renamed receivers narrowed to the imported package (0.17.1); Scala 3 top-level defs and Scala→Java unresolved |
| 05 Type inference & receiver typing | partial | params, `T \| Null`, typed lambdas/patterns, callback settling, field typing (0.15.1); no local typing; no implicit conversions |
| 06 Inheritance, dispatch & overloading | partial | bases via imports, inherited bare calls, super, inheritance fan-out (package-resolved bases, arity pruning since 0.16.1), arity overloads; no linearization, no extension methods |
| 07 Scoping & shadowing | partial | locals table, shadowed-by-local, lexical nesting; same-file cross-object bare calls bind falsely at high |
| 08 Macros, preprocessor & codegen | partial | case-class members synthesised (0.15.0); no macro/inline/quote handling, no name_mentions |
| 09 FFI & cross-language links | partial | protobuf rpc → Scala method; Scala.js exports; gRPC stub and HTTP client links; JNI imports unlinked; no Java interop |
| 10 Frameworks & entry points | partial | 18 rules; 9 enumerate (Lambda, Azure, GCP, `@main`, ZIO Test, Slick, Flink, Scala.js, LangChain4j); 9 gap-only |
| 11 Test harness entries | minimal | ZIO Test enumerates; scalatest/specs2 gap-only; `@Test` attr and file gating |
| 12 Dead-code analysis | minimal | degraded class, max medium; main / toplevel / conventional-name roots and the 0.14.0 rule roots |
| 13 Builtins & stdlib tables | full | scala.txt (248), implicit packages, cast, null and top types |
| 14 Confidence & certainty | partial | high on structural paths; reproducible false highs (f5) |
| 15 Dynamic use & reflection | none | no dynuse table, no reflection doubt |
| 16 Known gaps & limitations | n/a | catalogued above |
