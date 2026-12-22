# kotlin

> 0.17.1 (`integrate/0171`, 2026-12-08): members written on one line after a `}` (`class A { fun f() {} fun g() {} }`) are extracted (§16); a Kotlin `expect` declaration beside `actual` copies that tie on distance takes the call, at `medium`. Evidence: tests `kotlin_members_on_one_line_without_separators_are_extracted` and `kotlin_expect_declaration_takes_a_call_its_platform_copies_tie_on` (`crates/cgg/tests/receiver_copies.rs`); fixture `target/scratch/fx0171docs/ktexp`: `App.run -> u.Console.log` binds the `commonMain` declaration only.
>
> Re-checked against 0.17.0 (2026-12-08): inheritance fan-out (`--dynamic-dispatch`, `--dead-code`) now resolves a base by package and import and drops a pair whose parameter counts cannot meet (0.16.1), and `-t json` edges below `high` carry an `uncertain` cause (0.17.0); imports stay file-level. `file:line` citations were moved with the code through the 0.15.1→0.17.0 diff; ones marked as drifted before still may be.
>
> Re-checked against 0.15.1 (2026-12-04): data-class members are synthetic `derive:kotlin.data` callables (0.15.0), Ktor trailing lambdas are `handler_at_<line>` route handlers (0.15.1, #26), annotations on `constructor(…)` are carried, `Any`/`Unit`/`Nothing` are `TOP_TYPES`, attribute strings (`@MethodSource`, fault-tolerance fallbacks) root their members, cross-language links reach Kotlin, and the rule count is 84.
>
> Revised 2026-11-25 against cgg 0.13.3: Kotlin now records call arity (overload narrowing), callable references as value references, `override` and `abstract` markers, declared return types for call results and class-scoped property types, and has 53 framework rules; the sections below are corrected accordingly. `file:line` citations not otherwise revised date from the 0.11.0 audit and may have drifted.

The Kotlin plugin is `KotlinPlugin` in `crates/cgg-lang/src/plugins/kotlin.rs` (1,377 lines including inline tests). It parses `.kt` and `.kts` files with the crates.io grammar `tree-sitter-kotlin-sg` 0.4 (`Cargo.toml:99`, `crates/cgg-lang/Cargo.toml:34`; `tree_sitter_kotlin_sg::LANGUAGE`, kotlin.rs:26-28). Nothing is vendored. It is registered at `crates/cgg-lang/src/plugins.rs:150`.

A single recursive `KtWalker` (kotlin.rs:51-580) keeps four stacks:

- `scope`: package segments and class/object names, which form the qualified name.
- `bases`: the supertypes of the enclosing class or object.
- `implicit`: the implicit receivers of `run`/`apply`/`with` lambdas.
- the source buffer.

The walker records:

- the package (into `FileFacts::packages`) and imports;
- classes and objects (`FileFacts::classes`, plus a `Constructor` def for each class);
- `fun` declarations;
- `property_declaration` local/field types;
- every `call_expression`, with a receiver rebuilt from the tree.

The plugin declares the `attributes`, `visibility` and (since WS26) `value_refs` signals. It does **not** declare `test_defs`, `dyn_uses`, `exports`, `unreachable` or `impls`. It reads `ExtractCtx::reference_sites` (kotlin.rs:41) to record callable references (§03), but still records no registrar arguments.

No `resolver_kind` override exists, so resolution runs the generic pipeline. Kotlin-specific branches exist in:

- `cgg-resolve/src/cross_file.rs`:
  - step 0b, the Kotlin extension index;
  - `member_of_caller`;
  - JVM import handling;
  - `narrow_owner_paths`;
  - `super_owner_may_be_anonymous`.
- `heads.rs`: JVM package heads and external-module refusal.
- `type_hints.rs`:
  - scoped locals;
  - enclosing-function parameters for lambdas;
  - `settle_implicit_receivers`.
- `intra_file.rs`: lexical scoping and overload sets.
- `dispatch.rs`: `INHERITANCE_LANGS`.
- `locals.rs`: `KOTLIN_SPEC`.
- `receiver.rs`: constructs-by-call and `as` casts.

Fixtures cited below live under `<scratch>/parity/kotlin/` (f1 … f10). Each was run with `target/release/cgg` 0.11.0 using `-t json -o out.json`, and dumped with `show.py` in that directory.

## 01. Detection & parsing

- **Extensions `.kt` and `.kts`** (kotlin.rs:15-17). Fixture f8 audit: `./a.kt extension:.kt` and `./build.gradle.kts extension:.kts`. Gradle Kotlin DSL scripts are therefore analyzed as Kotlin.
- **Shebangs**: none. `shebangs()` is not overridden, so the default `&[]` applies (cgg-lang/src/lib.rs:665-667). A `#!/usr/bin/env kotlin` script without a `.kts` extension is not detected.
- **Content detection**: none for Kotlin. `crates/cgg/tests/detect_prefixes.rs:39` uses `import {prefix}.Thing` in a `.kt` file only to exercise the extension path.
- **Grammar**: a single grammar for both extensions. There is no `ts_language_for` override, so `.kts` uses the same grammar. Script top-level statements parse, but they have no enclosing callable (§02).
- **Re-parse or fallback**: none. A file with syntax errors is extracted anyway and gets `parse_status = "error"` (generic, cgg/src/lib.rs:460-464).
  - Grammar quirk: a **one-line nested class** `class Nested { fun n() {} }` inside another class body makes the file `parse_status: error`, although extraction still yields every node. Evidence: bisect fixture `bis/`, where deleting only line 13 (`class Nested { fun n() {} }`) turns `error` into `ok`.
  - A **top-level one-line `object X { fun f() = 1 }`** is misparsed by the grammar as an infix expression (`object` `X` `{…}`). The plugin repairs it with `misparsed_object` (kotlin.rs:926, 683-699). Test `a_one_line_top_level_object_keeps_its_scope` (kotlin.rs:1016).
- **Newline-sensitive call merging (grammar)**: `nested()` followed by a line starting with `(q as Shape).area()` was read as one chained call. In fixture f1, the `(q as Shape).area()` site on line 60 was attributed to line 59 and fanned out at medium.
- **Depth skip**: shared by every language. A tree deeper than `MAX_TREE_DEPTH` = 4000 is skipped as `SkipReason::TooDeep` (cgg/src/lib.rs:454-459).
- **Minified handling**: Kotlin does not override `max_line_bytes` (no override in kotlin.rs). The generic rule applies: locals are not collected when any line exceeds 2,000 bytes (cgg/src/lib.rs:161, 483-488).
- **Test-file classification** (path based, cgg-core/src/testfile.rs):
  - any `src/test/` Maven/Gradle layout (testfile.rs:61-67);
  - names `*Test.kt` / `*Tests.kt` (testfile.rs:103).
  - `*IT.kt`, `*Spec.kt` (Kotest/Spek) and `src/androidTest/` are **not** listed (testfile.rs:103).

## 02. Callables extracted

Qualified names are `<package>.<Class…>.<name>`, joined with `.` (kotlin.rs:74-80). The package is pushed onto `scope` (kotlin.rs:146-163). **Only classes and named objects push scope.** Functions, companion objects, anonymous objects and lambdas do not.

Supported shapes:

- **Top-level function** `fun topLevel() {}`:
  - In a file **without** a package it is a `FreeFunction` (kotlin.rs:327-333). Test `top_level_function` (kotlin.rs:1082).
  - In a file **with** a package it becomes an `InherentMethod` (JSON kind `method`), because the package is on `scope`. Fixture f1: `com.acme.util.topHelper  method`.
  - cross_file.rs:3929-3932 documents this and compensates by indexing top-level functions by QN (`top_level_fns`).
- **Class member** `class Service { fun run() {} }` → `InherentMethod` `com.example.Service.run`. Test `class_methods_with_package` (kotlin.rs:1063).
- **Class as constructor**: every named `class_declaration` (`class`, `data class`, `enum class`, `value class`, `interface`, `fun interface`, `sealed interface`) emits a `Constructor` def. Its span is the whole class and it carries the class's annotations (kotlin.rs:168-207).
  - Fixture f1: `com.acme.Shape constructor`, `com.acme.Ev constructor`, `com.acme.Pt constructor`.
  - **Partial**: interfaces get a constructor node too, although they cannot be constructed (f1 `com.acme.Shape`, `com.acme.Ev`; still so in 0.13.3 fixture `lang-docs/kotlin/f1`, `p.Svc` kind `constructor`, and at 0.15.1).
  - Annotations on a primary or secondary `constructor(…)` are carried too (0.15.1, `kotlin.rs::constructor_attributes`; fixture: `class Q @Inject constructor(…)` gives `p.Q` attributes `['@Inject']`).
- **Secondary constructor and `init {}` blocks**: no node of their own. Their calls are attributed to the class's `Constructor` node, because its span covers them. Fixture f8: edges `u.Op -> u.Op.compute` from `init { compute() }` (L11) and from `constructor(x: Int) : this() { compute() }` (L12).
- **Nested and inner classes** `class Op { class Nested { fun n() {} } }` → `u.Op.Nested` (constructor) and `u.Op.Nested.n`. Fixture f8.
- **Named object** `object Registry { fun lookup() }` → `com.acme.Registry.lookup`. A `ClassDecl` is recorded, but no constructor node is emitted (kotlin.rs:209-231). Fixture f1.
- **Companion object** (named or unnamed): **transparent**. Its members are filed under the enclosing class (kotlin.rs:232-236). Fixture f1: `com.acme.Square.make`. Fixture f8: `companion object Factory { fun create() }` → `u.Op.create`. cross_file.rs:4041-4049 (`kotlin_import_path`) strips `.Companion.` from imports to match.
- **Extension function** `fun String.shout()` → `InherentMethod` named `shout`, owner = enclosing scope (the package). The receiver type is **not** in the QN (kotlin.rs:323-333). Fixture f1: `com.acme.util.shout`. Test `extension_function` (kotlin.rs:1091).
  - Extensions are recognised later from the signature text (`is_kotlin_extension`, cross_file.rs:5026; test `kotlin_extension_signatures_are_recognised`, cross_file.rs:11341).
- **Generic, `suspend`, `operator`, `infix`, `@JvmStatic` functions** are all ordinary `function_declaration`s. Fixture f1: `com.acme.generic`, `com.acme.later`, `com.acme.Square.plus`. Fixture f8: `u.shl2`, `u.Op.invoke`, `u.Op.get`, `u.Op.component1`, `u.Op.create` with `@JvmStatic`.
- **Overloads**: two same-QN defs are kept. Fixture f1: `com.acme.overloaded` ×2. Fixture f2: `p.Over.f` ×2.
- **Abstract and interface members** `interface Shape { fun area(): Double }`, `abstract fun draw()` → `InherentMethod`. Since WS22 a bodiless one is tagged `abstract` (an `external` or `expect` one is not; test `bodiless_interface_and_abstract_members_are_tagged_abstract`, kotlin.rs:1391), so duck-typed fan-out drops it when a concrete candidate survives. 0.13.3 fixture `lang-docs/kotlin/f1`: `p.Svc.go` carries `abstract`.
- **Local (nested) functions** `fun outer() { fun helper2() {} }` → a node **without the outer function in its QN** (`p.helper2`; still so in 0.13.3, fixture `lang-docs/kotlin/f1` `p.inner`, kind `method`). It can collide with a same-named top-level function. Fixture f2: two `p.helper2` nodes, from a.kt line 19 and b.kt line 2. The intra-file call binds to the nested one (high).
- **Object-expression members** `object : Svc { override fun go() {} }` → a node QN'd at the **enclosing scope** (`p.go`), with no anonymous owner. Fixture f2.
- **Visibility** (`vis`) is read from the grammar `visibility_modifier`, defaulting to `Public` (kotlin_vis, kotlin.rs:659-678). Tests `an_annotation_argument_does_not_hide_the_visibility_modifier` (kotlin.rs:1307) and `visibility_defaults_to_public_and_ignores_parameter_names` (kotlin.rs:1325).
  - Constructor defs set no `vis` (kotlin.rs:193). JSON shows `vis=None` (f1).
- **Attributes**: annotations via the shared `attrs::collect`, stored verbatim (`@GetMapping("/x")`, `@Composable`, `@JvmStatic`) (kotlin.rs:194, 353; attrs.rs:32-41). Fixture f5.
  - Since WS20 the `override` modifier is recorded as the `override` attribute (`attrs::with_override_marker`; 0.13.3 fixture `lang-docs/kotlin/f1`: `p.SvcA.go[override]`). Other modifiers (`open`, `external`, `suspend`, `operator`) are not attributes. Fixture f5: `w.Nat.nativeCall attrs=` (empty) for `external fun`.
- **Base types on members**: each method's `DefRecord::base_types` is the enclosing class's or object's supertypes (kotlin.rs:340-342). Test `a_superclass_written_as_a_constructor_call_is_a_base` (kotlin.rs:1260).

Not supported or partial:

- **Property accessors** `val p: Int get() = …`: no node by default. Under `--property-edges`, `cgg_lang::property_reads` (property_reads.rs:136) makes a getter a `Property` callable and a typed read an edge (0.13.3 fixture `lang-docs/kotlin/f3`: `val size: Int get() = compute()` gives `q.Box.size -> q.Box.compute` and `use -> q.Box.size [high property]`). **Partial**: a `get()` written on the line after the property, the usual layout, is not recognised (same fixture, no `q.Box.size` node). Calls inside them go to the class's constructor node (f8 L9 `u.Op -> u.Op.compute`), or have **no source** at top level.
- **Extension properties** `val String.ext: Int get() = length`: no node (f8).
- **Top-level `val lam = { … }` lambdas, `val local = fun() {}` anonymous functions, and all lambdas**: no node. Exception (0.15.1): a trailing lambda passed to a registrar verb of a Kotlin rule (Ktor `get("/x") { … }`, `onCallReceive { … }`) is a `handler_at_<line>` closure (`record_inline_handlers`); bare verbs only in a file importing the rule's `detect` prefix. Fixture: `p.handler_at_8` (`synthetic`), `handler_at_8 -> p.helper`, entry `<framework-entry>::network::ktor::get("/x")`. Since 0.16.0 `-t json` marks such a node `synthetic_kind: "closure"` (fixture `docs-fx/c/kotlin/syn`: `handler_at_4`).
  - Inside a function, their calls are attributed to the enclosing function (f1 L57 `main -> topHelper` from `val local = fun() { topHelper() }`).
  - At top level they are unresolved with `src: null` (`no-candidate-in-file`). Fixture f1, site L32.
- **Script (`.kts`) top-level statements**: no callable. Calls are `no-enclosing-callable` (f8: `helperK` at build.gradle.kts L3, L4). Script `fun`s get QN without a package (`helperK`, kind `function`).
- **`typealias`**: nothing recorded (f8).
- **Delegated members** `class D(val d: Svc) : Svc by d`: there is no node for the delegated `go`. Only `Svc` is recorded as a base (f2; kotlin.rs:612).
- **Enum entries with bodies**: no nodes. **`data class` members** (`copy`, `componentN`, `equals`, `hashCode`, `toString`) are synthetic `derive:kotlin.data` callables since 0.15.0 (`plugins/generated.rs`; fixture: `usePt -> p.Pt.copy` and `-> p.Pt.component1` high). Since 0.16.0 `-t json` marks these nodes `synthetic_kind: "generated"` (`docs-fx/c/kotlin/syn`: `D.copy`, `D.component1`, …).

## 03. Call-site forms

Every `call_expression` is recorded by `record_call` (kotlin.rs:470-527). The callee is either a `simple_identifier` (bare) or a `navigation_expression` (receiver call). Any other callee kind is dropped (kotlin.rs:503).

Supported shapes:

- **Bare call** `helper()` → name `helper`, empty receiver. Test `call_expressions` (kotlin.rs:1107).
- **Method call** `obj.run()`, `Obj.run()`, `x?.run()` → receiver `obj` / `Obj` / `x`. Test `plain_receivers_and_bare_calls_are_unchanged` (kotlin.rs:1248).
- **Chained or complex receivers** are rebuilt from the tree by `receiver_text` (kotlin.rs:733). Test `a_chained_receiver_is_kept_not_dropped` (kotlin.rs:1141):
  - `other.stream.close()` → `other.stream`
  - `x.a().close()` → `x.a()`
  - `x!!.close()` → `x`
  - `x?.y?.close()` → `x.y`
  - `list.map{}.filter{}.close()` → `list.map().filter()`
  - `"s".close()` → `""`
  - `(y).close()` → `y`
- **Multi-line chains** are recorded without line breaks or comments. Test `a_receiver_chain_is_rebuilt_without_its_line_breaks` (kotlin.rs:1182).
- **`this`, `super` and `super<B>`** → `this` / `super`. Test `this_and_super_receivers_are_kept` (kotlin.rs:1189).
- **Labelled `this@Outer`** → `Outer` when `Outer` is an enclosing scope; otherwise the text (`this@run`). Test `a_this_labelled_with_an_enclosing_class_is_that_class` (kotlin.rs:1198). Fixture f1: `this@Square.draw()` → `Square.draw` (high).
- **Constructor call** `Foo(1)`: a bare call to the class name. It binds to the class `Constructor` node (f1 `main -> com.acme.Square` high; `main -> com.acme.util.Helper` high via import).
- **Constructed or cast receiver** `Foo(x).m()`, `(x as Foo).m()`, `(x as? Foo)?.m()` → typed receiver `Foo` (`typed_receiver = true`) through `receiver::peel` (kotlin.rs:493-500; receiver.rs:46-51 `constructs_by_call` includes `kotlin`; receiver.rs:180-185 `as_expression`).
  - Tests `a_constructed_receiver_is_its_type` (kotlin.rs:1210) and `kotlin_constructions_across_lines_and_casts` (receiver.rs:582).
  - Fixture f7: `(x as Svc).go()` and `(x as? Other)?.go()` both resolve high.
- **Package-qualified call** `kotlinx.coroutines.runBlocking {}` → receiver `kotlinx.coroutines`. Test `a_package_qualified_call_keeps_its_package` (kotlin.rs:1235).
- **Explicit type arguments** `generic<Int>(1)`, `gen<Svc>()`: recorded under the bare name. Fixture f1: `main -> com.acme.generic` (high). Fixture f7: `r4 -> t.gen` (high).
- **Trailing-lambda calls** `list.forEach { … }`, `runBlocking { }` are ordinary call expressions. The lambda body is walked, and its calls belong to the enclosing function.
- **Scope-function implicit receivers**: inside `x.run { m() }`, `x.apply { m() }` and `with(x) { m() }`, a bare call carries receiver `x` with `implicit_receiver = true`.
  - The receiver set is `KOTLIN_RECEIVER_SCOPE_EXTENSIONS` = `run`, `apply` and `KOTLIN_RECEIVER_SCOPE_FUNCTIONS` = `with` (stdlib.rs:25, 29; kotlin.rs:110-142, 250-276).
  - Test `scope_function_lambdas_give_bare_calls_their_receiver` (kotlin.rs:1341). Fixture f1: `with(q) { draw() }` → `Square.draw` (high) and `q.apply { area() }` → `Square.area` (high).
- **Unrecoverable receiver**: `dot_call = true` keeps the call from being read as bare (kotlin.rs:509-511).
- **Arity** (WS28): every call records `RefRecord::arity` (`call_arity`, kotlin.rs:854); a trailing lambda counts as one argument and a spread leaves the count unknown. See §06.
- **Callable references** (WS26): under `--reference-edges` or `--dead-code`, every `callable_reference` and every navigation through `::` (`::f`, `T::m`, `x::m`, `this::m`, `a.b::m`) is a `value_ref` site (`record_callable_reference`, kotlin.rs:607), resolved as the call through that receiver would be. A class literal (`Foo::class`) is not one; a property reference is dropped when no callable carries the name; `x::m` through an untyped variable binds only through its type. 0.13.3 fixture `lang-docs/kotlin/f1`: `val g = ::top` gives `refs -> p.top [high reference]`.

Not supported:

- **Operator calls by syntax**: `a + b` (`plus`), `o()` (`invoke`), `o[1]` (`get`), destructuring `val (a) = o` (`component1`), `in` (`contains`), `by` delegates (`getValue`). None is a call site. Fixture f8: no edges to `Op.invoke`, `Op.get`, `Op.component1` or `Op.plus`. Fixture f1: `q + q` has no edge to `Square.plus`. Still so in 0.13.3 (fixture `lang-docs/kotlin/f1`: `a + a; a()` give no edges).
- **Infix function calls** `1 shl2 2` (an `infix_expression`, not a `call_expression`): not recorded. Fixture f8: no edge to `u.shl2`.
- **Property reads through getters** (`o.p`) and extension properties (`"s".ext`): not calls (f8).
- **Registrar arguments**: not captured. Since 0.15.1 a trailing lambda of a registrar verb (Ktor) is minted as a handler (§02); a `::handler` argument is a value reference (above); any other lambda passed to a framework is not a node.
- **Calling a local lambda variable** `val target = { 1 }; target()`: refused as `shadowed-by-local` (f6 L12). That is correct, but the call yields no edge to the lambda body (no node).

## 04. Imports & module resolution

Import records:

- `import a.b.C` → `ImportRecord{kind:"import", path:"a.b.C", alias:"C"}`.
- `import a.b.f as g` → alias `g` (record_import, kotlin.rs:358-395).
- `import a.b.*` → path `a.b.*` (the `identifier` text). Test `imports_captured` (kotlin.rs:1098).

Package: `package com.acme.util` → `FileFacts::packages = ["com.acme.util"]`, also pushed as the QN prefix (kotlin.rs:146-163). Test `package_is_recorded` (kotlin.rs:1125).

Resolution:

- **Import tables**: Kotlin uses the shared Scala/Java/Groovy branch (cross_file.rs:2184-2202). `a.b.*` / `a.b._` → `unqualified_prefixes`; `a.b.C` → `direct_imports[C]`.
- **Constructors and top-level functions through an import** `import com.example.Foo` + `Foo()`, `import com.example.helper` + `helper()` → `module_aliases` (cross_file.rs:6838-6848). Fixture f1: `main -> com.acme.util.Helper` (high) and `main -> com.acme.util.topHelper` (high).
- **Star imports** `import s.other.*` + `starFn()` → resolved at medium (fixture f6 L20).
- **Imported extensions** (`import com.acme.util.shout`, `"x".shout()`) → step 0b. They are **high** when the import names the extension exactly (cross_file.rs:2950-2965). Fixture f1 L40 is high. Test `kotlin_extension_calls_resolve_through_their_scope` (resolve.rs:5414).
- **Companion-imported extensions** `import okhttp3.HttpUrl.Companion.toHttpUrl` → `kotlin_import_path` strips `.Companion.` (cross_file.rs:5092). Test `a_companion_imported_kotlin_extension_resolves` (resolve.rs:5547).
- **External-module refusal** (`heads.rs`):
  - Each Kotlin `import` binds its local name to its JVM package. It is external unless `vocab.jvm_workspace(pkg)` (heads.rs:535-571, Kotlin arm 538-541).
  - A dotted receiver whose head is a package root is read by `jvm_package_head` (heads.rs:934, 828-858). Workspace packages come only from declared `package` lines (heads.rs:33-34, 70-74, 145).
  - Fixture f6: `delay(1)` after `import kotlinx.coroutines.delay` → `<external>::delay`.
  - Fixture f1: `File("a").readText()` → `java.io.File` bucket; `OkHttpClient().newCall()` → `okhttp3.OkHttpClient` bucket.
  - Test `kotlin_receivers_are_never_read_as_bare_calls` (resolve.rs:5244).
- **Member beats import**: a bare call to a member of the calling class (or one inherited) is that member, even when the name is imported from outside (cross_file.rs:6428-6455). Test `a_bare_call_to_an_inherited_member_is_that_member` (resolve.rs:5519).
- **Typed owner anchoring**: a by-name import of a type that names another path is a different type (`anchored`, cross_file.rs:5697-5700).
- **Owner narrowing**: a qualified JVM receiver type `Response.Builder` narrows same-named owners (`narrow_owner_paths`, cross_file.rs:6639). Test `a_qualified_jvm_receiver_type_narrows_same_named_owners` (cross_file.rs:17682).
- **Kotlin packages feed Scala's package vocabulary** (libscope.rs:815).

Not supported or partial:

- **`not-in-imported-module`**: not applicable. `modules.rs` (`ModuleIndex`) has no Kotlin branch (grep finds no `kotlin` there).
- **Import alias of an object member** `import u.Q.qf as aliased; aliased()`: **no edge**. Fixture f8: `aliased` is in the `(unattributed)` bucket.
- **Import alias of an object** `import com.acme.util.Fmt as F; F.fmt()`: unresolved, `candidates-in-other-files` (fixture f1 L41). Both alias gaps remain in 0.13.3 (fixture `lang-docs/kotlin/f2`).
- **Scoped imports** (0.16.1): not applicable; `SCOPED_IMPORTS_NA` in `crates/cgg/tests/scoped_imports.rs` gives "imports are file-level only".
- **No manifest reading**: `build.gradle(.kts)`, `settings.gradle` and Android `AndroidManifest.xml` are not read. There is no `manifest.rs` use in kotlin.rs.
- **No JVM cross-language linking**: `language_family` leaves the JVM family commented out (cgg-core/src/lang_family.rs:26). Kotlin → Java and Java → Kotlin calls in one tree produce **no edges**. Fixture f9:
  - `J.sj()`, `x.m()` and `J()` from Kotlin are `no-candidate-in-file` and unattributed;
  - `K.Companion.kf()` and `KUtilKt.top()` from Java are external.
  - CHANGELOG.md:263-264 notes Java findings whose only callers are "in Kotlin (not linked)".
  - Still so in 0.13.3: the JVM row of `language_family` is still commented out, and in fixture `lang-docs/kotlin/f2` a Kotlin `J.sj()` call to a Java class in the same package is `no-candidate-in-file`.

## 05. Type inference & receiver typing

Supported shapes:

- **Parameters** `fun r2(s: Svc) { s.go() }` → `name: Type` from `signature_hint` (type_hints.rs:1434-1455, `parse_colon_param`; unit test type_hints.rs:3234). Fixture f10 L7: high.
- **Nullable parameters** `s: Svc?` → `Svc`, via `declared_type` (annotation.rs:167, 173). Unit test `lang_params("kotlin", "fun f(a: Foo?, b: List<Foo>?)")` (type_hints.rs:3667). Fixture f10 L8: high.
- **Property and local declared types** `val q: Square`, `private var h: Foo?`, `lateinit var e: Svc` → `LocalType` (record_local_type, kotlin.rs:397-445).
  - Nullable is stripped.
  - A nested type `Hpack.Reader` → `Reader`.
  - A package-path type `okio.Buffer` → not typed.
  - Test `a_nullable_property_is_typed_as_its_type` (kotlin.rs:1033). Fixture f7: H4 (`private val d: Svc = Svc()`) and H5 (`lateinit var`) are high.
- **Constructor-initialised locals** `val x = Foo(…)` → `Foo`, only when the callee is a single capitalised identifier (kotlin.rs:447-467). Fixture f6 L21-22 `late`/`n` are high.
- **Scoped locals**: a Kotlin local is looked up in the calling function before the file-wide map (type_hints.rs:783-798; CLAUDE.md "C# and Kotlin locals are looked up in the calling function before the file-wide map").
- **Lambdas and object expressions see the enclosing function's parameter types** (type_hints.rs:698-715, "Kotlin (WS14b)"). The type's trailing `?` is trimmed. Primary-constructor spans (`Constructor` defs) are excluded on purpose.
- **Casts and constructions** (§03): `as`, `as?` and `Foo(…)` give `typed_receiver`.
- **Implicit receivers**: `settle_implicit_receivers` (type_hints.rs:2369) keeps `x`'s receiver for a bare call in a `run`/`apply`/`with` lambda only when `x`'s type declares that member. Otherwise the call reverts to bare. Test `implicit_receivers_settle_by_the_receivers_members` (type_hints.rs, around line 4160).
- **Return types** (WS35): the `signature_hint` now runs to the body, so the declared return type after the parameter list (`fun make(): Tool`) is read through the call-result path (`CALL_RESULT_LANGS`). A bare call types its receiver (`make().work()`) or a `val` local: from the calling class's own member when it is the run's one member, extension or local function of that name (`ReturnTypeIndex::kotlin_scoped`), else from the top-level functions, the calling file's own first, when all agree. Never for an imported name, a name some member, extension or local function also carries, a call in an extension body or scope-function lambda, a type parameter, a container or function type, or `Any`/`Unit`/`Nothing`. 0.13.3 fixture `lang-docs/kotlin/f1`: `make().work()` and `val t = make(); t.work()` both bind `p.Tool.work` at high, beside an unrelated `p.Other.work`.
- **Class-body and primary-constructor properties** (0.11.1): a property's declared type, or a constructor `val`/`var` parameter's, is a declaration scoped to the class that declares it (`kotlin_property_at`). 0.13.3 fixture `lang-docs/kotlin/f1`: `class H1(private val a: SvcA) { fun f() { a.go() } }` binds `p.SvcA.go` at high.

Not supported or partial:

- **Lambda parameters** `f { s -> s.go() }`, `it.go()`: untyped. `closure_types.rs` covers only Dart/C#/Scala, and `CALLBACK_TYPE_CONSTRUCTORS` has no Kotlin row. Fixture f10 L12; still so in 0.13.3 (fixture `lang-docs/kotlin/f1`: `lam { s -> s.go() }` with `f: (Svc) -> Unit` fans out to `SvcA.go`, `SvcB.go` at medium).
- **Smart casts** `if (x is Svc) x.go()`: the receiver keeps the declared `Any` type and is unresolved (`candidates-in-other-files`, fixture f7 L13; same in 0.13.3 fixture `lang-docs/kotlin/f1`).
- **`Any`/`Unit`/`Nothing` are Kotlin `TOP_TYPES`** (0.11.2, stdlib.rs:910): a declared return of those types nothing, but a parameter typed `Any` still reads as `Any` (0.15.1 fixture `u(x: Any)`: `candidates-in-other-files`).
- **Delegated properties** `val g by lazy { Svc() }`: untyped (fixture f7 H6, medium fan-out).
- **Generic containers** `List<Svc>`, `vararg s: Svc` → the container. `s.first().go()` fans out (fixture f10 L9, L10).
- **No Kotlin entries** in `MAYBE_TYPE_WRAPPERS`, `NULL_TYPE_MEMBERS` or `UNION_TYPE_CONSTRUCTORS` (stdlib.rs:104-140). Nullability is handled only by the `?` marker.
- **Weak receiver types** (`RefRecord::weak_receiver_type`): never set by the Kotlin plugin.
- **Locals are file-wide in the plugin** (`scope_byte` = declaration start). Scoping is applied in the resolver (above), not via `scoped_types`.

## 06. Inheritance, dispatch & overloading

Supported:

- **Base-class records**: `kotlin_bases` (kotlin.rs:818) reads every `delegation_specifier`: bare `I`, `Base()`, `Exception("x")`, `I by impl` and `pkg.Gen<T>()`.
  - These go both to `FileFacts::classes` (one `ClassDecl` per class and object, including bodiless ones, kotlin.rs:288-298) and to each member's `base_types`.
  - Tests `a_superclass_written_as_a_constructor_call_is_a_base` (kotlin.rs:1260) and `a_one_line_top_level_object_keeps_its_scope`.
- **Inherited members**: `l.shared()` on a `Leaf` → `Base.shared` (fixture f2 L14, high), through `resolve_via_bases`.
- **`super.m()`**: resolves through the base chain. Fixture f2: `Leaf.start -> Base.start` through `Mid`, medium.
  - It is **never high** for Kotlin: `super_owner_may_be_anonymous` (cross_file.rs:6380) exists because an object expression's `super` is recorded against the enclosing class. CHANGELOG.md:57.
  - Test `super_resolves_through_the_declared_base_chain` (resolve.rs:5298).
  - A chain leaving the tree is refused as `super-base-out-of-graph` (Kotlin records every class; CLAUDE.md step 3).
- **`member_of_calling_class`**: a bare call reaches the calling class's own or inherited member before any import (cross_file.rs:6428-6455). Fixture f2 L8: `Leaf.start -> Base.shared` (high).
- **Overrides below a base member**: in f2, `Base.start`'s `draw()` bound to both `Base.draw` and `Square.draw` (fixture f1 L11, medium). This is the override fan-out.
- **`--dynamic-dispatch` / inheritance fan-out**: `kotlin` is in `INHERITANCE_LANGS` (dispatch.rs:143-158). Fixture f2 `--dynamic-dispatch` produced:
  - `Base.start -> Leaf.start`, `Base.hook -> Leaf.hook`;
  - `Svc.go -> SvcA.go`, `Svc.go -> SvcB.go`;
  - all `low`, `dynamic dispatch:inheritance`.
  - Since 0.16.1 the base is resolved by package (`class_scope.rs`, dotted space: enclosing type, imports, the file's own package, full names; the bare name only when nothing places it), and a pair whose parameter counts cannot meet is dropped (`ARITY_OVERRIDE_LANGS`, dispatch.rs). Fixture `docs-fx/c/kotlin/inh` (0.17.0, multi-line classes): `a.Shape.draw -> a.Circle.draw` and `b.Shape.draw -> c.Sq.draw` (`import b.Shape`) only; `size(x: Int)` and `size(x: Int, y: Int)` give no edge.
- **Extension functions** (step 0b, cross_file.rs:6390-6413):
  - `expr.ext()` binds to an extension declared in the calling file or imported by name, unless the receiver's known type declares a same-named member (members win, `kotlin_extension_in_scope`, cross_file.rs:5051).
  - Duck-typed fan-out drops out-of-scope extensions and non-extension top-level functions (`receiver_call_target`, cross_file.rs:4993, 8173-8189).
  - Tests `kotlin_extension_calls_resolve_through_their_scope`, `kotlin_duck_typing_offers_only_extensions_in_scope` (resolve.rs:5457, 3017).
- **Overload sets**: `kotlin` is in `binds_same_name_set`, so same-file same-QN overloads are one callee, never cap-refused.
- **Arity narrowing** (WS28): Kotlin is in `OVERLOAD_ARITY_LANGS`; `accepts_arity` keeps the overloads whose parameter list accepts the call's count (defaults and `vararg` read; never empties a set), and a single survivor is `high` when the lookup is otherwise certain. A typed lookup reads the whole overload set even when the count is unknown. 0.13.3 fixture `lang-docs/kotlin/f1`: `overloaded(1)` binds only the one-parameter overload and `overloaded(1, 2)` only the two-parameter one, both high.

Not supported or partial:

- **Same-file member of another class is ambiguous**: a bare `hook()` in `Base.start` with `Base.hook` and `Leaf.hook` both in the file is refused as `ambiguous-in-file`. Intra-file does not prefer the enclosing class's member for Kotlin, as it does for Dart/C++. Fixture f2: two `ambiguous-in-file` records (L3, L8). Still so in 0.13.3 (fixture `lang-docs/kotlin/f4`, with `Leaf` unrelated to `Base`). When the classes are written on one line each (fixture `lang-docs/kotlin/f1`), the call instead binds both `Base.hook` and the unrelated `Leaf.hook` at medium.
- **`CLASS_RECORDS_ARE_EXACT`** excludes Kotlin (`["java", "csharp"]`, dispatch.rs:165). Member `base_types` are merged into the owner's bases.
- **Bare-call scope is not restricted** for Kotlin: `bare_call_reaches` documents Kotlin as "unchanged where the bare-name scope depends on types cgg does not have" (cross_file.rs:4923-4925).
- **Object-expression methods** have no anonymous owner (they are QN'd at the enclosing scope, f2 `p.go`). Calls through the object variable fan out (f2 L3: `o.go()` → `Svc.go`, `SvcA.go`, `SvcB.go`, medium).
- **Interface members are tagged `abstract`** since WS22 (§02), and are dropped in favour of a concrete candidate.
- **`impls` signal not declared**: the dead-code table reports `dispatch: none` for Kotlin (fixture f4 capabilities). Every finding carries `language-lacks-dispatch-model`.
- **Class delegation** `: Svc by d`: no forwarding edges.

## 07. Scoping & shadowing

Supported:

- **`FileFacts::locals`**: Kotlin has a `locals.rs` table (`KOTLIN_SPEC`, locals.rs:244-261; dispatch at locals.rs:386).
  - Binders: `parameter`, `variable_declaration` (in scope after its `property_declaration`), `lambda_parameters`.
  - Functions: `function_declaration`, `lambda_literal`, `anonymous_function`, `secondary_constructor`.
  - Blocks: `statements`, `for_statement`, `control_structure_body`.
  - Patterns: `multi_variable_declaration`.
  - Tests `dart_ocaml_lua_python_rust_kotlin_swift_scala_zig` (locals.rs:3975; `fun f(a: Int) { val k = 1; xs.map { e -> e } }` binds `a`, `k`, `e`) and `a_declaration_is_not_in_scope_in_its_own_initializer` (Kotlin case `val now = now()`).
- **`shadowed-by-local`**: a bare call through a parameter or local is never another file's function. Fixture f6: `fun shad(target: () -> Unit) { target() }` and `val target = { 1 }; target()` → both `shadowed-by-local`.
- **Lexical narrowing of nested definitions**: `kotlin` is in `lexically_scoped` (intra_file.rs:121-139). A class span (Kotlin `Constructor` def) is not treated as a lexical scope (intra_file.rs:372-379). Unit test at intra_file.rs:1243-1253 ("a Kotlin member is not a local of its class's constructor span").
- **External-head shadowing**: a receiver headed by a local is not an import (heads.rs, `shadows_receiver_head`).

Not supported:

- **Positional shadowing**: OCaml/F#/Lua only (intra_file.rs:408).
- **Conditional definitions** (`DefRecord::conditional`): PHP only. Not applicable to Kotlin.
- **Nested functions carry no parent in their QN** (§02). Two local functions of the same name in different functions of one file share a QN, and only lexical narrowing tells them apart.

## 08. Macros, preprocessor & codegen

Not applicable. Kotlin has no macros or preprocessor.

- No `macro:<name>` tagging occurs.
- No `name_mentions` are recorded (kotlin.rs never writes `name_mentions`).
- Annotation processors and compiler plugins are not modelled: kapt/KSP-generated code (Dagger components, Room DAOs, `kotlinx.serialization` serializers, Compose compiler output). Generated sources are analyzed only if they exist on disk in the tree. Data-class members (`copy`, `componentN`, `equals`, `hashCode`, `toString`) are minted as `derive:kotlin.data` synthetic targets (0.15.0).
- `@file:JvmName("AKt")` has no effect on naming (fixture f8).

## 09. FFI & cross-language links

- **JNI**: not supported for Kotlin. `ffi::classify_ffi` keys `native` / `jniexport` attributes (ffi.rs:674, 678), but Kotlin declares native methods with the `external` modifier, which the plugin does not record as an attribute. Fixture f5: `w.Nat.nativeCall attrs=` (empty), and no FFI edge.
- **PyO3, wasm-bindgen, napi, P/Invoke, `extern "C"`, asm**: not applicable.
- **Descriptor links** (`descriptor::link_descriptors`) are language-agnostic: a Protobuf rpc links to a method whose owner or a declared base names the service (`_` ignored); since 0.14.0 generated files, `*Client`/`*Stub`/`Unimplemented*`/mock owners and message types are never targets. Fixture f5: `g.Greeter.SayHello -> w.GreeterImpl.sayHello` (low, `descriptor-linker`).
- **Cross-language links** (0.14.0–0.15.1): `kotlin-js-export` `@JsExport` entries (kind `ffi`; fixture: `<framework-entry>::ffi::kotlin-js-export::w.exported`), `react-native` `@ReactMethod`, Flutter method-channel handlers (fixture: Dart `P::level -> x.MainActivity.configure`, `dispatch:flutter-method-channel`), and client/server links from HTTP clients (RestTemplate, Ktor client, Retrofit), gRPC stubs, queues, STOMP and the Socket.IO client (`dispatch`, `low`, resolver `channel`).
- **Markup code-behind** (`markup.rs`): C# only. Android XML layouts (`android:onClick="handler"`) and data-binding expressions are not read.
- **JVM interop with Java/Scala/Groovy files in the same tree**: no edges (§04, fixture f9; lang_family.rs:32).

## 10. Frameworks & entry points

Rules are keyed `(id, language)` and matched against `rule.language == "kotlin"` only (cgg-resolve/src/frameworks/mod.rs:82-111, 596).

**0.15.1 update.** There are now **84 Kotlin rules**. New since 0.13.3: `react-native` (ffi), `spring-di`, `bukkit`, `forge-events`, `libgdx`, `jda`, `netty`, `quartz`, `bpmn-delegates`, `rocketmq`, `xxl-job`, `log4j-plugins`, `spring-websocket`, `spring-message-mapping` (which now holds `MessageMapping`/`SubscribeMapping`), `dgs`, `spring-graphql`, `temporal`, `grpc-kotlin`, `fault-tolerance`, `spring-ai`, `spring-ai-hooks`, `langchain4j`, `langchain4j-agentic`, `langchain4j-hooks`, `koog` (tool), `intellij-platform`, `androidx-paging`, `room`, `kotlinx-serialization`, `flink` and `kotlin-js-export` (ffi). Annotations written on `constructor(…)` apply to the class's constructor node (0.15.1), which matters for `jsr330-inject`/`spring-di`.

**0.13.3 update.** `cgg-core/src/frameworks/rules.rs` then had **53 Kotlin rules** (counted by `language: "kotlin"`). WS24 added Kotlin copies of 23 Java rules: `spring-jobs`, `spring-messaging`, `jakarta-rs`, `micronaut`, `akka`, `java-concurrent`, `servlet`, `java-closeable`, `jsr250-lifecycle`, `spring-context`, `jsr330-inject`, `gradle-services`, `gradle-model-rules`, `jackson`, `moshi`, `junit-sources`, `testng`, `caliper`, `jpa-mapping`, `hibernate-listeners`, `storm`, `javafx` and `swing`. The Android `activity`, `fragment`, `service`, `contentprovider` and `application` rules now carry `base_types` and match by supertype (e.g. `android-activity` at rules.rs:4077); their stale "does not record class supertypes" gap text is gone (an `rg` for it finds nothing). Spring gained `@MessageMapping` (moved to `spring-message-mapping` since), `@ExceptionHandler`, `@InitBinder` and `@ModelAttribute`; `junit` gained the JUnit 3 `TestCase` base. In Java and Kotlin an annotation now belongs to a rule only in a file importing from the rule's packages, or written qualified (`IMPORT_SCOPED_ATTRIBUTES`; `.kts` scripts exempt). The table below is the 0.11.0 list of 30, with 0.11.0 line numbers; its "gap only" marks for the Android lifecycle rules are superseded:

| id | line | kind | node | trigger |
| --- | --- | --- | --- | --- |
| `spring` | 769 | network | yes | detect `org.springframework.web`/`.boot`; attributes `RequestMapping`, `GetMapping`, `PostMapping`, `PutMapping`, `DeleteMapping`, `PatchMapping`. Fixture f5: `<framework-entry>::network::spring::GetMapping("/x") -> w.Ctl.get`. |
| `ktor` | 2346 | network | yes | detect `io.ktor.server`/`routing`/`application`; since 0.15.1 (#26) registrars get/post/put/patch/delete/head/options/webSocket/sse/handle/onCall*; each trailing lambda becomes `handler_at_<line>`, bare verbs only in files importing `io.ktor.server`. Fixture: `ktor::get("/hi") -> w.handler_at_7 -> w.helperA`. |
| `android-worker` | 3716 | queue | yes | detect `androidx.work`; methods `doWork`, `startWork`, `createWork`, `onStopped`. Fixture f5: `<framework-entry>::queue::android-worker::w.W.doWork`. |
| `android-broadcastreceiver` | 3733 | network | yes | detect `android.content.BroadcastReceiver`, appwidget, glance, admin; method `onReceive`. |
| `android-jobservice` | 3755 | queue | yes | detect `android.app.job`; methods `onStartJob`, `onStopJob`. |
| `android-service-bind` | 3772 | network | yes | detect Service/IntentService/LifecycleService/…; methods `onBind`, `onUnbind`, `onRebind`. |
| `android-service-start` | 3797 | network | yes | same detect; methods `onStartCommand`, `onHandleIntent`, `onHandleWork`. |
| `android-activity` | 3822 | lifecycle | no | detect Activity/appcompat/activity/fragment/flutter; **gap only**, nothing enumerated. Fixture f3 shows it under "seen, no rules". |
| `android-fragment` | 3845 | lifecycle | no | **gap only**. |
| `android-service` | 3866 | lifecycle | no | **gap only**. |
| `android-contentprovider` | 3891 | network | yes (none minted) | **gap only**. |
| `android-application` | 3913 | lifecycle | no | **gap only**. |
| `aws-lambda` | 4166 | network | yes | detect `com.amazonaws.services.lambda`; base types `RequestHandler`, `RequestStreamHandler`; method `handleRequest`. Fixture f5: `…aws-lambda::w.H.handleRequest`. Test `aws-lambda/kotlin` (crates/cgg/tests/frameworks.rs:1186). |
| `azure-functions` | 4324 | network | yes | detect `com.microsoft.azure.functions`; attribute `FunctionName`. Test `azure-functions/kotlin` (frameworks.rs:1307). |
| `gcp-functions` | 4870 | network | yes | detect `com.google.cloud.functions`; bases `HttpFunction`, `BackgroundFunction`, `CloudEventsFunction`, `RawBackgroundFunction`, `TypedFunction`; methods `service`, `accept`, `apply`. Test `gcp-functions/kotlin` (frameworks.rs:1325). |
| `junit` | 7495 | **test** | yes | see §11. |
| `kotlinx-coroutines` | 7529 | lifecycle | no | **gap only**: coroutine bodies are lambdas. (The gap prose "records neither value references…" is stale: `::name` is a value reference since WS26.) |
| `kotlin-runtime` | 7546 | lifecycle | no | detect `kotlin`, `kotlinx`, `java` (fires on almost every file); **gap only**: `init {}`, accessors, `operator fun`, `toString`/`equals`/`hashCode`, delegates, `::` refs. Fixture f1 lists it under "seen, no rules". The gap prose is partly stale: `init {}` bodies belong to the class callable (fixture: `i.I -> i.I.setup` from `init { setup() }`), and `::` refs are value references since WS26. |
| `jmh` | 9445 | **test** | yes | detect `org.openjdk.jmh`, `kotlinx.benchmark`; attributes `Benchmark`, `Setup`, `TearDown`. |
| `cucumber` | 9521 | **test** | yes | detect `io.cucumber`, `cucumber.api`; attributes `Given`, `When`, `Then`, `And`, `But`, `Before`, `After`, `BeforeStep`, `AfterStep`, `BeforeAll`, `AfterAll`, `ParameterType`, `DataTableType`, `DocStringType`…. |
| `dagger` | 9556 | lifecycle | no (root mark) | detect `dagger`; attributes `Provides`, `Binds`, `BindsOptionalOf`, `Multibinds`, `ContributesAndroidInjector`. Fixture f5: `w.M.prov` root `dagger:attribute`. |
| `guice` | 9579 | lifecycle | no | detect `com.google.inject`; attributes `Provides`, `ProvidesIntoSet`, `ProvidesIntoMap`, `ProvidesIntoOptional`, `Inject`. |
| `eventbus` | 9602 | lifecycle | no | detect Guava/greenrobot eventbus; attribute `Subscribe`. |
| `gradle-task` | 9619 | lifecycle | no | detect `org.gradle.api`; attributes `TaskAction`, `Input*`, `Output*`, `Nested`, `Classpath`…. |
| `spring-batch` | 9901 | queue | yes | detect `org.springframework.batch`; listener attributes (`BeforeStep`, `AfterChunk`, `OnReadError`…); bases `Tasklet`, `ItemProcessor`, `ItemReader`, `ItemWriter`, `ItemStream*`, `StepEx…`; methods `execute`, `process`, `read`, `write`, `open`, `update`, `close`, …. |
| `spring-integration` | 10017 | queue | no | **gap only**. |
| `jpa-lifecycle` | 10059 | lifecycle | no | detect `jakarta.persistence`/`javax.persistence`; attributes `PrePersist`, `PostPersist`, `PreUpdate`, `PostUpdate`, `PreRemove`, `PostRemove`, `PostLoad`. |
| `android-compose` | 10322 | lifecycle | no | **gap only**: `setContent { }` roots are lambdas. |
| `compose` | 11278 | lifecycle | no (root mark) | detect `androidx.compose`, `org.jetbrains.compose`, `androidx.activity.compose`; attribute `Composable`. Fixture f5: `w.Screen`, `w.Inner` rooted by `compose:attribute`. |
| `ktor-client` | 11299 | lifecycle | yes (none minted) | **gap only**. |

Helper tables (rules.rs, after line ~27650):

- `member_sources_for`: `("junit-sources", "java" | "kotlin")` and `("fault-tolerance", "java" | "kotlin")` (0.14.0) have Kotlin rows;
- `registrars_bare_only`: `ktor` (0.15.1).

Kotlin has **no** rows in:

- `signature_methods_for` (only `java-serialization`/java);
- `container_attributes_for` (Rust only);
- `markup_kinds_for` (C# only);
- `visibility_entries_for` (Solidity only);
- `detect_calls_for`;
- `self_module_markers_for`.

Only `ktor` sets registrars; Kotlin mints trailing lambdas of a registrar call and records no other registrar arguments.

Missing compared with Java:

- There is no Kotlin `java-serialization` row (`junit-sources` and Micronaut now exist).
- There are no Kotlin rows for Quarkus, Vert.x, Javalin, Exposed, Koin or Hilt (`@HiltAndroidApp`, `@AndroidEntryPoint`). `room` and `kotlinx-serialization` exist since 0.14.0; Retrofit is read as a declarative HTTP client (`HTTP_DECLARATIVE_IMPORTS`), not a rule.

## 11. Test harness entries

- **`junit`** (rules.rs:7523, kind `test`):
  - detect `org.junit`, `kotlin.test`, `junit.framework`;
  - attributes `Test`, `BeforeTest`, `AfterTest`, `BeforeClass`, `AfterClass`, `ParameterizedTest`, `RepeatedTest`, `TestFactory`, `TestTemplate`, `BeforeEach`, `AfterEach`, `BeforeAll`, `AfterAll`, `Before`, `After`, `Ignore`.
  - It mints one harness node `<framework-entry>::test::junit` with `entry` edges to each case. Fixture f5: `junit -> w.CtlTest.setUp`, `junit -> w.CtlTest.works`. Dead-code roots: `framework:test-harness`, kind `test-entry`.
- **`jmh`** (rules.rs:9473) and **`cucumber`** (rules.rs:9549) are also kind `test` (annotation based); since WS24 so are Kotlin `testng` and `caliper`, and `junit` also matches the JUnit 3 `TestCase` base with `test*`/`setUp`/`tearDown`.
- **Annotation vs naming**: all Kotlin test rules are annotation based. The built-in name rule `is_test_name` falls to the default `test_` / `Test` prefix for Kotlin (deadcode/roots.rs:975-988). Kotlin backtick names (`` fun `does a thing`() ``) without `@Test` are not tests (fixture f5: `` w.CtlTest.`backtick name` `` reported).
- **Built-in `TEST_ATTRS`** includes `Test` (roots.rs:211-225), so `@Test` is also a `builtin:test-attr` root without the junit import.
- **`TEST_CLASS_MEMBERS_ARE_ROOTS`**: Python/PHP/Ruby only (rules.rs `TEST_CLASS_MEMBERS_ARE_ROOTS`). Kotlin test-class helpers stay reportable (fixture f5: `w.CtlTest.helperT`).
- **Test-file gating**: by path only (`src/test/`, `*Test.kt`, `*Tests.kt`; testfile.rs:61, 103). The plugin does not tag `TestRole` (`test_defs` not declared). The dead-code capabilities show `test_tagging: none` (fixture f4/f5).
- **Kotest and Spek 2** specs are entered through their constructor, which holds the tests (`kotest` rule); a spec written as an `object` is not.
- **Not supported**: MockK DSLs (lambda bodies, no rule); Android instrumentation (`androidTest/` not a recognised test path).

## 12. Dead-code analysis

Capabilities (fixture f4/f5, `--dead-code-format json`): `class: analyzable`, `visibility: full`, `attributes: full`, `value_references: none`, `dispatch: none`, `exports: none`, `test_tagging: none`, `max_confidence: high`. In 0.13.3 (fixture `lang-docs/kotlin/f1`) `value_references` is `full`; the rest is unchanged. These follow from the declared signals (deadcode/caps.rs:150-200).

Root kinds that fire for Kotlin:

- `builtin:main` (`main`, roots.rs:20).
- `builtin:lifecycle`: Kotlin `LIFECYCLE` = `main`, `run`, `onCreate`, `onStart`, `onResume`, `onPause`, `onDestroy` (roots.rs:132-142), plus `CONVENTIONAL_METHODS` `toString`, `equals`, `hashCode`… (roots.rs:162-171). Fixture f3: `onCreate`, `toString` and `Impl.run` are not reported.
- `builtin:test-attr`, `builtin:test-name`.
- Framework roots `framework:entry-node`, `framework:rule` and `framework:test-harness` (fixture f5 roots list).

Visibility:

- `private` and `internal` → `private-visibility` evidence (corroborating).
- `public` and `protected` → `public-visibility` risk (deadcode/mod.rs:945-965).
- Fixture f3: `deadPriv`, `deadInternal` and top-level `private fun deadTop` carry `private-visibility`; `deadPub` and `deadProt` carry `public-visibility:public` / `:protected`.

Confidence caps:

- **Every Kotlin finding is capped at medium** in practice, because the language lacks a dispatch model (`language-lacks-dispatch-model`). Since WS26 `language-lacks-value-references` no longer applies. Fixture f3: all 10 findings are medium; in 0.13.3 fixture `lang-docs/kotlin/f1` every finding is still medium or low.
- **`implements-external-contract`** fires since WS20, because `override` is recorded. 0.13.3 fixture `lang-docs/kotlin/f1`: `class C : Consumer<String> { override fun accept(…) }` → `p.C.accept` carries `implements-external-contract`.
- `implicitly-invokable-kind` applies to class constructor nodes (fixture f3 `d.Impl`).
- `macro-generated`: not applicable. Data-class members are synthetic `derive:` nodes (0.15.0), never findings.
- `reflection`: there is no Kotlin `dynuse` (§15).

Unresolved-doubt handling is generic: `no-unresolved-site-with-name` appears on findings (fixture f3).

Not supported:

- Operator functions (`plus`, `invoke`, `get`, `componentN`) are reported dead even when used by syntax (fixture f3: `d.MyAct.plus` reported while `a + a` is written in `main`).
- `::ref` targets were reported dead in 0.11.0 (fixture f3 `byRef`); since WS26 a callable reference credits its target (§03).
- `exports`: Kotlin has no export records. Public API is reflected only through visibility.

## 13. Builtins & stdlib tables

- **`stdlib/kotlin.txt`**: 304 lines (`wc -l`), loaded at stdlib.rs:190, 231. It lists names like `listOf`, `println`, `with`, `apply`, `buildList`, `arrayOf`, `Any`, `ArrayList`….
  - With `--include-stdlib`, bare calls to these become `<stdlib>::name` exit nodes. Fixture f1: `<stdlib>::println`, `<stdlib>::listOf`, `<stdlib>::with` (low, `stdlib exit-node`).
  - **Partial**: receiver calls on untyped stdlib values (`list.map {}`, `list.forEach {}`, `x.toDouble()`, `this.uppercase()`) go to `<external>::list::map` etc., not stdlib (fixture f1). `q.apply { }` on a typed `Square` becomes `<external>::Square::apply`.
- **Kotlin-specific constants**: `KOTLIN_RECEIVER_SCOPE_EXTENSIONS = ["run", "apply"]` and `KOTLIN_RECEIVER_SCOPE_FUNCTIONS = ["with"]` (stdlib.rs:25, 29).
  - **Partial**: `let`, `also` and `takeIf` (which bind `it`, not `this`) correctly have no implicit receiver.
  - **Gap**: `T.run`/`apply` with a non-identifier receiver (`make().apply { }`) gives no implicit receiver (kotlin.rs:112-120 accepts only a `simple_identifier`; test case `with(make()) { other() }` → `("other", "", false)`). Other receiver lambdas (`buildString { append() }`, `also`, DSL builders) are not modelled.
- **`CAST_INTRINSICS`**: none for Kotlin (stdlib.rs:35-46). Kotlin casts are syntax (`as`/`as?`) and are handled in `receiver.rs`.
- **`CONSTRUCTING_METHODS`**: Ruby `new` and Objective-C `alloc` only (stdlib.rs:59-60). Kotlin constructs by call (`constructs_by_call`, receiver.rs:46-51).
- **Implicit packages**: there is no Kotlin analogue of `SCALA_IMPLICIT_PACKAGES` for the screen. `IMPLICIT_IMPORTS` has `("kotlin", KOTLIN_DEFAULT)` since 0.14.0, read only as framework evidence; the default imports are otherwise not modelled. A dotted `kotlin.x.y()` head counts as a package only when `stdlib_names("kotlin")` contains it, or the file or tree names it (heads.rs:846-855).
- **No `rust_types`-like wrapper table** for Kotlin (`Lazy`, `Deferred`, `StateFlow`, `MutableState` are not seen through).

## 14. Confidence & certainty

Paths that yield `high` for Kotlin:

- A single in-file candidate (intra-file). Fixtures f1, f6.
- An import naming the callable's full path, with `qn_carries_module("kotlin")` true (cross_file.rs:5849-5854, 6838-6848). Fixture f1: `main -> util.Helper`, `main -> util.topHelper`.
- An imported extension named by a direct import (cross_file.rs:2950-2965). Fixture f1 L40.
- A typed receiver from a declaration, cast or construction that names one class (`OwnerFacts`), with JVM anchoring through imports (`anchored`, cross_file.rs:5697-5700). Fixtures f7 (`as`/`as?`, `lateinit`, `private val d: Svc = Svc()`) and f10 (typed parameters).
- The caller's own class or an inherited member when exactly one ancestor declares it (fixture f2 `Leaf.start -> Base.shared`).

Forced to medium or low:

- `super` calls are never certain for Kotlin (`super_owner_may_be_anonymous`, cross_file.rs:5768-5773; CHANGELOG.md:57).
- Overload sets bind every surviving overload at medium when more than one survives arity narrowing.
- Duck-typed by-name fan-out is medium: lambda parameters, smart casts, untyped call results.
- Inheritance fan-out (`--dynamic-dispatch`) is low.
- Framework entries, descriptor links and exit nodes are low.

- **`uncertain`** (0.17.0): a `medium`/`low` edge in `-t json` carries a cause; for Kotlin `overloads` (fixture `docs-fx/c/kotlin/ov`: `a.f(1)` over `f(x: Int)`/`f(s: String)`), `candidates` (`cand`: `it.work()` in a lambda → `A.work`, `B.work`), `name-only` (`docs-fx/c/kotlin/unc3`: `Util.go()` with two `Util` copies), and `guessed-type` where a weak type binds; `dynamic`/entry/descriptor edges carry none.

Mermaid labels an edge with no high site with a leading `?` (fixture f2: `N19 -->|?2x| N16`).

## 15. Dynamic use & reflection

None. Kotlin is not in `dynuse.rs`'s `REFLECTIVE` table, which covers Python, Ruby, Java, C#, JS, TS, PHP and Go (dynuse.rs:26-55). The plugin does not declare `dyn_uses`.

- Fixture f3: `MyAct::class.memberFunctions.first { it.name == "byReflect" }` gives no reflection screen, and `byReflect` is reported dead at the ordinary medium.
- `Class.forName("…")` and `::class.java.getMethod("…")` written in Kotlin are not screened either; the Java table is keyed `"java"` only (0.15.1 fixture: `byGetMethod` medium with no screen).
- Attribute strings are handled: `@MethodSource`/`@ArgumentsSource` and the fault-tolerance `fallbackMethod`-style names root the member they name, as in Java (`member_sources_for`, keyed `java | kotlin`; fixture: `cases` rooted).
- There is no module-load screen (`DYN_MODULE_LOADERS`) for Kotlin (`ServiceLoader.load`).

## 16. Known gaps & limitations

From code comments, rule gaps and the CHANGELOG:

- Primary-constructor properties were not receiver types in 0.11.0 (CHANGELOG.md:709; fixture f7); fixed in 0.11.1 (§05).
- Kotlin is not linked to Java in mixed trees (CHANGELOG.md:263-264; lang_family.rs:32; fixture f9).
- Coroutine bodies and lambdas have no nodes (`kotlinx-coroutines` gap), except trailing lambdas passed to a registrar verb (Ktor routes), which are minted as `handler_at_<line>`. `::` references are value refs since WS26.
- `init {}`, companion initialisers, property accessors, `operator fun`, `by` delegates and `toString`/`equals`/`hashCode` are invoked by syntax (`kotlin-runtime` gap). Operators are still open (`a + b` gives no `plus` edge). Whether `init {}` was ever a real gap is unverified: its calls are attributed to the class constructor node (0.15.1 fixture: `u.Ini -> u.helperI` high).
- The Ktor client, Compose `setContent {}` and Spring Integration are gaps. Ktor routes are entries since 0.15.1, with trailing lambdas minted as `handler_at_<line>` (#26). The Android lifecycle rules match by supertype since WS24, and the stale "does not record class supertypes" prose is gone (§10).
- `bare_call_reaches` deliberately leaves Kotlin's bare-call scope unrestricted (cross_file.rs:~4676-4690).

Found while cataloguing (fixtures):

- Fixed (WS28): call sites carry arity, and overloads narrow by it (§06).
- A same-file bare member call is refused as `ambiguous-in-file` when another class in the file declares the same name (f2).
- Import aliases of objects or object members do not resolve: `import …Fmt as F; F.fmt()`, `import u.Q.qf as aliased` (f1, f8).
- `Op.Factory.create()` through a **named** companion is unresolved, although `Op.create()` resolves (f8).
- Fixed (WS35): declared return types type locals and chains (§05).
- Lambda parameters, smart casts and `by lazy` properties are untyped (f7, f10).
- Operators, infix calls, `invoke`, indexing and destructuring produce no edges (f1, f8).
- `external` is not recorded, so there is no JNI FFI classification (f5). `override` is recorded since WS20 (§12).
- Interfaces get a constructor node (f1, f2; still so in 0.13.3). Interface members are `abstract` since WS22.
- Nested local functions and object-expression members are QN'd at the enclosing scope, which allows QN collisions (f2).
- In a packaged file, top-level functions are `InherentMethod` (kind `method`), not `FreeFunction` (f1; cross_file.rs:3929-3932).
- `.kts` script top-level statements are `no-enclosing-callable` (f8).
- No `*IT.kt`/`androidTest` test-path recognition (testfile.rs:103).
- No reflection or `dynuse` screens (dynuse.rs:26-55).
- Grammar: a one-line nested class body marks the file `parse_status: error` (bisect fixture). A newline before `(` can merge two statements into one call (f1 L59/60). In 0.13.3 fixture `lang-docs/kotlin/f2`, a one-line `class Op { companion object Factory { fun create() {} } }` lost the class: its member became `u.create` and no `u.Op` node was made; written over several lines it is `u.Op.create`. Still so at 0.17.0 for a top-level class: `class A { fun f(x: Int) {} fun f(s: String) {} fun g() { f(1) } }` on one line is `parse_status: error` and yields `A`, `A.f` (one overload) and a top-level `g` (fixture `docs-fx/c/kotlin/oneline`). Since 0.17.1 `parse_source` writes `;` for the blank between a `}` and a declaration on the same line (which the grammar rejects though Kotlin needs no separator), so that file yields `A`, both `A.f` overloads and `A.g`, and `A.g -> A.f` binds the set at medium (`overloads`); `parse_status` is still `error` (re-run of `docs-fx/c/kotlin/oneline`; test `kotlin_members_on_one_line_without_separators_are_extracted`). The one-line `companion object` class still loses `u.Op` (fixture `target/scratch/fx0171docs/kt3`), and `fun f() = 1 fun g()` (an expression body, no `}`) on one line is not separated.
- `--property-edges` misses a Kotlin `get()` written on its own line (§02).

Ignored tests: none for Kotlin; the workspace's seven `#[ignore]` tests (0.17.0) are six template-rewrite tests (`razor.rs`, `erb.rs`, `eex.rs`, `haml.rs`) and one micro-benchmark (`intra_file.rs`, `enclosing_lookup_linear_vs_index_micro`).

## Summary scorecard

| section | support | note |
| --- | --- | --- |
| 01. Detection & parsing | partial | `.kt`/`.kts` only; no shebang or content detection; the one-line top-level object misparse is repaired, but other grammar quirks remain |
| 02. Callables extracted | partial | functions, members, class-as-constructor, extensions; data-class members synthetic since 0.15.0; no accessors, lambdas (except registrar trailing lambdas), init blocks or script bodies; local and anonymous-object functions lose their owner |
| 03. Call-site forms | partial | bare, chained, cast and constructed receivers, generics, scope-function receivers, arity and `::` value refs; no operators, infix calls or registrar args |
| 04. Imports & module resolution | partial | JVM imports, star imports, external-head refusal, extension imports; aliases of objects fail; no Java↔Kotlin linking |
| 05. Type inference & receiver typing | partial | params, declared and constructed locals, class-scoped and constructor properties, call results by declared return type, casts, enclosing params in lambdas; no lambda params or smart casts |
| 06. Inheritance, dispatch & overloading | partial | bases recorded, super, inherited members, extensions, inheritance fan-out (package-resolved bases, arity pruning since 0.16.1), arity narrowing; same-file member ambiguity |
| 07. Scoping & shadowing | full | locals table, shadowed-by-local, lexical narrowing; positional and conditional shadowing n/a |
| 08. Macros, preprocessor & codegen | n/a | no macros; data-class members synthesised; kapt/KSP codegen not modelled |
| 09. FFI & cross-language links | partial | descriptor, JS export, React Native, Flutter channel and client-server links; `external fun` (JNI) not classified; no Java interop |
| 10. Frameworks & entry points | partial | 84 rules (Spring family, Android incl. lifecycles by supertype, Lambda, Azure, GCP, Micronaut, JAX-RS, Compose and Dagger roots); Ktor routes enumerate (trailing lambdas); coroutines, Compose `setContent`, Ktor client gap-only |
| 11. Test harness entries | partial | JUnit (incl. JUnit 3 base), kotlin.test, TestNG, JMH, Caliper and Cucumber; Kotest and Spek 2 specs by constructor; no TestRole tagging |
| 12. Dead-code analysis | partial | visibility, attributes and value refs full; findings capped medium (no dispatch model); `override` gives external-contract evidence |
| 13. Builtins & stdlib tables | partial | 304-name stdlib list; run/apply/with tables; no implicit packages or wrapper tables |
| 14. Confidence & certainty | partial | high via imports, typed receivers, return types, single candidates and arity-narrowed overloads; `super` never high |
| 15. Dynamic use & reflection | minimal | Kotlin absent from `dynuse`; attribute strings (`@MethodSource`, fault-tolerance fallbacks) root their members |
| 16. Known gaps & limitations | n/a | catalogued above |
