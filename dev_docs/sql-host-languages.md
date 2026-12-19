# SQL from host languages: survey and plan

Status: survey and proposal, nothing implemented (2026-12-19). Tracked
in BACKLOG.md under *SQL from host languages*.

## What cgg has today

- **SQL files** (`.sql`, `.db2`, `.sqlsp`): `plugins/sql.rs` over the
  vendored token grammar `vendor/sqlproc`. Procedures, functions and
  triggers are callables; `CALL`, `EXEC[UTE]`, `PERFORM` and `f(…)` are
  calls; dynamic SQL is the `dynamic-sql` attribute (`dynamic-sql:parameter`
  when built from a parameter).
- **Embedded SQL in C/C++ only** (`.sqc`, `.pgc`, `.sqC`, `.sqx`):
  `cgg_lang::embedded_sql` reads `EXEC SQL CALL p` as a `sql-call` view ref,
  and `cgg_resolve::ffi::link_embedded_sql` binds it to the in-tree SQL
  procedure `p` (`Via::Ffi("embedded-sql")`).
- **No SQL text in ordinary host code is read.** `cursor.execute("CALL p()")`
  in Python, `prepareCall("{call p(?)}")` in Java or `CommandType.StoredProcedure`
  in C# reach no SQL procedure, and a query built by concatenation carries
  no `dynamic-sql` marker. `--externals` names the library call (sqlite3,
  psycopg2, …) but nothing about the statement.

The pieces to reuse: the `sql-call` view ref and its linker (today gated
to `c`/`cpp`), the `dynamic-sql` attribute, the SQL plugin's statement
reader, and the `PROCESS_SPAWN_APIS`/`PROCESS_PROGRAM_ARGS` pattern
(a table of `(language, callee, argument)` read by one generic walk under
`cgg_lang::externals`).

## Survey: where SQL text enters, per language

Ranked by ecosystem prominence from general knowledge, **not measured**;
step 1 of the plan measures which of these the corpus actually uses.
"Arg" is the argument holding the SQL text (0-based). **Bold** marks forms
that reach a stored procedure directly.

### Python

| Library | Entry points | SQL text |
| --- | --- | --- |
| sqlite3 (stdlib) | `conn.execute/executemany/executescript`, `cursor.execute…` | arg 0 |
| DB-API drivers: psycopg2/psycopg, pymysql, MySQLdb, mysql-connector, oracledb, pyodbc, duckdb | `cursor.execute/executemany`, **`cursor.callproc("p")`**, psycopg `sql.SQL("…")` | arg 0 |
| asyncpg, aiosqlite, aiomysql, aiopg | `conn.execute/fetch/fetchrow/fetchval/executemany` | arg 0 |
| SQLAlchemy | `text("…")`, `conn.exec_driver_sql("…")`, 1.x `engine.execute("…")` | arg 0 |
| Django | `Model.objects.raw("…")`, `connection.cursor().execute`, `RawSQL("…")`, `.extra(where=[…])` | arg 0 |
| pandas | `read_sql`, `read_sql_query` | arg 0 |
| PySpark | `spark.sql("…")` | arg 0 |
| Peewee, records, encode/databases | `execute_sql`, `db.query`, `database.fetch_all(query=)` | arg 0 / `query=` |

### JavaScript / TypeScript

| Library | Entry points | SQL text |
| --- | --- | --- |
| pg (node-postgres) | `client.query` / `pool.query` | arg 0, or `{ text }` |
| mysql, mysql2 | `connection.query`, `execute` | arg 0 or `{ sql }` |
| better-sqlite3, sqlite3, `node:sqlite` | `db.prepare/exec`, `db.run/all/get/each` | arg 0 |
| Knex | `knex.raw`, `whereRaw`/`selectRaw`/`orderByRaw` | arg 0 |
| Sequelize | `sequelize.query` | arg 0 |
| TypeORM | `dataSource.query`, `manager.query`, query-builder `where("…")` | arg 0 |
| Prisma | `` $queryRaw`…` ``, `` $executeRaw`…` ``, `$queryRawUnsafe(s)`, `$executeRawUnsafe(s)` | tagged template / arg 0 |
| postgres.js, Drizzle, Kysely, Slonik | `` sql`…` `` tagged templates; `sql.unsafe(s)` | template / arg 0 |
| mssql | `request.query`, **`request.execute("p")`** | arg 0 |

