# vhdl

> Re-checked against 0.17.0 (2026-12-08): no plugin change since 0.15.1; the cross-file architecture → entity edge carries `uncertain: name-only` (§14), and trait-default citations are re-located. `file:line` citations were moved with the code through the 0.15.1→0.17.0 diff; ones marked as drifted before still may be.
>
> Re-checked against 0.15.1 (2026-12-04): the plugin is unchanged since 0.5.0; a `vunit` Test rule (0.14.0) enters VUnit testbenches by entity name, a Python `cocotb` rule enters cocotb tests, and `--externals` classes `ieee`/`std` imports as stdlib. Framework/dead-code citations were re-located.
>
> Revised 2026-11-25 against cgg 0.13.3: no corrections needed; the plugin is unchanged since 0.11.0, and the absence of call sites, the `use`-gated cross-file `of <entity>` binding at medium and case-sensitive entity binding were re-confirmed (fixture `lang-docs/vhdl/a`). `file:line` citations date from the 0.11.0 audit and may have drifted.

The VHDL plugin (`VhdlPlugin`, `crates/cgg-lang/src/plugins/vhdl.rs`, 322 lines including three inline tests) parses `.vhd` and `.vhdl` files with the crates.io grammar `tree-sitter-vhdl` 1.4 (`Cargo.toml:121` `tree-sitter-vhdl = "1.4"`, `crates/cgg-lang/Cargo.toml:60`; `tree_sitter_vhdl::LANGUAGE`, vhdl.rs:25-27). Nothing is vendored. It is registered at `crates/cgg-lang/src/plugins.rs:181`. The plugin does four things:

- extracts entities, architectures, processes and subprogram bodies as callables;
- records `library_clause` / `use_clause` as imports;
- records calls, instantiations and processes (§03).

The `LanguagePlugin` trait has no `resolver_kind` method in this tree: `grep -rn resolver_kind crates` returns nothing, although CLAUDE.md still names one. So there is no per-language resolver kind. VHDL goes through the generic resolver path: `intra_file::link_file`, then `cross_file::resolve`.

The plugin does not override any of these, so all keep their trait defaults:

- `signals()`: no dead-code signals are declared;
- `shebangs()`;
- `max_line_bytes()`;
- `ts_language_for()`.

Fixtures cited below live under `<scratch>/parity/vhdl/`:

- `a/`: `pkg.vhd` and `top.vhd`, with packages, a protected type, overloads, a process, instantiations and a configuration;
- `b/`: cross-file, case and duplicate tests;
- `c/`: cross-file binding with and without `use`.

Each fixture was run with `target/release/cgg` 0.11.0.

## 01. Detection & parsing

- **Extensions `.vhd` and `.vhdl`** (vhdl.rs:22-24).
  - Fixture b: `ent.vhdl` gives `detected_via: "extension:.vhdl"`, and `arch.vhd` gives `"extension:.vhd"`.
  - **Upper-case `d1.VHD` is detected** as `extension:.vhd`, so extension matching ignores case (fixture b).
- **Shebangs**: none. `shebangs()` is not overridden, and the default returns `&[]` (`crates/cgg-lang/src/lib.rs:665-667`).
- **Content detection**: none. `crates/cgg-lang/src/detect.rs` has no VHDL branch (`grep -n -i vhd detect.rs` returns nothing).
- **Grammar**: one grammar for every file. `ts_language_for` is not overridden (lib.rs:708-710). VHDL-2008 constructs parsed in fixture a with `parse_status: ok`:
  - protected types and bodies;
  - `impure function`;
  - `function "+"`;
  - `entity work.x` instantiation;
  - configuration declarations.
