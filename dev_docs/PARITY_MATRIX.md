# cgg language parity matrix

> **Status (2026-12-04, cgg 0.15.1).** The gap ranking below is the 0.11.0 audit of 2026-10-17, kept as history. Of the 30 ranked gaps in §3, 24 are closed, 2 (7 and 9) are closed for every language where the harm applies, and 4 (20, 25, 27 and 29) are closed only for some of the languages they name (see the status table under the gap table). The category files under `matrix/` were re-checked against 0.15.1 on 2026-12-04 and carry their own status notes, including the cells that remain unverified. The overview scores in §2 were recomputed on 2026-12-04 from the re-checked category files, with the scoring rule below, and now include Apex and SQL. The same script reproduces the 0.11.0 overview exactly from the 0.11.0 category files, so a change in a score is a change in a category cell.

This document combines the sixteen per-category parity matrices into one view. It answers three questions:

1. How evenly does cgg support each of its 49 languages across all sixteen feature categories? (QL is catalogued but not yet scored; see §4.)
2. Which parity gaps are worth closing first?
3. What did the catalogue not cover?

It was compiled on 2026-10-17 from the `remediate/cross-language` tree (0.11.0 plus later commits) and re-checked against 0.15.1 on 2026-12-04. Every rating and gap below comes from a category file under [`matrix/`](matrix/). Each of those files cites the code (`file:line`) and the fixtures behind every cell. Read the category file before acting on a gap: this page is a summary and does not replace it.

## 1. Purpose and how the docs are organised

`dev_docs/` holds three layers. Each layer is built from the one before it.

| Layer | Files | What it holds |
| --- | --- | --- |
| Language catalogues | [`languages/*.md`](languages/) (49 files, one per registered plugin) | For each language, sections 01–16: what the plugin extracts and how the resolver treats it, with code citations and fixture results, then a summary scorecard. |
| Framework catalogue | [`frameworks/rules-part-1.md`](frameworks/rules-part-1.md) · [`part-2`](frameworks/rules-part-2.md) · [`part-3`](frameworks/rules-part-3.md) · [`part-4`](frameworks/rules-part-4.md) · [`part-5`](frameworks/rules-part-5.md) · [`part-6`](frameworks/rules-part-6.md) · [`verified-versions`](frameworks/verified-versions.md) | Every `RuleSpec` in `crates/cgg-core/src/frameworks/rules.rs` (475 specs at 0.11.0, 507 at 0.13.3, 852 at 0.14.0, 869 at 0.15.0, 900 at 0.15.1 and 901 `RuleSpec` rows at 0.17.0; parts 5 and 6 cover the rows added since 0.13.4), with its triggers, its matching semantics and whether it enumerates entries or only detects the framework. |
| Category matrices | [`matrix/01…16-*.md`](matrix/) | One file per feature category. Each has a per-language × per-capability matrix, a ranked **Parity gaps** list, doc corrections and the fixtures run. |

The sixteen categories, and the column labels used in the overview below:

| # | Category | File |
| --- | --- | --- |
| 01 | Detection & parsing | [matrix/01-detection-parsing.md](matrix/01-detection-parsing.md) |
| 02 | Callables extracted | [matrix/02-callables-extracted.md](matrix/02-callables-extracted.md) |
| 03 | Call-site forms | [matrix/03-call-site-forms.md](matrix/03-call-site-forms.md) |
| 04 | Imports & module resolution | [matrix/04-imports-module-resolution.md](matrix/04-imports-module-resolution.md) |
| 05 | Type inference & receiver typing | [matrix/05-type-inference-receiver-typing.md](matrix/05-type-inference-receiver-typing.md) |
| 06 | Inheritance, dispatch & overloading | [matrix/06-inheritance-dispatch-overloading.md](matrix/06-inheritance-dispatch-overloading.md) |
| 07 | Scoping & shadowing | [matrix/07-scoping-shadowing.md](matrix/07-scoping-shadowing.md) |
| 08 | Macros, preprocessor & codegen | [matrix/08-macros-preprocessor-codegen.md](matrix/08-macros-preprocessor-codegen.md) |
| 09 | FFI & cross-language links | [matrix/09-ffi-cross-language-links.md](matrix/09-ffi-cross-language-links.md) |
| 10 | Frameworks & entry points | [matrix/10-frameworks-entry-points.md](matrix/10-frameworks-entry-points.md) |
| 11 | Test harness entries | [matrix/11-test-harness-entries.md](matrix/11-test-harness-entries.md) |
| 12 | Dead-code analysis | [matrix/12-dead-code-analysis.md](matrix/12-dead-code-analysis.md) |
| 13 | Builtins & stdlib tables | [matrix/13-builtins-stdlib-tables.md](matrix/13-builtins-stdlib-tables.md) |
| 14 | Confidence & certainty | [matrix/14-confidence-certainty.md](matrix/14-confidence-certainty.md) |
| 15 | Dynamic use & reflection | [matrix/15-dynamic-use-reflection.md](matrix/15-dynamic-use-reflection.md) |
| 16 | Known gaps & limitations | [matrix/16-known-gaps-limitations.md](matrix/16-known-gaps-limitations.md) |
| 17 | External dependencies (`--externals`) | [matrix/17-external-dependencies.md](matrix/17-external-dependencies.md) |

### Legend

All sixteen category files share the same cell marks:

| Mark | Meaning |
| --- | --- |
| ✅ | full: the capability exists and covers the ecosystem's common cases |
| 🟡 | partial: it exists, but misses a common case, loses data or has a verified wrong-result case (often a false `high`) |
| ⬜ | none: the language has the concept and cgg does nothing with it |
| — | n/a: the concept does not exist in the language, or does not matter for it |
| ❔ / ? | unverified: the language doc is silent and no fixture was run |

**How a category-level rating is derived.** None of the category files has a single summary column. Each has between 9 and 24 capability columns. The overview cell is therefore computed from that language's row in the category file:

- **score** = (✅ + ½ × 🟡) ÷ (✅ + 🟡 + ⬜). n/a and unverified cells are left out. The cell shows the score as a number from 0 to 100.
- **mark**: ✅ if the score is 85 or more, 🟡 from 35 to 84, ⬜ below 35, and — if every cell in the row is n/a.
- Cells that carry no mark are ignored, for example category 10's `Rules 19/30` count or category 12's `A·high` class.
- In category 16, ✅ means "no known gap of this class", so the scale runs the same way as in the other categories.

The score counts columns and does not weight them, so read it as a guide to parity rather than as a quality metric. A language with few applicable columns can score well on very little. Category 14 is the clearest example: it has ten columns, and many of them are n/a for the scripting languages. When a cell matters, open the category file.

## 2. Overview matrix

One row per registered language, in the order the category files use (Apex and SQL, added in 0.15.0, last). Scores recomputed at 0.15.1 on 2026-12-04. The column numbers are the category numbers above. The **mean** column is the unweighted mean of that row's non-n/a scores. The last row is each category's mean across languages.

