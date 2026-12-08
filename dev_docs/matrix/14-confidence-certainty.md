# 14. Confidence & certainty

> **0.17.1 (`integrate/0171`, 2026-12-08).** copies of a path bind the nearest copy (COPIES row); Apex joined `OVERLOAD_ARITY_LANGS`. Only the cells and notes named were re-checked, against the 0.17.1 commits, their tests and fixtures under `target/scratch/fx0171docs/`.
>
> **Re-checked against 0.17.0 on 2026-12-08.** Two changes since 0.15.1 are reflected here. (1) 0.17.0 writes an `uncertain` cause on edges below `high` (`Uncertainty`, `crates/cgg-core/src/graph.rs:68-93`, spellings at `:99-111`); the new section "Why an edge is not `high`" lists the eight causes, the resolver arms that write each, and their evidence (tests `uncertain_edges_name_their_cause` and `an_unreachable_site_names_its_cause` in `crates/cgg/tests/confidence.rs`, plus fixture `target/scratch/docs-fx2/m12-17/unc`, `-t json --dead-code`, which printed `preprocessor`, `overloads`, `guessed-type`, `unreachable` and `shared-include`). (2) 0.16.1 ranks C-family include roots: only a sole match or a single best ancestor include root is `high`, any other pick among header copies `medium` (COPIES column, c and cpp rows; tests `c_suffix_include_*` in `crates/cgg/tests/resolve.rs:4579-4800`). The QL row (0.17.0) is new, from the `ql_*` tests in `crates/cgg/tests/resolve.rs` and fixtures `docs-fx2/m12-17/{ql,ql2,ql13}`. `OVERLOAD_ARITY_LANGS` is now `type_hints.rs:2635` and includes `ql`. Every other cell is the 0.15.1 reading.
>
> **Earlier: re-checked against 0.15.1 on 2026-12-04.** Re-run on fixtures under `target/scratch/matrix-audit/fx-14/<name>/` (`-t json -o`, printed by `fx-14/bin/show.py`): the HEUR cells of Rust, JS, TS, Swift, ObjC and Lean, the SCOPE/COPIES cells of R, Groovy, Julia, Fortran, Clojure, Haskell, Starlark, Solidity, Nix and CMake, the 0.15.1 typed field receivers (Dart, Scala, Groovy, Swift, PHP), Swift cross-file owners, the C++ namespace alias, F# `open` and the PowerShell cast. Apex and SQL (0.15.0) gained rows from fixture `fx-m0104-mx/apexsql/`. Still unverified: the Kivy row (owner score in `link_kivy_python`), the VHDL and AsyncAPI rows, Go INHER (consistent with fixture `goe/`, not proven for every shape), the Ruby PATH/TYPED, Lua, Zig, Elixir and Erlang `m:f` `high` paths, and every ❔ cell. All `cross_file.rs`/`intra_file.rs`/`type_hints.rs` line numbers below are 0.11.0 locations and have drifted, often by 500 lines or more (`cross_file.rs` is now ~16,800 lines); every cited symbol still exists (`CertainCtx` ~5064, `one_declaring_ancestor` ~5257, `super_owner_may_be_anonymous` ~5300, `OVERLOAD_ARITY_LANGS` `type_hints.rs:2622`).
>
> **Earlier: re-checked against 0.13.3 (2026-11-25).** Written against 0.11.0 (2026-10-17); line numbers refer to that snapshot. At 0.13.3 the false-`high` claims of 14 rows were re-run on new fixtures (`<scratch>/matrix-docs/m14/`): python, javascript, typescript, go, java, kotlin, c, cpp, csharp, bash, swift, scala, groovy and starlark. Each re-run cell names its fixture in the row's notes; the 0.11.0 note follows it. The column definitions were updated where the code changed (`OVERLOAD_ARITY_LANGS`, the locals languages, intra-file `weak_receiver_type`). Every other cell is unverified since 0.11.0; 0.11.1 (WS19, "confidence honesty") dropped 10,875 `high` edges across the corpus (CHANGELOG), so other rows' false-`high` claims may be stale too.

Every edge cgg emits carries a confidence band: `high`, `medium` or `low`. `high` is meant to say "structurally certain": exactly one candidate, reached by a path the tree itself proves. That path can be an exact or import-anchored qualified name that only one callable carries, a receiver whose declared, cast or constructed type names exactly one owner, the caller's own class, an inherited member with one declaring ancestor, or an overload or clause set cut to one by arity. `medium` is any guess: by-name matching, duck fan-out, sets with several survivors, receivers whose type was itself guessed, and minified callers. `low` is reserved for opt-in guesses (`--guess-unique-names`) and synthetic edges: dynamic dispatch, framework entries, descriptor-to-host links, FFI name fallbacks and exit nodes. Mermaid adds a leading `?` to the label of any arrow with no `high` site. This category asks three things of each language:

1. Which resolution paths can actually reach `high`.
2. Which guards keep a guess from being labelled `high`.
3. Whether the band is honest, that is, whether false `high` edges are observed.

The machinery is mostly shared:

- The cross-file band is set in one place (`crates/cgg-resolve/src/cross_file.rs:2716-2756`).
- Certainty is judged by `CertainCtx` (`cross_file.rs:4470-4651`) and `OwnerFacts`/`unique_owner_names` (`cross_file.rs:4397-4466`).
- Inherited members go through `one_declaring_ancestor` (`cross_file.rs:4654-4691`).
- The `super` exception is `super_owner_may_be_anonymous` (`cross_file.rs:4697-4699`).
- `qn_carries_module` is at `cross_file.rs:4772-4777`.
- The intra-file linker has its own rule: a single candidate is `high` unless its receiver type was guessed (`weak_receiver_type`) or it is a nested definition not visible at the site (`lexically_hidden`), both `medium` (the single-candidate arm, `intra_file.rs` ~834-841 at 0.15.1); same-file C/C++/ObjC preprocessor alternatives bind each at `medium` (`PREPROC_ALTERNATIVE_LANGS`); and a same-name set is `high` only when arity or clauses cut it to one (`intra_file.rs:660-669`).
- Under `--dead-code`, edges from sites inside unreachable regions (`cfg.rs`) are capped at `medium` before exit-node synthesis (`cgg_resolve::unreachable`), and carry `uncertain: unreachable` since 0.17.0 (`unreachable.rs:84`).

## Why an edge is not `high` (0.17.0)

Since 0.17.0 an edge below `high` may carry `uncertain`, one of eight causes (`Uncertainty`, `crates/cgg-core/src/graph.rs:68-93`; JSON spellings from `as_str`, `:99-111`). It is serialized in `-t json` (absent when there is no cause, schema still `cgg.graph.v2`), in the C ABI's JSON and as `Edge.uncertain` in the Python and Node modules; mermaid, dot and GraphML output is unchanged. A cause a newer cgg writes reads back as `unknown` (`#[serde(other)]`, `graph.rs:91-92`), which no resolver produces. The absence of a cause does not mean an edge is certain: `high` edges carry none, and neither do edges whose `via` already says how they were inferred (framework entries, dispatch, descriptors, references, dynamic fan-out, externals; fixture `docs-fx2/m12-17/ql`: the `dispatch:inheritance` edge and every `<external>` edge have no `uncertain`). The rule is language-agnostic: every language whose edges come from the arms below can carry each cause that applies to it.

