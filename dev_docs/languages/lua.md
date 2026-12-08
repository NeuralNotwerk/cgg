# lua

> Re-checked against 0.17.0 (2026-12-08): a `local m = require(…)` inside a function or other block binds `m` there only (0.16.1), and `-t json` edges below `high` carry an `uncertain` cause (0.17.0). `file:line` citations were moved with the code through the 0.15.1→0.17.0 diff; ones marked as drifted before still may be.
>
> Re-checked against 0.15.1 (2026-12-04): registrar-handed anonymous functions (busted `describe`/`it`) are `handler_at_<line>` callables, Lua registrar arguments are captured, and seven Lua rules now exist (kong, apisix-plugin and neovim-plugin enumerate, luanti and love2d root, busted is a test harness; all 0.14.0). Revised 2026-11-25 against cgg 0.13.3: function values are value references (WS26), file-scope `local`s are bindings and member aliases of a required module resolve through it, a module's returned table names its functions, `_spec.lua`/`_test.lua` are test files, and shebang detection names `luajit`. `file:line` citations not otherwise revised date from the 0.11.0 audit and may have drifted.

The Lua plugin (`crates/cgg-lang/src/plugins/lua.rs`, 761 lines at 0.17.0, `LuaPlugin`, id `"lua"`) is a small hand-written tree-sitter walker over the `tree-sitter-lua` crate (`Cargo.toml:98`, `tree-sitter-lua = "0.5"`, bound as `tree_sitter_lua::LANGUAGE`, lua.rs:21-23; nothing is vendored). It extracts named functions (global, `local`, table-field, colon-method, assigned and named-table-literal functions), records every `function_call` as either a bare or a receiver-split call, and turns `require(...)` into an `ImportRecord { kind: "require" }` with the bound local name as alias (lua.rs:286-312). There is no per-plugin resolver kind: `resolver_kind` no longer exists in `cgg-lang` (grep finds no occurrence), so every Lua file goes through the shared resolver. Resolution is the generic intra-file / cross-file pipeline plus Lua-specific pieces: lexical narrowing and positional shadowing in `intra_file.rs`, the `ModuleIndex`/`FileModules` require resolver in `cgg-resolve/src/modules.rs` (`resolve_lua`, modules.rs:1665-1723), and a parameter/local table in `cgg-lang/src/locals.rs` (`LUA_SPEC`, locals.rs:219). It also records `FileFacts::module_returns` (the `key = name` fields of a returned table literal, lua.rs:73) and `FileFacts::member_aliases` (`local f = m.b`, lua.rs:107), and, when `ExtractCtx::reference_sites` is set (`--reference-edges` or `--dead-code`), function values as `value_ref` sites (lua.rs:143, 220-260). It reads no attributes, no visibility, no classes/bases, no types and no dynamic-use literals; since 0.14.0 it captures registrar arguments and mints anonymous functions handed to a registrar verb as `handler_at_<line>` callables.

Fixtures used for this document live in `<scratch>/parity/lua/` (`p1/` general shapes + module resolution + dead code, `p2/` frameworks + table/assignment shapes + skips, `p3/` shadowing + shebang), run with `cgg 0.11.0` (`target/release/cgg`).

## 01. Detection & parsing

- **Extension** `.lua` only (lua.rs:15-17). Fixture: `p1/lib/util.lua` → `detected_via: extension:.lua`.
- **Shebangs** `lua`, `luajit`. Since WS25 (0.11.1) the interpreter is the program's basename or the first operand after `env`, and must equal a keyword or be a keyword followed by a version (`lua5.4`); it is no longer a substring match. Fixture `lang-docs/lua/a/script` (0.13.3, `#!/usr/bin/env luajit`) → `detected_via: shebang:luajit`; `p1/main.lua` with `#!/usr/bin/env lua` → `shebang:lua` (shebang beats extension, same rule as `detect.rs::python_shebang_beats_extension`).
- **Content detection**: none. No header heuristic for Lua in `crates/cgg-lang/src/detect.rs` (grep for `lua` there finds nothing).
- **Not detected**: `.luau` (Roblox Luau), `.nse` (Nmap scripts), `.rockspec`, `.p8` (PICO-8), `.wlua`, `.luacheckrc`/`.busted` config files, Lua embedded in other files (nginx `*_by_lua_block`, Neovim `vim.cmd` heredocs, Redis `EVAL` strings). Evidence: `extensions()` lists `.lua` only (lua.rs:16).
- **Grammar**: single grammar, `tree_sitter_lua::LANGUAGE` (lua.rs:22). No per-file grammar choice (`ts_language_for` not overridden).
- **Re-parse / fallback**: none. A file with parse errors is still extracted; `parse_status` is `"error"` (`crates/cgg/src/lib.rs:460-464`). No `#if`-style re-parse as C# has.
- **Depth skip**: a tree deeper than `MAX_TREE_DEPTH` (4000) is skipped as `SkipReason::TooDeep` (`crates/cgg/src/lib.rs:454-459`). Fixture `p2/deep.lua` (5000 nested parens) → `file_skipped ... {'kind': 'too-deep', 'detail': 4000}`.
- **Minified files**: any line over 2,000 bytes (`MINIFIED_LINE_BYTES`, `crates/cgg/src/lib.rs:162`) disables `locals::collect` for the file (`crates/cgg/src/lib.rs:821-825`); callables and calls are still extracted. Fixture `p2/min.lua` (one 3.2 KB line) → analysed, `parse_status ok`.