| language | 01 | 02 | 03 | 04 | 05 | 06 | 07 | 08 | 09 | 10 | 11 | 12 | 13 | 14 | 15 | 16 | mean |
| --- | :-: | :-: | :-: | :-: | :-: | :-: | :-: | :-: | :-: | :-: | :-: | :-: | :-: | :-: | :-: | :-: | :-: |
| [rust](languages/rust.md) | 🟡 62 | 🟡 79 | 🟡 77 | 🟡 83 | 🟡 68 | ✅ 100 | 🟡 56 | 🟡 62 | 🟡 55 | 🟡 65 | ✅ 86 | ✅ 94 | 🟡 77 | ✅ 100 | 🟡 75 | 🟡 82 | 🟡 76 |
| [python](languages/python.md) | 🟡 65 | 🟡 72 | 🟡 82 | 🟡 83 | 🟡 43 | 🟡 69 | 🟡 44 | ⬜ 0 | 🟡 50 | 🟡 82 | 🟡 73 | ✅ 94 | ✅ 95 | ✅ 88 | 🟡 38 | 🟡 75 | 🟡 66 |
| [kivy](languages/kivy.md) | ✅ 88 | 🟡 62 | 🟡 50 | ⬜ 5 | 🟡 50 | ⬜ 0 | — | ⬜ 0 | ✅ 100 | 🟡 50 | — | 🟡 57 | ⬜ 20 | 🟡 50 | ⬜ 12 | 🟡 38 | 🟡 42 |
| [javascript](languages/javascript.md) | 🟡 71 | 🟡 69 | 🟡 77 | 🟡 83 | 🟡 50 | ⬜ 33 | 🟡 64 | ⬜ 0 | 🟡 50 | 🟡 58 | 🟡 75 | 🟡 56 | ✅ 94 | 🟡 81 | ⬜ 21 | 🟡 72 | 🟡 60 |
| [typescript](languages/typescript.md) | 🟡 73 | 🟡 69 | 🟡 80 | 🟡 83 | 🟡 53 | 🟡 58 | 🟡 50 | ⬜ 0 | 🟡 50 | 🟡 68 | 🟡 75 | 🟡 62 | ✅ 90 | 🟡 78 | ⬜ 21 | 🟡 69 | 🟡 61 |
| [go](languages/go.md) | 🟡 70 | 🟡 77 | 🟡 83 | ✅ 95 | 🟡 46 | 🟡 75 | 🟡 62 | ⬜ 0 | ⬜ 31 | 🟡 75 | ✅ 94 | 🟡 59 | ✅ 86 | 🟡 67 | ⬜ 25 | 🟡 66 | 🟡 63 |
| [java](languages/java.md) | 🟡 68 | 🟡 80 | 🟡 82 | 🟡 68 | 🟡 65 | ✅ 96 | ⬜ 0 | ⬜ 25 | 🟡 50 | 🟡 62 | 🟡 77 | 🟡 84 | 🟡 69 | ✅ 90 | 🟡 38 | 🟡 81 | 🟡 65 |
| [kotlin](languages/kotlin.md) | 🟡 59 | 🟡 65 | 🟡 72 | 🟡 62 | 🟡 62 | 🟡 77 | 🟡 64 | ⬜ 25 | 🟡 43 | 🟡 50 | 🟡 68 | 🟡 53 | 🟡 61 | 🟡 81 | ⬜ 17 | 🟡 68 | 🟡 58 |
| [c](languages/c.md) | 🟡 77 | 🟡 64 | 🟡 71 | 🟡 62 | ⬜ 11 | ⬜ 0 | 🟡 50 | 🟡 67 | 🟡 56 | ⬜ 32 | 🟡 55 | 🟡 44 | ✅ 100 | 🟡 75 | ⬜ 25 | 🟡 62 | 🟡 53 |
| [cpp](languages/cpp.md) | 🟡 68 | 🟡 63 | 🟡 79 | 🟡 54 | 🟡 64 | 🟡 75 | ⬜ 28 | 🟡 69 | 🟡 55 | 🟡 35 | 🟡 62 | 🟡 53 | 🟡 64 | ✅ 89 | ⬜ 17 | 🟡 57 | 🟡 58 |
| [csharp](languages/csharp.md) | 🟡 67 | 🟡 53 | 🟡 71 | 🟡 71 | 🟡 63 | ✅ 90 | 🟡 36 | ⬜ 33 | 🟡 57 | 🟡 70 | 🟡 68 | 🟡 74 | 🟡 67 | ✅ 90 | 🟡 43 | 🟡 76 | 🟡 64 |
| [bash](languages/bash.md) | 🟡 70 | 🟡 58 | ⬜ 33 | 🟡 40 | — | — | ⬜ 0 | ⬜ 0 | ⬜ 0 | ⬜ 25 | 🟡 79 | ⬜ 30 | ✅ 100 | 🟡 80 | ⬜ 0 | 🟡 42 | 🟡 40 |
| [ruby](languages/ruby.md) | 🟡 73 | 🟡 50 | 🟡 75 | ⬜ 33 | ⬜ 21 | 🟡 60 | ⬜ 33 | ⬜ 0 | 🟡 42 | 🟡 73 | 🟡 73 | ⬜ 33 | ✅ 92 | 🟡 69 | ⬜ 21 | 🟡 45 | 🟡 50 |
| [swift](languages/swift.md) | 🟡 46 | 🟡 50 | 🟡 58 | ⬜ 15 | 🟡 36 | 🟡 63 | 🟡 64 | ⬜ 12 | ⬜ 31 | 🟡 39 | 🟡 46 | ⬜ 32 | 🟡 56 | 🟡 78 | ⬜ 8 | 🟡 46 | 🟡 42 |
| [lua](languages/lua.md) | 🟡 64 | 🟡 60 | 🟡 69 | 🟡 62 | ⬜ 12 | ⬜ 0 | 🟡 71 | ⬜ 0 | ⬜ 30 | 🟡 44 | 🟡 62 | ⬜ 25 | 🟡 70 | 🟡 58 | ⬜ 0 | 🟡 53 | 🟡 42 |
| [php](languages/php.md) | 🟡 58 | 🟡 43 | 🟡 71 | 🟡 64 | 🟡 41 | 🟡 62 | 🟡 75 | ⬜ 0 | ⬜ 30 | 🟡 61 | 🟡 62 | 🟡 47 | 🟡 73 | 🟡 62 | ⬜ 12 | 🟡 63 | 🟡 52 |
| [dart](languages/dart.md) | 🟡 64 | 🟡 41 | 🟡 59 | ✅ 96 | 🟡 50 | 🟡 69 | 🟡 57 | ⬜ 25 | 🟡 50 | ⬜ 18 | ⬜ 32 | ⬜ 31 | 🟡 70 | 🟡 81 | ⬜ 0 | 🟡 47 | 🟡 49 |
| [scala](languages/scala.md) | 🟡 58 | 🟡 56 | 🟡 78 | 🟡 54 | 🟡 47 | 🟡 66 | 🟡 56 | ⬜ 12 | 🟡 50 | ⬜ 31 | ⬜ 31 | 🟡 35 | 🟡 78 | 🟡 62 | ⬜ 0 | 🟡 53 | 🟡 48 |
| [hcl](languages/hcl.md) | 🟡 50 | ⬜ 25 | 🟡 62 | ⬜ 0 | — | — | ⬜ 0 | ⬜ 25 | ⬜ 0 | ⬜ 0 | ⬜ 33 | ⬜ 20 | 🟡 83 | ⬜ 30 | ⬜ 0 | ⬜ 9 | ⬜ 24 |
| [zig](languages/zig.md) | 🟡 50 | 🟡 39 | 🟡 75 | 🟡 82 | 🟡 69 | ⬜ 0 | 🟡 50 | ⬜ 25 | ⬜ 20 | ⬜ 19 | 🟡 43 | ⬜ 27 | ✅ 86 | ✅ 88 | ⬜ 0 | 🟡 53 | 🟡 45 |
| [objc](languages/objc.md) | 🟡 45 | 🟡 50 | 🟡 40 | 🟡 44 | ⬜ 12 | ⬜ 9 | ⬜ 0 | ⬜ 8 | 🟡 64 | ⬜ 31 | 🟡 45 | ⬜ 33 | 🟡 71 | 🟡 57 | ⬜ 7 | ⬜ 30 | ⬜ 34 |
| [r](languages/r.md) | 🟡 62 | 🟡 36 | ⬜ 33 | ⬜ 21 | ⬜ 17 | ⬜ 0 | ⬜ 29 | ⬜ 25 | ⬜ 0 | ⬜ 25 | ⬜ 33 | ⬜ 25 | 🟡 75 | 🟡 58 | ⬜ 0 | ⬜ 17 | ⬜ 28 |
| [groovy](languages/groovy.md) | 🟡 55 | 🟡 71 | 🟡 66 | ⬜ 25 | 🟡 35 | 🟡 53 | 🟡 40 | ⬜ 12 | 🟡 38 | ⬜ 28 | 🟡 65 | ⬜ 34 | 🟡 67 | 🟡 75 | ⬜ 0 | 🟡 50 | 🟡 45 |
| [julia](languages/julia.md) | 🟡 64 | 🟡 43 | 🟡 38 | ⬜ 12 | ⬜ 0 | ⬜ 14 | 🟡 36 | ⬜ 12 | ⬜ 25 | 🟡 35 | 🟡 38 | 🟡 37 | 🟡 67 | 🟡 50 | ⬜ 0 | ⬜ 31 | ⬜ 31 |
| [perl](languages/perl.md) | 🟡 55 | 🟡 38 | 🟡 68 | ⬜ 27 | ⬜ 25 | 🟡 50 | ⬜ 10 | ⬜ 0 | 🟡 38 | ⬜ 32 | ⬜ 19 | ⬜ 27 | 🟡 71 | 🟡 71 | ⬜ 7 | ⬜ 14 | ⬜ 34 |
| [elixir](languages/elixir.md) | 🟡 70 | 🟡 46 | 🟡 68 | 🟡 62 | ⬜ 33 | ⬜ 29 | ⬜ 17 | 🟡 42 | 🟡 42 | 🟡 57 | ⬜ 28 | ⬜ 29 | 🟡 75 | 🟡 57 | ⬜ 0 | 🟡 45 | 🟡 44 |
| [erlang](languages/erlang.md) | 🟡 46 | 🟡 36 | 🟡 70 | 🟡 55 | ✅ 100 | 🟡 38 | ⬜ 25 | ⬜ 19 | ⬜ 20 | 🟡 41 | 🟡 67 | ⬜ 33 | ✅ 100 | 🟡 64 | ⬜ 20 | 🟡 38 | 🟡 48 |
| [fortran](languages/fortran.md) | 🟡 50 | 🟡 36 | ⬜ 14 | ⬜ 23 | ⬜ 0 | ⬜ 10 | ⬜ 33 | ⬜ 4 | ⬜ 20 | ⬜ 29 | ⬜ 19 | ⬜ 8 | 🟡 62 | 🟡 58 | ⬜ 0 | ⬜ 19 | ⬜ 24 |
| [clojure](languages/clojure.md) | 🟡 59 | 🟡 50 | 🟡 50 | 🟡 45 | ⬜ 0 | 🟡 80 | 🟡 42 | 🟡 42 | 🟡 50 | ⬜ 33 | 🟡 38 | ⬜ 25 | 🟡 67 | 🟡 58 | ⬜ 0 | 🟡 39 | 🟡 42 |
| [haskell](languages/haskell.md) | 🟡 42 | 🟡 37 | ⬜ 25 | ⬜ 25 | — | ⬜ 12 | 🟡 50 | ⬜ 8 | ⬜ 25 | ⬜ 27 | 🟡 69 | ⬜ 21 | 🟡 70 | 🟡 64 | ⬜ 0 | ⬜ 30 | ⬜ 34 |
| [ocaml](languages/ocaml.md) | 🟡 38 | ⬜ 23 | ⬜ 25 | ⬜ 23 | ⬜ 0 | ⬜ 0 | ✅ 92 | ⬜ 0 | ⬜ 12 | ⬜ 12 | ⬜ 22 | 🟡 40 | 🟡 75 | 🟡 58 | ⬜ 0 | ⬜ 21 | ⬜ 28 |
| [powershell](languages/powershell.md) | 🟡 67 | 🟡 50 | 🟡 42 | ⬜ 18 | ⬜ 11 | ⬜ 0 | ⬜ 0 | ⬜ 0 | ⬜ 0 | ⬜ 29 | 🟡 36 | ⬜ 20 | ⬜ 6 | 🟡 50 | ⬜ 0 | ⬜ 18 | ⬜ 22 |
| [solidity](languages/solidity.md) | 🟡 67 | 🟡 73 | 🟡 36 | ⬜ 25 | ⬜ 17 | 🟡 53 | 🟡 50 | ⬜ 0 | ⬜ 0 | ⬜ 20 | ⬜ 28 | 🟡 36 | ⬜ 8 | 🟡 50 | ⬜ 0 | 🟡 44 | ⬜ 32 |
| [fsharp](languages/fsharp.md) | 🟡 46 | 🟡 44 | 🟡 42 | 🟡 36 | ⬜ 8 | ⬜ 18 | 🟡 50 | ⬜ 25 | ⬜ 25 | ⬜ 30 | 🟡 46 | ⬜ 23 | ⬜ 0 | 🟡 56 | ⬜ 0 | 🟡 36 | ⬜ 30 |
| [starlark](languages/starlark.md) | 🟡 69 | ⬜ 28 | 🟡 43 | ⬜ 28 | — | — | 🟡 36 | 🟡 50 | ⬜ 0 | ⬜ 33 | ⬜ 25 | ⬜ 18 | ⬜ 0 | 🟡 75 | ⬜ 0 | ⬜ 19 | ⬜ 30 |
| [cmake](languages/cmake.md) | 🟡 69 | 🟡 40 | ⬜ 17 | 🟡 42 | — | ⬜ 0 | ⬜ 0 | 🟡 36 | ⬜ 0 | 🟡 50 | ⬜ 25 | ⬜ 31 | 🟡 75 | 🟡 58 | ⬜ 0 | ⬜ 23 | ⬜ 31 |
| [nix](languages/nix.md) | 🟡 71 | 🟡 50 | 🟡 50 | ⬜ 5 | — | ⬜ 0 | 🟡 42 | ⬜ 0 | ⬜ 0 | 🟡 67 | 🟡 42 | 🟡 43 | ⬜ 0 | 🟡 58 | ⬜ 0 | ⬜ 32 | ⬜ 31 |
| [verilog](languages/verilog.md) | 🟡 56 | ⬜ 25 | ⬜ 8 | ⬜ 0 | ⬜ 0 | ⬜ 0 | ⬜ 25 | ⬜ 8 | ⬜ 0 | ⬜ 0 | ⬜ 21 | ⬜ 6 | ⬜ 0 | 🟡 80 | ⬜ 0 | ⬜ 14 | ⬜ 15 |
| [vhdl](languages/vhdl.md) | 🟡 71 | 🟡 35 | ⬜ 0 | ⬜ 20 | — | ⬜ 0 | ⬜ 25 | ⬜ 0 | ⬜ 0 | 🟡 67 | 🟡 42 | ⬜ 7 | ⬜ 0 | 🟡 80 | ⬜ 0 | ⬜ 33 | ⬜ 25 |
| [asm](languages/asm.md) | 🟡 50 | 🟡 60 | 🟡 50 | ⬜ 0 | — | — | ⬜ 0 | ⬜ 4 | 🟡 50 | ⬜ 25 | ✅ 100 | 🟡 46 | ⬜ 0 | 🟡 80 | ⬜ 0 | 🟡 50 | 🟡 37 |
| [smithy](languages/smithy.md) | 🟡 62 | ⬜ 33 | 🟡 75 | ⬜ 6 | — | 🟡 50 | — | — | 🟡 50 | ⬜ 0 | ⬜ 33 | ⬜ 0 | 🟡 83 | 🟡 80 | — | ⬜ 31 | 🟡 42 |
| [proto](languages/proto.md) | 🟡 64 | 🟡 67 | 🟡 75 | ⬜ 12 | — | ⬜ 0 | ⬜ 0 | 🟡 50 | 🟡 50 | ⬜ 0 | — | ⬜ 0 | ⬜ 0 | 🟡 80 | — | 🟡 36 | ⬜ 33 |
| [graphql](languages/graphql.md) | 🟡 44 | 🟡 38 | ✅ 100 | ⬜ 17 | — | ⬜ 25 | — | ⬜ 0 | ⬜ 0 | ⬜ 0 | — | ⬜ 0 | 🟡 50 | 🟡 80 | — | ⬜ 29 | ⬜ 32 |
| [openapi](languages/openapi.md) | 🟡 62 | 🟡 40 | 🟡 75 | ⬜ 6 | — | 🟡 50 | — | ⬜ 0 | 🟡 50 | ⬜ 0 | — | ✅ 100 | — | 🟡 70 | ✅ 100 | 🟡 42 | 🟡 50 |
| [asyncapi](languages/asyncapi.md) | 🟡 62 | 🟡 40 | 🟡 50 | ⬜ 6 | — | ⬜ 25 | — | ⬜ 0 | ⬜ 0 | ⬜ 0 | — | ⬜ 0 | — | 🟡 70 | — | ⬜ 17 | ⬜ 25 |
| [lean](languages/lean.md) | 🟡 50 | 🟡 53 | 🟡 45 | ⬜ 25 | ⬜ 9 | ⬜ 10 | 🟡 50 | ⬜ 0 | 🟡 50 | ⬜ 25 | ⬜ 15 | ⬜ 32 | ⬜ 12 | 🟡 64 | ⬜ 0 | ⬜ 33 | ⬜ 30 |
| [apex](languages/apex.md) | 🟡 61 | 🟡 43 | 🟡 64 | 🟡 62 | ✅ 88 | ⬜ 25 | ⬜ 0 | ⬜ 0 | ✅ 100 | ✅ 85 | 🟡 70 | 🟡 40 | ⬜ 0 | 🟡 58 | ⬜ 0 | 🟡 62 | 🟡 47 |
| [sql](languages/sql.md) | 🟡 57 | 🟡 75 | 🟡 67 | 🟡 62 | — | — | ⬜ 0 | ⬜ 0 | ✅ 100 | ⬜ 0 | ⬜ 25 | ⬜ 19 | ✅ 100 | 🟡 62 | ⬜ 33 | 🟡 75 | 🟡 48 |
| **all languages** | **61** | **51** | **57** | **40** | **35** | **36** | **35** | **15** | **35** | **36** | **50** | **36** | **58** | **69** | **12** | **43** | |

