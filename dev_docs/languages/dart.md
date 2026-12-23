# dart

> Changed after 0.21.0, against the notes below. Fields, top-level variables and locals are typed from their annotation or value (`T()`, `T.named()`, `make()`, `T.open()`; §05). A receiver whose type no import brings from the tree is external and gets no by-name edges, honouring `show`, `hide`, `export` and parts, unless an import or part cgg did not find may declare it (§04). A local function is a node called only from its own block (§02). Not done: a top-level variable read from another file is untyped. A chain of members of a type (`App.instance.store.save()`), getters included, is typed by its last member (§05). Tests: `crates/cgg/tests/value_types.rs`.
>
> Re-checked against 0.17.0 (2026-12-08): inheritance fan-out (`--dynamic-dispatch`, `--dead-code`) now resolves a base by the file that declares or imports it, so same-named classes in other libraries no longer receive each other's overrides (0.16.1), and `-t json` edges below `high` carry an `uncertain` cause (0.17.0); imports stay file-level. `file:line` citations were moved with the code through the 0.15.1→0.17.0 diff; ones marked as drifted before still may be.
>
> Re-checked against 0.15.1 (2026-12-04): typed fields type receivers (0.15.1), arrow-closure body calls are calls and mixin `on`/`with` clauses are bases (0.14.0), Flutter method channels, HTTP/gRPC/Socket.IO/STOMP clients and proto rpcs link across languages, and dart_frog, package:args, GetX, Riverpod and Equatable rules enumerate or root. Revised 2026-11-25 against cgg 0.13.3: tear-offs are value references (WS26), `@override` is recorded (WS20), body constructors bind cross-file, `var x = f()` locals take `f`'s declared return type (WS23), member-read aliases and `--property-edges` getters are new, and local functions are still not callables. `file:line` citations not otherwise revised date from the 0.11.0 audit and may have drifted.

The Dart plugin is `DartPlugin` in `crates/cgg-lang/src/plugins/dart.rs` (1,060 lines including inline tests). It parses `.dart` files with the crates.io grammar `tree-sitter-dart` 0.2 (`Cargo.toml:105`, `crates/cgg-lang/Cargo.toml:40`; `tree_sitter_dart::LANGUAGE`, dart.rs:21-23). Nothing is vendored. It is registered at `crates/cgg-lang/src/plugins.rs:159`.

A single recursive `DartWalker` (dart.rs:59-518) keeps two stacks:

- `scope`: class and mixin names, which form the qualified name.
- `bases`: the supertypes of the enclosing class.

The walker records definitions, imports/exports/`show`/`hide`, `part`/`part of`/`library` directives, and every `call_expression`. On every node it also calls the shared `closure_types::record("dart", …)` (dart.rs:80), which records typed closure parameters. After the walk it reads the nearest `pubspec.yaml` and records the package name in `FileFacts::packages` plus a `package-root` import record (dart.rs:41-54, `manifest.rs:65-85`).

What the plugin does and does not do with the run's switches:

- It reads only `ExtractCtx::reference_sites`: when set (`--reference-edges`, or `--dead-code`), `capture_value_positions` (dart.rs:278) records tear-offs as `value_ref` sites (§03). It never records registrar arguments.
- It also records `var`/`final` locals initialised from a bare call as `LocalType` `f()` (dart.rs:137-161), which type propagation reads through `f`'s declared return type (§05).
- It does not override `signals()`, so every `PluginSignals` flag is false (`cgg-lang/src/lib.rs:269-306`).
- It has no `resolver_kind` override.

Dart-specific resolution lives mostly in `cgg-resolve/src/libscope.rs`, the library-scope index that handles imports, exports, parts, `show`/`hide`, prefixes and `package:` URIs. It is called from `cross_file.rs:6504-6525`. There are smaller Dart branches in:

- `cross_file.rs`: `bare_call_reaches` at 4141-4153, `narrow_copies` at 6005-6013, and import aliases at 2029-2058;
- `intra_file.rs`: 132, 446-460 and 576-590;
- `type_hints.rs`: 1210 and 1306;
- `dispatch.rs`: `INHERITANCE_LANGS` (143-158) and `free_variant_is_member` (522-524); `class_scope.rs` (module space).

Fixtures cited below live under `<scratch>/parity/dart/` (f1 … f12). Each was run with `target/release/cgg` 0.11.0 using `-t json -o out.json`, and dumped with `show.py` in that directory.

## 01. Detection & parsing

- **Extension `.dart` only** (dart.rs:15-17). Fixture f1 audit: `detected_via: "extension:.dart"`.
- **Shebangs**: none (dart.rs:18-20 returns `&[]`). A `#!/usr/bin/env dart` script without the `.dart` extension is not detected.
- **Content detection**: none. `cgg-lang::detect` has no Dart branch; grep for `"dart"` in detect.rs finds nothing. `crates/cgg/tests/detect_prefixes.rs:58-64` only builds Dart import prefixes for framework-detection tests.
- **Grammar**: a single grammar, `tree-sitter-dart` 0.2. There is no `ts_language_for` override.
  - Dart 3 syntax parses cleanly (`parse_status: ok`) in fixture f12:
    - `sealed`, `final`, `base` and `interface` class modifiers;
    - record return types `(int, String) f()`;
    - destructuring `final (a, b) = …`;
    - `if (x case …)`;
    - switch expressions.
  - Extension types parse in f3: `extension type Meters(int v)`.
- **Re-parse or fallback**: none. A file with errors is extracted as-is. Test `malformed_source_does_not_panic` (dart.rs:1016).
- **Depth skip**: shared by every language. A tree deeper than `MAX_TREE_DEPTH` = 4000 is skipped as `SkipReason::TooDeep` (cgg/src/lib.rs:157, 454-459).
- **Minified handling**:
  - Dart has no `max_line_bytes` override (`crates/cgg-lang/src/lib.rs:686-688`, default `None`).
  - The generic rule still applies: locals are not collected when a line exceeds 2,000 bytes (`MINIFIED_LINE_BYTES`, cgg/src/lib.rs:161).
  - The walker's minified-file heuristic covers only js/mjs/cjs/css (`cgg-walk/src/lib.rs` `MINIFIABLE_EXTS`).
- **Built-in directory deny list hits Dart conventions**:
  - **`bin/` is in `BUILTIN_DENY_DIRS`** (`cgg-walk/src/lib.rs:52`), so Dart's conventional executable directory (`bin/main.dart`) is not analyzed unless the run passes `--allow-dir bin` (0.13.0).
    - Fixture f2 audit: `file_skipped ./bin/main.dart {'kind': 'builtin', 'detail': 'bin'}`.
    - The same file copied to `cli/` was analyzed.
  - `build/` is denied too (lib.rs:56); that is correct for Flutter build output.
  - `.dart_tool/` is **not** denied. Fixture f6: `.dart_tool/x/gen.dart` was analyzed and its `toolGen` became a callable. It is normally skipped only when `.gitignore` lists it.
