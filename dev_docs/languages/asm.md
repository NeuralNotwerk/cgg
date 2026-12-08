# asm

> Re-checked against 0.17.0 (2026-12-08): no plugin change since 0.15.1; FFI edges carry an `uncertain` cause (§14), and the trait-default and depth-guard citations are re-located. `file:line` citations were moved with the code through the 0.15.1→0.17.0 diff; ones marked as drifted before still may be.
>
> Re-checked against 0.15.1 (2026-12-04): `asm.rs` was rewritten in 0.14.0 (local and data labels are no longer callables, `.globl` sets visibility, conditional branches across x86/ARM/AArch64/RISC-V/MIPS and address/data-table value references are recorded, registers are never symbols), and the `cmsis-vectors` rule and `Reset_Handler` entry were added; §02, §03, §10, §12 and §16 are rewritten accordingly. Revised 2026-11-25 against cgg 0.13.3: `asm.rs` was unchanged at that audit; re-running a fixture (`lang-docs/asm/f1`) confirmed the cross-file, `.L`-target, register, FFI-duplicate and underscore-asymmetry claims, and §09 now notes that the C → asm pass also skips `super` receivers (C++ member initializers). `file:line` citations not otherwise revised date from the 0.11.0 audit and may have drifted.

The Assembly plugin (`AsmPlugin`, id `"asm"`, `crates/cgg-lang/src/plugins/asm.rs`, 855 lines since the 0.14.0 rewrite) parses source with the crates.io grammar `tree-sitter-asm = "0.24"` (`Cargo.toml:122`, `crates/cgg-lang/Cargo.toml:61`; `tree_sitter_asm::LANGUAGE`, asm.rs:25). Nothing is vendored. The grammar produces a flat list of `meta` / `label` / `const` / `instruction` items (`~/.cargo/registry/src/*/tree-sitter-asm-0.24.0/grammar.js:16-48`). The plugin treats each function label as a callable, each instruction whose mnemonic is on a hard-coded list of call/jump/branch opcodes (`is_call_mnemonic`, asm.rs:107-135) as a bare call site, and address operands and data-table entries as value references. There is no plugin-specific resolver kind: the `LanguagePlugin` trait has no `resolver_kind` method in this tree, and asm runs through the generic intra-file and cross-file steps. Its one asm-specific resolution path is the asm↔C/C++ bridge in `ffi::link_ffi` (Pass A, `crates/cgg-resolve/src/ffi.rs:34`). Registration is `reg.register(Box::new(asm::AsmPlugin))` (`crates/cgg-lang/src/plugins.rs:182`). The plugin ignores `ExtractCtx` (`_ctx`, asm.rs:30) and does not override `signals()`, so every `PluginSignals` bit is false (`crates/cgg-lang/src/lib.rs:677-679`, default).

Fixtures used below live under `<scratch>/parity/asm/{f1,f2,f3}`. They were run with `target/release/cgg` 0.11.0.

## 01. Detection & parsing