### Java (Kotlin, Scala and Groovy share the JVM rows)

| Library | Entry points | SQL text |
| --- | --- | --- |
| JDBC (`java.sql`) | `Statement.execute/executeQuery/executeUpdate/addBatch`, `prepareStatement`, **`prepareCall("{call p(?)}")`** | arg 0 |
| Spring JDBC | `JdbcTemplate.query/queryForObject/queryForList/update/execute/batchUpdate`, `NamedParameterJdbcTemplate`, `JdbcClient.sql`, **`SimpleJdbcCall.withProcedureName("p")`** | arg 0 |
| JPA / Hibernate | `createNativeQuery`, `@Query(nativeQuery = true)`, `@NamedNativeQuery`, **`createStoredProcedureQuery("p")`, `@NamedStoredProcedureQuery`, Spring Data `@Procedure("p")`** | arg 0 / annotation |
| MyBatis | `@Select/@Insert/@Update/@Delete("…")`, mapper XML `<select>` bodies | annotation / XML |
| jOOQ | `ctx.fetch("…")`, `ctx.execute("…")`, `DSL.sql/field/condition("…")` | arg 0 |
| JDBI | `handle.createQuery/createUpdate("…")`, `@SqlQuery/@SqlUpdate`, **`createCall`** | arg 0 / annotation |
| R2DBC, Vert.x SQL client | `createStatement`, `DatabaseClient.sql`, `client.query/preparedQuery` | arg 0 |
| Android | `SQLiteDatabase.rawQuery/execSQL`, Room `@Query("…")` | arg 0 / annotation |

- **Kotlin** adds Exposed `exec("…")` and SQLDelight `.sq` files (SQL files
  whose labelled statements become generated Kotlin functions).
- **Scala** adds doobie, Slick, ScalikeJDBC and Skunk `sql"…"`/`sqlu"…"`/`fr"…"`
  interpolators, Anorm `SQL("…")`, Quill `infix"…"`, Spark `spark.sql`.
- **Groovy** adds `groovy.sql.Sql`: `execute/rows/eachRow/firstRow/executeUpdate`
  and **`call("{call p(?)}")`**, with GString SQL.

### C# / F#

| Library | Entry points | SQL text |
| --- | --- | --- |
| ADO.NET (SqlClient, Npgsql, MySqlConnector, Microsoft.Data.Sqlite, Oracle) | `new SqlCommand("…", conn)`, `cmd.CommandText = "…"`, **`CommandType.StoredProcedure`** | ctor arg 0 / property |
| Dapper | `Query/QueryAsync/QueryFirst/Execute/ExecuteScalar`, **`commandType: CommandType.StoredProcedure`** | arg 0 (extension `this` skipped) |
| EF Core | `FromSqlRaw`, `FromSqlInterpolated`, `FromSql`, `ExecuteSqlRaw`, `ExecuteSqlInterpolated`, `Database.SqlQuery<T>` | arg 0 / interpolated |
| EF6, NHibernate, PetaPoco/NPoco, SqlKata | `Database.SqlQuery`, `ExecuteSqlCommand`, `CreateSQLQuery`, `db.Query<T>("…")`, `Raw` | arg 0 |

- **F#** adds FSharp.Data.SqlClient `SqlCommandProvider<"…">` (SQL as a
  type argument), Npgsql.FSharp `Sql.query "…"`, SQLProvider and Donald.

### Go

