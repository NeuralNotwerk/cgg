# java

> Re-checked against 0.17.0 (2026-12-08): inheritance fan-out (`--dynamic-dispatch`, `--dead-code`) now resolves a base by package, import or full name and drops a pair whose parameter erasures prove an overload (0.16.1), and `-t json` edges below `high` carry an `uncertain` cause (0.17.0); imports stay file-level. `file:line` citations were moved with the code through the 0.15.1→0.17.0 diff; ones marked as drifted before still may be.
>
> Re-checked against 0.15.1 (2026-12-04): JSP/tag files are read as Java, initializer blocks are `<clinit>`/`<instance-init>` callables, Lombok and record members are synthetic `derive:` callables (0.15.0), a bare field name types its receiver (0.15.1; `this.field` still fans out), `socket-io` declares registrars, grpc-java and flink enumerate, `web.xml`/Spring XML/JSP views are entries or edges, client/server channels reach Java handlers, and the rule count is 91.
>
> Revised 2026-11-25 against cgg 0.13.3: `this(…)`/`super(…)` delegation is recorded and bound (WS21), declared return types type `var x = f()` and `f().g()` (WS23), bodiless members are tagged `abstract` (WS22), cross-file overloads cut to one by arity are `high`, JVM annotations are import-scoped per harness (WS24), and reflection screening is wider; generic `new` and field types are still gaps. `file:line` citations not otherwise revised date from the 0.11.0 audit and may have drifted.

The Java plugin (`JavaPlugin`, `crates/cgg-lang/src/plugins/java.rs`, 1,078 lines including inline tests) is a single recursive tree walker (`JavaWalker::walk`, java.rs:88-214). It records packages, imports, classes with their bases, methods, constructors, call sites, method references, `new` constructions and explicitly typed locals. It parses with the crates.io grammar `tree-sitter-java = "0.23"` (Cargo.toml:92; `tree_sitter_java::LANGUAGE`, java.rs:30-32); nothing is vendored. Java has no dedicated `resolver_kind` override. It goes through the generic pipeline: `intra_file`, then `cross_file`, plus Java-specific branches in `heads.rs` (JVM package vocabulary and external-head refusal), `cross_file.rs` (static imports, `member_of_calling_class`, `overrides_below`, overload sets, owner-path narrowing), `type_hints.rs` (`OVERLOAD_ARITY_LANGS`), `dispatch.rs` (`INHERITANCE_LANGS`, `CLASS_RECORDS_ARE_EXACT`) and the dead-code visibility model (`deadcode/mod.rs:646-680`). The plugin declares these signals: `unreachable`, `visibility`, `attributes`, `impls`, `value_refs` and `dyn_uses` (java.rs:18-28). Java has 91 `RuleSpec`s with `language: "java"` at 0.15.1, second to Python's 98 (60 at the 0.11.0 audit).

Fixtures used below live in `<scratch>/parity/java/f1` … `f9`. They were run with `target/release/cgg` (0.11.0 tree, branch `remediate/cross-language`).

## 01. Detection & parsing

- **Extensions `.java`, and JSP `.jsp`/`.jspf`/`.jspx` and tag files `.tag`/`.tagx`** (java.rs:16; 0.15.0). `h.java` is detected as `java` (detect.rs test table; integration test `nine_language_sample_all_detect`). A JSP page or tag file is rewritten line-preserving into a class `Jsp_<stem>` (`Tag_<stem>`) whose `_jspService()` (`doTag()`) holds the scriptlets and expressions (`cgg_lang::jsp::to_java`). Fixture (0.15.1): `page.jsp` gives `Jsp_page._jspService -> q.Box.use` high.
- **Shebangs**: none. The plugin does not override `shebangs()`. A single-file source launch script (`#!/usr/bin/java --source 11`) without the extension is not detected (unverified by fixture; inferred from java.rs having no `shebangs` fn).
- **Content detection**: none. detect.rs has no Java header sniffing.
- **Grammar**: one grammar, `tree-sitter-java` 0.23 (Cargo.toml:92, java.rs:31). There is no `ts_language_for` override. Parser smoke test: parser.rs:154 `("java", b"class A { void m() {} }")`.
- **Re-parse/fallback**: none. A file with parse errors is still extracted. There is no blanking pass like the C# `#if` one (java.rs has no re-parse).
- **Depth skip**: a tree deeper than `MAX_TREE_DEPTH` = 4000 is skipped as `TooDeep` (cgg/src/lib.rs:157, 454). This applies to every language.
- **Minified skip**: `MINIFIED_LINE_BYTES` = 2000 (cgg/src/lib.rs:161) gates `locals::collect`. That is moot for Java, which has no locals table (section 07).
- **Test-file classification** (`cgg_core::classify_test_file`):
  - A Maven/Gradle `src/test/` path counts (testfile.rs:51).
  - So do the file-name suffixes `*Test.java`, `*Tests.java` and `*IT.java` (testfile.rs:98-102).
  - Test: `app/src/test/java/com/x/FooTest.java` is a test file and `app/src/main/java/com/x/Foo.java` is not (testfile.rs:188-191).
- **Not handled**:
  - `module-info.java` is parsed as an ordinary Java file. `module`/`requires`/`provides … with …` directives produce no facts. The `java-serviceloader` gap text says so explicitly (rules.rs:7138).
  - `package-info.java` yields only a package record.

## 02. Callables extracted

Qualified names are `package.Outer.Inner.member`, joined with `.` from a scope stack. The scope stack holds the package and then every named class, interface, enum or record (java.rs:80-86, 90-103, 108-138).

- **Instance method** `void run() {}` becomes `DefVariant::InherentMethod`, kind `method` (java.rs:228-249). Test `class_methods_with_package`: `com.example.Service.run`.
- **Static method** `static void s() {}` becomes `StaticMethod`. It is read from the `static` keyword token inside `modifiers`, not from text (java.rs:236-247). Tests `static_method_variant` and `static_is_the_keyword_not_a_substring` (an annotation `@SuppressWarnings("static-access")` does not make a method static).
- **Constructor** `public Foo(int x) {}` becomes `DefVariant::Constructor` with QN `pkg.Foo.Foo` (java.rs:144-154). Test `constructor_variant`. Fixture f1: two constructors `com.acme.svc.Service.Service` (L10, L11) share one QN.
- **Overloads**: each overload is a separate node with the **same QN**. Fixture f1: `com.acme.svc.Service.over` ×3. Same-file same-QN sets bind as one callee (`binds_same_name_set`, intra_file.rs:1212, lists `"java"`).
- **Interface members**:
  - Abstract `void run();`, `default` and `static` interface methods are all extracted as methods. `Vis` is Public unless the member is explicitly `private` (java.rs:535-542).
  - Test `interface_members_without_a_modifier_are_implicitly_public`. Fixture f1: `com.acme.svc.Runner.run`, `.twice` and `.noop`.
- **Abstract class methods** `public abstract void run();` are extracted, bodiless. Fixture f1: `com.acme.svc.Base.run`.
- **`abstract` tag** (WS22): a bodiless interface or abstract method carries the `abstract` attribute, so duck-typed fan-out drops it when a concrete candidate survives. 0.13.3 fixture `<scratch>/lang-docs/java/f2`: `t.Runner.run` and `t.Base.go` are tagged `abstract`.
- **Enum methods and constructors**:
  - Enum methods follow class rules, and an enum constructor with no modifier is Private (java.rs:543-547). Test `enum_and_record_members_follow_class_rules`.
  - Fixture f1: `com.acme.svc.Helper.Mode.flip`.
- **Record methods** `record Point(int x) { int twice() … }` are extracted. Fixture f1: `com.acme.svc.Helper.Point.twice`. Record components get synthetic accessors, the canonical constructor and `equals`/`hashCode`/`toString`, tagged `derive:java.record` (call targets, never dead findings; 0.15.0). Fixture (0.15.1): `px -> q.Box.Point.x` high.
- **Nested and inner classes** are scoped under the outer class. Fixture f1: `com.acme.svc.Helper.Nested.deep`; fixture f4: `p.Outer.Inner.i`.
- **Local class inside a method** gets QN `Outer.Local.lm`, scoped by class name but not by the enclosing method (fixture f1: `com.acme.app.Main.Local.lm`).
- **Anonymous class bodies**: their methods are extracted under the **enclosing class's** scope. Their `base_types` are the anonymous class's own base (java.rs:189-209; test `anonymous_class_methods_carry_the_anonymous_base`).
  - **Partial**: QN collisions follow. Fixture f1: `new Runnable() { public void run() {…} }` inside `Main.go` became `com.acme.app.Main.run`, indistinguishable from a real `Main.run`.
  - Fixture f4: the enum-constant body `A { void f() {…} }` produced a second `p.E.f` node colliding with the enum's own `p.E.f`.