| Cause | Meaning | Written by | Evidence |
| --- | --- | --- | --- |
| `guessed-type` | the receiver's type was inferred, not declared | intra-file single-candidate and overload arms when `weak_receiver_type` (`intra_file.rs:877`, `938`); cross-file `weak_receiver_type` or the untyped fallback (`cross_file.rs:3379`, `3396`) and step 7's call-operator edges (`2856`); property edges (`property_edges.rs:333`) | test `uncertain_edges_name_their_cause` (Python `def main(service): service.run()`); fixture `unc/py` (`def f(k): k.kw()` → `a.K.kw` medium) |
| `candidates` | one of several callables the name could reach | cross-file `cids.len() > 1` (`cross_file.rs:3395`), `cause_of` (`cross_file.rs:47-52`, also used by `ffi.rs:368`, `472`, `655`); intra-file clause-language sets (`intra_file.rs:944`); Lombok delegates, property edges, Salesforce | test above (two `Service.run` copies, both `candidates`) |
| `overloads` | one of an overload set (one file, one qualified name) the arguments do not narrow | intra-file overload arm (`intra_file.rs:946`); cross-file set sharing qualified name and file (`cross_file.rs:3393`); Lombok | test above (Java `a.m(1)` over `m(int)`/`m(String)` cross-file); fixture `unc/java` (same, intra-file) |
| `preprocessor` | one `#if` alternative of a C/C++/ObjC function in the caller's file | intra-file `PREPROC_ALTERNATIVE_LANGS` arm (`intra_file.rs:1005`) | test above; fixture `unc/cpre` (`main -> pick` twice, `medium`) |
| `name-only` | bound by name alone, with no import, include or receiver tying it to the file | cross-file default (`cross_file.rs:3378`, `3404`), `cause_of` with one target; FFI name fallbacks (`ffi.rs:126`, `179`, `276`); Rails/Phoenix view helpers (`frameworks/haml.rs:32`, `74`) | tests `haml.rs` (`rails-view-helper`, `low`, `name-only`) and `eex.rs`; fixture `ql13` (`q::select -> q::toString` medium) |
| `shared-include` | reached through an include several files could satisfy (a shared path suffix, or equally near include roots) | cross-file when the target's file is in `uncertain_includes` (`cross_file.rs:3397-3403`) | test above (`a/util.h`, `b/util.h`); fixture `unc/c` (`use -> shared` medium) |
| `out-of-scope` | a nested function called from outside the function that holds it | intra-file `lexically_hidden` (`intra_file.rs:879`) | test above (`d.sibling -> d.outer.inner`) |
| `unreachable` | the site is in code that never runs (only under `--dead-code`, which computes the regions) | `cgg_resolve::unreachable` (`unreachable.rs:84`) | test `an_unreachable_site_names_its_cause`; fixture `unc/py` (`a.h -> a.f` after `return`, medium) |

`--why-live` prints each hop's cause, and `--rollup` keeps a cause only when every folded edge agrees (`crates/cgg/src/rollup.rs:545-546`; CHANGELOG 0.17.0).

Per-language differences come from four sources:

- what the plugin extracts (locals, types, arity);
- which language-specific scope engine sets `module_certain` (`cross_file.rs:5400-5620`: modules.rs for JS/TS/Python/Go/Lua; libscope for Dart, Zig, Perl, Elixir and Scala; PhpIndex for PHP; dedicated arms for Clojure and Erlang);
- the per-language arms of `CertainCtx::anchored` and `unique_owner_names`;
- the bare-import arm (`cross_file.rs:2728-2736` at 0.11.0), which instead of `CertainCtx` requires `import_binding_certain` since 0.11.1 (the copy is in the caller's include closure, or no other file carries its qn).

## Legend

| Mark | Meaning |
| --- | --- |
| ✅ | full: works for the language's mainstream forms, with no observed false `high` from this capability |
| 🟡 | partial: works for some forms only, or works but has a verified defect (false `high` or an unreachable `high`) |
| ⬜ | none: the language has the concept and cgg does not support it |
| — | n/a: the concept does not exist in the language (no receivers, no inheritance, no overloads, no imports), or the language class makes it moot |
| ❔ | unverified: the language doc is silent and no fixture was run for this cell |

### Columns

| Column | Capability | Where it lives |
| --- | --- | --- |
| **IF** | Intra-file single candidate → `high` | `intra_file.rs:629-640` |
| **PATH** | Cross-file `high` through an exact, import-anchored or module-anchored path (`module_certain`, `CertainCtx::path`) | `cross_file.rs:2722-2726`, `4488-4498`, the scope engines at `5400-5620`, `5766`, `5960-5967`, `6073-6272` |
| **TYPED** | `high` through a typed receiver: declared parameter, local or field, cast, or construction naming one owner (`OwnerFacts` + `anchored`) | `cross_file.rs:4504-4518`, `4582-4651`, `6133-6141` |
| **INHER** | `high` for an inherited member or `super` (`one_declaring_ancestor`, `bases_anchored`) | `cross_file.rs:4554-4565`, `4654-4691`, `4697-4699`, `6510-6640` |
| **ARITY** | An overload or clause set cut to one by argument count → `high` | `type_hints.rs:1583` (`OVERLOAD_ARITY_LANGS` = java, scala, cpp at 0.11.0; since 0.11.1 also csharp, groovy, swift, kotlin, typescript, `type_hints.rs:2622` at 0.15.1; `ql` since 0.17.0, `type_hints.rs:2635-2645`; `apex` and `solidity` since 0.17.1, `type_hints.rs:2651`), `intra_file.rs:835-860`, `870-932`, `cross_file.rs:2611-2643`, `4811-4830` |
| **COPIES** | Same-name copies (vendored, `#[cfg]`/build-tag/preprocessor twins, redefinitions) demote to `medium` or are refused, never `high` | `qn_collisions` `cross_file.rs:1009-1021` → `CertainCtx::path`. C-family include paths several headers match (0.16.1): the copy under an include root that is an ancestor of the including file wins over nearer roots beside or below it, test, mock and another program's private copies rank last, and only a sole match or a single best ancestor root is `high`; any other pick among copies, and anything reached only through one, is `medium` (`uncertain: shared-include` when the roots tie). Tests `c_suffix_include_picks_the_include_root_nearest_the_includer` (`medium`), `c_suffix_include_prefers_an_ancestor_root_to_a_nearer_subdirectory` (`high`), `c_suffix_include_skips_a_sibling_programs_private_copy` (not `high`) and `c_suffix_include_between_equally_near_roots_is_uncertain` (`resolve.rs:4579-4777`). Since 0.17.1 an exact or import-anchored path (`Util.go()`, `import p.Util` + `Util.go()`, a module alias, a bare imported name) whose qualified name several files carry binds the copy nearest the caller (`qn_copies_near`, reading `CopyScope`), not the one `by_qn` indexed last: carriers in files of different packages keep only those whose package the caller sees, copies narrow to the nearest group, a tie or a nearest group over `--fanout-cap` is refused (`candidates-in-other-files`), and when exactly one copy is a bodiless declaration (a Kotlin `expect`) it is the callee. Tests `a_path_to_copied_classes_binds_the_nearest_copy`, `an_imported_path_to_copied_classes_binds_the_nearest_copy`, `kotlin_expect_declaration_takes_a_call_its_platform_copies_tie_on` (`crates/cgg/tests/receiver_copies.rs`). PHP and Lua copies narrow by distance only (no package is read) |
| **SCOPE** | No false `high` from scope blindness: params and locals shadowing a callable, out-of-scope nested defs, unimported modules, other classes' members | locals tables `crates/cgg-lang/src/locals.rs:380-393` (JS, TS, Python, Lua, Scala, Kotlin, Swift, Rust, Dart, OCaml, Zig only at 0.11.0; 0.11.1–0.13.x added Go, C#, C, C++, Groovy, R, Julia, Haskell, Clojure, Nix, Starlark, Solidity, F# and Fortran — `spec` and `collect` in `locals.rs`) |
| **HEUR** | A receiver type that was only guessed (`weak_receiver_type`: name heuristic, return-type guess, file-wide last write) is never `high` | set in `type_hints.rs:805-811`, `853`, `865`, `943`; honoured cross-file (`cross_file.rs:2724`, `4489`, `5203`); **not** honoured intra-file (`intra_file.rs:638`) at 0.11.0; honoured by intra-file's single-candidate, overload and clause arms since 0.11.1 (CHANGELOG WS19; fixture `m14/py`) |
| **LOWG** | The opt-in `low` unique-name guess (`--guess-unique-names`) | `cross_file.rs:2681-2706`, gated `lang == "rust"` (`2687`) |
| **MARK** | Mermaid `?` on arrows with no `high` site | `crates/cgg-format/src/mermaid.rs:21`, `266-277` (language-agnostic) |

## The matrix

| Language | IF | PATH | TYPED | INHER | ARITY | COPIES | SCOPE | HEUR | LOWG | MARK | notes |
| --- | --- | --- | --- | --- | --- | --- | --- | --- | --- | --- | --- |
| rust | ✅ | ✅ | ✅ | — | — | ✅ | ✅ | ✅ | ✅ | ✅ | Crate-anchored `rust_owner_certain` (`cross_file.rs:4713-4770`). Guessed `let` types are weak and `medium` in both linkers (0.15.1 fixture `rs/`: `let k = make(); k.kw()` → `K::kw` medium). Pattern-bound, `Deref` and glob paths are always `medium` |
| python | ✅ | ✅ | ✅ | ✅ | — | ❔ | ✅ | ✅ | ⬜ | ✅ | *0.13.3 (fixture `m14/py`): the name-heuristic `def f(k): k.kw()` now binds `K.kw` at `medium` — fixed in 0.11.1 (WS19: intra-file honours `weak_receiver_type`).* **Name-heuristic types reach `high` intra-file** (fixture `py/`: `def f(k): k.kw()` → `K.kw` high; doc fixtures f4-f6) |
| kivy | 🟡 | — | 🟡 | — | — | 🟡 | 🟡 | — | ⬜ | ✅ | No `CertainCtx`; band comes from the owner score in `link_kivy_python` (`ffi.rs:381-428`). Owner matched by name only, and a name-only fallback binds unrelated classes |
| javascript | ✅ | ✅ | ✅ | 🟡 | — | ❔ | ✅ | ✅ | ⬜ | ✅ | *0.15.1 (fixture `jsh/`): `function f(base) { base.step(); }` binds `Base.step` at `medium` (weak heuristic).* *0.13.3 (fixture `m14/js`): `const x = new X(); x.m()` binds `X.m` at `high` with a same-named `Y.m` present — the construction types the local since 0.11.1 (WS23).* `const x = new X(); x.m()` is not a typing source (fixture `js2/` go2 fans out to `Other.run`). `anchored` requires the caller's file (`cross_file.rs:4605`). Cross-file `super` is `medium` |
| typescript | ✅ | ✅ | ✅ | 🟡 | ✅ | ❔ | 🟡 | ✅ | ⬜ | ✅ | *0.15.1 (fixture `tsf/`): `this.<field>` typed since 0.15.0 (`this.s.run()` with `s: Svc` imported → `Svc.run` high cross-file); the lowercase heuristic is `medium` (typescript.md §14).* *0.13.3 (fixtures `m14/ts`, `m14/ts2`): annotated and `new` locals bind `Svc.run` at `high` with `Other.run` present, and an overload set cut to one by arity is `high`; TypeScript is in `OVERLOAD_ARITY_LANGS` since 0.11.1.* **Annotated and `new` locals fan out** (fixtures `ts/` go4 `const t: Svc = new Svc()` and `ts3/` → 3 `medium` edges). Lowercase heuristic gives false `high` (doc f16). Overload sets always `medium` |
| go | ✅ | ✅ | ✅ | ⬜ | — | ✅ | ✅ | ⬜ | ⬜ | ✅ | *0.13.3 (fixture `m14/go`): a parameter and a `range` variable named like a package function are `shadowed-by-local` — Go has a locals table since 0.11.1 (WS27).* No locals table: param and range shadowing give false `high` (doc f10). File-wide `var` last write wins (f9). The `New*` heuristic is firm. Embedded promotion is never `high` |
| java | ✅ | ✅ | ✅ | ✅ | ✅ | ✅ | ✅ | ✅ | ⬜ | ✅ | *0.13.3 (fixture `m14/jv`): cross-file arity-to-one is now `high` (`CertainCtx::path` treats a qualified name carried only within one file as one callee).* **Cross-file arity-to-one stays `medium`** (fixture `jv/`), because overloads share a QN in `qn_collisions` (`cross_file.rs:1013-1021`) and `CertainCtx::path` refuses |
| kotlin | ✅ | ✅ | ✅ | 🟡 | ✅ | ❔ | ✅ | ❔ | ⬜ | ✅ | *0.13.3 (fixture `m14/kt`): `over(1)` binds the one-parameter overload at `high`; Kotlin is in `OVERLOAD_ARITY_LANGS` since 0.11.1.* `super` is never `high` (blanket `super_owner_may_be_anonymous`). Not in `OVERLOAD_ARITY_LANGS`: fixture `kt/` `over(1)` → both overloads `medium` |
| c | ✅ | ✅ | — | — | — | 🟡 | ✅ | — | ⬜ | ✅ | *0.16.1: a header several files match binds the copy under the single best ancestor include root at `high`; a nearer root that is not an ancestor, a tie, or a pick among test/mock/private copies is `medium` (tests `c_suffix_include_*`, `resolve.rs:4579-4777`; corpus: 13,233 C/C++ `high`→`medium` moves, CHANGELOG 0.16.1).* *0.13.3 (fixture `m14/c`): a function-pointer parameter named like a function is `shadowed-by-local` (C locals since 0.11.1, `locals::collect_c`).* No locals: a function-pointer param named like an included function gives a false `high` (doc §07 f7). Preprocessor alternatives in an included file bind once at `high` (`cross_file.rs:7316-7360`); in the caller's own file each binds at `medium` (`PREPROC_ALTERNATIVE_LANGS`) |
| cpp | ✅ | ✅ | ✅ | ✅ | ✅ | ✅ | ✅ | ❔ | ⬜ | ✅ | *0.16.1: include-root ranking as in the c row (shared `include` arm, `cross_file.rs:2081`).* *0.13.3 (fixture `m14/cpp`): the function-pointer parameter shadow is `shadowed-by-local`.* No locals table: fn-pointer param false `high` (doc f11). Static-field-chain calls are `medium`; a namespace-alias call is `high` (0.15.1 fixture `cpa/`: `namespace d = lib::detail; d::util()` → `lib::detail::util` high). Cross-file arity-to-one **is** `high` (fixture `cp/`) |
| csharp | ✅ | ✅ | ✅ | ✅ | ✅ | ✅ | ✅ | ✅ | ⬜ | ✅ | *0.13.3 (fixtures `m14/cs`, `m14/cs2`): `M(1)` binds the one-parameter overload at `high`, and an `Action Helper` parameter shadows `Helper()` (`shadowed-by-local`).* No arity narrowing (fixture `cs/`: `M(1)` → both overloads `medium`). Owner uniqueness is keyed per directory (`cross_file.rs:4415`), so namespace-narrowed singles stay `medium`. Delegate-shadow false `high` (doc f11b) |
| bash | ✅ | ✅ | — | — | — | ✅ | — | — | ⬜ | ✅ | *0.13.3 (fixture `m14/sh`): `source ./b.sh` binds `b.sh:dup`, not the un-sourced `c.sh:dup` — fixed in 0.11.1 (WS19: include-style imports bind the copy the include names; a path several files share binds each at `medium`).* **The sourced-name `high` ignores copies**: fixture `sh2/` binds the *un-sourced* `c.sh:dup` at `high`, and renaming the file flips the target. Cause: bare-import arm `cross_file.rs:2728-2736` |
| ruby | ✅ | 🟡 | 🟡 | ✅ | — | ✅ | 🟡 | ❔ | ⬜ | ✅ | *`require_relative` copies fixed in 0.11.1 (WS19).* A reopened class binds a subclass method at `high` (p3; 0.15.1 fixture `rb/`: `Shop::Base::again -> Shop::Derived::step` high). Only construction receivers are typed |
| swift | ✅ | 🟡 | 🟡 | ✅ | ✅ | ❔ | ✅ | ✅ | ⬜ | ✅ | *0.15.1 (fixtures `sw/`, `swa/`, `sw2/`): a cross-file static or construction call (`Square.make()`, `Square(side: 1).cleanup()`) binds `high` when `Square` is declared in one file, `medium` when an `extension Square` puts members in another file (owner uniqueness is per file); `over(1)` binds one overload `high` (Swift is in `OVERLOAD_ARITY_LANGS`); a stored property with a declared type types `self.x.m()` (0.15.1), while an annotated local `let t: Svc = Svc(); t.run()` still fans out at `medium`.* *0.13.3 (fixtures `m14/swift`, `m14/sw2`): `let engine = Motor(); engine.start()` now binds `Engine.start` at `medium`, not `high` — still the wrong target, because the construction `Motor()` does not type the local (with two `start`s and a neutral local name, both bind at `medium`).* **`let engine = Motor(); engine.start()` → `Engine.start` at `high`** (fixture `swift/`). Owner uniqueness per file, so cross-file static and construction calls are `medium` |
| lua | ✅ | ✅ | ⬜ | — | — | ❔ | 🟡 | — | ⬜ | ✅ | No typed-receiver path at all. Use-before-`local` mis-binding is `high` (doc §07) |
| php | ✅ | ✅ | 🟡 | ⬜ | — | ✅ | 🟡 | — | ⬜ | ✅ | `$this->field` receivers typed by a declared property bind `high` (0.15.1; fixture `php/`: `$this->h->help()` → `Helper.help` high cross-file). Inherited and trait hits are never certain (no `one_declaring_ancestor` arm, `libscope.rs:2059-2293`). Intra-file binds another class's method at `high` (doc p10). No duck fan-out |
| dart | ✅ | ✅ | 🟡 | ✅ | — | ✅ | ✅ | ❔ | ⬜ | ✅ | Local receivers stay `medium`, even annotated ones (doc f10); field receivers are typed since 0.15.1 (fixture `dart/`: `s.run()` → `Svc.run` high). Extensions are `medium` |
| scala | ✅ | 🟡 | 🟡 | 🟡 | ✅ | ❔ | 🟡 | ❔ | ⬜ | ✅ | *0.13.3 (fixture `m14/scala`): cross-file `A.over(1)` binds one overload at `high`.* `super` is never `high`. Cross-file arity-to-one is `medium` (fixture `sc2/`), while intra-file is `high` (fixture `sc/`). A bare call to another object's member is a false `high` (doc f5; still true at 0.15.1, fixture `sc/`). Class fields are typed since 0.15.1 (fixture `sc2/`: `val s2: Square` → `s2.area()` high); local `val`s stay `medium` |
| hcl | 🟡 | ⬜ | — | — | — | — | ⬜ | — | ⬜ | ✅ | The only `high` path is a same-file label match, and it is always wrong (doc fixture c) |
| zig | ✅ | ✅ | ✅ | — | — | ✅ | ✅ | ✅ | ⬜ | ✅ | Type-function results are `medium` (`libscope.rs:1765`). The name heuristics are skipped for Zig (`type_hints.rs:815-820`) |
| objc | ✅ | 🟡 | 🟡 | ⬜ | — | ❔ | ❔ | ✅ | ⬜ | ✅ | Declared pointer types (`Engine *e`) are ignored (doc §05 line 151; 0.15.1 fixture `objc/`: `[eng start]` fans out at `medium`). The lowercase heuristic is weak and `medium` intra-file (fixture `objc2/`). `super` is `medium` |
| r | ✅ | 🟡 | — | — | — | 🟡 | 🟡 | — | ⬜ | ✅ | The `pkg::name` qualifier is never verified (bound by name at `medium`, 0.15.1 fixture `r2/`). Locals since 0.11.1 (`collect_r`). A bare call can bind another function's nested definition at `high` (f7; fixture `r/`) |
| groovy | ✅ | ✅ | ✅ | 🟡 | ✅ | ❔ | 🟡 | ❔ | ⬜ | ✅ | *0.15.1 (fixtures `grv/`, `grv2/`): locals since 0.11.1 (`collect_groovy`); a field `Svc s` types `s.run()` → `Svc.run` high (0.15.1); the bare same-file cross-class call is still a false `high` (`B1.go -> A1.onlyInA`).* *0.13.3 (fixture `m14/groovy`): `over(1)` binds one overload at `high`; Groovy is in `OVERLOAD_ARITY_LANGS` since 0.11.1.* Bare same-file call across classes is a false `high` (doc f13). `super` is never `high`. Overloads are always `medium` |
| julia | ✅ | 🟡 | — | — | ⬜ | ❔ | 🟡 | — | ⬜ | ✅ | Unimported nested modules give false `high` (doc p4; 0.15.1 fixture `jl/`: `deep(4)` high); parameter shadowing is fixed (`collect_julia`; `caller(helper) = helper(1)` is `shadowed-by-local`). Multiple-dispatch sets are always `medium` (not in `OVERLOAD_ARITY_LANGS`) |
| perl | ✅ | 🟡 | 🟡 | ✅ | — | ✅ | ❔ | — | ⬜ | ✅ | `use`d-package bare calls are `high` without an Exporter check (doc f7 `not_exported`). Untyped receivers are refused |
| elixir | ✅ | 🟡 | — | — | 🟡 | 🟡 | 🟡 | — | ⬜ | ✅ | An imported bare call can be `high` to the wrong module (doc f5 `E::e`). Multi-arity imports are `medium` and possibly the wrong clause |
| erlang | ✅ | 🟡 | — | — | 🟡 | ✅ | 🟡 | — | ⬜ | ✅ | A variable `Mod:f()` binds the local `f` at `high` (doc f10). Arity fallback gives a false `high` (f2). `-import` is always `medium` and arity-blind |
| fortran | ✅ | 🟡 | ❔ | ❔ | — | 🟡 | 🟡 | — | ⬜ | ✅ | Locals table since 0.11.1 (`collect_fortran`). File-wide `use` scope (0.15.1 fixture `fo/`: `nouse -> m2::work` high with no `use`, and `pr -> mb::area` high despite `only: myarea => area`) and a module-prefix leak give false `high`. Type-bound procedures (`obj%m`) are not covered by the doc (unverified) |
| clojure | ✅ | 🟡 | — | — | — | 🟡 | 🟡 | — | ⬜ | ✅ | `(comment …)` bodies and both `#?` branches give false `high` (0.15.1 fixture `clj/`); the `#_`, `let` shadow and no-`:refer` cases are fixed (clojure.md) |
| haskell | ✅ | 🟡 | — | — | 🟡 | ✅ | 🟡 | — | ⬜ | ✅ | Ignored `hiding` and type-class instance selection give false `high` (doc f2, f5; 0.15.1 fixtures `hs/`, `hs2/`); parameter shadowing is fixed (`collect_haskell`). A cross-file multi-equation call is `medium` |
| ocaml | ✅ | ⬜ | — | — | — | ✅ | 🟡 | — | ⬜ | ✅ | Cross-file `high` is unreachable: step 1b needs a qn `B.foo` that OCaml never produces (`cross_file.rs:5942-5968`). Wrong `high` to another function's local `let` |
| powershell | ✅ | 🟡 | 🟡 | ⬜ | — | ❔ | 🟡 | — | ⬜ | ✅ | No receiver types are recorded except type literals (`[T]::M()`). A non-exported module function is a `high` (doc f3; `Get-Private`, confirmed at 0.15.1). The `([B]$this)` cast binds `B.Hello` at `medium` by name (0.15.1 fixture `ps/`; no longer a self-edge) |
| solidity | ✅ | ✅ | 🟡 | ⬜ | ⬜ | ❔ | 🟡 | ❔ | ⬜ | ✅ | Cross-contract intra-file calls are false `high` (doc f1; 0.15.1 fixture `sol/`: `C.run -> D.freeA` high); the shadowed `helper()` is fixed (`collect_solidity`, 0.11.1). Overloads: `over(1)` → both `medium`. `super` and overloads are always `medium` (no arity) |
| fsharp | ✅ | ✅ | 🟡 | ⬜ | ⬜ | ❔ | ✅ | ❔ | ⬜ | ✅ | Only a first-group annotated param is typed. `base.M()` is `medium`. Module-qualified calls are `high` through `LibIndex::resolve_fsharp`; a bare call after a single `open` is `high` (0.15.1 fixture `fs/`), and a same-named parameter shadows |
| starlark | ✅ | 🟡 | — | — | — | ✅ | ✅ | — | ⬜ | ✅ | *Since 0.11.1 (starlark.md §14): `caller -> dup` binds the loaded file's copy at `high`, a shadowing parameter is `shadowed-by-local` (`collect_starlark`), and the nested def is `medium`. The 0.13.3 fixture `m14/st` (label `":b.bzl"`) was refused rather than bound.* **`load("b.bzl","dup")` binds `c.bzl:dup` at `high`** (fixture `st_84071/`, same arm `cross_file.rs:2728-2736`). Shadowed param and nested def are `high` (doc t2) |
| cmake | ✅ | 🟡 | — | — | — | 🟡 | 🟡 | — | ⬜ | ✅ | The named copy is bound since 0.11.1 (WS19). `high` to a `CMakeLists.txt` nothing includes (literal try-path; 0.15.1 fixture `cm/`: `include(nothing_here)` then `rootfn()` → `CMakeLists.txt:rootfn` high) |
| nix | ✅ | 🟡 | — | — | — | 🟡 | 🟡 | — | ⬜ | ✅ | An unbound `self.x` and an out-of-scope bare name are `high` (doc f2-f3; 0.15.1 fixture `nix/`); parameter shadowing is fixed (`collect_nix`). One site gets both a `high` edge and an exit node (f4) |
| verilog | ✅ | ⬜ | — | — | — | ✅ | ✅ | — | — | ✅ | Cross-file instantiation never resolves, so there are no `medium` edges at all |
| vhdl | ✅ | ⬜ | — | — | — | ✅ | ✅ | — | — | ✅ | Cross-file through `use` is `medium` only, even for a single candidate |
| asm | ✅ | ⬜ | — | — | — | ✅ | ✅ | — | — | ✅ | Nothing cross-file. FFI edges are always `medium` (`ffi.rs:117`, `160`) |
| smithy | ✅ | ⬜ | — | — | — | ✅ | ✅ | — | — | ✅ | The descriptor arm never sets `module_certain` (`cross_file.rs:5222-5240`), so a unique cross-file shape is `medium`. It is also namespace-blind |
| proto | ✅ | ⬜ | — | — | — | ✅ | ✅ | — | — | ✅ | The package qualifier is stripped, so an unambiguous `pkg.Msg` is `medium`. Descriptor→host edges are `low` (`descriptor.rs:141`) |
| graphql | ✅ | ⬜ | — | — | — | ✅ | ✅ | — | — | ✅ | A single-candidate cross-file type is `medium` (doc t1) |
| openapi | ✅ | ⬜ | — | — | — | ✅ | 🟡 | — | — | ✅ | A `$ref` inside `example:` gives a `high` edge (doc f). An explicit file `$ref` is still `medium` |
| asyncapi | ✅ | ⬜ | — | — | — | ✅ | 🟡 | — | — | ✅ | The wrong `x.yaml#/…/M` and deep-pointer refs are `high` (doc §03) |
| lean | ✅ | 🟡 | 🟡 | — | — | ❔ | 🟡 | ✅ | ⬜ | ✅ | `List.map (fun p => p.x)` with two `x` gives two `medium` edges (0.15.1 fixture `lean3/`). Type-annotation "calls" are `high` (not reproduced at 0.15.1; unverified). A qualified `B.foo` is not checked for an import (fixture `lean/`) |
| apex | ✅ | ✅ | ❔ | 🟡 | ⬜ | ❔ | ❔ | ❔ | ⬜ | ✅ | Added 0.15.0, extracted by the Java walker. Fixture `apexsql/`: class-qualified `Util.h()` from another file and from a trigger is `high`; `this(1)` and `super()` bind the constructor `high`; `new Acct()` over two constructors is `ambiguous-in-file` (Apex is not in `OVERLOAD_ARITY_LANGS`). Other cells not run |
| sql | ✅ | 🟡 | — | — | ❔ | ❔ | — | — | ⬜ | ✅ | Added 0.15.0. Fixture `apexsql/`: `PERFORM log_it(x)` and `EXEC dbo.Log_It2` (one definition spelling, ignoring case: `plugins::sql::settle_case`) bind `high` intra-file. A schema qualifier is a receiver hint only. Overloaded routines and copies not run |
| ql | ✅ | ✅ | 🟡 | ✅ | ✅ | ✅ | ✅ | ❔ | ⬜ | ✅ | Added 0.17.0. `ql_golden_resolver_edges_and_forbidden_pairs`: same-file and import-bound calls `high` (`Alias::select -> Util::ping` through `import Util as U`), `super.tag()` with one declaring base `high`, an unqualified `super.who()` over two bases `medium` (both), `X.super.p()` `high`; `ql_arity_casts_super_and_the_fanout_cap`: arity overloads (`src/1`, `src/2`) each `high`, casts `high`, a chained untyped receiver over the cap refused; `ql_calls_bind_the_copy_in_import_scope`: two in-scope copies of `Expr` → `medium`; `ql_unqualified_call_takes_the_innermost_enclosing_declaration` for SCOPE. TYPED 🟡: a declared type written unqualified whose name is not a module or file stem in scope (`from Sink s` with `Sink` declared in an imported `Flow.qll`) is refused `external-module` instead of typed, so `s.describe()` makes no edge (fixtures `docs-fx2/m12-17/{ql,ql2}`; `Flow::Sink s` binds). A member call through an untyped chained receiver can bind a classless predicate by name at `medium` (`uncertain: name-only`, fixture `ql13`) |

### Row-by-row evidence (what each mark rests on)

- **IF ✅ everywhere except HCL and Kivy.**
  - `intra_file.rs:629-640` emits `Confidence::High` for any single same-file candidate, with no other check.
  - HCL is 🟡 because its only match is a block label (hcl.md §14).
  - Kivy is 🟡 because KV→Python binding is scored, not linked (kivy.md §14).
  - Same-file value-reference edges are always `medium` (`intra_file.rs:242`).
- **PATH.**
  - ✅ where the language's scope engine or `CertainCtx::path` gives `module_certain` on the mainstream import form:
    - Rust `rust.md` §14 (`rust_owner_certain`).
    - Python `modules.rs:1914-1959`.
    - JS/TS: fixture `js2/` go3 (`new Svc().run()` with `Svc` imported is `high`).
    - Go `modules.rs` `go_same_package`.
    - JVM: `cross_file.rs:5766` with `qn_carries_module`.
    - C: include closure (c.md f1).
    - C#: `using static` (csharp.md f1).
    - Lua `modules.rs:1702-1705`.
    - PHP `libscope.rs:2059-2293`.
    - Dart `libscope.rs:589-689`.
    - Zig `libscope.rs:1479-1486`.
    - Solidity: solidity.md f3/f6.
    - Groovy: groovy.md f1/f5.
  - 🟡 where the path exists but is either unguarded, so false `high` is observed, or covers only some forms (see notes). Swift is 🟡: `unique_owner_names` is per file, so a type whose members an `extension` spreads over files is `medium` (fixture `sw/`).
  - ⬜ where cross-file `high` is unreachable:
    - OCaml.
    - HCL, Verilog, VHDL, asm.
    - All five descriptor languages (`cross_file.rs:5222-5240` returns candidates without `module_certain`).
- **TYPED.**
  - ✅ where declared params, locals, casts and constructions all reach `high`.
  - 🟡 where only some shapes reach it:
    - TS: `this.<field>` since 0.15.0; a class whose base chain leaves the tree keeps the untyped reading (`TsClassIndex::field_call_typable`).
    - Ruby: construction only.
    - Swift: params and casts; cross-file construction is `medium`.
    - Dart and Scala: locals are `medium`; fields are typed since 0.15.1 (as in Groovy, Swift, PHP, Java and C++).
    - PHP: PhpIndex params and construction.
    - PowerShell: type literals only.
    - F#: first param group only.
    - ObjC: class receivers only.
    - Perl: invocant only.
    - Solidity: typed params.
    - Lean: typed param, plus a false `high` through file-wide typing.
    - Kivy: owner score.
  - JS/TS anchoring requires the candidates in the caller's file (`cross_file.rs:4605`). The scala arm requires the directory to mirror the package (`cross_file.rs:4627-4642`). Every other language takes `_ => true` (`cross_file.rs:4643`).
- **INHER.**
  - ✅ where `one_declaring_ancestor` and `bases_anchored` apply and `super` can be `high`: Python, Java, C++ (typed), C#, Ruby, Swift, Dart, Perl.
  - 🟡 for Kotlin, Scala and Groovy: inherited bare and typed calls can be `high`, but `super` never is (`cross_file.rs:4697-4699`, `5287`).
  - 🟡 for JS and TS: same-file only.
  - ⬜ for Go: embedded promotion is `certain:false` (go.md §14).
  - ⬜ for PHP: always uncertain.
  - ⬜ for ObjC, Solidity, F# and PowerShell: `super`/`base` are `medium`, or no class model exists.
- **ARITY.**
  - `OVERLOAD_ARITY_LANGS` = java, scala, cpp, csharp, groovy, swift, kotlin, typescript, ql, plus apex and solidity since 0.17.1 (`type_hints.rs:2651`) (`type_hints.rs:2635` at 0.17.0, `ql` added then; `:2622` at 0.15.1; java, scala, cpp at 0.11.0).
  - The clause languages (Erlang, Elixir, Haskell) use `clause_targets` (`intra_file.rs:906-932`) and Elixir `resolve_elixir` (`cross_file.rs:5547-5552`).
  - ⬜ for overloading languages outside the list that `binds_same_name_set` still groups (`intra_file.rs:835-856`): F#, Solidity (0.15.1 fixture `sol/`: `over(1)` → both overloads `medium`), Julia and Apex. *(0.17.1: Apex and Solidity joined `OVERLOAD_ARITY_LANGS` (Solidity without an argument count, so its sets expand whole); fixture `target/scratch/fx0171docs/apex`: `r2.find(1)` and `r2.find(1, 2)` each bind their own overload `high`.)*
  - Java and Scala cross-file arity-to-one is `high` since 0.11.1 (rows above). C++ is ✅: fixture `cp/` gives cross-file `high` via the include closure.
- **COPIES.**
  - ✅ where a doc fixture shows copies demoted or refused:
    - Rust `#[cfg]` twins.
    - Go build tags (f12).
    - Java same-name class (f2).
    - C++ f7c.
    - C# two dirs.
    - PHP copies in one file.
    - Dart several namespaces.
    - Zig (`cross_file.rs:5461-5463`).
    - Perl and Erlang `narrow_copies`.
    - Haskell.
    - Verilog, VHDL and asm (refused).
    - The descriptor languages (always `medium`).
  - Bash, Starlark and Ruby are fixed (WS19, 0.11.1). 🟡 for CMake: only the literal `CMakeLists.txt` try-path still binds `high` (fixture `cm/`).
- **SCOPE.**
  - ✅ requires a locals table (`locals.rs:380-393`) and no observed scope false `high`.
  - Java and C# have no bare call through a local, so Java is ✅ by language shape.
- **HEUR.**
  - `weak` is computed for every language that reaches pass 3 of `propagate_types_with_returns` (`type_hints.rs:557-943`). Only Zig skips the name heuristics (`815-820`).
  - Cross-file honours it (`cross_file.rs:2724`, `CertainCtx::path` `4489`), and intra-file has since 0.11.1 (WS19). Python, Swift, TS, JS, ObjC, Rust and Lean are `medium` at 0.15.1 (fixtures `rs/`, `jsh/`, `objc2/`, `lean3/`).
  - ⬜ for Go only: the `New*` naming convention is a firm type and beats the declared result (fixture `go/`: `n := NewServer(); n.Zap()` with `func NewServer() *Other` → `Server.Zap` high).
  - ✅ for Java (test `java_declared_receiver_through_import_is_high_file_wide_guess_is_medium`), C# and Zig.
  - ❔ where no doc or fixture exercised the heuristic.
- **LOWG.** Rust only (`cross_file.rs:2687`). ⬜ for every other language with name lookup; — for HDLs, asm and descriptors.
- **MARK.** Generic. The rendering is `mermaid.rs:266-277`; every language doc §14 cites a fixture arrow, or says the arrow is generic.

## Parity gaps

Ranked by how many languages a gap affects, and by how wrong the resulting `high` is.

1. **Intra-file `high` ignores `weak_receiver_type`. This affects every language with a type heuristic (Python, Swift, TS, JS, ObjC, Go, Rust, Lean). Cross-file already honours the flag.** *Fixed in 0.11.1 (WS19); fixture `m14/py` now gives `medium`, and at 0.15.1 Rust, JS, ObjC and Lean do too (fixtures `rs/`, `jsh/`, `objc2/`, `lean3/`). Go `New*` remains a false `high`, but that type is firm, not weak.*
   - Evidence: `intra_file.rs:629-640` emits `High` unconditionally, while `cross_file.rs:2724` and `CertainCtx::path` (`4489`) refuse `high` when the receiver type is weak.
   - Fixture `py/`: `def f(k): k.kw()` → `K.kw` `high`, with `J.kw` also present.
   - Fixture `swift/`: `let engine = Motor(); engine.start()` → `Engine.start` `high`, which is the wrong class.
   - Python doc §14 lists the same defect, and swift.md §14 flags it too.
   - Effort **S**: gate the intra-file single-candidate arm on `!rref.weak_receiver_type` when a receiver is present. Measure edge movement across the full corpus, because Rust WS13 history shows `high` counts are load-bearing.
2. **The bare-import arm bypasses `CertainCtx` (Bash, Starlark, and likely CMake, PowerShell, R and Ruby), unlike the guarded module path that Python, JS and Lua take.** *Fixed for the include-style imports in 0.11.1 (WS19: Bash `source`, Ruby `require`, R `source()`, PowerShell dot-source, Solidity `import`, Starlark `load`, CMake `include`, Lua `require` bind the copy the include names, and a shared name is `high` only when the copy is in the caller's closure — `import_binding_certain`). Re-run for Bash (`m14/sh`) and Starlark (`m14/st`) at 0.13.3; the others rest on CHANGELOG text.*
   - Evidence: `cross_file.rs:2728-2736` grants `High` when `cids.len()==1 && direct_imports.contains_key(&r.name)` with no `qn_collisions` or `CertainCtx::path` check.
   - Fixture `sh2/`: `a.sh` sources `b.sh`; `c.sh` defines `dup` too; the call binds `c.sh:dup` at `high`, and renaming `c.sh`→`0c.sh` makes it bind `b.sh` instead (the choice is name-order dependent).
   - Fixture `st_84071/`: `load("b.bzl","dup")` → `c.bzl:dup` `high`.
   - Effort **S** (add `cert.path(cids)` to the arm). Separately, the lookup must restrict to the sourced or loaded file: **M**.
3. **No locals table, so there is no shadowing guard for Go, C, C++, C#, R, Groovy, Julia, Haskell, Clojure, Nix, Starlark, Solidity, Fortran and Perl. Rust, Kotlin, Dart, Scala, Swift, Python, JS, TS, Lua, OCaml and Zig have one.** *Mostly closed in 0.11.1–0.13.x: Go, C#, C, C++, Groovy, R, Julia, Haskell, Clojure, Nix, Starlark, Solidity, F# and Fortran now have locals (`locals.rs` `spec`/`collect`); re-run for Go, C, C++ and C# (`m14/{go,c,cpp,cs2}`). Perl still has none. The false highs left in R, Julia, Haskell, Clojure, Nix, Fortran, Groovy and Solidity at 0.15.1 are not shadowing defects (rows above).*
   - Evidence: `locals.rs:380-393` lists only 11 languages.
   - False `high` from shadowing is observed in go.md (f10), c.md (f7), cpp.md (f11), csharp.md (f11b), r.md (f8c), julia.md (p6), haskell.md (f2), clojure.md (p1), nix.md (f1), starlark.md (t2) and solidity.md (f1).
   - Effort **M** per language (a `Spec` of binder node kinds), **L** in total.
4. **Cross-file arity-narrowed overloads are never `high` in Java or Scala, while C++ gets `high`.** *Fixed: Java and Scala cross-file arity-to-one is `high` at 0.13.3 (`m14/{jv,scala}`).*
   - Evidence: fixture `jv/` (`A.over(1)` from `B.java` → `medium`), fixture `sc2/` (`A.over(1)` → `medium`), fixture `cp/` (C++ `over(1)` cross-file → `high`). The intra-file Scala case is `high` (fixture `sc/`).
   - Cause: overloads share a QN, so `qn_collisions` (`cross_file.rs:1013-1021`) contains it and `CertainCtx::path` refuses. CLAUDE.md's "an overload set narrowed to one by arity" is `high` only intra-file or through the C-family path.
   - Effort **S**: exempt collisions that are one file's overload set (`one_method`, `cross_file.rs:4787`) when arity left one.
5. **No arity narrowing for Kotlin, C#, Swift, Groovy, F#, Solidity, TypeScript or Julia, compared with Java, Scala and C++.** *Kotlin, C#, Swift, Groovy and TypeScript joined `OVERLOAD_ARITY_LANGS` in 0.11.1 (re-run for Kotlin, C#, Groovy, TS); F#, Solidity and Julia are still absent.*
   - Evidence: `OVERLOAD_ARITY_LANGS` (`type_hints.rs:1583`). Fixtures `kt/` and `cs/` show `over(1)`/`M(1)` → both overloads `medium`. kotlin.md, groovy.md, solidity.md and fsharp.md §14 show the same.
   - Effort **M**: the plugins must set `RefRecord::arity`, and `accepts_arity` must handle named/default args (Kotlin, C#, Swift labels).
6. **JS and TS locals are not a typing source (`const t = new X()`, or annotated `const t: X = …`), unlike Dart params, Kotlin/Java locals and Go `x := NewT()`.** *Fixed in 0.11.1 (WS23); `m14/{js,ts}` bind at `high`.*
   - Evidence: fixture `ts3/` (same-file `const t = new Svc(); t.run()` → 3 `medium` edges, including `Third.run` in another file) and fixture `ts/` go4 (`const t: Svc = new Svc()` → 2 `medium`); javascript.md §05 lines 193-196 and typescript.md §05 lines 209-210 agree.
   - Effort **M**: a file-wide or scoped `local_types` capture for `lexical_declaration`/`variable_declarator`.
7. **Kotlin, Scala and Groovy `super` is never `high` because of a blanket language rule, while Java, C#, Python and Dart judge it per call.**
   - Evidence: `super_owner_may_be_anonymous` (`cross_file.rs:4697-4699`, applied at `5287`) excludes the whole language because anonymous-object `super` is recorded against the enclosing class.
   - Effort **M**: record whether a site is inside an object expression or anonymous class (plugin), then refuse only those sites.
8. **Descriptor languages (Smithy, Proto, GraphQL, OpenAPI, AsyncAPI) can never reach cross-file `high`, even with one candidate or a fully qualified name.**
   - Evidence: `cross_file.rs:5222-5240` returns `by_simple` candidates (up to 4) without setting `module_certain`; graphql.md t1 (one `Person` → `medium`); proto.md (package qualifier stripped).
   - Effort **S** for a single candidate whose namespace or package matches (Smithy `ns#Shape`, proto `pkg.Msg`, an OpenAPI file `$ref`). **M** for namespace-aware narrowing.
9. **PHP inherited and trait members are never `high`, while Java, C#, Dart and Ruby use `one_declaring_ancestor`.**
   - Evidence: php.md §14 (`libscope.rs:2059-2063`, `2187-2189`, `2286-2293`: `certain` only for a hit on the class itself).
   - Effort **M**: count declaring ancestors in `PhpIndex`, including traits.
10. **OCaml cross-file `high` is unreachable, while F# (stem-matched module) and Haskell (single opened module) reach it.**
    - Evidence: ocaml.md §14 (step 1b at `cross_file.rs:5942-5968` needs qn `B.foo`, and OCaml qns carry no module, ocaml.md §02).
    - Effort **M**: give file-module-qualified qns or a module-to-file map (`module_files` already exists for `open`).
11. **Swift owner uniqueness is per file, so a cross-file static or construction call is `medium`; Kotlin and Java judge owners by QN path.** *Partly: at 0.15.1 a cross-file static or construction call is `high` when the type is declared in one file (fixture `sw/`); it stays `medium` when an `extension` puts members in another file.*
    - Evidence: `unique_owner_names` `_ => (path, file_path())` (`cross_file.rs:4416`); swift.md §14 (b.swift L5, L7).
    - Effort **S/M**: treat a Swift module (target directory) as the site, as Go and C# use directories.
12. **C# owner uniqueness is keyed per directory even after namespace narrowing has left one candidate, while Java uses the QN path.**
    - Evidence: `cross_file.rs:4415`; csharp.md §14 f3/f4 (`Util.Go` `medium`).
    - Effort **S**: key C# by namespace QN when the plugin recorded one (`FileFacts::packages`).
13. **ObjC ignores declared receiver types (`Engine *e`), while C++ and Swift use them.**
    - Evidence: objc.md §05 line 151 (`Engine *eng` fans out to `Engine::start` + `Motor::start`).
    - Effort **M**: record declaration types into `local_types` in the objc plugin.
14. *Still open at 0.15.1: fixture `erl/` `-import(b, [g/1])` then `g(1)` binds `b:g/2` at `medium`, so it also picks the wrong arity.* **Erlang `-import` bare calls are always `medium` and arity-blind, while Elixir `import` bare calls reach `high` (and Elixir module-qualified calls are arity-narrowed).**
    - Evidence: erlang.md §14 (f2, f3); elixir.md §14 (`cross_file.rs:5945-5975`).
    - Effort **S**.
15. **Dart and Scala local and field receivers stay `medium`, while Kotlin and Java locals and fields reach `high`.** *Fields are typed since 0.15.1 (Dart, Scala, Groovy, Swift, PHP, Java, C++); locals are still `medium` (fixtures `dart/`, `sc2/`).*
    - Evidence: dart.md §14 (f1 L55-57, f10); scala.md §14 (local `val`, constructor param, class `val`).
    - Effort **M**.
16. **JS/TS typed anchoring requires the candidate in the caller's file. Python accepts "imported from the candidate's own package".**
    - Evidence: `CertainCtx::anchored` `"javascript" | "typescript" => in_caller_file` (`cross_file.rs:4605`).
    - Mitigated for imported classes by the ModuleIndex path: fixture `ts/` go (param `s: Svc` imported → `high`), fixture `js2/` go3. It still bites for types reached through re-exports or by name only.
    - Effort **M**.
17. **Bare calls into imported modules (Perl `use`, PowerShell `Import-Module`, Lean qualified names) bind `high` without an export or import check, while JS/TS/Python follow module exports (`modules.rs`).**
    - Evidence: perl.md §14 (`not_exported` `high`), powershell.md §14 (`Get-Private` `high`), lean.md §14 (`B.foo` without `import`).
    - Effort **M** each.
18. **The `--guess-unique-names` low band exists only for Rust.**
    - Evidence: `cross_file.rs:2687`. This is deliberate (CLAUDE.md), but no other language has an opt-in `low` recall path.
    - Effort **S** to generalise the gate. Generalising would need per-language guards like `unique_name_guess`'s.
19. **Kivy, HCL, Verilog, VHDL and asm have no structural `high` beyond same-file names.**
    - HCL's only `high` is wrong (hcl.md fixture c).
    - Verilog and asm never resolve cross-file.
    - Kivy owner matching is by bare class name (`ffi.rs:424-428`).
    - Effort **M** each.

## Doc corrections

Items 1–3 are still open in the language docs at 0.15.1 (rust.md, typescript.md and zig.md still carry the text).

1. **rust.md §14** says "Rust does not set `weak_receiver_type` (Python only)". This is wrong: `type_hints.rs:805-811` marks a Rust receiver weak whenever its type came from the file-wide map rather than a visible `let` (`rust || …`). Strategies 4 and 2 (`type_hints.rs:853`, `865`) mark weak for every language, and `type_hints.rs:943` writes the flag on every reference.
2. **typescript.md §14** says "Not applicable: `weak_receiver_type`". This is wrong for the same reason. TS receivers typed by the lowercase heuristic (`find_constructor_assignments`) are marked weak; the false `high` in fixture f16 arises because intra-file ignores the flag (`intra_file.rs:638`), not because the flag is never set.
3. **zig.md §14** says "`weak_receiver_type` is never set for Zig … unverified". This is now resolved: Zig skips the name heuristics (`type_hints.rs:815-820`), and its locals are a scoped reading (`scoped_reading = cpp || zig`, `type_hints.rs:741`), so the file-wide weak branch (`806`) does not fire.
4. **starlark.md §14** says "Why the collision check did not lower these to medium is unverified". The cause is the bare-import confidence arm `cross_file.rs:2728-2736`. It grants `High` for one candidate whose bare name is in `direct_imports`, without `CertainCtx::path`/`qn_collisions`. Reproduced with fixture `st_84071/` (`load("b.bzl", "dup")` → `c.bzl:dup` `high`). The same fixture with label `":b.bzl"` or `"//:b.bzl"` gave no edge (audit: `candidates-in-other-files`, 2 candidates), not the `medium` that doc fixture t4 reports. That behaviour depends on the shape (unverified which). *(0.11.0 finding; superseded in 0.11.1, see parity gaps 2 and 4.)*
5. **bash.md §14** says "CLAUDE.md's `CertainCtx` rule … is evidently not enforced on this path". This is confirmed, and the mechanism is the same arm (`cross_file.rs:2728-2736`). The wrong choice also depends on file name order: fixture `sh2/` binds `c.sh:dup`, and after renaming `c.sh`→`0c.sh` it binds `b.sh:dup`, both at `high`. *(0.11.0 finding; superseded in 0.11.1, see parity gaps 2 and 4.)*
6. **scala.md §14** says "every overload binding, even when narrowed to one (fixture f4)" is `medium`. This is wrong for intra-file calls: fixture `sc/` (`def over(x: Int)`, `def over(x: Int, y: Int)`, `over(1)` in the same object) gives one `high` edge, because Scala is in `OVERLOAD_ARITY_LANGS` and `intra_file.rs:660-669` gives `High` for one survivor. Only the cross-file case is `medium` (fixture `sc2/`).
7. **java.md §14** says cross-file arity-to-one is "medium, likely from `qn_collisions`". This is confirmed: overloads share one QN, so `qn_collisions` (`cross_file.rs:1013-1021`) contains it and `CertainCtx::path` (`4488-4498`) refuses. Fixture `jv/` shows both the static (`A.over(1)`) and typed-receiver (`a.over(1, 2)`) cases at `medium`. *(0.11.0 finding; superseded in 0.11.1, see parity gaps 2 and 4.)*
8. **objc.md §14** says "No `OwnerFacts`-style typed-receiver certainty exists, since there are no declared types". This is wrong on the language. Objective-C has static pointer types, and the same doc's §05 (objc.md:151) shows `Engine *eng` being ignored. The gap is that cgg does not record them, not that they do not exist.
9. **javascript.md §14** says "A bare-type-name lookup across files therefore stays medium". This is too broad. A construction receiver of an imported class is bound `high` cross-file through the ModuleIndex path before `anchored` is consulted: fixture `js2/` go3 `new Svc().run()` → `Svc.run` `high` (`cross-file:imports`). Only lookups that reach the `OwnerFacts` arm are held to `in_caller_file`.
10. **CLAUDE.md** (not edited; recorded here) lists "an overload set narrowed to one by arity" among the `high` paths without qualification. In practice that path is `high` only intra-file and through the C-family include path (fixture `cp/`). JVM cross-file narrowing to one stays `medium` (item 7). *(0.11.0 finding; superseded in 0.11.1, see parity gaps 2 and 4.)*

### Fixtures run for this matrix

All are under `<scratch>/parity/matrix-14/`, run with `target/release/cgg <dir> -t json` (0.11.0) and printed by `show.py` in that directory.

| Fixture | Result |
| --- | --- |
| `sc/` | Scala intra-file `over(1)` → `A::over@2` **high** |
| `sc2/` | Scala cross-file `A.over(1)` → `A::over@3` **medium** (one edge; arity narrowed) |
| `kt/` | Kotlin intra-file `over(1)` → both overloads **medium** |
| `cs/` | C# intra-file `M(1)` → both overloads **medium** |
| `jv/` | Java cross-file `A.over(1)` and `a.over(1, 2)` → one overload each, **medium** |
| `cp/` | C++ cross-file `over(1)` → `over@a.cpp:2` **high** |
| `sh2/` | Bash: sourced `b.sh` and unsourced `c.sh` both define `dup` → **high** to `c.sh` (to `b.sh` after renaming `c.sh` to `0c.sh`) |
| `st_84071/` | Starlark: `load("b.bzl","dup")` → **high** to `c.bzl:dup` |
| `py/` | Python `def f(k): k.kw()` with `K.kw` and `J.kw` → `K.kw` **high** intra-file |
| `swift/` | Swift `let engine = Motor(); engine.start()` → `Engine.start` **high** |
| `ts/` | TS param `s: Svc` (imported) → **high**. `const t = new Svc()` and `const t: Svc = new Svc()` → fan-out to `Svc.run` + `Other.run`, **medium**. `(new Svc()).run()` → **high** |
| `ts3/` | TS same-file `const t = new Svc(); t.run()` → three **medium** edges, one of them into another file |
| `js2/` | JS `const t = new Svc(); t.run()` → two **medium** edges. `new Svc().run()` with `Svc` imported → **high** |