| Library | Entry points | SQL text |
| --- | --- | --- |
| database/sql | `Query/QueryRow/Exec/Prepare`, `…Context` variants | arg 0, `ctx` first in Context |
| sqlx | `Select/Get/Queryx/NamedExec/MustExec` | arg 0 or 1 |
| pgx / pgxpool | `Query/QueryRow/Exec(ctx, sql)` | arg 1 |
| GORM, bun | `db.Raw`, `db.Exec`, `Where("…")`, `NewRaw` | arg 0 |
| squirrel, goqu | `sq.Expr("…")`, `goqu.L("…")` | arg 0 |
| sqlc | `query.sql` files with `-- name: X :one` (generated Go `X`) | SQL file |

### Rust

| Library | Entry points | SQL text |
| --- | --- | --- |
| sqlx | `query!`, `query_as!`, `query_scalar!` macros; `query`, `query_as` | macro / arg 0 |
| diesel | `sql_query`, `dsl::sql::<T>` | arg 0 |
| rusqlite, duckdb-rs | `execute`, `prepare`, `query_row`, `execute_batch` | arg 0 |
| tokio-postgres / postgres | `query/query_one/execute/prepare/batch_execute` | arg 0 |
| sea-orm | `Statement::from_string`, `from_sql_and_values` | arg 1 |
| mysql, mysql_async, tiberius | `query_drop/exec/query`, `Query::new` | arg 0 |

### Ruby

| Library | Entry points | SQL text |
| --- | --- | --- |
| ActiveRecord | `find_by_sql`, `connection.execute/select_all/exec_query`, `where("…")`, `Arel.sql` | arg 0 |
| pg gem | `conn.exec/exec_params/query/prepare` | arg 0 (prepare arg 1) |
| mysql2 | `client.query` | arg 0 |
| sqlite3 gem | `db.execute/execute_batch/query` | arg 0 |
| Sequel | `DB["…"]`, `DB.run`, `fetch`, `Sequel.lit` | arg 0 |

### PHP

| Library | Entry points | SQL text |
| --- | --- | --- |
| PDO | `$pdo->query/exec/prepare` | arg 0 |
| mysqli | `mysqli_query($l, $sql)`, `$m->query/prepare/multi_query` | arg 1 / arg 0 |
| Laravel | `DB::select/insert/update/delete/statement/unprepared`, `DB::raw`, `whereRaw/selectRaw` | arg 0 |
| Doctrine | DBAL `executeQuery/executeStatement/fetchAllAssociative`, ORM `createNativeQuery` | arg 0 |
| WordPress | `$wpdb->query/get_results/get_var/get_row/prepare` | arg 0 |
| pgsql, SQLite3, CodeIgniter, Yii, Drupal | `pg_query`, `SQLite3::query/exec`, `$this->db->query`, `createCommand`, `$database->query` | arg 0/1 |

### C, C++, Objective-C

| Library | Entry points | SQL text |
| --- | --- | --- |
| SQLite C API | `sqlite3_exec(db, sql, …)`, `sqlite3_prepare_v2/v3` | arg 1 |
| libpq | `PQexec`, `PQexecParams`, `PQprepare(conn, name, sql, …)` | arg 1 / arg 2 |
| MySQL C API | `mysql_query`, `mysql_real_query`, `mysql_stmt_prepare` | arg 1 |
| ODBC | `SQLExecDirect`, `SQLPrepare` | arg 1 |
| Embedded SQL | `EXEC SQL …` (already read, C/C++) | statement |
| C++: Qt SQL, libpqxx, SOCI, SQLiteCpp | `QSqlQuery("…")`, `q.exec/prepare`, `txn.exec/exec_params`, `sql << "…"`, `SQLite::Statement(db, "…")` | ctor / arg 0 |
| Objective-C: FMDB | `[db executeQuery:@"…"]`, `executeUpdate:` | first keyword arg |

### Swift, Dart

