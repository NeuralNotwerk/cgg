# zig

> 0.17.1 (`integrate/0171`, 2026-12-08): function-local `@import` binds of one name that disagree are no longer dropped; the innermost block binding the name at the call site is read (§04). Evidence: the `zig` rows of `crates/cgg/tests/scoped_imports.rs`.
>
> Re-checked against 0.17.0 (2026-12-08): an `@import` (or `@import(…).member`) bound inside a function applies only to that block (0.16.1), and `-t json` edges below `high` carry an `uncertain` cause (0.17.0). `file:line` citations were moved with the code through the 0.15.1→0.17.0 diff; ones marked as drifted before still may be.
>
> Re-checked against 0.15.1 (2026-12-04): `zig-httpz` and `zig-websocket` hook rules enumerate entries (§10), `weak_receiver_type` does not arise for Zig (§14), the README type-inference row is fixed and `@cInclude` headers reach the `--externals` inventory (§16). Revised 2026-11-25 against cgg 0.13.3: function values are now recorded as value references (WS26), `_test.zig` files are test files, the dead-code `refs` signal is observed, and `--externals` tables exist for Zig. `file:line` citations not otherwise revised date from the 0.11.0 audit and may have drifted.

The Zig plugin (`crates/cgg-lang/src/plugins/zig.rs`, 1,081 lines at 0.17.0, `ZigPlugin`, id `"zig"`) is a hand-written tree-sitter walker over the `tree-sitter-zig` crate (`Cargo.toml:103`, `tree-sitter-zig = "1.1"`, bound as `tree_sitter_zig::LANGUAGE`, zig.rs:18-20; nothing is vendored). It extracts every named `function_declaration` as a `DefVariant::FreeFunction` whose qualified name is the bare function name (zig.rs:158-210), records every `call_expression` as a `RefRecord` split on the last `.` (zig.rs:245-266), turns `@import("x")` into `ImportRecord { kind: "import" }` with the bound name as alias (zig.rs:267-305), records file-level member aliases (`alias`, `import-member`, zig.rs:607-655), records container spans (`FileFacts::type_spans`, with container-level `decls`) and `@This()` aliases (zig.rs:211-225, 335-425), and types function locals from what is written or what a same-file function returns (`local_types`, zig.rs:431-604). A `build.zig` additionally yields `zig-module` import records from `addModule(...)` (zig.rs:42-49, `manifest.rs:88-134`). There is no `resolver_kind` method any more; Zig goes through the shared pipeline plus a dedicated Zig library-scope resolver in `crates/cgg-resolve/src/libscope.rs` (`build_zig` :1233, `zig_target` :1385, `resolve_zig` :1449, `zig_member_call` :1529, `zig_alias_call` :1574, `zig_generic_call` :1628, `zig_type` :1774, `zig_walk` :1836), called from `cross_file.rs:6535-6556` (WS14), plus Zig-only branches in `cross_file.rs` (alias follow :5777-5820, own-file bare-name guard :5974-5988, typed-receiver read-as-written fallback :2525) and `type_hints.rs` (scoped local lookup :419, param type peel `zig_peel_type` :2709, `untyped_receivers` :933). `ExtractCtx` is read only for `reference_sites` (zig.rs:39-46): when it is set (`--reference-edges`, or `--dead-code`), function values are recorded as `RefRecord::value_ref` sites (`ZigWalker::value`, zig.rs:399-444; §03). The plugin does not override `signals()` (default `PluginSignals::default()`), so it declares no visibility, attributes, exports, test defs or dyn uses; the dead-code value-reference signal is observed from the recorded sites (§12).

Fixtures used for this document live in `<scratch>/parity/zig/` (`p1/` general shapes, build.zig modules, tests, exports, dead code; `p2/` skips, parse errors, payloads, vtables, local structs; `p3/` typed receivers, an in-tree `lib/std/std.zig`, duck fan-out, shadowing; `p4/` same-named members of several containers in one file; `p5/` Zig/C FFI), run with `cgg 0.11.0` (`target/release/cgg`). `show.py` / `sites.py` there dump edges and per-site audit reasons.

## 01. Detection & parsing

- **Extension** `.zig` only (zig.rs:15-17). Fixture p1: every file `detected_via: extension:.zig`.
- **Shebangs**: none declared (`shebangs()` not overridden). Fixture `p2/script` (`#!/usr/bin/env zig run`, no extension) → `file_skipped … unknown-extension`.
- **Content detection**: none (no Zig entry in `crates/cgg-lang/src/detect.rs`; grep for `zig` there finds nothing).
- **Not detected**: `.zon` (ZON manifests, `build.zig.zon`) → fixture `p2/build.zig.zon` `file_skipped … unknown-extension`; `libscope.rs:1454` does accept a `.zon` *import spec* when resolving `@import("x.zon")` but such a file is never analysed, so the target is `Unknown`.
- **Grammar**: single grammar `tree_sitter_zig::LANGUAGE` (zig.rs:18-20); no `ts_language_for` override.
- **Re-parse / fallback**: none. A file with errors is extracted from the error-recovered tree; `parse_status: "error"` (`crates/cgg/src/lib.rs:460-461`). Fixture `p2/err.zig` (`fn broken( void { callMe(); } fn callMe() void {} fn ok() …`) → status `error`, callables `broken`, `ok` only: `callMe` was swallowed by recovery and both `callMe()` sites went to the external bucket.
- **Depth skip**: tree deeper than `MAX_TREE_DEPTH` (4000) → `SkipReason::TooDeep` (`crates/cgg/src/lib.rs:454-457`). Fixture `p2/deep.zig` (5000 nested parens) → `file_skipped {'kind': 'too-deep', 'detail': 4000}`.
- **Long-line skip**: `max_line_bytes()` not overridden → no `LongLine` cap.
- **Minified files**: any line > 2,000 bytes (`MINIFIED_LINE_BYTES`, `crates/cgg/src/lib.rs:162`) disables `locals::collect` (`crates/cgg/src/lib.rs:821-825`); extraction proceeds. Fixture `p2/min.zig` (one ~5 KB line, 600 calls) → analysed, `parse_status ok`, 600 external sites.
- **Build scripts**: a file named exactly `build.zig` is additionally scanned textually for `addModule("<name>", .{ … .root_source_file = b.path("<path>") … })` (zig.rs:45-49, `manifest.rs:93-134`); a computed (non-literal) root is skipped (`manifest.rs:88-92`). Unit test `import_names_and_build_modules` (zig.rs:1017).

