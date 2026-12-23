# swift

> Changed after 0.21.0, against the notes below. A local or field takes the type of a call's result or a type's member (`let y = Engine.shared()`, `Engine.inst`, `mk()`, `try await mk()`), `if let`/`guard let` and copies keep the type of what they read, a file-level `let`/`var` types its readers in every file unless it is `private`, and `typealias G = F` is `F` (§05). A named function inside a function is a node called only from its own block (§02). Not done: `G()` on an alias makes no edge to `F.init`. A chain of members of a type (`App.shared.store.save()`) is typed by its last member (§05). Tests: `crates/cgg/tests/value_types.rs`.
>
> 0.17.1 (`integrate/0171`, 2026-12-08): the plugin records `let x: T`, `let x = T(…)` and `T.init(…)` locals, read from the calling function's scope, so annotated and constructed locals type their receiver (`high`), and `let engine = Motor(); engine.start()` binds `Motor.start` instead of following a guess from the variable's name (§05, §14, §16). A local from a call's result (`let y = Engine.shared()`, `let x = mk()`) is still untyped. Fixture `target/scratch/fx0171docs/swift`; test `swift_constructed_and_annotated_locals_type_their_receiver` (`crates/cgg/tests/resolve.rs`).
>
> Re-checked against 0.17.0 (2026-12-08): inheritance fan-out (`--dynamic-dispatch`, `--dead-code`) drops a pair whose parameter counts cannot meet (0.16.1) but still keys classes by bare name, and `-t json` edges below `high` carry an `uncertain` cause (0.17.0); imports stay file-level. `file:line` citations were moved with the code through the 0.15.1→0.17.0 diff; ones marked as drifted before still may be.
>
> Re-checked against 0.15.1 (2026-12-04): stored properties type a receiver (0.15.1, §05), Socket.IO `on`/`once` closures are registrar handlers (§02–§03), Swift has 22 framework rules incl. Vapor, ArgumentParser, SwiftNIO and Foundation Models (§10), cross-language links through React Native, Flutter, Socket.IO, HTTP and gRPC clients plus the protobuf descriptor link (§09), `#selector` is a value reference, not reflection (§15), and cross-file static/construction calls on a one-file type are `high` (§14). Revised 2026-11-25 against cgg 0.13.3: Swift now binds `T(…)` constructions to `init`, records call arity and argument labels (overload narrowing), function values and `#selector` as value references, the `override` marker, `Lambda.run` registrar closures and member-read aliases; the sections below are corrected accordingly. `file:line` citations not otherwise revised date from the 0.11.0 audit and may have drifted.

The Swift plugin is `SwiftPlugin` in `crates/cgg-lang/src/plugins/swift.rs` (807 lines including inline tests). It parses `.swift` files with the crates.io grammar `tree-sitter-swift` 0.7 (`Cargo.toml:102`, `crates/cgg-lang/Cargo.toml:37`; `Cargo.lock:1801-1802` pins 0.7.2; `tree_sitter_swift::LANGUAGE`, swift.rs:18-20). Nothing is vendored. It is registered at `crates/cgg-lang/src/plugins.rs:156`.

The plugin is a single recursive `SwiftWalker` (swift.rs:42-288) with two stacks:

- `scope`: type names, which form the qualified name;
- `bases`: the supertypes of the enclosing type.

It records only five node kinds:

- type declarations: `class_declaration`, `struct_declaration`, `enum_declaration`, `protocol_declaration`, which push scope and bases (swift.rs:65-83);
- `protocol_function_declaration` (swift.rs:87-92);
- `function_declaration` (swift.rs:93-97);
- `init_declaration` (swift.rs:98-119);
- `import_declaration` (swift.rs:120-123);
- `call_expression` (swift.rs:124-128).

What the plugin does not do:

- It overrides only `id`, `extensions`, `ts_language` and `extract`. There is no `signals()`, `shebangs()`, `max_line_bytes()` or `ts_language_for()`, so every `PluginSignals` bit is false, although the plugin now records value references (the dead-code capability table measures them from the data and shows `value_references: full`, §12).
- Since WS24/WS26 it reads its `ExtractCtx`: `reference_sites` gates value-position capture (swift.rs:67), and `is_registrar_context` gates registrar closures (swift.rs:397).
- The `LanguagePlugin` trait has no `resolver_kind` method at this head: `grep resolver_kind` finds nothing in `crates/`, so the CLAUDE.md wording is stale. Resolution runs the generic pipeline.

Swift appears in these shared resolver lists:

- `OVERLOAD_ARITY_LANGS` (type_hints.rs:2635-2645) and `constructor_names` (`"swift" => &["init"]`, cross_file.rs:426), since WS28 and WS21;
- `cgg_lang::member_aliases::ALIAS_LANGS` (member_aliases.rs:17);
- `lexically_scoped` (intra_file.rs:145);
- `binds_same_name_set` (intra_file.rs:1212);
- `INHERITANCE_LANGS` (dispatch.rs:143-158);
- the plain `import` alias handling in cross_file.rs:1833-1889;
- `locals.rs` `SWIFT_SPEC` (locals.rs:277, 387);
- `receiver.rs`: constructs-by-call, tuple-parens, `!`, and `as`;
- `stdlib.rs` `MAYBE_TYPE_WRAPPERS` and `stdlib/swift.txt`;
- `testfile.rs:107`;
- the deadcode `LIFECYCLE` table (roots.rs:100);
- 9 framework rules.

Swift is **absent** from these:

- `heads.rs` external-head refusal (heads.rs:686-697);
- `modules.rs` (`modules.rs:190`);
- `libscope.rs`;
- `call_operator_names` (cross_file.rs:438);
- `CAST_INTRINSICS`, `CONSTRUCTING_METHODS`, `NULL_TYPE_MEMBERS`, `CALLBACK_TYPE_CONSTRUCTORS`, `TOP_TYPES` (stdlib.rs:35-155);
- `TEST_CLASS_MEMBERS_ARE_ROOTS` (rules.rs:27971);
- every dynuse, FFI and descriptor table.

The fixtures cited below live under `<scratch>/parity/swift/` (f1 … f14):

- Each was run with `target/release/cgg` 0.11.0 and `-t json -o out.json`, and dumped with `show.py` in that directory.
- `f3` and `f9` were also run with `--dead-code --dead-code-confidence low`.

## 01. Detection & parsing

- **Extension `.swift` only** (swift.rs:15-17).
  - Fixture f1 audit: `detected_via: "extension:.swift"`.
  - `.swiftinterface` is not claimed.
- **Shebangs**: none. `shebangs()` is not overridden, so the default `&[]` applies (cgg-lang/src/lib.rs:665-667). A `#!/usr/bin/env swift` script without the `.swift` extension is not detected.
- **Content detection**: none for Swift. `crates/cgg/tests/detect_prefixes.rs:51` builds `import {prefix}` in a `.swift` file only to exercise framework detection prefixes.
- **Grammar**: one grammar, `tree-sitter-swift` 0.7.2. No vendoring, and no `ts_language_for` override.
- **Re-parse or fallback**: none. A file with syntax errors is extracted anyway and marked `parse_status = "error"` (generic, `crates/cgg/src/lib.rs:460-464`). All Swift fixtures here parsed `ok`, including f8 with `#if/#else/#endif`, property observers, subscripts, operators and an `indirect enum`.
- **Grammar quirks seen**:
  - `Wrap<Int>.s()` in expression position parses as two comparisons around an implicit-member call. The plugin repairs it (`misparsed_generic_member_call`, swift.rs:542). Tests: `generic_type_static_call_misparsed_as_comparison` (swift.rs:703) and the near-miss test `comparisons_and_implicit_members_are_not_generic_calls` (swift.rs:718).
  - `l.count() + r.count()` inside a `switch` case: the second call's receiver was recorded as the text `l.count() + r`, so the grammar's navigation target spans the additive expression. The site was left unresolved (f8, line 31, `receiver_hint: "l.count() + r"`).
- **Package.swift**: parsed as an ordinary Swift file (f13 `./Package.swift` analyzed). It is not read as a manifest (§04).
- **Depth skip**: shared by every language. A tree deeper than `MAX_TREE_DEPTH` (4,000) is skipped as `SkipReason::TooDeep` (`crates/cgg/src/lib.rs:454-459`).
- **Minified or long lines**: there is no `max_line_bytes` override, so long lines are never skipped. Locals are not collected when any line exceeds 2,000 bytes (`MINIFIED_LINE_BYTES`, `crates/cgg/src/lib.rs:161, 483-488`).
- **Test-file classification** (`crates/cgg-core/src/testfile.rs`):
  - By name: `*Tests.swift` and `*Test.swift` (testfile.rs:107).
  - By directory: any path component `Tests`, `Test`, `tests`, `test`, `spec`, … (TEST_DIRS, testfile.rs:36-46, 129). This covers the SwiftPM `Tests/<Target>Tests/` layout.
  - `*Spec.swift` (Quick/Nimble) is **not** a name rule; it is caught only under a test directory.