**What the matrix says.**

- **Nobody is at parity.** Only 37 of the 768 language × category cells are ✅. 398 are 🟡, 297 are ⬜ and 36 are n/a (at 0.11.0, over 46 languages: 25 ✅, 314 🟡, 363 ⬜, 34 n/a). Rust (mean 76) leads, followed by Python (66), Java (65), C# (64), Go (63), TS (61) and JS (60). Kotlin and C++ (58) follow. 20 languages have a mean below 35, against 26 at 0.11.0; in 14 of them ⬜ is the most common mark.
- **The weakest categories are still cross-cutting.** These are 15 dynamic use (mean 12; 7 at 0.11.0), 08 macros (15), and 05 typing, 07 scoping and 09 FFI (35 each; 25, 24 and 25 at 0.11.0). Scoping gained most: 25 languages have locals at 0.15.1, against 11 with a locals spec at 0.11.0.
- **Imports (04) are strong for the mainstream languages and near zero for the tail.** Go and Dart are ✅, and Rust, Python, JS and TS score 83. HCL, Verilog, asm, Nix and the descriptor languages score near zero.
- **Bands.** The hardware, build and config languages (Verilog, VHDL, HCL, PowerShell, Fortran, Starlark, Nix, CMake) all have a mean of 31 or less. They are mostly ⬜ outside detection and confidence, which is consistent with their low corpus share. The parity work that pays off most is between peers: Kotlin against Java, C# against Java, Swift against Kotlin, and JS/TS against Python. The top gaps below were chosen for that reason at 0.11.0.
- **Apex and SQL** (added in 0.15.0) score 47 and 48. Several of their cells are ❔ in the category files and are left out of those scores, so they will move once checked.