## 02. Callables extracted

Every callable is a `function_declaration` with a `name` field → `DefRecord { simple_name: name, qualified_name: name, variant: FreeFunction, signature_hint: extract_signature(text), visibility: "", attributes: [] }` (zig.rs:158-203). Kind in output: `function` (fixture p1, all 30 nodes).

Supported:

- **File-level function** `fn add(a: i32, b: i32) i32 { … }`, `pub fn main() !void {}` → `add`, `main`. Unit test `functions_extracted` (zig.rs:978).
- **Methods of a named container** `pub const Counter = struct { pub fn inc(self: *Self) void {…} };` → callable `inc` with qn `inc` (no owner prefix). Membership is recorded separately: the container's span goes into `FileFacts::type_spans` (`TypeSpan { name: "Counter", … }`, zig.rs:335-360) and `build_zig` assigns each callable to the innermost span around it (`zig_members`, libscope.rs:1366-1384). Fixture p1 `lib.zig`: `init`, `inc`, `bump`.
- **Nested containers** `pub const Inner = struct { pub fn deep() void {} };` inside `Counter` → `deep`, span path `Counter.Inner` (zig.rs:344-348). Fixture p1 `Counter.Inner.deep()` → edge high.
- **Union / enum / opaque methods** (`CONTAINERS`, zig.rs:160): `const Shape = union(enum) { pub fn area(…) … }`, `const Color = enum { red, pub fn name(…) … }` → `area`, `name`. Fixture p1.
- **File-as-struct** (`const Self = @This(); x: u32, pub fn init() Self …` at file level): functions are file-level; the `@This()` alias is recorded in `this_aliases` with key `u32::MAX` (zig.rs:411). Fixture `p2/file_struct.zig` → `init`, `get`; `fs.get()` with `fs: *FS` (`FS = @import("file_struct.zig")`) → high.
- **Anonymous containers** (`return struct { pub fn push(…) … }` in a type function `fn List(comptime T: type) type`) → `push`, `init` callables, member of an unnamed span (zig.rs:211-224). Fixture p1 `List`, `init`, `push`.
- **Containers declared inside a function** (`const Local = struct { fn inner() void {} };`) → `inner` extracted, span recorded with an empty path (zig.rs:342-345). Fixture `p2/use.zig` `inner`; but calls to it do not resolve (§03).
- **Generic / comptime functions** `fn generic(comptime T: type, v: T) T` → ordinary callable. Fixture p2 `generic` (edge high).
- **`inline fn`, `export fn`, `pub fn … callconv(.c)`** → ordinary callables, no marker recorded. Fixture p1 `inl`, `c_entry`, `callc`.
- **`extern fn puts(...) c_int;`** (bodiless prototype) → extracted as a callable (it is a `function_declaration` with a name). Fixture p1 `puts`, fixture p5 `c_func` (and a same-file call binds to the prototype at `high`, §09).
- **Signature hint** is the declaration text up to the body (`extract_signature`), which `build_zig` reads for the return type (`zig_return_type`, libscope.rs:2451; test `zig_return_types_are_peeled` :2394) and to mark type functions (signature ending in `type`, libscope.rs:1341-1343).

Not supported / partial:

- **Qualified names carry no owner**: two containers in one file each with `helper`, plus a file-level `helper`, are four callables all named `helper` (fixture p4). Mermaid/JSON labels cannot tell them apart; only spans distinguish them.
- **`test "name" { … }` / `test { … }`** → no callable (`test_declaration` is not walked as a definition). Fixture p1: two test blocks, no nodes; calls inside are `no-enclosing-callable`. Also stated in the `zig-test` rule gap (`rules.rs:6636`).
- **`comptime { … }` blocks** → no callable; calls inside have no enclosing callable (fixture p1 `@export(&local, …)` line 74 region).
- **Function-typed constants / fields** (`const f = local;`, `write: *const fn (*anyopaque) void` vtable fields) → not callables. Fixture p1 `f`, p2 `VTable.write`.
- **Anonymous functions**: Zig has no lambdas; n/a.
- **No visibility** (`pub` is not recorded: `visibility: String::new()`, zig.rs:200), **no attributes** (`export`, `extern`, `inline`, `callconv` not recorded, zig.rs:201). Confirmed by the `zig-export` rule gap (`rules.rs:6653`) and fixture p1 (all empty).
- **Error-recovered regions** can lose definitions (fixture `p2/err.zig`, `callMe`).

## 03. Call-site forms

Every `call_expression` with a non-empty `function` text becomes one `RefRecord { name: text after last '.', receiver_hint: text before it }` (zig.rs:245-266). No arity, no `typed_receiver`, `path_receiver`, `value_ref`, `paren_less`, `arg_type` flags are set by the plugin.

Supported:

- **Bare call** `local();` → `local`, empty receiver; intra-file binds at high. Fixture p1 lines 25/34/35/44.
- **`defer f()` / `errdefer f()`** → ordinary calls. Fixture p1 lines 34-35 → `cleanup` high (twice).
- **Calls in `inline for`, `switch` prongs, `catch |err|` blocks** → recorded normally. Fixture p2 lines 46-48 → `target`, `brokenCall` high.
- **Module path call** `std.debug.print(…)`, `lib.libEntry(2)`, `mylib.libEntry(1)` → receiver `std.debug` / `lib` / `mylib`, resolved through `resolve_zig` (§04). Fixture p1 lines 13-14 high; fixture p3 `std.debug.print` → in-tree `lib/std/debug.zig:print` high.
- **Container-qualified call** `Counter.init()`, `Counter.Inner.deep()`, `Node.visit2(self)`, `A.helper()`, `Self.helper()` → resolved as a member of the named container (`zig_member_call`). Fixture p1 lines 15/21 high, p2 line 17 high, p4 lines 7-8/16 high.
- **Method call on a typed value** `c.inc()`, `x.inc()` → receiver rewritten to the type by type propagation then resolved as a container member (§05). Fixture p1 lines 16/18/20/37/39, p3 lines 10-11, 17 high.
- **Call on a call result / generic instantiation** `lib.List(u8).init()` → receiver `lib.List(u8)`; `resolve_zig` sees `(` and calls `zig_generic_call` (libscope.rs:1520-1522), which binds the member of the struct the type function returns at **medium** (`certain: false`, libscope.rs:1868-1871), or follows a plain function's declared return type at high (libscope.rs:1793-1829). Fixture p1 line 22: `init` medium, plus `List` itself high.
- **Calls written through an alias** `const helperAlias = util.helper; helperAlias(3)` → followed (cross_file.rs:6857-6900), high. Fixture p1 line 24.
- **Calls through a re-export** `pub const helper = @import("util.zig").helper; helper(x)` → medium. Fixture p1 `lib.zig:6` (`util.helper(x)` high, `helper(x)` medium).
- **Explicit type arguments**: Zig passes types as ordinary arguments (`generic(u8, 3)`), recorded as a plain call. Fixture p2 line 52 high.

Partial / not supported:

- **Field-chain receivers** `self.vtable.write(self.ptr)`, `obj.c.inc()`, `h.ctr.inc()`, `self.child.?.visit()` → no field typing; these fall to name matching (duck fan-out at medium when the name exists in the tree, e.g. p1 line 41 `obj.c.inc()` medium, p3 line 19 two medium edges) or the external bucket (p2 line 8 `write`, line 15 `visit`). Listed as not covered in CHANGELOG.md:705-706 ("Zig receivers that are field chains").
- **Payload captures** `if (o) |oo| oo.inc()` / `if (self.child) |c| c.visit()` → payload is recorded as a local (`locals.rs:373`) but not typed: p3 line 12 duck fan-out (2 medium edges), p2 line 14 external.
- **Pointer deref receiver** `self.*.visit2()` → receiver `self.*`, medium by name (p2 line 16).
- **Function pointers / parameters called** `cb()` (`cb: *const fn () void`), `target2()` → no callable of that name; external bucket (p1 line 50, p2 line 27). When a same-named function exists the parameter shadows it (`shadowed-by-local`, p3 line 7).
- **Function used as a value** (WS26, since 0.11.1): under `--reference-edges` or `--dead-code` a function named in a call argument, a `const`/`var` initializer, an assignment, a `return`, an initializer field value or a `.{…}` element (comptime vtables), bare, through `&`, or through `Self`, a type, an `@import` alias or a container-level declaration, is a `value_ref` site (zig.rs:399-444). A member through a local (`x.cb`) is a field read and is not recorded. Fixture `lang-docs/zig/a` (0.13.3, `--reference-edges`): `takes(local)` and `const f = local;` → `ref` edges to `local` at high; `takes(util.uf)` → `ref` edge to `util.zig:uf` at high (`cross-file:imports`). `cgg_resolve::value_refs::prune` keeps a Zig value only when it names a declaration of its own file or a file-level alias, or goes through `Self`, a type or an `@import` of a tree `.zig` file; a capitalized bare value is kept only when the file defines a function of that name, and a bare value never binds another file's function by name (CLAUDE.md; `value_refs.rs:236`, `cross_file.rs:7345-7370`). Calling through the local (`f()`) is still not followed (`shadowed-by-local`/external); `@call(.auto, local, .{})` and `@export(&local, …)` are builtin calls, not `call_expression`s.
- **Builtin calls** (`@call`, `@field(obj, "method")()`, `@cImport`) → `builtin_function` nodes are not `call_expression`s and are not recorded, except that `@field(obj, "method")()` is the callee of an outer `call_expression` whose whole text becomes the name: external site named `@field(obj, "method")` (p1 line 42).
- **`@cImport` members** `c.printf(…)` → external (p2 line 45).
- **Container declared inside a function** `Local.inner()` / `S.helper()` → external + `candidates-in-other-files` (p2 line 36, p4 line 31): the span has an empty path (zig.rs:342-345) so `zig_type` cannot name it.
- **Bare call of a same-named member inside its own container** `helper()` inside `struct A` when `B` and file scope also declare `helper` → `ambiguous-in-file`, no edge (fixture p4 lines 6, 15, 21, 32). Zig has no lexical narrowing entry (`intra_file.rs:120-136`).
- **Enum-literal value chain** `Color.red.name()` → external + `candidates-in-other-files` (p1 line 33).
- **Container-level calls** `pub const frame = Functions(@This()).frame;` → the `Functions(...)` call has no enclosing callable (p3 `types.zig:17`).
- **Arity**: not recorded (Zig is not in `OVERLOAD_ARITY_LANGS`, `type_hints.rs:2635`).
- **Registrar arguments**: none (no registrar capture; `registrar.rs` has no Zig entry).

## 04. Imports & module resolution

Import records produced (zig.rs, manifest.rs):

