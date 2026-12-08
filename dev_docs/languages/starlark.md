# starlark

> 0.17.1 (`integrate/0171`, 2026-12-08): `load()` labels are read as Bazel/Buck labels (`starlark_load_target`, `crates/cgg-resolve/src/cross_file.rs`): root-package `//:x.bzl` and package-relative `:x.bzl` labels now bind (§04), and an `@repo//…` label binds nothing in the tree. Fixture `target/scratch/fx0171docs/star` (`WORKSPACE`, `p/BUILD`): `p/c.bzl` loading `":lib.bzl"` and `"//:a.bzl"` binds `rel_target` and `rootf` at `high`, `cross-file:imports`. Test `starlark_load_labels_name_files_from_the_workspace_root_and_the_package` (`crates/cgg/tests/resolve.rs`).
>
> Re-checked against 0.17.0 (2026-12-08): no plugin change since 0.15.1; a fixture shows a root-package (`//:x.bzl`) or subpackage-relative (`:x.bzl`) label binding nothing (§04, §16), `load` is file-level only (§04), and `medium` edges carry an `uncertain` cause (§14). `file:line` citations were moved with the code through the 0.15.1→0.17.0 diff; ones marked as drifted before still may be.
>
> Re-checked against 0.15.1 (2026-12-04): no behaviour change since 0.13.3 (the plugin has had only WS25 since 0.11.0); framework/dead-code citations re-located; the `--externals` inventory names `@repo//` labels as libraries (§16).
>
> Revised 2026-11-25 against cgg 0.13.3: extensionless `BUILD`/`BUILD.bazel`/`WORKSPACE`/`BUCK` files are now analyzed, a `load()` binds the copy in the file it names (the wrong-file `high` is gone), Starlark has a locals table and lexical narrowing of nested `def`s, and its nested `def`s are no longer bare-name candidates from other files. `file:line` citations not otherwise revised date from the 0.11.0 audit and may have drifted.

The Starlark plugin (`StarlarkPlugin`, `crates/cgg-lang/src/plugins/starlark.rs`, 223 lines) covers the Python-subset build language used by Bazel, Buck and Pants. It is one of the smallest plugins in the tree. A single recursive walker records `function_definition` nodes as free functions and `call` nodes as references, and turns `load("label", ...)` calls into `ImportRecord { kind: "load" }` (starlark.rs:53-68, 82-165). The grammar is the crates.io crate `tree-sitter-starlark` 1.3.0 (`Cargo.toml:117`, `Cargo.lock`, `crates/cgg-lang/Cargo.toml:56`), loaded as `tree_sitter_starlark::LANGUAGE` (starlark.rs:21-23). Nothing is vendored. The `LanguagePlugin` trait no longer has a `resolver_kind` method (grep of `crates/cgg-lang/src/lib.rs` finds none), so the plugin declares only `id`, `extensions`, `filenames` (since 0.11.1), `ts_language` and `extract`. Everything else uses the trait defaults: no shebangs (lib.rs:665-667), default `signals()` (lib.rs:677-679), no `max_line_bytes`, and a single grammar. Registered at `crates/cgg-lang/src/plugins.rs:177`. Resolution uses the generic intra-file and cross-file paths. Starlark-specific resolver code: the `"load"` arm in `cross_file.rs`, `lexically_scoped` (`crates/cgg-resolve/src/intra_file.rs:145`) and the nested-function cross-file drop (`cross_file.rs:6430`). Its locals are collected by `locals::collect_starlark` (`crates/cgg-lang/src/locals.rs:2495`).

Fixtures used below live in `<scratch>/parity/starlark/` (`t/`, `t2/`, `t3/`, `t4/`) and were run with `target/release/cgg` 0.11.0.

## 01. Detection & parsing