- **Re-parse / fallback**: none. Unlike C#'s `#if` blanking, the plugin has no error-recovery re-parse.
- **Skip conditions** come from the generic driver only:
  - `cgg_lang::exceeds_depth` against `MAX_TREE_DEPTH = 4000`, which gives `SkipReason::TooDeep` (`crates/cgg/src/lib.rs:158`, `:451-454`);
  - the generic long-line / minified handling (`lib.rs:159`, `:439`).
  - VHDL declares no `max_line_bytes`; the default is `None` (lib.rs:681-689).
  - The walker recurses (`walk` → `walk_children`, vhdl.rs:80-187), which is why the depth gate matters.
- **Framework detect prefixes**: `crates/cgg/tests/detect_prefixes.rs:90` synthesizes `library {prefix};\nuse {prefix}.all;` in a `.vhd` file to prove that the `vhdl-toplevel` detect prefixes fire.

## 02. Callables extracted

- **Entity**: kind `FreeFunction`, attribute `entity`, named `counter`.
- **Architecture**: attribute `architecture`, named `counter.rtl`. An edge runs from the entity to each of its architectures.
- **Process**: `counter.rtl.p1`, or `counter.rtl.process_at_<line>` when unlabelled.
- **Subprogram bodies**: `my_pkg.inc`, `counter.rtl.local_dbl`, `counter.rtl.p1.inner`, `my_pkg.counter_t.bump`. Overloads share one qualified name.
- Names keep the spelling of the definition; matching ignores case.

Not extracted: subprogram declarations without a body, operator functions (`function "+"`), packages themselves, configurations, and generic subprogram instances.

## 03. Call-site forms

- **Procedure calls** (sequential, concurrent, without parentheses, `work.pkg.p(…)`) and **function calls** are looked up from the process outward, then in the used packages.
- **Instantiations**: `entity work.counter port map(…)`, a component and a configuration reach the entity.
- **Overloads** are narrowed by argument count and formal names, not by type. A set above `--fanout-cap` makes no edge.
- `f(x)` that indexes an array makes no edge.

Not recorded: a parameterless function called without parentheses, operator calls, a resolution function named in a subtype, value references and registrar arguments.

## 04. Imports & module resolution

- Nothing is block-scoped (the `vhdl` row of `SCOPED_IMPORTS_NA`, `crates/cgg/tests/scoped_imports.rs`: "`use` clauses belong to a design unit").
- **`library ieee, work;`** gives one `ImportRecord { kind: "library", path: <name> }` per name in the `logical_name_list`, split on `,` (vhdl.rs:135-155). Test `library_and_use_are_imports` (vhdl.rs:309-323).
- **`use ieee.std_logic_1164.all;`** gives `ImportRecord { kind: "use", path: "ieee.std_logic_1164.all" }`, with the whole `selected_name_list` text verbatim (vhdl.rs:156-171).
  - A multi-name `use a.b, c.d;` becomes one record with the comma-joined text, which is not split (vhdl.rs:158; unverified by fixture).
- **Effect in resolution**: a `use`d package's subprograms are visible to a bare call. An entity is found by name across files, without a `use`.
- **Not supported**:
  - **No library model**: two entities of one name in different directories both bind, at `medium`.
  - No `FileFacts::packages` records.
  - No manifest reading (no `.qsf`, `.xpr`, `vunit run.py`, or `Makefile` source lists).
  - No `heads.rs` external-module refusal: VHDL is not in the `WorkspaceVocab` language set (`grep -n -i vhdl crates/cgg-resolve/src/heads.rs` is empty).
  - No `modules.rs` / `libscope.rs` handling. The `"use"` and `"library"` arms in libscope.rs:380 and :1051 are for Dart and Elixir.
  - No `not-in-imported-module`.

## 05. Type inference & receiver typing

Not applicable in practice. The plugin records no call sites with receivers, so type propagation has nothing to type. It records no `locals`, `local_types`, `scoped_types`, parameter types or return types. The vhdl.rs struct-literal `RefRecord` sets only `name`, `receiver_hint` (empty), `site_line` and `site_byte` (vhdl.rs:115-121).

None of the following is supported:

- VHDL signal, variable or port types;
- protected-type method calls (`counter.bump`);
- record field typing;
- `declared_type` wrapper handling.