| Language | Library | Entry points |
| --- | --- | --- |
| Swift | SQLite C API, GRDB, SQLite.swift, FMDB, PostgresNIO, Vapor SQLKit | `sqlite3_prepare_v2`, `db.execute(sql:)`, `Row.fetchAll(db, sql:)`, `db.run/prepare`, `conn.query("…")`, `SQLDatabase.raw` |
| Dart | sqflite, drift, sqlite3, postgres, mysql1 | `rawQuery/rawInsert/rawUpdate/rawDelete/execute`, `customSelect` and `.drift` files, `db.execute/select`, `conn.execute(Sql.named("…"))`, `conn.query` |

### Functional and scripting languages

| Language | Libraries and entry points |
| --- | --- |
| Elixir | Ecto `Repo.query/query!`, `Ecto.Adapters.SQL.query`, `fragment("…")`; Postgrex `query/3`; MyXQL; Exqlite |
| Erlang | epgsql `squery/equery`; mysql-otp `mysql:query`; `odbc:sql_query/param_query`; esqlite |
| Haskell | postgresql-simple, sqlite-simple, mysql-simple `query/execute conn "…"` and `[sql\|…\|]`; persistent `rawSql/rawExecute`; hasql statement quasi-quotes |
| OCaml | Caqti requests (`"…"` after `->.`/`->!`/`->*`); ppx_rapper `{sql\|…\|sql}`; `Sqlite3.exec/prepare`; postgresql-ocaml `conn#exec` |
| Clojure | next.jdbc `execute!/execute-one!/plan` with `["…" args]`; clojure.java.jdbc `query/execute!`; HugSQL and YeSQL `.sql` files (`-- :name f`); Korma `exec-raw` |
| R | DBI `dbGetQuery/dbExecute/dbSendQuery/dbSendStatement`; RODBC `sqlQuery`; sqldf; dbplyr `sql("…")`; `glue_sql` |
| Julia | `DBInterface.execute(db, "…")` (SQLite.jl, LibPQ.jl, MySQL.jl, ODBC.jl, DuckDB.jl); `LibPQ.execute` |
| Lua | LuaSQL `conn:execute`; lsqlite3 `db:exec/prepare/nrows/rows/urows`; OpenResty lua-resty-mysql and pgmoon `:query`; Lapis `db.query` |
| Perl | DBI `$dbh->do/prepare/selectall_arrayref/selectrow_array/selectcol_arrayref`; Mojo::Pg/Mojo::SQLite `$db->query`; DBIx::Class literal SQL `\[…]` |
| PowerShell | `Invoke-Sqlcmd -Query`/`-InputFile`; dbatools `Invoke-DbaQuery`; PSSQLite `Invoke-SqliteQuery`; .NET `SqlCommand` |
| Bash | CLI clients via the spawn tables: `psql -c`/`-f`, `mysql -e`, `sqlite3 db "…"`, `sqlcmd -Q`, `bq query` |
| Zig | zig-sqlite `db.exec/prepare` (comptime strings) |

N/A: Apex (SOQL/SOSL is not SQL; `[SELECT …]` and `Database.query` would
need their own reader), the hardware, build, interface and markup
languages, and Fortran, Nix, Starlark, CMake, Solidity, QL and Lean
(no SQL client in practice).

## Requirement (user, 2026-12-19)

Identify and label as calls to a SQL database every call that sends SQL
to one, SQLite included. The label goes on the call itself, not only on
an in-tree procedure it reaches.

## Plan: getting the SQL grammar onto these strings

The idea is one table and one generic walk, as `--externals` does for
process spawns, feeding the SQL reader cgg already has. It is gated so
that `execute("x")` on an unrelated object never counts.

1. **Measure first.** Count, per language, which rows above appear in the
   corpus (an import or include of the library, then the entry points).
   This ranks the rows by real use and picks the test repos (changed code
   paths only). The release corpus already holds `sql-db2samples` and
   `sql-tsqlt` for the procedure side.