- **Extensions `.bzl`, `.star`, `.bazel`** (starlark.rs:18-20). Verified: fixture `t/` files `pkg/defs.bzl`, `script.star` and `pkg/BUILD.bazel` were analyzed with `detected_via: "extension:.bzl"` / `".star"` / `".bazel"` (audit `file_analyzed` events). `MODULE.bazel` and `WORKSPACE.bazel` match through `.bazel`.
- **Extensionless Bazel files: supported since 0.11.1 (WS25).** `StarlarkPlugin::filenames()` claims `BUILD`, `BUILD.bazel`, `WORKSPACE` and `BUCK` (`crates/cgg-lang/src/plugins/starlark.rs:21-23`); detection by exact file name runs after the walk, so the deny list and `.gitignore` still apply. Verified (2026-11-25, `lang-docs/starlark/t2`): `pkg/BUILD`, `WORKSPACE` and `pkg/BUCK` report `detected_via: "filename:BUILD"` / `"filename:WORKSPACE"` / `"filename:BUCK"`. In 0.11.0 they were skipped as `unknown-extension`.
- **Shebangs: none.** `shebangs()` keeps the trait default `&[]` (lib.rs:665-667). Verified: an extensionless file starting `#!/usr/bin/env starlark` (`t/noext`) was skipped as `unknown-extension`.
- **Content detection: none.** Starlark is not in `cgg-lang::detect`'s content-detected set. The `detect_prefixes.rs` integration test builds a Starlark import probe `load("{prefix}", "sym")` in a `.bzl` file (`crates/cgg/tests/detect_prefixes.rs:89`), but that tests framework-detection prefixes, not language detection.
- **Grammar:** a single grammar with no per-file dialect (`ts_language_for` default, lib.rs:708-710).
- **Re-parse / fallback: none.** A file with syntax errors is still extracted from the tree-sitter error-recovered tree, with `parse_status: "error"`. Verified: in `t4/p/user.bzl`, an unterminated `x = [1, 2` gave `parse_status: "error"` and the three calls before it still resolved.
- **Skip conditions:** only the generic ones. `MAX_TREE_DEPTH` = 4,000 (`crates/cgg/src/lib.rs:158`, checked at lib.rs:569), plus the walker's binary/size classification. No `max_line_bytes` override. The minified-file rule (average line over 1,000 bytes) applies only to confidence (`cross_file.rs:5619-5624`), not to skipping. Nothing here is specific to Starlark.

## 02. Callables extracted

- **Top-level `def`:** `def my_macro(name, **kwargs): ...` becomes a `DefVariant::FreeFunction` with `simple_name == qualified_name == name` (starlark.rs:82-108). `signature_hint` comes from `super::extract_signature` (starlark.rs:103) and reads like `"def _impl(ctx)"` (JSON output, fixture `t/`). Test: `tests::def_and_call` (starlark.rs:193).
- **Nested `def`:** `def outer(): def nested(): ...` is extracted because the walker recurses into function bodies (starlark.rs:55-58). The qualified name is the bare `nested`, with **no owner or enclosing-function prefix**. Verified: fixture `t/pkg/defs.bzl` has a callable `nested` and an edge `my_macro -> nested` (intra-file, high).
- **Conditional `def`** (inside `if`) is extracted like any other. Verified: `only_x2` in `t2/c/z.bzl`. It is not marked `DefRecord::conditional`.
- **Qualified names never carry a file or module path.** Two `.bzl` files that both define `dup` produce two callables with the same `(starlark, "dup")` qualified name (fixture `t2/`). Consequences are covered in sections 04 and 14.
- **Lambdas: not callables.** `f = lambda y: java_helper(y)` creates no node. Calls inside the lambda are attributed to the enclosing `def`. Verified: `my_macro -> java_helper` is rendered `3x`, and the three sites are lines 14 (direct), 16 (inside the lambda) and 20 (inside a list comprehension). A lambda at module level (`struct(foo = lambda: None)` inside a def, or a top-level lambda) likewise has no node.
- **`rule(...)`, `macro(...)`, `provider(...)`, `aspect(...)`, `repository_rule(...)`, `module_extension(...)` results bound to a name** (`my_rule = rule(implementation = _impl)`): **not callables.** Only `def` is recorded. `my_rule` is invisible as a target, and the `rule(...)` call itself is a top-level site with no source (section 03).
- **Methods, constructors, properties, operators, overloads, abstract members:** not applicable. Starlark has no classes. `struct(...)` members are values, not definitions.
- **Visibility:** `visibility` is always `""` (starlark.rs:104). The `_private` naming convention is not recognised as private.
- **Attributes:** always empty (starlark.rs:105). Starlark has no decorators.

## 03. Call-site forms