- **Extensions `.s`, `.S`, `.asm`** (asm.rs:28-30). Detection matches the extension case-sensitively first and then lowercased (`crates/cgg-lang/src/detect.rs:101-125`), so `.ASM` falls back to `.asm`. Fixture f1: `a.s` → `extension:.s`, `b.asm` → `extension:.asm`, `d.S` → `extension:.S` (audit `detected_via`). No other plugin claims `.s`/`.S`/`.asm` (grep over `crates/**/*.rs` for those literals finds only asm.rs).
- **Shebangs:** none (the trait default `&[]`, lib.rs `fn shebangs`).
- **Content detection:** none. The `.h` heuristic and the YAML/JSON sniff do not involve asm (detect.rs:78-125).
- **Grammar:** a single grammar, with no dialect switch (`ts_language_for` is not overridden). The one grammar covers GAS/AT&T, Intel/NASM-ish, ARM and RISC-V forms only loosely.
- **Preprocessed `.S`:** a `#` starts a line comment in the grammar (`grammar.js` `line_comment: seq('#', token.immediate(/.*/))`). So `#define` / `#include` in `.S` files are silently treated as comments. C-preprocessor macros such as `ENTRY(sym)` / `END(sym)` produce parse errors. Fixture f1 `d.S` has `parse_status: "error"`, and only `s_label` is extracted; `ENTRY(s_func)` yields no callable.
- **Re-parse / fallback:** none. A file that fails to parse is still walked, and labels that survive error recovery are kept (f1 `a.s` has `parse_status: "error"` but all 13 labels were extracted).
- **Skip conditions:** only the generic ones. `max_line_bytes` is not overridden (lib.rs default `None`). The generic depth guard `MAX_TREE_DEPTH = 4000` applies (`crates/cgg/src/lib.rs:158, 569`), but a flat grammar never gets close to it. The minified-file rule only concerns `FileFacts::locals`, which asm never fills.
- **Not supported:** `.inc`, `.nasm`, `.x86` and similar extensions are not detected (they are absent from asm.rs:28-30). No test covers asm detection: `detect.rs::each_v1_extension_detects` (detect.rs:674-690) lists no asm case.

## 02. Callables extracted

- **Plain label** `foo:` → `DefRecord` with `simple_name = qualified_name = "foo"`, `DefVariant::FreeFunction` (kind `function`), `attributes: ["label"]`, `signature_hint` = the label text, and `visibility` from the export directives: `global` for a `.globl`/`.global`/`.weak`/NASM `global`/MASM `PUBLIC` symbol, `local` otherwise (asm.rs:82-93, 205-208; test `export_directives_set_visibility`). Test: `labels_are_callables`. Fixture (0.15.1): `_start` (`.globl`) is `global`/public; `foo`, `bar`, `baz` are `local`/private.
- **Body span fix-up:** the grammar gives a `label` node only the `name:` token. `extract` stretches each def's range up to the next function label (local and data labels do not end it), or to EOF.
- **Local labels** (`.Lloop:`, NASM `.x:` such as `.loop:`, numeric `1:`) are not callables (`is_local_label`, asm.rs:253). They are branch targets inside the enclosing routine, whose span continues past them, so their calls belong to the preceding function label. Fixture (0.15.1): no `.Lloop` callable; the call after it stays in `_start` (`_start → bar`); `.loop:` + `call bar` gives `foo → bar` high. (At 0.11.0 they were callables that split the routine.)
- **Data labels** (a label holding only data directives, e.g. `tbl:` before `.quad baz`) are not callables (0.14.0; test `local_and_data_labels_are_not_callables`).
- **Qualified names / owners:** none. The qualified name equals the simple name. There is no section or file qualification, and no owner.
- **Not supported:**
  - The keyword form `label kw_label`: the grammar's field is `word`, not `ident`. Fixture f3 shows no callable.
  - `ENTRY(x)`, `SYM_FUNC_START(x)`, `PROC`/`ENDP`, `.macro` definitions, and `.type foo,@function` / `.size` (the latter are `meta` items and are ignored). Fixtures f1 `d.S` and f2; re-confirmed at 0.15.1 (`ENTRY(mac)` yields no callable).
  - `const NAME value` items are not callables.
  - Nested defs, methods, constructors, closures, properties, operators, overloads and abstract members are not applicable to assembly.
  - **Duplicate labels in one file** become two callables with the same name. A call to that name is refused as `ambiguous-in-file` (fixture f3: `call dup` → `U dup 18 ambiguous-in-file`).

## 03. Call-site forms