## 02. Callables extracted

Qualified names are the enclosing type names joined with `.` (`qn`, swift.rs:55-61). No module or target name is ever part of a QN. An `extension X` is parsed by the grammar as a `class_declaration`, so its members are named `X.m`.

Supported shapes:

- **Free function** `func greet(_ name: String) {}` → `FreeFunction` `greet` (swift.rs:159-160). Test `free_function` (swift.rs:652). Fixture f1: `topLevel function`.
- **Instance method** of a class, struct, enum or actor: `class Service { func run() {} }` → `InherentMethod` `Service.run` (swift.rs:161-162). Test `class_methods` (swift.rs:638).
  - Fixture f1: `Point.move` (a `mutating func`), `Dir.flip` (enum), `Counter.inc` (`actor`).
- **Static method** `static func make()` → `StaticMethod` (swift.rs:154-158). The check is `modifiers` text containing `static`.
  - **Partial**: `class func klass()` is not detected as static and becomes `InherentMethod` (f1: `Square.klass` kind `method`).
- **Initializers** `init(...)`, `convenience init()`, failable `init?` → `Constructor` named `<Type>.init` (swift.rs:98-119). Fixture f1: two `Square.init` nodes (L18, L19).
  - A protocol `init(x: Int)` requirement is also a `Constructor` `P.init`, **without** the `abstract` tag (f12).
  - Since WS21 an `init` carries its class's bases and the `override` marker.
- **Operator functions** `static func + (l:, r:)` → `StaticMethod` named `+` (f1: `Square.+`). `static func ==` → `Widget.==` (f8).
- **Generic functions** `func generic<T>(_ x: T)` and `where`-constrained ones → ordinary nodes (f1 `generic`, f8 `generic`).
- **Overloads** (same QN, different labels or arity): each is a separate node with the same QN (f1: `Square.overloaded` ×2; f5: `Over.f` ×2, `Over.g` ×2).
- **Nested types** `struct Outer { struct Inner { func a() } }` → `Outer.Inner.a` (f12). `extension Outer.Inner { func b() }` → `Outer.Inner.b`, because the extension's `name` text is used whole (f12).
- **Extensions**:
  - `extension Square { func extra() }` → `Square.extra`, also when it sits in another file (f1 b.swift: `Square.makeIt`).
  - `extension Int { func doubled() }` → `Int.doubled`.
  - `extension Array where Element: Equatable { func uniq() }` → `Array.uniq` (f12).
- **Protocol requirements** `protocol Shape { func area() -> Double }` → `TraitMethod` tagged `abstract`, owned by the protocol (`record_requirement`, swift.rs:185-213). Test `protocol_requirements_are_declarations_and_conformances_are_bases` (swift.rs:681). Fixture f1: `Shape.area attrs=['abstract']`.
- **Protocol extension default implementations** `extension Runner { func run() { prep() } }` → `Runner.run`, a concrete `InherentMethod` beside the `abstract` `Runner.run` requirement (f4).
- **Nested (local) functions** `func topLevel() { func nested() {} }` → a node whose QN **does not include the outer function** (`nested`; f1, f12). A same-named top-level function gets the same QN (f12: two `inner` nodes). Lexical narrowing still picks the right one (§07).
- **Conditional compilation**: both branches of `#if … #else … #endif` are extracted (f8: two `platform` nodes, L6 and L8).
- **Base types**: every `function_declaration` records the enclosing type's supertypes and conformances in `DefRecord::base_types` (swift.rs:180). Generic arguments and module qualifiers are stripped (`swift_bases`, swift.rs:578).
  - Recorded on `init` defs since WS21.
  - A type with no methods records no bases anywhere (§06).
- **Visibility**: never recorded. `visibility: String::new()` (swift.rs:113, 178, 206). JSON `vis=None` for `public`, `private` and `internal` alike (f3: `publicApi`, `privateDead`).
- **Attributes**: not recorded. The only tags written are `abstract` on protocol requirements, `synthetic` on registrar closures and, since WS20, `override` (`attrs::with_override_marker`, swift.rs:120, 270; test `override_modifier_is_recorded`, swift.rs:607). `@objc`, `@IBAction`, `@main`, `@Test`, `@MainActor`, `@_cdecl` are all invisible (f3: `VC.tapped`, `VC.pressed`, `MainApp.main` all `attrs=`; 0.13.3 fixture `lang-docs/swift/f2`: `Ext.customHook[override]`, `VC.tapped` with no `@objc`).
- **Signature hint**: `extract_signature` of the node text (swift.rs:112, 177, 205). This is the text the resolver reads for parameter types and return types.

Not supported:

- **`deinit`**: no node. Calls inside it have no enclosing callable (f1: `cleanup` at L20 → `no-enclosing-callable`).
- **Computed properties and accessors** (`var x: T { … }`, `get`/`set`, `willSet`/`didSet`, `lazy var … = { … }()`): no node by default. Calls inside them → `no-enclosing-callable` (f1 L16/L17; f8 L14/L15; 0.13.3 fixture `lang-docs/swift/f2`). Under `--property-edges` a computed property becomes a callable (`cgg_lang::property_reads`, CHANGELOG 0.13.0).
  - This is why SwiftUI `var body: some View` has no callable (rules.rs `swiftui` gap).
- **Subscripts** `subscript(i: Int) -> Int { … }`: no node, in classes or in protocols (f1, f8 L21 `lookup` → `no-enclosing-callable`; f12).
- **Protocol property and subscript requirements** (`var v: Int { get }`): not extracted (f12).
- **Closures**: never a node, except a closure passed to a registrar (`Lambda.run { … }`, Socket.IO `socket.on("ev") { … }`), which becomes a `handler_at_<line>` callable tagged `synthetic` (§10). Since 0.16.0 `-t json` marks such a node `synthetic_kind: "closure"` (every minted closure, `graph.rs`). A call inside a closure is attributed to the enclosing function (f1 L72: `{ (x: Int) in topLevel() }` → `topLevel -> topLevel`; f4 L66: `value { request() }` → `passes -> request`).
- **Top-level code** (`main.swift` statements): no synthetic module callable. Calls there → `no-enclosing-callable` (f8 L2-4). They do root their target by name in dead-code (§12).
- **Macro declarations** (Swift 5.9 `macro`), `typealias`, enum `case` constructors: not extracted.

## 03. Call-site forms

Every `call_expression` is passed to `record_call` (swift.rs:233-287). The callee is `child(0)`. Only three callee shapes are recorded, and anything else returns with nothing (swift.rs:274).

Supported:

- **Bare call** `greet("x")` (`simple_identifier`) → `RefRecord{name, receiver_hint: ""}` (swift.rs:239). Test `call_expressions` (swift.rs:670).
- **Member call** `obj.run()`, `self.honk()`, `Self.factory()`, `super.draw()`, `Engine.shared()` (`navigation_expression`):
  - `name` is the `navigation_suffix` identifier;
  - `receiver_hint` is the target text after `receiver::peel` (swift.rs:240-267).
  - f4: `self.honk()` → `Car.honk` high; `Self.factory()` → `Car.factory` high. f1: `super.draw()` → `Base.draw`.
- **Chained calls** `s.makeIt().area()`: each `call_expression` is recorded, and the inner call becomes the outer receiver text. f1 L90 bound both `Square.makeIt` and `Square.area`, at medium.
- **Peeled receivers** (`crate::receiver::peel("swift", …)`, swift.rs:247), giving a typed receiver (`RefRecord::typed_receiver`, swift.rs:284):
  - `(o as! Foo).m()` and `(o as? Foo).m()` → type `Foo` (`as_expression` `name` field, receiver.rs:179-184). f1 L77: `(s as Base).draw()` → `Base.draw` high.
  - `Foo(…).m()` → type `Foo`, because Swift constructs by call (receiver.rs:46-51).
  - `(x).m()`: Swift spells parentheses as a one-element `tuple_expression` (receiver.rs:63-64).
  - `x!.m()`: `postfix_expression` with a `bang` operation (receiver.rs:75-86).
  - `try`/`await`: `try_expression` and `await_expression` (receiver.rs:65-67).