- **Bare call:** `java_helper(name = name)` gives `RefRecord { name, receiver_hint: "" }` (starlark.rs:112-113, 158-164). Test: `tests::def_and_call`.
- **Attribute call:** `native.cc_library(name = 'x')` gives `name = "cc_library"`, `receiver_hint = "native"` (starlark.rs:114-126). Test: `tests::attribute_call` (starlark.rs:216). The receiver is the raw source text of the object (`ctx.actions`, `"a,b"`, `helper_inner().foo()`). Verified in fixture `t/` audit `external_calls`.
- **Chained call:** `helper_inner().foo().bar()` records `helper_inner` (resolved, high), `foo` with receiver `helper_inner()`, and `bar` with receiver `helper_inner().foo()`. The last two are external (fixture `t/`, line 26). The receiver text is never typed.
- **Call whose callee is itself a call or subscript: NOT recorded.** `getattr(native, "genrule")(name = "g")` and `handlers["x"](...)` hit the `_ => return` arm (starlark.rs:127). Only the inner `getattr` call is recorded. Verified in fixture `t/` line 25: only `getattr` appears.
- **`load(...)`** is consumed as an import and is **not** recorded as a call reference (starlark.rs:133-156).
- **Top-level calls** (every BUILD-file macro invocation, `my_rule = rule(...)`, `my_macro(name = "top")`) are recorded, but they have no enclosing callable. They become unresolved sites with `src: null` and stage `no-enclosing-callable`, or `candidates-in-other-files` / `no-candidate-in-file` when the name binds elsewhere. Verified: fixture `t/` `unresolved`: `defs.bzl:31 my_macro no-enclosing-callable`, `script.star:4 main no-enclosing-callable`, `BUILD.bazel:2 my_macro candidates-in-other-files`; in 0.13.3 a plain `BUILD` file's `dup()` after `load("//a:x.bzl", "dup")` is `no-candidate-in-file` (`lang-docs/starlark/t2`). There is no synthetic module or toplevel callable, so **BUILD files contribute no edges at all.**
- **Constructor calls:** not applicable (no classes). `struct(...)`, `provider(...)` and `DefaultInfo(...)` are ordinary bare calls and are classified external (fixture `t/`).
- **Explicit generics, call operator, paren-less calls:** not applicable to the language. `RefRecord::paren_less` is never set.
- **Value references / callbacks passed as values: NOT recorded.** `rule(implementation = _impl)`, `struct(fn = my_macro)` and `f = rel_target` create no `value_ref` records. `ExtractCtx` is ignored entirely (`_ctx`, starlark.rs:30). Verified: with `--reference-edges`, fixture `t/` gains no `_impl` edge, and `_impl` stays a dead-code finding.
- **Calls through a local alias:** `f = rel_target; f()` records a call to `f`, which goes external (`t4/p/user.bzl:9`, `X 9 f no-candidate-in-file`).
- **Registrar arguments:** none. The plugin does not call `registrar.rs`.
- **Arity:** `RefRecord::arity` is never set. Keyword arguments are not recorded, so `signature_hint` keyword narrowing cannot apply.
- **Calls in default parameter values, comprehensions and lambdas** are recorded because the walker visits every `call` node in the tree (starlark.rs:53-68). Verified for the comprehension and lambda cases (fixture `t/`, lines 16 and 20).

## 04. Imports & module resolution