2. **Table.** Add `SQL_TEXT_APIS` to `cgg_core::stdlib`:
   `(language, library evidence, callee, where the text is)`, with
   positions, keywords (`sql:`, `query=`), constructor arguments, property
   assignments (`CommandText`), annotations (`@Query`, `@Select`,
   `@SqlQuery`), tagged templates and interpolators (`` sql`…` ``,
   `sql"…"`), macros (`query!`) and quasi-quotes (`[sql|…|]`). A row counts
   only where the file imports or includes its library, or the receiver is
   typed to it (the `--externals` receiver evidence).
3. **Extraction.** One walk in `cgg_lang` (beside `externals::spawn`)
   reads the text at each matching site:
   - a literal, or a concatenation of literals and same-file constants,
     is SQL text;
   - interpolation holes become `?`, with offsets mapped back to the
     host file;
   - anything computed is recorded as dynamic.

   A literal counts only when its first word is a SQL statement keyword
   (`SELECT`, `WITH`, `INSERT`, `UPDATE`, `DELETE`, `MERGE`, `CALL`, `EXEC`,
   `CREATE`, …) or the row is a stored-procedure form.
4. **Parse.** Refactor `plugins/sql.rs` so its statement reader runs on a
   text slice, returning the calls it sees (`CALL p`, `EXEC p`, JDBC
   `{call p(?)}`, user functions in `SELECT f(x)`), with the schema
   qualifier. The same token grammar, run on the SQL text alone.
5. **The database label.** Every site that passes SQL text to a database
   API is a call to a SQL database: a new `--externals` kind `sql`,
   beside `process` and `native`. Its exit node is named by library and
   statement, `sql::<library>::<verb>` (`sql::sqlite3::SELECT`,
   `sql::psycopg2::CALL`, `sql::<dynamic>` when the text is built at run
   time). The site record carries the statement verbs, the procedures it
   calls and whether the text is dynamic. Under the default flags the
   graph is unchanged and the host function carries the label as an
   attribute (`sql-call:<library>`), so dead-code and the Python and Node
   modules see it without `--externals`.
6. **Edges and attributes.** Each call becomes a `sql-call` view ref on
   the host function, and `link_embedded_sql` drops its `c`/`cpp` gate. The
   host function then reaches the in-tree SQL procedure or function
   (`Via::Ffi("embedded-sql")`, `medium` across copies, system schemas and
   `stdlib/sql.txt` builtins never). Procedure-name forms (`callproc("p")`,
   `prepareCall`, `CommandType.StoredProcedure`, `@Procedure`,
   `SimpleJdbcCall`, `request.execute`) make the same ref without parsing.
   Computed SQL text puts `dynamic-sql` on the host function
   (`dynamic-sql:parameter` when it comes from a parameter), as SQL
   procedures and C embedded SQL already do.
7. **SQL query files** (a later step): SQLDelight `.sq`, drift `.drift`,
   sqlc `query.sql`, HugSQL/YeSQL `-- :name`, MyBatis mapper XML. Each
   labelled statement is a callable, linked to the host function generated
   or bound from it, the way descriptor languages link to their
   implementations.
8. **Consumers.**
   - `--externals` can add the statement verb to a site (`psycopg2 ·
     execute · CALL`).
   - cgg-taint-trace can take its SQL sink selectors from the same table,
     instead of a hand-written regex.
   - Table read/write edges (writer → reader of one table, like
     `--shared-state-edges`) are possible later as an opt-in. They are not
     part of this.

**Default-graph effect:** the `sql-call:<library>` attribute on host
functions, new edges only where a host function names an in-tree SQL
procedure or function, and `dynamic-sql` attributes. A repo with no
in-tree SQL code gets attributes only.

**Cost:** the walk visits only calls whose callee matches a table row in a
file importing the library, and parses only those literals.

**Version:** a new parsing method (SQL read out of host-language
strings), so a minor release (0.20.0) under the versioning policy.

**Order:**

- Python, JS/TS, Java/Kotlin, C#, Go and PHP first;
- then Ruby, Rust, C/C++/ObjC, Scala, Groovy, Swift and Dart;
- then the rest of the survey.

Every language gets a row or an N/A reason, per the all-languages rule.