- **Bare call/jump/branch to a label**, e.g. `call foo` / `jmp foo` / `bl foo` / `jal foo` / `beq a0, a1, foo`. When the mnemonic is on the list, the operand naming a symbol is taken as the target (`operand_symbol`, asm.rs:355: registers, immediates and local-label targets are never symbols). The site is recorded as `RefRecord { name, receiver_hint: "" }`. Tests at asm.rs:757-790 (`arm_and_x86_branch_forms`, `riscv_jumps_and_branches_reach_their_target`, …).
- **Mnemonic list** (`is_call_mnemonic`, asm.rs:107-135), matched case-insensitively (fixture f3: `BL target_a` and `CALL target_b` both bound):
  - x86: `call`/`callq`/…, `jmp`, every `jcc` incl. `jcxz`/`jecxz`/`jrcxz`, `loop`/`loope`/`loopne`/`loopz`/`loopnz`;
  - ARM/AArch64: `bl blx bx b`, the `beq…ble` condition forms, `cbz/cbnz/tbz/tbnz`, any `b.<cond>` (the grammar splits `b.eq`; `record_dotted_branch` reads it back);
  - RISC-V: `jal jalr j tail`, `bltu bgeu beqz bnez blez bgez bltz bgtz bgtu bleu` and kin;
  - MIPS: `bal bgezal bltzal jr`.

  Fixture (0.15.1): `b.eq bar` → `_start → bar` high; `cbz x0, foo` → `bar → foo` high; `jecxz done` → `start → done`.
- **PLT suffix** `call printf@PLT` → name `printf` (fixture f1 external record `printf`).
- **Memory and offset operands** `call [rel x]`, `call qword ptr [x]` and `call x+4` name `x` (verified 0.15.1, scratch fixture: `start → tgt1`, `tgt2`, `tgt3`, all high).
- **Value references** (0.14.0): address loads (`la`, `lla`, `adr`, `adrp`, `adrl`, `lea*`, `ldr =sym`, `$sym` immediates), data-table entries (`.word`/`.long`/`.quad`/`.dword`/`.xword`/`.int`/`.4byte`/`.8byte`, NASM `dd`/`dq`) and `.set a, sym` operands are `value_ref` sites (`is_address_mnemonic`, `is_data_directive`, asm.rs:137-160, 576; test `address_taking_tables_and_aliases_are_value_references`). Fixture (0.15.1): `lea foo(%rip), %rax` → `bar → foo` `reference` high. A table under a data label has no enclosing callable, so its entries root their targets (§12).
- **Jumps to local labels** (`jmp .Lloop`, `jmp 1b`) are internal control flow and record nothing (by design).
- **Indirect calls** `call *%rax`, `call *(%rbx)`, `jmp *%rax` record nothing (registers are never symbols; `is_register`, asm.rs:257+). The bogus `rax` site of 0.11.0 is gone.
- **Every site is an unqualified bare name.** There are no receivers, paths, chains, constructors, generics, operators, paren-less marks or arity (`RefRecord::arity` is never set).
- **Not supported:**
  - **Width-suffixed branches** `bl.w`, `b.w`: the mnemonic is not on the list, so no edge (fixture f3; re-confirmed 0.15.1).
  - **Unlisted:** PPC `bctr`/`bcl`, and register-indirect `br`/`blr`/`jalr reg` (no label to name).
  - **Macro invocations** (`MYMAC` from `.macro`): not expanded or recorded. A `call` inside a `.macro` body is attributed to whichever label precedes it, or is unattributed (fixture f1 `d.S`: `helper` at line 4 has `src: None`).
  - Registrar-argument capture: not applicable / none.

## 04. Imports & module resolution

- Nothing is block-scoped (the `asm` row of `SCOPED_IMPORTS_NA`, `crates/cgg/tests/scoped_imports.rs`: "`.include` is textual").
- **None.** The plugin writes no `ImportRecord`s. `.include "file.s"` is a `meta` item and is ignored (fixture f3 `.include "other.s"` produced no import).
- **Cross-file asm → asm calls never resolve.** The only by-name cross-file path for an import-less language is step 1d, and it is gated on `has_imports` (`crates/cgg-resolve/src/cross_file.rs`, step 1d, ~6956). An asm file has no imports, so a call to a label in another `.s` file is recorded as `candidates-in-other-files` and gets no edge. Fixture f2: `x.s local_l: call bar` → `U bar … candidates-in-other-files {candidates: 1}`, and `y.s bar: call baz` → same; the graph has 1 edge, 0 cross-file. CHANGELOG.md:5470-5476 also lists Assembly among the languages that "genuinely yield none" cross-file, and the README table has `—` in the cross-file column (README.md:524).
- **Cross-language only:** asm ↔ C/C++/ObjC through `ffi::link_ffi` (see §09).
- `FileFacts::packages`, manifests, `heads.rs` external-module refusal, `modules.rs` and `not-in-imported-module` do not apply (no import table). Names that no callable carries are filed as external with `name_screen_applied: "external"` (fixture f1 `printf`, `_c_under`; the 0.11.0 `rax` and `1b` records are gone since 0.14.0).
- The C-family include resolver treats `<asm/…>` and `<asm-generic/…>` as platform headers (`cross_file.rs:3527-3534`, `is_platform_header`). That is about Linux C headers, not the asm language.