- **`const NAME = @import("x");`** → `ImportRecord { kind: "import", path: "x", alias: "NAME" }` (zig.rs:267-305). An `@import` not bound by a `variable_declaration` gets an empty alias. Unit tests `calls_and_imports` (:722), `import_names_and_build_modules` (:733).
- **`const NAME = @import("x.zig").a.b;`** (file-level or in a function) → `kind: "import-member", path: "x.zig#a.b"` (zig.rs:607-629, `import_member` :56-66). Test `import_names_and_build_modules`. Function-local form: zig.rs:236-241 (CHANGELOG.md:678).
- **`const NAME = a.b.c;`** at file level (plain dotted path, ≥2 segments) → `kind: "alias", path: "a.b.c"` (zig.rs:630-654). Test `a_member_alias_is_recorded` (zig.rs:990): `const n = link.items[0]` is not one.
- **`build.zig` `addModule("pkg", .{ .root_source_file = b.path("src/main.zig") })`** → `kind: "zig-module"` (manifest.rs:93-134).
- **Function-local imports are scoped** (0.16.1; since 0.17.1 function-local `@import` binds of one name that disagree are no longer dropped: `LibIndex::zig_bind` reads the innermost block binding the name at the call site, through `zig_walk`, `zig_type` and `zig_generic_call` for the caller's own file; the agreed-binding fallback for site-less lookups is unchanged; rows `zig` of `crates/cgg/tests/scoped_imports.rs`, including `x.sub.g()` through two different imports): an `@import` or `import-member` binding written inside a function carries its `block`'s span as `ImportRecord::scope` and binds only there (zig.rs:376-381, 824-828); a file-level one binds the file. Fixture (0.17.0, `b/zig/scoped`, the `scoped_imports.rs` row): `a` (`const x = @import("m.zig"); x.f()`) → `m.zig` `f` high, `b` (`@import("n.zig")`) → `n.zig` `f` high, no cross edges.

Resolution (`LibIndex`, libscope.rs):

- **Relative file import** `@import("util.zig")` / `.zon`: resolved against the importer's directory (`zig_target`, libscope.rs:1612). Fixture p1 `lib.libEntry` high.
- **Build-declared module** `@import("mylib")`: the nearest `build.zig` above the importer declaring it, else the single declaration (libscope.rs:1466-1489). Fixture p1 line 13 `mylib.libEntry(1)` → `lib.zig:libEntry` high. Test `zig_import_paths_and_build_modules` (cross_file.rs:17082).
- **Module rooted at a same-named file in a same-named directory** `@import("std")` → `lib/std/std.zig` (libscope.rs:1490-1504). Fixture p3: `std.debug.print` → `lib/std/debug.zig:print` high, `std.topStd()` high, `const assert = std.debug.assert; assert(true)` high.
- **External module**: a spec matching no file stem or directory name in the tree is `Target::External` (libscope.rs:1505) → the call is recorded in the external bucket under that module. Fixture p1 `ext.doThing()` with `ext = @import("zigextpkg")` → `unresolved_by_module` `zigextpkg`. An alias whose import base is not a tree package (`zig_packages`, cross_file.rs:1411-1423, :1524 adds build-module names) is external (cross_file.rs:6892-6899): `const assert = std.debug.assert` outside the Zig repo → stdlib/external, never a workspace `assert` (CHANGELOG.md:555-558; test `zig_alias_of_a_dependency_is_external_and_of_the_tree_is_followed`, cross_file.rs:16753). Fixture p1: `assert` → stdlib bucket.
- **Paths through several files** (`a.b.c.f()` through import → import → file) are walked by `zig_walk` (libscope.rs:2063), following `alias` and `import-member` bindings; **re-exports** `pub const checksum = @import("vsr/checksum.zig").checksum;` are followed up to `MAX_DEPTH` (libscope.rs:31). Test `zig_member_aliases_and_own_declarations` (cross_file.rs:16514).
- **Copies of a module** (two `Type.zig`) narrow through the import alias (test `module_alias_copies_need_evidence`, cross_file.rs:16059).
- **Bare names stay in the file**: a bare name the calling file declares is never bound to another file (cross_file.rs:7062-7076, FINDINGS R13), and a bare call to a function of another file with no import does not bind: fixture `p2/caller2.zig` `onlyHere()` → `candidates-in-other-files` (correct for Zig, where an un-imported name is not in scope).
- **`not-in-imported-module`-style refusal**: Zig uses `Scoped::Refused` (cross_file.rs:6550-6553) for a container that declares nothing of the name, or a type-function result with no such member (libscope.rs:1647-1660, 1779-1874).

Not supported / partial:

- **`FileFacts::packages`**: not populated (no package/namespace notion beyond files); workspace membership is file stems + directory names (`zig_names`, libscope.rs:1388-1399; `zig_packages`, cross_file.rs:1411-1423).
- **`heads.rs` (`WorkspaceVocab`/`FileHeads`)**: Zig not covered (grep finds no `zig`); the external refusal is done in `libscope.rs`/`cross_file.rs` instead.
- **Bare name in a file with imports**: the step-1d by-simple fallback still applies. Fixture (0.17.0, `b/zig/unc`): `main.zig` imports `m.zig` and `n.zig` (both declare `pub fn h`) and calls a bare `h()` → `h` in both files, medium `candidates`, although an un-imported bare name is not in scope in Zig.
- **`usingnamespace`** (`pub usingnamespace @import("x.zig");`) → recorded only as an unaliased `import` record; members brought in are not visible as bare names (fixture p2; no special handling in code).
- **`@import("builtin")` / `@import("root")`** → external (no in-tree file): `root.customHook()` → external (fixture p4 line 23).
- **`build.zig.zon` dependencies** are not read (only `addModule` in `build.zig`); `b.dependency("x").module("y")` is not followed (no code path).
- **`addModule` with a computed root** is skipped (manifest.rs:88-92); `b.createModule`/`addImport` are not read (only `addModule(` is scanned, manifest.rs:104).

## 05. Type inference & receiver typing

- **Parameter types**: generic `collect_param_types` (type_hints.rs:2404) reads `name: Type`; for Zig every type is peeled of `?`, `*`, `const`, `volatile` (`zig_peel_type`, type_hints.rs:2950-2963; applied at :427-431). Fixture p3: `x: *Counter` → `x.inc()` high; `g: *types.Gauge` → `g.inc()` high.
- **Locals are scoped**, not file-wide: Zig local types are looked up where the declaration is in scope, as Rust's (type_hints.rs:417-420; `LocalType.scope_byte` = end of the declaration, zig.rs:435).
- **Written local type** `var c: ?*const Surface = null;` → `Surface` (`peel_type`, zig.rs:131-150, 443-453). Unit test `locals_are_typed_from_returns_and_annotations` (zig.rs:1041).
- **Struct literal** `const d = Surface{ .id = 1 };` → `Surface` (zig.rs:480-485). Fixture p1 line 19-20 `c3.inc()` high.
- **Result of a same-file call** `self.active() orelse return`, `try self.me()`, `m()`, `T.init()` (peeling `try`, `catch`, `orelse`, zig.rs:456-477) → the one same-file function's peeled return type (`type_locals`, zig.rs:730), through `@This()` aliases (`type_from`, :519-537). Fixture p1 `v = maybe() orelse return; v.inc()` high; `w = try fallible(); w.inc()` high.
- **Result of another file's call** `const k = types.makeCounter();` → `local_types` `"types.makeCounter()"` (zig.rs:570-583), followed by the resolver through the callee's declared return type (`zig_generic_call`, libscope.rs:1855). Fixture p3 line 16-17 `k.inc()` high; fixture p1 `var c = Counter.init(); c.inc()` high.
- **Container types**: `zig_type` names a type through file bindings to another file, then a container span (nested names tried from the site's surrounding containers first, libscope.rs:1877-1937); `@This()` returns map to the surrounding container or file (libscope.rs:1799-1811). Test `zig_container_typed_receiver_reaches_its_member` (cross_file.rs:17152).
- **Container-level aliases** `pub const frame = Functions(@This()).frame;` / `const C = Common(Self)` are recorded in `TypeSpan::decls` (zig.rs:361-389, `facts.rs:739`) and followed (`zig_alias_call`, libscope.rs:1677-1729). Fixture p3: `w.frame()` (w: `*types.Widget`) → `Functions(...).frame` at medium; `self.frame()` inside `Widget` → high intra-file.
- **Typed receiver the lookup cannot follow** is retried as written (cross_file.rs:2717-2769), using `facts.untyped_receivers` recorded for cpp/zig (type_hints.rs:936-944).
- **Duck-typed fallback**: an untyped receiver (`anytype` parameter, payload capture, field chain) fans out by name, bounded by `--fanout-cap`. Fixture p3: `y.inc()` with `y: anytype` → 2 medium edges; `--fanout-cap 1` → `fanout-cap-exceeded {candidates: 2}` on lines 12, 13, 19, 22.

Not supported:

- Field types (`self.child`, `obj.c`), payload captures (`|v|`), `anytype`, `comptime T` parameters, slices/arrays element types, generic instantiations (`ArrayList(u8)` values: `list.append` → external, fixture p2 line 41) — `peel_type` returns `None` for anything not a plain name/path (zig.rs:128-150).
- **Casts / constructions**: no Zig entries in `CAST_INTRINSICS` / `CONSTRUCTING_METHODS` (stdlib.rs:35-65); `@as(T, x)`, `@ptrCast` receivers are untyped.
- `declared_type` tables (`MAYBE_TYPE_WRAPPERS`, `NULL_TYPE_MEMBERS`, `CALLBACK_TYPE_CONSTRUCTORS`, `TOP_TYPES`) have no Zig rows (stdlib.rs:104-160; grep finds no `zig`); Zig nullability is handled by `zig_peel_type` / `peel_type` instead.
- `closure_types.rs`, `receiver::peel`, `implicit_receiver`, `weak_receiver_type`: not used by the plugin (zig.rs imports none of them).

## 06. Inheritance, dispatch & overloading

- Not applicable in the class sense: Zig has no inheritance, interfaces, traits, `super`, extension methods or overloading. The plugin records no `ClassDecl`, no bases, no `trait_impl_target` (zig.rs writes none).
- **Interface-by-vtable pattern** (`self.vtable.write(self.ptr)`) is not modelled: field-chain receiver → external (fixture p2 line 8).
- **`usingnamespace` mixins**: not modelled (§04).
- Zig is not in `INHERITANCE_LANGS` (dispatch.rs:143), so `--dynamic-dispatch` / `inheritance_fanout` add nothing; fixture p1 with `--dynamic-dispatch` produced no `dyn` edges (`ref` edges from function values exist since WS26, §03).
- Not in `OVERLOAD_ARITY_LANGS` (type_hints.rs:2635); no arity recorded. Zig forbids overloading, so no gap.
- `member_of_calling_class`, `overrides_below`, `resolve_via_bases`: not reached for Zig (no class records).

## 07. Scoping & shadowing

- **`FileFacts::locals`**: `ZIG_SPEC` (locals.rs:368-378) — binders `parameter` (name field, `Scope::Param`), `variable_declaration` (`Scope::Decl`), `payload` captures (`|x|`); functions `function_declaration`; blocks `block`, `for_statement`, `while_statement`, `if_statement`. Test `a_zig_same_named_member_alias_is_not_a_binding` (locals.rs:3932) and the multi-language case table (locals.rs:907).
- **Shadowed-by-local**: a bare call through a parameter of a function name → `shadowed-by-local`. Fixture p3 `fn a(local: *const fn () void) void { local(); }` → `shadowed-by-local`.
- **Positional**: a local declared after the call does not shadow it (declaration in scope after its initializer). Fixture p2 `caller`: `target(); const target = 3;` → `target` high.
- **Same-named member alias is not a binding**: `const fatal = std.process.fatal;` in a function does not shadow (locals.rs:796-808, CHANGELOG.md:679).
- **Receiver head a local** is not an import (`shadows_receiver_head`, checked before `resolve_zig`, cross_file.rs:6536).
- **Own-file names first**: a bare name declared anywhere in the calling file is never bound to another file (cross_file.rs:7062-7076).

Not supported:

- **Lexical narrowing of nested definitions**: Zig is not in `lexically_scoped` (intra_file.rs:145), so a bare call inside a container is not narrowed to that container's member: fixture p4 → `ambiguous-in-file` for `helper()` in `A.run`, `B.run`, `top` and `outer`.
- **Conditional definitions** (`if (builtin.os.tag == .windows) struct {…} else struct {…}`, `comptime if`) → no `DefRecord::conditional`; both branches' functions are separate same-named callables (unverified beyond code reading: the plugin never sets `conditional`).
- Minified files lose locals (§01).

## 08. Macros, preprocessor & codegen

- Not applicable for macros/preprocessor: Zig has no macros or `#if`. `comptime` code generation (type functions returning `struct {…}`) is partly modelled: the returned anonymous struct's methods are callables and `zig_generic_call` binds `Fn(T).member()` to them at medium (libscope.rs:1855).
- No `macro:<name>` tagging, no `name_mentions` (zig.rs never writes `name_mentions`).
- `@field(x, "name")`, `@call`, `inline for` over `std.meta.fields` (comptime reflection) are not modelled (§15).
- `@cImport(@cInclude("stdio.h"))` translated C is not seen (fixture p2 `c.printf` external).

## 09. FFI & cross-language links

- `ffi::link_ffi` has no Zig pass: asm↔C passes are C-family/asm only (ffi.rs:34), Kivy↔Python (ffi.rs:272), attribute-driven Pass B reads `DefRecord::attributes` (ffi.rs:195-264), which Zig never fills.
- **`export fn zig_export()` called from C** → no edge; C's call binds its own prototype intra-file (fixture p5: `b.c:call_zig -> b.c:zig_export high`).
- **`extern fn c_func(...)` called from Zig** → binds the Zig prototype node intra-file at high, never the C definition (fixture p5: `a.zig:run -> a.zig:c_func high`, `b.c:c_func` unreached).
- `@export(&f, .{ .name = "…" })` → not read (fixture p1, no root or edge).
- Descriptor links (protobuf rpc → host), markup code-behind: n/a for Zig.
- The `zig-export` rule documents the gap (rules.rs:6640-6656).

## 10. Frameworks & entry points

Rules whose `language` is `zig` (6). `zig-main`, `zig-build`, `zig-test` and `zig-export` are detect-only (`attributes`, `registrars`, `base_types`, `methods` all `NONE`, so they never mint a node; they surface under "seen, no rules" in the coverage table; fixture p1 coverage: `recognised: []`, `seen_no_rules: zig-build, zig-export, zig-main, zig-test`). `zig-httpz` and `zig-websocket` (0.14.0) match handler hook names and mint network entries (fixture 0.15.1: `<framework-entry>::network::zig-httpz::notFound -> notFound`, same for `uncaughtError`).

| rule id | kind | detect (import spec) | trigger / gap |
| --- | --- | --- | --- |
| `zig-main` | `Cli` | `std`, `builtin`, `root` | detect-only; gap text: `main` too common to match by name (rules.rs:15092) |
| `zig-build` | `Cli` | `std`, `builtin` | detect-only; `build` not rooted (rules.rs:15109) |
| `zig-test` | `Test` | `std`, `builtin` | detect-only; `test` blocks produce no callable (rules.rs:15126) |
| `zig-export` | `Ffi` | `std`, `builtin` | detect-only; no visibility/callconv recorded (rules.rs:15143) |
| `zig-httpz` | `Network` | `httpz` | methods `notFound`, `uncaughtError` (App hooks), node true (rules.rs:14791); route handlers (`router.get(…, h, …)`) are not entries (CHANGELOG 0.14.0 known gaps) |
| `zig-websocket` | `Network` | `websocket`, `httpz` | methods `clientMessage`, `clientClose`, `clientPing`, `clientPong`, `afterInit`, node true (rules.rs:14809) |

- No multi-language rule lists Zig (grep `"zig"` in rules.rs finds only these six).
- `member_sources_for`, `signature_methods_for`, `container_attributes_for`, `markup_kinds_for`: no Zig entries (no attributes are extracted, so none could fire). Method-name rules (`zig-httpz`, `zig-websocket`) fire without attributes.
- Registrar verbs: none. Visibility entries: none.
- Detection is verified by `crates/cgg/tests/detect_prefixes.rs:74` (writes `const _x = @import("<prefix>");`).
- Corpus apps (scripts/benchmark.sh:320-323, 354-355): `app-ghostty-zig` (`~zig-build`), `app-libxev-zig` (`~zig-export`), `app-zls-zig` (`~zig-main`), `app-tigerbeetle-zig` (`~zig-test`), `app-maiden-httpz` (`zig-httpz`), `app-nullclaw-websocket` (`zig-websocket`) — `~` marks expected-unverified.
- `main` is rooted by the dead-code pass (`builtin:main`, §12), not by a framework rule; `build` in `build.zig` is not rooted (fixture p1 dead-code finding `build` medium).

## 11. Test harness entries

- `zig-test` (kind `Test`) is detect-only, so no `<framework-entry>::test::…` node is minted and no `entry` edge exists (fixture p1).
- `test "name" { … }` / `test { … }` blocks are not callables (§02); calls inside them are `no-enclosing-callable`. The dead-code pass then credits each called function as a **production** `toplevel:invocation` root (not a test root): fixture p1 `local` and `cleanup` → `RootKind::TopLevelInvocation` "called from module top level at main.zig:70/74" (roots.rs:570-612).
- Name-based test roots: Zig falls into the default arm of `is_test_name` (`test_*` or `Test*`, roots.rs:1278): fixture p1 `test_underscore` → `builtin:test-name` test root; `testHelperName` → not rooted.
- **Test-file classification**: `*_test.zig` is a test file (`testfile.rs:160`, since 0.11.1; fixture `lang-docs/zig/a/util_test.zig` → `test_role: file-name` in the audit), plus the generic test-directory list.
- `TEST_CLASS_MEMBERS_ARE_ROOTS` is python/php/ruby only (rules.rs:27971).
- `std.testing.expect` inside a test block → stdlib bucket (fixture p1 line 71).

## 12. Dead-code analysis

Fixture p1 `--dead-code`: signal table row `zig … class degraded, vis no, attrs no, refs no, disp no`; `findings 0 shown (high) · 10 withheld (medium)`.

- **Class `Degraded`**: the plugin declares no visibility or attributes (`signals()` default) and none are observed (caps.rs), so every Zig finding carries `language-lacks-visibility`, `language-lacks-attributes`, `language-lacks-dispatch-model` and is capped at **medium** (never high). Value references are observed since WS26: fixture `lang-docs/zig/a` (0.13.3) signal row `zig … degraded no no yes no` (`refs yes`), and findings no longer carry `language-lacks-value-references`. Fixture p1 findings: `build`, `c_entry`, `callc`, `puts`, `inl`, `unusedPrivate`, `unusedPublic`, `name`, `testHelperName`, `other`.
- **Roots found**: `main` (`builtin:main`, `UNIVERSAL_ENTRY`, roots.rs:20), `_start` (`LANG_ENTRY` zig, roots.rs:33), test-name roots (§11), top-level invocations from `test`/`comptime` blocks (§11), and the http.zig/websocket.zig hook methods as framework roots (`zig-httpz`, `zig-websocket`, §10).
- **Not roots**: `pub` functions (no visibility recorded — `unusedPublic` reported), `export fn` / `callconv(.c)` (no `ffi:export`; `c_entry`, `callc` reported), `@export`ed functions (rooted only incidentally if called from top level), `build` in `build.zig`, `extern fn` prototypes (`puts` reported as dead).
- **Value uses**: a function passed as a value inside a function (`callback(local)`) gets a `ref` edge; a value outside any callable (a container-level vtable initialiser `const vt = VTable{ .run = cb2 };`) is a root credited only to the file's own same-named callables (`FILE_SCOPED_VALUE_REF_LANGS`, bare Zig values; fixture `lang-docs/zig/a`: `cb2` → `toplevel:invocation` "named at class or module level"); a container-level value through an imported file (`.free = mod.free`) credits that file's function (roots.rs:1369-1387). `@call(.auto, f, …)` is still invisible.
- **Unresolved-doubt**: a same-named unresolved site should downgrade a finding; fixture p1 `name` still shows `no-unresolved-site-with-name` although `Color.red.name()` was recorded (in the external bucket), so external-bucket sites do not count as doubt for it.
- No caps from `implements-external-contract`, `macro-generated`, `reflection` apply (no such signals for Zig).
- Corpus effect of WS26 (CHANGELOG.md 0.11.1, "WS26 Zig"): 3,485 Zig findings left the report, none `high`.

## 13. Builtins & stdlib tables

- `crates/cgg-core/src/stdlib/zig.txt`: 160 names (`alloc`, `ArrayList`, `assert`, `print`, `std`, `testing`, `Writer`, …), embedded at stdlib.rs:204, registered at :245.
- Used by the external classifier (`external.rs:186-260`): a receiver headed by a stdlib name (`std.debug`, `std`) or a bare stdlib name the tree does not define goes to the stdlib bucket; fixture p1 `std.debug.print` and `assert` → stdlib; `build.zig` `b.addModule`/`b.path`/… → stdlib (receiver typed `std.Build` through the parameter). Also excludes stdlib names from the step-1d global by-name fallback (cross_file.rs:7106-7112).
- `--include-stdlib` mints `<stdlib>::…` exit nodes at low (fixture p1x: `<stdlib>::std.debug::print`, `<stdlib>::assert`, `<stdlib>::std.Build::addModule`; p2 `<stdlib>::std.ArrayList(u8)::init`). `--include-external` mints `<external>::…` (p1x `<external>::ext::doThing`).
- When the tree *contains* `std` (Zig compiler repo shape, fixture p3), calls resolve into it rather than to the stdlib bucket.
- **`--externals`** (0.12.0) has Zig rows: `std`/`builtin`/`root` as stdlib heads, `std.process.Child.init` as a process-spawn API, `std.DynLib.open` as a library load, and `std.os`/`std.posix`/… as system modules (stdlib.rs, the `PROCESS_SPAWN_APIS`/`LIBRARY_LOAD_APIS` tables). Fixture `lang-docs/zig/c`: `ext.doThing()` through `@import("zigextpkg")` → third-party `zigextpkg`; `std.process.Child.init(…)` → process `<dynamic>`.
- No Zig rows in `CAST_INTRINSICS`, `CONSTRUCTING_METHODS`, `MAYBE_TYPE_WRAPPERS`, `NULL_TYPE_MEMBERS`, `TOP_TYPES`, `CALLBACK_TYPE_CONSTRUCTORS`, implicit-package lists (stdlib.rs; grep finds no `zig` outside the manifest lines). No `rust_types`-like wrapper table.

## 14. Confidence & certainty

- **High**: intra-file bare call with one same-file candidate (fixture p1 `local`, `cleanup`); `resolve_zig` module path to one function (`certain: true`, libscope.rs:1676; p1 `lib.libEntry`, `mylib.libEntry`; p3 `std.debug.print`); container/typed-receiver member with one callable (libscope.rs:1664-1670; p1 `c.inc()`, p3 `x.inc()`); plain function's declared-return-type receiver (libscope.rs:1823-1828; p3 `types.makeCounter()` then `k.inc()`); file-level alias followed to the tree module (`*module_certain = true`, cross_file.rs:6887-6891; p1 `helperAlias`). `module_certain` is set only when exactly one callable is bound (cross_file.rs:6541-6543).
- **Medium**: type-function result members (`certain: false`, libscope.rs:1868; p1 `lib.List(u8).init()`, `l.push`), container-level alias via a type function (p3 `w.frame()`), re-export alias called bare (p1 `lib.zig:6 helper(x)`), duck fan-out on untyped receivers (p3 `y.inc()`, payloads, field chains; p2 `self.*.visit2()`).
- **Low**: only synthetic exit-node edges (`--include-external`/`--include-stdlib`).
- Mermaid prints `?` on arrows with no high site: fixture p3 `N3 -->|?| N9`, `N4 -->|?| N7` (duck edges).
- **`uncertain` cause**: since 0.17.0 a `medium`/`low` edge in `-t json` carries an `uncertain` cause (`Uncertainty`, `cgg-core/src/graph.rs:68`). For Zig, fixture `b/zig/unc` (0.17.0) gives `candidates` (a bare name two imported files define, and duck fan-out on an `anytype` receiver); a single by-name bind would be `name-only` (`cross_file::cause_of`). `guessed-type` does not arise (next item).
- Zig skips the name and return-type heuristics (`type_hints.rs`, `if zig { continue; }`, WS14b), so its receivers are typed only from what is written and `weak_receiver_type` does not arise.

## 15. Dynamic use & reflection

- `dynuse` covers Python, Java, C#, Ruby, PHP and Go, plus JS/TS module loads (CLAUDE.md; `crates/cgg-lang/src/plugins/dynuse.rs` has no Zig entry). Zig declares no `dyn_uses` signal.
- `@field(obj, "name")`, `@hasDecl(T, "name")`, `@call(.auto, f, …)`, `std.meta` iteration, `@export(&f, …)`: not recognised as reflection or value use; a call whose callee is `@field(...)` becomes an external site with the builtin text as its name (fixture p1 line 42).
- Module loads are static `@import` only; no dynamic loader concept.

## 16. Known gaps & limitations

- **`test` blocks are not callables** (rules.rs:15126 gap text; fixture p1). Calls in them are rooted as production top-level invocations.
- **No visibility / no attributes** (`pub`, `export`, `extern`, `inline`, `callconv` dropped; zig.rs:200-201; `zig-export` gap text, rules.rs:15143). Consequences: dead-code class `Degraded`, every finding capped at medium, `pub`/`export` functions reported as dead.
- **Qualified names have no owner** (zig.rs:192-193): same-named members of several containers in one file are indistinguishable in output and bare calls to them are `ambiguous-in-file` (fixture p4). No lexical narrowing for Zig (intra_file.rs:120-136).
- **Field-chain receivers** (`self.child.m()`, `self.vtable.write()`, `priv.config orelse …`) are untyped — CHANGELOG.md:705-706 ("Not covered (WS14b)"); CHANGELOG.md:1394-1396 notes Zig recovered only 105 of 437 `candidates-in-other-files` and 86 of 266 `shadowed-by-local` sites ("the rest: field-chain receivers, comptime function parameters").
- **Payload captures and `anytype`/`comptime` parameters untyped** → duck fan-out (fixture p3).
- **Containers declared inside a function** cannot be named (`Local.inner()` external, fixture p2/p4; zig.rs:342-345).
- **Value references** are recorded since WS26 (§03), but a call through a local bound to a function value (`const f = local; f();`) is not followed, and `@call`/`@export` are not read.
- **No FFI linking** of `export fn` / `extern fn` with C (fixture p5); `extern fn` prototypes become callables that absorb same-file calls at high.
- **`usingnamespace`**, `@cImport`, `build.zig.zon` dependencies, `b.createModule`/`addImport` not followed (`@cInclude` headers appear only in the `--externals` inventory).
- **Error recovery can drop definitions** (fixture `p2/err.zig`).
- **Duplicate bucket records**: a site bound later by cross-file resolution can also appear in the external bucket and get an `<external>` exit node (fixture p1 line 24 `helperAlias`: high edge to `util.helper` *and* `<external>::helperAlias`; p2 line 8 `write` in both unresolved and external buckets). Observed, cause not investigated.
- ~~**README stale**: README.md lists Zig type inference as "—"~~: closed; the README row now reads ``params, `x: T` locals``.
- **Performance note**: `zig-zig` was ~12% slower with audit due to Zig library scopes (CHANGELOG.md:1167-1170); `zig-zig` exceeds 60 s under `--dead-code` (CHANGELOG.md:1583).
- No ignored tests mention Zig (grep `#[ignore]` with zig finds none — unverified beyond grep of test names listed above). Tests relevant to Zig: zig.rs `functions_extracted`, `a_member_alias_is_recorded`, `calls_and_imports`, `import_names_and_build_modules`, `locals_are_typed_from_returns_and_annotations`; locals.rs `a_zig_same_named_member_alias_is_not_a_binding` + multi-language table; libscope.rs `zig_return_types_are_peeled`; cross_file.rs `module_alias_copies_need_evidence`, `zig_member_aliases_and_own_declarations`, `zig_alias_of_a_dependency_is_external_and_of_the_tree_is_followed`, `zig_import_paths_and_build_modules`, `zig_container_typed_receiver_reaches_its_member`; `crates/cgg/tests/detect_prefixes.rs` (zig arm). Not run for this document.

## Summary scorecard

| section | support | note |
| --- | --- | --- |
| 01. Detection & parsing | partial | `.zig` only; no shebang, no `.zon`; no re-parse; depth/minified handling generic |
| 02. Callables extracted | partial | all `fn`s incl. container members, but qn has no owner, no `test` blocks, no visibility/attrs |
| 03. Call-site forms | partial | bare, module-path, container, typed, generic-result calls, value refs; no field chains, builtins, arity |
| 04. Imports & module resolution | full | `@import` files (block-scoped in functions since 0.16.1), build.zig modules, std-style roots, aliases, re-exports, external refusal; no usingnamespace/zon |
| 05. Type inference & receiver typing | partial | params, written/literal/call-result locals, container spans, `@This()`; no fields, payloads, casts |
| 06. Inheritance, dispatch & overloading | n/a | no classes/overloads in Zig; vtable pattern unmodelled |
| 07. Scoping & shadowing | partial | locals/params/payloads shadow positionally; no lexical narrowing of container members |
| 08. Macros, preprocessor & codegen | minimal | type-function `return struct` members bind at medium; no comptime reflection |
| 09. FFI & cross-language links | none | `export fn` / `extern fn` / `@export` never linked to C |
| 10. Frameworks & entry points | minimal | `zig-httpz`/`zig-websocket` hook entries; zig-main/build/test/export detect-only |
| 11. Test harness entries | none | test blocks not callables; zig-test detect-only; `_test.zig` files classified; only `test_*`/`Test*` name roots |
| 12. Dead-code analysis | minimal | Degraded class, all findings medium; value refs observed; only `main`/`_start`/name/top-level/value and httpz/websocket hook roots |
| 13. Builtins & stdlib tables | partial | 160-name `zig.txt`; no cast/constructor/wrapper tables |
| 14. Confidence & certainty | full | high for exact module/container/typed paths; medium for generic results and duck fan-out |
| 15. Dynamic use & reflection | none | `@field`/`@call`/`@hasDecl` not recognised |
| 16. Known gaps & limitations | n/a | see list: test blocks, visibility, owner-less qns, field chains, FFI |