## 06. Inheritance, dispatch & overloading

- VHDL has no class inheritance. The nearest equivalents are listed below, and none of them is modelled:
  - entity/architecture pairing, which is an edge (03);
  - protected types;
  - configurations.
- **Overloading**: narrowed by argument count and formal names (§03).
- **Multiple architectures of one entity**: the entity reaches each, at `medium`. Which one a configuration selects is not read.
- **Not in `INHERITANCE_LANGS`**, so `--dynamic-dispatch` adds nothing.

## 07. Scoping & shadowing

- **Scopes**: packages, architectures, processes, protected bodies and subprograms.
- **Not supported**:
  - no `FileFacts::locals` (VHDL is not handled in `crates/cgg-lang/src/locals.rs`; `grep -i vhdl` is empty), so there is no `shadowed-by-local`;
  - no lexical narrowing of nested definitions (VHDL is not in that list in CLAUDE.md or the code);
  - no positional shadowing;
  - no `DefRecord::conditional` (`if generate` / `case generate` bodies are not distinguished).

## 08. Macros, preprocessor & codegen

- VHDL has no macro system.
- **VHDL-2019 conditional analysis** (`` `if `` / `` `else `` / `` `end `` tool directives) is not handled. It is unverified whether the 1.4 grammar parses it.
- **Generic packages and subprogram instantiation** (`package p is new gen_pkg generic map(...)`, `function f is new g`) are not expanded or extracted (no match arm in vhdl.rs). No `macro:<name>` tagging, no `name_mentions`.

## 09. FFI & cross-language links

None.

- `ffi::link_ffi` has no VHDL arm. `grep -i vhdl crates/cgg-resolve/src/ffi.rs` is empty.
- VHPI, the `'foreign` attribute and the GHDL `vhpidirect` C bindings are not read. The `vhdl-toplevel` gap string names "a VHPI/foreign attribute" as an unhandled entry form.
- There are no descriptor links and no markup code-behind.
- Mixed VHDL/Verilog instantiation across languages is not linked.

## 10. Frameworks & entry points

Two rules: `vhdl-toplevel` (gap) and, since 0.14.0, `vunit` (Test, §11).

- **`vhdl-toplevel`**: `kind: TrustKind::Lifecycle`, `language: "vhdl"`.
  - `detect: ["ieee", "IEEE", "std", "STD", "work", "WORK"]`, so it is detected by import prefix.
  - `attributes`, `registrars`, `base_types`, `methods`, `detect_paths`, `detect_calls` and `observer_types` are all `NONE`; `string_targets: false`; `node: true`.
  - It is **detect-only**: it enumerates no entries and carries a `gap:` string. Fixture a's stderr prints it under "seen, no rules: vhdl-toplevel — found in 2 file(s), entries NOT enumerated".
  - The gap string says the real entries cgg cannot see are:
    - the top-level entity that nothing instantiates;
    - testbench entities (no port list);
    - processes;
    - configuration and VHPI/foreign bindings.
  - Benchmark: `scripts/benchmark.sh:324` `"app-neorv32-vhdl|...|~vhdl-toplevel"`. The `~` means detected with a gap. Line 449 lists `vhdl-uvvm` with `~py-argparse` (UVVM's Python scripts). `app-microwatt-vunit` and `app-dvbfpga-vunit` verify `vunit` (benchmark.sh:362-363).
- **`vunit`** (since 0.14.0, `rules.rs`): Test kind, `detect: ["vunit_lib","VUNIT_LIB"]`, methods `tb_*`, `*_tb`, `TB_*`, `*_TB` matched against entity names. See §11.
- **`member_sources_for`, `signature_methods_for`, `container_attributes_for`, `markup_kinds_for`**: none apply.
- **Registrar verbs**: none, since `_ctx` is ignored.

## 11. Test harness entries

- **VUnit: rule `vunit`** (since 0.14.0, `rules.rs`; test `vunit_testbenches_by_entity_name`, `crates/cgg/tests/frameworks_native.rs:466`). In a file naming `vunit_lib`, an entity named `tb_*`/`*_tb` (or the upper-case variants) is a test case under one `<framework-entry>::test::vunit` node; `run("name")` cases inside it are not separate entries. Audit fixture `vhdl/a` (0.15.1): `recognised vunit (test, 1 entry)`, `<framework-entry>::test::vunit -> tb_top`.
- **cocotb** (a Python harness over VHDL): the Python `cocotb` rule roots the Python coroutines; nothing links them to the VHDL.
- UVVM and OSVVM testbenches have no rule.

VUnit-named testbenches are `test-entry` roots (`framework:test-harness`); port-less entities without that naming or a `vunit_lib` use are not tagged as test roots. VHDL is not in `TEST_CLASS_MEMBERS_ARE_ROOTS`. There is no test-file gating. The dead-code capabilities row reports `test_tagging: none` (fixture a, `dc.json`).

## 12. Dead-code analysis

- **Capabilities row** (fixture a, `--dead-code --dead-code-format json`): `{"language":"vhdl","class":"degraded","visibility":"none","attributes":"full","value_references":"none","dispatch":"none","exports":"none","test_tagging":"none","max_confidence":"medium","root_rules_active":[]}`. With a VUnit testbench present, `root_rules_active` is `["framework:entry-node","framework:test-harness"]` (audit fixture `vhdl/a`, 0.15.1).
  - `attributes: full` is *observed*, not declared: the `entity`, `architecture`, `function` and `procedure` tags are non-empty `attributes`, so `caps.rs:133-135` counts them.
  - Visibility is never set, so the class is `Degraded` (`crates/cgg-resolve/src/deadcode/caps.rs:174-184`).
  - Only `Analyzable` with visibility and attributes can produce `High` (`signals_complete`, caps.rs:94), so **every VHDL finding caps at medium**.
- **Roots**: none from VHDL itself; `vunit` testbenches are harness roots (§11).
  - VHDL has no `LANG_ENTRY` and no built-in root rule (`grep -i vhdl` over `crates/cgg-resolve/src/deadcode/` and `crates/cgg/src/` is empty).
  - Fixture a: `roots 0 discovered · root-reachability disabled:no-roots-found`, which withholds `reachable-only-from-dead-code` (2 withheld).
- **Findings**: an unused subprogram is `never-referenced` at `medium`.
- **No VHDL-specific blind spots**: `BLIND_SPOTS` (caps.rs:50) has no `vhdl` entry. VHDL is not in `SCRIPT_DRIVEN` or `DESCRIPTOR` (caps.rs:27, :41).
- **Not supported**: exported or public roots, the `implements-external-contract` cap, the `macro-generated` cap, the `reflection` cap, and unresolved-doubt handling. The last has nothing to work with, because there are no unresolved call sites: 0 in fixture a.

## 13. Builtins & stdlib tables

- **No `stdlib/vhdl.txt`**:
  - `ls crates/cgg-core/src/stdlib/ | grep -i vhd` is empty;
  - VHDL is absent from the language list in `crates/cgg-core/src/stdlib.rs:225-255`.
- `ieee.std_logic_1164`, `numeric_std`, `rising_edge`, `to_unsigned`, `resize` and the `std.textio` routines are not known as builtins. With no call sites they would not be consulted anyway.
- No `rust_types`-like tables. No `CAST_INTRINSICS` or `CONSTRUCTING_METHODS` entries (type conversions such as `unsigned(x)` / `integer(x)` are not modelled). No implicit packages: the implicit `library std, work; use std.standard.all;` is not modelled.
- `--include-stdlib` has no VHDL effect. `--include-external` would mint exit nodes for the `external_calls` bucket, for example `work.e1` or a case-mismatched entity name (fixture c, unverified with that flag).

## 14. Confidence & certainty

- **`high`**: a same-file architecture → entity reference, through `intra_file` (fixture a: both edges `high`, resolver `intra-file`).
- **`medium`** (since 0.17.0 with `uncertain: name-only` in `-t json`; fixture `docs-fx/a/small/vhdl`: `architecture beh2 of Adder` in another file after `use work.all;`): a cross-file architecture → entity reference reached through a `use` unqualified prefix (fixture b: `beh2 -> Adder`, `medium`, `cross-file:imports`). In mermaid such an arrow carries the leading `?` label marker (CLAUDE.md, confidence section; fixture b was rendered as JSON only, so the `?` is unverified here).
- **Refused**:
  - cross-file without `use`: `candidates-in-other-files`;
  - two candidates: refused the same way;
  - selected name `work.e1` or a case mismatch: `external_calls`, `no-candidate-in-file`.
- **Not used**: no `CertainCtx` / `OwnerFacts` paths apply (typed receivers, imports confirming bases, arity narrowing). The `low` / `--guess-unique-names` path is Rust-only.

## 15. Dynamic use & reflection

Not applicable. VHDL is not covered by `dynuse` (CLAUDE.md lists Python, JS, Java, C#, Ruby and PHP). The language has no reflection beyond attributes (`'path_name`, `'instance_name`), and these are not read. Configuration-driven architecture selection is the closest analogue to dynamic dispatch, and it is not modelled (see 06).

## 16. Known gaps & limitations

1. **Overloads and bare function names** (§03): overloads are not narrowed by type, so a large set (UVVM `to_string`) makes no edge and its members read as dead; a function called without parentheses is not recorded.
2. **Design tops**: an entity with ports that nothing instantiates is reported dead, though it may be the top the project file names.
3. **Not extracted** (§02): operator functions, configurations and generic subprogram instances.
4. **No library model** and no stdlib table; only `--externals` classes `ieee`/`std` imports as stdlib.
5. **No visibility**, so dead code is capped at medium.
6. **Test harnesses**: VUnit testbenches (`vunit`) and cocotb (Python) only; UVVM and OSVVM have no rules.
7. **Mixed VHDL/Verilog instantiation** and `attribute foreign` are not linked.

## Summary scorecard

| section | support | note |
| --- | --- | --- |
| 01. Detection & parsing | full | `.vhd` / `.vhdl` (case-insensitive ext); single grammar; generic depth/long-line skips only |
| 02. Callables extracted | partial | entities, architectures, processes, subprogram bodies, with package and architecture paths; no operators, prototypes or configurations |
| 03. Call-site forms | partial | calls and instantiations; no paren-less function calls or operators |
| 04. Imports & module resolution | partial | `use` scopes packages; entities found by name; no library model |
| 05. Type inference & receiver typing | none | no types or receivers recorded |
| 06. Inheritance, dispatch & overloading | minimal | overloads narrowed by argument count and formal names |
| 07. Scoping & shadowing | partial | package, architecture, process and subprogram scopes; no locals table |
| 08. Macros, preprocessor & codegen | n/a | no macro system; generic instantiation not handled |
| 09. FFI & cross-language links | none | VHPI / foreign / mixed-HDL not linked |
| 10. Frameworks & entry points | minimal | `vhdl-toplevel` detect-only Lifecycle rule with gap string; `vunit` (§11) |
| 11. Test harness entries | minimal | VUnit testbenches by entity name; cocotb only on the Python side; no UVVM/OSVVM |
| 12. Dead-code analysis | minimal | class degraded, max medium; processes, architectures and port-less entities are roots |
| 13. Builtins & stdlib tables | none | no `stdlib/vhdl.txt`; implicit std / work not modelled |
| 14. Confidence & certainty | partial | one candidate high; duplicate entities and overload sets medium |
| 15. Dynamic use & reflection | n/a | not covered by dynuse; language has little reflection |
| 16. Known gaps & limitations | n/a | listed above |