- **Lambdas** `x -> lambdaTarget(x)` are **not callables**. Their call sites are attributed to the enclosing method (fixture f1: `Main.go -> Main.lambdaTarget` high; fixture f2: `new Thread(() -> lam())` gives `User.use -> User.lam`).
- **Initializer blocks** (0.15.0): `static { … }` is `<Class>.<clinit>` and an instance `{ … }` block is `<Class>.<instance-init>`, both lifecycle roots; a double-brace initializer stays in the method that creates it. Fixture (0.15.1): `q.Box.<clinit> -> q.Box.boot` and `q.Box.<instance-init> -> q.Box.inst` high.
  - Field initializers (`f = compute()`, field lambdas) are still not callables: their calls are `no-enclosing-callable` (fixture f1 `compute`; fixture f4 `fieldLambda = () -> fromFieldLambda()`), and the callee is rooted as `toplevel:invocation`.
- **Annotation type elements** `@interface Ann { String value(); }`: **not extracted**. `annotation_type_declaration` is not in the class arm (java.rs:108-111), and elements are `annotation_type_element_declaration`, not `method_declaration`. Fixture f4: `Ann.java` produced no callables.
- **`native` methods** are extracted, and the attribute `native` is appended (java.rs:270-281). Tests `a_native_method_is_marked_native` and `an_annotation_containing_native_is_not_the_modifier`.
- **Attributes**: annotations are kept verbatim through `attrs::collect`, for example `@GetMapping("/users")` and `@Override` (java.rs:268-271). Fixture f1: `Service.run` attributes `['@Override']`.
- **base_types**: a method carries its enclosing class's `extends`/`implements` list (java.rs:282, through `self.bases`). Classes are also recorded as `ClassDecl` with exact bases, bodiless classes included (java.rs:116-127). Test `every_class_is_recorded_with_its_bases_bodiless_ones_included`.
- **Visibility** (`java_vis`, java.rs:867):
  - `public`, `protected` and `private` map to Public, Protected and Private.
  - A missing modifier maps to `Internal` (package-private), except that interface and annotation members are implicitly Public and an enum constructor is Private.
  - Tests: `an_annotation_argument_does_not_hide_the_access_modifier`, `modifier_words_outside_the_modifiers_node_are_not_modifiers`, `class_bodies_inside_an_interface_follow_class_rules`.
- **Signature hint**: `extract_signature` of the declaration text (java.rs:265). Arity narrowing and framework signature hooks read it.
- **Generated members** (0.15.0): Lombok (`@Data`/`@Value`/`@Getter`/`@Setter`/`@Builder`/…, `lombok.config` defaults, `@Delegate`) and record members are minted as `derive:`-tagged synthetic callables (`plugins/java_lombok.rs`). Fixture (0.15.1): `@Data` `q.L` gives `q.L.getSize`, `setSize`, … tagged `derive:lombok.Data`, and `UseL.u -> q.L.getSize` is high. Other annotation processors are not modelled; fields are not callables. Since 0.16.0 `-t json` marks these nodes `synthetic_kind: "generated"` (fixture `docs-fx/c/java/syn`: record `P.x`, `P.P`, `P.equals`, …).

## 03. Call-site forms

- **Bare call** `helper()` records name `helper` with an empty receiver (java.rs:334-369). Test `method_invocation_captured`. Fixture f1: `Main.go -> Main.helperLocal` high.
- **Method call** `obj.run()` records `receiver_hint = "obj"`. Test `method_invocation_captured`.
- **Chained call** `a.b().c()`: the receiver text is kept verbatim (`Service.make().self()`). Since WS23 a bare-call receiver takes the callee's declared return type (section 05): 0.13.3 fixture `<scratch>/lang-docs/java/f1` `makeTool().work()` → `q.Tool.work` high. On 0.11.0, fixture f1 `Service.make().self().run()` left `self` and `run` unresolved; a receiver that is a qualified call (`Service.make()`) is not covered by the bare-call rule (not re-checked).
- **Static/qualified call** `Helper.util(4)` and the fully qualified `com.acme.svc.Helper.util(5)`. Fixture f1: both high via `cross-file:imports`.
- **Receiver shapes peeled** (`receiver::peel("java", …)`, java.rs:351-360; receiver.rs:60, 175, 197):
  - `(f).m()` reads as `f`.
  - `((Foo) o).m()` and `new Foo().m()` are typed `Foo` and set `typed_receiver`.
  - Test `java_parens_casts_and_constructions` (receiver.rs:467). Fixture f1: `((Service) p).run()` was high, and so was `new Service().getHelper()`.
  - Integration test `shaped_java_receivers_resolve_as_their_typed_form` (crates/cgg/tests/resolve.rs).
- **Constructor call** `new Foo(a, b)` records a RefRecord named after the type text, with arity (java.rs:172-188).
  - Works for non-generic types. Fixture f1: `Main.main -> Service.Service` high.
  - **Bug/gap**: the type text is used verbatim, so `new Box<String>()`, `new Box<>()` and `new p.Box<String>("x")` are named `Box<String>`, `Box<>` and `p.Box<String>`. They never match the constructor and fall into the external bucket. Fixture f7: three `<external>::Box<…>` exit nodes and no constructor edges. Still reproduced on 0.13.3 (`<scratch>/lang-docs/java/f1`: external records named `Box<String>` and `Box<>`).
- **Explicit constructor invocation** `this(…)` / `super(…)` (WS21): recorded by the `explicit_constructor_invocation` arm (`record_constructor_delegation`, java.rs:156, 234) with receiver `super` or the class's own name and `not_def` on the calling constructor, and resolved through the base chain or to a sibling constructor, never the one it is written in. A base outside the tree is `super-base-out-of-graph`. 0.13.3 fixture `<scratch>/lang-docs/java/f1`: `Box() { this(null); }` → `q.Box.Box@4` high; `Sub() { super("x"); }` → `q.Box.Box@4` high cross-file.
- **Explicit type arguments** `this.<String>generic("g")`: recorded under the bare name, because the grammar's `name` field excludes the type arguments. Fixture f1: `Main.go -> Main.generic` high.
- **Method references** `this::m`, `Type::m`, `h::c`, `super::m` and `Type::new`:
  - Recorded only when `ExtractCtx::reference_sites` is set (`--reference-edges` or `--dead-code`). They are marked `value_ref` (java.rs:160-166, 385-441).
  - `Type::new` becomes a reference to the type's constructor. `int[]::new` is skipped.
  - Tests: `method_references_are_value_refs_through_their_receiver` and `method_references_need_reference_sites`.
  - Fixture f1: `xs.forEach(this::refTarget)` gives `Main.go -> Main.refTarget` high `reference`. Fixture f7: `Box::new` gives two medium reference edges, one to each constructor.
- **Lambdas passed as values**: their bodies' calls are attributed to the enclosing method (section 02). The lambda itself is not a value reference.
- **Registrar-argument capture** runs on every call (`registrar::capture`, java.rs:370-373). Of the built-in Java rules only `socket-io` (0.15.1) declares registrars (`on`, `once`, `addEventListener`), so capture is live only in files with its evidence.
- **Arity**: calls and constructions carry `arity` from `arg_count` (java.rs:182-184, 367; plugins.rs:68). Test `calls_record_their_argument_count`. Method references carry no arity.
- **Switch-expression arms, try-with-resources, enhanced-for bodies**: their calls are recorded normally. Fixture f1: `switch (n) { case 1 -> sw(); … }` gave two high edges.
- **Not recorded**: operator use (Java has no operator overloading), string concatenation's implicit `toString`, auto-unboxing, enhanced-for's implicit `iterator()`, try-with-resources' implicit `close()`. The `java-closeable` rule roots `close` instead (rules.rs:7155).

## 04. Imports & module resolution