- Nothing is block-scoped (the `starlark` row of `SCOPED_IMPORTS_NA`, `crates/cgg/tests/scoped_imports.rs`: "`load` is allowed only at file top level").
- **`load("//pkg:file.bzl", "sym", ...)`** gives `ImportRecord { kind: "load", path: <label>, alias: "" }` (starlark.rs:133-156). Test: `tests::load_captured_as_import` (starlark.rs:203). Only the first string argument (the label) is kept. **The symbol list and aliases (`h2 = "other_helper"`) are discarded.**
- **Resolution is include-like** (the `"load"` arm, `cross_file.rs:2408`). Since 0.17.1 the label is read as a Bazel/Buck label by `starlark_load_target` (`cross_file.rs:4524`): `//pkg:f.bzl` is `pkg/f.bzl` under the workspace root (the nearest ancestor of the loading file holding `WORKSPACE`, `WORKSPACE.bazel` or `MODULE.bazel`, else the nearest ancestor holding the path; `//pkg/x` is `//pkg/x:x`), `//:f.bzl` the root package, `:f.bzl` / `f.bzl` the loading file's package (the nearest directory holding `BUILD`, `BUILD.bazel` or `BUCK`, then the file's own directory), and `@//`/`@@//` the main repository. A label naming a file of the tree expands that file as an include (depth 4); a workspace-absolute label whose root the tree does not show is matched by path suffix, `cleaned` and `cleaned.bzl`, as before. Every definition in the matched file goes into `direct_imports`, whatever symbols the `load` names (comment at the arm).
  - Workspace-absolute label `//common:macros.bzl`: works. Verified, fixture `t/`: `my_macro -> java_helper` is high, resolver `cross-file:imports`.
  - Extensionless label `//q:lib`: works through the `.bzl` retry. Verified, `t4`: `u -> other_only` is high.
  - **Aliased load `load(..., h2 = "other_helper")`: NOT supported.** `h2()` is classified external, and `other_helper` is then reported dead. Verified, fixture `t/`, line 15; still so in 0.17.1 (`fx0171docs/star/p/d.bzl`: `h2()` binds nothing).
  - **Symbols not named in the load are still imported**, because every def of the loaded file becomes visible. Verified, `t4`: `ext_target` is reachable through `load(":lib.bzl", "rel_target")`; 0.17.1 `fx0171docs/star`: `caller -> other` high though the load names only `rel_target`.
  - **Package-relative label `:lib.bzl`:** since 0.17.1 resolved against the loading file's package. Fixture `fx0171docs/star`: `p/c.bzl` (beside `p/BUILD`) loading `":lib.bzl"` binds `caller -> rel_target` at high. Through 0.17.0 it was cleaned to the absolute `/lib.bzl` and, in a subpackage, bound nothing (`docs-fx/a/small/starlark2`).
  - **Root-package label `//:a.bzl`:** since 0.17.1 the file under the workspace root (`fx0171docs/star`: `caller -> rootf` high). Through 0.17.0 it bound nothing (`docs-fx/a/small/starlark`).
  - **External-repo label `@other//p:lib.bzl`:** since 0.17.1 binds nothing in the tree (`StarlarkLoad::Nothing`), so a same-path file of the tree is no longer reached through it (fixture `fx0171docs/star2`: `load("@ext//x:lib.bzl", "f")` with an in-tree `x/lib.bzl` leaves `f()` `candidates-in-other-files`). The site is not refused as `external-module` either, and an `@name//` label naming the tree's own repository is read as another repository.
  - **Wrong-file binding: fixed in 0.11.1 (WS19).** In 0.11.0 the `direct_imports` lookup kept one callable per qualified name, so when two files defined the same name the call could bind the file that was **not** loaded (fixture `t2/`: `c/z.bzl` loads `//a:x.bzl`, yet `caller -> dup` bound `./b/y.bzl` at **high**). An include-style import now binds the copy in the file the `load` names (`included_copies`, `crates/cgg-resolve/src/cross_file.rs:9713`); a label several files share expands to each at `medium`. Re-run 2026-11-25 (`lang-docs/starlark/t2`, same shape): `caller -> dup` binds `./a/x.bzl` at `high`.