- **Static call on a generic type** `Wrap<Int>.s()`: repaired from the comparison misparse into `("s", "Wrap")` (swift.rs:268-273, 297-329). f1 L83 → `Wrap.s` high.
- **Trailing-closure calls** `value { … }`, `Task { … }`, `DispatchQueue.main.async { … }`: recorded as calls of the callee. f4 L66: `passes -> value` high. The closure body is walked as part of the caller.
- **Optional-chained receiver on a name** `sh?.area()`, `s?.area()`, `w?.start()`: recorded with the variable as receiver (f1 L3, L85; f4 L59).

Partially supported or not supported:

- **Constructor calls** `Square(side: 3)`, `Engine()`: recorded as a bare call named after the type. Since WS21 Swift is in `constructor_names` (`init`, cross_file.rs:406), so step 6 binds the call to `<Type>.init` at **medium** (by name), narrowed by argument labels. A type with no explicit `init` is recorded as `class-without-explicit-init`. 0.13.3 fixture `lang-docs/swift/f1`: `Square(side: 3)` binds the `init(side:)` overload only, medium; `Engine()` (no `init`) is `class-without-explicit-init`.
  - `Engine.Inner()` → `name: Inner, receiver: Engine`, `no-candidate-in-file` (f4 L44).
  - `Widget.init().render()`: receiver text `Widget.init()`, untyped (f8 L12).
- **Implicit member calls** `.shared()` / `.make()`: **not recorded**. A `prefix_expression` callee that is not the generic misparse returns `None` (swift.rs:269-273). Test `comparisons_and_implicit_members_are_not_generic_calls` asserts `.make()` yields no reference. f4 `implicitMember()` has no out-edge.
- **Optional-chained cast receiver** `(any as? Motor)?.start()`: the receiver was recorded as the literal text `(`, unresolved `candidates-in-other-files` (f4 L55).
- **Operators** `a == b`, `a + b` and **subscript use** `a["k"]`: no reference is recorded, so the `Widget.==` and subscript bodies are unreachable (f8 `ops` has no out-edges).
- **Function values and method references** (WS26): under `--reference-edges` or `--dead-code`, `#selector(name)`, call arguments, property, local and assignment values and returns are `value_ref` sites, bare or through `self`, a type or a variable (`capture_value_positions`, swift.rs:144-156). Key paths and implicit members are not; a name a local binds is dropped through the Swift locals, and a type property through `FileFacts::data_members`; an `x.m` value through an untyped variable binds only through its type. 0.13.3 fixtures: `[1].map(transform)` gives `refs -> transform [high reference]` (`lang-docs/swift/f1`), and `#selector(tapped)` gives `VC.wire -> VC.tapped [high reference]` (`lang-docs/swift/f2`).
- **Member-read aliases**: `let f = m.stop; f()` is rewritten to `m.stop()` (`cgg_lang::member_aliases`). 0.13.3 fixture `lang-docs/swift/f1`: with `m: Motor`, `f()` binds `Motor.stop` at high.
- **`NSSelectorFromString("…")`**: not a reference (no Swift case; only Objective-C reads it).
- **Registrar arguments** (WS24): a closure passed to a registrar (`aws-lambda` `Lambda.run`, receiver-qualified; `socket-io` `on`/`once`, since 0.15.1) becomes a `handler_at_<line>` callable entered by the rule (swift.rs:397-414). Records carry `name_arg` and the keyword `slot` (0.14.0). 0.13.3 fixture `lang-docs/swift/f3`: `Lambda.run { … work() }` gives `<framework-entry>::network::aws-lambda::handler_at_3 -> handler_at_3 -> work`; 0.15.1 fixture: `socket.on("chat") { data, ack in work() }` gives `handler_at_4` (synthetic), an entry `<framework-entry>::network::socket-io::on("chat")` and `handler_at_4 → work` high.
- **Arity and argument labels** (WS28): every call records `RefRecord::arity` (`call_arity`, swift.rs:433; trailing closures count) and `RefRecord::arg_labels` (`call_labels`, swift.rs:455). See §06.
- **`paren_less`, `implicit_receiver`, `path_receiver`, `invocant`, `arg_type`, `not_def`**: never set by the Swift plugin.

## 04. Imports & module resolution

- **`import Module`** → `ImportRecord{kind: "import", path, alias: ""}`. The path is the text of the first `identifier` child (swift.rs:215-231). Test `import_captured` (swift.rs:663).
- **`@testable import MyLib`**: recorded the same way as a plain import (f4; no distinct handling in swift.rs).
- **`import struct Alamofire.Session` / `import class UIKit.UIView`**: the path is the dotted text (`Alamofire.Session`). The kind keyword is dropped. In f4 the audit's `unresolved_by_module` attributed `request` to module `Alamofire.Session`.
- **Alias handling in the resolver**: Swift is in the plain `import` branch with Python, Go, JS/TS, Zig, R and Perl (cross_file.rs:1833-1889).
  - A dotted path binds its first segment and targets the full path.
  - A bare `Foundation` binds and targets itself.
  - Swift has no `import X as Y`, so `alias` is always empty.
- **Module-qualified call** `Helpers.util()`: step 2 rebuilds `Helpers.util`. No Swift QN carries a module (§02), so that lookup cannot match. In f13 the site stayed unresolved (`receiver_hint: Helpers`, `candidates-in-other-files`, 2).
- **Bare call narrowed by import directory**: `import Helpers` + `util()` bound to `Sources/Helpers/H.swift`'s `util`, not `Sources/Other/O.swift`'s, at medium.
  - Mechanism: the import's lowercased path fragment matches the directory (step 1c `module_files` / `path_fragments`, cross_file.rs:2372-2417).
  - Fixture f13.
- **Cross-file bare calls need an import** (still so in 0.13.3: fixture `lang-docs/swift/f1`, an import-less `b.swift` calling `transform(1)` is `candidates-in-other-files`). Swift has no explicit intra-module imports, but the step 1d global fallback runs only when the calling file has at least one import (`has_imports`, cross_file.rs:7103-7108) **and** the name has at most 3 candidates (cross_file.rs:7113).
  - f2: `b.swift` (no imports) calling `helper()` from `a.swift` → **unresolved** `candidates-in-other-files`.
  - f2: `c.swift` (with `import Foundation`) calling `other()` → bound, medium.
  - f1: `crossCaller()` → `topLevel` unresolved, because `b.swift` has no import.
- **`FileFacts::packages`**: never written by the Swift plugin. There is no module or target record.
- **Manifest reading**: none. `Package.swift` is not read through `plugins/manifest.rs`; SwiftPM targets and products are unknown (f13).
- **External-module refusal (`heads.rs`)**: Swift is not in `external_head`'s language list (heads.rs:795). No call is filed as `external-module` before name matching. In practice:
  - `AF.request("x")` and `Alamofire.request("y")` were **not** name-matched onto the workspace `Api.request`. The capitalised receiver is treated as a type owner that does not exist, and the sites end as `candidates-in-other-files` (f5).
  - The audit's `unresolved_by_module` still groups them under `Alamofire` (f5) and `Alamofire.Session` (f4).
- **`not-in-imported-module` (`modules.rs`)**: not applicable. `modules.rs:190` covers only JS/TS/Python/Go/Lua.
- **`libscope.rs`**: no Swift branch.
- **Scoped imports** (0.16.1): not applicable; `SCOPED_IMPORTS_NA` in `crates/cgg/tests/scoped_imports.rs` gives "imports are file-level only".
- **Module or target visibility** (`internal` vs `public` across targets): not modelled. Listed as "Not covered (WS14): … Swift module/target visibility" (CHANGELOG.md:1351).

## 05. Type inference & receiver typing

Swift appears in the type-hint tally list (type_hints.rs:341-355). The plugin writes `local_types` for stored properties (`self.<field>`, through `plugins::record_member_fields`, 0.15.1) and, since 0.17.1, for `let x: T`, `let x = T(…)` and `T.init(…)` locals of the calling function; no `class_fields`, `scoped_types` or `type_spans`, so other typing comes only from signature text and receiver shapes.

Supported:

- **Parameter annotations** `func f(m: Motor) { m.start() }`: Strategy 1 types the receiver from the enclosing def's signature (type_hints.rs:684-698, via `collect_param_types`). f4 L51: `m.start()` → `Motor.start` high.
  - **Nullability is stripped through `cgg_core::declared_type`**: `Foo?`, `Foo!` and `Optional<Foo>` all read as `Foo`.
    - Tests `optional_and_nullable_parameters_are_their_type` (type_hints.rs:5746, Swift case at 3430) and `nullable_markers_are_removed` / `maybe_wrappers_are_their_argument_and_containers_are_not` (annotation.rs:208, 208; Swift at 168-169, 221).
    - f1 L3: `sh: Shape?` and `sh?.area()` → `Shape.area` high.
  - `MAYBE_TYPE_WRAPPERS` swift = `Optional`, `ImplicitlyUnwrappedOptional` (stdlib.rs:119).
