//! SQL-carrying APIs of the functional and scripting languages (Elixir,
//! Erlang, Haskell, OCaml, Clojure, R, Julia, Lua, Perl, PowerShell, Bash,
//! Zig), read by `cgg_lang::sql_text::scripting`.
//!
//! Where a language calls a library through its module name with no import
//! (Erlang `epgsql:squery`, Elixir `Postgrex.query`, R `DBI::dbGetQuery`),
//! or a command is its own evidence (`psql -c`, `Invoke-Sqlcmd`), the row
//! names that text in `markers` and the call's receiver in the shape.
//!
//! Shell database clients (`psql`, `mysql`, …) are rows whose callee is
//! the command: `cgg_lang` hands the row the argument holding the SQL
//! (`-c`, `-e`, a here-document), or labels a script file run by the
//! client (`-f`, `< f.sql`) with the verb `SCRIPT`.
//!
//! Statement groups by API name (`SqlCall::group`, 0.20.1), only where the
//! library's documentation fixes what the function runs and the corpus
//! agrees. "Returns rows" is not "read": a function that returns rows also
//! runs `INSERT … RETURNING`. A row keeps a group when at most 5% and at
//! most 2 of its literal-text sites over the 218 corpus repos that use a
//! SQL library name a statement outside it, or, with fewer than 5 such
//! sites, when its documentation names the statement kind (a SELECT, an
//! insert/update/delete), not merely the result; a statement run once per
//! parameter row is not documented as a write either. A function that runs
//! any statement, or one "not expected to return results" (DDL included),
//! has none. The text, when it names a statement, wins. Measured literal
//! sites (outside the group) in parentheses.
//!
//! - Elixir (Ecto `query`, Postgrex, MyXQL, Exqlite), Erlang epgsql,
//!   mysql and esqlite, OCaml sqlite3 and postgresql, R RODBC, sqldf
//!   (updates through a statement list are documented) and glue, Julia
//!   `execute` and `executemany`, Lua luasql, resty.mysql, pgmoon and
//!   lapis `query`, Perl `do` and Mojo `query`, PowerShell
//!   (`Invoke-Sqlcmd`, dbatools, PSSQLite, ADO.NET) and the Bash clients
//!   run any statement: none.
//! - Erlang odbc `select_count` (12, 0; a SELECT) read.
//! - Haskell: none. `*-simple` `query` (10, 1 `WITH … INSERT`) and its
//!   `query_`/`fold*`/`forEach*` forms are documented for "a SELECT or
//!   other SQL query that is expected to return results", `executeMany`
//!   and `returning` for "INSERT, UPDATE, or other" statements;
//!   persistent `rawSql`/`rawQuery` and IHP `sqlQuery*` run a raw
//!   statement and return its rows; hasql statements are literal and
//!   often `INSERT … RETURNING`.
//! - OCaml Caqti `->!` (50, 0), `->?` (16, 0), `->*` (16, 0) and the same
//!   multiplicities `find`/`find_opt`/`collect` read; `->.`/`exec` (no
//!   rows) and `@:-` (multiplicity from the type) none.
//! - Clojure: `next.jdbc.sql/query` (28, 0) and clojure.java.jdbc `query`
//!   (75, 2 `DELETE`) with `db-query-with-resultset` read; next.jdbc
//!   `execute-batch!` (any statement per parameter group), `execute!`,
//!   `plan`, `db-do-*` none.
//! - R DBI: `dbGetQuery`, `dbSendQuery` (documented for SELECT queries
//!   only: `dbSendStatement` for the rest) and `dbGetQueryArrow` read;
//!   `dbExecute`/`dbSendStatement` none.
//! - Lua lapis `db.select` (prefixes SELECT) read; lsqlite3 `nrows`/
//!   `rows`/`urows` (iterators over the rows of any statement) none.
//! - Perl DBI `selectall_*`/`selectrow_*`/`selectcol_*` ("combines
//!   prepare, execute and fetch… into a single call") none.
//! - Zig zig-sqlite `one*` (one row of any statement), `exec*`/`prepare*`
//!   none.

use super::{SqlCall, SqlGroup, SqlShape, SqlText, SqlTextApi};
use SqlGroup::{Read, Write};
use SqlShape::{Any, Member, Receiver};

/// A statement at positional argument `index`.
const fn at(callee: &'static str, shape: SqlShape, index: u8, computed: bool) -> SqlCall {
    SqlCall {
        callee,
        shape,
        text: SqlText::Arg {
            index,
            keywords: &[],
            fields: &[],
        },
        computed,
        group: None,
    }
}