- **Calls with no load:** a bare call to a name defined in one other `.bzl` file that the caller never loaded stays unresolved (`candidates-in-other-files`, `candidates: 2`, `t2/c/w.bzl`). With one candidate the reason is the same (`BUILD.bazel:2 my_macro`, `candidates: 1`, fixture `t/`).
- **`FileFacts::packages`:** never set. Starlark does not join the `heads.rs` external-module refusal (`WorkspaceVocab`/`FileHeads` cover Python/JS/TS/Go/Java/Kotlin/C#/C++ only; grep for `starlark` in `heads.rs` and `modules.rs` finds nothing). There is no `not-in-imported-module` refusal and no `ModuleIndex` entry.
- **Manifest reading:** none. `MODULE.bazel` `bazel_dep`, `WORKSPACE` `http_archive` / `local_repository` and `.bazelrc` are not read.
- **Receivers that name a loaded struct** (`paths.join` after loading `paths` from skylib) are classified `external` (`t/` line 7), even when the struct's file is in the tree. Struct members are never callables.

## 05. Type inference & receiver typing

- Not supported. The plugin records no parameter types, local types, field types, return types, `scoped_types`, `typed_receiver`, `implicit_receiver` or `weak_receiver_type` (starlark.rs:158-164 sets only `name`, `receiver_hint`, `site_line` and `site_byte`). Starlark has no type annotations in the Bazel dialect, and the grammar's optional type syntax is not read.
- `type_hints` has no Starlark-specific code (grep for `starlark` in `crates/cgg-resolve/src/type_hints.rs` finds nothing). File-wide generic propagation could only act on records the plugin never produces.
- `ctx.actions.write(...)`, `ctx.attr.x(...)` and similar calls are external through the name screen, never typed (fixture `t/`).

## 06. Inheritance, dispatch & overloading

- Not applicable. Starlark has no classes, bases, `super`, interfaces, traits or overloads.
- Not in `INHERITANCE_LANGS` or `OVERLOAD_ARITY_LANGS`, and has no `trait_impl_target` (grep for `starlark` in `dispatch.rs` and `cross_file.rs` finds only the `load` arm). `--dynamic-dispatch` adds nothing for Starlark (fixture `t/` run with `--dynamic-dispatch`).
- The closest Starlark analogue of dispatch, `provider`/`struct` field calls (`s.fn("z")`), goes external. Verified, fixture `t/` line 23: `<external>::s::fn` under `--include-external`.

## 07. Scoping & shadowing

- **Locals table (WS27, 0.11.1).** `locals::collect_starlark` (`crates/cgg-lang/src/locals.rs:2495`) records `def`/`lambda` parameters (defaulted, keyword-only, `*args`, `**kwargs`) from the end of the parameter list, so a default still sees the module's function; inside a `def`, every name its body assigns (unpacking and `+=` included), its `for` targets and nested `def`s, over the whole body; and comprehension variables over their comprehension. Module-level names, `load()` names and keyword-argument names bind nothing. Verified (2026-11-25, `lang-docs/starlark/t2`): `def caller2(dup): dup()` and `f = lambda dup: dup()` are `shadowed-by-local` (in 0.11.0, `caller2 -> dup` bound cross-file at high).
- **Lexical narrowing of nested definitions.** Starlark is in `lexically_scoped` (`crates/cgg-resolve/src/intra_file.rs:145`): a nested `def` is visible by name only in its function, and from another file it is never a bare-name candidate (WS33, `cross_file.rs:6430`). Verified (`lang-docs/starlark/t2`): `shadow()` calling its own nested `only_x()` binds it at `high`. **Remaining gap:** `caller()`, which loads `only_x` from `//a:x.bzl`, still binds the `only_x` nested inside `shadow()` — now at `medium` (a lone nested definition outside the caller is kept at `medium`, WS19) — instead of the loaded one (it was `high` in 0.11.0).
- **No positional shadowing**, and no `DefRecord::conditional` for `if`-guarded defs (starlark.rs:95-107 sets neither).

## 08. Macros, preprocessor & codegen

- Not applicable in the C or Rust sense. Starlark has no preprocessor. "Macros" in Bazel are ordinary `def` functions and are extracted as free functions (section 02).
- Bazel **symbolic macros** (`macro(implementation = _impl, ...)`) and legacy macros invoked from BUILD files are not modelled. The invocation sites are top level, or in extensionless BUILD files that are not analyzed (sections 01 and 03).
- No `macro:<name>` tagging and no `name_mentions` (starlark.rs never touches `facts.name_mentions`).

## 09. FFI & cross-language links

- None. `ffi::link_ffi` has no Starlark path (grep finds no `starlark` in `crates/cgg-resolve/src/ffi.rs`). `descriptor::link_descriptors` has no Starlark target.
- A `cc_library`/`py_library`/`java_library` target's `srcs` are not linked to the host-language files (string list arguments are ignored).
- Markup code-behind is not applicable.

## 10. Frameworks & entry points

- **`bazel`** — `language: "starlark"`, `kind: TrustKind::Lifecycle`, `node: true` (rules.rs:15227-15264). The trigger is **detection only**: `detect` holds 22 import prefixes (`@bazel_skylib`, `@bazel_tools`, `@bazel_gazelle`, `@rules_python`, `@rules_cc`, `@rules_java`, `@rules_go`, `@io_bazel_rules_go`, `@rules_rust`, `@rules_shell`, `@rules_proto`, `@rules_pkg`, `@rules_license`, `@rules_testing`, `@rules_foreign_cc`, `@rules_jvm_external`, `@rules_nodejs`, `@rules_oci`, `@aspect_bazel_lib`, `@aspect_rules_js`, `@com_google_protobuf`, `@platforms`). `detect_paths`, `detect_calls`, `attributes`, `registrars`, `base_types` and `methods` are all `NONE`, and `string_targets` is false. **It enumerates no entries**, and its `gap` text is printed under "seen, no rules". Verified, fixture `t/`: `seen, no rules bazel — found in 1 file(s), entries NOT enumerated`, triggered by `load("@bazel_skylib//lib:paths.bzl", "paths")`.
- `benchmark.sh` lists `~bazel` (an expected-unverified app marker) on `app-kythe-bazel` (scripts/benchmark.sh:329). The Starlark benchmark repo is `starlark-skylib` (benchmark.sh:96, 444; update-readme-stats.sh:95; README.md:1346 shows `bazel-skylib | starlark | 93 | 44 | 0% | 10ms`).
- No other rule names `starlark` (grep for `starlark` in rules.rs matches only line 15200).
- `member_sources_for`, `signature_methods_for`, `container_attributes_for`, `markup_kinds_for`: none apply (Starlark has no attributes, classes or markup).
- Registrar verbs: none. `rule(implementation=...)`, `aspect(...)`, `repository_rule(...)`, `module_extension(...)`, `transition(...)`, `provider(init=...)` and `tag_class` are not recognised. This is the gap the rule itself documents.

## 11. Test harness entries

- None. No rule of kind `test` names Starlark. `analysistest.make(_impl)`, `unittest.make(_test_impl)` (bazel-skylib `unittest.bzl`) and `*_test` macros are not recognised, and `TEST_CLASS_MEMBERS_ARE_ROOTS` does not apply (no classes).
- No Starlark file-name rule in `classify_test_file` (no `starlark` arm in `crates/cgg-core/src/testfile.rs`); only the generic test-directory rule applies.

## 12. Dead-code analysis

- **Language class `script-driven`.** Starlark is listed in `SCRIPT_DRIVEN` (`crates/cgg-resolve/src/deadcode/caps.rs:27-36`, also bash, cmake, nix, hcl, powershell, r, perl), which sets `LanguageClass::ScriptDriven` (caps.rs:176-177).
- **Every finding is capped at `low`.** `Evidence::LanguageIsScriptDriven` maps to `Confidence::Low` (`crates/cgg-core/src/deadcode.rs:317`). Root-dependent categories are suppressed (`SuppressionReason::ScriptDriven`, `crates/cgg-resolve/src/deadcode/mod.rs:811-812`), so at the default threshold nothing is shown. Verified, fixture `t/`: `findings 0 shown (high) · 3 withheld (low)`. The capability row is `visibility none, attributes none, value_references none, dispatch none, exports none, test_tagging none, max_confidence medium, root_rules_active ["toplevel:invocation"]`. Each finding carries the evidence `language-is-script-driven`, `language-lacks-attributes`, `language-lacks-dispatch-model`, `language-lacks-value-references`, `language-lacks-visibility`, `no-incoming-edges` and `no-unresolved-site-with-name`.
- **The one active root kind is `toplevel:invocation`** (`deadcode/roots.rs:575-612`). A callable is rooted when an unresolved site with reason `NoEnclosingCallable` / `ValueRefNoEnclosing` carries its `(language, simple_name)`. Verified: `main` (from `script.star:4`) and `my_macro` (from `defs.bzl:31`) were rooted.
  - **A BUILD-file invocation of a loaded macro does not root it.** That site's reason is `candidates-in-other-files`, not `no-enclosing-callable`. Verified: after deleting `defs.bzl:31`, the `BUILD.bazel:2 my_macro(...)` call still left `my_macro` among the findings `['_impl','other_helper','unused_one','my_macro']`.
- **False findings by construction:** `_impl` functions named only as `implementation =` arguments (no value refs), and symbols called through a `load` alias (`other_helper` via `h2`). Both verified in fixture `t/`.
- No visibility rules: `_name` (load-private in Bazel) is not treated as file-private, and public names are not export roots.
- Unresolved-doubt handling is the generic one (`NameMatchesUnresolvedSite`). Starlark names reach the external bucket readily, so few unresolved sites exist to supply doubt.
- `--dead-code` forces `reference_sites`, but the plugin ignores `ExtractCtx`, so it has no effect here.

## 13. Builtins & stdlib tables

- **No `stdlib/starlark.txt`.** It is absent from `crates/cgg-core/src/stdlib/` and from the `stdlib_names` table (stdlib.rs:982 and the map at ~221-255 cover 30 languages; Starlark is not one). There is no fallback to `python.txt`.
- As a result, `print`, `str`, `len`, `struct`, `depset`, `getattr`, `fail`, `select`, `DefaultInfo` and `native.*` are classified **external**, never **stdlib**. Verified, fixture `t/`: `0 stdlib, 17 external`. With `--include-stdlib --include-external` they appear as `<external>::print`, `<external>::struct`, `<external>::depset` and so on. `--include-stdlib` alone adds nothing.
- **`--externals` (0.12.0)** classifies `load()` labels: an `@repo//…` label is `third-party` (`@bazel_tools` is stdlib), an in-tree `//pkg:f.bzl` is internal (row `starlark` in `crates/cgg/tests/externals.rs`: `@rules_cc` attributed, `//tools:defs.bzl` not). It never changes an edge, so the resolver still does not refuse `@repo` labels (§04).
- No `rust_types`-like tables, no `CAST_INTRINSICS` / `CONSTRUCTING_METHODS` / `MAYBE_TYPE_WRAPPERS` entries, no implicit packages.

## 14. Confidence & certainty

- **`high` is reachable** through intra-file direct binding and through `cross-file:imports` (the `direct_imports` path). Verified: fixture `t/` `java_helper -> _private high intra-file` and `my_macro -> java_helper high cross-file:imports`.
- **High is issued even when wrong (0.11.0).** Fixture `t2/`: the wrong-file `caller -> dup` and the shadowed parameter call `caller2 -> dup` were both high, and the nested-def binding `caller -> only_x` was high (intra-file). In 0.13.3 (`lang-docs/starlark/t2`) `caller -> dup` binds the loaded file at high, `caller2`'s call is `shadowed-by-local`, and `caller -> only_x` (nested in another function) is `medium`.
- **Medium** observed through 0.17.0: the package-relative label load (`t4`, `u -> rel_target medium`); in 0.17.1 the same shape binds at `high` (`fx0171docs/star`). Since 0.17.0 a `medium` edge in `-t json` carries an `uncertain` cause (`Uncertainty`, `crates/cgg-core/src/graph.rs`); the include-style load arm can give `shared-include` (a label several files match) and a by-name binding `candidates` or `name-only`. No Starlark fixture here produced a `medium` edge to check which.
- No `low` edges observed (no `--guess-unique-names` path; that flag is Rust-only).
- The mermaid `?` marker applies generically to arrows with no high site. None appeared in fixture `t/`.

## 15. Dynamic use & reflection

- None. `dynuse` covers Python, JS, Java, C#, Ruby and PHP only (CLAUDE.md), and grep finds no `starlark` in `crates/cgg-lang/src/plugins/dynuse.rs`.
- `getattr(obj, "name")` is recorded only as a call to `getattr`, which goes external. The call it returns is dropped (section 03). It does not cap same-named dead-code findings.
- `native.existing_rule(...)` / `native.existing_rules()` and string-keyed `select({...})` are not modelled.

## 16. Known gaps & limitations

- The `bazel` rule's `gap` text (`crates/cgg-core/src/frameworks/rules.rs:15227` and following) is the explicit record. It names three gaps: no entry rules for `implementation =`, `init =`, `resolve_fn`/`toolchain` hooks or BUILD-file macros; implementation functions named in argument position are not recorded as references; and `BUILD`/`BUCK` files (detected by name since 0.11.1) hold only top-level rule calls, which belong to no callable.
- Comment at `cross_file.rs:2262`: "tracking the actual symbols list would require a separate Starlark-aware import representation". The load symbol list and aliases are ignored.
- README language-table row (README.md:519): `Starlark | load("//path:f.bzl", …) | — | def/call/attribute; Bazel/Buck/Pants`.
- CHANGELOG.md 0.11.1 has Starlark entries: WS19 (include-style `load` binding), WS25 (`BUILD`/`WORKSPACE`/`BUCK` file names) and WS27 (locals, lexical narrowing); WS33 drops nested `def`s as cross-file candidates.
- Gaps found while cataloguing, each verified by fixture:
  1. ~~Wrong-file `high` bindings~~ when two `.bzl` files define the same name: fixed in 0.11.1 (WS19, §04).
  2. **Aliased load symbols are lost**, which gives false external calls and false dead code (`t`, `h2`).
  3. **Top-level calls produce no edges**, and a BUILD-file invocation of a loaded macro does not root it (`t`).
  4. ~~Extensionless `BUILD` / `WORKSPACE` / `BUCK` files are skipped~~: analyzed since 0.11.1 (WS25, §01).
  5. ~~No locals~~: locals table and lexical narrowing since 0.11.1 (§07); a nested def still wins over a loaded same-named function, at `medium` (`lang-docs/starlark/t2`).
  6. **No value references** (`implementation = _impl`, `struct(fn = f)`, `f = g; f()`) (`t`, `t4`).
  7. **Calls whose callee is a call or subscript are dropped** (starlark.rs:127).
  8. **No stdlib table**, so every builtin counts as external (`t`).
  9. **Lambdas are not callables** (`t`).
  10. **`@repo//` labels bind nothing but are not refused as `external-module`** by the resolver (0.17.1, §04); only the `--externals` inventory names them as libraries (`@rules_cc`). An `@name//` label naming the tree's own repository is treated as another repository.
  11. ~~Root-package (`//:x.bzl`) and subpackage-relative (`:x.bzl` from `p/`) labels bind nothing~~: read as Bazel labels since 0.17.1 (§04).
- Starlark tests: three inline unit tests (`def_and_call`, `load_captured_as_import`, `attribute_call`) plus the `detect_prefixes.rs` probe. No integration fixture, and no ignored tests (grep for `#[ignore]` in starlark.rs finds none).

## Summary scorecard

| section | support | note |
| --- | --- | --- |
| 01. Detection & parsing | full | `.bzl`/`.star`/`.bazel` plus `BUILD`/`BUILD.bazel`/`WORKSPACE`/`BUCK` by file name; no shebangs |
| 02. Callables extracted | partial | `def` (incl. nested, bare qn) only; no lambdas, no `rule()`/`macro()` targets, qns carry no module |
| 03. Call-site forms | partial | bare + attribute + chained; no value refs, no arity, call-of-call dropped, top-level sites unattributed |
| 04. Imports & module resolution | partial | `load` labels read from the workspace root and package (0.17.1) and bind the named file's copy; symbol list/aliases ignored; `@repo` binds nothing but is not refused |
| 05. Type inference & receiver typing | none | no types, locals or receiver typing recorded |
| 06. Inheritance, dispatch & overloading | n/a | language has no classes/overloads; not in any dispatch list |
| 07. Scoping & shadowing | partial | locals table and lexical narrowing; a nested def still beats a loaded name (medium) |
| 08. Macros, preprocessor & codegen | n/a | no preprocessor; Bazel macros are plain defs; no name_mentions |
| 09. FFI & cross-language links | none | no link to host-language srcs or any FFI path |
| 10. Frameworks & entry points | minimal | `bazel` rule detects only (22 prefixes), enumerates no entries |
| 11. Test harness entries | none | no `analysistest`/`unittest` rule |
| 12. Dead-code analysis | minimal | script-driven, capped low and withheld; only `toplevel:invocation` roots (same-file only) |
| 13. Builtins & stdlib tables | none | no `stdlib/starlark.txt`; builtins counted external |
| 14. Confidence & certainty | partial | high via intra-file/imports; wrong-file and shadowed highs fixed in 0.11.1 |
| 15. Dynamic use & reflection | none | no dynuse; `getattr(...)()` result dropped |
| 16. Known gaps & limitations | n/a | documented in the rule `gap` text and the 10 verified gaps above |