- **Return-type text**: `extract_return_type("swift", "func f() -> Foo?") == Some("Foo")` (test `optional_return_types_are_their_type`, type_hints.rs:5824/3494). This text feeds `build_return_type_map`, but see the gaps below.
- **Casts and constructions as receivers** (`typed_receiver`):
  - `(s as Base).draw()` → `Base.draw` high (f1 L77).
  - `Foo(…).m()` is typed `Foo` (receiver.rs:46-51). f1 b.swift L7 `Square(side: 1).cleanup()` bound `Square.cleanup` at medium.
- **`self.m()` / `Self.m()`**: skipped by propagation (type_hints.rs:561-568) and bound intra-file to the caller's type (f4 L25, L27).
- **Stored properties** (0.15.1): `var eng: Engine`; `eng.start()` and `self.engine.start()` bind `Engine.start` high, even with a competing `Other.start` (`record_member_fields`, `bare_name_reaches_field`: a bare name reads the field when no local or parameter of the calling method binds it).
- **Variable named like a type**: `find_constructor_assignments` (type_hints.rs:3801) maps a receiver whose name equals a workspace type lowercased (`engine` → `Engine`).
  - f4 L22: `engine.start()` → `Engine.start` high.
  - This is a naming heuristic, not field typing. See the false-`high` gap below.

Not supported (fixture evidence; each re-checked in 0.13.3 fixture `lang-docs/swift/f1` unless noted):