## 3. Top parity gaps

These are the 30 most valuable gaps across all 16 categories, deduplicated. Where several category files list the same root cause, it appears once, with every source given.

**Ranking.** (reach × cheapness): reach is the real-world user base of the affected languages (JS/TS, Python, Java, C#, Go, Kotlin, C/C++ rank highest). Cheapness comes from the effort the category file gives (S = hours to a day, M = a day to a few days, L = a week or more). Within a tier, gaps that produce **wrong `high` edges or false `high` dead-code findings** rank above gaps that only lose edges. The `high` band is the one cgg promises is safe.

The "Evidence" column gives the category file and its gap number, as `05 #1` = [matrix/05](matrix/05-type-inference-receiver-typing.md#parity-gaps), gap 1.

| Rank | Gap | Category | Languages | Evidence | Effort |
| --: | --- | --- | --- | --- | :-: |
| 1 | **Intra-file `high` ignores `weak_receiver_type`.** A receiver typed only by the variable-name heuristic (`service = mk(); service.run()`) binds a same-file `Service.run` at **high**, even when the variable holds an int or another class. `cross_file.rs:2724` honours the weak flag, but `intra_file.rs:629-640` emits `High` unconditionally. | 05, 14 | rust, python, javascript, typescript, go, java, kotlin, cpp, csharp, ruby, swift, lua, dart, scala, objc, groovy, solidity, fsharp, lean (19) | [05 #1](matrix/05-type-inference-receiver-typing.md#parity-gaps), [14 #1](matrix/14-confidence-certainty.md#parity-gaps) | S |
| 2 | **Lexical narrowing skips a site that has only one candidate.** A lone nested function is bound from *any* function in the file at **high**, because the narrowing block requires `candidates.len() > 1` (`intra_file.rs:367`). | 07 | the 13 `lexically_scoped` languages: JS/TS, Python, Rust, Kotlin, Swift, Scala, Dart, Haskell, Julia, Lua, OCaml, F# | [07 #1](matrix/07-scoping-shadowing.md#parity-gaps) | S |
| 3 | **Lambda and closure parameters are not treated as parameters.** `is_param = fs == ls` (`intra_file.rs:296`) is false for `(x) =>`, `lambda x:`, `\|x\|` and `fun f ->`, so a closure parameter named like a nested function does not shadow it. | 07 | python, javascript, typescript, rust, ocaml (and every locals language) | [07 #2](matrix/07-scoping-shadowing.md#parity-gaps) | S |
| 4 | **The return-type map is keyed by bare name, across all languages, and the first definition wins.** `build_return_type_map` (`type_hints.rs:272-287`) has no language or file in its key. Two `make()` functions give whichever was seen first, and the result types every Strategy 4 local. Found by code reading; no fixture was run. | 05 | python, typescript, kotlin, swift, scala, go, rust (all Strategy 4 users) | [05 #16](matrix/05-type-inference-receiver-typing.md#parity-gaps) | S |
| 5 | **Override markers are not recorded, so `implements-external-contract` never caps.** An override of an Android, Flutter, UIKit or React base is reported like ordinary dead code. Java, C# and Groovy work. PHP's `#[\Override]` is recorded but never matches. | 06, 12, 16 | kotlin, swift, scala, typescript, dart, cpp, php | [12 #3](matrix/12-dead-code-analysis.md#parity-gaps), [06 #8](matrix/06-inheritance-dispatch-overloading.md#parity-gaps), [16 #9](matrix/16-known-gaps-limitations.md#parity-gaps) | S |
| 6 | **Python `async def` methods skip the external-contract cap**, because `deadcode/mod.rs:505` checks `kind != Function`, and async methods are kind `function`. Result: a false **high** dead finding (fixture f1: `_ahook` high, `_shook` medium). | 12, 02 | python | [12 #7](matrix/12-dead-code-analysis.md#parity-gaps) | S |
| 7 | **Interface and abstract members are not tagged `abstract`**, so duck fan-out keeps the bodiless declaration next to the implementations. TS, Swift, Scala, Dart and Python tag them. Bodiless detection already exists in most of these plugins. | 02, 06 | java, csharp, kotlin, go, php, groovy, cpp, objc, solidity, fortran, elixir, rust (trait decls) | [02 #3](matrix/02-callables-extracted.md#parity-gaps), [06 #7](matrix/06-inheritance-dispatch-overloading.md#parity-gaps) | S |
| 8 | **Class-field arrow functions are not callables in JS/TS.** `handler = () => { this.go() }` (the dominant React and Angular handler idiom) gets no node, and its calls are `no-enclosing-callable`. `try_record_named_fn` already handles `const f = () =>`. | 02 | javascript, typescript | [02 #1](matrix/02-callables-extracted.md#parity-gaps) | S–M |
| 9 | **Include-style imports bind an arbitrary same-named copy at `high`.** In fixture `wc`, the path-sorted last copy won in every language tested, regardless of the import. C-family `c_include_copies` already scopes this correctly. | 04, 14 | bash, ruby, r, powershell, solidity, starlark, cmake (perl, lua, nix likely) | [04 #1](matrix/04-imports-module-resolution.md#parity-gaps), [14 #2](matrix/14-confidence-certainty.md#parity-gaps) | S–M |
| 10 | **Go method receivers and same-package parameters are untyped.** In `func (s *Server) Zap() { s.zip() }`, `s` has no type, because the type-first parser reads `q *Server` back to front. Package-qualified parameters are typed. | 05 | go | [05 #3](matrix/05-type-inference-receiver-typing.md#parity-gaps) | S |
| 11 | **Unreachable regions are computed and never consumed.** Eight plugins fill `FileFacts::unreachable`, and nothing reads it. A call after `return`/`throw` keeps its target live, and in TS the edge stays `high`. | 12, 16 | rust, python, go, java, javascript, typescript, c, cpp | [12 #2](matrix/12-dead-code-analysis.md#parity-gaps), [16 #22](matrix/16-known-gaps-limitations.md#parity-gaps) | S |
| 12 | **Constructions do not reach constructors.** `new T()` (C#), `Engine()` (Swift) and `Foo.new` (Ruby) give no edge to `T.T`, `init` or `initialize`. Python, JS/TS, Kotlin, C++ and Java do. The fix is to emit the construction as a call and add a `constructor_names` row. | 03, 16 | csharp, swift, ruby (S); php, scala, groovy, solidity, powershell, objc, fsharp (M) | [03 #3](matrix/03-call-site-forms.md#parity-gaps), [16 #2](matrix/16-known-gaps-limitations.md#parity-gaps) | S–M |
| 13 | **Constructor delegation and `super(…)` record no site.** This covers Java `this(…)`/`super(…)`, JS/TS `super()`, C# `: base()`/`: this()`, C++ base initializers, Solidity base constructors and Ruby bare `super`. Python `super().__init__()` and Kotlin work. | 03, 06 | java, javascript, typescript, csharp, cpp, solidity, ruby | [03 #4](matrix/03-call-site-forms.md#parity-gaps), [06 #11](matrix/06-inheritance-dispatch-overloading.md#parity-gaps) | S |
| 14 | **Kotlin lacks 23 enumerating Java rules, and its Android lifecycle rules have no matchers.** Examples are `@Scheduled`, `@KafkaListener`, `@Bean`, `@PostConstruct`, JAX-RS and Micronaut, plus `junit-sources` `@MethodSource`. The plugin already records the attributes and bases these rules need. The android gap text is stale. | 10, 11, 15 | kotlin | [10 #1](matrix/10-frameworks-entry-points.md#parity-gaps), [11 #4](matrix/11-test-harness-entries.md#parity-gaps), [15 #1](matrix/15-dynamic-use-reflection.md#parity-gaps) | S |
| 15 | **Rust `#[cfg(test)]` helpers are reported as high production dead code.** `rust_test_role` returns `None` for them (`rust.rs:3115`), although the `testfile.rs:69-71` comment says they are handled. | 11, 12, 16 | rust | [11 #5](matrix/11-test-harness-entries.md#parity-gaps), [16 #23](matrix/16-known-gaps-limitations.md#parity-gaps) | S–M |
| 16 | **Typed cross-file overload lookup keeps one arbitrary overload.** Every arity binds the last-declared overload, which is a wrong edge. The set expansion (`cross_file.rs:2619-2623`) requires `OVERLOAD_ARITY_LANGS`. | 06 | swift, groovy | [06 #2](matrix/06-inheritance-dispatch-overloading.md#parity-gaps) | S |
| 17 | **`::`, `/` and `\` qualified heads are never split for the stdlib screen.** `std::fs::read_to_string`, `std::this_thread::sleep_for`, `POSIX::floor`, `stats::median`, `clojure.string/join` and `\strlen` are all filed as `<external>`. `module_is_stdlib` splits on `.` only. | 13 | rust, cpp, php, perl, r, clojure | [13 #1](matrix/13-builtins-stdlib-tables.md#parity-gaps) | S |
| 18 | **Common Java and C# reflective calls are missing from the screen**, so their targets stay `high`. Java: `getDeclaredField`, `getConstructor`, `MethodHandles…findVirtual`. C#: `InvokeMember`, `GetField`, `Delegate.CreateDelegate`. | 15 | java, csharp | [15 #4](matrix/15-dynamic-use-reflection.md#parity-gaps) | S |
| 19 | **Bash steals other languages' shebangs.** The `sh` needle is a substring match over the whole line, so `pwsh`, `powershell`, perl, lua, scala-cli, fish and nix-shell scripts are all routed to Bash. `ts-node` routes to JS. | 01 | powershell, perl, lua, scala, bash, typescript | [01 #1](matrix/01-detection-parsing.md#parity-gaps), [16 #21](matrix/16-known-gaps-limitations.md#parity-gaps) | S |
| 20 | **No filename-based detection.** `CMakeLists.txt`, `BUILD`/`WORKSPACE`/`BUCK`, `Gemfile`/`Rakefile`/`config.ru` and `Jenkinsfile` are never analysed. For CMake and Bazel that is most of their code. | 01 | cmake, starlark, ruby, groovy, bash | [01 #2](matrix/01-detection-parsing.md#parity-gaps) | S |
| 21 | **C++ gtest `TEST`/`TEST_F` bodies are extracted and then reported dead.** The `gtest` rule is gap-only. A rule on those callable names in gtest-including files, plus `SetUp`/`TearDown` on `::testing::Test` subclasses, would close it. libFuzzer `LLVMFuzzerTestOneInput` is a fixed name that is rooted nowhere. | 11 | cpp | [11 #2](matrix/11-test-harness-entries.md#parity-gaps) | S–M |
| 22 | **Registrar capture is not wired, or only partly wired.** C# `IDENT_KINDS` lacks `member_access_expression`, so `app.MapGet("/a", Handlers.List)` mints no entry. swift.rs ignores `ExtractCtx`, so the Swift `aws-lambda` verb `run` can never match. | 03, 10 | csharp, swift | [03 #8](matrix/03-call-site-forms.md#parity-gaps), [10 #7](matrix/10-frameworks-entry-points.md#parity-gaps) | S |
| 23 | **Test-file name rules and test-name roots are uneven.** Thirteen languages have no test-file arm: Perl `t/*.t`, Groovy `*Spec`, Lua `_spec`, PowerShell `*.Tests.ps1`, Solidity `.t.sol`, and others. JS/TS miss `.test.mts`/`.spec.cjs`. The generic `is_test_name` arm roots PowerShell `Test-*` production functions, and the Go arm roots `Testing`. | 01, 11 | perl, groovy, lua, powershell, solidity, objc, haskell, r, clojure, hcl, bash, zig, julia, javascript, typescript, go, csharp | [11 #8](matrix/11-test-harness-entries.md#parity-gaps), [11 #9](matrix/11-test-harness-entries.md#parity-gaps), [01 #8](matrix/01-detection-parsing.md#parity-gaps) | S |
| 24 | **Objective-C records no plain C function calls.** objc.rs has no `call_expression` arm, so `NSLog`, `dispatch_async` and every C helper in a `.m` file are invisible, and C functions defined there read as dead. This also blocks the ObjC macro and FFI parity listed in 08 #1 and 09 #16. | 03, 08, 09 | objc | [03 #2](matrix/03-call-site-forms.md#parity-gaps), [08 #1](matrix/08-macros-preprocessor-codegen.md#parity-gaps), [09 #16](matrix/09-ffi-cross-language-links.md#parity-gaps) | S |
| 25 | **Functions passed as values outside registrar verbs are not references.** Examples are `[1].map(mapper)`, `setTimeout(cb)`, `sortSlice(nil, less)` and `map(::topHelper)`. This is the largest dead-code false-positive class in the corpus. Python, Java, C#, Rust and Elixir capture them, and the shared helpers exist (`registrar.rs:517, 563`). | 03, 16 | javascript, typescript, go, kotlin, c, cpp, ruby, php, swift, dart, scala, lua, … (25 languages) | [03 #1](matrix/03-call-site-forms.md#parity-gaps), [16 #5](matrix/16-known-gaps-limitations.md#parity-gaps) | M per plugin |
| 26 | **Java, C#, Dart, Groovy, C, C++ and ObjC never read a declared return type**, so `var t = make(); t.work()` and `getTool().work()` fan out or stay unresolved. The comment at `type_hints.rs:2650` says Java/C# are handled, but no branch does it. | 05, 16 | java, csharp, dart, groovy, c, cpp, objc | [05 #2](matrix/05-type-inference-receiver-typing.md#parity-gaps), [16 #4](matrix/16-known-gaps-limitations.md#parity-gaps) | M |
| 27 | **There is no locals spec in Go, C#, C or C++, so parameters and locals never shadow.** `run(cb func()){cb()}` binds a same-named function at **high**, and so do C# delegate parameters and C/C++ function-pointer parameters. Rust, Kotlin and Zig have specs. | 07, 14, 16 | go, csharp, c, cpp (also groovy, r, julia, haskell, clojure, nix, starlark, solidity, fsharp, fortran, perl) | [07 #3, #4, #6](matrix/07-scoping-shadowing.md#parity-gaps), [14 #3](matrix/14-confidence-certainty.md#parity-gaps), [16 #1](matrix/16-known-gaps-limitations.md#parity-gaps) | M each |
| 28 | **JS/TS locals are not a typing source.** `const t = new Svc(); t.run()` and `const t: Svc = …` write no `local_types`, so the call fans out at medium, including to another file's `Third.run`. This is the dominant source of medium fan-out in TS. | 05, 14, 16 | javascript, typescript (also ruby, swift, dart, scala, php, lua, perl for constructed locals) | [05 #5, #6](matrix/05-type-inference-receiver-typing.md#parity-gaps), [14 #6](matrix/14-confidence-certainty.md#parity-gaps), [16 #4](matrix/16-known-gaps-limitations.md#parity-gaps) | M |
| 29 | **Overloading languages other than Java, Scala and C++ get no arity narrowing.** Every overload binds at medium. C# and Kotlin come first. The plugins must set `RefRecord::arity`, and `accepts_arity` must handle `params`/`vararg`/defaults/labels. Related: cross-file arity-narrowed Java and Scala overloads never reach `high` (14 #4, S). | 03, 06, 14, 16 | csharp, kotlin, swift, groovy, typescript, solidity, fsharp, julia, powershell | [06 #3](matrix/06-inheritance-dispatch-overloading.md#parity-gaps), [03 #6](matrix/03-call-site-forms.md#parity-gaps), [14 #4, #5](matrix/14-confidence-certainty.md#parity-gaps) | M |
| 30 | **JS/TS have no working test harness.** `jest`, `vitest` and `playwright` are gap-only, there is no mocha or `node:test` rule, and `it(…)` callbacks are not callables. Helpers used only by tests stay dead findings. Java, Python, Go, Rust and C# all mint harness nodes. | 10, 11, 16 | javascript, typescript | [11 #1](matrix/11-test-harness-entries.md#parity-gaps), [10 #2](matrix/10-frameworks-entry-points.md#parity-gaps), [16 #10](matrix/16-known-gaps-limitations.md#parity-gaps) | M–L |

**Status at 0.15.1 (re-checked 2026-12-04).** Every one of the 30 gaps above was addressed in **0.11.1** (2026-10-23), the release that carried the cross-language remediation workstreams WS19–WS31. 24 are closed; 7 and 9 are closed for every language where the harm applies; 20, 25, 27 and 29 remain open for some of the languages they name (see the last column). The ranks, scores and wording above are the 0.11.0 audit and are kept as history. The "CHANGELOG" column gives the line in `CHANGELOG.md` at 0.15.1 where the fix is described; every release moves these lines, so search for the opening words of the bullet if they have drifted. Where a check column entry is empty, the status rests on the CHANGELOG text alone.

| Rank | Workstream | CHANGELOG | Status and check at 0.15.1 |
| --: | --- | --: | --- |
| 1 | WS19 | 1914 | closed. Fixture (0.13.3): `service = mk(); service.run()` now binds `Service.run` at `medium` |
| 2 | WS19 | 1921 | closed |
| 3 | WS19 | 1927 | closed |
| 4 | WS19 | 1932 | closed |
| 5 | WS20 | 1969 | closed |
| 6 | WS20 | 1975 | closed. Fixture (0.13.3): async `_ahook` now caps at `medium` (`implements-external-contract`) |
| 7 | WS22 | 2047 | closed where the harm applies. Elixir is not named in the fix; its `@callback` is still not a callable (fixture at 0.15.1), so there is no declaration to keep beside the implementations |
| 8 | WS22 | 2061 | closed. Fixture (0.13.3): TS `handler = () => { this.go() }` is `C.handler` and binds `C.go` at `high` |
| 9 | WS19 | 1938 | closed where the harm applies: fixed for the seven named languages and Lua. Perl leaves a call with two same-named copies unresolved (`candidates-in-other-files`); Nix binds both copies at `medium`, never `high`, but does not narrow to the imported file (fixtures at 0.15.1) |
| 10 | WS23 | 2092 | closed. Fixture (0.13.3): `func (s *Server) Zap() { s.zip() }` binds `Server.zip` at `high` |
| 11 | WS20 | 1978 | closed |
| 12 | WS21 | 2012 | closed. Fixture (0.13.3): C# `new T()` binds `T.T` at `high` |
| 13 | WS21 | 2024 | closed |
| 14 | WS24 | 2135 | closed. `rules.rs`: 23 Kotlin twins and the five Kotlin Android rules enumerate (see `frameworks/`) |
| 15 | WS20 | 1987 | closed |
| 16 | WS23 | 2121 | closed |
| 17 | WS25 | 2196 | closed |
| 18 | WS25 | 2209 | closed |
| 19 | WS25 | 2179 | closed. Fixture (0.13.3): `#!/usr/bin/env pwsh` is detected as PowerShell (`shebang:pwsh`) |
| 20 | WS25 | 2190 | **partly closed.** `CMakeLists.txt` (`filename:CMakeLists.txt`), Bazel/Starlark and Ruby names are claimed, and Bash gained `PKGBUILD` (0.14.0). `Jenkinsfile` is still not claimed: `detect.rs` asserts it stays Unknown, so the Groovy part is open |
| 21 | WS20 | 1990 | closed. `rules.rs`: `gtest`, `gtest-fixture` and `libfuzzer` enumerate |
| 22 | WS24 | 2154 | closed. `rules.rs`: the Swift `aws-lambda` registrar is `Lambda.run` |
| 23 | WS20 | 1998 | closed |
| 24 | WS22 | 2065 | closed |
| 25 | WS26 | 2215 | **partly closed.** Value references are recorded in JS/TS, Python, Java, C#, Kotlin, Go, C/C++, ObjC, Swift, Dart, Scala, Groovy, Ruby, PHP, Lua, Erlang, Elixir, Clojure, Zig, Julia, OCaml, Haskell, F#, Lean, Rust and asm. Perl and Fortran record function names only inside registrar arguments (Perl reads `\&f` as a direct call); Solidity, R, Bash, PowerShell, Nix, Starlark and CMake record none (grep of `value_ref` in each plugin; fixtures at 0.15.1 give no reference edge) |
| 26 | WS23 | 2103 | closed |
| 27 | WS27 | 2462 | **partly closed.** Go first, then C#, C, C++, Groovy, R, Julia, Haskell, Fortran, F#, Solidity, Starlark, Nix and Clojure (25 languages have locals at 0.15.1). Perl has no locals collector (`locals.rs` has no Perl arm) |
| 28 | WS23 | 2115 | closed |
| 29 | WS28 | 2876 | **partly closed.** `OVERLOAD_ARITY_LANGS` is Java, Scala, C++, C#, Groovy, Swift, Kotlin and TypeScript, plus QL (0.17.0) and Apex and Solidity (0.17.1; Solidity records no argument count, so its sets expand whole without narrowing). F#, Julia and PowerShell, also named by the gap, are not in it. The cross-file `high` for an overload set narrowed to one is at CHANGELOG line 2895 |
| 30 | WS24 | 2161 | closed. `rules.rs`: `jest`, `vitest`, `playwright`, `mocha`, `node-test` and `js-test-globals` enumerate |

The "Just below the line" and "Larger structural items" lists were re-checked only where marked with a 0.15.1 note.

**Just below the line.** These are cheap fixes with smaller reach. They are good candidates to batch with a fix above that touches the same file:

- Explicit-syntax visibility: Elixir `defp`, Zig `pub`, Erlang `-export`, Clojure `defn-`, Haskell export lists. [16 #8](matrix/16-known-gaps-limitations.md#parity-gaps). S each.
- Exports as dead-code roots, JS/TS `export` first. [12 #1](matrix/12-dead-code-analysis.md#parity-gaps). M.
- napi/UniFFI snake→camel and gRPC descriptor `_`/case normalisation. [09 #1, #2](matrix/09-ffi-cross-language-links.md#parity-gaps). S.
- wasm-bindgen and UniFFI phantom edges. [09 #6](matrix/09-ffi-cross-language-links.md#parity-gaps). S.
- Descriptor fan-out cap hard-coded at 4, ignoring `--fanout-cap 0`. [16 #14](matrix/16-known-gaps-limitations.md#parity-gaps), [04 #13](matrix/04-imports-module-resolution.md#parity-gaps). S.
- Blind-spot disclosure, which covered 5 of 46 languages at 0.11.0 (see matrix/12 and matrix/15 for 0.15.1). [12 #14](matrix/12-dead-code-analysis.md#parity-gaps), [15 #13](matrix/15-dynamic-use-reflection.md#parity-gaps). S.
- Missing stdlib manifests for PowerShell, Solidity, F#, Starlark, Nix, Lean, Kivy, Verilog, asm and Apex (CMake has had `stdlib/cmake.txt` since 0.11.1). Kivy and Starlark can reuse `python.txt`. [13 #2](matrix/13-builtins-stdlib-tables.md#parity-gaps). S.
- Type aliases followed only in C++, Rust and Zig. [05 #11](matrix/05-type-inference-receiver-typing.md#parity-gaps). S per plugin.
- Groovy `packages` and external-module refusal (it joins the JVM arm). [04 #2, #11](matrix/04-imports-module-resolution.md#parity-gaps). S.
- Build-output directories walked for Elixir, Erlang, Lean, SwiftPM, Haskell, OCaml, Zig, Perl and Dart, while `bin/` is denied (still open at 0.15.1; `--allow-dir bin` lifts the `bin/` deny). [01 #4](matrix/01-detection-parsing.md#parity-gaps). S.
- OCaml module missing from the QN, and C# file-scoped namespaces (closed for C# class records at 0.15.1; callable QNs in matrix/02). [02 #4](matrix/02-callables-extracted.md#parity-gaps). S. This unblocks [04 #4](matrix/04-imports-module-resolution.md#parity-gaps) and [14 #10](matrix/14-confidence-certainty.md#parity-gaps).

**Larger structural items** are not ranked, because their effort is L. They are the JVM, .NET and JS/TS language families (`lang_family.rs:32-34`), DSL-style test blocks in eleven languages, top-level code as a callable, interface → implementation dispatch for Go, Haskell, Elixir and Clojure, markup code-behind beyond C#, and native FFI for the scripting languages. See [04 #5](matrix/04-imports-module-resolution.md#parity-gaps), [11 #7](matrix/11-test-harness-entries.md#parity-gaps), [02 #16](matrix/02-callables-extracted.md#parity-gaps), [06 #14](matrix/06-inheritance-dispatch-overloading.md#parity-gaps), [09 #15, #19](matrix/09-ffi-cross-language-links.md#parity-gaps).

## 4. Coverage notes

- **Language catalogues: complete.** There are 49 files under `languages/`, one for each `reg.register(…)` line in `crates/cgg-lang/src/plugins.rs` (49). `apex.md` and `sql.md`, for the two plugins added in 0.15.0, were written at 0.15.1; `ql.md`, for the QL plugin added in 0.17.0, with it. Each has all sixteen sections, 01–16, plus a summary scorecard. Jupyter notebooks have no file of their own. They are covered under [python](languages/python.md) §01 and §15, because the notebook extractor feeds the Python plugin.
- **Category matrices: complete for 48 of 49 languages.** There are 17 files under `matrix/`: the sixteen scored categories, each with a 48-row matrix (Apex and SQL rows added at 0.15.1, some cells ❔) and a ranked parity-gaps list, plus [17 external dependencies](matrix/17-external-dependencies.md) (added with `--externals` in 0.12.0), which is not scored in §2. QL has no row in them yet, so it is not scored above; its catalogue's scorecard stands in until it is.
- **Framework catalogue: complete for `rules.rs`.** `frameworks/rules-part-1.md` to `rules-part-4.md` cover the 507 `RuleSpec` entries of 0.13.4, `rules-part-5.md` the rows added and changed in 0.14.0 (852), and `rules-part-6.md` those of 0.15.0 (869), 0.15.1 (900) and through 0.17.0 (901). Frameworks that exist only as gap prose inside a rule's `gap` text are listed there, not as separate files.
- **Unverified cells.** Some cells are marked ❔/? ("doc silent, no fixture run"). At 0.11.0 there were 37 in category 16, 26 in category 14, 14 in category 03, 3 in category 06 and 2 in category 05; the 0.15.1 re-check resolved some and added others, mostly in the new Apex and SQL rows (each category file lists its own). They are excluded from the scores above. Those scores can rise or fall once the cells are checked.
- **Gaps not backed by a fixture.** Gap 4 (the return-type map key) was found by code reading only, as category 05 notes. The external-module behaviour of Perl, Lua and Nix under gap 9 is marked "likely" in the source and was not run.
- **Doc corrections.** Every category file ends with a **Doc corrections** section, which lists places where `CLAUDE.md` or README prose disagrees with the code. (For example, CLAUDE.md said a guessed receiver type "is never `high`" when that held cross-file only; gap 1's fix made it true.) These corrections are not applied from here. This page does not edit `CLAUDE.md`.