/// A statement passed under one of `keywords`, else at `index`.
const fn kw(
    callee: &'static str,
    shape: SqlShape,
    index: u8,
    keywords: &'static [&'static str],
    computed: bool,
) -> SqlCall {
    SqlCall {
        callee,
        shape,
        text: SqlText::Arg {
            index,
            keywords,
            fields: &[],
        },
        computed,
        group: None,
    }
}

const fn frag(callee: &'static str, shape: SqlShape, index: u8) -> SqlCall {
    SqlCall {
        callee,
        shape,
        text: SqlText::Fragment {
            index,
            keywords: &[],
        },
        computed: false,
        group: None,
    }
}

const fn quoter(callee: &'static str) -> SqlCall {
    SqlCall {
        callee,
        shape: SqlShape::Tag,
        text: SqlText::Template { fragment: false },
        computed: false,
        group: None,
    }
}

/// A positional index no call reaches: the text is passed by name only.
const NAMED: u8 = u8::MAX;

/// A shell database client: the command's SQL argument is argument 0.
const fn client(language: &'static [&'static str], name: &'static str) -> SqlTextApi {
    SqlTextApi {
        languages: language,
        library: name,
        detect: &[],
        markers: &[],
        calls: &[],
    }
}

const SH: &[&str] = &["bash"];

/// Postgres-style simple-query APIs of the Haskell `*-simple` libraries:
/// the connection, then the query.
const HS_SIMPLE: &[SqlCall] = &[
    at("query", Any, 1, true),
    at("query_", Any, 1, true),
    at("execute", Any, 1, true),
    at("execute_", Any, 1, true),
    at("executeMany", Any, 1, true),
    at("returning", Any, 1, true),
    at("fold", Any, 1, true),
    at("fold_", Any, 1, true),
    at("forEach", Any, 1, true),
    at("forEach_", Any, 1, true),
];

const ELIXIR: &[&str] = &["elixir"];
const ERLANG: &[&str] = &["erlang"];
const HASKELL: &[&str] = &["haskell"];
const OCAML: &[&str] = &["ocaml"];
const CLOJURE: &[&str] = &["clojure"];
const R: &[&str] = &["r"];
const JULIA: &[&str] = &["julia"];
const LUA: &[&str] = &["lua"];
const PERL: &[&str] = &["perl"];
const PS: &[&str] = &["powershell"];
const ZIG: &[&str] = &["zig"];

