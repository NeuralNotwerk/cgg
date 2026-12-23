# cgg language parity matrix

> **Status.** §3 was re-checked after 0.21.0 (2026-12-22); the scores are from 0.15.1 (2026-12-04). The category files under `matrix/` were re-checked against 0.15.1 on 2026-12-04 and carry their own status notes, including the cells that remain unverified. The overview scores in §2 were recomputed on 2026-12-04 from the re-checked category files, with the scoring rule below, and now include Apex and SQL. The same script reproduces the 0.11.0 overview exactly from the 0.11.0 category files, so a change in a score is a change in a category cell.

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

The 0.11.0 audit ranked 30 gaps by reach × cheapness. 26 are closed for every language where they do harm. These four are still open for some languages:

| Rank | Gap | Still open | Evidence |
| --: | --- | --- | --- |
| 20 | No detection by file name | `Jenkinsfile`, by choice | [01 #2](matrix/01-detection-parsing.md#parity-gaps) |
| 25 | Functions passed as values are not references | Solidity, R, Bash, PowerShell, Nix, Starlark and CMake record none | [03 #1](matrix/03-call-site-forms.md#parity-gaps) |
| 27 | Parameters and locals do not shadow | Perl | [07 #3](matrix/07-scoping-shadowing.md#parity-gaps) |
| 29 | Overloads are not narrowed by argument count | F#, Julia and PowerShell; Solidity expands the whole set | [06 #3](matrix/06-inheritance-dispatch-overloading.md#parity-gaps) |

**Just below the line.** These are cheap fixes with smaller reach. They are good candidates to batch with a fix above that touches the same file:

- Explicit-syntax visibility: Elixir `defp`, Zig `pub`, Erlang `-export`, Clojure `defn-`, Haskell export lists. [16 #8](matrix/16-known-gaps-limitations.md#parity-gaps). S each.
- Exports as dead-code roots, JS/TS `export` first. [12 #1](matrix/12-dead-code-analysis.md#parity-gaps). M.
- napi/UniFFI snake→camel and gRPC descriptor `_`/case normalisation. [09 #1, #2](matrix/09-ffi-cross-language-links.md#parity-gaps). S.
- wasm-bindgen and UniFFI phantom edges. [09 #6](matrix/09-ffi-cross-language-links.md#parity-gaps). S.
- Descriptor fan-out cap hard-coded at 4, ignoring `--fanout-cap 0`. [16 #14](matrix/16-known-gaps-limitations.md#parity-gaps), [04 #13](matrix/04-imports-module-resolution.md#parity-gaps). S.
- Blind-spot disclosure, which covered 5 of 46 languages at 0.11.0 (see matrix/12 and matrix/15 for 0.15.1). [12 #14](matrix/12-dead-code-analysis.md#parity-gaps), [15 #13](matrix/15-dynamic-use-reflection.md#parity-gaps). S.
- Missing stdlib manifests for PowerShell, Solidity, F#, Starlark, Nix, Lean, Kivy, Verilog, asm and Apex (CMake has had `stdlib/cmake.txt` since 0.11.1). Kivy and Starlark can reuse `python.txt`. [13 #2](matrix/13-builtins-stdlib-tables.md#parity-gaps). S.
- Type aliases not followed in TypeScript, C#, Dart, F#, C, ObjC or Lean. [05 #11](matrix/05-type-inference-receiver-typing.md#parity-gaps). S per plugin.
- Groovy external-module refusal. [04 #2](matrix/04-imports-module-resolution.md#parity-gaps). S.
- Build-output directories walked for Elixir, Erlang, Lean, SwiftPM, Haskell, OCaml, Zig, Perl and Dart, while `bin/` is denied (still open at 0.15.1; `--allow-dir bin` lifts the `bin/` deny). [01 #4](matrix/01-detection-parsing.md#parity-gaps). S.

**Larger structural items** are not ranked, because their effort is L. They are the .NET and JS/TS language families (`lang_family.rs`), DSL-style test blocks in eleven languages, top-level code as a callable, interface → implementation dispatch for Go, Haskell, Elixir and Clojure, markup code-behind beyond C#, and native FFI for the scripting languages. See [04 #5](matrix/04-imports-module-resolution.md#parity-gaps), [11 #7](matrix/11-test-harness-entries.md#parity-gaps), [02 #16](matrix/02-callables-extracted.md#parity-gaps), [06 #14](matrix/06-inheritance-dispatch-overloading.md#parity-gaps), [09 #15, #19](matrix/09-ffi-cross-language-links.md#parity-gaps).

## 4. Coverage notes

- **Language catalogues: complete.** There are 49 files under `languages/`, one for each `reg.register(…)` line in `crates/cgg-lang/src/plugins.rs` (49). `apex.md` and `sql.md`, for the two plugins added in 0.15.0, were written at 0.15.1; `ql.md`, for the QL plugin added in 0.17.0, with it. Each has all sixteen sections, 01–16, plus a summary scorecard. Jupyter notebooks have no file of their own. They are covered under [python](languages/python.md) §01 and §15, because the notebook extractor feeds the Python plugin.
- **Category matrices: complete for 48 of 49 languages.** There are 17 files under `matrix/`: the sixteen scored categories, each with a 48-row matrix (Apex and SQL rows added at 0.15.1, some cells ❔) and a ranked parity-gaps list, plus [17 external dependencies](matrix/17-external-dependencies.md) (added with `--externals` in 0.12.0), which is not scored in §2. QL has no row in them yet, so it is not scored above; its catalogue's scorecard stands in until it is.
- **Framework catalogue: complete for `rules.rs`.** `frameworks/rules-part-1.md` to `rules-part-4.md` cover the 507 `RuleSpec` entries of 0.13.4, `rules-part-5.md` the rows added and changed in 0.14.0 (852), and `rules-part-6.md` those of 0.15.0 (869), 0.15.1 (900) and through 0.17.0 (901). Frameworks that exist only as gap prose inside a rule's `gap` text are listed there, not as separate files.
- **Unverified cells.** Some cells are marked ❔/? ("doc silent, no fixture run"). At 0.11.0 there were 37 in category 16, 26 in category 14, 14 in category 03, 3 in category 06 and 2 in category 05; the 0.15.1 re-check resolved some and added others, mostly in the new Apex and SQL rows (each category file lists its own). They are excluded from the scores above. Those scores can rise or fall once the cells are checked.
- **Gaps not backed by a fixture.** Gap 4 (the return-type map key) was found by code reading only, as category 05 notes. The external-module behaviour of Perl, Lua and Nix under gap 9 is marked "likely" in the source and was not run.
- **Doc corrections.** Every category file ends with a **Doc corrections** section, which lists places where `CLAUDE.md` or README prose disagrees with the code. (For example, CLAUDE.md said a guessed receiver type "is never `high`" when that held cross-file only; gap 1's fix made it true.) These corrections are not applied from here. This page does not edit `CLAUDE.md`.