- **Test-file classification** (`cgg-core/src/testfile.rs`):
  - `*_test.dart` (testfile.rs:108);
  - any `test/` directory component (the generic `TEST_DIRS`, testfile.rs:35-45).
  - Flutter's `integration_test/` is not a listed directory name (testfile.rs:35-45). Unverified whether a `*_test.dart` inside it matters: it is caught by the name rule anyway.

## 02. Callables extracted

Qualified names are `<Class>::<name>`, joined with `::` (dart.rs:71-77). Only `class_declaration` and `mixin_declaration` push scope (dart.rs:83-100). Library names and file paths are **not** part of the qualified name. Every definition records `base_types` from the innermost enclosing class (dart.rs:269), `signature_hint` (dart.rs:266), empty `visibility`, and `attributes` holding only `abstract`/`@override` (dart.rs:267-268; see below).

Supported shapes:

- **Top-level function** `int topLevel(int a) => a + 1;`. Recorded as `FreeFunction` (`function_declaration`, dart.rs:127-141). Test `a_top_level_function_is_captured`; f1 `topLevel`.
- **Instance method** `void run() {…}` in a class. Recorded as `InherentMethod` with qn `Square::run`, spanning the whole `method_declaration` (dart.rs:142-156). Tests `a_method_is_qualified_by_its_class` and `a_method_spans_its_body_and_is_recorded_once` (dart.rs:580-615).
- **Static method** `static Square build() => …`. Recorded as `Square::build` (f1).
- **Getter / setter in a class** `double get perimeter => …`, `set grow(double v) {}`. Recorded as `Square::perimeter` and `Square::grow` (`member_signature_name`, dart.rs:229-233; f1).
- **Operator** `Square operator +(Square o) => …`. Recorded as `Square::operator+` (dart.rs:241-245; f1).
- **Constructor with a body** `K(this.x) { init(); }`. Recorded as `K::K` (dart.rs:234-240; test `a_method_spans_its_body_and_is_recorded_once` expects `K::K`; f3 `K::K`).
- **Named constructor with a body** `K.named() : x = 0 { … }`. Recorded as `K::named`, the last `name` child (f3).
- **Factory constructor with a body** `factory Square.make(double s) => Square(s);`. Recorded as `Square::make` (f1).
- **Abstract member** `double area();` in a class body. A `declaration` holding a bare `function_signature` is recorded as `TraitMethod` and tagged `abstract` (dart.rs:106-126). Test `abstract_members_are_declarations_and_supertypes_are_bases` (dart.rs:1056); f1 `Shape::area ['abstract']`; f12 `S::s` in a `sealed class`.
- **Mixin members** `mixin Loud { void shout() {} }`. Recorded as `Loud::shout`; the mixin owns its members (dart.rs:82-83; f1).
- **Class modifiers** `sealed` / `final` / `base` / `interface` class members are owned normally (f12).
- **Top-level `function_signature` / `method_signature` outside a declaration** are recorded as a fallback (dart.rs:157-188).

Not supported, or only partly supported:

- **Bodiless constructors (very common in Dart)** are **not** callables. Examples: `Square(this.side);`, `Square.unit() : side = 1;`, `const K();`.
  - The `declaration` branch only looks for `function_signature` (dart.rs:110-112).
  - Grammar evidence: `constructor_signature` and `constant_constructor_signature` children of `declaration` (tree-sitter-dart 0.2 `node-types.json`).
  - Fixtures: f1 has no `Square::Square` or `Square::unit`; f5 has no `const K()` node.
  - Redirecting factory constructors (`factory A() = B;`) fall in the same path and are therefore not recorded either.
- **Abstract getters, setters and operators** (`int get x;`) are not recorded: the `declaration` branch only matches `function_signature` (dart.rs:110-112).
- **Top-level getters and setters** `int get topGetter => 1;` and `set topSetter(int v) {}` are not recorded. Fixture f3 has no `topGetter` or `topSetter`.
- **Enum members** `enum Color { red; void paint() {} }` are recorded **without an owner** (qn `paint`), because `enum_declaration` does not push scope (dart.rs:83; f1).
- **Extension members** `extension SquareExt on Square { void ext() {} }` have no owner either (qn `ext`) (f1).
- **Extension-type members** `extension type Meters(int v) { int doubled() … }` have no owner (qn `doubled`) (f3).
- **Local functions** `void localFn() { … }` inside a body are **not** recorded.
  - The walker has a `function_declaration | local_function_declaration` arm (dart.rs:164-177) that reads `name` or `signature.name`, but it yields no callable for a local function: re-checked on 0.13.3 (`<scratch>/lang-docs/dart/f1`), no `localFn` callable, and the call `take(1)` inside it is attributed to `Holder::use` (high).
  - Fixture f1: no `localFn` callable, and its body's call `topLevel(2)` is attributed to `Holder::use`.
  - `locals.rs:323-329` confirms: "the plugin records no callable for it".
- **Closures and lambdas** `() { … }`, `(x) => …` are not callables. Their calls are attributed to the enclosing callable (f1 L81, f2 test closures → `main`).
- **Fields** are not callables. Test `abstract_members_are_declarations_and_supertypes_are_bases` asserts that `n` is absent.
- **Overloads**: Dart has none, so not applicable.
- **Generated code** (`*.g.dart` parts) is extracted like any file, with no `macro:`/generated tag (f6 `_$genFn`).
- **`@override`** is recorded as the `@override` attribute on the member it annotates (`override_marker`, dart.rs:447; WS20; test `override_modifier_is_recorded`). It is the only attribute the plugin records besides `abstract`.

## 03. Call-site forms

Only `call_expression` nodes are recorded (dart.rs:198-202, `record_call` dart.rs:434-517). The callee must be an `identifier`, a `member_expression` or a `null_aware_member_expression` (dart.rs:449-504); any other callee is dropped (dart.rs:503).

Supported shapes:

- **Bare call** `topLevel(1)`. Name only (dart.rs:450). Test `extracts_references`; f1 L73 → `topLevel` high.
- **Method call** `svc.run()`. Name `run`, receiver `svc` (dart.rs:452-501). Test `a_method_call_on_a_receiver_is_recorded`.
- **`this.m()` / `super.m()`**:
  - The receiver node is `this`/`super` (dart.rs:465-468).
  - f1 L36 `this.shout()` → `Loud::shout` high.
  - f1 L35 `super.describe()` → `Shape::describe` high.
  - f2 L17 `super.over()` → `Base::over` high.