/// The rows of this wave, appended to `SQL_TEXT_APIS` by `sql_text_apis`.
pub(super) const SCRIPTING_APIS: &[SqlTextApi] = &[
    // ---- Elixir ----
    // Ecto: `Repo.query!(sql, params)` (any module ending `Repo`),
    // `Ecto.Adapters.SQL.query(Repo, sql, params)`.
    SqlTextApi {
        languages: ELIXIR,
        library: "ecto",
        detect: &["Ecto.Adapters.SQL"],
        markers: &["Repo.query", "Ecto.Adapters.SQL"],
        calls: &[
            at("query", Receiver(&["Repo"]), 0, true),
            at("query!", Receiver(&["Repo"]), 0, true),
            at("query_many", Receiver(&["Repo"]), 0, true),
            at("query_many!", Receiver(&["Repo"]), 0, true),
            at("query", Receiver(&["SQL"]), 1, true),
            at("query!", Receiver(&["SQL"]), 1, true),
            at("query_many", Receiver(&["SQL"]), 1, true),
            at("query_many!", Receiver(&["SQL"]), 1, true),
            at("stream", Receiver(&["SQL"]), 1, true),
        ],
    },
    // `fragment("lower(?)", …)` inside an Ecto query.
    SqlTextApi {
        languages: ELIXIR,
        library: "ecto",
        detect: &["Ecto.Query"],
        markers: &[],
        calls: &[frag("fragment", Any, 0)],
    },
    SqlTextApi {
        languages: ELIXIR,
        library: "postgrex",
        detect: &["Postgrex"],
        markers: &["Postgrex."],
        calls: &[
            at("query", Receiver(&["Postgrex"]), 1, true),
            at("query!", Receiver(&["Postgrex"]), 1, true),
            at("prepare", Receiver(&["Postgrex"]), 2, true),
            at("prepare!", Receiver(&["Postgrex"]), 2, true),
            at("prepare_execute", Receiver(&["Postgrex"]), 2, true),
            at("prepare_execute!", Receiver(&["Postgrex"]), 2, true),
        ],
    },
    SqlTextApi {
        languages: ELIXIR,
        library: "myxql",
        detect: &["MyXQL"],
        markers: &["MyXQL."],
        calls: &[
            at("query", Receiver(&["MyXQL"]), 1, true),
            at("query!", Receiver(&["MyXQL"]), 1, true),
            at("prepare", Receiver(&["MyXQL"]), 2, true),
            at("prepare_execute", Receiver(&["MyXQL"]), 2, true),
        ],
    },
    SqlTextApi {
        languages: ELIXIR,
        library: "exqlite",
        detect: &["Exqlite"],
        markers: &["Exqlite."],
        calls: &[
            at("execute", Receiver(&["Sqlite3"]), 1, true),
            at("prepare", Receiver(&["Sqlite3"]), 1, true),
        ],
    },
    // ---- Erlang: module-qualified calls, no import ----
    SqlTextApi {
        languages: ERLANG,
        library: "epgsql",
        detect: &[],
        markers: &["epgsql:", "epgsqla:", "epgsqli:"],
        calls: &[
            at(
                "squery",
                Receiver(&["epgsql", "epgsqla", "epgsqli"]),
                1,
                true,
            ),
            at(
                "equery",
                Receiver(&["epgsql", "epgsqla", "epgsqli"]),
                1,
                true,
            ),
            at(
                "parse",
                Receiver(&["epgsql", "epgsqla", "epgsqli"]),
                1,
                false,
            ),
            at(
                "parse",
                Receiver(&["epgsql", "epgsqla", "epgsqli"]),
                2,
                false,
            ),
        ],
    },
    SqlTextApi {
        languages: ERLANG,
        library: "mysql",
        detect: &[],
        markers: &["mysql:"],
        calls: &[
            at("query", Receiver(&["mysql"]), 1, true),
            at("prepare", Receiver(&["mysql"]), 1, false),
            at("prepare", Receiver(&["mysql"]), 2, false),
        ],
    },
    SqlTextApi {
        languages: ERLANG,
        library: "odbc",
        detect: &[],
        markers: &["odbc:"],
        calls: &[
            at("sql_query", Receiver(&["odbc"]), 1, true),
            at("param_query", Receiver(&["odbc"]), 1, true),
            at("select_count", Receiver(&["odbc"]), 1, true).with_group(Read),
        ],
    },
    // esqlite3 took the statement first before 0.5 and second since:
    // literal text only, read at either place.
    SqlTextApi {
        languages: ERLANG,
        library: "esqlite",
        detect: &[],
        markers: &["esqlite3:"],
        calls: &[
            at("q", Receiver(&["esqlite3"]), 0, false),
            at("q", Receiver(&["esqlite3"]), 1, false),
            at("exec", Receiver(&["esqlite3"]), 0, false),
            at("exec", Receiver(&["esqlite3"]), 1, false),
            at("prepare", Receiver(&["esqlite3"]), 0, false),
            at("prepare", Receiver(&["esqlite3"]), 1, false),
        ],
    },
    // ---- Haskell ----
    SqlTextApi {
        languages: HASKELL,
        library: "postgresql-simple",
        detect: &["Database.PostgreSQL.Simple"],
        markers: &[],
        calls: HS_SIMPLE,
    },
    SqlTextApi {
        languages: HASKELL,
        library: "sqlite-simple",
        detect: &["Database.SQLite.Simple"],
        markers: &[],
        calls: HS_SIMPLE,
    },
    SqlTextApi {
        languages: HASKELL,
        library: "mysql-simple",
        detect: &["Database.MySQL.Simple"],
        markers: &[],
        calls: HS_SIMPLE,
    },
    SqlTextApi {
        languages: HASKELL,
        library: "persistent",
        detect: &["Database.Persist"],
        markers: &[],
        calls: &[
            at("rawSql", Any, 0, true),
            at("rawExecute", Any, 0, true),
            at("rawExecuteCount", Any, 0, true),
            at("rawQuery", Any, 0, true),
        ],
    },
    // IHP: `sqlQuery "SELECT …" params`, `sqlExec`.
    SqlTextApi {
        languages: HASKELL,
        library: "ihp",
        detect: &["IHP"],
        markers: &[],
        calls: &[
            at("sqlQuery", Any, 0, true),
            at("sqlExec", Any, 0, true),
            at("sqlQueryScalar", Any, 0, true),
            at("sqlQuerySingleRow", Any, 0, true),
        ],
    },
    // hasql: `Statement "…" enc dec True`, and hasql-th's statement
    // quasi-quotes, whose host is the definition holding them.
    SqlTextApi {
        languages: HASKELL,
        library: "hasql",
        detect: &["Hasql"],
        markers: &[],
        calls: &[
            at("Statement", Any, 0, false),
            quoter("singletonStatement"),
            quoter("maybeStatement"),
            quoter("vectorStatement"),
            quoter("foldStatement"),
            quoter("resultlessStatement"),
            quoter("rowsAffectedStatement"),
            quoter("uncheckedSql"),
        ],
    },
    // ---- OCaml ----
    // Caqti: `(int ->! string) "SELECT …"` (`->.`, `->?`, `->*`), the
    // Caqti 2 `@:-` / `@@:-` forms, and the 1.x `Caqti_request.find t u
    // "…"`.
    SqlTextApi {
        languages: OCAML,
        library: "caqti",
        detect: &[
            "Caqti_request",
            "Caqti_type",
            "Caqti_lwt",
            "Caqti_eio",
            "Caqti_async",
            "Caqti_blocking",
        ],
        markers: &[],
        calls: &[
            at("->.", Any, 0, true),
            at("->!", Any, 0, true).with_group(Read),
            at("->?", Any, 0, true).with_group(Read),
            at("->*", Any, 0, true).with_group(Read),
            at("@:-", Any, 0, true),
            at("@@:-", Any, 0, true),
            at("exec", Receiver(&["Caqti_request"]), 2, true),
            at("find", Receiver(&["Caqti_request"]), 2, true).with_group(Read),
            at("find_opt", Receiver(&["Caqti_request"]), 2, true).with_group(Read),
            at("collect", Receiver(&["Caqti_request"]), 2, true).with_group(Read),
        ],
    },
    // ppx_rapper: `[%rapper get_one {sql| … |sql}]`.
    SqlTextApi {
        languages: OCAML,
        library: "ppx_rapper",
        detect: &[],
        markers: &["%rapper"],
        calls: &[at("%rapper", Any, 0, false)],
    },
    SqlTextApi {
        languages: OCAML,
        library: "sqlite3",
        detect: &["Sqlite3"],
        markers: &[],
        calls: &[
            at("exec", Any, 1, true),
            at("exec_no_headers", Any, 1, true),
            at("exec_not_null", Any, 1, true),
            at("exec_not_null_no_headers", Any, 1, true),
            at("prepare", Any, 1, true),
        ],
    },
    // postgresql-ocaml: `conn#exec "…"`.
    SqlTextApi {
        languages: OCAML,
        library: "postgresql",
        detect: &["Postgresql"],
        markers: &[],
        calls: &[
            at("exec", Member, 0, true),
            at("send_query", Member, 0, true),
            at("prepare", Member, 1, true),
        ],
    },
    // ---- Clojure: the statement is a string, or a vector `["…" args]`
    // whose first element is ----
    SqlTextApi {
        languages: CLOJURE,
        library: "next.jdbc",
        detect: &["next.jdbc"],
        markers: &[],
        calls: &[
            at("execute!", Any, 1, true),
            at("execute-one!", Any, 1, true),
            at("execute-batch!", Any, 1, true),
            at("plan", Any, 1, true),
            at("prepare", Any, 1, true),
            at("query", Any, 1, true).with_group(Read),
        ],
    },
    SqlTextApi {
        languages: CLOJURE,
        library: "clojure.java.jdbc",
        detect: &["clojure.java.jdbc"],
        markers: &[],
        calls: &[
            at("query", Any, 1, true).with_group(Read),
            at("execute!", Any, 1, true),
            at("db-do-commands", Any, 1, true),
            at("db-do-prepared", Any, 1, true),
            at("db-do-prepared-return-keys", Any, 1, true),
            at("db-query-with-resultset", Any, 1, true).with_group(Read),
        ],
    },
    SqlTextApi {
        languages: CLOJURE,
        library: "korma",
        detect: &["korma"],
        markers: &[],
        calls: &[at("exec-raw", Any, 0, true)],
    },
    // ---- R ----
    SqlTextApi {
        languages: R,
        library: "DBI",
        detect: &[
            "DBI",
            "RSQLite",
            "RPostgres",
            "RPostgreSQL",
            "RMariaDB",
            "RMySQL",
            "odbc",
            "duckdb",
            "bigrquery",
            "pool",
            "RJDBC",
            "ROracle",
        ],
        markers: &["DBI::"],
        calls: &[
            kw("dbGetQuery", Any, 1, &["statement"], true).with_group(Read),
            kw("dbExecute", Any, 1, &["statement"], true),
            kw("dbSendQuery", Any, 1, &["statement"], true).with_group(Read),
            kw("dbSendStatement", Any, 1, &["statement"], true),
            kw("dbGetQueryArrow", Any, 1, &["statement"], true).with_group(Read),
        ],
    },
    SqlTextApi {
        languages: R,
        library: "RODBC",
        detect: &["RODBC"],
        markers: &["RODBC::"],
        calls: &[kw("sqlQuery", Any, 1, &["query"], true)],
    },
    SqlTextApi {
        languages: R,
        library: "sqldf",
        detect: &["sqldf"],
        markers: &["sqldf::"],
        calls: &[kw("sqldf", Any, 0, &["x"], true)],
    },
    SqlTextApi {
        languages: R,
        library: "glue",
        detect: &["glue"],
        markers: &["glue::glue_sql"],
        calls: &[at("glue_sql", Any, 0, true)],
    },
    SqlTextApi {
        languages: R,
        library: "dbplyr",
        detect: &["dbplyr", "dplyr"],
        markers: &["dbplyr::sql"],
        calls: &[frag("sql", Any, 0)],
    },
    // ---- Julia ----
    SqlTextApi {
        languages: JULIA,
        library: "LibPQ",
        detect: &["LibPQ"],
        markers: &[],
        calls: &[
            at("execute", Receiver(&["LibPQ"]), 1, true),
            at("prepare", Receiver(&["LibPQ"]), 1, true),
            at("async_execute", Receiver(&["LibPQ"]), 1, true),
        ],
    },
    SqlTextApi {
        languages: JULIA,
        library: "DBInterface",
        detect: &["DBInterface", "SQLite", "LibPQ", "MySQL", "ODBC", "DuckDB"],
        markers: &[],
        calls: &[
            at("execute", Any, 1, true),
            at("executemany", Any, 1, true),
            at("prepare", Any, 1, true),
        ],
    },
    // ---- Lua ----
    SqlTextApi {
        languages: LUA,
        library: "luasql",
        detect: &["luasql"],
        markers: &[],
        calls: &[at("execute", Member, 0, true)],
    },
    SqlTextApi {
        languages: LUA,
        library: "lsqlite3",
        detect: &["lsqlite3"],
        markers: &[],
        calls: &[
            at("exec", Member, 0, true),
            at("prepare", Member, 0, true),
            at("nrows", Member, 0, true),
            at("rows", Member, 0, true),
            at("urows", Member, 0, true),
        ],
    },
    SqlTextApi {
        languages: LUA,
        library: "resty.mysql",
        detect: &["resty.mysql"],
        markers: &[],
        calls: &[
            at("query", Member, 0, true),
            at("send_query", Member, 0, true),
        ],
    },
    SqlTextApi {
        languages: LUA,
        library: "pgmoon",
        detect: &["pgmoon"],
        markers: &[],
        calls: &[at("query", Member, 0, true)],
    },
    SqlTextApi {
        languages: LUA,
        library: "lapis.db",
        detect: &["lapis.db"],
        markers: &[],
        calls: &[
            at("query", Member, 0, true),
            frag("select", Member, 0).with_group(Read),
        ],
    },
    // ---- Perl ----
    SqlTextApi {
        languages: PERL,
        library: "DBI",
        detect: &["DBI", "DBIx"],
        markers: &[],
        calls: &[
            at("do", Member, 0, true),
            at("prepare", Member, 0, true),
            at("prepare_cached", Member, 0, true),
            at("selectall_arrayref", Member, 0, true),
            at("selectall_hashref", Member, 0, true),
            at("selectall_array", Member, 0, true),
            at("selectrow_array", Member, 0, true),
            at("selectrow_arrayref", Member, 0, true),
            at("selectrow_hashref", Member, 0, true),
            at("selectcol_arrayref", Member, 0, true),
        ],
    },
    SqlTextApi {
        languages: PERL,
        library: "Mojo::Pg",
        detect: &["Mojo::Pg"],
        markers: &[],
        calls: &[at("query", Member, 0, true)],
    },
    SqlTextApi {
        languages: PERL,
        library: "Mojo::SQLite",
        detect: &["Mojo::SQLite"],
        markers: &[],
        calls: &[at("query", Member, 0, true)],
    },
    SqlTextApi {
        languages: PERL,
        library: "Mojo::mysql",
        detect: &["Mojo::mysql"],
        markers: &[],
        calls: &[at("query", Member, 0, true)],
    },
    // ---- PowerShell: module commands, evidence by name ----
    SqlTextApi {
        languages: PS,
        library: "SqlServer",
        detect: &[],
        markers: &["Invoke-Sqlcmd", "Invoke-SqlCmd", "invoke-sqlcmd"],
        calls: &[kw("Invoke-Sqlcmd", Any, 0, &["query"], true)],
    },
    SqlTextApi {
        languages: PS,
        library: "dbatools",
        detect: &[],
        markers: &["Invoke-DbaQuery", "invoke-dbaquery"],
        calls: &[kw("Invoke-DbaQuery", Any, NAMED, &["query"], true)],
    },
    SqlTextApi {
        languages: PS,
        library: "PSSQLite",
        detect: &[],
        markers: &["Invoke-SqliteQuery", "invoke-sqlitequery"],
        calls: &[kw("Invoke-SqliteQuery", Any, NAMED, &["query"], true)],
    },
    // ADO.NET from PowerShell: `New-Object System.Data.SqlClient.SqlCommand
    // ("…", $c)`, `[…SqlCommand]::new("…")`, `$cmd.CommandText = "…"`.
    SqlTextApi {
        languages: PS,
        library: "ado.net",
        detect: &[],
        markers: &[
            "SqlCommand",
            "SqliteCommand",
            "SQLiteCommand",
            "OleDbCommand",
            "OdbcCommand",
            "NpgsqlCommand",
            "MySqlCommand",
            "OracleCommand",
        ],
        calls: &[
            at("SqlCommand", SqlShape::Construct, 0, true),
            at("SqliteCommand", SqlShape::Construct, 0, true),
            at("SQLiteCommand", SqlShape::Construct, 0, true),
            at("OleDbCommand", SqlShape::Construct, 0, true),
            at("OdbcCommand", SqlShape::Construct, 0, true),
            at("NpgsqlCommand", SqlShape::Construct, 0, true),
            at("MySqlCommand", SqlShape::Construct, 0, true),
            at("OracleCommand", SqlShape::Construct, 0, true),
            at("CommandText", Member, 0, true),
        ],
    },
    // ---- Bash: database clients a script runs ----
    SqlTextApi {
        markers: &["psql"],
        calls: &[at("psql", Any, 0, true)],
        ..client(SH, "psql")
    },
    SqlTextApi {
        markers: &["mysql"],
        calls: &[at("mysql", Any, 0, true)],
        ..client(SH, "mysql")
    },
    SqlTextApi {
        markers: &["mariadb"],
        calls: &[at("mariadb", Any, 0, true)],
        ..client(SH, "mariadb")
    },
    SqlTextApi {
        markers: &["sqlite3"],
        calls: &[at("sqlite3", Any, 0, true)],
        ..client(SH, "sqlite3")
    },
    SqlTextApi {
        markers: &["sqlcmd"],
        calls: &[at("sqlcmd", Any, 0, true)],
        ..client(SH, "sqlcmd")
    },
    SqlTextApi {
        markers: &["bq "],
        calls: &[at("bq", Any, 0, true)],
        ..client(SH, "bq")
    },
    SqlTextApi {
        markers: &["clickhouse"],
        calls: &[
            at("clickhouse-client", Any, 0, true),
            at("clickhouse", Any, 0, true),
        ],
        ..client(SH, "clickhouse")
    },
    SqlTextApi {
        markers: &["duckdb"],
        calls: &[at("duckdb", Any, 0, true)],
        ..client(SH, "duckdb")
    },
    // ---- Zig: zig-sqlite (comptime statements) ----
    SqlTextApi {
        languages: ZIG,
        library: "zig-sqlite",
        detect: &["sqlite"],
        markers: &[],
        calls: &[
            at("exec", Member, 0, false),
            at("execDynamic", Member, 0, true),
            at("execAlloc", Member, 1, false),
            at("prepare", Member, 0, false),
            at("prepareDynamic", Member, 0, true),
            at("prepareWithDiags", Member, 0, false),
            at("one", Member, 1, false),
            at("oneAlloc", Member, 2, false),
            at("oneDynamic", Member, 1, true),
        ],
    },
];