## 05. Type inference & receiver typing

- Not applicable: assembly has no types, receivers, locals or parameters. `type_hints`, `declared_type`, closure typing, implicit receivers and weak receiver types never see asm data, because the plugin records no `arg_type`, `local_types`, `scoped_types` or receivers (asm.rs:183-189 sets only `name`, `receiver_hint: ""`, line and byte).

## 06. Inheritance, dispatch & overloading

- Not applicable. There are no class records, bases, super calls, trait impls or extension methods. asm is absent from `OVERLOAD_ARITY_LANGS` and `INHERITANCE_LANGS` (grep `"asm"` in `crates/cgg-resolve/src` hits only ffi.rs and deadcode/roots.rs). `--dynamic-dispatch` adds nothing. The dead-code capability table reports `dispatch: none` (fixture f2 `.deadcode.json` capabilities).

## 07. Scoping & shadowing

- **None.** No `FileFacts::locals` and no `shadowed-by-local` (the plugin never touches locals). Labels do not nest, so there is no lexical narrowing and no positional shadowing.
- **Same-name labels in one file** are refused as `ambiguous-in-file` (fixture f3). In different files, each file's call binds to its own copy intra-file (fixture f3: `n.s other_file_fn → dup` at `high`).
- **Conditional assembly** (`.if` / `.ifdef` / `#ifdef`) is not modelled. Every label in every branch is a callable. Unverified beyond the grammar: `.if` parses as a `meta` item, which the plugin ignores.

## 08. Macros, preprocessor & codegen

- **None.** `.macro`/`.endm`, `%macro` (NASM), `#define` and `#include` in `.S` are not expanded. `#…` lines are comments in the grammar (see §01). There is no `macro:<name>` tagging and no `name_mentions`. `c_macro.rs` expansion is wired only for the C and C++ plugins (CLAUDE.md architecture; asm.rs never references it).
- **Consequence:** kernel- and libc-style `.S` that defines symbols through macros (`ENTRY(memcpy)`, `SYM_FUNC_START`) yields few or no callables, and parse errors (fixture f1 `d.S`).

## 09. FFI & cross-language links

- **asm → C/C++/ObjC** (Pass A, `ffi.rs:95-128`). For every asm reference, the linker looks up C-family callables with that simple name. Only when none exists does it retry with **one** leading `_` stripped (the Mach-O / 32-bit Windows prefix, `ffi.rs:60-82`; CHANGELOG.md:222-224). It then emits `Via::Ffi("asm-c")` at **medium** from the enclosing label (`enclosing_callable`, ffi.rs:832). Tests: `an_asm_call_strips_at_most_one_underscore_and_only_when_needed` (ffi.rs:1200). Fixture f1: `nasm_entry → c_func` and `→ c_under` (from `call _c_under`), shown as `?ffi`.
  - **Gap:** Pass A does not check whether the site already resolved intra-file. `call helper`, with `helper:` in the same `.s` and an `extern void helper(void);` prototype in a `.c` file, produces both the intra-file edge to the asm label and an `asm-c` FFI edge to the C prototype (fixture f1: `_start --> N3` and `_start -->|?ffi| N17`). The module comment says "that doesn't resolve intra-file" (ffi.rs:41-42), but the code has no such check.
