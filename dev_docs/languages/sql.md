# sql

> Re-checked against 0.17.0 (2026-12-08): no SQL-specific change; `-t json` edges below `high` now carry an `uncertain` cause (0.17.0), and SQL has no imports to scope (0.16.1). `file:line` citations were moved with the code through the 0.15.1→0.17.0 diff; ones marked as drifted before still may be.
>
> Re-checked against 0.15.1 (2026-12-04). New catalogue: every claim cites
> the code or a fixture run with the 0.15.1 binary
> (`target/release/cgg`). Items marked ❔ were not verified.

Procedural SQL is read by `crates/cgg-lang/src/plugins/sql.rs` (1,084
lines, id `"sql"`) over `sqlproc`, a dialect-agnostic token grammar
written for cgg and vendored in `crates/cgg-lang/vendor/sqlproc`
(`grammar.js`, generated `parser.c`, `PROVENANCE.md`; compiled in
`crates/cgg-lang/build.rs`, bound as `tree_sitter_sqlproc`, sql.rs:35).
The grammar yields only tokens (comments, strings, quoted identifiers,
numbers, words, punctuation); the plugin finds definitions and calls in
that token stream (`extract_tokens`, sql.rs:376). One reader serves Db2
SQL PL, PL/pgSQL, T-SQL and MySQL (PROVENANCE.md). Embedded SQL in C/C++
hosts is handled by `crates/cgg-lang/src/embedded_sql.rs` (221 lines) and
`ffi::link_embedded_sql`. SQL arrived in 0.15.0 (CHANGELOG.md:197-208).

Fixtures for this document are in
`target/scratch/matrix-audit/fx-apex-sql/`:

- `sql1/`: Db2 (`db2/procs.db2`), T-SQL (`tsql/procs.sql`), PL/pgSQL
  (`pg/funcs.sql`), MySQL (`my/p.sql`), a deploy script
  (`deploy/post.sql`) and embedded-SQL hosts (`app/client.sqc`,
  `app/pg.pgc`);
- `sql2/`: case, schemas, overloads, comments and strings, a broken
  `.sqlsp`;
- `sql3/`: tSQLt-style test procedures;
- `sql4/`: `ADMIN_CMD` forms;
- `sh.py`: the dump script used for every output quoted below.

## 01. Detection & parsing

- **Extensions**: `.sql`, `.db2`, `.sqlsp` (sql.rs:47-49). Fixture
  `sql1`: `extension:.sql`, `extension:.db2`; `sql2`: `extension:.sqlsp`.
- **Embedded-SQL hosts** (`.sqc`, `.sqC`, `.sqx`, `.pgc`) are C or C++
  files (`embedded_sql.rs:26`), not SQL; `sql1/app/client.sqc` is
  `language: c`.
- **Parse status**: the token grammar accepts any input; an unbalanced
  body (`sql2/c.sqlsp`, `CALL nope(;`) is still `parse_status: ok`.
- **Shebangs, file names**: none.
- **Signals**: the plugin declares none (no `signals` override); the
  dead-code capability row (fixture `sql1`) is class `analyzable`,
  visibility `full`, attributes `full`, value references `none`,
  dispatch `none`, exports `none`, test tagging `none`, max confidence
  `high`. `ExtractCtx` is ignored (`_ctx`, sql.rs:55).
- **Size**: a large script is parsed in full, about 1 s per 10 MB, with
  no SQL-specific cap (CHANGELOG.md:418-419). Not fuzzed
  (CHANGELOG.md:414).

## 02. Callables extracted

`definition` (sql.rs:667-778) reads `CREATE [OR REPLACE | OR ALTER]` or
`ALTER`, an optional MySQL `DEFINER = …`, then `PROCEDURE`, `PROC`,
`FUNCTION` or `TRIGGER`. Every definition is a `function`.

- **Names** keep the schema as written: `dbo.Recalc`, `Sales.Audit_Log`,
  `MEDIAN_SAL`, `add1` (fixture `sql1`). Bracketed names lose their
  brackets: `MyTests.[test adds one]` is `MyTests.test adds one`
  (`sql3`).
