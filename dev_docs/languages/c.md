# c

> 0.17.1 (`integrate/0171`, 2026-12-08): the C-family step 1d by-name fallback stays inside the caller's separately licensed component (a directory holding `LICENSE`/`COPYING`/`COPYRIGHT`), unless the caller includes one of that component's headers (§04).
>
> Re-checked against 0.17.0 (2026-12-08): a suffix several header copies match picks the nearest include root, and only a sole match or sole best ancestor root is `high` (0.16.1, §04, §14); `medium` edges carry an `uncertain` cause (§14). `file:line` citations were moved with the code through the 0.15.1→0.17.0 diff; ones marked as drifted before still may be.
>
> Re-checked against 0.15.1 (2026-12-04): embedded-SQL hosts `.sqc`/`.pgc`, the `parse_source` macro rewrite, function-defining macros (`C_FN_DEFINING_MACROS`), the 0.14.0 C rules (GLib, Zephyr, ztest, ESP-IDF, FreeRTOS, CMSIS, STM32 HAL, Arduino, Redis/SQLite modules), `Reset_Handler` and the embedded-SQL FFI link are added; closed and partly closed gaps in §16 are marked. Revised 2026-11-25 against cgg 0.13.3: C now has a locals table (parameters and block-scope declarators shadow functions), general function-value references (`c_values.rs`), same-file preprocessor alternatives bound at `medium` (`preproc_branches`), a consumer for unreachable regions, a `libfuzzer` harness and declared return types; the sections on scoping, value references, alternatives, tests and dead code are corrected accordingly. `file:line` citations not otherwise revised date from the 0.11.0 audit and may have drifted.

The C plugin (`CPlugin`, `crates/cgg-lang/src/plugins/c.rs`, 634 lines including inline tests) parses `.c`, `.h`, `.sqc` and `.pgc` files with the crates.io grammar `tree-sitter-c` (`tree_sitter_c::LANGUAGE`, c.rs:35-37). Nothing is vendored. A single recursive `CWalker` (c.rs:86-385) does the following:

- Records `function_definition` bodies, prototypes (`declaration` with a function declarator) and function-like `#define`s as `FreeFunction` definitions.
- Records quoted `#include "…"` as `include` imports and `<…>` as `system-include` imports.
- Records `call_expression` sites whose callee is an identifier or a `field_expression`.
- Runs the registrar-argument capture for the C runtime callback verbs.

After the walk the plugin (c.rs:56-70):

- when `ExtractCtx::reference_sites` is set (`--reference-edges`, or `--dead-code`), collects function names in value position with `c_values::collect` (value references, plus `data_members` and `type_names` for the prune);
- collects item-position macro invocations (`c_macro::scan_invocations`);
- under `--dead-code`, collects statements after a terminator (`cfg::unreachable_after_terminator(&C_LIKE)`);
- marks which `#if`/`#ifdef`/`#elif`/`#else` branch holds each definition (`preproc::mark`, recorded as `DefRecord::preproc_branches`).

Parameters and block-scope declarators are collected by the shared locals pass (`locals::collect_c`, locals.rs:647).

The plugin declares one signal only, `unreachable: true` (c.rs:28-33). It does **not** declare `visibility`, `attributes`, `exports`, `impls`, `value_refs`, `test_defs` or `dyn_uses`. There is no `resolver_kind` override, no `ts_language_for`, no `max_line_bytes` and no `shebangs`.

C-specific resolution is C-family code shared with C++ and Obj-C (`cgg_core::same_family(lang, "c")`, lang_family.rs:28). It lives in:

- `cgg/src/lib.rs:870-892`: function-macro expansion, then prototype unification.
- `cgg-resolve/src/cross_file.rs`:
  - the `include` / `system-include` closure (1789-1827, 3385+);
  - `c_include_copies` (7259-7360);
  - the language-family retry (7366+).
- `ffi.rs`: the asm↔C pass (36-186) and the `c-abi` source-language gate (698).
- `deadcode/roots.rs`: `LANG_ENTRY` (27) and the `toplevel:macro-invocation` rule (616-660).

Fixtures cited below are under `<scratch>/parity/c/` (f1 … f12). Each was run with `target/release/cgg` 0.11.0 using `-t json -o out.json`, and dumped with `show.py` in the same directory. `--dead-code` runs used `--dead-code-format json --dead-code-confidence low`.

## 01. Detection & parsing

- **Extensions `.c`, `.h`, and the embedded-SQL hosts `.sqc`/`.pgc`** (c.rs:26). In the embedded-SQL hosts, `EXEC SQL …;` statements are blanked before parsing (`cgg_lang::embedded_sql`, c.rs:37-45). Fixture f1: `detected_via: "extension:.c"`; fixture (0.15.1) `b.sqc`: `detected_via: extension:.sqc`, `parse_status ok`, `run → helper` high.
- **`.h` disambiguation** (`header_verdict`, detect.rs:382). It applies to any `.h`, whichever plugin matched the extension first (detect.rs:104-108, 118-120). The order is:
  1. **Content sniff of the first 256 KiB** (`has_cpp_content`, detect.rs), after comments and strings are stripped. Of code only a C++ compiler reads (`#ifdef __cplusplus`) beside C code, only the first 8 KiB counts, and there only a namespace, a template, a class with a base, an access specifier or a virtual member counts (`defines_cpp`). The following make the file C++ (`header-content:cpp`):
     - a C++ stdlib include;
     - `namespace`, `template<`, `enum class`, a base clause or an access specifier;
     - `using`, `constexpr`, `noexcept` or `::`;
     - a `virtual` member;
     - a struct with a member function, a constructor, a reference or defaulted parameter, an `operator` function or `class X;` (`header_sniff::declares_cpp`);
     - a raw string `R"(…)"`.

     `extern "C"` deliberately does not count (detect.rs:266-268). Tests: `h_with_namespace_detected_as_cpp`, `h_with_template_detected_as_cpp`, `h_with_class_inheritance_detected_as_cpp`, `h_with_using_detected_as_cpp`, `h_enum_class_detected_as_cpp`, `h_constexpr_and_noexcept_detected_as_cpp`, `h_scope_resolution_detected_as_cpp`, `header_with_virtual_members_is_cpp`, `pure_c_header_stays_c`, `extern_c_header_stays_c`, `cpp_keyword_inside_comment_does_not_trigger`, `bitfield_struct_stays_c`, `include_next_of_c_header_stays_c` (detect.rs:747-1092).
  2. **Sibling heuristic.** A same-stem `.cpp/.cc/.cxx/.hpp/.hh/.hxx/.C` file in the same directory makes the header C++ (`header-heuristic:cpp`, detect.rs:235-255). Tests: `header_sibling_picks_cpp`, and `header_disambiguation_prefers_cpp_when_sibling_exists` (cgg/tests/detect.rs:88).
  3. Otherwise the header is **C** (`header-heuristic:c`). Test: `header_without_cpp_sibling_is_c`. Fixture f5: `plain.h` → `c header-heuristic:c`; `cppish.h` (`namespace n {…}`) → `cpp header-content:cpp`.