- **C/C++/ObjC → asm** (ffi.rs:129-171). For C refs that are not value or string references and whose receiver is not `super` (a C++ member initializer; ffi.rs:136-142; test `a_value_reference_to_an_asm_label_is_not_an_ffi_call`, ffi.rs:1155), the linker matches asm labels named either as written or with **all** leading underscores trimmed (`trim_start_matches('_')`, ffi.rs:145). It emits `Via::Ffi("c-asm")` at medium. Fixture f1: `cmain → helper`, `→ other` (from `_other()`) and `→ unused` (asm). Value references are recorded far more widely since WS26 (`c_values.rs`), and all of them are skipped here.
  - **Asymmetry gap:** the direction that adds a prefix is missing. C `macho_fn()` never reaches the asm label `_macho_fn` (fixture f3: only the intra-file edge to the C prototype). The C→asm direction also strips every leading `_`, while asm→C strips at most one.
- Language family: `language_family("c")` = `c`, `cpp`, `objc` (`crates/cgg-core/src/lang_family.rs:26-37`). Rust `extern "C"`, Zig, Go and other callers are never linked to asm labels.
- PyO3, wasm-bindgen, napi, JNI, P/Invoke, descriptor links and markup code-behind: not applicable.

## 10. Frameworks & entry points

- **One rule: `cmsis-vectors`** (`language: "asm"`, rules.rs:14760, 0.14.0; Lifecycle, root marks only, `node: false`), matching CMSIS exception and IRQ handler names (`NMI_Handler`, `HardFault_Handler`, …, `SysTick_Handler`, `*_IRQHandler`) in any asm file. Fixture (0.15.1): `NMI_Handler` rooted `cmsis-vectors:base-type`; audit `recognised: [{"id":"cmsis-vectors","language":"asm","kind":"lifecycle"}]`. There are no member_sources, signature_methods, container_attributes, markup_kinds or registrar verbs.
- An asm-only tree with no handler names gives `no_markers: []` at 0.15.1 (the 0.11.0 `no_markers` asm row was not reproduced).
- `crates/cgg/tests/detect_prefixes.rs:92` has an asm `import_form` (`.global _start\n_start:\n  call {prefix}`) (not re-read at 0.15.1).

## 11. Test harness entries

- None. There are no test/benchmark/fuzz rules for asm, no test-file gating, and asm is not in `TEST_CLASS_MEMBERS_ARE_ROOTS`. The capability table reports `test_tagging: none` (fixture f2).

## 12. Dead-code analysis

- **Roots:** `main`, `_start` and `Reset_Handler` (`builtin:main`; `LANG_ENTRY ("asm", &["_start", "Reset_Handler"])`, roots.rs:34); CMSIS handler names (`cmsis-vectors`, §10); and every label or C/C++ function a top-level table or address reference names (`toplevel:invocation`, through `ASM_LINKED_LANGS`). Fixture (0.15.1): `Reset_Handler` and `c_isr@c.c` are rooted "called from module top level at ./a.S:25/27" by `.word Reset_Handler` / `.word c_isr`.
- **`.globl` / `.weak` / `global` / `PUBLIC` set visibility (`public`), other labels are `local`; an exported label is still not a root.** Fixture (0.15.1): an unreferenced `.globl foo` is a medium finding with `public-visibility` evidence.
- **Capabilities** (fixture (0.15.1)): `class: analyzable`, `visibility: full`, `attributes: full` (every def carries `"label"`), `value_references: none` with no address references and `full` with `lea`/`.word`, `dispatch: none`, `max_confidence: high`. The class is `analyzable` because visibility is observed from `.globl`/local labels. asm is in neither `SCRIPT_DRIVEN` nor `DESCRIPTOR`, and has no `BLIND_SPOTS` entry.
- **Findings are still medium in practice**: `language-lacks-dispatch-model` caps them although the capability max is high. Evidence seen: `language-lacks-dispatch-model`, `language-signals-complete`, `public-visibility`/`private-visibility`, `no-incoming-edges` (0.15.1 fixture `bar`). `language-lacks-visibility` is gone.
- **Structural false positives:** fall-through into the next label is no edge (fixture (0.15.1): `a:` falling into `b:` gives no `a → b`); that is the only one left. Since 0.14.0 local, numeric and data labels are not callables, and conditional branches and address/table references keep their targets live (fixture (0.15.1): no `.Lloop`, `1` or `vectors` callable; `jne cond_fn` is an edge; `lea wide(%rip)` keeps `wide` live; `.word c_isr` roots `c_isr`).
- No unreachable-code or reflection doubt for asm (all signals off).