## 02. Callables extracted

All definitions go through `record_def` (bare name, `DefVariant::FreeFunction`, lua.rs:232-251) or `push_def` (table member, `DefVariant::InherentMethod`, lua.rs:207-230). `signature_hint` is `extract_signature` of the defining node's text. `visibility` is always empty and `attributes` always empty (lua.rs:226-227, 247-248).

Supported:

- **Global function declaration** `function f() end` → simple `f`, qn `f`, kind `function` (lua.rs:64-69 → `record_named_def` identifier arm, lua.rs:150-155). Fixture p1: `run2`, `helper_str`, `unused_global`.
- **Local function** `local function f() end` → simple `f`, qn `f`, `FreeFunction` (lua.rs:111-121). Fixture p1: `outer`, `unused_local`; test `extracts_definitions` (lua.rs:665).
- **Table-field function** `function M.f() end` → simple `f`, qn `M.f`, `InherentMethod` / kind `method` (lua.rs:156-164). Fixture p1 `M.decode`, `M.helper`; unit test `table_functions_are_named_by_their_field_and_calls_split_their_receiver` (lua.rs:623) asserts `("f","M.f")`.
- **Nested table path** `function M.sub.deep() end` → simple `deep`, qn `M.sub.deep` (fixture p1). `function obj.a.b:c() end` → simple `c`, qn `obj.a.b:c` (fixture p2).
- **Colon method** `function M:encode(x) end` → simple `encode`, qn `M:encode` (the `:` is kept in the qn; `method_index_expression` arm, lua.rs:156-160). Unit test asserts `("h","M:h")`.
- **Assigned function** `M.a = function() end`, `local f = function() end`, `f = function() end` → named by the assignment target (lua.rs:71-93). Target an identifier → `FreeFunction` (fixture p1: `cb` from `local cb = function() ... end`); target a dot/method index → `InherentMethod` (fixture p1 `M.assigned`; unit test `("a","M.a")`).
- **Multiple assignment** `local x, y = function() end, function() end` → both `x` and `y` (targets and values zipped, lua.rs:85-89). Fixture p2 nodes `x`, `y`.
- **Function in a named table literal** `local t = { k = function() end }` and `M.cfg = { k = function() end }` → simple `k`, qn `t.k` / `M.cfg.k` (lua.rs:94-110, `table_binding` lua.rs:172-187). Fixture p1 `handlers.greet`; unit test `("k","t.k")`.
- **Assigned function inside a function body** `t.m = function() end` → `t.m` (fixture p2).
- **Nested functions** `local function outer() local function inner() end end` → both are callables; the inner one is `inner` with **no owner prefix**: `self.scope` is never pushed (lua.rs:37, 54-60), so every bare-name qn is the simple name regardless of nesting. Fixture p1 (`outer`, `inner`), p2 (`p`/`h` and `q`/`h`, two callables with identical qn `h`).
- **Varargs** `local function n(...) end` → callable (fixture p2 `n`); varargs are not otherwise modelled.

Not supported / partial:

- **Anonymous functions** are callables only when handed to a registrar verb (busted's `describe`/`it` in a spec file, LÖVE/Neovim hooks): `handler_at_<line>`, routed by the leading string (lua.rs `capture_registration`, since 0.14.0). Fixture 0.15.1 `spec/util_spec.lua`: `handler_at_1`, `handler_at_2`, the edge `handler_at_1 -> handler_at_2` (ref) and `<framework-entry>::test::busted`. Any other anonymous function (`pcall(function() … end)`, a returned or stored one) is not a callable; calls inside it belong to the nearest enclosing named callable or, at file top level, to none (`no-enclosing-callable`).
- **Module returning a table literal** `return { f = function() end }` — an anonymous function in the returned table is still not a callable. A field naming a file-level function (`return { a = a }`) is recorded in `FileFacts::module_returns` and is a member of the module for requiring files (§04). Fixture `lang-docs/lua/a` (0.13.3): `ret.a()` → `lib/ret.lua:a` high; `ret.f()` binds nothing.
- **Functions in a nested table literal** `{ ["/path"] = { GET = function() end } }` — the inner table's parent is a `field`, not an assignment, and bracket keys are not `identifier`s (lua.rs:100), so nothing is recorded. Fixture p1: no `GET` node.
- **Bracket-key fields** `t["name"] = function() end` and `t[k] = function` — the target kind is `bracket_index_expression`, which `record_named_def` ignores (lua.rs:166 `_ => {}`) (inferred from code; not run separately).
- **Constructors / classes** — no class concept; `Animal.new` is an ordinary `InherentMethod`. No `CallableKind::Constructor`, no `ClassDecl`. `setmetatable`-based classes are invisible as types.
- **Metamethods** (`__index`, `__call`, `__add`, …) are ordinary members if written as named functions; no operator modelling.
- **Overloads / abstract members / generated code**: not applicable to Lua (no overloading, no interfaces, no macros).
- **Owner/qualified names**: the qn is the target text with whitespace removed (lua.rs:162, 186). Since the qualified name keeps `:`, `M.f` and `M:f` are different qns for the same table slot.

## 03. Call-site forms

Every `function_call` node is handled by `record_call`. No `arity`, `paren_less`, `typed_receiver`, `path_receiver`, `dot_call` or `weak_receiver_type` flags are set; `value_ref` is set only on function-value sites (below).

Supported:

- **Bare call** `helper()` → `RefRecord { name: "helper", receiver_hint: "" }` (lua.rs:315-321). Unit test asserts `("helper","")`. Fixture p1 `run → helper_str`.
- **Dot call** `M.f()`, `a.b.f()` → name = field, receiver_hint = table text (`M`, `a.b`) (lua.rs:259-279). Unit test `("g","M")`, `("x","util")`.
- **Colon call** `obj:m()`, `self:f()` → name = method, receiver_hint = table text. Unit test `("f","self")`. The implicit `self` argument is not distinguished from a dot call.
- **String-argument call** `f"abc"` and **table-argument call** `f{1,2}` → ordinary calls (grammar `function_call`). Fixture p1 `run → helper_str`, `run → helper_tbl` (both high).
- **Chained call** `Animal.new("y"):speak()` → recorded with name `speak` and receiver_hint `Animal.new("y")` (the full call text). Fixture p1 line 57: inner `Animal.new` bound high; outer `speak` unresolved `candidates-in-other-files` / external bucket. Return types are never used.
- **require as import** `require("m")` / `require "m"` / `require 'm'` → not a call; an `ImportRecord` (lua.rs:286-312). See §04.
- **Inline require call** `require("ret").g()` → the import is recorded with empty alias; `g` is recorded with receiver_hint `require("ret")` and is not resolved through the module (fixture p2 line 4: external bucket `no-candidate-in-file`).

Not supported / partial:

- **Value references / callbacks** (WS26, since 0.11.1) — a function name in call arguments (`pcall(run2)`, `table.sort(t, cmp)`), table constructor values (`{ h = run2 }`, `{ f, g }`), `=`/`local` right-hand sides and `return`s, bare or through the table written (`M.f`, `obj.f`; never `obj:m`), is a `value_ref` site under `--reference-edges`/`--dead-code`. Names a local or parameter binds are dropped through the Lua locals; an `x.f` value through an untyped table never fans out by name. Fixture `lang-docs/lua/a` (0.13.3): `pcall(run2)`, `table.sort({}, cmp)` and `{ h = run2 }` → `ref` edges at high.
- **Calls through a local alias** `local f = outer; f()` inside a function → recorded as bare `f`, unresolved (fixture p1 line 52). A file-scope `local a = m.b` with `m` a `require` is different: `a(…)` is resolved as `m.b(…)` (`member_alias_call`); fixture `lang-docs/lua/a`: `local dec = util.decode` … `dec(1)` → `M.decode` high.
- **Dynamic index calls** `_G["dynamic"]()`, `t[k]()` → the whole text is recorded as the call name (`_G["dynamic"]`) with empty receiver (lua.rs:281, since the callee is a `bracket_index_expression`). Fixture p1 line 59: external bucket, name `_G["dynamic"]`.
- **Registrar arguments** (since 0.14.0): a call whose callee is a registrar verb of a Lua rule has its argument slots captured as value/string refs (`registrar::capture`), and its anonymous-function arguments minted as `handler_at_<line>`. (Before 0.14.0 Lua was deliberately left out, CHANGELOG.md 0.11.x.)
- **Arity** not recorded (Lua has no overloads; not needed by any narrowing).
- **Explicit generics / operator calls / call-operator (`__call`)**: not applicable or not modelled; `call_operator_names` has no Lua entry (cross_file.rs:438).
- **Method references, paren-less calls**: not applicable to Lua syntax.

## 04. Imports & module resolution

Supported:

- **`require` forms**: `local m = require("a.b")`, `m = require "a.b"`, `require('a')`. The argument's first named child is unquoted (`'`/`"`) as the path (lua.rs:292-298); the alias is the identifier the call is assigned to when the call is the whole value at that position (`require_binding`, lua.rs:352). Unit test asserts `("util","util")`. CHANGELOG.md:5037-5040 records the fixed bug where every require was recorded as `"("`.
- **Module file index** (`ModuleIndex::lua_by_last`, modules.rs:183-186, 253-265): each Lua file's path segments become its module path; `a/b.lua` and `a/b/init.lua` are both `a.b`. `lua_files` (modules.rs:1405) returns every file whose module path ends with the require's dotted (or `/`-separated) segments.
- **Calls through a require-bound name** (`resolve_lua`, modules.rs:1799; dispatched from cross_file.rs step 0c, cross_file.rs:6468): `util.f()` / `util:f()` binds only to a member of a single-level table in the required file (`lua_members`, modules.rs:1430: qn `X.f` or `X:f`, owner without `.`/`:`). Fixture p1: `util.decode` → `M.decode` **high**, `util:encode` → `M:encode` **high**, `pkg.run` (`require "lib.pkg"` → `lib/pkg/init.lua`) → `P.run` **high**. Test `cross_file::tests::lua_calls_through_a_require_bind_in_the_required_file_only` (cross_file.rs:15043).
- **Scoped `require`** (0.16.1): a `local m = require(…)` whose declaration sits in a `block` (a function body, `do`, `if`, …) carries that block's span as its `ImportRecord::scope` and binds `m` there only; a global assignment or a chunk-level `local` binds the file (lua.rs:518-533). Fixture (0.17.0, `b/lua/scoped`, the `scoped_imports.rs` row): `a` (`local x = require("m")`) → `M.f` high, `b` (`local x = require("n")`) → `N.f` high, no cross edges.
- **Vendored copies**: several files providing the module narrow to the one sharing the longest directory prefix with the caller; a tie is `Scoped::Ambiguous` (modules.rs:1691-1722).
- **External-module refusal**: a require naming no file in the tree → `Scoped::External(module)` → `external-module` (modules.rs:1683-1685). Fixture p1 `cjson.encode` → external bucket, `{'stage': 'external-module', 'detail': {'module': 'cjson'}}`.
- **Not-in-imported-module refusal**: the module's file exists but provides no such member → `Scoped::Refused` (modules.rs:1707-1709). In the unit test this is asserted as `refused("util")`; in fixture p1 `util.missing()` lands in the external bucket with reason `no-candidate-in-file` (the CLI audit did not show `not-in-imported-module`; the reconciliation step may rewrite it — unverified which).
- **Conflicting requires**: a local name bound by two different requires is dropped from the map (modules.rs:1448-1464).
- **Locals shadow the receiver head**: step 0c is skipped when `heads.locals.shadows_receiver_head(r)` (cross_file.rs:6469).
- **Include-style reach**: a `require` import also makes the definitions of the required file reachable for the name-based steps. Since 0.11.1 (include-style import fix) a call binds the copy in the file the `require` names, and a require path several files share expands to each at `medium`. CLAUDE.md states a `local function` is never in a requiring file's scope, but fixture `lang-docs/lua/b` (0.13.3) still binds a bare `hidden()` in a requiring file to the required file's `local function hidden` at **medium** (`cross-file:imports`); without the `require` it is `candidates-in-other-files`.
- **Returned table fields** (`FileFacts::module_returns`, 0.11.1): `return { check = check_phase }` makes `m.check(…)` reach `check_phase` in a requiring file (fixture `lang-docs/lua/a`: `ret.a()` high).
- **Member aliases** (`FileFacts::member_aliases`): a file-scope `local f = m.b` (`m` a `require`) makes `f(…)` the call `m.b(…)`; it stays `shadowed-by-local` when that binds nothing (§03).

Not supported / partial:

- **Deeper path through a module** `util.sub.deep()` → `resolve_lua` returns `None` when `rh != head` (modules.rs:1686-1688), so the site falls through to by-name matching. Fixture p1: `util.sub.deep()` → `M.sub.deep` **medium** via `cross-file:imports` (correct target, by name).
- **Module returning a literal table** — nothing to bind (see §02); calls are external/unresolved.
- **`package.path` / `package.cpath`, `package.loaded`, `package.preload`, `dofile`, `loadfile`** — not read (only `require` is matched, lua.rs:287).
- **Global modules** (a module that sets a global table instead of returning one, e.g. `module("x", package.seeall)`, or `_G.M = M`) — no binding; calls reach it only by name.
- **`FileFacts::packages`**: never set for Lua (grep: no `packages` in lua.rs).
- **Manifest reading**: none (no rockspec / `.luarc.json` reading; `plugins/manifest.rs` not used).
- **`heads.rs` `WorkspaceVocab` / `FileHeads`**: Lua is not one of the import-table languages listed there (grep for `lua` in heads.rs finds nothing); Lua's external refusal comes solely from `modules.rs`.
- **Inline `require("x").f()`**: not resolved (see §03).

## 05. Type inference & receiver typing

- **None for Lua.** `type_hints.rs`, `closure_types.rs` and `receiver.rs` contain no Lua handling (grep for `lua` finds nothing). The plugin records no `local_types`, `arg_type`, `scoped_types`, `class_fields`, `typed_receiver`, `weak_receiver_type` or `implicit_receiver`.
- **Constructed locals are not typed**: `local a = Animal.new("x"); a:speak()` binds `Animal:speak` only by name, at **medium** (fixture p1 line 37, `cross-file:imports`).
- **`self` is not typed** to the method's table: `self:sound()` inside `Animal:speak` with `Animal:sound` and `Dog:sound` in the file → `ambiguous-in-file` plus `candidates-in-other-files` (fixture p1 line 16). Where only one same-named member exists in the file (`self:helper2()` in `M:encode`) it binds **high** by uniqueness (fixture p1 line 12).
- **Receiver narrowing by text**: intra-file keeps candidates whose qn segments (split on `:` and `.`) include the receiver hint (intra_file.rs:570-574), so `M.f()` narrows to `M.*` definitions in the same file. This is textual, not typed.
- **Casts/constructions/wrappers/nullability/`declared_type`**: not applicable (no type annotations in Lua; LuaLS `---@type` / `---@param` annotation comments are not read).

## 06. Inheritance, dispatch & overloading

- **Base-class records**: none. The plugin records no `classes`/`base_types`; `setmetatable(Dog, { __index = Animal })` is not interpreted. Fixture p1: `Dog` "inherits" `Animal`, but nothing links them.
- **super/base calls**: no Lua syntax; `Base.method(self, …)` is an ordinary dot call resolved by name.
- **`member_of_calling_class`, `overrides_below`, `resolve_via_bases`**: not reached for Lua (no owner/base facts).
- **`INHERITANCE_LANGS`** (dispatch.rs:143) does not include `lua`, so `inheritance_fanout` never runs; `--dynamic-dispatch` adds nothing (no `trait_impl_target`). Fixture p1 with `--dynamic-dispatch` → no `dyn` edges.
- **Overloading**: `OVERLOAD_ARITY_LANGS` (type_hints.rs:2651 at 0.17.1: java, apex, solidity, scala, cpp, csharp, groovy, swift, kotlin, typescript, ql); not applicable to Lua.
- **Mixins/traits/extension methods**: not modelled.
- **Receiver calls keep methods** (0.13.0): Lua is in `RECEIVER_METHOD_LANGS`, so a duck-typed `x.m()` whose candidates mix table members (`InherentMethod`) and free functions keeps the members, and a site's set is narrowed facade/delegatee-wise (a candidate that calls another through a `high` edge keeps the site) (CHANGELOG.md 0.13.0 "Receiver calls reach methods"; not re-run here).
- **Bare call vs member**: a bare call never reaches a table member (`bare_call_is_never_a_method`, intra_file.rs:50-54; cross_file.rs:4983-4985 treats Lua like Python/JS: `!member`). Test `intra_file::tests::a_lua_bare_call_never_reaches_a_table_member` (intra_file.rs:2230).

## 07. Scoping & shadowing

- **`FileFacts::locals`** supported via `LUA_SPEC` (locals.rs:507), including file-scope `local`s since 0.11.1 (except same-named member aliases of a call result and value-less declarations; `local log = ngx.log` now shadows a bare `log(…)`): `parameters` names (`Scope::Param`), `variable_list` names of `assignment_statement` and `for_generic_clause` declared after their value (`Scope::Decl`), `for_numeric_clause` names (`Scope::Own`); function nodes `function_declaration`/`function_definition`; blocks `block`/`for_statement`. Tests `locals::tests::a_declaration_is_not_in_scope_in_its_own_initializer` (Lua case locals.rs:3838) and `dart_ocaml_lua_python_rust_kotlin_swift_scala_zig` (locals.rs:3975, Lua case 865: binds `a,b,k,i,v`, not `f,g,t`). Skipped for minified files (§01).
- **shadowed-by-local**: a bare call through a parameter/local is never another file's function (pipeline-wide rule). Fixture p1 `local f = outer; f()` → unresolved, not bound elsewhere.
- **Lexical narrowing** of nested definitions: `lexically_scoped` includes `lua` (intra_file.rs:121-137). Fixture p2: `p → h` (line 16) and `q → h` (line 17) each bind their own nested `h` at high.
- **Positional shadowing**: Lua is in the OCaml/F#/Lua rule — among several same-scope candidates the last one declared before the site wins (intra_file.rs:403-419). Fixture p3: `g → f@1` and `h → f@3`, both high.
- **Gap — use before a local declaration inside the same function**: lexical narrowing prefers the innermost definition before the positional rule runs, and does not check that the nested definition is declared before the site. Fixture p3: in `run`, `outer()` at line 7 (before `local outer = function` at line 8) binds to the line-8 local at **high**; the correct target is the file-level `outer` (line 5). Same in p1 (line 47 and the `cb` closure at line 49 both bind the later local `outer`), which then makes the real `outer` (and its `inner`) a dead-code finding.
- **Conditional definitions** (`if x then function f() end else function f() end end`): no `DefRecord::conditional` for Lua; both definitions are recorded (inferred from code; not run).
- **Global vs local functions**: not distinguished in visibility (both empty, lua.rs:226, 247).

## 08. Macros, preprocessor & codegen

- Not applicable: Lua has no macros or preprocessor. No `macro:<name>` tagging, no `name_mentions` (grep: neither appears in lua.rs). `load`/`loadstring` of generated code is not followed (§15).

## 09. FFI & cross-language links

- **`ffi::link_ffi`**: no Lua coverage (grep for `lua` in `crates/cgg-resolve/src/ffi.rs` finds nothing). LuaJIT FFI (`ffi.cdef[[ ... ]]` then `ffi.C.fn()`), the C API (`lua_pushcfunction`, `luaL_Reg` tables, `luaopen_*` exports) and Neovim's `vim.fn`/`vim.api` bridges are not linked. A C `luaopen_x` is not tied to `require("x")`.
- **Descriptor links**: not applicable.
- **Markup code-behind**: not applicable.

## 10. Frameworks & entry points

Rules with `language: "lua"` in `crates/cgg-core/src/frameworks/rules.rs` (seven rows, rules.rs:8392-8663 at 0.15.1; no rule lists several languages):

| rule id | kind | trigger | enumerates? |
| --- | --- | --- | --- |
| `kong` | `TrustKind::Network` | import prefix `kong`; methods = the phase handlers (`init_worker`, `configure`, `certificate`, `rewrite`, `access`, …, `log`), gated to `kong/plugins/*/handler.lua` | Yes (since 0.14.0) |
| `apisix-plugin` | `TrustKind::Network` | `_M` phase methods (`check_schema`, `init`, `destroy`, `rewrite`, `access`, …) in `apisix/plugins/*.lua` | Yes |
| `neovim-plugin` | `TrustKind::Public` | `setup`/`check` in `lua/<name>/` (`init.lua`, `health.lua`) | Yes |
| `luanti` | `TrustKind::Lifecycle` | definition-table callbacks, detected by registration calls | Root marks |
| `love2d` | `TrustKind::Lifecycle` | owner-qualified `love.load`, `love.update`, `love.draw`, … | Root marks |
| `busted` | `TrustKind::Test` | registrars `describe`, `context`, `it`, …, `before_each`, `after_each` (§11) | Yes |
| `openresty` | `TrustKind::Network` | import prefix `resty` or `ngx` | No — declared gap (nginx.conf not read) |

- Fixture 0.15.1 (`fx-E/lua`) with `--framework-coverage`: "kong (network, 1 entry) · neovim-plugin (public, 1 entry) · love2d (lifecycle, 2 entries) · busted (test, 2 entries)"; entries `<framework-entry>::network::kong::XHandler:access` and `<framework-entry>::public::neovim-plugin::M.setup`. `crates/cgg/tests/detect_prefixes.rs` synthesises `local _x = require("<prefix>")` for every Lua detect prefix.
- Kong's nested route tables (`["/path"] = { GET = function … }`) are still not callables (unverified at 0.15.1).
- `method_paths_for` has Lua arms (kong, apisix, neovim; rules.rs:28407-28411). `member_sources_for`, `signature_methods_for`, `container_attributes_for`, `markup_kinds_for`, `visibility_entries_for`, `self_module_markers_for`: no Lua arms (not re-grepped at 0.15.1).
- **Registrar verbs**: only `busted` (test-file gated); Lua registrar calls mint inline-function handlers `handler_at_<line>`.
- **Frameworks with no rule at all** (unsupported): Lapis, Defold (`init/update/on_message`), Roblox/Luau, Corona/Solar2D, WoW addons, Hammerspoon, AwesomeWM, Redis scripts, Pandoc filters.

## 11. Test harness entries

- **`busted`** (kind `test`, rules.rs:8611, since 0.14.0): `describe`/`it`/… callbacks in `*_spec.lua` or a file requiring `busted`/`luassert` become `handler_at_<line>` closures, entered from one `<framework-entry>::test::busted` node; their calls bind normally (fixture 0.15.1 `spec/util_spec.lua`: `handler_at_2`, `handler_at_3`, and `handler_at_3 -> M.decode` high, `cross-file:imports`). No LuaUnit, Telescope or `plenary.busted` rule.
- **Name-based test roots**: `is_test_name` default arm — names starting `test_` or `Test` (roots.rs:975-990). Fixture p1: `test_something` → root `builtin:test-name` (`test-entry`). This is LuaUnit-shaped (`function TestX:testFoo()` simple name `testFoo` does **not** match: lowercase `test` without underscore; inferred from the code).
- **Test-file classification**: `*_spec.lua` and `*_test.lua` are test files by name since 0.11.1 (`testfile.rs:134`), plus the generic `TEST_DIRS`. Fixture `lang-docs/lua/a` (0.13.3): `spec/foo_spec.lua` and top-level `bar_test.lua` → `test_role: file-name`.
- **`TEST_CLASS_MEMBERS_ARE_ROOTS`** = `["python","php","ruby"]` (rules.rs:27971): Lua not included.

## 12. Dead-code analysis

- **Capability class**: Lua is `Degraded` (no visibility and no attributes recorded; caps.rs:163-172), so `max_confidence: medium` — no Lua finding is ever `high`. Fixture p1 `--dead-code`: `capabilities: class degraded, visibility none, attributes none, value_references none, dispatch none, exports none, test_tagging none, max_confidence medium, root_rules_active ["builtin:test-name","toplevel:invocation"]`; "0 shown (high) · 9 withheld (medium) · 2 withheld (low)". Every Lua finding carries `language-lacks-attributes/dispatch-model/visibility` evidence; since WS26 value references are observed and `language-lacks-value-references` is gone (fixture `lang-docs/lua/a`, 0.13.3) (reported `none`, with that risk, when no Lua value reference occurs in the run; fixture `fx-E/lua2`, 0.15.1). A value outside any function (a module's returned table) credits only its own file's functions (`FILE_SCOPED_VALUE_REF_LANGS`; fixture: `a` rooted "named at class or module level at ./lib/ret.lua:2").
- **Root kinds that apply**:
  - `toplevel:invocation` — a callable whose simple name matches a call at file top level (roots.rs:552-614). Fixture p1: `run()` at main.lua:70 roots `run`. **Gap**: the match is by `(language, simple_name)` across the whole tree, so the same top-level `run()` also roots the unrelated `P.run` in `lib/pkg/init.lua` (fixture p1 root list). **Gap**: only intra-file `NoEnclosingCallable` records count, so a top-level call through a module (`util.decode()` in a spec file, external bucket) roots nothing.
  - `builtin:main` — a callable named `main` (`UNIVERSAL_ENTRY`, roots.rs:20); no Lua-specific `LANG_ENTRY`/`LIFECYCLE` entry.
  - `builtin:test-name` — §11.
  - `builtin:lifecycle` dunders: Lua is in `DUNDER_LANGS` (roots.rs:218), but `is_dunder` requires a `__` prefix **and** suffix (roots.rs:967-969), so Lua metamethods (`__index`, `__call`, `__tostring`, `__gc`) never match. `CONVENTIONAL_METHODS` (`initialize`, `to_s`, …, roots.rs:162-170) applies by name.
- **Not roots (gaps)**: the table a module `return`s is not an export (no `ExportRecord`s; `exports: none`), so a library's public API with no in-tree caller reads as dead; global functions are not public; framework callbacks outside the rules (OpenResty `*_by_lua` directives, Lapis, Defold, …) are not rooted. LÖVE (`love2d`) and Luanti callbacks are root marks, and Kong/APISIX phases and Neovim `setup` are entries (§10).
- **Confidence caps**: `implements-external-contract`, `macro-generated` and `reflection` never apply (no overrides, macros or dynuse for Lua). Unresolved same-name sites lower findings to `low` (`ambiguous-site-in-same-file` evidence; fixture p1 `Animal:sound`, `Dog:sound`).
- **False findings observed in fixture p1** (0.11.0): `run2` (passed to `pcall`; fixed by WS26 value references), `dynamic` (called via `_G["dynamic"]`), `cb` (stored in a local), `outer`/`inner` (mis-bound, §07; still reproduced on 0.13.3, fixture `lang-docs/lua/a`).

## 13. Builtins & stdlib tables

- `crates/cgg-core/src/stdlib/lua.txt`: 123 lines, 123 names (`abs` … `yield`), loaded as `("lua", parse(LUA))` (stdlib.rs:200, 241). Names are bare members and module tables (`string`, `table`, `math`, `io`, `os`, `coroutine`, `debug`, `utf8`, `package`) plus globals (`print`, `pairs`, `ipairs`, `pcall`, `xpcall`, `setmetatable`, `require`, `load`, `dofile`, `getfenv`/`setfenv`, `unpack`, bit ops `band/bor/bxor/bnot/lshift/rshift`).
- Fixture p1: `setmetatable`, `print`, `string.format`, `table.insert`, `pcall`, `select` → `stdlib_calls` (`name_screen_applied: stdlib`); `assert.are.equal` (luassert, fixture p1 spec file, receiver `assert.are`) is also screened as stdlib although `equal` is not in lua.txt (`assert` is). It is rule (a): the receiver's head `assert` is in lua.txt (`module_is_stdlib`).
- **Missing names**: `loadstring` (Lua 5.1/LuaJIT) is absent → fixture p1 `loadstring` goes to `external_calls`. `bit32.*`, LuaJIT `bit.*`/`ffi.*`, `jit.*`, `ngx.*`, `vim.*` are not stdlib (`ngx.say` → external, fixture p2).
- `external.rs:192-200` splits a dotted bare name (`table.insert`) on the last `.`/`:` so receiver rules apply uniformly.
- `--include-stdlib` / `--include-external`: mint `<stdlib>::print`, `<stdlib>::string::format`, `<external>::cjson::encode`, `<external>::util.sub::deep`, `<external>::_G['dynamic']` etc. (fixture p1 mermaid).
- No `rust_types`-like table, no `CAST_INTRINSICS`/`CONSTRUCTING_METHODS` Lua entries, no implicit packages (grep).

## 14. Confidence & certainty

- **high** observed for: intra-file single-candidate bare calls (`run → helper_str`, `outer → inner`), intra-file receiver-narrowed member calls (`M.decode → M.helper`), the positional/lexical picks (§07), and require-bound module members (`resolve_lua` returns `Scoped::Bound { certain: true }`, modules.rs:1799; fixture p1 `util.decode`, `util:encode`, `pkg.run`, all `cross-file:imports` high).
- **medium**: by-name cross-file matches with an untyped or deeper receiver (`a:speak()` → `Animal:speak`, `util.sub.deep()` → `M.sub.deep`, `obj.a.b:c()` in fixture p2). Mermaid marks these with `?` (fixture p1: `N15 -->|?| N9`, `N15 -->|?| N5`).
- No typed-receiver (`OwnerFacts`) path exists for Lua, so a member call through a variable is never high unless the name is unique in the calling file.
- **False high** observed: the use-before-local-declaration mis-binding (§07) is emitted at high.
- **`uncertain` cause**: since 0.17.0 a `medium`/`low` edge in `-t json` carries an `uncertain` cause (`Uncertainty`, `cgg-core/src/graph.rs:68`). For Lua, fixtures (0.17.0, `b/lua/unc`, `b/lua/lb`) give `candidates` (a bare name two required copies define), `shared-include` (a `require` path two files share, only one defining the name), `name-only` and `out-of-scope` (another function's nested `local function`).
- `unique_owner_names` treats Lua owner paths as per-file (cross_file.rs:6065).

## 15. Dynamic use & reflection

- **dynuse**: Lua has no entry in `REFLECTIVE` (plugins/dynuse.rs:26-57; Python, Ruby, Java, C#, JS, TS, PHP, Go only). Nothing caps a Lua finding for reflection.
- `_G["name"]()`, `_G[name]`, `rawget(_G, "f")`, `M[method](...)`, `load("return f()")`, `loadstring`, `dofile`, `setfenv`, `debug.getinfo` — none produce edges or doubt signals. Fixture p1: `dynamic` (called only through `_G["dynamic"]`) is a medium dead finding with no reflection evidence.
- Module loads: `DYN_MODULE_LOADERS = ["require","importScripts","import_module"]` (facts.rs:165) is consumed only by languages with dynuse capture; Lua's `require` is handled as an import instead.
- `__index`/`__call` metamethod dispatch is not modelled (§06).

## 16. Known gaps & limitations

- **`openresty` gap** (rules.rs:~8630): nginx `*_by_lua*` directives are not parsed. ~~Stale `kong` gap text~~: `kong` phase methods are entries since 0.14.0.
- **CHANGELOG follow-ups**: CHANGELOG.md:1349-1350 ("Not covered (WS14) … Lua module tables (`function M.f` is not extracted, WS8)") — superseded by CHANGELOG.md:863-868 which split names and added module binding; module tables returned as literals remain unextracted (fixture p2 `ret.lua`). Registrar capture, deliberately not added at 0.11.x, exists since 0.14.0.
- **Unsupported constructs found while cataloguing** (all fixture-confirmed unless marked):
  1. Anonymous functions are not callables (callbacks, route tables) → calls inside them at top level are orphaned, except closures handed to a registrar (busted `describe`/`it`, 0.14.0), which are `handler_at_<line>` callables.
  2. Anonymous functions in a `return { f = function() end }` table produce no callables (named fields are `module_returns`).
  3. Use of a name before a later `local` of the same name in the same function binds to the later local at high (lexical narrowing ignores declaration order).
  4. No `self`/constructor typing; `setmetatable` inheritance invisible; chained calls on returned objects unresolved.
  5. ~~Value references never recorded~~ — fixed by WS26 (0.11.1), §03.
  6. Nested function qns carry no enclosing scope (`h` and `h`), since `scope` is never pushed (lua.rs:37, 54-60).
  7. `toplevel:invocation` roots every same-simple-name callable tree-wide (`run()` roots `P.run`).
  8. Metamethod dunders never root (is_dunder needs `__` suffix).
  9. Inline `require("m").f()` and deeper `m.sub.f()` are not module-scoped.
  10. No Lua dynuse, no visibility (`local function` ≠ private), no exports, `loadstring` missing from stdlib (the busted test harness exists since 0.14.0).
  11. `.luau`, `.nse`, `.rockspec` not detected.
  12. A requiring file's bare call reaches the required file's `local function` at medium (fixture `lang-docs/lua/b`; still at 0.17.0, `b/lua/lb`: `run -> hidden` medium `name-only`), contrary to CLAUDE.md.
- **Tests that are weak**: `extracts_references` (lua.rs:672) asserts nothing ("just verify extraction works"). No ignored Lua tests (grep `#[ignore]` near Lua tests finds none; unverified across all crates).

## Summary scorecard

| section | support | one-line note |
| --- | --- | --- |
| 01. Detection & parsing | partial | `.lua` + `lua`/`luajit` shebangs; no `.luau`/`.nse`; depth/minified gates apply |
| 02. Callables extracted | partial | named, local, table-field, colon, assigned and named-table-literal functions; anonymous fns missing except registrar handlers (`handler_at_<line>`); returned literal tables missing; nested qns unscoped |
| 03. Call-site forms | partial | bare/dot/colon/string/table-arg calls, value refs, member aliases; no arity, chained/dynamic-index calls unresolved |
| 04. Imports & module resolution | partial | `require` → file via module path incl. `init.lua`, high binding, block-scoped `local` requires (0.16.1), returned-table fields, member aliases, external refusal; no deeper paths, inline require, package.path |
| 05. Type inference & receiver typing | none | no locals/self/constructor typing; textual receiver narrowing only |
| 06. Inheritance, dispatch & overloading | none | no metatable inheritance, not in INHERITANCE_LANGS; bare calls never reach members |
| 07. Scoping & shadowing | partial | LUA_SPEC locals, lexical + positional shadowing; use-before-local mis-binds at high |
| 08. Macros, preprocessor & codegen | n/a | Lua has no macros; load/loadstring not followed |
| 09. FFI & cross-language links | none | no LuaJIT FFI / C API / luaopen links |
| 10. Frameworks & entry points | partial | kong, apisix-plugin, neovim-plugin enumerate; luanti, love2d root marks; openresty gap |
| 11. Test harness entries | partial | busted enumerates `describe`/`it` closures; `test_`/`Test` name roots; `_spec.lua`/`_test.lua` and `spec/` tagging; no LuaUnit |
| 12. Dead-code analysis | minimal | Degraded class, max medium; value refs observed; LÖVE/Neovim/Kong callbacks rooted; no exports; false roots/findings from name-keyed top-level rule |
| 13. Builtins & stdlib tables | partial | 123-name lua.txt; `loadstring`, `bit32`, LuaJIT/ngx/vim missing |
| 14. Confidence & certainty | partial | high for intra-file and require-bound members; medium + `?` for by-name; one false-high path |
| 15. Dynamic use & reflection | none | no dynuse for `_G[...]`, `load`, `rawget` |
| 16. Known gaps & limitations | n/a | 11 gaps listed above |