- **Obj-C headers are not recognised**: an `@interface` header is parsed as C. Fixture f11: `Foo.h` → `c header-heuristic:c`, `parse_status: error`. `has_cpp_content` has no Obj-C sniff, and the Obj-C plugin claims only `.m`/`.mm` (objc.rs:15-17).
- **CUDA `.cu`/`.cuh` are not claimed by any plugin.** Fixture f11: `k.cu` is skipped as `unknown-extension`. The C++ plugin's extensions are `.cc .cpp .cxx .C .hpp .hh .hxx` (cpp.rs:33-35).
- **Shebangs**: none. Fixture f5: an extensionless file starting `#!/usr/bin/tcc -run` → `unknown-extension`.
- **Content detection**: none beyond the `.h` rule.
- **Grammar**: one grammar, with no dialect switch.
- **Re-parse/fallback**: no `#if` blanking (unlike C#). Since 0.14.0 `parse_source` hands the grammar a same-length rewrite with an export macro between `struct` and the name and a calling-convention macro between the return type and the name blanked (`c_family::parse_rewrite`, c_family.rs:323), and `EXEC SQL` blanked in `.sqc`/`.pgc`; extraction still reads the original bytes. Fixture (0.15.1): `int MYCALL api_fn(int x)` → callable `api_fn`, and `main → api_fn` high. A file with syntax errors is still extracted with `parse_status: "error"`. Fixture f1: `util.c` with a `;`-less `DEF_GETTER(x)` is `error` but its five functions are extracted.
- **Macro-swallowed headers.** A macro invocation with no `;` before a function makes the grammar fold the real header into the declarator. `swallowed_header` (c.rs:516) recovers the function name, and the swallowed `helper(void)` is not recorded as a call. Test: `a_macro_invocation_without_semicolon_does_not_swallow_the_next_function`. `LIST(DECL)` parsed as a `macro_type_specifier` return type is handled at c.rs:195-203.
- **Depth skip**: shared. A tree deeper than `MAX_TREE_DEPTH` (4,000) is skipped as `SkipReason::TooDeep` (cgg/src/lib.rs, `cgg_lang::exceeds_depth`). Test: `deep_nesting.rs` (a 3,000-term `sum.c` still extracts `h`, line 100-110).
- **Minified handling**: `max_line_bytes` is not overridden. The generic rule that skips locals on lines over 2,000 bytes applies to the C locals table. The `--skip-minified` behaviour is generic and was not exercised for C (unverified).
- **System-header classification**: `is_platform_header` (cross_file.rs:4069+) knows C11/POSIX names and prefixes (`sys/`, `bits/`, `linux/`, `asm/`, `netinet/`, `mach/` …). It decides which `<…>` includes are never followed (§04).

## 02. Callables extracted

Every C callable except a function-defining-macro definition (below) is `DefVariant::FreeFunction` (kind `function`), with `qualified_name == simple_name`. There are no owners, scopes or file prefixes (c.rs:206-222, 237-249, 296-308). Two `static` functions of the same name in different files have identical QNs and are told apart only by file. Fixture f2: `dup_static` appears in both `a.c` and `b.c`.

Supported:

- **Function definition** `int add(int a, int b) { … }` → node with `has_body: true` (c.rs:170-223). Test `function_definitions_extracted`. Fixture f1.
- **K&R definition** `int knr(a, b) int a; int b; { … }` → node `knr`. Fixture f2.
- **Variadic** `int vfn(const char *fmt, ...)` → node. Fixture f2.
- **Pointer-returning and function-pointer-returning functions** `char *make(void)`, `static const char **two(int)` and `int (*get(void))(int)` are named by looking through the pointer, parenthesis and attribute declarators (`fn_name_from_declarator`, c.rs:262-285). A macro-built name `RET NAME_MACRO(f)(…)` → `f` (`ETHR_ATMC_FUNC__(xchg)` → `xchg`). Test `pointer_returning_functions_are_named_and_pointer_variables_are_not`. Fixture f2 `getter`.
- **Prototype** `int add(int a, int b);` and `char *proto(void);` → node with `has_body: false` (c.rs:225-254). Test `prototype_recorded`. It is then removed when a body with the same name and parameter list exists anywhere in the C family (`unify_declarations`, cpp.rs:1648+, called from cgg/src/lib.rs:892). Prototypes with no body in the tree survive as nodes. Fixture f8: `rs_add` and `asm_fn` in `ffi.h` are nodes.
- **Function-like macro** `#define SQUARE(x) ((x)*(x))` → `FreeFunction` with attribute `macro` (c.rs:287-312). It is also recorded as an `FnMacro` for expansion. Object-like `#define X 1` is not a callable. Fixture f1 `SQUARE ['macro']`.
- **Macro-generated functions**: `#define DEF_GETTER(n) int get_##n(void) {…}` invoked at file scope as `DEF_GETTER(x)` → node `get_x` with attribute `macro:DEF_GETTER` (c_macro.rs:777-893). See §08. Fixture f1 `get_x ['macro:DEF_GETTER']`; fixture f9 `made_a`, `made_b`.
- **GCC nested functions** `int outer(void) { int nested(int y) {…} return nested(2); }` → node `nested`, bound intra-file at high. Fixture f6.
- **`static inline` in a header** → node in the `.h`. Fixture f1 `inl`.
- **Function-defining macros from outside the tree** (`cgg_core::stdlib::C_FN_DEFINING_MACROS`, `c_family::fn_macro_def`, 0.14.0): `PHP_METHOD(C, m) {…}` → `C::m` (kind method), `ZTEST(s, t)` → `s::t`, `BPF_KPROBE(name, …)` → `name`, Criterion `Test(s, t)` and Unity Fixture `TEST(g, t)` likewise. The invocation text is kept as an attribute. Fixture (0.15.1): `PHP_METHOD(Redis, get) {…}` → `Redis::get` with attribute `PHP_METHOD(Redis, get)`, and `Redis::get → h` high.
- **Functions under `#if 0`** are extracted like any other, because the grammar parses both branches. Fixture f9: `disabled` (inside `#if 0`) is a node, and `caller → disabled` is **high**.
- **`#ifdef`/`#else` alternatives** produce one node per branch. Fixture f9: `dbg` at lines 5 and 7. Fixture f2: `plat` at lines 8 and 10.

Not supported or partial:

- **No visibility**: `visibility` is always `""` (c.rs:215, 246, 305), so `static` vs external linkage is not recorded. Fixture f1: no `vis` column on any C node.
- **No `__attribute__`/`__declspec` attributes**. A plain definition's `attributes` is empty; only a fn-like `#define` (`macro`), a macro-generated function (`macro:<NAME>`) and a function-defining-macro definition (its invocation text) carry one. `__attribute__((constructor))`, `__attribute__((weak))`, `__declspec(dllexport)` and `__global__` are all dropped. Fixture f2: `init_ctor` has no attributes.
- **Prototypes whose parameter text differs from the body are not unified.** `unify_declarations` matches on `overload_key(signature_hint)`. Fixture f2: header `int apply(int (*f)(int), int x);` vs body `int apply(cb_t f, int x)` → **two `apply` nodes** (`a.h:2` and `a.c:13`).
- **A prototype whose bodies live in more than one other file is kept** (cpp.rs:1399-1415, the cuda-samples rule). Calls through the header bind to the bodyless prototype. Fixture f4: `go → solve@inc/api.h` (high); `p1/solve.c` and `p2/solve.c` get no edge.
- **Function-pointer variables, struct members and typedefs** (`int (*fp)(int);`, `struct ops { int (*run)(int); }`, `typedef int (*cb_t)(int);`) are not callables. Test: the `fp` assertion in `pointer_returning_functions_are_named_and_pointer_variables_are_not`.
- **No closures or lambdas** (C has none); Apple blocks `^{}` are not handled (no code path; unverified).
- **No `DefRecord::conditional`**, but `preproc::mark` records each definition's `#if`/`#ifdef`/`#elif`/`#else` branches in `DefRecord::preproc_branches` (preproc.rs:53), which intra-file resolution reads (§07).

## 03. Call-site forms

`record_call` records only a `call_expression` whose `function` field is an `identifier` or a `field_expression`. It records `name` and `receiver_hint` (the argument text before `.`/`->`), and nothing else. There is no `arity`, `arrow`, `path_receiver`, `typed_receiver` or `paren_less` flag. Value references come from the separate `c_values` pass below.

Supported:

- **Bare call** `add(1, 2)` → `RefRecord{name:"add"}`. Test `call_expressions_captured`. Fixture f1.
- **Field / arrow call** `ptr->run()` and `o.run(3)` → `name:"run", receiver_hint:"ptr"`. Test `call_expressions_captured`. Fixture f1: `run` with `receiver_hint` `o` and `p`. A chained `n->next->fn()` → `name:"fn", receiver_hint:"n->next"` (fixture f2, external bucket).
- **Macro call** `SQUARE(3)` is a `call_expression` in tree-sitter-c and is recorded like a call. Test `macro_call_looks_like_call`. Fixture f1: `main → SQUARE` high.
- **Registrar arguments (value refs).** A function named by identifier in a call to a registrar verb becomes a `VALUE_REF_HINT` reference with `context` = the verb (c.rs:142-149 → `registrar::capture`, registrar.rs:424+). The verbs come from `rules::registrar_verbs_for("c")` (registrar.rs:431-436): the `c-callbacks` (`signal`, `atexit`, `pthread_create`, `qsort`, …), `glib-signals`, `zephyr`, `redis-module`, `sqlite-ext`, `esp-idf` and `freertos` rules, plus user verbs. An argument written `&f`, cast, or wrapped in an ALL-CAPS cast macro (`G_CALLBACK(f)`) is captured (0.14.0). Fixture (0.15.1, `--reference-edges`): `signal(SIGINT, &h)` → `main → h` and `atexit((void(*)(void))bye)` → `main → bye`, both references at medium. Test `functions_passed_to_runtime_registrars_are_value_refs` (`log_it(g)` is not captured). Fixture f5 with `--reference-edges`: `main → worker` and `main → bye` are edges with `via: reference`, at medium.
- **Swallowed header is not a call** (c.rs:112-118, 138-141). Test `a_macro_invocation_without_semicolon_does_not_swallow_the_next_function`.
- **Function values (WS26).** Under `--reference-edges` or `--dead-code`, `c_values::collect` (one cursor walk, c_values.rs:46) records a function name in an argument (not of a registrar verb or an ALL-CAPS macro-style callee), an initializer list, an initializer or assignment value, or a `return`, also through `&`, casts and `?:`, as a `value_ref`. Names a local in scope binds are pruned through the locals table; names the function assigns to and file-scope variables are skipped; a type keyword, standard type (`C_TYPE_NAMES`) or `typedef`/tag the file or its include closure declares is never a value; a bare name some struct the file can see declares as a field is data unless the file defines the function. Fixture (2026-11-25, `lang-docs/c/f1`, `--reference-edges`): `fp = twice` and `run_all(hook)` give `caller → twice` and `caller → hook` edges with `via: reference` at **high**; a file-scope `static const struct ops tbl = { lonely };` roots `lonely` under `--dead-code` (`toplevel:invocation`, `lang-docs/c/f2`).
- **`EXEC SQL CALL p`** in `.sqc`/`.pgc` → a `sql-call` view ref, linked to the SQL procedure `p` as an `embedded-sql` FFI edge (§09). `PREPARE`/`EXECUTE IMMEDIATE` mark the function `dynamic-sql`.
- **Macro credit references.** A file-scope invocation of a function-like macro gets a `RefRecord{macro_call: true}` at its first byte (c_macro.rs:917-958).

Not supported:

- **Calls through a parenthesised or computed callee** are dropped (`_ => return`, c.rs:371). Examples: `(*fp)(6)`, `getter()()` (outer call), `table[i](x)`. Fixture f1: `(*fp)(6)` appears in no bucket. Fixture f2: only the inner `getter` of `getter()()` is recorded.
- **No arity recording**; C is not in `OVERLOAD_ARITY_LANGS` (type_hints.rs:2635).
- **Calls written inside a `#define` body are not recorded**: `preproc_function_def` returns without walking its children (c.rs:127-133). Fixture f6: `#define LOG(...) do_log(__VA_ARGS__)` gives `k → LOG`, but no edge to `do_log`.
- **Explicit generics, operators, constructors and paren-less calls**: not applicable to C.
- **`_Generic` selections**: not handled specially (no code; unverified).

## 04. Imports & module resolution

Supported:

- **Not block-scoped**: `#include` is textual, so everything after it in the translation unit sees it (the `c` row of `SCOPED_IMPORTS_NA`, `crates/cgg/tests/scoped_imports.rs`).
- **`#include "x.h"`** → `ImportRecord{kind:"include"}` (c.rs:319-332). Test `include_directive_captured`. In cross_file.rs:1943-1960 every definition of the included file goes into `direct_imports`. The closure is followed transitively to **depth 8** (`collect_include_defs`, cross_file.rs:4246+), memoised per translation unit by best remaining depth.
  - The path is resolved against the includer's directory, lexically normalised for `..` segments, then matched by exact path, then by suffix over the same-basename files. Since 0.16.1 a suffix several files share picks one copy the way a compiler's include path would (`nearest_include_root`, cross_file.rs): a copy outside test and mock code first (unless the includer is test code with its own mocks), from a program's own directory a copy outside another program's directory first, then an include root that is an ancestor of the includer's directory (nearest first), then the fewest directories climbed and descended, then a root an earlier include of the translation unit used, then the lowest path. Only a sole match or a sole best ancestor root is certain; any other pick, and anything reached only through it, is `medium` with `uncertain: shared-include`. Fixture `docs-fx/a/c/f1`: `src/x/use.c` including `"foo/a.h"` with copies under `include/`, `src/` and `tests/mock/` binds `src/foo/a.h` (an ancestor root) at high; with the `src/` copy removed it binds `include/foo/a.h` at medium (`shared-include`), never the mock.
  - Tests:
    - `c_include_header_resolves` (cgg/tests/resolve.rs:576);
    - `c_parent_relative_include_resolves_to_the_named_header` (resolve.rs:4493), where `../common/util.h` beats a decoy `aaa/common/util.h`.
  - Fixture f1: `main → add`, `dupstr` and `inl` are all `cross-file:imports`.
- **`#include <x.h>`** → `ImportRecord{kind:"system-include"}` (c.rs:333-351). It is **followed like a quoted include** unless `is_platform_header` says it is a toolchain header (cross_file.rs:4069). Test `angle_include_follows_an_in_tree_header_but_not_a_vendored_libc` (resolve.rs): `<helper_cuda.h>` binds and `<stdio.h>` never binds to a vendored `printf`. The system include also feeds framework detection (§10).
- **Several same-QN definitions reachable through the closure.** `c_include_copies` (cross_file.rs:9612) keeps only those in the calling file or in a file the closure includes.
  - A closure holding only a prototype reaches the single body elsewhere, if there is exactly one (fixture f4: `shared_impl`, high).
  - Bodies all in one outside file are treated as preprocessor alternatives and bound **once, to the last** (fixture f2: `use → plat@a.c:10` **high**).
  - Several definitions in one in-closure file bind once, to the last (fixture f10: `f → ASSERT@dbg.h:4` **high**, while `t/t.h`'s unrelated `ASSERT` is excluded).
- **Cross-language family lookup.** A miss in `"c"` retries the QN under `cpp` and `objc` (`lookup_with_reexports`, cross_file.rs:8547+), so a C++ file including a C header reaches the `.c` body.
- **Step 1d global fallback.** When the file's include closure contributed at least one name (`has_imports`), an unresolved bare name with at most 3 same-language candidates that is not in `stdlib/c.txt` binds by name at **medium** (cross_file.rs:7103-7161). Fixture f2: `use → noproto`, `knr`, `vfn` and `getter` are medium even though `a.h` does not declare them.
  - **Stays inside the caller's library** (0.17.1, C, C++ and Objective-C). A directory holding a license file (`LICENSE`, `COPYING`, `COPYRIGHT`, …) is a component root (`components::ComponentRoots`, `crates/cgg-resolve/src/components.rs`); step 1d refuses a definition in a separately licensed component beside the caller's (two components neither of which contains the other), unless the caller's include closure reaches a header of that component (libarchive calling liblzma through its api header). An inner component, or the tree's own root license, changes nothing. Of the rest it keeps the copies sharing the most directories with the caller, applied only to copies of one qualified name, and the binding is never `high`. Fixture `target/scratch/fx0171docs/cc` (`a/LICENSE`, `b/COPYING`): `a/x.c` calling `sem_thing()`, defined only in `b/y.c`, binds nothing; with `b`'s license removed it binds `medium` (`name-only`). Tests `c_by_name_call_stays_inside_its_own_library` and `c_by_name_call_reaches_a_library_whose_headers_it_includes` (`crates/cgg/tests/resolve.rs`). Before 0.17.1, on zig's `lib/libc` musl sources this step bound mingw's and glibc's `pthread_setcancelstate`, `sem_init`, `__fstatat` and kin.
- **Object-like macro receivers** (`#define THEKERNEL Kernel::instance`): type_hints.rs:638 applies to `"c" | "cpp"`, but only the C++ plugin fills `macro_aliases` (cpp.rs:681). For C the branch is inert.

Not supported:

- **A file whose includes resolve to nothing gets no global fallback.** Fixture f6: `noinc.c` (no includes) calling `hidden()`/`counter()`, which are defined only in `lib.c`, gives `candidates-in-other-files`. `shadow.c` with `#include "nothing.h"` (missing) gives the same.
- **A macro-generated function is not reachable without a prototype.** Fixture f1: `main.c` calling `get_x()` (generated in `util.c`, not declared in `util.h`) gives `no-candidate-in-file`. `macro:` definitions are kept out of by-name fallback.
- **No `FileFacts::packages`, manifests, `heads.rs` external-module refusal or `not-in-imported-module`.** heads.rs:171 and :194 add C-family `cpp_scopes` from `field_types`, `type_aliases` and `::` QNs, none of which the C plugin produces. The `external` bucket for C is only the post-hoc classification "name defined nowhere in the tree and not stdlib" (cgg-core/src/external.rs:1-35). Fixture f1: `fp` and `run` are `name_screen_applied: external`.
- **Re-exports and aliases**: not applicable to C.
- **`#include` of a computed path** (`#include MACRO`) is not recorded: the path node is neither `string_literal` nor `system_lib_string`.

## 05. Type inference & receiver typing

Almost none for C:

- The plugin records no `local_types`, `field_types`, `type_aliases`, `scoped_types` or parameter types. `macro_aliases` is filled only by the C++ plugin (cpp.rs:724).
- C is in `TYPE_FIRST_RETURN_LANGS` (type_hints.rs:4539), so a declared return type in front of the name is read; but since C member calls are never typed (next bullet), this changes no C edge. Fixture `lang-docs/c/f2`: `make()->run(2)` with `struct ops *make(void);` still binds the free function `run` by name at medium.
- The locals table (`locals::collect_c`, §07) carries bindings for shadowing, not types.
- Struct-member chains (`kernel->streams->run()`) are typed only for `facts.language == "cpp"` (type_hints.rs:576).
- No casts (`CAST_INTRINSICS` lists only cpp and scala, stdlib.rs:35-46) and no constructions.
- No `declared_type` reading, no closure typing, no implicit or weak receivers.

Consequence: field and arrow calls go through name-based lookup only. Fixture f4: `p->run(1)` and `o.run(2)`, where `run` is a struct function-pointer field, both bind to the unrelated free function `run@impl.c` at **medium**. These are false edges.

## 06. Inheritance, dispatch & overloading

Not applicable to C, which has no classes, inheritance or overloading. Specifically:

- Not in `INHERITANCE_LANGS` (dispatch.rs:143), so there is no `inheritance_fanout`.
- No `trait_impl_target`, so `--dynamic-dispatch` adds nothing.
- Not in `OVERLOAD_ARITY_LANGS` (type_hints.rs:2635).
- No `member_of_calling_class`, `overrides_below`, `super` or extension methods.
- **Function-pointer "vtables"** (struct of function pointers, the C OO idiom) are not modelled. There is no dispatch from `ops->run()` to the functions stored in `ops`. Fixture f1: `struct ops o = { twice }; o.run(3)` gives no edge to `twice`. Fixture f4: `run` binds by name to an unrelated function. The `c-runtime` gap text (rules.rs:7973+) names this pattern.

## 07. Scoping & shadowing

- **Locals table (WS27)**: `locals::collect_c` (locals.rs:647) records a function's parameters (K&R ones only when a K&R declaration types them), in scope over the definition, and each block-scope declarator (arrays, pointers, function-pointer variables, `static` locals, `for` init declarations) from the end of its declarator to the end of its block. Parameter names inside a function-pointer declarator, a block-scope prototype, a parenthesized name without `*` and a declarator after a parse error bind nothing; file-scope declarations are not locals. A call through a binding is refused as `shadowed-by-local`. A function-like macro is never shadowed (it expands before scope applies). Fixture `lang-docs/c/f1` (2026-11-25):
  - `int h(int (*f)(int)) { return f(1); }` with `f` declared in the included `lib.h` → `f` is `shadowed-by-local`, no edge;
  - `int k(void) { int (*counter)(void) = 0; return counter(); }` → `counter` is `shadowed-by-local`, no edge.
- **No lexical narrowing or positional shadowing** for C.
- **Same-file preprocessor alternatives bind each at medium (WS36).** When every same-named definition in the caller's C file sits in a different branch of one `#if`/`#ifdef`/`#elif`/`#else` chain (nested chains count), a call binds all of them at `medium`; a call inside one branch binds only the alternatives that branch can see (`PREPROC_ALTERNATIVE_LANGS` = `c`, `objc`, intra_file.rs:1069). Fixture `lang-docs/c/f1`: `#ifdef DEBUG static int dbg… #else static int dbg… #endif` with `caller()` in the same file gives `caller → dbg@8` and `caller → dbg@10`, both medium. Still `ambiguous-in-file`: a body outside any conditional beside one inside, two bodies in one branch, two unconditional bodies. Alternatives in an **included** file are still bound once, to the last, at high (§04; fixture `lang-docs/c/f2`: `use → plat@dbg.h:9` high).
- **`static` file scope is not modelled**, because there is no visibility. Step 1d can bind a bare call in `b.c` to a `static` function in `a.c` (unverified for a `static` target specifically). Fixture f2 shows `noproto` (non-static) bound from `b.c` without a prototype in scope.
- **`#if 0` code is in scope** (fixture f9, §02).
- **Conditional definitions**: there is no `DefRecord::conditional` marking; `DefRecord::preproc_branches` serves same-file alternatives, and `c_include_copies` included ones.

## 08. Macros, preprocessor & codegen

- **Function-like `#define` as a callable** with attribute `macro` (c.rs:287-312). Calls to it bind like calls to functions. Fixture f1: `main → SQUARE` is high. Fixture f6: `k → LOG` is high.
- **Function-macro expansion** (`c_macro.rs`, run after all C/C++ files are extracted and before prototype unification; cgg/src/lib.rs:885-890):
  - Only **item-position** invocations are expanded: file scope, outside `NOT_ITEMS` kinds (c_macro.rs:94-123, `scan_invocations` 127-151).
  - The macro used is the last same-named `#define` earlier in the file, else the first one found in the `#include "…"` closure (`INCLUDE_DEPTH` = 8, c_macro.rs:36, 744-754).
  - Expansion is **one level**: `#` stringize, `##` paste, `__VA_ARGS__` and the GNU comma (`substitute`, 483+). Expansions over 64 KiB are not parsed (`MAX_EXPANSION_BYTES`, :34).
  - Only `function_definition`s that parse with no error are kept (`collect_clean_functions`, 898-916). They are tagged `macro:<name>`, given slot spans inside the invocation, and calls in their bodies are re-attributed to them (779-895).
  - Tests: `pastes_and_stringizes`, `variadic_arguments_and_gnu_comma`, `header_macro_generates_functions_in_the_including_file`, `macros_that_define_no_function_or_are_not_visible_generate_nothing`, `arguments_split_on_parenthesis_depth_only`.
  - Fixture f9: `FN_DEF(made_a, 1)` and `FN_DEF(made_b, made_a())` → nodes `made_a` and `made_b`, with `made_b → made_a` high and `use2 → made_b` high.
- **Function-defining macros of known frameworks** (`C_FN_DEFINING_MACROS`, 0.14.0) are not expanded but name the function they define (§02): `PHP_METHOD`, `ZTEST`, `BPF_*`, Criterion `Test`, Unity `TEST`.
- **Credit and name mentions** (`credit`, c_macro.rs:917-988):
  - A file-scope invocation gets a `macro_call` reference to the macro.
  - An invocation that generated nothing records its identifier arguments as `name_mentions` (`via: "macro-arg"`). An argument that is itself a function-like macro is credited instead.
  - Fixture f9: `LIST(DECLARE)` credits both `LIST` and `DECLARE`. Fixture f12 (with `;`): `REGISTER(handler);` roots `REGISTER` (`toplevel:invocation`), and `handler` carries the `name-collides-with-screened-site` evidence.
- **No nested expansion.** Fixture f9: `#define LIST(X) X(alpha) X(beta)` with `LIST(DECLARE)` generates nothing, and `beta` is never declared.
- **Invocations inside function bodies are never expanded** (by design, c_macro.rs:9-11). Fixture f12: `REGISTER2(inside)` inside `main` → `inside` is not credited and is reported dead.
- **A `;`-less invocation before a `static` function goes uncredited.** Fixture f12, first variant: `REGISTER(handler)` followed by `static void inside(void)`. The macro is not credited (`REGISTER` reported dead), and `inside`'s span and `signature_hint` start at the invocation (`"REGISTER(handler) static void inside(void)"`, `start_line` 3).
- **Calls inside a `#define` body are not recorded** (§03; fixture f6: `do_log` is not reached via `LOG`).
- **Object-like macros are not followed** (§04/§05). Fixture f6: `#define ALLOC my_alloc` then `ALLOC(3)` → `ALLOC` lands in the `external` bucket, and `my_alloc` is not reached.
- **`#if`/`#ifdef` are not evaluated.** Both branches are parsed (fixture f9: `#if 0` content is live). Alternatives are reconciled by `preproc_branches` in the caller's own file (§07) and by `c_include_copies` across files (§04).
- **Templates, quote/unquote**: not applicable.

## 09. FFI & cross-language links

- **asm ↔ C** (`ffi.rs` Pass A, 36-186):
  - **asm → C.** An asm `call c_helper` links to a C-family callable of that name. A single leading `_` is stripped only when no C function carries the name as written. The edge is `Via::Ffi("asm-c")` at medium.
  - **C → asm.** A C reference whose name, or the name with leading `_`s trimmed, is an asm label gives `Via::Ffi("c-asm")` at medium. Value and string references are skipped (ffi.rs:131-138).
  - Tests: `a_value_reference_to_an_asm_label_is_not_an_ffi_call`, `an_asm_call_strips_at_most_one_underscore_and_only_when_needed`.
  - Fixture f8: `asm_fn@a.S → c_helper` (asm-c, medium), and `main → asm_fn@a.S` (c-asm, medium) alongside `main → asm_fn@ffi.h` (prototype, high).
- **Rust/C# exports → C callers** (Pass B, ffi.rs:192-266). A `c-abi` export (`#[no_mangle]`, `extern "C"`, `[UnmanagedCallersOnly]`, `dllexport`; ffi.rs:670-675) accepts C-family callers only (`allowed_source_languages`, ffi.rs:920).
  - The edge goes from a **same-named C callable** (in practice the C prototype node), not from the call site, at `site_line: 0`, medium.
  - Fixture f8: `rs_add@ffi.h → x::rs_add@src/lib.rs` (`ffi`/`c-abi`, medium). `main → rs_add@ffi.h` is high.
- **Embedded SQL** (`.sqc`, `.pgc`; `ffi::link_embedded_sql`, 0.15.0): `EXEC SQL CALL p` links to the SQL procedure `p`, ignoring case (`ffi`/`embedded-sql`; `high` for one target, copies `medium`). `PREPARE`/`EXECUTE IMMEDIATE` put `dynamic-sql` on the host function. Fixture (0.15.1): `run@host.sqc → do_thing@p.sql`, `ffi/embedded-sql`, high.
- **C as an FFI export side: none.** `__declspec(dllexport)` and `__attribute__((visibility("default")))` are not recorded (C callables carry only `macro` and function-defining-macro attributes), so `classify_ffi` cannot fire on a C callable. Host-loaded module entry points are rooted by the `ffi`-kind rules `redis-module` and `sqlite-ext` instead (§10).
- **JNI (`Java_pkg_Cls_m`), PyO3, napi, P/Invoke, wasm-bindgen into C**: no C-side matching. Pass B only links exports that carry a family attribute. A Java `native` method has no family-specific C name matching (no code path found; unverified beyond the grep of ffi.rs).
- **Descriptor links** (protobuf rpc → host language): not applicable to C (no C target in descriptor.rs; unverified beyond grep).
- **Markup code-behind**: not applicable.

## 10. Frameworks & entry points

Rules whose `language` is `"c"` (rules.rs; 14 since 0.14.0, each with a `cpp` twin except `c-runtime`/`c-callbacks`, whose twins are `cpp-runtime`/`cpp-callbacks`). `RuleSpec.language` is a single string, and matching is exact `f.language == rule.language` (frameworks/mod.rs:241, 596, 648), so `cpp` rules never apply to C files.

| rule id | kind | trigger | effect |
| --- | --- | --- | --- |
| `cuda` (rules.rs:6074) | Lifecycle | attribute `__global__` (marker-only rule) | Mints a node per kernel. **Can never fire for C**: the C plugin records no attributes, and `.cu` is not a recognised extension (fixture f11). The live CUDA path is the `cpp` rule (rules.rs:6053) via `cuda_qualifiers` (cpp.rs:2719). |
| `c-runtime` (rules.rs:16854) | Lifecycle | detect on system-include paths `signal.h`, `pthread.h`, `stdlib.h`, `setjmp.h`, `stdio.h`, `unistd.h`, `sys/signal.h` | `node: false`; no attributes, registrars or methods. It exists to **report a coverage gap** (`gap_for`): sigaction handlers, constructor/destructor attributes, ISR vector tables, longjmp targets, and function pointers in variables or struct fields. Fixture f1/f3: listed under "seen, no rules". It can fire only because `system-include` records exist (c.rs:333-351; CHANGELOG line 5043). |
| `c-callbacks` (rules.rs:16885) | Lifecycle | `detect_calls` and `registrars` = `signal`, `atexit`, `at_quick_exit`, `on_exit`, `pthread_create`, `pthread_once`, `pthread_key_create`, `qsort`, `bsearch` | `node: false`. Root-marks the in-tree function named by identifier in the arguments. Fixture f1/f3: `on_sig` (via `signal`) and `cmp` (via `qsort`) are roots with `framework:rule` "invoked by framework rule `c-callbacks:registrar`". The audit reports `recognised c-callbacks (lifecycle, 2 entries)`. |
| `glib-signals` (rules.rs:14267) | Lifecycle | detect `glib.h`, `gtk/gtk.h`, `glib-object.h`, `gio/gio.h`; registrars `g_signal_connect*`, `g_timeout_add*`, `g_idle_add*`, `g_thread_new`, … | Mints an entry node per registration. Fixture (0.15.1): `<framework-entry>::lifecycle::glib-signals::g_signal_connect("clicked") → gcb`. |
| `zephyr` (rules.rs:14300) | Lifecycle | registrars `SYS_INIT`, `K_THREAD_DEFINE`, `SHELL_CMD*`, `DEVICE_*DEFINE`, … | Roots the registered function. |
| `ztest` (rules.rs:13538) | Test | detect `zephyr/ztest.h`; attributes `ZTEST`, `ZTEST_F`, `ZTEST_USER`, `ZTEST_USER_F` | Harness node (§11). |
| `arduino` (rules.rs:14248) | Lifecycle | detect `Arduino.h`; methods `setup`, `loop` (free functions, case-sensitive) | Roots `setup`/`loop`. |
| `redis-module` (rules.rs:14346) | Ffi | detect `redismodule.h`/`valkeymodule.h`; methods `RedisModule_OnLoad`/`OnUnload`; registrars `RedisModule_CreateCommand`, … | Roots the host-loaded hooks and registered commands. |
| `sqlite-ext` (rules.rs:14377) | Ffi | detect `sqlite3ext.h`; methods `sqlite3_*_init`, `sqlite3_extension_init`; registrars `sqlite3_create_function*`, … | Same, for SQLite extensions. |
| `esp-idf` (rules.rs:14404) | Lifecycle | methods `app_main`; event/timer registrars | Roots `app_main` and registered handlers. |
| `freertos` (rules.rs:14437) | Lifecycle | detect `FreeRTOS.h`; methods `vApplication*`; registrars `xTaskCreate*`, `xTimerCreate*` | Roots hooks and task/timer functions. |
| `cmsis-vectors` (rules.rs:14464) | Lifecycle | methods `*_Handler`, `*_IRQHandler` (no detect) | `node: false`; root marks for CMSIS exception and IRQ handlers. |
| `stm32-hal` (rules.rs:14495) | Lifecycle | detect_calls `HAL_Init`; methods `HAL_*Callback` | `node: false`; root marks. |
| `libfuzzer` (rules.rs:16772) | Test | defines `LLVMFuzzerTestOneInput` | Harness node (§11). |

- **member_sources, signature_methods, container_attributes, markup_kinds, visibility_entries**: none for C. C rules do appear in `methods_case_sensitive` (`libfuzzer`, `arduino`) and `methods_are_free_functions` (`arduino`).
- **Registrar verbs**: the `c-callbacks` verbs plus those of `glib-signals`, `zephyr`, `redis-module`, `sqlite-ext`, `esp-idf` and `freertos`, plus any user-supplied rule verbs (`ExtractCtx`). Capture reads `&f`, casts and ALL-CAPS cast macros (`G_CALLBACK(f)`).
- **Program entry roots** (dead code, not framework nodes): `main` (`UNIVERSAL_ENTRY`), plus `_start`, `WinMain`, `DllMain` and `Reset_Handler` (`LANG_ENTRY`, deadcode/roots.rs:31).
- Not covered: `sigaction`, `__attribute__((constructor/destructor))`, longjmp targets, `dlsym` targets other than the Redis/SQLite module hooks, Linux kernel `module_init`/`EXPORT_SYMBOL`, libuv/libevent callbacks (no rule; fixture (0.15.1) `init_ctor` is still a medium finding). GLib signal connects, CMSIS ISRs and the embedded RTOS hooks are covered since 0.14.0 (table above).

## 11. Test harness entries

- **`libfuzzer`** (`language: "c"`, rules.rs:16772; also a `cpp` twin). A file defining `LLVMFuzzerTestOneInput` (or its optional hooks) gets a `<framework-entry>::test::libfuzzer` node with an entry edge to it. Fixture `lang-docs/c/f2` (2026-11-25): `<framework-entry>::test::libfuzzer → LLVMFuzzerTestOneInput`, and under `--dead-code` the function is a `framework:test-harness` root.
- **ztest** (`ztest`, Test, 0.14.0): `ZTEST(suite, case)` bodies are callables `suite::case`, entered from `<framework-entry>::test::ztest`. Fixture (0.15.1): `<framework-entry>::test::ztest → suite::t1`, a `framework:test-harness` root.
- **Criterion** `Test(s, t)` is a callable `s::t` (§02), rooted as `builtin:test-attr` (its attribute matches `TEST_ATTRS` `Test`; no harness node). **Unity Fixture** `TEST(g, t)` is a callable `g::t` but is not rooted (fixture (0.15.1): `grp::t2` reported dead at medium). No rule for cmocka, Check, CUnit, greatest or munit.
- **Name-based test roots** (dead code only): `is_test_name` → `builtin:test-name`, `RootKind::TestEntry`. A `Test` prefix now needs a word boundary after it (WS20). Fixture `lang-docs/c/f1`: `test_one` is a root, `Testament` is not (it is reported dead).
- **Test-file classification** (`classify_test_file`, testfile.rs:51) for `"c" | "cpp"`:
  - names ending `_test.c`, `_test.cc` or `_test.cpp`;
  - names starting `test_`;
  - names containing `_unittest.`;
  - the generic test-directory rule (testfile.rs:126-133).

  Fixture f3: `helper_t` in `test_b.c` is withheld from findings unless `--show-test-findings` is passed.
- **`TEST_CLASS_MEMBERS_ARE_ROOTS`** is python/php/ruby only (rules.rs:27971): not applicable.
- **No `TestRole`** is set by the C plugin (`test_defs` is not declared).

## 12. Dead-code analysis

- **Capability class: `degraded`.** C declares no `visibility` and no `attributes` (c.rs:28-33), and observation can upgrade a signal only if a C callable carries one. Function-like macros carry `macro` and function-defining-macro definitions their invocation text, so a tree with either observes attributes (fixture (0.15.1): `attributes: full`). Visibility never appears, so **every C finding is capped at medium**. Fixture `lang-docs/c/f1` (2026-11-25) capabilities: `class degraded, visibility none, attributes none, value_references full, dispatch none, max_confidence medium`.
- **Root kinds that apply to C**:
  - `builtin:main` for `main`, `_start`, `WinMain`, `DllMain`, `Reset_Handler`;
  - `framework:rule` from `c-callbacks` and the 0.14.0 rules (`zephyr`, `arduino`, `cmsis-vectors`, `stm32-hal`, …), and `framework:entry-node` from `glib-signals` and the `ffi`-kind `redis-module`/`sqlite-ext`;
  - `framework:test-harness` from `libfuzzer` and `ztest`;
  - `builtin:test-attr` (Criterion `Test`, §11);
  - `builtin:test-name` (§11);
  - `toplevel:invocation` for a call outside any function (roots.rs:552-614);
  - `toplevel:macro-invocation`, for a C-family `macro` callable whose name has an unresolved site with no enclosing callable (roots.rs:616-660; fixture f3: `DEF_GETTER` rooted, "macro invoked outside any function at ./util.c:8");
  - `user:roots`.
- **No `ffi:export`, `lang:export`, lifecycle or conventional roots** for C. `LIFECYCLE` has no `c` row, `CONVENTIONAL_METHODS` are OO names, and C records no exports. Host-loaded module entry points (`RedisModule_OnLoad`, `sqlite3_*_init`) are rooted as `framework:entry-node` by the `ffi`-kind rules instead.
- **Evidence and caps seen on C findings**:
  - `language-lacks-dispatch-model`, `language-lacks-visibility`, and `language-lacks-attributes` when no macro is in the tree;
  - `macro-generated` (fixture f3: `get_x`);
  - `name-matches-unresolved-site`;
  - `name-collides-with-screened-site` (fixture f12: `handler`);
  - `incoming-only-from-dead-code` (D002).
- **Unreachable statements** after `return/break/continue/goto/throw` are extracted under `--dead-code` (`C_LIKE`; regions end before any `goto` label). `switch` cases are never flagged (test `c_switch_cases_are_never_flagged`). They are consumed by `cgg_resolve::unreachable`: edges from sites inside them are capped at `medium`, and liveness skips them. Fixture `lang-docs/c/f1`: `int after(void) { return 1; caller(); }` leaves `caller` reported with evidence `incoming-only-from-unreachable-code`.
- **False dead findings documented by fixture**:
  - `__attribute__((constructor))` functions (f3 `init_ctor`);
  - functions stored in struct initialisers or function-pointer variables (f3 `twice`) — fixed by the WS26 value references: a file-scope initializer roots the function (`toplevel:invocation`, fixture `lang-docs/c/f2` `lonely`), an in-function one gives a reference edge;
  - functions called only from a `#define` body (f6 `do_log`, implied by the missing edge);
  - functions named in an in-body macro invocation (f12 `inside`).
- **Static vs external**: not distinguished. An external-linkage library function with no in-tree caller is reported just like a `static` one (fixture f3 `unused_fn`, `noproto`).

## 13. Builtins & stdlib tables

- **`crates/cgg-core/src/stdlib/c.txt`**: 278 lines, 2,319 bytes, loaded at stdlib.rs:232. It holds libc/POSIX names: `abort`, `abs`, `accept`, `access`, … `atexit`, `bsearch`, `calloc`, … `printf`, `qsort`, `signal`, `strdup`, … `pthread_create`.
- **Classification**: an unresolved call whose bare name is in the table goes to the `stdlib` bucket (`name_screen_applied: "stdlib"`), unless the project defines that name, in which case it is a real unresolved site (cgg-core/src/external.rs:28-35). Fixture f1: `signal`, `qsort` and `printf` are stdlib; `strdup` is stdlib in `util.c`.
- **Step 1d skips stdlib names** for the by-name fallback (cross_file.rs:7110-7112).
- **`--include-stdlib` / `--include-external`** mint deduplicated exit nodes `<stdlib>::name` / `<external>::name` (synthetic, language `c`), with `Via::Stdlib`/`Via::External` edges at **low**. Fixture f5: `<stdlib>::pthread_create`, `<stdlib>::atexit`, `<stdlib>::printf` and `<external>::deflate` (from `<zlib.h>`).
- **`--externals`** attributes the external and stdlib buckets per library: fixture `lang-docs/c/f4` (2026-11-25) reports `zlib` (third-party, from `<zlib.h>`, `deflate`), `posix` (system, `<dlfcn.h>`), `libfoo.so` (native, a `dlopen` literal) and `ls` (process, a `system` literal); coverage forms `dlopen, system, system-include`.
- **`is_platform_header`** (cross_file.rs:4069+) is a second builtin table: C11, POSIX and OS header names and prefixes that are never followed as includes.
- **None for C**: `CAST_INTRINSICS`, `CONSTRUCTING_METHODS`, `MAYBE_TYPE_WRAPPERS`/`UNION_TYPE_CONSTRUCTORS`/`NULL_TYPE_MEMBERS`, `rust_types`-like wrapper tables, `RUST_UNTYPED_ADAPTER_METHODS`-like adapters, and implicit packages.
- **Platform headers vs stdlib table**: a vendored libc in the tree is not followed for `<stdio.h>` (test `angle_include_follows_an_in_tree_header_but_not_a_vendored_libc`).

## 14. Confidence & certainty

Paths observed to yield **high** for C:

- Intra-file single candidate: `walk → dup_static`, `caller → disabled`, `use2 → made_b` (fixtures f2, f9).
- Include closure, single QN (since 0.16.1 only through a sole match or a sole best ancestor include root, §04): `main → add`, `main → SQUARE`, `main → inl` (fixture f1).
- `c_include_copies` choosing a prototype's single outside body: `go → shared_impl` (f4).
- Include closure landing on a **bodyless prototype** (f4 `go → solve@api.h`; f8 `main → rs_add@ffi.h`).
- Preprocessor alternatives in a file **other than the caller's**, bound once to the last: f2 `use → plat@a.c:10`; f10 `f → ASSERT@dbg.h:4`. Re-checked 2026-11-25 (`lang-docs/c/f2`: `use → ASSERT@dbg.h:4` and `use → plat@dbg.h:9`, both high). Alternatives in the caller's own file now bind each at medium (§07).
- The function-pointer parameter/local false highs of 0.11.0 (f7) are gone: those sites are now `shadowed-by-local` (§07).

What yields **medium**:

- Step 1d by-name fallback (f2 `noproto`, `knr`, `vfn`, `getter`).
- Field/arrow calls bound by name (f4 `p->run`, `o.run`).
- All FFI edges (`asm-c`, `c-asm`, `c-abi`).
- `--reference-edges` registrar references (f5). Other value references can be `high` when one in-closure function carries the name (`lang-docs/c/f1`: `caller → twice`, `caller → hook`, `via: reference`, high).
- Same-file preprocessor alternatives (§07).
- An include several header copies could satisfy, picked by rank rather than a sole best ancestor root (0.16.1, §04).
- Since 0.17.0 each such edge carries an `uncertain` cause in `-t json` (`Uncertainty`, `crates/cgg-core/src/graph.rs`). Fixture `docs-fx/a/c/f2`: same-file `#ifdef` alternatives give `preprocessor`, the step-1d by-name fallback `candidates`; a ranked include pick gives `shared-include` (`docs-fx/a/c/f1`). Included-file alternatives are still bound once at high and carry none.

What yields **low**: exit-node edges (`--include-stdlib`/`--include-external`), and framework-entry edges (minted for C by `glib-signals`, `ztest`, `libfuzzer`, `redis-module`, `sqlite-ext` and kin since 0.14.0).

**Mermaid `?` marker**: an arrow with no high site gets a leading `?`. Fixture f2 mermaid: `N12 -->|?| N1` (`use → noproto`), while `N12 --> N6` (`use → plat`) is unmarked.

## 15. Dynamic use & reflection

- **No C entry in `dynuse::REFLECTIVE`** (dynuse.rs:26-85: python, ruby, java, csharp, javascript, typescript, php, go). Consequences:
  - `dlsym(h, "name")`, `GetProcAddress(h, "name")` and string-keyed dispatch tables neither cap findings nor produce edges;
  - the C plugin does not declare `dyn_uses` and does not call `dynuse::extract`.
- **`DYN_MODULE_LOADERS`** (`require`, `importScripts`, `import_module`; facts.rs:165): none apply to C. `dlopen` is not treated as a module load.
- **String references**: the registrar capture may emit `STRING_REF_HINT` records for string arguments of registrar verbs. These never become edges (cross_file.rs:2448-2450) and are skipped by the C→asm pass (ffi.rs:135-136).

## 16. Known gaps & limitations

From code comments, gap text and CHANGELOG:

- The `c-runtime` `gap_for` text (rules.rs:28473) lists what is invisible. The text itself is partly stale: it still says the C plugin extracts no other value references, which has been false since WS26 (0.11.1). At 0.15.1:
  - sigaction handlers: the function assigned to `sa_handler`/`sa_sigaction` is a value reference (rooted under `--dead-code`; fixture (0.15.1) `use → sig_h` reference, high), but there is no call edge from the signal delivery;
  - `__attribute__((constructor))` / `__attribute__((destructor))` (still open; fixture `init_me` is a dead finding);
  - ISRs wired through a linker script (CMSIS handler names are rooted by `cmsis-vectors`, and a vector table written as a C initializer list is read as value references);
  - longjmp targets;
  - callbacks passed through a variable (a cast, `&f` or `?:` is read as a value reference);
  - function pointers stored in structs: the stored function is a value reference (kept live; fixture (0.15.1) `static const struct ops OPS = { .run = handler_fn };` roots `handler_fn`), but a call through the member binds by name, not through the struct's type (item 2).
- The `cuda` rule for `c` (rules.rs:6074) is unreachable: no attributes are extracted, and `.cu` is not an extension of any plugin (fixture f11).
- README (README.md:524) row "C | `#include` transitive (depth 8) | — | Macros as callables", where `—` means no type inference.
- CHANGELOG.md:2175-2179 (Known limitations): a `.h` without a C++ sibling or C++ content is parsed as C, so class declarations in it are invisible to the C++ resolver (188 of 323 headers on one firmware repo).
- `c_macro.rs` header (1-25) is limited by design: one level, item position only, clean function definitions only.

Found while cataloguing (fixtures):

1. ~~False high edges through function-pointer parameters and locals~~: fixed in 0.11.1 (WS27, C locals table; §07).
2. **False medium edges for struct function-pointer member calls**: `p->run()` binds to any free `run` (f4). There is no receiver typing for C at all.
3. **Preprocessor alternatives are handled inconsistently**. Intra-file they now bind each at medium (WS36, §07); in an included file they still bind one, the last, at **high** (f2, f10). `#if 0` code is extracted and bound at high (f9).
4. **No visibility or attributes**. Dead code is `degraded` (medium max), and `static` vs external linkage is indistinguishable.
5. **Call shapes dropped**: `(*fp)()`, `getter()()`, `tbl[i]()`. Calls inside `#define` bodies (f1, f2, f6).
6. ~~Value references only for the nine registrar verbs~~: fixed in 0.11.1 (WS26, `c_values.rs`; §03). A file-scope initializer naming a function in **another** file (`{ twice }` in `main.c`, `twice` in `lib.c`) is still `no-candidate-in-file` and does not root it (`lang-docs/c/f1`).
7. **Prototype/body parameter text mismatch** (`cb_t f` vs `int (*f)(int)`) leaves a duplicate prototype node (f2 `apply`).
8. **A prototype with bodies in several other files absorbs the call** at high (f4 `solve`).
9. **Cross-file calls need the include closure to contribute something**. A file with no resolvable include gets no fallback (f6), and macro-generated functions are unreachable without a prototype (f1 `get_x`).
10. **Object-like macro aliases** (`#define ALLOC my_alloc`) are not followed for C (f6). `macro_aliases` is C++-only.
11. **A `;`-less macro invocation before a `static` function** is not credited, and the function span starts at the invocation (f12).
12. **Obj-C `@interface` headers are parsed as C**, with parse errors (f11).
13. ~~Unreachable-statement extraction has no consumer~~: consumed since 0.11.1 (§12).
14. **Few C unit-test harness rules**: `libfuzzer` and `ztest` only (0.14.0). Criterion `Test(…)` bodies are named callables rooted by `builtin:test-attr`, and Unity Fixture `TEST(…)` bodies are named callables (`g::t`) that are not test roots. Otherwise test detection is a `test_`/`Test` name prefix (word boundary after `Test`).
15. **No dynuse** (`dlsym`/`GetProcAddress`). `dlsym` appears only in the `--externals` `LIBRARY_LOAD_APIS` table, not as a dynuse screen.
16. No `#[ignore]`d tests reference C. A grep of `crates/*/tests` and `c.rs`/`c_macro.rs` for `#[ignore]` near C tests found none (unverified beyond that grep).

## Summary scorecard

| section | support | note |
| --- | --- | --- |
| 01. Detection & parsing | full | `.c`/`.h` (+ `.sqc`/`.pgc` embedded SQL) with content and sibling `.h` disambiguation; export/calling-convention macro rewrite; no `.cu`, no Obj-C header sniff, no shebang |
| 02. Callables extracted | partial | functions, K&R, prototypes, fn-macros, macro-generated fns; function-defining macros (`PHP_METHOD`, `ZTEST`) name their function; no visibility or `__attribute__`s; flat QNs; mismatched prototypes duplicate |
| 03. Call-site forms | partial | bare, field/arrow, macro calls, registrar and general value refs (`c_values`), `EXEC SQL CALL`; drops `(*fp)()`, `f()()`, calls in `#define` bodies |
| 04. Imports & module resolution | partial | `#include` "…" and <…> closure to depth 8 with copy narrowing; no packages/heads refusal; fallback needs a resolvable include |
| 05. Type inference & receiver typing | none | declared return types read but unused for C; no fields, params or casts; member calls bind by name |
| 06. Inheritance, dispatch & overloading | n/a | language has none; function-pointer vtables not modelled |
| 07. Scoping & shadowing | partial | locals table (params, block declarators) gives `shadowed-by-local`; same-file preprocessor alternatives bind at medium; `static` not modelled |
| 08. Macros, preprocessor & codegen | partial | one-level item-position expansion, `macro:` tagging, name_mentions; no nested expansion, no `#if` evaluation, no object-like aliases |
| 09. FFI & cross-language links | partial | asm↔C both ways, Rust/C# c-abi exports ← C prototypes, embedded SQL (`.sqc`/`.pgc`) → SQL procedures; C never an export side |
| 10. Frameworks & entry points | partial | 14 rules: callbacks, GLib signals, Zephyr, ESP-IDF, FreeRTOS, CMSIS vectors, STM32 HAL, Arduino, Redis/SQLite module hooks; `c-runtime` gap-only; `cuda` dead for C |
| 11. Test harness entries | minimal | `libfuzzer`, `ztest`; Criterion `Test` via test-attr; Unity Fixture `TEST` unrooted; `test_`/`Test` names and test-file names |
| 12. Dead-code analysis | partial | degraded class (medium max); main/_start/WinMain/DllMain/Reset_Handler, macro-invocation, test-attr, libfuzzer/ztest roots; value refs credit; unreachable regions consumed |
| 13. Builtins & stdlib tables | partial | `stdlib/c.txt` (278 names) and platform-header table; no cast/type tables |
| 14. Confidence & certainty | partial | high for include-closure singles; included-file alternatives still one at high; same-file alternatives medium |
| 15. Dynamic use & reflection | none | no dynuse entry (`dlsym`, `GetProcAddress` unseen) |
| 16. Known gaps & limitations | n/a | 16 items listed (1, 6, 13 since fixed; 14 and the `c-runtime` list partly closed in 0.14.0) |