## 13. Builtins & stdlib tables

- **No `stdlib/asm.txt`.** `crates/cgg-core/src/stdlib/` has 32 manifests and none is for asm. `stdlib_names` (`crates/cgg-core/src/stdlib.rs`) has no `"asm"` arm, so `stdlib_names("asm")` is `None`.
- There is no rust_types-like table, and asm has no entries in `CAST_INTRINSICS` / `CONSTRUCTING_METHODS` (not applicable).
- `--include-stdlib` mints nothing for asm (fixture f1: `0 stdlib`). `--include-external` mints `<external>::<name>` for every unbound target (fixture f1: `<external>::printf`; the bogus `<external>::rax` and `<external>::1b` of 0.11.0 are gone since 0.14.0).

## 14. Confidence & certainty

- **Intra-file label binding is `high`** (`resolver: intra-file`, fixture f2: `foo → local_l high`; f3: four `high` intra-file edges). Mermaid draws these without a `?`.
- **Every FFI edge (asm-c, c-asm) is `medium`** (ffi.rs:119,163) and renders as `?ffi` in mermaid (fixture f1). Since 0.17.0 each carries `uncertain: name-only` in `-t json` (`Uncertainty`, `crates/cgg-core/src/graph.rs`; fixture `docs-fx/a/small/asm`: `foo -> bar` `asm-c` and `c -> foo` `c-asm`, both `name-only`).
- **Same-file duplicate labels** give no edge at all (`ambiguous-in-file`).
- There is no `low` path for asm. `--guess-unique-names` is Rust-only (CLAUDE.md) and does not rescue asm cross-file calls.

## 15. Dynamic use & reflection