- **`import a.b.C;`** is recorded as kind `import`, path `a.b.C`, alias `C` (java.rs:322-331).
  - `heads.rs` binds `C` to package `a.b` only when the last segment is capitalised (heads.rs:557-560).
  - `cross_file` registers `C` as a direct import of `a.b.C` (cross_file.rs:2182-2202).
  - Test `imports_captured`. Integration test `java_cross_file_import_resolves`.
- **`import a.b.*;`** reaches the plugin as path `a.b` (the asterisk is a sibling token) with kind `import`. heads.rs binds nothing for it ("reaches the plugin as `a.b` and binds nothing", heads.rs:555-556).
  - Workspace wildcard: fixture f2 `import a.*;` then `sh.draw()` with `Shape sh` was high.
  - External wildcard: fixture f4 `import org.ext.lib.*;` then `ExtThing.call()` went to the external bucket (`<external>::ExtThing::call`).
  - The plugin does **not** mark the non-static wildcard (only the static form gets `*`, java.rs:303-314), so `cross_file` sees suffix `b`. That this is harmless is unverified.
- **`import static a.b.C.m;`** is kind `from-import`, alias `m`. `cross_file` keeps the path as the member's QN (cross_file.rs:1805-1812). Fixture f1: `util(3)` gave `Helper.util` high. Test `java_static_imports_reach_members_of_another_class`.
- **`import static a.b.C.*;`** is recorded with alias `*` (java.rs:303-312). `cross_file` adds `a.b.C` to `unqualified_prefixes` (cross_file.rs:1799-1804). Test `static_wildcard_import_is_recorded_as_star`. Fixture f2: `import static b.Util.*;` then `stat1()` was high.
- **Packages** (`FileFacts::packages`): the `package` declaration is recorded and also pushed as the outermost QN scope (java.rs:90-103). Test `package_is_recorded`.
  - Workspace vocabulary: `jvm_packages`, `jvm_prefixes`, `jvm_roots` and `jvm_segments` come from Java/Kotlin packages (heads.rs:145-154).
  - The packages are also used by libscope.rs:815 and by dead-code package-private reachability (deadcode/mod.rs:648-652).
- **External-module refusal** (`heads.rs`, `external_head`, Java listed at heads.rs:795):
  - An imported type whose package is not a workspace package is external (heads.rs:557-564).
  - A dotted receiver headed by a lowercase package path (`java.util.Objects.requireNonNull`, `org.x.Y.f`) is refused by `jvm_package_head` (heads.rs:934) when the head is a stdlib root, a file import root or a workspace root, and the package is not a workspace one.
  - Tests: `java_type_imported_from_a_dependency_is_not_the_local_class`, `java_package_qualified_receiver_outside_the_tree_is_external` (cross_file.rs:14715, 12658), `chained_calls_are_refused_only_off_a_module_binding` (heads.rs:1395), `jvm_package_parts` (heads.rs:1285).
  - Fixture f1: `Strings.isNullOrEmpty` (imported `com.google.common.base.Strings`) became `<external>::Strings::isNullOrEmpty`.
- **Same-package visibility without import**: a bare type name resolves to the caller's package's class. Fixture f2: `Dup d; d.m()` in package `c` bound `c.Dup.m`, not `b.Dup.m` (medium).
  - The same holds for `new C(1)` and `C.make()` (`cross_file::ClassCall`; tests in `crates/cgg/tests/jvm_construct.rs`): member types, then a single import, the same package, a star import. Until 0.21.0 `new C(1)` needed some import line in the file, and was then `medium`.
- **Owner-path narrowing** (`narrow_owner_paths`, cross_file.rs:6639): `Response.Builder` matches owners whose path ends with the qualifier as written, and a bare name prefers the type nested in the caller's scope. Covers java, kotlin, scala and groovy.
- **Copies of one class**: copies across directories narrow to the nearest (`nearest_class_copies`; CHANGELOG lines 544-548). There is a unit test at cross_file.rs:9673-9687 (`has("java","Svc")`, `!has("java","Dup")`).
- **Not applicable**:
  - `not-in-imported-module` and `modules.rs` `ModuleIndex` cover JS/TS/Python/Go/Lua only (`modules.rs:200`). Java is absent there.
  - There is no manifest reading. `pom.xml`, `build.gradle` and `settings.gradle` are not read, so module or artifact names are never workspace vocabulary.
  - There are no re-exports in Java.
- **Scoped imports** (0.16.1): not applicable; `SCOPED_IMPORTS_NA` in `crates/cgg/tests/scoped_imports.rs` gives "imports are file-level only".
- **Kotlin/Scala/Groovy interop**: **none**. The JVM language family is commented out (lang_family.rs:32). Fixture f8: Kotlin `j.jm()` and `J.js()` on a Java class J both gave `no-candidate-in-file`.

## 05. Type inference & receiver typing

- **Parameter types** are read from the signature, type-first, with `split_top_level` (type_hints.rs:3126).
  - Generic parameters type as their outer type: `Map<String, Handler> h` is `Map`.
  - Annotations and `final` are skipped.
  - Tests: `java_style_type_first_param` (type_hints.rs:5716), `a_generic_parameter_is_its_generic_type_not_an_argument`, and the `lang_params("java", "void f(@Nullable Foo a, final @NonNull Bar b, int c)")` case (type_hints.rs:3712-3718).
  - Fixture f1: `void go(Service p, …) { p.run(); }` was high.
- **Explicitly typed locals** `Service s = …;` and `Gen<String> one = …;` (outer type) are recorded as `LocalType` with `scope_byte` = the declaration (java.rs:443-479). Fixture f4: `Gen<String> one = gens.get(0); one.map(null)` was high.
- **`var x = new Foo()`** is typed from the construction (java.rs:481-494).
- **File-wide locals, last write wins**: Java is not in the "look up in the calling function first" set (C#/Kotlin only, per CLAUDE.md).
  - Fixture f5: `one() { A x = new A(); x.go(); }` and `two() { B x = new B(); x.go(); }` led `one`'s `x.go()` to bind **`p.B.go`** (wrong edge, medium). Still reproduced on 0.13.3 (`<scratch>/lang-docs/java/f1`: `one`'s `x.work()` → `q.Other.work` medium).
  - Confidence is downgraded when the declaration is not in scope. Test `java_declared_receiver_through_import_is_high_file_wide_guess_is_medium` (crates/cgg/tests/resolve.rs).