- **Null-aware call** `x?.m()`, read as `x.m()` (dart.rs:451-452). Integration test `null_conditional_calls_are_recorded_in_dart_and_php` (`crates/cgg/tests/resolve.rs:3196-3210`).
- **Null assertion** `x!.m()`, peeled to `x` (`receiver.rs:69-72`). Test `a_call_in_an_expression_bodied_closure_is_on_the_body_value` (`go` on `z`).
- **Explicit type arguments** `f<int>(1)`, `b.m<String>('a')`. The `instantiation_expression` is unwrapped (dart.rs:440-447). Test `explicit_type_argument_calls_are_recorded`; f1 L83 `generic<int>(1)` → `Holder::generic` high.
- **Static or qualified call** `Util.tool()`, `Square.make(2)`. Receiver is the class name. f2 `Util.tool()` → `Util::tool` high (cross-file); f1 L63 high.
- **Named-constructor call with a body** `K.named()` is recorded as name `named`, receiver `K`. f3 L4 → `K::named` high (cross-file).
- **Chained call** `p.self().go()`. The receiver is the inner `call_expression` (dart.rs:465-468). f10 L17: `Foo::self` high. The outer `go` is not typed by return type: medium on two candidates.
- **Constructor-as-receiver** `Square(2).area()` and `new Square(3).run()`. `receiver::peel` reads a capitalised callee as a construction (`constructs_by_call`, receiver.rs:46-50). f1 L60 → `Square::area` high; L62 → `Square::run` high.
- **Cast receiver** `(s as Square).shout()`. `type_cast_expression` is peeled (receiver.rs:185-189). f1 L59 → `Loud::shout` high (inherited via mixin).
- **`await` receiver** `(await f).m()` is peeled through the unary/await wrapper (receiver.rs:86-100). Unverified by fixture.
- **Expression-bodied closure** `xs.forEach((x) => x.run())`. The grammar reads it as `((x) => x).run()`; `closure_body_receiver` (dart.rs:798) makes the receiver `x`. Test `a_call_in_an_expression_bodied_closure_is_on_the_body_value`.
- **Arrow-closure body call** `onPressed: () => _save()`, which the grammar reads as `(() => _save)()`, is a call of `_save` (`closure_body_receiver`; test `an_arrow_closure_body_call_is_a_call`; 0.14.0). Fixture 0.15.1: `var cb = () => save();` gives `use → save` high.
- **Unnamed constructor call** `Square(2)`, `K(1)`. It is recorded as a bare call named `Square`.
  - It binds only when a `K::K` body-constructor exists **in the same file**: f3 L18 `makeK → K::K` high (intra-file).
  - Cross-file, a body constructor now binds too: on 0.13.3, `final k = K(1);` in `b.dart` importing `a.dart` (which declares `K(int x) { … }`) gives `W::a → K::K` high, `cross-file:imports` (`<scratch>/lang-docs/dart/f2`). `constructor_names` still has no Dart entry (cross_file.rs:426).
  - Otherwise it is unresolved: f1 `Square(2)` sites are `no-candidate-in-file`, because a bodiless constructor is no callable (§02).

Not supported:

- **Cascades** `p..run()..shout()` and `k?..run()` are not recorded at all. `cascade_section` is not a `call_expression`. Fixtures f1 L71 and f5 L13-14: no edge, no audit record.
- **`new K.make()` / `const K()` as calls**: `new_expression` and `const_object_expression` are not `call_expression`. f5 L10-11: no record. They are read only as a receiver shape.
- **Call operator** `typed()` where `typed` is an object with `call()`. It is recorded as a bare call `typed`, which goes external (`dart:core`). `call_operator_names` has no Dart entry (cross_file.rs:438). f1 L69 is external; `Square::call` stayed unreferenced.
- **Operator invocation** `a + b` is not a call site (f1 L70). `Square::operator+` has no inbound edge.
- **Getter and setter access** `x.perimeter` / `x.grow = 1` are not call sites in the default graph. A getter read becomes a `property` edge only under `--property-edges` (below); setters never.
- **Calls through a function-typed variable** `final h = handler; h();` are recorded as bare `h`, which goes to the external bucket (`no-candidate-in-file`, re-checked on 0.13.3, `<scratch>/lang-docs/dart/f1`).
- **Registrar arguments**: not recorded (the plugin reads no registrar context).

Supported since 0.11.1:

- **Tear-offs** (WS26): under `--reference-edges` or `--dead-code`, a function, method or constructor named without being called is a `value_ref` site: call arguments and named arguments (`onPressed: _handleTap`, `xs.map(parse)`), variable, field and assignment values, returned values, and `Foo.new`/`Foo.named` (recorded as the construction). Bare, or through `this`, a type or a variable. A name a class declares as a field or getter (`FileFacts::data_members`) is a read, not a tear-off (`MEMBER_DATA_READ_LANGS`, value_refs.rs:386); locals are pruned through the Dart locals table; an `x.m` value through an untyped variable binds only through its type, never by name fan-out; a tear-off outside any callable credits only its own file's callables (`FILE_SCOPED_VALUE_REF_LANGS`, deadcode/roots.rs:1646). Test `tear_offs_are_reference_sites` (dart.rs:1146). 0.13.3 fixture `<scratch>/lang-docs/dart/f2`: `[1].forEach(take)` and `register(handler)` give `reference` edges, both high; `final g = k.run` with untyped `k` gives none.
- **Member-read aliases**: `final f = p.load; f();` is rewritten to `p.load()` (`member_aliases::ALIAS_LANGS`, member_aliases.rs:17). 0.13.3 fixture `<scratch>/lang-docs/dart/f3`: `use → Foo::load` high.
- **Getters under `--property-edges`**: a member read through a declared receiver type (`p.size` with `Foo p`) is a `property` edge to the getter (`property_reads.rs:32, 204`). f3: `use → Foo::size` high, `via: property`.
- **Arity**: `RefRecord::arity` is never set (dart.rs:509-516). Dart is not in `OVERLOAD_ARITY_LANGS` (type_hints.rs:2635-2645).
- **Paren-less calls**: not applicable (getters are not modelled).
- **Index operators** `a[i]` are not recorded.

## 04. Imports & module resolution

Directives recorded (dart.rs:189-197, 274-432):