- **Bodies** (`block_end`, sql.rs:801): a balanced `BEGIN … END`
  (`END IF`/`END LOOP`/`CASE … END` skipped), a PL/pgSQL dollar-quoted
  body (`$$` and `$body$`), the Db2 `@` terminator, a `GO` line, or the
  next `CREATE`/`ALTER` at a statement start. Fixture spans:
  `dbo.Recalc` L1-12, `MEDIAN_SAL` L1-11, `add1` L1-7, `my_proc` L2-5
  (MySQL `DELIMITER //`).
- **Triggers** carry the attribute `trigger` (sql.rs:757): `trg_log`,
  `t`, `t2`.
- **Overloads**: two `CREATE FUNCTION dbo.Over` are two callables
  (`sql2`).
- **Commented-out definitions** are ignored
  (`-- CREATE PROCEDURE commented_out` in `sql2`).
- **Visibility** is recorded `public` (sql.rs:771); parameters are
  recorded uppercased (`parameters`, sql.rs:833).
- **Inline tests**: `db2_nested_procedures_and_calls`,
  `dynamic_sql_built_from_a_parameter` (sql.rs:1005),
  `tsql_procedures_exec_and_batches` (sql.rs:1038),
  `plpgsql_dollar_bodies` (sql.rs:1074).

## 03. Call-site forms

| form | example (fixture) | result |
| --- | --- | --- |
| `CALL p(…)` | `CALL helper_p(1)` (`sql1/db2`) | `MEDIAN_SAL -> HELPER_P` high (case folded in-file) |
| `EXEC p` | `EXEC dbo.audit_log @Region` | `dbo.Audit_Log` high |
| `EXEC @rc = p` | `EXEC @rc = Sales.Audit_Log` | `Sales.Audit_Log` high |
| `PERFORM f(…)` | `PERFORM log_it(x)` (`sql1/pg`) | `add1 -> log_it` high |
| `f(…)` in an expression | `SELECT dbo.fn_twice(2)` | `dbo.fn_twice` high |
| MySQL `CALL` | `CALL my_other(a)` | `my_proc -> my_other` high |
| trigger action | `EXECUTE PROCEDURE add1()` | no edge; external records named `PROCEDURE` / `FUNCTION` |
| call to an overloaded function | `SELECT dbo.Over(1)` (`sql2`) | no edge and no audit record |
| call in a comment or string | `/* EXEC hidden_call; */`, `'EXEC in_string'` | nothing recorded |
| top-level script statement | `EXEC dbo.Recalc N'EU'` (`deploy/post.sql`) | external bucket; `--module-scope-calls`: `<module>:deploy/post.sql -> dbo.Recalc` high |

- `f(` is not a call after a keyword, a type, or a table context
  (`NOT_CALLEES` sql.rs:143, `TABLE_CONTEXT` sql.rs:344; e.g.
  `INSERT INTO dbo.Log (Region)` gives no record).
- A schema qualifier becomes the receiver hint (`recv=dbo` on the
  external `Recalc` record).
- `EXEC` of a variable, a string, `sp_executesql`, `EXECUTE IMMEDIATE`
  and `PREPARE … FROM` are not calls; they mark the body (§15).

## 04. Imports & module resolution

- SQL has no imports; a procedure names another by schema. Same-file
  calls bind intra-file, ignoring case (`EXEC dbo.audit_log` →
  `dbo.Audit_Log` high).
- **Case settling** (`settle_case`, sql.rs:570, run in
  `crates/cgg/src/lib.rs:923`): a call whose name matches exactly one
  definition spelling of the run ignoring case is rewritten to it.
  `EXEC dbo.target_proc` in `sql2/a.sql` → `dbo.TARGET_PROC` in `b.sql`,
  medium.
- **Cross-file bare names do not bind**: `EXEC Target_Proc` (`sql2`),
  `CALL MEDIAN_SAL(?)` from `deploy/post.sql` and `twice(x)` from
  `pg/funcs.sql` to the Db2 file all stay unresolved,
  `candidates-in-other-files`, even with one candidate.
- **Schema is not checked across files**: `EXEC other.Shared` binds both
  `one.Shared` and `two.Shared` at medium (`sql2`).
- The integration test `procedures_link_across_files_and_scripts`
  (`crates/cgg/tests/sql.rs:51`) covers a qualified cross-file call
  (`Sales.Recalc → Sales.Audit_Log`) and the `--module-scope-calls`
  script call.