- None. asm is not covered by `dynuse` (Python, Java, C#, Ruby, PHP and Go, plus JS/TS module loads, per CLAUDE.md). The plugin sets no dyn-use signals.
- Register-indirect calls (`call *%rax`, `blr x8`, `jalr t0`) are unmodelled: they record nothing (§03).
- Computed `jmp *table(,%rax,8)` produces no edge; the table's entries are value references that keep their targets live (§03, §12).

## 16. Known gaps & limitations

- **No asm → asm cross-file resolution.** Step 1d requires imports (`cross_file.rs`, ~6956), and asm never records any, not even `.include`. Fixture f2 shows every inter-file call as `candidates-in-other-files`. CHANGELOG.md:5470-5476 and README.md:524 (`—`) state this too.
- ~~**Dot-prefixed jump targets are dropped**~~: closed by design in 0.14.0. Local labels (`.L*`, `1:`, NASM `.x`) are branch targets inside the enclosing label, not callables, so a jump to one is not a call (`is_local_label`, `operand_symbol`).
- **Width-suffixed branches are dropped.** AArch64 `b.<cond>` branches are read since 0.14.0 (the grammar splits them, `record_dotted_branch`); width-suffixed mnemonics such as `bl.w` still produce no edge (0.15.1 fixture).
- ~~**The opcode list misses common branches**~~: fixed in 0.14.0. Calls, jumps and conditional branches across x86 (`jcc`, `jecxz`, `loop*`), ARM/AArch64 (`bl`, `b.<cond>`, `cbz`/`tbz`), RISC-V (`j`, `tail`, `b*`) and MIPS are recorded. `br`/`blr` take a register, so they have no label target.
- ~~**The register filter is ineffective**~~: fixed in 0.14.0 (`is_register`, `operand_symbol`); `call *%rax` leaves no site.
- **Labels do not all equal functions.** Local (`.L*`, numeric) and data labels are not callables since 0.14.0, so routines are no longer split at them. `label name` labels are dropped, `ENTRY()`/`.macro` definitions are still ignored and `.type @function` is not read (§02).
- **`.S` preprocessing:** `#…` lines are comments, and C macros cause parse errors (fixture f1 `d.S`).
- ~~**No visibility from `.globl`**~~: fixed in 0.14.0. `.globl`/`.weak`/`global`/`PUBLIC` set visibility, so asm is `analyzable` in the dead-code report; an exported label is still not a root, and findings stay medium (no dispatch model, §12).
- **FFI asymmetries:** asm→C does not skip sites that already bound intra-file (duplicate edge to a C prototype, fixture f1). C→asm never adds the `_` prefix (`foo()` → `_foo:` is missed, fixture f3) and strips every leading `_` (ffi.rs:145).
- **Duplicate labels in one file** refuse every call to that name (`ambiguous-in-file`).
- **Test coverage is thin:** 9 unit tests in asm.rs (labels, local/data labels, value refs, exports, branch forms, RISC-V) and 2 asm FFI tests in ffi.rs (`a_value_reference_to_an_asm_label_is_not_an_ffi_call`, `an_asm_call_strips_at_most_one_underscore_and_only_when_needed`). There is no integration fixture and no detection test. Benchmark entries are `asm-xv6` and `asm-xv6-mixed` (`scripts/benchmark.sh`); README.md:2205 reports xv6 asm-only at 17 callables, 5 edges, 0% cross-file.
- No `#[ignore]` tests for asm were found (grep in asm.rs and in ffi.rs's asm tests).

## Summary scorecard

| section | support | note |
| --- | --- | --- |
| 01 Detection & parsing | partial | `.s`/`.S`/`.asm` by extension; one loose grammar; `#` is a comment, so `.S` preprocessing is lost |
| 02 Callables extracted | partial | every global `ident` label is a function to the next function label; local (`.L`, `1:`) and data labels are not callables; `.globl` visibility; `label x`, ENTRY()/macros missed |
| 03 Call-site forms | partial | call/jump/branch mnemonics across x86/ARM/AArch64/RISC-V/MIPS incl. `jcc`, `b.<cond>`, `cbz`, `tail`; address and data-table value refs; `bl.w`, register-indirect and macros missed |
| 04 Imports & module resolution | none | no imports; asm→asm cross-file never resolves (`candidates-in-other-files`) |
| 05 Type inference & receiver typing | n/a | untyped language; no receivers |
| 06 Inheritance, dispatch & overloading | n/a | no classes, overloads or dispatch |
| 07 Scoping & shadowing | none | no locals; duplicate same-file labels give `ambiguous-in-file` |
| 08 Macros, preprocessor & codegen | none | `.macro`, `%macro`, `#define`, `ENTRY()` not expanded |
| 09 FFI & cross-language links | partial | asm↔C/C++/ObjC by name at medium; underscore-prefix asymmetry; duplicate edge to C prototypes |
| 10 Frameworks & entry points | minimal | `cmsis-vectors` handler names; `Reset_Handler` program entry |
| 11 Test harness entries | none | no test rules |
| 12 Dead-code analysis | partial | roots `main`/`_start`/`Reset_Handler`, CMSIS handlers, table/address references (also rooting C functions); class analyzable but findings medium (no dispatch); `.globl` sets visibility but is not a root; fall-through not modelled |
| 13 Builtins & stdlib tables | none | no `stdlib/asm.txt` |
| 14 Confidence & certainty | partial | intra-file `high`; all FFI `medium` (`?ffi`); nothing cross-file |
| 15 Dynamic use & reflection | none | indirect and computed jumps unmodelled; table entries are value refs |
| 16 Known gaps & limitations | n/a | see list above (cross-file, `bl.w`, macros, `.S` preprocessing, FFI asymmetries; `.L` targets, branches, registers and `.globl` fixed in 0.14.0) |