- ~~Local annotations~~ and ~~local constructions~~: typed since 0.17.1 (`let x: T`, `let x = T(…)`, `let x = T.init(…)`, read from the calling function's scope). fixture `target/scratch/fx0171docs/swift`: `let e: Engine = …; e.start()`, `var x = Engine(); x.stop()` and `let w = Engine.init(); w.stop()` bind `Engine`'s member `high` with a competing `Motor`. Through 0.17.0 they fanned out at medium (f4 L34, L36).
- **Local from a static or instance return type** `let y = Engine.shared(); y.start()` and `let z = y.clone()`: untyped, medium fan-out (f4 L38, L40; still so in 0.17.1, fixture `target/scratch/fx0171docs/swift`: `y.start()` → `Engine.start` + `Motor.start` medium, `candidates`). f5: `let x = make()` (returns `Int`), then `x.go()` → `fanout-cap-exceeded` 6.
- **`if let` / `guard let` bindings** `if let o = Optional(m) { o.start() }`: untyped (f4 L41, L43).
- **Closure parameters** `arr.forEach { (e: Engine) in e.stop() }`: untyped, medium fan-out (f4 L50). `$0.start()` → unresolved `candidates-in-other-files` (f4 L49). Swift is not in `closure_types.rs` and is not in `CALLBACK_TYPE_CONSTRUCTORS` (stdlib.rs:728).
- **Aliases** `let k = m; k.stop()`: untyped (f4 L53). `typealias W = Widget` with `x: W` → `x.render()` unresolved (f8 L28).
- **Top types**: `x: AnyObject` → the receiver is typed `AnyObject`, and the call is booked as **stdlib** `<stdlib>::AnyObject::go` (f5 with `--include-stdlib`). Swift has no `TOP_TYPES` entry (stdlib.rs:903).
- **Implicit receivers or weak types**: never set (`implicit_receiver` / `weak_receiver_type` are not written by swift.rs).
- **Member-read aliases** are typed like any receiver (§03).

## 06. Inheritance, dispatch & overloading

- **Supertypes and conformances** are recorded per method in `DefRecord::base_types` (swift.rs:73, 180, 333-350), for classes, structs, enums, protocols and extensions (`extension Foo: P`).
  - `FileFacts::classes` is **not** written.
  - The CHANGELOG notes "Swift and Dart record supertypes" (CHANGELOG.md:656).
  - The comment in cross_file.rs:4926-4928 ("Swift, Objective-C, whose plugins record no base types") and the `aws-lambda` swift gap text ("Swift also records no supertypes", rules.rs:4622) are **stale** on this point.
- **Inherited member through a typed receiver** works through `resolve_via_bases`:
  - `m: Mid` (with `Mid: Base`), then `m.inherited()` → `Base.inherited` high.
  - `l: Leaf` (`Leaf: Mid: Base`), then `l.inherited()` → high (f7).
- **Type with no methods loses its bases**: `class Empty: Base {}` and `e.inherited()` → unresolved `candidates-in-other-files` (f7; still so in 0.13.3 fixture `lang-docs/swift/f2`). The bases ride only on method and `init` records.
  - The same applies to a conformer with no own body: f4 `struct R1: Runner {}` and `r.run()` / `r.prep()` → unresolved, so the protocol-extension default implementation is not reached.
- **`super.m()`**: `super.over()` in `Mid.over` → `Base.over` high (f7). In f1, `super.draw()` → `Base.draw` medium (the class also conforms to `Shape: Base`).
  - When the base is outside the tree: `super-base-out-of-graph` (f1 `super.init()`; f3 `super.viewDidLoad()`, `super.setUp()`).
  - Swift is not in the list of languages that record every class (Python/Kotlin/Java/C#). The refusal is reached here because every candidate is excluded.
- **Bare calls to inherited members**:
  - `inherited()` in `Leaf.leafOnly` → `Base.inherited` high, intra-file (f7).
  - `over()` where `Base.over` and `Mid.over` both exist in the file → **`ambiguous-in-file`** (f7). There is no nearest-override choice: Swift is not in `member_of_calling_class`, and cross_file.rs:610 lists Swift as "unchanged".
- **Protocol (interface) dispatch**:
  - A call typed to a protocol binds to the `abstract` requirement: `useGreeter(g: Greeter) { g.greet() }` → `Greeter.greet` high (f3); `useP(x: P) { x.p() }` → `P.p` high (f12).
  - Under `--dynamic-dispatch` (and `--dead-code`), `inheritance_fanout` adds `Greeter.greet -> English.greet / French.greet` and `Base.over -> Mid.over` as `low dynamic dispatch:inheritance` (f3, f7). Swift is in `INHERITANCE_LANGS` (dispatch.rs:143-158).
  - Since 0.16.1 a pair whose parameter counts cannot meet is dropped (`ARITY_OVERRIDE_LANGS`, dispatch.rs): fixture `docs-fx/c/swift/inh` (0.17.0) gives `Shape.draw -> Circle.draw` but nothing for `size(x:)` / `size(x:y:)`. Classes stay keyed by bare name (`class_scope.rs` "bare" space: one module per build target, which the tree does not record), so same-named types in two directories still share overrides: fixture `inh2`, `A/a.swift` and `B/b.swift` each declare `Shape`, and both `Shape.draw`s link to `A`'s `Circle.draw`.
  - Static requirements were not fanned out: `P.s -> Outer.s` was absent (f12).
- **Abstract declarations yield to concrete ones**:
  - Duck-typed fan-out drops `abstract` stubs when a concrete candidate survives (cross_file.rs:1279-1286).
  - In-file bare calls prefer a concrete candidate (intra_file.rs:578-589; test `a_bodiless_declaration_yields_to_a_concrete_same_file_candidate`, intra_file.rs:2133).
  - f1 L62: `s.area()` → only `Square.area`, not `Shape.area`.
- **Overloads**:
  - In-file, a same-QN set is one callee (`binds_same_name_set`, intra_file.rs:1212) and every overload is bound at medium (f6 c.swift: `Same.use -> Same.f` ×2; f8 `setup -> platform` ×2).
  - Untyped cross-file fan-out also binds all of them (f1 L80-81: `Square.overloaded` ×2 per site).
  - **Arity and label narrowing** (WS28): Swift is in `OVERLOAD_ARITY_LANGS`; overloads whose parameter list cannot take the count are dropped, and same-count overloads are narrowed by argument label (`type_hints::swift_accepts_labels`: defaults skipped, a variadic takes the unlabeled arguments after it, a trailing closure the next parameter it must fill). A typed lookup reads the whole set even when the count is unknown, and a single survivor is `high`. 0.13.3 fixture `lang-docs/swift/f1`: with `s: Square`, `s.f(a: 1)` and `s.f(b: 2)` each bind their own overload, and `s.g(1)` and `s.g(1, 2)` theirs, all high.
  - The 0.11.0 bug where a cross-file typed lookup kept only the last-declared overload (f5, f6) is fixed (WS23/WS28): in 0.13.3 fixture `lang-docs/swift/f4`, `o.f(1)` and `o.f(1, 2)` from another file each bind their own overload at high.
- **Extension methods**: members of `extension T` are ordinary members of `T` (§02). There is no extension-specific step (C#-style step 4d and Kotlin step 0b are not Swift).
  - `3.doubled()` with `extension Int { func doubled() }` in the same file → unresolved `candidates-in-other-files` (f1 L88): a literal receiver is not typed.
- **Mixins and protocol extensions**: a protocol extension's methods are owned by the protocol (`Runner.run`, `Runner.prep`). They are reachable only through a receiver typed as the protocol, or by duck fan-out, never through a conformer type (f4).
- **Class hierarchy for dead-code** (`ClassHierarchy::build(facts)`) reads the method `base_types`. Inheritance fan-out therefore works for types that declare at least one method.

## 07. Scoping & shadowing

- **`FileFacts::locals`** is collected by `cgg-lang/src/locals.rs` with `SWIFT_SPEC` (locals.rs:264-282, dispatched at 387). It covers:
  - Binders:
    - `parameter`, `lambda_parameter` (Param);
    - `pattern` → `bound_identifier`, in scope after the `property_declaration` (Decl);
    - `if_statement` bound identifiers, scoped from the `{` (Own);
    - `guard_statement` bindings (Decl).
  - Function scopes: `function_declaration`, `lambda_literal`, `init_declaration`, `computed_property`.
  - Blocks: `statements`, `for_statement`.
  - Test `dart_ocaml_lua_python_rust_kotlin_swift_scala_zig` (locals.rs:3975; Swift case at 892-897: `a`, `k`, `it` bound; `f`, `xs` not).
- **`shadowed-by-local`**: `let start = { … }; start()` in a file with `Engine.start`/`Motor.start` → `shadowed-by-local`, with no edge (f4 L47).
- **Lexical narrowing of nested definitions**: Swift is `lexically_scoped` (intra_file.rs:145).
  - `func outerFn() { func inner() {}; inner() }` binds the nested `inner` (L7).
  - `other() { inner() }` binds the top-level `inner` (L9). Both high (f12).
  - CHANGELOG.md:577-581.
- **Positional shadowing** (a later same-scope binding shadows an earlier one): not applied. Positional shadowing is OCaml, F# and Lua only (CHANGELOG.md:580-581).
- **Conditional definitions**: no `DefRecord::conditional` for Swift. `#if` branches are both extracted and bound as an overload set at medium (f8).
- **Receiver head shadowing an import**: generic, via `locals.shadows_receiver_head`. It is moot for Swift because heads.rs does not run for it.

## 08. Macros, preprocessor & codegen

- **`#if` / `#elseif` / `#else`**: no preprocessing. The grammar parses every branch and the plugin extracts all of them (f8: both `platform` definitions; calls in both branches produce edges).
- **Swift macros** (`@freestanding`/`@attached`, `#expect(...)`, `#Preview { }`, `@Observable`): not expanded. No `macro:<name>` tagging and no `FileFacts::fn_macros` (swift.rs never writes them).
  - Calls inside a `#expect(...)` argument **are** recorded (matrix 08 fixtures `swift`, `swift2`: `NewTests.t → helper`, and `#expect(c.add(1, 2) == 3)` in an `@Test func` gives `adds → Calc.add`); a `macro` declaration is not a callable.
- **Property wrappers and result builders** (`@State`, `@ViewBuilder`): invisible (no attributes, §02).
- **Generated code tagging**: none.
- **`name_mentions`**: never written by the Swift plugin.
- **Generics**: generic declarations are ordinary nodes. Specializations do not create owners such as `Wrap<Int>`, because the type arguments are dropped (swift.rs:343, 297-329).

## 09. FFI & cross-language links

None of the `ffi::link_ffi` families covers Swift (ffi.rs:34: c-abi, pyo3, wasm-bindgen, napi, jni, pinvoke, kv-python). Every family keys on attributes, and Swift records none.

- **`@_cdecl("name")` exports**: not recognised. In f11, the C `swift_exported()` call bound to the C prototype; a C call to `swiftExported` stayed `no-candidate-in-file`.
- **Calling C or Rust from Swift** (bridging header or module map): `c_add(1, 2)` and `rust_ffi(3)` from Swift → `no-candidate-in-file`, with no FFI edge (f11).
- **Objective-C interop**: no direct link (`@objc`, selectors, `NSObject` subclasses called from `.m`). The only bridge is React Native's `RCT_EXTERN_METHOD`, which routes JS calls to the Swift method (below).
- **Descriptor links**: Protobuf rpc → Swift method is linked (low) when the owner or a declared base names the service (`Hello_GreeterProvider`; descriptor.rs:255-335). Fixture 0.15.1: `hello.Greeter.SayHello -> GreeterProvider.sayHello` descriptor low.

Client↔server links (0.15.1, `Via::Dispatch`, low):

- **React Native**: an ObjC `RCT_EXTERN_MODULE(SwiftMod, …)`/`RCT_EXTERN_METHOD(ping:…)` routes JS `NativeModules.SwiftMod.ping()` to the Swift `SwiftMod.ping` (`react-native`, plus an `ffi` entry). Fixture: `go@app.js -> SwiftMod.ping@SwiftMod.swift`.
- **Flutter method channels**: Swift `setMethodCallHandler` cases are served keys (bridges/flutter.rs test `objc_and_swift`).
- **Socket.IO** Swift client `emit`/`on` (test `channels_bridges.rs::socket_io_clients_in_mobile_languages_reach_the_server_and_back`).
- **HTTP**: URLSession and Alamofire requests reach `network` routes (`HTTP_CLIENTS`).
- **gRPC stubs**: `Hello_GreeterNIOClient(channel:)` calls reach the `.proto` rpc (fixture: `client -> hello.Greeter.SayHello` `dispatch`/`grpc` low). The same fixture also shows a by-name `client -> GreeterProvider.sayHello` `direct` medium edge from the stub call.
- **GraphQL**: Apollo iOS `XQuery()` (graphql_ops.rs:115).
- **Markup code-behind** (`plugins/markup.rs`): C# only. Storyboard and XIB `IBAction`/`IBOutlet` connections are not read.

## 10. Frameworks & entry points

All 22 framework rules whose `language` is `"swift"` (rules.rs; line numbers at 0.15.1). There are no multi-language rules: each `RuleSpec` has a single `language`.

| rule id | kind | detect (imports) | trigger | line | status |
| --- | --- | --- | --- | --- | --- |
| `aws-lambda` | network | `AWSLambdaRuntime`, `AWSLambdaEvents` | `methods: ["handle"]`; `registrars: ["Lambda.run"]`; `node: true` | rules.rs:10377 | **works**: f9 minted `<framework-entry>::network::aws-lambda::H.handle`, and integration test `aws-lambda/swift`. Since WS24 a closure handed to `Lambda.run` is bound too (0.13.3 fixture `lang-docs/swift/f3`, §03); `MainActor.run { … }` mints nothing. The gap text no longer claims Swift records no supertypes. |
| `uikit-lifecycle` | lifecycle | `UIKit`, `AppKit`, `Cocoa`, `WatchKit` | `methods`: 26 names (`viewDidLoad`, `loadView`, `viewWillAppear`, …, `layoutSubviews`, `touchesBegan`, `awakeWithContext`); `node: false` (root marks only) | rules.rs:10864 | works. The match is by method name in any type of a file importing UIKit/…, so f9 `class NotAVC` with no base still had `viewDidLoad` and `layoutSubviews` rooted (`uikit-lifecycle:base-type`). |
| `uikit-appdelegate` | lifecycle | same | `methods`: `application`, `applicationDidFinishLaunching`, … `didDiscardSceneSessions` (19 names); `node: false` | rules.rs:10908 | works (f9: `AppDelegate.application`, `AppDelegate.applicationWillTerminate` rooted). |
| `cocoa-delegate` | lifecycle | `Foundation`, `UIKit`, `AppKit`, `Cocoa`, `WatchKit`, `WebKit` | `methods`: `urlSession`, `tableView`, `collectionView`, …, `observeValue` (22 names); `node: false` | rules.rs:10945 | works (f3: `VC.tableView` rooted). Because it detects on `Foundation`, almost every Swift file triggers its "seen, no rules" coverage line (f1). |
| `swiftui` | lifecycle | `SwiftUI` | none, disclosed gap | rules.rs:10992 | gap: `var body` is a property, which is not extracted, and `@main` is invisible. Calls inside `body` are `no-enclosing-callable` and root their targets by name (f9: `greet` rooted as `toplevel:invocation`). |
| `xctest` | test | `XCTest` | `base_types: ["XCTestCase"]`, `methods: ["test*", "setUp", "tearDown", "setUpWithError", "tearDownWithError"]`; `node: true` | rules.rs:11009 | works (§11). Its `gap` text ("cgg has no entry rules for XCTest … no prefix matcher") is **stale**: the rule enumerates entries. |
| `swift-testing` | test | `Testing` | none, disclosed gap | rules.rs:11032 | gap: `@Test`/`@Suite` are attributes, which are not recorded (f3: `addition`, `S.t` reported). |
| `combine` | lifecycle | `Combine` | none, disclosed gap | rules.rs:11049 | gap: closure arguments and key paths are not recorded. |
| `vapor` | network | `Vapor` | `base_types`: `RouteCollection`, `AsyncMiddleware`, `Middleware`, `LifecycleHandler`; `methods`: `boot`, `respond`, `willBoot`, `didBoot`, …, `shutdown`; `node: true` | rules.rs:11066 | enumerates since 0.14.0 `RouteCollection.boot`, middleware `respond` and lifecycle handlers (fixture 0.15.1: `<framework-entry>::network::vapor::Ctl.boot -> Ctl.boot`; `Ctl.hello`, passed as `use: hello`, is live). Route closures and `app.get(…)` paths are not entries (gap; CHANGELOG 0.14.0 known gaps). |
| `socket-io` | network | `SocketIO` | `registrars`: `on`, `once` (need file evidence, `registrars_need_file_evidence`); `node: true` | rules.rs:6906 | works (0.15.1): a trailing closure becomes `handler_at_<line>` (§03). |
| `swift-nio` | lifecycle | `NIO`, `NIOCore`, `NIOPosix`, `NIOHTTP1`, … | `base_types`: `ChannelHandler`, `ChannelInboundHandler`, `ChannelOutboundHandler`, …; `methods`: `channelRead`, `channelActive`, …; `node: false` | rules.rs:10782 | works (0.15.1, #22): handler callbacks of conformers are root marks (fixture: `Echo.channelRead` rooted `swift-nio:base-type`; test `frameworks.rs::swift_nio_handler_callbacks_are_lifecycle_roots`). The pipeline's existential dispatch stays unresolved. |
| `swift-nio-defaults` | lifecycle | `NIO`, `NIOCore` | `methods`: `ChannelHandler.handlerAdded`, …; `node: false` | rules.rs:10844 | NIO's own `extension ChannelHandler` defaults, method-gated to `Sources/NIOCore/` (`method_paths_for`). |
| `swift-argument-parser` | cli | `ArgumentParser` | `base_types`: `ParsableCommand`, `AsyncParsableCommand`; `methods`: `run`, `validate`; `node: true` | rules.rs:11099 | works (fixture 0.15.1: `<framework-entry>::cli::swift-argument-parser::Cmd.run`). |
| `fluent` | lifecycle | `Fluent`, `FluentKit` | `base_types`: `Migration`, `AsyncMigration`, `ModelMiddleware`, …; `methods`: `prepare`, `revert`, `create`, …; `node: false` | rules.rs:11118 | root marks (0.14.0). |
| `vapor-commands` | cli | `Vapor`, `ConsoleKit` | `base_types`: `Command`, `AsyncCommand`, …; `methods`: `run`; `node: true` | rules.rs:11148 | 0.14.0. |
| `vapor-queues` | queue | `Queues`, … | `base_types`: `Job`, `AsyncJob`, `ScheduledJob`, …; `methods`: `dequeue`, `error`, `nextRetryIn`, `run`; `node: true` | rules.rs:11165 | 0.14.0. |
| `widgetkit` | lifecycle | `WidgetKit` | `base_types`: `TimelineProvider`, …; `methods`: `placeholder`, `getSnapshot`, `getTimeline`, …; `node: false` | rules.rs:11184 | root marks (0.14.0). |
| `appintents` | lifecycle | `AppIntents` | `base_types`: `AppIntent`, …; `methods`: `perform`, `entities`, …; `node: false` | rules.rs:11217 | root marks (0.14.0). |
| `apple-app-extension` | lifecycle | `UserNotifications`, `Social`, `SafariServices`, `Intents`, … | `base_types`: `UNNotificationServiceExtension`, …; `methods`: `didReceive`, …; `node: false` | rules.rs:11254 | root marks (0.14.0). |
| `appkit` | lifecycle | `AppKit`, `Cocoa` | `base_types`: `NSResponder`, `NSView`, …; `methods`: `mouseDown`, …; `node: false` | rules.rs:11300 | root marks (0.14.0). |
| `core-data` | lifecycle | `CoreData` | `base_types`: `NSManagedObject`, …; `methods`: `awakeFromInsert`, `willSave`, …; `node: false` | rules.rs:11395 | root marks (0.14.0). |
| `foundation-models` | tool | `FoundationModels`, `AnyLanguageModel`, `SwiftAgent` | `base_types`: `Tool`; `methods`: `call`; `node: true` | rules.rs:11437 | works (fixture 0.15.1: `<framework-entry>::tool::foundation-models::Weather -> Weather.call`). |

Helper tables:

- `member_sources_for`: none (rules.rs:27736).
- `signature_methods_for`: none (11835-11861; Java serialization only).
- `container_attributes_for`: none (11770-11795; Rust only).
- `markup_kinds_for`: none (11812-11819).
- `visibility_entries_for`: none (11686-11691; Solidity only).
- `self_module_markers_for`: none.
- `detect_calls_for`: Swift rules have `detect_calls: NONE`.
- **Per-file evidence**: Swift is in `FILE_SCOPED_EVIDENCE` (0.14.0): a bare registrar or base type counts only in a file carrying the rule's evidence.
- `method_paths_for` gates `swift-nio-defaults` to `Sources/NIOCore/`.
- **Registrar verbs**: `Lambda.run` (from `aws-lambda`), consulted through `ExtractCtx::is_registrar_context`, which admits a receiver-qualified registrar only through that receiver (swift.rs:397), and `on`/`once` (`socket-io`, file-evidence-gated). Registrar slots are recorded for Swift (0.14.0).

Entry nodes:

- Network or test rules with `node: true` mint `<framework-entry>` nodes (f9 aws-lambda; f3 xctest).
- Lifecycle rules with `node: false` only root-mark (f3/f9 `roots` with `framework:rule`).
- The README benchmark expects `cocoa-delegate,uikit-appdelegate,uikit-lifecycle` on swift-alamofire (`scripts/benchmark.sh:445`) and `~swift-testing` on app-ora-swifttesting (`scripts/benchmark.sh:311`). The corpus also holds Swift apps for the newer rows.

## 11. Test harness entries

- **XCTest** (`xctest` rule, kind test, rules.rs:11009):
  - **Base-type plus naming pattern**: a class whose bases include `XCTestCase` has its `test*` methods and the setup/teardown hooks entered from one harness node, `<framework-entry>::test::xctest` (f3: `AppTests.testGreet`, `AppTests.setUp`).
  - Works transitively: `class Deep: Checks` (`Checks: XCTestCase`) → `Deep.testTwo` entered (f14).
  - Works in a file not named `*Tests.swift` (f14 `Checks.swift`).
  - A `testLooksLike` method on a non-`XCTestCase` class in an XCTest-importing file was **not** entered (f9 `notest.swift`: reported dead).
  - `prefix*` patterns are case-sensitive (`test*`).
  - Not listed:
    - `override class func setUp/tearDown` is matched only by the name `setUp`/`tearDown`, so class-level and instance-level are not told apart;
    - `invokeTest`, `setUp() async throws` (matched by name), `measure { }` closures.
- **swift-testing** (`@Test`, `@Suite`): not enumerated, a disclosed gap (rules.rs:11032). In f3, `addition` and `S.t` appeared as medium dead-code findings under `--include-tests`.
- **Quick/Nimble** (`QuickSpec.spec()`, `describe`/`it` closures): no rule. Closure bodies are attributed to `spec()` (by §02/§03 mechanics); `spec` itself is unrooted. Unverified by fixture.
- **`TEST_CLASS_MEMBERS_ARE_ROOTS`**: Swift is deliberately excluded (rules.rs:27971: "Statically typed languages (Java, Swift) bind such calls and keep their unused helpers reportable"). f3: `AppTests.localHelper` (called) is reported only as `D004`; `AppTests.notATest` is reported.
- **Test-file gating**: test files are those named `*Tests.swift` / `*Test.swift` or under a test directory (§01). `PluginSignals::test_defs` is false, so there is no in-file `TestRole` tagging: `test_tagging: none` in the f3 capabilities.

## 12. Dead-code analysis

f3 capabilities row for swift:

```text
class: degraded, visibility: none, attributes: full, value_references: none, dispatch: none, exports: none, test_tagging: none, max_confidence: medium
```

- **Max confidence medium**:
  - `LanguageLacksVisibility`, `LanguageLacksAttributes` and `LanguageLacksDispatchModel` are pushed, and each caps at medium. Since WS26 `value_references` is `full` and `LanguageLacksValueReferences` no longer applies.
  - Every Swift finding is therefore at most `medium` (f3, f9: all findings medium; 0.13.3 fixtures `lang-docs/swift/f1`, `f2` likewise).
  - 0.13.3 capability row (fixture `lang-docs/swift/f1`): `class: degraded, visibility: none, attributes: none, value_references: full, dispatch: none, exports: none, test_tagging: none, max_confidence: medium`.
- **`attributes: full` was spurious in 0.11.0**: capability measurement counted the hardcoded `abstract` tag as attribute capture. Keyword markers and `abstract` no longer count (`caps.rs`, CLAUDE.md); 0.13.3 fixture `lang-docs/swift/f2`, with a protocol requirement and `override` methods, shows `attributes: none`.
- **`dispatch: none`** while inheritance fan-out does run for Swift: the measurement reads only `trait_impl_target` (caps.rs:137-139), which Swift never sets.
- **Roots**:
  - `builtin:main`: any callable named `main` (roots.rs:20). f3: `MainApp.main` rooted.
  - `builtin:lifecycle` (roots.rs:148-155): `viewDidLoad`, `viewWillAppear`, `applicationDidFinishLaunching` by name, in any file. Also `CONVENTIONAL_METHODS` (`describe`, `toString`, …, roots.rs:162-171), language-agnostic.
  - Framework rules and test harness (§10, §11).
  - `toplevel:invocation`: any callable whose simple name matches a call with no enclosing callable (roots.rs:552-611). For Swift this covers:
    - `main.swift` top-level statements;
    - **calls inside computed properties, accessors, `deinit`, subscripts and property initialisers** (f9: `greet` rooted from `var body`).
    - It matches by name across the whole language, so it can over-root.
- **Not rooted**:
  - `@objc` / `@IBAction` / `@IBOutlet` targets (f3: `VC.tapped`, `VC.pressed` reported); a `#selector` target now has an incoming reference (§03), but is not a root;
  - `Codable` hooks `encode(to:)` / `init(from:)` (f3: `Codec.encode` reported);
  - `@main` types (only a function literally named `main` is rooted);
  - `public`/`open` API: no visibility, no `exports` (f3: `publicApi` reported like `privateDead`);
  - operator functions (f1: `Square.+` reported);
  - functions passed as values were reported in 0.11.0 (f1: `transform`); since WS26 they have reference edges (§03);
  - extension methods called on literals (f1: `Int.doubled` reported);
  - `init`s are reached by `Type(...)` since WS21 (§03).
- **Confidence caps**:
  - `implements-external-contract`: fires since WS20, because `override` is recorded. 0.13.3 fixture `lang-docs/swift/f2`: `override func customHook()` in a `UIViewController` subclass carries it.
  - `macro-generated`: never fires (no `macro:` tags).
  - `reflection`: never fires (no dynuse).
- **Unresolved-doubt handling**: generic. A same-name unresolved site lowers a finding (evidence `NameMatchesUnresolvedSite`). Swift has many unresolved sites (constructors, untyped cross-file calls), so doubt is common.
- **Low root coverage**: the f1 run withheld 21 `reachable-only-from-dead-code` and 2 `dead-cycle` findings (root coverage below 25%), which is typical when Swift entry points are invisible.

## 13. Builtins & stdlib tables

- **`crates/cgg-core/src/stdlib/swift.txt`**: 249 lines. It is included at stdlib.rs:199 and registered at stdlib.rs:240.
  - It holds Swift and Foundation names: `print`, `map`, `compactMap`, `Array`, `Bundle`, `Calendar`, `Codable`, `AnyObject`, `Actor`, `AsyncStream`, …
  - Used for stdlib bucketing, and as a skip for the step 1d fallback (cross_file.rs:7110-7111).
  - f5: `print("hi")` → `<stdlib>::print` under `--include-stdlib`; `x: AnyObject` → `<stdlib>::AnyObject::go`.
  - `"abc".uppercased()` and `[1].map { $0 }` were booked as **external** (`<external>::"abc"::uppercased`, `<external>::[1]::map`). A literal receiver is not recognised as a stdlib type.
- **`MAYBE_TYPE_WRAPPERS`**: `("swift", ["Optional", "ImplicitlyUnwrappedOptional"])` (stdlib.rs:689).
- **No Swift entries** in `CAST_INTRINSICS` (stdlib.rs:35-45), `CONSTRUCTING_METHODS` (58), `UNION_TYPE_CONSTRUCTORS` (125), `NULL_TYPE_MEMBERS` (131-137), `CALLBACK_TYPE_CONSTRUCTORS` (143-147) or `TOP_TYPES` (151-155). Swift casts are syntax (`as`, `as?`, `as!`), handled by `receiver.rs` instead.
- **No `rust_types`-like wrapper table**: `Array<T>`, `Result<T, E>`, `Task<T>` and `@MainActor` wrappers are not seen through.
- **No implicit-package list** for the screen: there is no Swift counterpart of `SCALA_IMPLICIT_PACKAGES`. Swift's standard library is in `IMPLICIT_IMPORTS` for framework evidence only (0.14.0); `Swift.print` is still external.
- **`--include-stdlib` / `--include-external`**: these mint deduplicated exit nodes as for every language (f5 out2.json). External attribution is by receiver text rather than by import, because heads.rs does not run for Swift.

## 14. Confidence & certainty

Observed `high` paths for Swift:

- intra-file bare call with exactly one candidate (f1 `topLevel -> nested`, `generic`, `risky`);
- `self.m()`, `Self.m()` and intra-file static `Type.m()` (f4);
- intra-file `Wrap<Int>.s()` (f1 L83);
- parameter-typed receiver naming one class or protocol, cross-file (f1 `sh?.area()` → `Shape.area`; f3 `testGreet -> English.greet`). For f3's `English().greet()`, the receiver is a construction;
- cast receiver `(s as Base).draw()` (f1 L77);
- cross-file static `Square.make()` and construction `Square(side: 1).cleanup()` calls on a type declared in one file (0.15.1 fixture);
- `self.x.m()` / `x.m()` through a stored property with a declared type (0.15.1);
- inherited member through a typed receiver, and `super.m()` (f7).

Forced to `medium`:

- every duck-typed fan-out (untyped locals, such as one from a call's result, closures; f4); an annotated or constructed local is typed since 0.17.1;
- cross-file static and construction calls on a type whose members span several files (an `extension` elsewhere): Swift QNs carry no module, so owner uniqueness is per file (`unique_owner_names`); a type declared in one file binds `high`;
- overload sets with more than one survivor (f6);
- the step 1d by-name fallback (f2, f13).

**Wrong edge from the naming heuristic**: `let engine = Motor(); engine.start()` bound to **`Engine.start` at high** (f10 L6). `find_constructor_assignments` maps `engine` → `Engine` by name, and the actual local type is never read. In 0.13.3 (fixture `lang-docs/swift/f1`) the wrong edge remains but at **medium**. Fixed in 0.17.1: the constructed local's own type wins (fixture `target/scratch/fx0171docs/swift`: `let engine = Motor(); engine.start()` → `Motor.start` high only).

There is no `low` call edge for Swift except dispatch, entry and exit edges.

`uncertain` (0.17.0): a `medium`/`low` edge in `-t json` carries a cause; for Swift `overloads` (fixture `docs-fx/c/swift/unc`: `a.f(x: v)` over `f(x: Int)`/`f(x: String)`), `candidates` (`x.run()` on `let x = mk()` → `A.run`, `B.run`), and `name-only` (the step 1d fallback; `g`: `helperA()` from a file with `import Foundation`); `dynamic` and entry edges carry none.

Mermaid marks arrows with no `high` site with a leading `?` (f1: `N6 -->|?| N2` for `crossCaller -> Square.area`; `N6 --> N0` for the high `Shape.area`).

## 15. Dynamic use & reflection

- **dynuse** (`plugins/dynuse.rs`) covers Python, Java, C#, Ruby, PHP and Go, plus JS/TS module loads (per CLAUDE.md). Swift declares `dyn_uses: false` (default signals).
- **Not screened**: `perform(NSSelectorFromString("pressed"))`, `value(forKey:)`, `NSClassFromString`, `Mirror` reflection, `@dynamicMemberLookup`, `@dynamicCallable`: no screen, no cap (fixture 0.15.1: `VC.pressed` medium; `NSSelectorFromString` and `perform` land in the unattributed bucket).
- `#selector(m)`/`#selector(T.m)` is a value reference since 0.11.1 (§03) and roots `m` (fixture 0.15.1: `#selector(VC.tapped)` roots `tapped`).
- **Module load**: none. Swift has no runtime module loading in the tree-sitter view; `dlopen`/`Bundle.load` are not screened.

## 16. Known gaps & limitations

From code comments, `gap_for()` and the CHANGELOG:

- `gap_for("swiftui", "swift")`: no `body` callable, and `@main` is invisible (rules.rs:10992).
- `gap_for("swift-testing")`: no attributes, so `@Test`/`@Suite` are invisible (rules.rs:11032).
- `gap_for("combine")`: closures and key paths are not recorded (rules.rs:11049).
- `gap_for("vapor")`: trailing-closure and `use:` routes are not seen; `RouteCollection.boot`, middleware `respond` and lifecycle handlers are entries since 0.14.0 (rules.rs:11066; partly closed).
- `gap_for("aws-lambda","swift")`: the 0.13.3 text says cgg binds `handle` and the `Lambda.run` closure (rules.rs:10377); the stale "records no supertypes" clause is gone.
- `gap_for("xctest")`: the text says there are no entry rules, but the rule matches `XCTestCase` + `test*` (rules.rs:11009). The text is still stale in 0.15.1.
- CHANGELOG.md:455-460: bare-name scope is unchanged for Swift ("unrecorded base types make their bare-name scope a matter of types cgg does not have").
- CHANGELOG.md:1349-1352: "Swift module/target visibility" is not covered (WS14).
- CHANGELOG.md:751-754: "Kotlin/Scala/Swift/Dart function references (`::f`, `f _`)" were not covered (WS6); Swift function values are references since WS26.
- cross_file.rs:5750-5756 lists Swift among plugins that "record no base types". This is stale, but the behaviour it describes (no `member_of_calling_class`) is current.

Found while cataloguing (fixture evidence):

1. Fixed (WS21): `Foo(...)` binds `Foo.init` at medium; a type with no `init` is `class-without-explicit-init`.
2. **Cross-file bare calls fail in files without an `import`**, and for names with more than 3 definitions. They resolve only through the step 1d fallback. (f2, f1; 0.15.1: `helperInB()` with no `import` is `candidates-in-other-files`)
3. **No return-type, `if let`/`guard let` or closure-parameter typing.** Parameters, casts, constructions, stored properties (0.15.1) and annotated or constructed locals (0.17.1) type a receiver; a return-type local (`let x = mk()`) and `if let`/`guard let` bindings still fan out at medium. (f4, f10; fixture `target/scratch/fx0171docs/swift`)
4. ~~Wrong edge: a local whose name equals another type's lowercased name is typed as that type~~ (f10; `high` in 0.11.0, `medium` in 0.13.3; at 0.17.0 both `Engine.start` and `Motor.start` at `medium`, fixture `docs-fx/c/swift/g`): since 0.17.1 a constructed local is typed by its construction (`Motor.start` high, fixture `target/scratch/fx0171docs/swift`). The name heuristic still applies to a local with no recorded type.
5. Fixed (WS28): overloads narrow by arity and labels, and typed lookups read the whole set.
6. **Properties, accessors, observers, subscripts, `deinit`, closures and top-level code are not callables.** Their calls are `no-enclosing-callable` (computed properties are getter callables under `--property-edges`). (f1, f8)
7. **Not recorded**: implicit member calls (`.shared()`), operator and subscript uses, key paths, optional-chained casts (`(x as? T)?.m()` → receiver `(`). (f4, f8) Function values and `#selector` are references since WS26.
8. **No visibility and no attributes** (the `override` marker is recorded since WS20). Every dead-code finding is capped at medium. `@objc`/`@IBAction`/`@main`/`@Test` are invisible. (f3)
9. **Bases are carried only on method records.** A conformer or subclass with no methods (`class Empty: Base {}`, `struct R1: Runner {}`) loses its inheritance. (f4, f7)
10. **A bare call to a method overridden in the same file is `ambiguous-in-file`**, with no nearest-override rule (f7).
11. **`static func` requirements are not fanned out by `--dynamic-dispatch`** (f12). `class func` is not detected as static (f1).
12. **Module-qualified calls** `Module.f()` never bind: QNs carry no module (f13). `Package.swift` targets are not read.
13. **No external-module refusal (heads.rs)**, no `FileFacts::packages`, and no FFI (`@_cdecl`, C interop) (f5, f11).
14. **Literal receivers** (`3.doubled()`, `"abc".uppercased()`) are not typed and are misfiled as external (f1, f5).
15. **`#if` branches are all extracted** and bound as an overload set (f8).

Ignored tests: `grep -n '#\[ignore' crates/cgg-lang/src/plugins/swift.rs` finds none, and there are no Swift fixtures under `crates/cgg-lang/tests`. Swift coverage is limited to:

- the 7 inline tests in swift.rs;
- one `locals.rs` case;
- one intra_file test;
- 2 type_hints tests and 2 annotation tests;
- the `aws-lambda/swift` integration case;
- the `detect_prefixes.rs` import form.

## Summary scorecard

| section | support | one-line note |
| --- | --- | --- |
| 01. Detection & parsing | partial | `.swift` only; no shebang; `Wrap<Int>.s()` misparse repaired; no fallback re-parse |
| 02. Callables extracted | partial | funcs, methods, inits, operators, protocol requirements, extensions; no properties, accessors, subscripts, deinit, closures or top-level; no visibility or attributes |
| 03. Call-site forms | partial | bare, member, chained and trailing-closure calls; casts and parens peeled; constructions bind `init`; arity, labels, value refs, `#selector`, registrar closures (`Lambda.run`, Socket.IO `on`); implicit members, operators and subscripts not recorded |
| 04. Imports & module resolution | minimal | `import X` recorded; cross-file bare calls only by the ≤3-candidate fallback and only in files with an import; no packages, manifests or heads.rs refusal |
| 05. Type inference & receiver typing | partial | parameter annotations (with `?`/`!`/`Optional`), cast/construction receivers, stored properties (0.15.1), annotated and constructed locals (0.17.1); return-type locals and closures untyped |
| 06. Inheritance, dispatch & overloading | partial | bases on methods and inits; inherited and `super` through typed receivers; protocol dispatch fan-out (arity-pruned since 0.16.1, still keyed by bare name); arity and label narrowing; method-less types lose bases |
| 07. Scoping & shadowing | full | `SWIFT_SPEC` locals, shadowed-by-local and lexical nesting work; no positional shadowing (by design) |
| 08. Macros, preprocessor & codegen | none | `#if` branches all extracted; Swift macros and property wrappers invisible |
| 09. FFI & cross-language links | minimal | no `@_cdecl` or direct C/ObjC interop; protobuf rpc → provider (low); React Native, Flutter, Socket.IO, HTTP and gRPC client links (dispatch, low) |
| 10. Frameworks & entry points | partial | 22 rules: UIKit/AppKit/Cocoa lifecycles, XCTest, aws-lambda, Vapor (boot/middleware/commands/queues), Fluent, ArgumentParser, SwiftNIO, WidgetKit, App Intents, app extensions, Core Data, Foundation Models tools, Socket.IO; swiftui, swift-testing and combine are disclosed gaps |
| 11. Test harness entries | partial | XCTest by base type + `test*` (transitive); swift-testing and Quick not enumerated; no in-file test tagging |
| 12. Dead-code analysis | partial | max confidence medium; value refs full and `override` gives external-contract evidence; no visibility or attributes; `toplevel:invocation` covers property bodies |
| 13. Builtins & stdlib tables | partial | `swift.txt` (249 names) plus Optional wrappers; no cast, top-type or implicit-package tables; literals misfiled as external |
| 14. Confidence & certainty | partial | high for parameter/cast/self/intra-file/inherited, stored-property and narrowed overloads, and one-file types cross-file; types spread by `extension` medium; name heuristic gives a wrong medium edge |
| 15. Dynamic use & reflection | none | no dynuse for `NSSelectorFromString`, KVC or `NSClassFromString`; `#selector` is a value reference |
| 16. Known gaps & limitations | n/a | 15 cataloged gaps (3 fixed since 0.11.0, item 3 partly closed in 0.15.1); stale xctest gap text |