- `--externals`: N/A by design (`crates/cgg/tests/externals.rs:58-61`).
- Scoped imports (0.16.1): not applicable; `SCOPED_IMPORTS_NA` in
  `crates/cgg/tests/scoped_imports.rs` gives "SQL has no import
  mechanism".

## 05. Type inference & receiver typing

n/a: procedures are not methods and the receiver is only a schema.

## 06. Inheritance, dispatch & overloading

- No inheritance or dispatch (capability `dispatch: none`).
- Overloaded functions (same qualified name, different parameter lists)
  are both extracted, but a call to them is dropped silently (§03).

## 07. Scoping & shadowing

- No locals table (`locals.rs` has no SQL arm). `@`, `$` and `#`
  prefixed names are never callees, so T-SQL variables and temp tables
  do not produce calls.

## 08. Macros, preprocessor & codegen

n/a. Client-side templating (`sqlcmd` `:r`, `$(var)`) is not read ❔.

## 09. FFI & cross-language links

Embedded SQL (`embedded_sql.rs`, `ffi::link_embedded_sql`
ffi.rs:382), fixture `sql1/app`:

- `EXEC SQL CALL median_sal(:m);` in `run_median` →
  `run_median -> MEDIAN_SAL` high, `ffi-linker`,
  `Via::Ffi("embedded-sql")`; names compared ignoring case.
- `EXEC SQL CALL add1(1)` in a `.pgc` file → `pgmain -> add1` high.
- `EXEC SQL CALL SYSPROC.ADMIN_CMD('x')` binds nothing: `SYSPROC`,
  `SYSIBM`, `SYSFUN`, `SYSTOOLS` and `SYS` are skipped (ffi.rs:414-417).
- `PREPARE`/`EXECUTE IMMEDIATE` put `dynamic-sql` on the host function
  (`run_dyn`, `pgmain`; `embedded_sql.rs:189-191`).
- A written schema narrows to procedures qualified by it; copies in
  several directories narrow to the nearest and are never high; over
  `--fanout-cap` nothing binds (ffi.rs:423-463).
- Integration test: `embedded_sql_hosts_call_procedures`
  (`crates/cgg/tests/sql.rs:106`).
- Calls from application code (JDBC strings, ORM `callproc`) to SQL
  procedures are not linked.

## 10. Frameworks & entry points

- No SQL rules in `rules.rs`; `root_rules_active` is empty for SQL in
  `sql1` and `sql3`.
- Triggers carry `trigger` but are not entries or roots: `trg_log`, `t`
  and `t2` are dead-code findings (§12).
- Benchmark: `sql-tsqlt` (`scripts/benchmark.sh:67`).

## 11. Test harness entries

- No tSQLt rule. In `sql3`, `MyTests.test_two` is not reported dead (the
  generic `test_*` name rule), while `MyTests.[test adds one]` (tSQLt's
  usual spelling, with a space) and `MyTests.SetUp` are findings.
- No `test_role`; capability `test_tagging: none`.

## 12. Dead-code analysis

Fixture `sql1` with `--dead-code --dead-code-format json`:

- **Findings**: `my_proc`, `t`, `t2`, `dbo.Unused`, `trg_log`, `twice`
  (SQL), plus the C hosts `run_median`, `run_dyn`, `pgmain`; all medium.
- **No roots**: SQL has no root rule, so everything reached only from
  those findings is withheld as `reachable-only-from-dead-code`
  (`no-roots-found`, 9 withheld).
- `twice` carries `name-matches-unresolved-site` because the bare
  cross-file call did not bind (§04).
- Unreachable-code regions are not computed for SQL ❔.

## 13. Builtins & stdlib tables

- `crates/cgg-core/src/stdlib/sql.txt` (302 lines, loaded at
  `stdlib.rs:1012`); names are compared uppercased (`call`, sql.rs:624-650).
- Fixture `sql1` stdlib bucket: `ABS`, `ADMIN_CMD`, `UPPER`,
  `XP_CMDSHELL`, `LEN`, `GETDATE`, `SP_RENAME`.
- A system-schema qualifier (`sys.`, `dbo.`, `SYSPROC.`, `pg_catalog.`,
  … `SYSTEM_SCHEMAS`, sql.rs:610-622) is dropped from a builtin, so
  `sys.sp_rename` reads as `SP_RENAME`.