- **Return types** (WS23, supported since 0.11.1). Java is in `TYPE_FIRST_RETURN_LANGS` (type_hints.rs:4539): the declared type in front of the name (`public static Tool make()`) types a bare-call receiver (`make().work()`) and a local assigned from a bare call (`var t = make()`), looked up where that declaration is in scope. The type is the one every definition of the name declares (the calling file's own first; never a name the file imports); `void`, `Object`, `CompletableFuture`/`CompletionStage`/`Future` (`AWAITABLE_TYPES`, stdlib.rs:658) and one-letter types type nothing, and the receiver-name heuristic does not run for Java. 0.13.3 fixture `<scratch>/lang-docs/java/f1`: `var t = makeTool(); t.work()` and `makeTool().work()` → `q.Tool.work` high, where 0.11.0 fanned both out over `q.Tool.work` and `q.Other.work`.
- **Field types** (0.15.1): `field_declaration` is read like a local, so `tool.work()` binds the field's class (high) when that class declares `work`; a field whose class lacks the member keeps the untyped reading. `this.tool.work()` still fans out (0.15.1 fixture: `zq.m()` → `A.m` high; `this.zq.m()` → `A.m` + `B.m` medium). On 0.13.3 both forms fanned out.
- **Assignment from a typed local** `Tool local = tool;` is typed by its declaration. Fixture f4: `local.work()` was high.
- **Casts and constructions** as receivers are typed (section 03).
- **Not typed**:
  - Enhanced-for variables `for (Gen<String> g : gens)`: fixture f4 `g.map` was unresolved; on 0.13.3 `for (Tool g : …) g.work()` fans out by name at medium (`<scratch>/lang-docs/java/f1`).
  - Catch parameters: fixture f4 `e.printStackTrace()` went to the external bucket.
  - Try-with-resources resources `try (Gen<String> r = make())`: fixture f4 `r.map` went external.
  - Array elements: `arr[0].map` went external.
  - Pattern variables (`o instanceof Foo f`, record patterns): no plugin code; 0.13.3 `o instanceof Tool tt` then `tt.work()` fans out by name at medium (`<scratch>/lang-docs/java/f1`).
  - Lambda parameters: `closure_types.rs` covers Dart, C# and Scala only.
- **Nullability/wrappers** (`declared_type`): Java has no `MAYBE_TYPE_WRAPPERS` entry. `Optional<Foo>` stays the container `Optional<Foo>` (annotation.rs:230 test; stdlib.rs:100-123 comment "Java's `Optional<T>`" is deliberately absent). `@Nullable` annotations on parameters are stripped.
- **Implicit receivers / weak receiver types**: `implicit_receiver` is Kotlin only; `weak_receiver_type` is set by type propagation for out-of-scope or guessed types (any language), never by java.rs.
- **`this`/`super` receivers**: `this.m()` resolves in the calling class. `Outer.this.o()` is **not** understood: fixture f4 put it in the external bucket as `<external>::Outer.this::o`.

## 06. Inheritance, dispatch & overloading

- **Base-class records**: every class, interface, enum and record is written to `FileFacts::classes` with its exact `extends`/`implements` list (java.rs:116-127). Java is in `CLASS_RECORDS_ARE_EXACT` (dispatch.rs:165), so a method's `base_types` are not unioned into its owner.
- **Inherited method via base chain** (`resolve_via_bases`). Fixture f1: `Service.run` calling `inherited()` defined in `Base` gave `Base.inherited` high. Fixture f2: `Square.viaBare` calling `draw()` gave `Shape.draw` high.
- **`member_of_calling_class`**: a bare call binds to the calling class's member or an inherited one before any static import (cross_file.rs:6433-6455, 6730-6748). Tests `java_static_import_does_not_hide_an_inherited_member` (cross_file.rs:14753), `java_bare_member_is_the_qualified_calling_class` and `java_bare_call_reaches_bases_not_unrelated_classes`.
- **`overrides_below`**: a bare call to a member that classes derived from the caller override also binds those overrides. This needs `derived_index`, which is built for Java and C# only (cross_file.rs:468). Tests `java_bare_call_reaches_overrides_in_derived_classes` and `java_bare_call_to_an_overridden_member_reaches_the_overrides`. In fixture f2 the call and the base method were in one file, so intra-file bound only `Shape.render` (high).
- **`super.m()`** resolves through the base chain. Fixture f2: `Square.render` calling `super.render()` gave `Shape.render` high.
  - When the chain leaves the tree it is refused as `super-base-out-of-graph`. Fixture f2: `super.add("x")` with `extends java.util.ArrayList` was refused this way, and so was fixture f4 `super.handle()`. Test `java_and_csharp_super_into_an_outside_base_is_refused`.
  - An anonymous class body's `super` is its own base (java.rs:189-209).
- **Interface dispatch / `--dynamic-dispatch`**: Java is in `INHERITANCE_LANGS` (dispatch.rs:143-158). Fixture f1 with `--dynamic-dispatch` gave `Runner.run -> Service.run` and `Base.run -> Service.run` (low `dynamic`). Fixture f2 gave `Shape.render -> Square.render, Circle.render`. Tests `java_interface_and_abstract_members_fan_out_to_implementations` and `java_chain_runs_through_a_class_with_no_methods` (dispatch.rs:896, 853).
  - Since 0.16.1 a base is resolved by package (`class_scope.rs`, dotted space): the enclosing type and its inherited member types, single and on-demand imports (an ambiguous on-demand import binds nothing), the file's own package and full names; an unplaced *simple* name is outside the tree and binds no same-named class elsewhere. A pair whose parameter erasures prove an overload is dropped (`overrides_are_incompatible`, `java_param_erasures`; a bare name that may be a type variable stays possible). Fixture `docs-fx/c/java/inh` (0.17.0): `a.Shape.draw -> a.Circle.draw` and `b.Shape.draw -> c.Sq.draw` (`import b.Shape`) only, no cross-package pair, and `size(int)`/`size(String)` give no edge; `size(int)`/`size(int y)` give `a.Shape.size -> a.Circle.size` (`inh2`). Tests `java_same_named_classes_in_different_packages_do_not_cross`, `java_imported_base_resolves_to_the_imported_package`, `java_incorrect_overload_of_same_arity_is_dropped` (dispatch.rs).
- **Typed-receiver call on an interface** binds to the interface declaration. Fixture f1: `Runner r = s; r.run()` gave `Runner.run` high. The implementations are reached only with `--dynamic-dispatch`.
- **Arity-based overload narrowing**: Java is in `OVERLOAD_ARITY_LANGS` (type_hints.rs:2635-2645), and `accepts_arity` handles varargs `T...`.
  - Intra-file: fixture f3 `fmt(1)` bound `fmt(int)` and `fmt(String...)`, and `fmt(1, 2)` bound `fmt(int,int)` and `fmt(String...)`, both medium. Test `java_overload_cut_to_one_by_arity_is_high`: an intra-file set cut to one is high.
  - Cross-file through a typed receiver, cut to one: **medium** on 0.11.0 (fixture f1 `s.over(1)`, fixture f2 `sh.over(1)`). On 0.13.3 it is **high**: `CertainCtx::path` treats a qualified name carried only within one file as one callee once the count is known (`<scratch>/lang-docs/java/f1`: `Box<String> b = …; b.over(1)` → `q.Box.over@5` high).
  - Java and C# exact lookups expand to the whole overload set first (`with_overloads`, cross_file.rs:6749-6761). Test `java_overload_sets_through_bases_and_static_wildcards`.
- **One overload set is one callee** (`one_method`) and is not refused by the fan-out cap except at `--fanout-cap 0` (cross_file.rs:6470).
- **Not applicable**: extension methods, mixins/traits, included modules. Default interface methods act as inherited members: fixture f1 `r.twice()` gave `Runner.twice` high.
- **Gap**: `Outer.this.m()` and enum-constant receivers. Fixture f4: `A.f()` inside `enum E` went to `<external>::A::f`, so an enum constant is not typed as its enum.

## 07. Scoping & shadowing

- **`FileFacts::locals`: not supported**. `locals::collect` has no Java arm. So:
  - There is no `shadowed-by-local` refusal for Java.
  - No receiver is recognised as a local rather than an import head. heads.rs only checks `locals.shadows_receiver_head`, which is empty for Java. A local variable named like an imported class would read as the class (unverified by fixture).
- **Lexical narrowing of nested definitions**: Java is not in the list. Java has no nested functions, so this is mostly not applicable. Local and anonymous classes are flattened into the enclosing class's scope (section 02).
- **Positional shadowing**: not applicable.
- **Conditional definitions**: not applicable. Java has none.
- **Scope of typed locals**: they are file-wide with `scope_byte`, so the declaration offset only affects confidence (section 05).

## 08. Macros, preprocessor & codegen

- Not applicable: Java has no macros or preprocessor. No `macro:<name>` tagging and no `name_mentions` are recorded (java.rs never writes `name_mentions`).
- **Generics** are not expanded. Generic arguments are stripped from parameter and local types (outer type kept). They are **not** stripped from `new` constructions (section 03 bug).
- **Lombok and records** (0.15.0): `@Getter`/`@Setter`/`@Data`/`@Value`/`@Builder`/… members (defaults from `lombok.config`, `@Delegate` expanded) and record accessors/constructors are `derive:`-tagged synthetic targets (`java_lombok.rs`). Dagger/AutoValue/MapStruct output and protoc stubs remain invisible.

## 09. FFI & cross-language links

- **JNI, Java side**: a `native` method gets attribute `native`, and `classify_ffi` maps it to `("jni", Import)` (ffi.rs:674-678, 833; test at ffi.rs:1049). Re-checked on 0.13.3 (`<scratch>/lang-docs/java/f2`): `public native int jni(int)` and a C `Java_t_Impl_jni` still have no edge between them.
  - Imports never get a peer edge: "Only exports get a speculative cross-language peer edge" (`detect_ffi_family`, ffi.rs:905).
  - Fixture f5: `public native int compute(int)` plus a C `JNIEXPORT jint JNICALL Java_p_Use_compute(...)` produced **no** Java↔C edge. Dead-code reported `Java_p_Use_compute` as an unreferenced C function.
  - A Java `native` method is not a dead-code root either. Fixture f3: `public native void jni()` was reported dead at medium (public).
- **JNI, C side**: the `jniexport` attribute maps to `("jni", Export)` (ffi.rs:674), but the C plugin does not record `JNIEXPORT` as an attribute (0.15.1 fixture: `Java_p_Use_compute` has no `attributes`), so there is still no Java↔C edge and `Java_p_Use_compute` is a medium finding.
- **Protobuf rpc → Java implementation**: the descriptor linker lower-cases the first letter. Fixture f3: `rpc SayHello` gave `Greeter.SayHello -> w.GreeterImpl.sayHello` (low `descriptor`). Test `java_lowercases_the_first_letter_and_still_links` (descriptor.rs:464).
- **Not applicable**: PyO3, wasm-bindgen, napi, P/Invoke, asm and markup code-behind (`markup_kinds_for` is C# only, rules.rs:27977).
- **Client/server links** (0.15.1): HTTP, gRPC stub, queue (Kafka/JMS/RabbitMQ), STOMP, event-bus (Spring `publishEvent`, Guava `post`), GWT RPC, React Native (`@ReactMethod`) and Flutter channel calls link to their Java handlers as `dispatch` edges (`low`, resolver `channel`). Fixtures: a Dart `http.get` → `s.Ctl.users` (class `@RequestMapping` prefix joined), `s.Cli.run -> Greeter.SayHello` (`dispatch:grpc`).

## 10. Frameworks & entry points

The 60 rules with `language: "java"` of the 0.11.0 audit are listed below, extracted from `crates/cgg-core/src/frameworks/rules.rs` (line = start of `RuleSpec` at that time; every line has drifted). At 0.15.1 there are **91**: the rows added since are `socket-io`, `react-native` (kind `ffi`), `spring-di`, `bukkit`, `mixin`, `forge-events`, `libgdx`, `jda`, `netty`, `quartz`, `bpmn-delegates`, `rocketmq`, `xxl-job`, `log4j-plugins`, `spring-websocket`, `spring-message-mapping`, `dgs`, `spring-graphql`, `temporal`, `fault-tolerance`, `spring-ai` (kind `tool`), `spring-ai-hooks`, `langchain4j` (`tool`), `langchain4j-agentic`, `langchain4j-hooks`, `intellij-platform`, `androidx-paging` and `room`. Kind is the `TrustKind`. "node" means an entry node is minted; otherwise the rule only marks roots. Base-type matching follows the transitive chain: in fixture f9, `MainAct extends BaseAct extends AppCompatActivity` rooted `MainAct.onResume` through `android-activity:base-type`, even though `MainAct.java` imports nothing. It also accepts generic interfaces: fixture f9's `implements RequestHandler<String,String>` minted an `aws-lambda` entry.

| rule id | line | kind | node | trigger |
| --- | --- | --- | --- | --- |
| spring | 601 | network | yes | attrs RequestMapping, Get/Post/Put/Delete/PatchMapping, ExceptionHandler, InitBinder, ModelAttribute (`MessageMapping` moved to `spring-message-mapping`); detect `org.springframework.web/boot`. Fixture f3: `<framework-entry>::network::spring::GetMapping("/users")`; test `shape_a_java_spring_mapping_keeps_its_route` |
| spring-message-mapping | — | network | yes | attrs MessageMapping, SubscribeMapping; reached by STOMP clients (0.15.1). Fixture: `spring-message-mapping::MessageMapping("/chat")` |
| spring-jobs | 629 | schedule | yes | attrs Scheduled, Async (f3: `spring-jobs::w.Web.tick`) |
| spring-messaging | 646 | queue | yes | attrs KafkaListener, RabbitListener, JmsListener, StreamListener, RabbitHandler, KafkaHandler |
| jakarta-rs | 679 | network | yes | attrs GET/POST/PUT/DELETE/PATCH/HEAD/OPTIONS/Path |
| micronaut | 700 | network | yes | attrs Get/Post/Put/Delete/Patch/Head/Options/Controller |
| akka | 726 | queue | yes | bases AbstractBehavior/AbstractActor/UntypedAbstractActor/AbstractLoggingActor; methods createReceive/onReceive/preStart/postStop |
| java-concurrent | 750 | lifecycle | no | bases Runnable/Callable/Thread/TimerTask; methods run/call |
| servlet | 2231 | network | yes | bases HttpServlet/GenericServlet/Filter/HttpFilter/OncePerRequestFilter/listeners; methods doGet…doTrace, service, doFilter, doFilterInternal, context/session/request lifecycle |
| vertx | 2274 | network | yes | detect only; **gap** (verticles, lambda routes) |
| dropwizard | 2291 | network | yes | detect only; **gap** |
| struts | 2308 | network | yes | detect only; **gap** |
| grpc-java | 2329 | network | yes | bases `*ImplBase`, `AsyncService` (0.14.0); every member of the implementation is an entry, private helpers too. Fixture: `grpc-java::p.Svc.sayHello` and `::p.Svc.helper` |
| android-activity | 3367 | lifecycle | no | bases Activity/AppCompatActivity/…; methods onCreate…onNewIntent… |
| android-fragment | 3414 | lifecycle | no | bases Fragment/DialogFragment/…; lifecycle methods |
| android-service | 3456 | lifecycle | no | bases Service/IntentService/…; onCreate/onDestroy/… |
| android-service-bind | 3497 | network | yes | same bases; onBind/onUnbind/onRebind |
| android-service-start | 3531 | network | yes | same bases; onStartCommand/onHandleIntent/onHandleWork/onAccessibilityEvent |
| android-broadcastreceiver | 3570 | network | yes | bases BroadcastReceiver/AppWidgetProvider/…; onReceive/onUpdate/… |
| android-contentprovider | 3605 | network | yes | bases ContentProvider/FileProvider/…; query/insert/update/delete/… |
| android-worker | 3651 | queue | yes | bases Worker/CoroutineWorker/…; doWork/startWork/createWork/onStopped |
| android-jobservice | 3675 | queue | yes | bases JobService/JobIntentService; onStartJob/onStopJob |
| android-application | 3692 | lifecycle | no | bases Application/MultiDexApplication; onCreate/onTerminate/… |
| aws-lambda | 4145 | network | yes | bases RequestHandler/RequestStreamHandler; method handleRequest (test `aws_lambda_java_request_handler_is_a_declared_contract`; gap text: bare-method lambdas invisible) |
| azure-functions | 4307 | network | yes | attr FunctionName (gap: trigger annotation on a parameter not read) |
| gcp-functions | 4844 | network | yes | bases HttpFunction/BackgroundFunction/CloudEventsFunction/RawBackgroundFunction/TypedFunction; service/accept/apply (test `gcp_functions_binds_every_runtime_shape`) |
| junit | 7057 | test | yes | see section 11 |
| junit-params | 7088 | test | yes | detect only; **gap** (indirect sources, @Nested, extensions) |
| java-serviceloader | 7110 | lifecycle | no | detect only; providers named in `META-INF/services` are rooted (`frameworks::jvm`) |
| java-closeable | 7127 | lifecycle | no | bases AutoCloseable/Closeable; method close |
| java-runtime | 7144 | lifecycle | no | detect only; **gap** (shutdown hooks, finalize, reflection; initializer blocks are read) |
| jsr250-lifecycle | 7163 | lifecycle | no | attrs PostConstruct/PreDestroy (f3: `w.Web.init` rooted via `jsr250-lifecycle:attribute`; test `lifecycle_annotations_root_only_the_annotated_method`) |
| spring-context | 7182 | lifecycle | no | attrs Bean, EventListener, TransactionalEventListener |
| guice | 7203 | lifecycle | no | attrs Provides, ProvidesIntoSet/Map/Optional, Inject |
| dagger | 7228 | lifecycle | no | attrs Provides, Binds, BindsOptionalOf, Multibinds, ContributesAndroidInjector |
| jsr330-inject | 7252 | lifecycle | no | attr Inject |
| gradle-task | 7271 | lifecycle | no | attrs TaskAction, Input*, Output*, … |
| gradle-services | 7308 | lifecycle | no | attr Provides; base ServiceRegistrationProvider; method configure (test `a_service_provider_contract_roots_configure_only`) |
| gradle-model-rules | 7326 | lifecycle | no | attrs Model/Mutate/Defaults/Finalize/Validate/Rules/ComponentType/… |
| jackson | 7357 | lifecycle | no | attrs JsonCreator/JsonValue/JsonAnySetter/JsonAnyGetter/JsonGetter/JsonSetter/JsonProperty |
| moshi | 7386 | lifecycle | no | attrs FromJson/ToJson |
| eventbus | 7404 | lifecycle | no | attr Subscribe |
| java-serialization | 7424 | lifecycle | no | `signature_methods_for` (see below); f3 `readObject(ObjectInputStream)` rooted |
| junit-sources | 7444 | test | yes | attr Parameters + `member_sources_for` |
| testng | 7464 | test | yes | attrs Test/DataProvider/Factory/Before*/After*… |
| jmh | 9428 | test | yes | attrs Benchmark/Setup/TearDown |
| caliper | 9463 | test | yes | attrs Benchmark/BeforeExperiment/AfterExperiment/BeforeRep/AfterRep/Macrobenchmark |
| cucumber | 9489 | test | yes | attrs Given/When/Then/And/But/Before/After/BeforeStep/AfterStep/BeforeAll/AfterAll |
| jpa-mapping | 9686 | lifecycle | no | attrs Column/Id/EmbeddedId/JoinColumn/OneToMany/… |
| camel | 9777 | network | no | detect only; **gap** |
| spring-batch | 9794 | queue | yes | attrs BeforeStep/AfterStep/…; bases Tasklet/ItemProcessor/ItemReader/ItemWriter/…; methods execute/process/read/write/… |
| spring-integration | 10000 | queue | no | detect only; **gap** (@ServiceActivator etc.) |
| jpa-lifecycle | 10034 | lifecycle | no | attrs PrePersist/PostPersist/PreUpdate/PostUpdate/PreRemove/PostRemove/PostLoad |
| hibernate-listeners | 10084 | lifecycle | no | bases Pre/Post Insert/Update/Delete/Load EventListener; onPre*/onPost* |
| kafka-streams | 10184 | queue | no | detect only; **gap** |
| flink | 10201 | queue | yes | bases MapFunction/RichMapFunction/ProcessFunction/…; methods open/close/map/flatMap/process/… (0.14.0). Fixture: `queue::flink::p.Fl.map` |
| storm | 10218 | queue | yes | bases BaseRichBolt/BaseBasicBolt/…/spouts; execute/prepare/cleanup/declareOutputFields/nextTuple/open/… |
| vaadin | 10288 | network | no | detect only; **gap** |
| jsf | 10305 | network | no | detect only; **gap** (EL strings) |
| javafx | 11169 | lifecycle | no | attr FXML; bases Application/Preloader/Initializable/EventHandler/ChangeListener/…; start/init/stop/initialize/handle/changed/… |
| gwt | — | lifecycle | no | bases EntryPoint/AsyncCallback/*Handler/Command; onModuleLoad/onSuccess/onFailure/on*/execute |
| gwt-uibinder | — | ui | yes | attr UiHandler |
| gwt-rpc | — | network | yes | base RemoteServiceServlet; every public instance member |
| swing | 11216 | lifecycle | no | methods actionPerformed/mouseClicked/… (listener methods by name) |

- **member_sources_for** (rules.rs:11747-11761): `("junit-sources","java")` handles `MethodSource` (`default_self: true`) and `ArgumentsSource` (`type_members: ["provideArguments"]`). Fixture f3: `@MethodSource("cases")` rooted `WebTest.cases` via `<framework-entry>::test::junit-sources`. Tests `method_source_roots_the_named_member_and_not_its_neighbours` and `member_sources_need_the_framework_detected`.
- **member_sources_for `("fault-tolerance", "java" | "kotlin")`** (0.14.0): fallbacks named in `@CircuitBreaker`/`@Retry`/`@RateLimiter`/`@Bulkhead`/`@TimeLimiter` `fallbackMethod`, `@HystrixCommand`, MicroProfile `@Fallback`, `@SentinelResource` `blockHandler`/`fallback`/`defaultFallback` and Spring Retry `@Retryable(recover=)` are rooted (`MemberSource::named`).
- **signature_methods_for** (rules.rs:11863-11887): `("java-serialization","java")` covers `readObject(ObjectInputStream)`, `writeObject(ObjectOutputStream)`, `readObjectNoData()`, `readResolve()` and `writeReplace()`. Test `serialization_hooks_match_by_name_and_parameter_list`.
- **container_attributes_for**: none for Java (Rust only, rules.rs:11798-11822).
- **markup_kinds_for**: none for Java (C# only).
- **visibility_entries_for**: none for Java (Solidity only, rules.rs:11714-11718).
- **Registrar verbs**: only `socket-io` (`on`, `once`, `addEventListener`, gated on the rule's file evidence). `string_targets` is false on every Java rule.
- **Built-in non-rule roots** (deadcode/roots.rs), in addition to the framework rules:
  - `main` (`UNIVERSAL_ENTRY`, roots.rs:20).
  - Java `LIFECYCLE` names `main`, `run`, `call`, `onCreate`, `onStart`, `onResume`, `onPause`, `onDestroy`, and since 0.15.0 `<clinit>` and `<instance-init>` (roots.rs `LIFECYCLE`). These are by name alone, in any class.
  - `CONVENTIONAL_METHODS` `toString`, `equals`, `hashCode`, … (roots.rs:162-170). Fixture f3: `w.Web.toString` was rooted `builtin:lifecycle`.
- **XML and view wiring** (0.15.0): `web.xml` servlets, filters and listeners and Spring XML beans and interceptors are entries or root marks (`web-xml`, `spring-xml`; fixture: `<framework-entry>::network::web-xml::/srv/*` → inherited `w.Base.doGet`); JSP pages are `Jsp_<stem>._jspService` dead-code roots, and view names and thrown exceptions are `spring-view`/`spring-error` `dispatch` edges (fixture: `w.Home.home -> Jsp_home._jspService`, low); `gwt-rpc` roots every public instance member.
- **Not covered** (gap texts above; 11 gap-only rules): Vert.x, Dropwizard, Struts, junit-params, Camel, Spring Integration, Kafka Streams, Vaadin, JSF, ServiceLoader, and the `java-runtime` constructs.

## 11. Test harness entries

- **junit** (rules.rs:7085, kind test, one node `<framework-entry>::test::junit`):
  - Attributes: Test, ParameterizedTest, RepeatedTest, TestFactory, TestTemplate, BeforeEach/AfterEach/BeforeAll/AfterAll, Before/After/BeforeClass/AfterClass.
  - Bases: `TestCase` and `junit.framework.TestCase`, with methods `test*`, `setUp` and `tearDown` (JUnit 3).
  - Fixture f3: setup, works and param were entries. Fixture f6: JUnit 3 `LegacyTest extends TestCase` rooted `setUp` and `testA`, but not `helper` or `notATest`.
- **junit-sources** (7444): `@Parameters` plus the MethodSource/ArgumentsSource member sources (section 10).
- **testng** (7464). Fixture f6: `@DataProvider data` and `@Test ng` were entries.
  - **Quirk fixed in WS24**: on 0.11.0 fixture f6's `NgTest.ng` (TestNG `@Test`) was *also* attached to `<framework-entry>::test::junit`. Java and Kotlin are in `IMPORT_SCOPED_ATTRIBUTES` now: an attribute matches only in a file carrying the rule's import evidence or written qualified. 0.13.3 fixture `<scratch>/lang-docs/java/f2`: `NgTest.ng` is under `test::testng` only, `LegacyTest.testA` under `test::junit` only.
- **jmh** (9428) and **caliper** (9463) are benchmark harnesses of kind test. Fixture f6: `@Benchmark b` became an entry under `test::jmh`.
- **cucumber** (9489): step definitions by `@Given`/`@When`/`@Then`/… (not run by fixture).
- **junit-params** (7088) is a gap-only rule: `@Nested`, `@RunWith(Parameterized.class)` constructors and `@ExtendWith` extensions are not enumerated.
- **Name-based tests** (`is_test_name`, roots.rs:1278): Java uses the default arm, `test_*` or `Test*` names. These root anywhere, not only in test files. Fixture f6: `test_snake` and `TestPascal` were rooted `builtin:test-name`.
- **TEST_ATTRS** (roots.rs:211-226) includes `Test`, so `@Test` is a test root even without the junit rule.
- **TEST_CLASS_MEMBERS_ARE_ROOTS** is `["python","php","ruby"]` (rules.rs:11834). Java test-class helpers are **not** roots. Test `test_class_helpers_are_test_roots_only_in_dynamic_languages` (frameworks/mod.rs:4959). Fixture f6: `LegacyTest.helper` was reported medium dead under `--include-tests`.
- **Test-file gating**: `src/test/` or the `*Test.java`/`*Tests.java`/`*IT.java` names (section 01). The dead-code capability row reports `test_tagging: none` for Java (fixture f3 capabilities). Java has no in-file test signal.
- `--no-test-entries` turns harness nodes into root marks, as for every language.

## 12. Dead-code analysis

- **Capabilities row** (fixture f3 `--dead-code-format json`):
  - `visibility: full`, `attributes: full`, `value_references: full`, `dispatch: full`.
  - `exports: none`, `test_tagging: none`.
  - `max_confidence: high`, `class: analyzable`.
- **Root kinds seen for Java**:
  - `ProgramEntry` (`main`).
  - `LifecycleCallback` (the LIFECYCLE names, `toString`/`equals`/`hashCode`).
  - `FrameworkCallback` (framework rules, both node and root-mark kinds).
  - `TestEntry` (harnesses, `builtin:test-name`, `builtin:test-attr`).
  - `toplevel:invocation` (callees of field initializers) and `descriptor:operation` (the proto side of an rpc).
  - `UserDeclared` (`cgg-deadcode.toml`).
  - There is no `ExportedApi` root: Java records no `exports`, so `public` is **not** a root. It is evidence: `public-visibility` caps a finding at medium (deadcode/mod.rs:960-966). Fixture f3: `unusedPub` was medium and `unusedPkg`/`unusedPriv` were high.
- **Visibility model**:
  - `private` reaches within the file, which stands in for the top-level class. Package-private reaches within the package (deadcode/mod.rs:646-680).
  - An unresolved site that could not legally call the member is no doubt. Test `a_site_that_cannot_legally_call_a_java_private_member_is_no_doubt` (cgg-resolve `deadcode/mod.rs:2751`).
- **`implements-external-contract`**: `@Override` (in `OVERRIDE_MARKERS`, deadcode/mod.rs:494) on a member whose base is outside the tree caps the finding at medium. Fixture f5: `@Override handle()` and `unusedOverride()` on `extends org.ext.Handler` were both medium with `implements-external-contract`. Tests `an_override_of_an_out_of_tree_base_member_is_not_high` and `an_override_of_an_in_tree_base_member_carries_no_external_contract`.
- **Dispatch surface**: a base member whose override is called counts as live through dispatch. `--dead-code` turns on `inheritance_fanout`. Test `a_base_member_whose_override_is_called_is_a_dispatch_surface`.
- **Reflection cap**: a literal in `forName`/`getMethod`/`getDeclaredMethod`/`getField` caps same-named findings at medium (`name-collides-with-screened-site`, screen `reflection`; deadcode/mod.rs:620-638). Fixture f3: `getMethod("byReflection")` made `byReflection` medium.
- **Unresolved doubt**: an untyped, generic or over-cap receiver site with the same name counts as doubt only where it could legally reach the member. Test `a_variable_or_generic_receiver_is_doubt_and_an_unrelated_declared_type_is_not`.
- **Unreachable-code signal**: `cfg::JAVA` (cfg.rs:104-119) treats return, throw, break, continue and yield as terminators, with `local_variable_declaration` hoisted. It is extracted only under `deadcode_signals` (java.rs:52-55).
- **False positives caused by extraction gaps**:
  - Field initializers make no edge; their callees are rooted as `toplevel:invocation`. `static {}`/instance blocks are callables since 0.15.0.
  - Constructors reached only through `new Generic<>()` (section 03).
  - JNI `native` methods (section 09).
  - Members reached only through a method return value can get *wrong* liveness (wrong-target edges, section 05); field receivers are typed since 0.15.1 (fixture: `repo.find()` binds only `f.Repo.find`).
- **Not applicable**: `macro-generated` (no macros). Lombok and record members are synthetic `derive:` nodes, never candidates.

## 13. Builtins & stdlib tables

- **`stdlib/java.txt`**: 399 names (`wc -l`), parsed into the stdlib table at stdlib.rs:230. It is used by `--include-stdlib` and by `jvm_package_head`'s `std_root` (heads.rs:851-852). Fixture f1 with `--include-stdlib`: `xs.add`/`xs.forEach` became `<stdlib>::List::add` / `::forEach`, and `new Runnable(){}` became `<stdlib>::Runnable`. Fixture f4: `Collections.emptyList()`, `E.valueOf`, `values()` and `gens.get(0)` were stdlib.
- **`--include-external`** produces deduplicated `<external>::…` exit nodes. They include misattributions from the gaps above (fixture f1: `<external>::field::run`, `<external>::v::run`; fixture f7: `<external>::Box<String>`).
- **`CAST_INTRINSICS`**: no Java entry. Java casts are syntax (`cast_expression`), handled by `receiver::peel` (receiver.rs:175).
- **`CONSTRUCTING_METHODS`**: no Java entry (Ruby `new` and Objective-C `alloc` only, stdlib.rs:59-60). `new` is syntax (receiver.rs:197).
- **`MAYBE_TYPE_WRAPPERS`, `UNION_TYPE_CONSTRUCTORS`, `NULL_TYPE_MEMBERS`, `CALLBACK_TYPE_CONSTRUCTORS`**: no Java entries. **`TOP_TYPES`** has `("java", &["Object"])` (stdlib.rs:903), and **`AWAITABLE_TYPES`** `CompletableFuture`, `CompletionStage`, `Future` (stdlib.rs:658), so neither types a receiver.
- **Implicit packages**: there is no Java equivalent of `SCALA_IMPLICIT_PACKAGES`. `java.lang` is modelled only for framework evidence (`IMPLICIT_IMPORTS`, 0.14.0); the stdlib screen reaches `String`/`Math` by the name list. `java`/`javax` appear only in Scala's list (stdlib.rs:73-75, 96).
- **rust_types-like tables**: none.

## 14. Confidence & certainty

- **Paths that yield `high`** (`CertainCtx`, cross_file.rs:5542-5589; `unique_owner_names` treats Java owner sites by QN path, cross_file.rs:6065; `qn_carries_module` includes java, cross_file.rs:6455):
  - An intra-file unique bare call (fixture f1).
  - A static or qualified call through an import or a full path (fixture f1: `Helper.util`, `com.acme.svc.Helper.util`).
  - A static import (fixture f1: `util(3)`).
  - A receiver typed by a parameter, a cast, a construction or an in-scope typed local whose class is imported or same-package and unique (fixture f1: `p.run()`, `((Service)p).run()`; fixture f4: `local.work()`).
  - An inherited member or `super` when the imports confirm the bases and exactly one ancestor declares it (fixture f1: `inherited()`; fixture f2: `super.render()`). The import check is `"java"|"kotlin"|"groovy"` at cross_file.rs:5697-4626.
  - An intra-file overload set cut to one by arity (test `java_overload_cut_to_one_by_arity_is_high`).
- **Forced `medium`**:
  - Overloads that stay several after arity (fixture f3).
  - Overloads cut to one but reached cross-file: medium on 0.11.0 (fixture f1/f2), high on 0.13.3 (section 06).
  - By-name fan-out on an untyped receiver (fixture f4: `tool.work()` gave two medium edges on 0.13.3; since 0.15.1 only `this.tool.work()` does, the bare field name being typed).
  - A receiver typed only by another method's local (test `java_declared_receiver_through_import_is_high_file_wide_guess_is_medium`; fixture f5).
  - Same-name class narrowing by package (fixture f2: `d.m()`).
  - Method-reference edges to a constructor overload set (fixture f7).
- **`low`**: `--dynamic-dispatch` fan-out, framework-entry edges, descriptor (proto) edges, and exit nodes.
- **Mermaid `?` marker**: an arrow with no `high` site is labelled `?`. Fixture f1 mermaid: `N1 -->|?| N15` for the `over` overloads and `N14 -->|?2x| N7` for `helper.assist()` through an untyped field.
- **`uncertain`** (0.17.0): a `medium`/`low` edge in `-t json` carries a cause; for Java `overloads` (fixture `docs-fx/c/java/unc`: `a.f(v)` over `f(int)`/`f(String)`), `name-only` (`unc3`: `Util.go()` with copies of `Util` in two directories), `candidates` (`cand`: `this.zq.m()` → `A.m`, `B.m`), `guessed-type` where a weak type binds, and under `--dead-code` `unreachable` (`unr`: a call after `throw`); `dynamic`/entry/descriptor edges carry none.
- **CHANGELOG** (lines 77-80): the share of Java arrows with no `high` site dropped from 78.8% to 50.2% after the confidence work.

## 15. Dynamic use & reflection

- **Reflection by literal name** (`crates/cgg-lang/src/plugins/dynuse.rs`): the callees `forName`, `getMethod`, `getDeclaredMethod`, `getField` and, since 0.11.1, `getDeclaredField`, `loadClass` and the `MethodHandles.Lookup` `find…` methods (dynuse.rs:48-49; test at dynuse.rs:451) are matched on Java's `method_invocation` `name` field. A literal must be identifier-shaped (dots allowed).
- **Reflective enumeration** (since 0.11.1): `T.class.getDeclaredMethods()`/`getMethods()` (`MEMBER_ENUMERATION_APIS`, stdlib.rs:552) puts every method `T` declares under the `reflection` screen (capped at medium; inherited members are not screened, and a value's `getClass()` is never read).
  - Test `java_get_declared_method_names_a_method` (dynuse.rs:374).
  - Fixture f3: `Class.forName("w.Web").getMethod("byReflection")` capped `byReflection` at medium.
  - This is suppression-only. It never creates an edge (dynuse.rs:7-12).
- **Not covered**:
  - `getConstructor`/`getDeclaredConstructor`.
  - `java.beans` property names, `ServiceLoader`, `Proxy.newProxyInstance`.
  - Spring EL / JSF EL strings, and annotation strings other than `@MethodSource`/`@ArgumentsSource` and the fault-tolerance fallbacks (Resilience4j `fallbackMethod`, Hystrix, MicroProfile `@Fallback`, Sentinel, Spring Retry `recover`; `fault-tolerance`, 0.14.0).
  - Evidence: absence from dynuse.rs:41-44; the `java-runtime`/`jsf`/`java-serviceloader` gap texts.
- **Module load screen**: not applicable. `DYN_MODULE_LOADERS` is require/importScripts/import_module (facts.rs:203).

## 16. Known gaps & limitations

1. ~~No return-type extraction for Java~~: fixed in WS23 for bare calls (section 05).
2. **Field types (partly fixed in 0.15.1)**: a bare `field.m()` is typed from the field's declaration; `this.field.m()` still fans out (0.15.1 fixture `this.zq.m()` → `A.m` + `B.m` medium).
3. **File-wide last-write-wins locals**: the same variable name in two methods types the wrong class (fixture f5: `one()`'s `x.go()` bound `B.go`). Java is not in the C#/Kotlin "calling function first" set.
4. **Generic constructions never resolve**: `new Box<>()` and `new Box<String>()` keep their type arguments in the RefRecord name (java.rs:174-187). Fixture f7: three external exit nodes.
5. ~~`this(…)`/`super(…)` constructor chaining is not recorded~~: fixed in WS21 (section 03).
6. **Field initializers are not callables**: `int v = compute();` gives `no-enclosing-callable` (its callee is rooted `toplevel:invocation`). Static and instance initializer blocks are callables (`<clinit>`, `<instance-init>`) since 0.15.0.
7. **Anonymous classes and enum-constant bodies flatten into the enclosing class's QN**, which causes collisions (fixture f1: `Main.run`; fixture f4: duplicate `p.E.f`).
8. **Annotation-type elements are not extracted** (fixture f4: `Ann`; still at 0.15.1). Record accessors, canonical constructor and `equals`/`hashCode`/`toString` are synthetic `derive:` members since 0.15.0.
9. **Untyped binding sites**: enhanced-for variables, catch parameters, try-with-resources resources, pattern variables, lambda parameters, array elements, `Outer.this` and enum constants as receivers (fixture f4).
10. ~~Cross-file overloads cut to one by arity stay `medium`~~: `high` on 0.13.3 (section 06).
11. **No locals table**: no `shadowed-by-local`, and no local-versus-import disambiguation of receiver heads (`locals::collect` has no Java arm).
12. **JNI is one-way**: `native` methods are FFI imports with no peer edge to the C `Java_pkg_Cls_m` implementation. Both sides read as dead (fixture f5).
13. **No JVM-family cross-language resolution**: Kotlin, Scala or Groovy calling Java and the reverse are unresolved (lang_family.rs:32 commented out; fixture f8).
14. **No build-manifest reading** (`pom.xml`, Gradle) and no `module-info.java` directives.
15. **Framework gaps declared by `gap_for`**: vertx, dropwizard, struts, junit-params (its text points at `junit-sources`), java-serviceloader, java-runtime, camel, spring-integration, kafka-streams, vaadin, jsf (the table in section 10). grpc-java and flink enumerate since 0.14.0.
16. ~~Harness attribution quirk~~: fixed in WS24 (section 11).
17. **Reflection coverage is narrow**: a handful of callee names plus `getDeclaredMethods()`/`getMethods()` enumeration (section 15).
18. **Non-static wildcard import** `import a.b.*;` is not marked as a wildcard by the plugin (java.rs:322-331). Behaviour in `cross_file` depends on suffix handling (cross_file.rs:2182-2202), and its impact is unverified.

- Ignored tests: none for Java; the workspace's seven `#[ignore]` tests (0.17.0) are six template-rewrite tests (`razor.rs`, `erb.rs`, `eex.rs`, `haml.rs`) and one micro-benchmark (`intra_file.rs`, `enclosing_lookup_linear_vs_index_micro`).

## Summary scorecard

| section | support | note |
| --- | --- | --- |
| 01 Detection & parsing | full | `.java` plus JSP/tag files (0.15.0), one grammar, no shebang or fallback; Maven test layout recognised |
| 02 Callables extracted | partial | methods, constructors, overloads, interface/enum/record members; initializer blocks and record/Lombok members since 0.15.0; no lambdas, field initializers or annotation elements; anonymous bodies flattened |
| 03 Call-site forms | partial | bare, method, qualified, casts, method refs, arity, `this()`/`super()`; generic `new` broken |
| 04 Imports & module resolution | full | single, static, static-wildcard and wildcard imports; packages; external refusal; no manifests or JVM interop |
| 05 Type inference & receiver typing | partial | params, typed locals, `new`, declared return types of bare calls, bare-name field types (0.15.1); file-wide locals |
| 06 Inheritance, dispatch & overloading | full | class records, base chains, super, overrides_below, inheritance fan-out (package-resolved bases, erasure pruning since 0.16.1), arity narrowing |
| 07 Scoping & shadowing | none | no locals table; not much needed for Java, but no shadowing at all |
| 08 Macros, preprocessor & codegen | n/a | Java has none; Lombok and record members synthesised; other codegen invisible |
| 09 FFI & cross-language links | partial | JNI `native` not linked; proto rpc → impl; HTTP/gRPC/queue/STOMP/RN/GWT client-server links (0.15.1) |
| 10 Frameworks & entry points | full | 91 rules (second to Python's 98), member-source and signature hooks, web.xml/Spring XML/JSP views; 11 gap-only rules |
| 11 Test harness entries | full | JUnit 3/4/5, TestNG, JMH, Caliper, Cucumber; test-class helpers not rooted |
| 12 Dead-code analysis | full | Java visibility/package model, external-contract cap, reflection cap; extraction gaps cause false findings |
| 13 Builtins & stdlib tables | partial | 399-name java.txt; no wrapper, top-type or implicit-package tables |
| 14 Confidence & certainty | full | CertainCtx paths reach high, cross-file arity-to-one included |
| 15 Dynamic use & reflection | partial | forName/getMethod/getDeclaredMethod/getField/getDeclaredField/loadClass/`find…` plus member enumeration |
| 16 Known gaps & limitations | n/a | 18 listed, 5 fixed since 0.11.0 and 3 partly fixed since 0.15.0; file-wide locals, generic `new`, `this.field` most impactful |