- `import 'uri' [as p] [show a, b] [hide c];` produces an `import` record with the alias, plus one `show`/`hide` record per combinator.
- `export 'uri' show k;` produces an `export` record (it brings no names into the file's scope) plus combinators.
- `part 'x.dart';` → `part`.
- `part of 'lib.dart';` → `part-of`.
- `part of a.b;` → `part-of-library`.
- `library a;` → `library`.

Test `dart_directives_are_told_apart` (dart.rs:1024) and `an_aliased_import_keeps_the_alias`.

**Manifest**: `pubspec.yaml` `name:` at top level (`manifest.rs:65-85`). It goes into `FileFacts::packages` and a `package-root` import (dart.rs:41-54).

**Library scope** (`libscope.rs` header 1-15, `resolve_dart` 556-700; CHANGELOG "Dart library scope", lines 583-590):

- **Own library first**: a bare call sees the file's own declarations, which are left to intra-file (libscope.rs:629-637), and then every `part` of its library (libscope.rs:638-653). f2: `partFn ↔ libFn` across `part`/`part of`, both high.
- **Imports**: an unprefixed import brings in the imported library's top-level names and everything it `export`s, transitively up to `MAX_DEPTH` = 16 (libscope.rs:30, 558-614). `show`/`hide` are honoured (`Directive::allows`, libscope.rs:56-59). f2:
  - `greet()` via `export … show greet` → high;
  - `open()` via `export … hide secret` → high;
  - `secret()` and `notShown()` are **not** bound; they are recorded external (see the module-name caveat below).
- **Parts share imports**: a part's imports are its library's (libscope.rs:654-660).
- **Prefixed import** `u.notShown()` / `h.open()` binds only through that prefix (libscope.rs:704-760). f2: `u.notShown` → `notShown` high, and `h.open` → `open` high.
  - A name filtered out by `show`/`hide` is refused as `not-in-imported-module`. f2: `h.secret()` → `not-in-imported-module package:myapp/src/hidden.dart`.
  - `p.Type.m()` (prefix plus member) is not judged here (libscope.rs:726-730).
- **`package:<name>/x.dart`** maps to `<root>/lib/x.dart` of the in-tree pubspec naming `<name>`. When several packages share a name, the one sharing the longest path prefix wins (libscope.rs:445-481). f2: `package:myapp/...` imports bind.
- **External libraries**: `dart:` URIs, packages no in-tree pubspec declares, and other schemes are `Target::External` (libscope.rs:447-449, 452-454, 482-485).
  - A bare name that no import supplies is `External("dart:core")`, because `dart:core` is implicit (libscope.rs:689-694).
  - f2 externals: `Text`, `setState`, `test`, `expect`, `setUp`, `http.get`.
  - Cross-file unit test `dart_bare_call_needs_an_imported_file` (cross_file.rs:16881) and the `expect`/`package:matcher` case (cross_file.rs:14022-14034).
- **Unknown target**: a path into the tree with no analyzed file (generated code, filtered languages) is `Target::Unknown`, which leaves the call to other steps (libscope.rs:40-43, 687).
- **Copies narrowed by import**: `narrow_copies(…, lang == "dart")` only counts candidates in files the caller imports (cross_file.rs:7093-7101; CHANGELOG R16, line 533). f2: two `dup()` in `dup1.dart`/`dup2.dart` bind to the one each caller imports, both high.
- **Prefix alias**: the generic import pass maps the alias to the file stem (cross_file.rs:2231-2260).
- **Unit test** `dart_package_uris_exports_and_combinators` (cross_file.rs:16929).

Caveats and gaps:

- **Wrong module name on the external record**: when a name is filtered out by `show`/`hide`, the external record names the *first external import* rather than the library that hid it. f2: `secret()` and `notShown()` are labelled `external-module dart:io`.
- **A prefixed call to a name that exists nowhere** (`u.missing()`) lands in the external bucket as `no-candidate-in-file` instead of `not-in-imported-module` (f2 L16).
- **`heads.rs` / `modules.rs`** (the `WorkspaceVocab` external-head refusal) have **no Dart branch**; Dart's equivalent is `libscope`. grep finds no `dart` in heads.rs or modules.rs.
- **Scoped imports** (0.16.1): not applicable; `SCOPED_IMPORTS_NA` in `crates/cgg/tests/scoped_imports.rs` gives "imports are file-level only".
- **Conditional imports** `import 'a.dart' if (dart.library.io) 'b.dart'`: unverified. `find_uri_text` takes the first `template_chars_*` found by a stack walk (dart.rs:546).
- **Deferred imports** `import … deferred as p` keep the alias through `find_alias` (dart.rs:576). Unverified by fixture.

## 05. Type inference & receiver typing

Supported:

- **Parameter types** `void use(Square p) { p.area(); }` are typed from the signature. f1 L54 → `Square::area` high; f10 L16 `p.go()` → `Foo::go` high.
  - Dart named and optional groups are handled: a `{…}` group stops positional reading (type_hints.rs:1213-1216), and `[...]`/`required`/`covariant` are stripped (CHANGELOG line 350; test `dart_named_and_optional_parameter_groups_hold_parameters`, type_hints.rs:6247).
  - Nullable `Foo?` is stripped through `declared_type` (annotation.rs:30; test `declared_type("dart", "Foo<T>?")`, annotation.rs:171; test `lang_params("dart", "void f(Foo? a, {required Foo b, Foo? c})")`, type_hints.rs:3708).
- **Typed closure parameters** `(Square y) => y.shout()` are recorded in `scoped_types` (`closure_types.rs:25-37`, 229-247). f1 L76 → `Loud::shout` high; f7 L8 high. Test `dart_typed_closure_parameters_are_scoped_to_the_closure` (closure_types.rs:304).
- **Untyped closure passed to a callback-typed parameter** `void each(void Function(Foo f) cb)` with `each((x) { x.run(); })`. Implemented by `settle_closure_args` (type_hints.rs:2105), `CALLBACK_TYPE_CONSTRUCTORS ("dart", "Function", false)` (stdlib.rs:146), and Dart's named callback parameters (type_hints.rs:1315-1321).
  - f7 (same file) and f8 (cross-file): `x.run()` → `Foo::run` high.
  - Unit test `an_untyped_closure_takes_the_callees_declared_callback_types` (type_hints.rs:5927).
  - **Fails when the type name is a single letter**: f9 `void Function(K k)` left `x.run()` fanned out over `K::run`/`A1::run` at medium, and f3/f4 hit the fan-out cap. The cause is likely the type-parameter heuristic; root cause unverified.
- **Construction and cast receivers** `Square(2).area()`, `new Square(3).run()`, `(s as Square).shout()` (receiver.rs:46-50, 185-189; f1).
- **`is` promotion inside an `if`** `if (p is Foo) { p.go(); }`: f10 L20 was high. The parameter type already was `Foo`, so flow typing itself is not demonstrated (unverified).
- **Top types**: `TOP_TYPES ("dart", &["Object", "Dynamic"])` (stdlib.rs:154). `Object o; o.run()` is not typed (f3 L9 shows `receiver_hint: "Object"`, `candidates-in-other-files`, and a stdlib bucket record).
  - The entry spells `Dynamic`, but Dart's keyword is lowercase `dynamic`. Lowercase names already fail `looks_like_type_name` (cgg-core/facts.rs:914-919), so this is harmless.

Not supported (fixture f10, every case fanned out at medium over `Foo::go` + `Bar::go`):

- **Annotated locals** `Foo typed = Foo(); typed.go();` (L9).
- **`var`/`final` locals from a construction** `var inferred = Foo(); inferred.go();` (L11).
- **Nullable locals** `Bar? nb; nb?.go();` (L19). (A nullable *field* `Foo? maybe; maybe?.m()` is typed since 0.15.1.)
- **Method return types in chains** `p.self().go()` (L17). Re-checked on 0.13.3: still medium over `Foo::go` + `Bar::go`.
- Evidence: the only `local_types` the Dart plugin writes for locals are bare-call results (below). Re-checked on 0.15.1: `Foo typed = Foo()`, `var inferred = Foo()` and `Foo? nb` all still fan out at medium over `Foo::go` + `Bar::go`. Fields are typed since 0.15.1 (below).

Supported since 0.15.1:

- **Fields**: a typed field types `field.go()` and `this.field.go()` in its class's own methods (`plugins::record_member_fields`, prefix `this.`; `bare_name_reaches_field`, so a bare `field.go()` reads the field when no local or parameter binds the name). `late` and nullable fields included. Fixture 0.15.1: `zq.m()` and `this.zq.m()` → `A::m` high; `final Svc s = Svc();` field, `s.run()` → `Svc.run` high.

Supported since 0.11.1 (WS23):

- **Locals from a bare call's declared return type** `final fromFn = mk(); fromFn.go();`. The plugin records `fromFn` as `mk()` (dart.rs:137-161); Dart is in `TYPE_FIRST_RETURN_LANGS` (type_hints.rs:4539), so the type in front of `mk`'s name types the local, when every definition of `mk` agrees and `mk` is not imported. `void`, `Object`, `Future<T>`/`FutureOr<T>`/`Stream<T>` (`AWAITABLE_TYPES`, stdlib.rs:887) and one-letter types type nothing (test `ret("dart", "Future<Tool> load() async") == None`, type_hints.rs:4778). 0.13.3 fixture f1: `Holder::use → Foo::go` high. The same declared type types a bare-call receiver (`mk().go()`).
- **Implicit receivers**: not applicable. `settle_implicit_receivers` is Kotlin-only (type_hints.rs:2369).
- **Weak receiver types** (`RefRecord::weak_receiver_type`): never set by Dart (dart.rs:509-516).

## 06. Inheritance, dispatch & overloading

Supported:

- **Base records**: `extends A with M implements I` puts all three on each member's `base_types` (dart.rs:90, 269; `attrs::base_types`, `split_type_list` splits on ` with `, attrs.rs:282-284). Test `abstract_members_are_declarations_and_supertypes_are_bases` asserts `["Shape", "M", "I"]`.
  - Since 0.14.0 `mixin M on Base`, `with`-only and multi-line `with` clauses record bases too (commit `4c3e0748`).
- **Inherited member through a typed receiver**: `(s as Square).shout()` → `Loud::shout` high, via the mixin (f1 L59).
- **Bare call to an inherited member** `inherited()` in `class Child extends Base` → `Base::inherited` high, cross-file (f2 L15).
  - `bare_call_reaches` for Dart: a bare call reaches top-level functions or members of the caller's class and its ancestors only (cross_file.rs:4987-4999).
  - Intra-file: a bare call in a method prefers the enclosing class's member (intra_file.rs:449-463). f11: `C::m` → `C::helper`, not the top-level `helper`.
- **`super.m()`** → base member, high (f1 L35, f2 L17). In the CHANGELOG, Dart mixin `super` was a revert case (CHANGELOG lines 82-83).
- **Abstract declarations**: a call typed to the abstract class binds to the declaration (f1 L58 `s.area()` → `Shape::area` high). Intra-file and duck fan-out prefer a concrete candidate over an `abstract`-tagged one (intra_file.rs:579-593; cross_file.rs:1281).
- **`--dynamic-dispatch` / inheritance fan-out**: Dart is in `INHERITANCE_LANGS` (dispatch.rs:143-158). Under `--dynamic-dispatch`, f1 produced `Shape::area → Square::area` (low, `dispatch:inheritance`).
  - Since 0.16.1 a base is resolved by module (`class_scope.rs`, module space: a class is its file plus owner path, a base is looked up in the declaring file, then the files its imports name; the bare name only when nothing places it). Dart is not pruned by parameter count (no overloading: any same-named member replaces the base's; `ARITY_OVERRIDE_LANGS` excludes it). Fixture `docs-fx/c/dart/inh` (0.17.0): `lib/a.dart`'s `Shape::draw -> Circle::draw` and `lib/b.dart`'s `Shape::draw -> Sq::draw` (`c.dart` imports `b.dart`) only.
  - Dart is also in `free_variant_is_member` (dispatch.rs:522-524; test `scala_and_dart_members_recorded_as_free_functions_still_override`, dispatch.rs:936).
- **`one_declaring_ancestor`** has a Dart unit test (cross_file.rs:6337). The `bases_by_owner` "declared in two files" case is at 8443-8457.

Not supported, or partial:

- **Extension methods** `extension SquareExt on Square { void ext() {} }`: there is no extension index (unlike C# step 4d or Kotlin step 0b). The extension's `on` type is not recorded, and its members have no owner (§02). On 0.11.0 `made.ext()` bound by name at medium (f1 L64); on 0.13.3 a call through a `Square`-typed parameter is refused instead (`candidates-in-other-files`, although the candidate is in the same file; `<scratch>/lang-docs/dart/f1`).
- **Overloads and arity**: not applicable; Dart has no overloading. `OVERLOAD_ARITY_LANGS` excludes Dart (type_hints.rs:2635-2645).
- **`member_of_calling_class` / `overrides_below`**: these are the Java/C# paths. Dart uses `bare_call_reaches` instead. No override-below handling was found for Dart (unverified beyond grep).
- **Interface `implements` of an external type** (`implements Comparable<Square>`) gives no contract evidence (§12).
- **Inheritance edges for mixin/enum/extension members**: enum and extension members have no owner, so they cannot take part.

## 07. Scoping & shadowing

- **`FileFacts::locals`** has a Dart spec, `DART_SPEC` (locals.rs:317-342, selected at 389). It records:
  - binders: formal parameters, `initialized_variable_definition`, `initialized_identifier`, for-loop variables, catch parameters, and local function names (locals.rs:319-330);
  - function scopes: `function_declaration`, `method_declaration`, `local_function_declaration`, `function_expression` (locals.rs:334-339);
  - blocks: `block`, `for_statement`.
  - Test `dart_ocaml_lua_python_rust_kotlin_swift_scala_zig` (locals.rs:3975): `args`, `cb`, `tester`, `inner`.
- **shadowed-by-local**: `void user(Function greet) { greet(); }`, where another file declares `greet`, is refused as `shadowed-by-local` (f11 L4). The same name in another function binds normally (f11 L9 `other → greet` high).
- **Locals shadow import prefixes**: `heads.locals.shadows_receiver_head(r)` guards the libscope call (cross_file.rs:6508-6510).
- **Lexical narrowing of nested definitions**: Dart is in the intra-file lexical-narrowing list (intra_file.rs:121-137). This matters little, because local functions are not callables (§02).
- **Own library beats imports**: f11 `helper()` in b.dart → b.dart's `helper`, not a.dart's (high).
- **Positional shadowing**: none (OCaml, F# and Lua only, per the CLAUDE.md architecture notes).
- **Conditional definitions**: not applicable (`DefRecord::conditional` is PHP only).
- **Gap**: a call to a local function or a local closure variable (`localFn()`, `cb()`, `h()`) goes to the external bucket rather than `shadowed-by-local` (f1 L80/L82, f11 L7; re-checked on 0.13.3, `no-candidate-in-file`). It produces no edge, and the local function's body is folded into its parent anyway.

## 08. Macros, preprocessor & codegen

- Dart has no preprocessor or macros. Dart 3 macros were cancelled upstream and have no plugin support (no Dart branch in `c_macro.rs` or `rust_macro.rs`).
- **Code generation** (`build_runner`, `*.g.dart`, `*.freezed.dart`): these are ordinary files when present. A `part 'a.g.dart'` resolves through the library scope (f6 `u → _$genFn` high). Nothing tags them as generated (no `macro:`/generated attribute; dart.rs:268).
- When a generated part is absent from the tree, `Target::Unknown` keeps calls into it from being refused (libscope.rs:40-43).
- **`name_mentions`**: never written by the Dart plugin (dart.rs has no `name_mentions`).
- Not applicable: `#define`, `#if`, templates, quote/unquote.

## 09. FFI & cross-language links

- **`ffi::link_ffi`**: no Dart coverage. grep finds no `dart` in `crates/cgg-resolve/src/ffi.rs`. `dart:ffi` (`DynamicLibrary.lookupFunction`, `@Native`) produces no edges (fixture 0.15.1: `lookupFunction('native_add')` no edge).
- **Flutter method channels** (0.15.1, `cgg_lang::bridges::flutter`, Dart/Kotlin/Java/Swift/ObjC/C++): `MethodChannel.invokeMethod` links both ways, keyed `channel#method` (`dispatch`, `low`; test `flutter_method_channels_link_both_directions_across_platforms`). Fixture 0.15.1: `P::level -> x.MainActivity.configure` (`flutter-method-channel`, low) plus the entry `<framework-entry>::ffi::flutter-method-channel::samples/battery#getBatteryLevel`. Observed: a class-field channel linked, while a top-level `const platform = MethodChannel(…)` did not in one fixture (another audit fixture linked it), so the condition is unsettled.
- **Other client→server links** (0.15.1, `dispatch`, `low`, resolver `channel`): Dart HTTP clients (`package:http`, `dio`) reach `network` routes in any language by method and path (fixture: `fetchUsers -> s.Ctl.users`, `http`); gRPC stubs, the Socket.IO client and `stomp_dart_client` sends are keyed likewise.
- **Descriptor links**: the proto linker is host-agnostic: a proto rpc links to a Dart method whose class or base names the service (`low`; fixture: `Greeter.SayHello -> GreeterService::sayHello`). Generated `*.pb*.dart` files are never targets (`GRPC_GENERATED_FILE_MARKERS`).
- **Markup code-behind**: none. `markup.rs` serves C# only.

## 10. Frameworks & entry points

Ten rules have `language: "dart"` (`crates/cgg-core/src/frameworks/rules.rs:11824-12062` at 0.15.1). None names Dart in a multi-language list. The first five are detection-only: empty `attributes`, `registrars`, `base_types` and `methods`, and a `gap` string shown in the coverage table under "seen, no rules". The five added in 0.14.0 enumerate or root by base type and method name.

| rule id | kind | detect (import prefix) | node | what it does |
|---|---|---|---|---|
| `flutter` | Lifecycle | `package:flutter` | false | Detection only. The gap names `build`, `createState`, `initState`, `didChangeDependencies`, `didUpdateWidget`, `deactivate`, `dispose`, `reassemble` as too common to match by name (rules.rs:5430-5446). |
| `flame` | Lifecycle | `package:flame` | false | Detection only. The gap names `onLoad`, `onMount`, `onRemove`, `onGameResize`, `onParentResize`, `onChildrenChanged`, `update`, `render` (rules.rs:5447-5463). |
| `dart-main` | Cli | `dart`, `package:flutter`, `package:flame` | false | Detection only. Any `dart:` import triggers it; f1 shows "dart-main — found in 1 file(s), entries NOT enumerated" (rules.rs:5464-5480). |
| `flutter-test` | Test | `package:flutter_test`, `package:test`, `package:test_api`, `package:flame_test`, `package:integration_test` | true | No entries. The gap says the plugin records no value or closure arguments; since WS26 it records tear-offs under `--reference-edges`/`--dead-code`, but there are still no registrar verbs, so the rule enumerates nothing. |
| `shelf` | Network | `package:shelf`, `package:shelf_router`, `package:shelf_static`, `package:shelf_io` | true | No entries. The gap says handler values are invisible; they are now value references under `--dead-code`, so a handler passed by name is no longer unreferenced, but no route entry is minted. |
| `equatable` | Lifecycle | `package:equatable` | false | Root marks: `props`, `stringify` on `Equatable`/`EquatableMixin` subclasses. |
| `getx` | Lifecycle | `package:get` | false | Root marks: `onInit`, `onReady`, `onClose`, `dependencies`, the middleware hooks and the app-lifecycle callbacks on `GetxController`/`GetxService`/`Bindings`/`GetMiddleware`/… subclasses. Fixture 0.15.1: `Ctl::onInit` rooted `getx:base-type`. |
| `riverpod` | Lifecycle | `package:riverpod`, `package:flutter_riverpod`, `package:hooks_riverpod`, `package:riverpod_annotation` | false | Root marks: `build`, `createState`, `initState`, `dispose`, … and the `ProviderObserver` hooks on `Notifier`/`AsyncNotifier`/`ConsumerWidget`/`ConsumerState`/… subclasses. |
| `dart-frog` | Network | `package:dart_frog` | true | Entries for `onRequest`/`middleware`, routed by the file's path under `routes/` (`path_route_dir`, rules.rs:28134). Fixture 0.15.1: `<framework-entry>::network::dart-frog::/ -> onRequest`. |
| `dart-args` | Cli | `package:args` | true | Entries for `run` on `Command` subclasses. Fixture 0.15.1: `<framework-entry>::cli::dart-args::Cmd::run`. |

- Fixture f2 coverage output: `recognised (none)`; `seen, no rules: dart-main, flutter, flutter-test`. A 0.15.1 fixture using the newer packages reports `recognised: dart-args, dart-frog, getx`.
- `member_sources_for`, `signature_methods_for`, `container_attributes_for`, `markup_kinds_for` and `visibility_entries_for` have no Dart entries. The one Dart helper-table row is `path_route_dir("dart-frog", "dart") = "routes"` (rules.rs:28134).
- **Registrar verbs**: none; the plugin reads only `ExtractCtx::reference_sites`.
- **Framework-entry nodes**: `dart-frog` and `dart-args` mint them (0.14.0); the other rules mint none (f2 has no `<framework-entry>` callables).
- Benchmark corpus: `dart-flame` (scripts/benchmark.sh:77), and `APPS` entries `app-dartpad-shelf`, `dart-flame` and `dart-flutter` (benchmark.sh:301, 360-361). The README benchmark row now reads `| flame | dart | 2,480 | 1,793 | 56% | 100ms |` (README.md:2191 at 0.15.1); benchmark.sh lines 79, 303, 405-406.

## 11. Test harness entries

- **`flutter-test`** (kind `Test`, `node: true`) is detected by import but enumerates nothing (rules.rs:5481-5503). No `<framework-entry>::test::flutter-test` node is minted (f2).
- **Test cases** `test('x', () { … })`, `testWidgets(…)`, `group(…)`, `setUp(…)` are recorded only as calls to external names. f2 audit: `test` / `expect` / `setUp` are external; `group` is in the stdlib bucket because `group` is listed in `stdlib/dart.txt`.
  - The closures' calls are attributed to the file's `main()` (f2: `main → greet`, `main → helperOnlyFromTest`, both high).
  - So a helper called only from a test body is **reached from `main`** rather than "reported as dead" as the rule's gap text says. The gap text is inaccurate for that case.
- **Test-file gating**: `_test.dart` and the `test/` directory classify a file as test code (§01). Dead-code hides its findings unless `--include-tests` is set.
- **Test roots**: a test file's `main` is rooted as `program-entry builtin:main`, not as a test root (f2 dead-code roots).
- **`TEST_CLASS_MEMBERS_ARE_ROOTS`**: not applicable (Python/PHP/Ruby).
- No annotation-based (`@isTest`) or naming-pattern test rule exists for Dart.

## 12. Dead-code analysis

- **Capabilities** (f1/f2 `--dead-code-format json`): `class: degraded`, with `visibility`, `dispatch`, `exports` and `test_tagging` all `none`. Since WS26 `value_references` is `full` (0.13.3, `<scratch>/lang-docs/dart/f2`).
  - `attributes` is measured at runtime: it is `full` when an `abstract` tag exists (f1) and `none` otherwise (f2).
  - **`max_confidence: medium`**: every Dart finding is capped at medium, so the default high threshold shows **zero** Dart findings (f1: "0 shown (high) · 6 withheld (medium) · 1 withheld (low)").
- **Roots**:
  - `builtin:main` program entry for every `main` (f1, f2), including test files' `main`.
  - `builtin:lifecycle` from `CONVENTIONAL_METHODS` (`initialize`, `to_s`, `toString`, `equals`, `hashCode`, `Dispose`, `describe`; roots.rs:101-111), which applies to every language. f1 rooted `Shape::describe`.
  - Dart has **no `LIFECYCLE` entry** (roots.rs:100), so plain Flutter `build`/`initState`/`dispose` and Flame `onLoad`/`update` are not roots. f2: `MyWidget::build` was reported `never-referenced` (medium; re-confirmed at 0.15.1). Since 0.14.0 the `riverpod` rule roots `build`/`initState`/`dispose`/… on `ConsumerWidget`/`ConsumerState`/`Notifier` subclasses, and `getx` roots `onInit`/`onClose`/… (§10).
- **Override markers**: `OVERRIDE_MARKERS` includes Dart's `@override`, and since WS20 the plugin records it (§02). On 0.13.3, `MyWidget::build` (`@override` of the external `StatelessWidget`) carries `implements-external-contract` and stays medium (`<scratch>/lang-docs/dart/f2`). Capabilities still report `attributes: none` when no `abstract` tag exists, so findings also carry `language-lacks-attributes`.
- **Evidence kinds** seen on Dart findings: `language-lacks-dispatch-model`, `language-lacks-value-references` (0.11.0 only), `language-lacks-visibility`, `language-lacks-attributes`, `no-incoming-edges`, `name-matches-unresolved-site` (f1 `compareTo` → low), `implemented-trait-surface` (f2 `Base::over`), `incoming-only-from-dead-code`.
- **Public API**: none. Dart has no visibility signal (`_private` naming is not read), and `export` directives are not turned into `FileFacts::exports`. Library code under `lib/` that nothing in the tree calls is reported (f2 `secret`, `neverCalled`).
- **Unresolved doubt quirk**: f1 `paint` (`Color.red.paint()` unresolved in the same file) shows `no-unresolved-site-with-name`. Likewise f2 `secret` despite the refused `h.secret()` site. Root cause unverified.
- **Unreachable code / test tagging / dynamic-use signals**: none (all `PluginSignals` false).

## 13. Builtins & stdlib tables

- **`crates/cgg-core/src/stdlib/dart.txt`**: 394 names (e.g. `abs`, `add`, `addAll`, `ArgumentError`, `base64`, `BigInt`, `print`, `group`, `writeln`, `exit`, `parse`), loaded at stdlib.rs:201 and 242.
  - f2/f3: `print`, `exit`, `stdout.writeln`, `Uri.parse` and `group` land in the stdlib bucket.
  - `group` (package:test) is in the list, so it is mis-bucketed as stdlib.
- **`CALLBACK_TYPE_CONSTRUCTORS`**: `("dart", "Function", false)` (stdlib.rs:728).
- **`TOP_TYPES`**: `("dart", &["Object", "Dynamic"])` (stdlib.rs:903).
- **`CAST_INTRINSICS`, `CONSTRUCTING_METHODS`, `MAYBE_TYPE_WRAPPERS`, `UNION_TYPE_CONSTRUCTORS`, `NULL_TYPE_MEMBERS`**: no Dart entries (stdlib.rs:35-139). Nullability comes from the generic `?` suffix in `declared_type`.
- **Implicit packages**: `dart:core` is treated as an implicit import in `libscope.rs:689-694`; it is not a table.
- **No `rust_types`-like wrapper tables** exist for Dart. `Future`/`FutureOr`/`Stream` are `AWAITABLE_TYPES` (stdlib.rs:887): a return type of one says nothing certain about a receiver; they are not unwrapped.
- **`--include-stdlib`**: f5 minted `<stdlib>::print` (low, `stdlib exit-node`). **`--include-external`**: `<external>::f` (f5).

## 14. Confidence & certainty

`high` is produced by:

- intra-file single candidates (f1, f3, f12);
- libscope bindings to exactly one library namespace entry (`certain: true`, libscope.rs:649-652, 695-698, 746-749; `module_certain`, cross_file.rs:6515);
- parameter-typed receivers (f1 L54, f10 L16);
- construction and cast receivers (f1 L59-62);
- typed closure parameters (f1 L76, f7);
- `super`/`this` and inherited bare calls (f1 L35-37, f2 L15-17);
- static or qualified class calls (f2 `Util.tool`);
- field receivers whose declared type is an in-tree class (0.15.1; `final Svc s = Svc();` field, `s.run()` → `Svc.run` high).

`medium` is produced by:

- by-name fan-out on untyped receivers (local receivers, even annotated ones; f10; a typed local `final Svc t = Svc(); t.run()` still fans out at medium on 0.15.1);
- several namespaces providing a name (libscope.rs:699-702, 750-753: `certain: false`);
- extension calls (f1 L64).

`low` appears only on dynamic-dispatch edges (f1 `--dynamic-dispatch`) and exit nodes.

`uncertain` (0.17.0): a `medium`/`low` edge in `-t json` carries a cause; for Dart `candidates` (fixture `docs-fx/c/dart/unc`: `t.run()` on `dynamic t` and `x.run()` on `var x = mk()` → `A::run`, `B::run`), and `name-only`/`guessed-type` where one target binds without certainty; Dart has no overloads or preprocessor, and `dynamic` edges carry none.

Mermaid marks a medium edge with a leading `?` (f3: `N13 -->|?2x| N2`, `N13 -->|?| N10`).

## 15. Dynamic use & reflection

- **No `dynuse` coverage**: `dyn_uses` is false, and `dynuse.rs` has no Dart branch (grep). `dart:mirrors` (`reflect(o).invoke(#name)`), `noSuchMethod`, `Function.apply` and `dynamic`-typed calls are not screened.
- A `dynamic` receiver `d.run()` is treated as untyped and fanned out by name, refused over the cap (f3 L8 `fanout-cap-exceeded`, 7 candidates).
- **Module-load** (`DYN_MODULE_LOADERS`): no Dart entry. Deferred `loadLibrary()` is not modelled.

## 16. Known gaps & limitations

- **`bin/` is skipped by default** (`BUILTIN_DENY_DIRS`, cgg-walk/src/lib.rs:52); every Dart CLI entry point is invisible unless the run passes `--allow-dir bin` (0.13.0; f2).
- **No constructor callables for bodiless constructors** (f1, f3; re-checked on 0.13.3). A body constructor does bind cross-file now (§03).
- **Most local variable types are not inferred**: `Foo x = …`, `var x = Foo()` and nullable locals fan out by name at medium (f10; re-checked on 0.15.1). Parameters, casts, constructions, closure parameters, typed fields (0.15.1) and (since WS23) `final x = f()` through `f`'s declared return type are typed.
- **Cascades (`..m()`), `new`/`const` constructions, operators, call-operator objects and getters/setters are not call sites** (f1, f5).
- **No registrar verbs**: tear-offs are value references since WS26, but test closures and shelf routes are still not enumerated (registrar arguments are a 0.14.0 known gap); the `flutter-test` and `shelf` gap text (rules.rs:11875, 11898) still says the plugin records no value arguments, which is now stale.
- **Enum, extension and extension-type members have no owner**; top-level getters/setters, abstract getters and local functions are not callables (f1, f3).
- **No plain Flutter/Flame lifecycle roots** exist (GetX and Riverpod subclasses are rooted by their rules since 0.14.0), and Dart findings are capped at medium (§12). `@override` is recorded since WS20, so overrides of external bases carry `implements-external-contract`.
- **Framework rules `flutter`, `flame`, `dart-main`, `flutter-test` and `shelf` are detection-only**, each with a `gap_for` text (rules.rs:11824-11898). Their texts still say Dart "carries no base type cgg can constrain them with", which is stale: Dart records bases and the newer `equatable`, `getx`, `riverpod`, `dart-frog` and `dart-args` rules match by base type and enumerate or root (0.14.0).
- **Single-letter type names** defeat the callback closure typing (f9).
- **External-module labelling** for `show`/`hide`-filtered names cites an unrelated import (f2 `dart:io`).
- **`.dart_tool/` is not denied** (f6).
- **No ignored tests** mention Dart (grep `#[ignore` with dart finds nothing).
- ~~**Stale README benchmark row** for flame~~: the row now reads 2,480 callables, 1,793 edges, 56% (README.md:2191 at 0.15.1).

## Summary scorecard

| section | support | note |
|---|---|---|
| 01 Detection & parsing | partial | `.dart` only, Dart 3 syntax parses; `bin/` dir is deny-listed, `.dart_tool/` is not |
| 02 Callables extracted | partial | methods/getters/operators/body-ctors ok; bodiless ctors, enum/extension owners, top-level accessors, local fns missing |
| 03 Call-site forms | partial | bare/member/`?.`/`!`/generic/static ok; tear-offs as value refs, member aliases, getters under `--property-edges`; cascades, `new`/`const`, operators, call operator missing |
| 04 Imports & module resolution | full | library scope with parts, exports, show/hide, prefixes, `package:` via pubspec; minor external-label quirk |
| 05 Type inference & receiver typing | partial | params, casts, constructions, closure params, bare-call result locals, field typing (0.15.1); no annotated-local or chained-return typing |
| 06 Inheritance, dispatch & overloading | partial | bases incl. mixins and `on` clauses, super, inherited bare calls, INHERITANCE_LANGS (file/import-resolved bases since 0.16.1); no extension-method index |
| 07 Scoping & shadowing | partial | DART_SPEC locals and shadowed-by-local; local fns/closure vars go external |
| 08 Macros, preprocessor & codegen | n/a | no macros; `.g.dart` parts resolve but are untagged |
| 09 FFI & cross-language links | partial | Flutter method channels, HTTP/gRPC/Socket.IO/STOMP client links, proto → Dart impl (0.15.1); no dart:ffi |
| 10 Frameworks & entry points | partial | 10 rules; dart_frog, package:args, GetX, Riverpod, Equatable enumerate or root; flutter, flame, dart-main, flutter-test, shelf detection-only |
| 11 Test harness entries | minimal | flutter-test detected, no entries; closures folded into `main` |
| 12 Dead-code analysis | minimal | degraded class, max medium, no builtin lifecycle roots (GetX/Riverpod/Equatable rule roots); value references full, `@override` caps external overrides |
| 13 Builtins & stdlib tables | partial | dart.txt 394 names, Function callback, TOP_TYPES; no wrapper tables |
| 14 Confidence & certainty | partial | high via libscope/params/casts/typed fields; local receivers stuck at medium |
| 15 Dynamic use & reflection | none | no dynuse, mirrors or noSuchMethod handling |
| 16 Known gaps & limitations | n/a | see list: bin/ skip, ctors, locals typing, cascades, value refs |
