# SQL from host languages: survey and plan

Status: shipped in 0.20.0 (2026-12-20). Every host language the survey
gives SQL clients has rows (Python, JavaScript, TypeScript, Java, Kotlin,
Scala, Groovy, C#, F#, Go, PHP, Ruby, Rust, C, C++, Objective-C, Swift,
Dart, Elixir, Erlang, Haskell, OCaml, Clojure, R, Julia, Lua, Perl,
PowerShell, Bash, Zig), C/C++ embedded SQL is labelled
`sql-call:embedded-sql`, and the other languages are in `SQL_NA` with a
reason (`SQL_PENDING` is empty). The default graph carries the labels and
the `host-sql` edges; `--externals` adds the `sql` kind. Deferred to later
releases (BACKLOG.md, *SQL from host languages*): SQL query files and
table read/write edges. cgg-taint-trace takes its SQL sinks from the table
since 0.20.1 (`--sink sql`, `--sink sql:write,schema`; see item 8 under
the design). See
[Implementation](#implementation-wave-1-0200) for how it is built and how
a language is added, and [Follow-ups](#follow-ups) for the known gaps.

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

**Status (0.20.0, JVM wave):** implemented for Java, Kotlin, Scala and
Groovy (`cgg_core::stdlib::sql_text::jvm`, reader
`cgg_lang::sql_text::jvm`). Every row applies to all four languages.
Rows: JDBC, Spring JDBC (+ `JdbcClient`, R2DBC `DatabaseClient`,
`SimpleJdbcCall`), Spring Data JPA (`@Query` only with
`nativeQuery = true`, `@Procedure`), Spring Data JDBC/R2DBC `@Query`,
JPA/Hibernate (`createNativeQuery`, `createSQLQuery`,
`createStoredProcedureQuery`, `@NamedNativeQuery`,
`@NamedStoredProcedureQuery`, `@SQLInsert/@SQLUpdate/@SQLDelete`),
MyBatis annotations, JDBI (calls and `@SqlQuery`/`@SqlUpdate`/…), jOOQ
(plain-SQL calls, `DSL.sql/field/condition/table` fragments), Android
`SQLiteDatabase`, Room `@Query`, raw R2DBC, the Vert.x SQL client, Spark
`sql`, Exposed `exec`, doobie/Slick/ScalikeJDBC/Skunk/Anorm/Quill
interpolators (holes bound; Slick `#$x` splices, so dynamic), Anorm and
ScalikeJDBC `SQL("…")`, and `groovy.sql.Sql` (a GString literal's holes
are bound parameters, not dynamic). An annotation labels the declaration
it sits on. Names that other objects share (`query`, `update`,
`execute`, jOOQ `fetch`) take computed text only through a receiver
named like a `JdbcTemplate` or `Statement`; otherwise only literal SQL.
A member constant (`Sql.FIND_ALL`) is fixed text, not dynamic. A member row called through a class name
(GORM `Book.executeQuery("…")`, HQL) is not labelled, and an argument
declared with a type that holds no text (`PreparedStatementCreator psc`)
is not SQL text; `groovy.sql`'s `(Map, String)` overloads read the
second argument. A fragment (jOOQ `DSL.table/field/condition/sql`, and every
language's fragment rows) counts only with whitespace, an operator, a
hole or a SQL keyword in it: `DSL.table("locks")` is a name, not SQL. Java
parameters are read from the enclosing method or lambda (Java has no
locals table); Groovy command calls (`sql.execute q`) and Scala infix
calls (`st execute "…"`) are read like the parenthesised call since
0.20.2. Not read: MyBatis-Plus wrapper fragments, doobie `Query[A,B]("…")`/`Update`
constructors, Hibernate `@Formula`/`@Where`, and SQLDelight/MyBatis XML
query files (out of scope). Apex stays in `SQL_NA` (SOQL is not SQL).

### C# / F#

| Library | Entry points | SQL text |
| --- | --- | --- |
| ADO.NET (SqlClient, Npgsql, MySqlConnector, Microsoft.Data.Sqlite, Oracle) | `new SqlCommand("…", conn)`, `cmd.CommandText = "…"`, **`CommandType.StoredProcedure`** | ctor arg 0 / property |
| Dapper | `Query/QueryAsync/QueryFirst/Execute/ExecuteScalar`, **`commandType: CommandType.StoredProcedure`** | arg 0 (extension `this` skipped) |
| EF Core | `FromSqlRaw`, `FromSqlInterpolated`, `FromSql`, `ExecuteSqlRaw`, `ExecuteSqlInterpolated`, `Database.SqlQuery<T>` | arg 0 / interpolated |
| EF6, NHibernate, PetaPoco/NPoco, SqlKata | `Database.SqlQuery`, `ExecuteSqlCommand`, `CreateSQLQuery`, `db.Query<T>("…")`, `Raw` | arg 0 |

- **F#** adds FSharp.Data.SqlClient `SqlCommandProvider<"…">` (SQL as a
  type argument), Npgsql.FSharp `Sql.query "…"`, SQLProvider and Donald.

Status (0.20.0): every row above has rows, per ADO.NET provider (the
generic `ado.net` row, gated on `System.Data` or a `.CommandText` /
`CreateCommand()` marker, catches commands built from a `DbConnection`),
plus ClickHouse.Client. The command shapes are `Construct` (`new
XCommand("…", c)`, `new XDataAdapter(…)`, Dapper's `new
CommandDefinition(…)`, an initializer's `CommandText = …`) and
`Property` + `Assigned` (the last `cmd.CommandText = …` before an `Execute…` call on
the same receiver, `+=` appended, is that call's text; an assignment no
such call follows in its function is a site of its own). A bare name with
`CommandType.StoredProcedure` in the function, or Dapper's `commandType:`,
is the procedure form. EF Core `FromSqlInterpolated`/`ExecuteSqlInterpolated`
read their `FormattableString` with the holes as bound parameters (never
`dynamic-sql`); `FromSqlRaw`/`ExecuteSqlRaw` with holes are dynamic. F#
reads curried and piped applications (`conn |> Sql.query "…"`), a type
provider's static argument (also the `new P<"…">(c)` the grammar misreads
as a comparison) and `cmd.CommandText <- "…"`. SQLProvider has no SQL
text (it generates types from a schema): no row.

### Go

| Library | Entry points | SQL text |
| --- | --- | --- |
| database/sql | `Query/QueryRow/Exec/Prepare`, `…Context` variants | arg 0, `ctx` first in Context |
| sqlx | `Select/Get/Queryx/NamedExec/MustExec` | arg 0 or 1 |
| pgx / pgxpool | `Query/QueryRow/Exec(ctx, sql)` | arg 1 |
| GORM, bun | `db.Raw`, `db.Exec`, `Where("…")`, `NewRaw` | arg 0 |
| squirrel, goqu | `sq.Expr("…")`, `goqu.L("…")` | arg 0 |
| sqlc | `query.sql` files with `-- name: X :one` (generated Go `X`) | SQL file |

Status (0.20.0): database/sql, sqlx, pgx/pgxpool, GORM, bun, xorm,
beego ORM, squirrel and goqu have rows. A first argument that names a
context (`ctx`, `…Ctx`, `r.Context()`, `context.X()`) shifts the reading
by one, so one row covers `Query` and `QueryContext`. GORM/bun/xorm
`Where`/`Or`/`Not`/`Having`/`And` fragments count only when written as a
condition (a `?`, a comparison, or a SQL operator word) and `Join(s)`
only as a join (`db.Where(&User{…})`, `Joins("Company")` are ORM
builders). Text is followed through `+`, `+=`, `fmt.Sprintf` and package
`const`s. Files importing only `database/sql/driver` (ent's generated
queries) are not database/sql callers (`SQL_IMPORTS_NOT_THE_LIBRARY`).
A call run through a prepared statement (`stmt.Query(id)`, a receiver
named `…stmt`/`…Statement` or bound to a `Prepare…` call; PHP
`$stmt->executeStatement([…])` too) is no site: `Prepare` carries the
text. sqlc is SQL query files: out of scope.

### Rust

Status: rows in 0.20.0 (`stdlib/sql_text/native.rs`). Evidence: a `use` of the crate or a path through it written in the file (`sqlx::query!`). A one-argument rusqlite/duckdb `execute` or tokio-postgres `query`/`execute` is diesel's `RunQueryDsl` handed a connection and is not read. Macros read their first string literal; `format!`/`formatdoc!`/`indoc!`/`concat!` holes are computed.

| Library | Entry points | SQL text |
| --- | --- | --- |
| sqlx | `query!`, `query_as!`, `query_scalar!` macros; `query`, `query_as` | macro / arg 0 |
| diesel | `sql_query`, `dsl::sql::<T>` | arg 0 |
| rusqlite, duckdb-rs | `execute`, `prepare`, `query_row`, `execute_batch` | arg 0 |
| tokio-postgres / postgres | `query/query_one/execute/prepare/batch_execute` | arg 0 |
| sea-orm | `Statement::from_string`, `from_sql_and_values` | arg 1 |
| mysql, mysql_async, tiberius | `query_drop/exec/query`, `Query::new` | arg 0 |

### Ruby

Status: rows in 0.20.0. pg, mysql2, sqlite3 and Sequel need their `require`; ActiveRecord, which Rails loads without one, needs a `require` of `active_record`/`rails` or a marker in the file (`ActiveRecord`, `ApplicationRecord`, `find_by_sql`, `count_by_sql`), so a controller calling `Model.where("…")` without naming ActiveRecord is not read. A `where` fragment needs an operator or placeholder (`=`, `<`, `>`, `?`, `(`, `:`, `LIKE`, `IN`, `IS`, …); a hash argument is never SQL. Heredocs (`<<~SQL`), `#{}` holes, `%`/`format` and `.squish`/`.freeze` are read.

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

Status (0.20.0): every row above has rows, plus Doctrine Migrations
`addSql`. Built-in classes have no import, so PDO, mysqli, pgsql, SQLite3
and `$wpdb` are gated by markers (`new PDO(`, `PDO $x`, `$wpdb`, …); Yii
by `yii\db` or `Yii::$app->db` (never a bare `->createCommand(`, which
console frameworks also declare). Text is followed through `.`, `.=`,
`"…{$x}…"`, heredoc/nowdoc, `sprintf` and class constants; a parameter in
the text is `dynamic-sql:parameter` (PHP has no locals table, so the
enclosing function's parameter list is read). `$wpdb->prepare("…", $x)`
is read as its statement with bound placeholders (it is no site of
its own: it sends nothing), so
`$wpdb->query($wpdb->prepare(…))` is not dynamic.

### C, C++, Objective-C

Status: rows in 0.20.0, embedded SQL unchanged. Evidence: an `#include`/`#import` of the library's header, or a call of one of its distinctive functions written in the file (`sqlite3_exec`, `PQexec`, `mysql_query`, `SQLExecDirect`, which covers a file that gets the header through one of its own). Adjacent literals, casts, `#define` constants, `sqlite3_mprintf`/`sprintf`/`stringWithFormat:` holes and C++ `std::string`/`QString` wrappers are read. Qt SQL, libpqxx, SOCI and SQLiteCpp have no corpus use (fixtures only).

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

Status: rows in 0.20.0. Swift string interpolation is a hole, except in PostgresNIO `query`, SQLKit `raw` and GRDB `literal:`, where an interpolation is a bound parameter unless written `unsafeRaw:`/`raw:`/`sql:`. Dart `$x`/`${…}` are holes; sqlite3's `select` is read only with a literal (drift's `select(table)` shares the name).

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

Status (wave `scripting`, 0.20.0): every library above has rows in
`cgg_core::stdlib::sql_text::scripting` except HugSQL/YeSQL `.sql` files
(SQL query files are out of scope) and DBIx::Class `\[…]` literal SQL
(no call site to label). The readers are `cgg_lang::sql_text::scripting`
(per-language call shapes and string evaluation) and its `shell` module
(Bash clients, PowerShell commands and ADO.NET). What each reads:

- Elixir: `Repo.query/query!/query_many` (receiver `Repo` or a module
  ending `.Repo`), `SQL.query/stream` through `alias Ecto.Adapters.SQL`,
  `fragment("…")` (a `FRAGMENT`) under `import Ecto.Query`, Postgrex,
  MyXQL and Exqlite qualified calls; `~s`/`~S` sigils, `#{…}`
  interpolation and `<>`, module attributes (`@q "…"`) and `=` bindings.
- Erlang: `epgsql:squery/equery/parse`, `mysql:query`, `odbc:sql_query/
  param_query/select_count`, `esqlite3:q/exec/prepare`; strings,
  binaries, `++`, iolists, `Var = …` in the clause, `io_lib:format`.
- Haskell: the `*-simple` `query/query_/execute/execute_/…` (bare or
  qualified), `[sql|…|]` and hasql `[TH.…Statement|…|]` quasi-quotes,
  persistent `rawSql/rawExecute`, IHP `sqlQuery/sqlExec`; `where` and
  `let` bindings, outer clauses' `where` too; `<>`/`++`.
- OCaml: Caqti arrows applied to text (`(t ->. u) "…"`, `"…" |> t ->! u`,
  `@:-`), `Caqti_request.exec/find/collect`, `[%rapper … {sql|…|sql}]`,
  `[%string {sql|…%{x}…|sql}]` (holes), `Sqlite3.exec/prepare`,
  postgresql-ocaml `conn#exec`; `^` and `Printf.sprintf`.
- Clojure: next.jdbc, clojure.java.jdbc and Korma with a string or a
  `["…" args]` vector; the namespace must be the library or the alias
  its `:require` gives it (`lib/query` through another namespace is not
  read); `str`/`format`, `let` bindings and `def`s.
- R: DBI (`statement =` or argument 2), RODBC `sqlQuery`, `sqldf`,
  `glue_sql` (a `{x}` makes it dynamic), dbplyr `sql()` (a fragment);
  `paste`/`paste0`/`sprintf`, `<-`/`=` bindings.
- Julia: `DBInterface.execute/prepare`, `LibPQ.execute/prepare`;
  `$x` interpolation, `*`, `string(…)`.
- Lua: LuaSQL `:execute`, lsqlite3 `:exec/prepare/nrows/rows/urows`,
  resty.mysql and pgmoon `:query`, Lapis `db.query/db.select`; `[[…]]`,
  `..`, `string.format`, `local` bindings.
- Perl: DBI methods through any receiver, Mojo::Pg/Mojo::SQLite/
  Mojo::mysql `->query`; `qq{}`/`q{}`, heredocs, interpolation, `.`/
  `.=`, `sprintf`, `my` bindings; `my $x = shift` and `@_` are
  parameters.
- PowerShell: `Invoke-Sqlcmd -Query` (or positional), `-InputFile` (a
  `SCRIPT`), `Invoke-DbaQuery -Query`, `Invoke-SqliteQuery -Query`,
  `New-Object …SqlCommand(…)`/`-ArgumentList`, `[…SqlCommand]::new(…)`,
  `$c.CommandText = …`; command names ignore case; expandable strings,
  here-strings, `+`, `-f`.
- Bash: `psql`, `mysql`, `mariadb`, `sqlite3`, `sqlcmd`, `bq query`,
  `clickhouse[-client]`, `duckdb`, directly or behind a wrapper (`sudo`,
  `docker exec`, `kubectl exec`, `gosu`, `env`, …): the statement flag
  (`-c`/`--command`, `-e`/`--execute`, `-Q`, `--query`, `-c"…"`,
  `--command=…`), the second operand of `sqlite3`/`duckdb`, a here-doc,
  here-string or `echo … |` feeding it (client meta-command lines such as
  `\set` dropped); `-f`/`< file` is a `SCRIPT`. A top-level command has
  no callable: the label shows only under `--externals` (`<toplevel>`).
  A client spawned from another language (`subprocess.run(["psql", …])`)
  is not labelled; the spawn tables run only under `--externals`.
- Zig: zig-sqlite `db.exec/execDynamic/execAlloc/prepare/…/one/oneAlloc`
  (`\\` multiline strings, `++`, `const` bindings).

A call the graph binds in the tree (Erlang/OTP's own `odbc` module) keeps
its labels but is no `sql` site of its own under `--externals`, as for
every language.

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
   - cgg-taint-trace takes its SQL sinks from the same table (0.20.1):
     `--sink sql` (or `sql:<group>,…`, `none` for calls with no group) is
     the text argument of every call `cgg_lang::sql_text` labels, read by
     `cgg_lang::sql_text::text_arg_sites` (the same walk, file gate and
     reading as the labels, plus the byte range of the argument the row
     reads its text from: `Arg`, `Fragment` and `Procedure` rows; none for
     a `Template` row, whose holes the library binds, nor `Annotation`/
     `Assigned`). The tracer maps that range to the written argument
     (positional, keyword, or an option object's field), so the bound
     parameters beside it are never a sink. An identifier argument whose
     last binding is a call rooted in a name the file imports from one of
     its SQL libraries (`stmt = select(T).where(…)`, through chained
     rebindings) holds a statement object and has no text range; the
     labels themselves still read it as computed text (see Follow-ups).
     Python, JavaScript and TypeScript (the tracer's languages).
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

## Implementation (wave 1, 0.20.0)

User decisions (2026-12-19): basic labelling is always on (default
graph); any further interpretation of the SQL is under `--externals`;
edges from host code to in-tree SQL procedures are in the default graph;
evidence is the library's import plus a statement keyword; annotations
(`@Query`) label the annotated method (JVM wave).

### Pieces

| Piece | Where |
| --- | --- |
| Table | `cgg_core::stdlib::SQL_TEXT_APIS` (`crates/cgg-core/src/stdlib/sql_text.rs`), with `SQL_STATEMENT_KEYWORDS`, `SQL_PROSE_KEYWORDS`, `SQL_NA`, `SQL_PENDING` |
| Gate + walk | `cgg_lang::sql_text::{apis_for, collect}`, called in `analyze_in_pool` after the locals, not in minified files |
| SQL reader | `cgg_lang::plugins::sql::read_text`: the `.sql` plugin's token reader on a text slice (verbs, calls with schema; builtins, system schemas and `HOST_NOT_CALLEES` dropped; JDBC `{call p}` unwrapped) |
| Labels | `sql-call:<library>`, `dynamic-sql`, `dynamic-sql:parameter` on the innermost definition holding the call |
| Edges | `sql-call` view refs with `host=<library>` → `cgg_resolve::ffi::link_embedded_sql` (language gate dropped) → `Via::Ffi("host-sql")`, resolver `ffi-linker` |
| Externals | `sql-text` view refs → `cgg_resolve::externals::inventory`: the bucket site at the same byte and callee becomes kind `sql` (`ExternalKind::Sql`), library = the row's, symbol = first verb or `<dynamic>`, `ExternalSite::sql` = `SqlStatement { verbs, procedures, dynamic, parameter }`; leaf `<sql>::<library>::<VERB>`; evidence kept when it named a library, else `sql-api` (medium). Unclaimed refs (embedded `EXEC SQL`, calls in no bucket and not bound in the tree) are sites of their own |
| Tests | `crates/cgg/tests/sql_text.rs` (one fixture function per row, positive and negative; procedure edges; externals; determinism; the coverage gate), unit tests in `sql_text.rs` |

**Accounting.** A labelled call already sits in a bucket (stdlib or
external call site). Rather than mint a second site, the pass rewrites
that site's attribution to `sql` and attaches the statement, so
`every bucket site is accounted exactly once` stays true and the sum of
`totals.by_kind` equals `totals.sites`. Bare `--externals` shows `sql`,
so a database call shown before as `third-party` (psycopg2) is still
shown; a stdlib database call (`sqlite3`) is now shown where bare
`--externals` used to withhold it as `stdlib`.

### Row format

```rust
SqlTextApi {
    languages: &["python"],             // plugin ids
    library: "psycopg2",                // the label and the externals library
    detect: &["psycopg2"],              // import prefixes (`.`/`/`/`:` boundaries)
    markers: &[],                       // callee names that are evidence alone
    calls: &[
        stmt("execute", Member, true),  // arg 0; computed text counts
        proc_name("callproc", &["procname"]),
        stmt("SQL", Any, false),        // literal text only
    ],
}
```

`SqlCall { callee, shape, text, computed }`:

- `callee`: the callee's last segment as written (`execute`, `$queryRaw`).
- `shape`: `Any` (bare or member), `Member` (receiver required),
  `Receiver(&[..])` (receiver's last segment one of these), `Tag` (tagged
  template), `Construct` (`new X(…)`; the generic walk reads JS
  `new_expression` today), `Annotation` and `Property` (no reader yet:
  JVM/C# waves).
- `text`: `Arg { index, keywords, fields }` (a statement: keyword
  argument, else positional `index`; `fields` read an object literal's
  `{ text: … }`), `Fragment { index, keywords }` (no keyword needed, verb
  `FRAGMENT`), `Procedure { index, keywords }` (a procedure name),
  `Template { fragment }`, `Assigned` (for `Property`).
- `computed`: whether text with no literal head (a variable, a parameter)
  still counts. Off for names other APIs use (`run`, `all`, `get`) and for
  APIs that also take builder objects (SQLAlchemy `execute`).

### Adding a language (later waves)

1. Add `SqlTextApi` rows for the language's libraries (the survey tables
   above; rank by `target/scratch/0200/measure/usage.tsv`).
2. Check the generic walk reads the language's shapes: `callee_parts`
   (callee field via `registrar::callee_of`), `queues::args_of` for
   keywords, and `Cx::eval` for its string, concatenation, interpolation
   and assignment node kinds (Python and JS/TS kinds are there; add the
   language's: Java `string_literal`, `binary_expression`, `local_variable_declaration`;
   Go `interpreted_string_literal`/`raw_string_literal`, `short_var_declaration`; …).
   Add `FUNCTION_KINDS` entries so locals are looked up in the right scope.
3. Write the `Annotation`/`Property`/`Construct` reader the language needs
   (shape dispatch is in `shape_admits` and `collect`).
4. Remove the language from `SQL_PENDING`; add fixtures to
   `crates/cgg/tests/sql_text.rs` (positive per row, negative: unrelated
   `execute("x")`, prose, ORM builder).
5. A/B only the corpus repos that import the new libraries (old vs new
   `graph-ab.py`, attributes diffed separately), plus a control of the
   language's repos without them for the gate's cost.

## Gate and statement objects (0.20.1)

**Client imports only.** An import gates a library's rows only when it
brings the client API: an import naming the library's error module
(`cgg_core::stdlib::SQL_ERROR_MODULES`: `asyncpg.exceptions`,
`psycopg.errors`) or only error types
(`SQL_ERROR_NAME_SUFFIXES`: `from asyncpg import UndefinedColumnError`,
`from pymysql.err import OperationalError`, `import
java.sql.SQLException;`, `use Doctrine\DBAL\Exception;`, `import {
PostgresError } from 'postgres'`) does not (`sql_text::brings_client`).
Such a file handles a library's errors, usually through an ORM
(SQLAlchemy over asyncpg); its `session.execute(stmt)` is not the
driver's. Such a file still labels a call through a driver's own object:
what `cursor()`, `createStatement()`, `prepareStatement()` or
`getConnection()` returned (`stdlib::SQL_DRIVER_OBJECT_METHODS`), or a
Python name for a DB-API cursor (`cursor`, `cur`).

**Several libraries, one callee.** When rows of more than one library read
a call, the receiver decides (`sql_text::receiver`): it is followed through
the file's bindings, parameter types and fields to a name one library's
import binds. An object a library hands over from its driver
(`engine.raw_connection()`) is not that library's, and with no answer the
first row in table order stands.

**Guessed edges.** Under `--externals` an in-tree edge takes a labelled
call out of the report only when it rests on more than the called name:
a `name-only` or `candidates` edge does so only when the receiver names
the class (`dataService.executeQuery(q)` to `DataService`).

**Statement objects.** A variable whose last binding (no `+=` after it)
is a call, other than string formatting, rooted in a name an import of
one of the file's SQL libraries binds, or in a variable holding such a
value (`stmt = select(T).where(c == x)`, `q = sa.delete(t)` then `q =
q.returning(t.c.id)`, `create_sql = text("…")`), holds a statement
object, not SQL text: the call it is handed is no site, in the default
labels and in `text_arg_sites` alike (`Cx::library_statement`). The
reading is Python and JS/TS (where the call kinds are read); a helper's
or a formatter's result stays computed text. A broader rule, any
variable bound to a call no reader turns into text, was measured and
rejected: over the same repos it dropped 270 labelled callables, most
of them real computed SQL (C `zSql = sqlite3MPrintf(…)`, PHP
`$sql = $qb->getSQL()`/Yii `getQueryBuilder()->addColumn(…)`, Go and
Lua builders, Python `statement = create_schema_sql(schema)`).

## Statement groups (0.20.1)

User decisions (2026-12-20): every labelled call is put in one or more
statement groups, shown in the default graph and under `--externals`;
the API function's name supplies the group, marked inferred, when the
text is built at run time; the text wins over the name.

| Group | Verbs (`cgg_core::stdlib::SQL_VERB_GROUPS`) |
| --- | --- |
| `read` | `SELECT`, `VALUES`, `TABLE`, `SHOW`, `DESCRIBE`; `COPY … TO` |
| `write` | `INSERT`, `UPDATE`, `DELETE`, `MERGE`, `REPLACE`, `UPSERT`, `TRUNCATE`; `COPY … FROM`, `LOAD DATA` |
| `schema` | `CREATE`, `ALTER`, `DROP`, `COMMENT`, `GRANT`, `REVOKE` |
| `proc` | `CALL`, `EXEC p`, `EXECUTE p` (not `EXECUTE IMMEDIATE`, not `EXECUTE plan(…)`), procedure-name rows (`callproc`) |
| `transaction` | `BEGIN` (alone or `TRANSACTION`/`WORK`/…), `START TRANSACTION`, `SET TRANSACTION`, `COMMIT`, `ROLLBACK`, `SAVEPOINT`, `RELEASE` |

- `WITH …` takes its main statement's group, plus `write` for a
  data-modifying CTE (`WITH d AS (DELETE … RETURNING *) SELECT …` is
  `read` and `write`). A `BEGIN … END` block takes its first statement's.
- No group (configuration, maintenance, or dialect-dependent): `PRAGMA`,
  `SET`, `USE`, `EXPLAIN`, `VACUUM`, `ANALYZE`, `REINDEX`, `CLUSTER`,
  `REFRESH`, `ATTACH`, `DETACH`, `LISTEN`/`NOTIFY`, `PREPARE`,
  `DEALLOCATE`, `DECLARE`, `LOCK`, `DO`, `INSTALL`, `COPY INTO`,
  `FRAGMENT`, `SCRIPT`.
- A statement ends at `;` outside a dollar-quoted body and, in a schema
  statement, outside `BEGIN`/`CASE` … `END`: `CREATE FUNCTION … $$ BEGIN
  UPDATE …; END $$` is `schema` only.
- Embedded SQL (`EXEC SQL`): `FETCH` is `read`; `OPEN`, `CLOSE`,
  `CONNECT`, `PREPARE`, `EXECUTE` and `DESCRIBE` have none.

**API groups.** `SqlCall::group` (`.with_group(SqlGroup::X)`) is set only
where the function's own documentation fixes the meaning **and the corpus
agrees**. "Returns rows" is not "read": a function that returns rows also
runs `INSERT/UPDATE … RETURNING` (Go `QueryRow`, JDBI `createQuery`, sqlx
`query_as`). A row keeps its group only when at most 5% and at most 2 of
its literal-text sites over the corpus repos that use a SQL library name
a statement outside it (for a `write` row, text that is read or schema
only); with fewer than 5 literal sites, only when its documentation names
the statement kind (a SELECT, an insert/update/delete), not merely the
result. A function and its `…Async`/`…Context` form, or a wrapper and the
contract it embeds (sqlx/bun over `database/sql`), are measured together.
The measured shares are in each table's comments (0.20.1). Examples kept:
Python `executemany` write (67 literal sites, all writes); asyncpg
`fetch*`, pandas `read_sql*`, Django `objects.raw`, Prisma `$queryRaw*`,
Knex `selectRaw`, Spring `query*`, Go `Query`, ADO.NET `ExecuteReader`,
Dapper `Query*`, Laravel `DB::select`, Doctrine `fetch*` read. Removed:
JDBC `executeQuery` (5 DDL/INSERT of 572), Spring `update` (4 `CREATE` of
98), JDBI, Slick `sqlu`, Go `QueryRow` (36 of 306), pgx, sqlx
`query_as`/`query_scalar`, Doctrine `executeQuery`, Prisma `$executeRaw*`
(1 SELECT of 12), and the rows whose documentation only says they return
rows. Functions that run any statement (`execute`, `query`, `sql`,
`exec`) have none. The API group is used only when the reading names no
statement (computed text, a fragment, a script file), and is then
**inferred**; when the text names statements and none of their groups is
the API group, the text wins and the API group is recorded as the
**conflict**. Text naming only statements without a group (`PRAGMA`,
`SET`, `EXPLAIN`) has no group and no conflict.

**Where it shows.**

- Default graph: `sql-read`, `sql-write`, `sql-schema`, `sql-proc`,
  `sql-transaction` on the innermost definition, `sql-<group>:api` when
  inferred (dropped when the same function carries the plain label).
- `sql-text` view ref: `group=`, `inferred=1`, `conflict=` lines
  (`cgg_lang::sql_text::TextSite`).
- `--externals`: `SqlStatement::groups` (`groups`), `inferred`
  (`groups_inferred`), `conflict` (`conflicting_api_group`); the text
  report's `groups` line per `sql` library; `--externals=sql:write,sql:schema`
  shows only those groups' sites (the rest counted as withheld).

## Follow-ups

Known gaps left by the 0.20.0 waves (also in BACKLOG.md):

- **Spawned clients**: a database client run from another language
  (`subprocess.run(["psql", "-c", "…"])`, `exec.Command("psql", …)`) is
  not labelled; the spawn tables run only under `--externals`, so the
  default graph would need its own read of them.
- **OCaml and R holes**: `%{x}` in OCaml `[%string …]` and `{x}` in
  `glue_sql` make the call `dynamic-sql` without checking whether `x` is
  a parameter, so they never give `dynamic-sql:parameter`.
- **ActiveRecord without a marker**: a controller calling
  `User.where("name = ?", n)` in a file that never names ActiveRecord is
  not labelled; it needs the model's base (`< ApplicationRecord`)
  followed from the receiver.
- **Swift/Dart prepare-then-step** through a statement out-parameter:
  `sqlite3_prepare_v2(db, q, -1, &stmt, nil)` is the site and
  `sqlite3_step(stmt)` is no row, so nothing is lost; recorded only so
  the shape is not re-investigated.
- **Swift FMDB through an in-tree `extension FMDatabase` wrapper**: the
  graph binds the wrapper, so `--externals=sql` lists no site, though the
  function still carries `sql-call:FMDB`.
- **Class-level JVM annotations** (`@NamedNativeQuery`, `@SQLDelete` on
  an entity) label the class only when the class is itself a callable.
- **No corpus use**: R, Julia, Zig, Objective-C, Qt SQL, libpqxx, SOCI
  and SQLiteCpp rows are checked by fixtures only.