- `tSQLt.AssertEquals` and other library procedures are external.

## 14. Confidence & certainty

- **high**: same-file calls (case folded), a top-level call under
  `--module-scope-calls` to one in-file-or-run candidate, single-target
  embedded-SQL links.
- **medium**: case-settled cross-file calls (`dbo.TARGET_PROC`), schema
  mismatches binding several copies (`one.Shared`, `two.Shared`),
  embedded-SQL copies.
- **`uncertain`** (0.17.0): a `medium` edge in `-t json` carries a cause;
  for SQL `name-only` (the case-settled `dbo.TARGET_PROC`; an
  embedded-SQL call narrowed to the nearest of two `P1` copies,
  `docs-fx/c/sql/emb`) and `candidates` (`one.Shared`, `two.Shared`);
  0.17.0 re-run of `sql2`.

## 15. Dynamic use & reflection

Body attributes (fixture `sql1`, `sql4`):

- `dynamic-sql`: `EXEC sp_executesql @sql` (`dbo.Recalc`), PL/pgSQL
  `EXECUTE 'SELECT ' || x` (`add1`), `PREPARE s1 FROM s` (`HELPER_P`).
- `dynamic-sql:parameter`: the statement variable is built from a
  parameter (`dbo.Recalc`, `HELPER_P`; `built_from_parameter`,
  sql.rs:881).
- `shell-command`: `EXEC xp_cmdshell` (`dbo.Recalc`, sql.rs:480).
- `admin-command`: set for `SET r = SYSPROC.ADMIN_CMD('x')` (`P2`), but
  **not** for `CALL SYSPROC.ADMIN_CMD(…)` (`P1`, and `MEDIAN_SAL` in
  `sql1`): only the `f(…)` path sets it (sql.rs:537-543).
- These are attributes only; they screen no dead-code finding.

## 16. Known gaps & limitations

1. Bare cross-file calls never bind, even to a single candidate (§04).
2. A written schema is not checked across files; a mismatched schema
   binds every same-named procedure at medium (§04).
3. Calls to overloaded functions are dropped with no audit record (§03).
4. Trigger actions (`EXECUTE PROCEDURE|FUNCTION f()`) give no edge and a
   spurious external record named `PROCEDURE`/`FUNCTION` (§03).
5. Triggers and procedures are not roots; dead-code findings are mostly
   withheld for lack of roots (§10, §12).
6. No tSQLt rule; bracketed test names with spaces are not test roots
   (§11).
7. `CALL SYSPROC.ADMIN_CMD` does not mark `admin-command` (§15).
8. Calls from application code (JDBC, ORMs) are not linked; only
   embedded-SQL `EXEC SQL CALL` is (§09).
9. Not fuzzed; no size cap for large scripts (§01).

## Summary scorecard

| section | support | note |
| --- | --- | --- |
| 01. Detection & parsing | full | `.sql`/`.db2`/`.sqlsp`; token grammar never fails |
| 02. Callables extracted | full | procedures, functions, triggers in four dialects; schema kept |
| 03. Call-site forms | partial | `CALL`/`EXEC`/`PERFORM`/`f()`; trigger actions and overloaded calls lost |
| 04. Imports & module resolution | minimal | in-file and case-settled qualified calls; bare cross-file calls unresolved; schema unchecked |
| 05. Type inference & receiver typing | n/a | no receivers |
| 06. Inheritance, dispatch & overloading | none | overloads extracted but calls to them dropped |
| 07. Scoping & shadowing | n/a | variables are sigiled and never callees |
| 08. Macros, preprocessor & codegen | n/a | none read |
| 09. FFI & cross-language links | partial | embedded SQL hosts only |
| 10. Frameworks & entry points | none | no rules; triggers not entries |
| 11. Test harness entries | none | only the generic `test_*` name rule |
| 12. Dead-code analysis | minimal | analyzable but no roots; most findings withheld |
| 13. Builtins & stdlib tables | full | 302-name table, system schemas dropped |
| 14. Confidence & certainty | partial | high in-file; schema-mismatch copies at medium |
| 15. Dynamic use & reflection | partial | `dynamic-sql`, `:parameter`, `shell-command`; `admin-command` only on the `f()` form |
| 16. Known gaps & limitations | n/a | see list |
