//! SQL-carrying APIs of Ruby, Rust, C, C++, Objective-C, Swift and Dart
//! (0.20.0, the "native" wave), read by `cgg_lang::sql_text` through
//! `cgg_lang::sql_text::native`.
//!
//! Evidence per language:
//!
//! - Ruby: a `require` of the gem, or (ActiveRecord, which a Rails app
//!   loads with no `require`) the file naming `ActiveRecord`,
//!   `ApplicationRecord` or an ActiveRecord-only method (`find_by_sql`,
//!   `count_by_sql`), the markers below.
//! - Rust: a `use` of the crate, or a path through it written in the
//!   file (`sqlx::query!(…)` with no `use`).
//! - C, C++, Objective-C: an `#include`/`#import` of the library's header,
//!   or a call of one of its prefixed functions (`sqlite3_exec`, `PQexec`,
//!   `mysql_query`, `SQLExecDirect`), which no other library names: a
//!   file reaching the header through its own headers still counts.
//! - Swift: an `import` of the module (`SQLite3`, `GRDB`, `SQLite`,
//!   `PostgresNIO`, `SQLKit`, `FMDB`).
//! - Dart: an `import 'package:…'` of the package.
//!
//! Statement groups by API name (`SqlCall::group`, 0.20.1): only where the
//! library's documentation fixes what the function runs. A function
//! documented to return rows or a value read from them is `read`; one
//! documented to run an insert, update or delete is `write`; a function
//! that runs any statement, or "a statement that returns no rows" (DDL
//! included), has none. The text, when it names a statement, wins.
//!
//! - Ruby: ActiveRecord `find_by_sql`, `count_by_sql`, `select_all`,
//!   `select_one`, `select_rows`, `select_value(s)` read; `exec_insert`,
//!   `exec_update`, `exec_delete` write; `execute`, `exec_query` none.
//!   Sequel `DB[…]`/`fetch` (a dataset of the rows) read, `run` none.
//!   sqlite3 `get_first_row`/`get_first_value` read; `execute`, `query`
//!   none. pg and mysql2 run any statement: none.
//! - Rust: sqlx `query_as*`/`query_scalar*` (they map rows; they have no
//!   `execute`) read, `query*`/`raw_sql` none; rusqlite and duckdb
//!   `query_row*` read, `execute*`/`prepare*` none; tokio-postgres
//!   `query*` read, `copy_in` (COPY FROM STDIN) write, `copy_out` (COPY TO
//!   STDOUT) read, `execute`/`batch_execute`/`simple_query` none; mysql
//!   `query`/`exec` and their `_first`/`_map`/`_fold` forms (they collect
//!   the result set) read, `_drop`/`_iter`/`exec_batch` none; tiberius
//!   `query` ("returning resulting rows") read, `execute` none; diesel,
//!   sea-orm none.
//! - C/C++: `sqlite3_get_table` read; `sqlite3_exec`, libpq, MySQL, ODBC
//!   none. libpqxx `exec1`/`exec_n`/`exec_params1` (a stated number of
//!   rows) and `query*`/`for_query` read, `exec`/`exec0` none; SQLiteCpp
//!   `execAndGet` read, `exec` none; Qt `QSqlQueryModel::setQuery` (a
//!   read-only model) read, `exec`/`prepare` none.
//! - Objective-C/Swift: FMDB `executeQuery` read, `executeUpdate` ("any
//!   SQL that does not return results", CREATE included) none; GRDB
//!   `fetch*`/`SQLRequest` read, `execute` none; SQLite.swift `scalar`
//!   read; PostgresNIO and SQLKit run any statement: none.
//! - Dart: sqflite `rawQuery*` read, `rawInsert`/`rawUpdate`/`rawDelete`
//!   write, `execute` none; drift `customSelect` read, `customInsert` and
//!   `customUpdate` (an update or delete) write, `customStatement` none;
//!   sqlite3/sqlite_async `select`/`get*` read; postgres `query` and
//!   `mappedResultsQuery` (the returned rows) read, `execute` (rows
//!   affected) none; mysql1 none.

use super::{SqlCall, SqlGroup, SqlShape, SqlText, SqlTextApi, fragment, stmt};
use SqlGroup::{Read, Write};
use SqlShape::{Any, Member, Receiver};

/// A statement at positional argument `index` (0-based).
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

/// No positional fallback: the text only under one of `keywords`.
const KEYWORD_ONLY: u8 = u8::MAX;

/// A statement under one of `keywords` (Swift labels), else at `index`.
const fn kw(
    callee: &'static str,
    shape: SqlShape,
    keywords: &'static [&'static str],
    index: u8,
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

const RUBY: &[&str] = &["ruby"];
const RUST: &[&str] = &["rust"];
const C_FAMILY: &[&str] = &["c", "cpp", "objc"];
const C_FAMILY_SWIFT: &[&str] = &["c", "cpp", "objc", "swift"];
const CPP: &[&str] = &["cpp"];
const SWIFT: &[&str] = &["swift"];
const DART: &[&str] = &["dart"];

const SQLITE_C: &[SqlCall] = &[
    at("sqlite3_exec", Any, 1, true),
    at("sqlite3_prepare", Any, 1, true),
    at("sqlite3_prepare_v2", Any, 1, true),
    at("sqlite3_prepare_v3", Any, 1, true),
    at("sqlite3_prepare16", Any, 1, true),
    at("sqlite3_prepare16_v2", Any, 1, true),
    at("sqlite3_prepare16_v3", Any, 1, true),
    at("sqlite3_get_table", Any, 1, true).with_group(Read),
];

/// rusqlite and duckdb-rs connections (`Connection::execute(sql, params)`;
/// a `Statement`'s `execute(params)` takes one argument and no SQL).
const RUSQLITE: &[SqlCall] = &[
    at("execute", Member, 0, true),
    at("execute_batch", Member, 0, true),
    at("prepare", Member, 0, true),
    at("prepare_cached", Member, 0, true),
    at("query_row", Member, 0, false).with_group(Read),
    at("query_row_and_then", Member, 0, false).with_group(Read),
];

pub(super) const NATIVE_APIS: &[SqlTextApi] = &[
    // ---- Ruby ----
    SqlTextApi {
        languages: RUBY,
        library: "pg",
        detect: &["pg"],
        markers: &[],
        calls: &[
            at("exec", Member, 0, true),
            at("exec_params", Member, 0, true),
            at("async_exec", Member, 0, true),
            at("async_exec_params", Member, 0, true),
            at("sync_exec", Member, 0, true),
            at("sync_exec_params", Member, 0, true),
            at("send_query", Member, 0, true),
            at("send_query_params", Member, 0, true),
            at("query", Member, 0, true),
            at("prepare", Member, 1, true),
            at("async_prepare", Member, 1, true),
        ],
    },
    SqlTextApi {
        languages: RUBY,
        library: "mysql2",
        detect: &["mysql2"],
        markers: &[],
        calls: &[at("query", Member, 0, true), at("prepare", Member, 0, true)],
    },
    SqlTextApi {
        languages: RUBY,
        library: "sqlite3",
        detect: &["sqlite3"],
        markers: &[],
        calls: &[
            at("execute", Member, 0, true),
            at("execute2", Member, 0, true),
            at("execute_batch", Member, 0, true),
            at("execute_batch2", Member, 0, true),
            at("query", Member, 0, true),
            at("prepare", Member, 0, true),
            at("get_first_row", Member, 0, true).with_group(Read),
            at("get_first_value", Member, 0, true).with_group(Read),
        ],
    },
    // `DB["…"]` (the `[]` site), `DB.run`, `fetch`: literal text only,
    // and (`[]`, `fetch`) more than one word, since a hash read takes a
    // string too.
    SqlTextApi {
        languages: RUBY,
        library: "sequel",
        detect: &["sequel"],
        markers: &[],
        calls: &[
            at("[]", Member, 0, false).with_group(Read),
            at("fetch", Member, 0, false).with_group(Read),
            at("run", Member, 0, false),
            fragment("lit", Receiver(&["Sequel"])),
        ],
    },
    // ActiveRecord: Rails autoloads it, so a model or migration names it
    // (`< ApplicationRecord`, `ActiveRecord::Migration`) rather than
    // requiring it. `where("…")` counts only when the fragment reads as
    // SQL (a comparison, a placeholder or an SQL operator word).
    SqlTextApi {
        languages: RUBY,
        library: "activerecord",
        detect: &["active_record", "activerecord", "rails"],
        markers: &[
            "ActiveRecord",
            "ApplicationRecord",
            "find_by_sql",
            "count_by_sql",
        ],
        calls: &[
            at("find_by_sql", Any, 0, true).with_group(Read),
            at("count_by_sql", Any, 0, true).with_group(Read),
            at("execute", Receiver(&["connection"]), 0, true),
            at("exec_query", Receiver(&["connection"]), 0, true),
            at("exec_update", Receiver(&["connection"]), 0, true).with_group(Write),
            at("exec_delete", Receiver(&["connection"]), 0, true).with_group(Write),
            at("exec_insert", Receiver(&["connection"]), 0, true).with_group(Write),
            at("select_all", Receiver(&["connection"]), 0, true).with_group(Read),
            at("select_one", Receiver(&["connection"]), 0, true).with_group(Read),
            at("select_rows", Receiver(&["connection"]), 0, true).with_group(Read),
            at("select_value", Receiver(&["connection"]), 0, true).with_group(Read),
            at("select_values", Receiver(&["connection"]), 0, true).with_group(Read),
            // A migration's own `execute "…"`.
            at("execute", Any, 0, false),
            fragment("sql", Receiver(&["Arel"])),
            fragment("where", Any),
        ],
    },
    // ---- Rust ----
    SqlTextApi {
        languages: RUST,
        library: "sqlx",
        detect: &["sqlx"],
        markers: &["sqlx::"],
        calls: &[
            // Macros: the token tree's first string literal.
            stmt("query!", Any, false),
            stmt("query_as!", Any, false).with_group(Read),
            stmt("query_scalar!", Any, false).with_group(Read),
            stmt("query_unchecked!", Any, false),
            stmt("query_as_unchecked!", Any, false).with_group(Read),
            stmt("query_scalar_unchecked!", Any, false).with_group(Read),
            // Functions: through the crate path, or bare (imported) with
            // literal text, since `.query(…)` is also reqwest's.
            stmt("query", Receiver(&["sqlx"]), true),
            stmt("query_as", Receiver(&["sqlx"]), true).with_group(Read),
            stmt("query_scalar", Receiver(&["sqlx"]), true).with_group(Read),
            stmt("query_with", Receiver(&["sqlx"]), true),
            stmt("query_as_with", Receiver(&["sqlx"]), true).with_group(Read),
            stmt("raw_sql", Receiver(&["sqlx"]), true),
            stmt("query", Any, false),
            stmt("query_as", Any, false).with_group(Read),
            stmt("query_scalar", Any, false).with_group(Read),
            stmt("raw_sql", Any, false),
            stmt("new", Receiver(&["QueryBuilder"]), false),
        ],
    },
    SqlTextApi {
        languages: RUST,
        library: "diesel",
        detect: &["diesel"],
        markers: &["diesel::"],
        calls: &[stmt("sql_query", Any, true), fragment("sql", Any)],
    },
    SqlTextApi {
        languages: RUST,
        library: "rusqlite",
        detect: &["rusqlite"],
        markers: &["rusqlite::"],
        calls: RUSQLITE,
    },
    SqlTextApi {
        languages: RUST,
        library: "duckdb",
        detect: &["duckdb"],
        markers: &["duckdb::"],
        calls: RUSQLITE,
    },
    SqlTextApi {
        languages: RUST,
        library: "tokio-postgres",
        detect: &[
            "tokio_postgres",
            "postgres",
            "deadpool_postgres",
            "bb8_postgres",
        ],
        markers: &["tokio_postgres::", "deadpool_postgres::"],
        calls: &[
            stmt("query", Member, true).with_group(Read),
            stmt("query_one", Member, true).with_group(Read),
            stmt("query_opt", Member, true).with_group(Read),
            stmt("query_raw", Member, true).with_group(Read),
            stmt("query_typed", Member, true).with_group(Read),
            stmt("execute", Member, true),
            stmt("execute_raw", Member, true),
            stmt("prepare", Member, true),
            stmt("prepare_cached", Member, true),
            stmt("prepare_typed", Member, true),
            stmt("batch_execute", Member, true),
            stmt("simple_query", Member, true),
            stmt("copy_in", Member, true).with_group(Write),
            stmt("copy_out", Member, true).with_group(Read),
        ],
    },
    SqlTextApi {
        languages: RUST,
        library: "sea-orm",
        detect: &["sea_orm"],
        markers: &["sea_orm::"],
        calls: &[
            at("from_string", Receiver(&["Statement"]), 1, true),
            at("from_sql_and_values", Receiver(&["Statement"]), 1, true),
            stmt("execute_unprepared", Member, true),
        ],
    },
    SqlTextApi {
        languages: RUST,
        library: "mysql",
        detect: &["mysql", "mysql_async"],
        markers: &["mysql_async::"],
        calls: &[
            stmt("query", Member, true).with_group(Read),
            stmt("query_drop", Member, true),
            stmt("query_first", Member, true).with_group(Read),
            stmt("query_iter", Member, true),
            stmt("query_map", Member, true).with_group(Read),
            stmt("query_fold", Member, true).with_group(Read),
            stmt("exec", Member, true).with_group(Read),
            stmt("exec_drop", Member, true),
            stmt("exec_first", Member, true).with_group(Read),
            stmt("exec_iter", Member, true),
            stmt("exec_map", Member, true).with_group(Read),
            stmt("exec_batch", Member, true),
            stmt("prep", Member, true),
        ],
    },
    SqlTextApi {
        languages: RUST,
        library: "tiberius",
        detect: &["tiberius"],
        markers: &["tiberius::"],
        calls: &[
            stmt("query", Member, true).with_group(Read),
            stmt("execute", Member, true),
            stmt("simple_query", Member, true),
            stmt("new", Receiver(&["Query"]), true),
        ],
    },
    // ---- C, C++, Objective-C (and Swift through `import SQLite3`) ----
    SqlTextApi {
        languages: C_FAMILY_SWIFT,
        library: "sqlite3",
        detect: &["sqlite3", "sqlite3ext", "SQLite3", "CSQLite", "SQLCipher"],
        markers: &["sqlite3_exec", "sqlite3_prepare", "sqlite3_get_table"],
        calls: SQLITE_C,
    },
    SqlTextApi {
        languages: C_FAMILY,
        library: "libpq",
        detect: &["libpq-fe", "postgresql/libpq-fe", "libpq"],
        markers: &["PQexec", "PQsendQuery", "PQprepare", "PQsendPrepare"],
        calls: &[
            at("PQexec", Any, 1, true),
            at("PQexecParams", Any, 1, true),
            at("PQsendQuery", Any, 1, true),
            at("PQsendQueryParams", Any, 1, true),
            at("PQprepare", Any, 2, true),
            at("PQsendPrepare", Any, 2, true),
        ],
    },
    SqlTextApi {
        languages: C_FAMILY,
        library: "mysql",
        detect: &["mysql", "mariadb/mysql"],
        markers: &["mysql_query", "mysql_real_query", "mysql_stmt_prepare"],
        calls: &[
            at("mysql_query", Any, 1, true),
            at("mysql_real_query", Any, 1, true),
            at("mysql_send_query", Any, 1, true),
            at("mysql_stmt_prepare", Any, 1, true),
        ],
    },
    SqlTextApi {
        languages: C_FAMILY,
        library: "odbc",
        detect: &["sql", "sqlext", "sqltypes", "sqlucode"],
        markers: &["SQLExecDirect", "SQLPrepare"],
        calls: &[
            at("SQLExecDirect", Any, 1, true),
            at("SQLExecDirectA", Any, 1, true),
            at("SQLExecDirectW", Any, 1, true),
            at("SQLPrepare", Any, 1, true),
            at("SQLPrepareA", Any, 1, true),
            at("SQLPrepareW", Any, 1, true),
        ],
    },
    SqlTextApi {
        languages: CPP,
        library: "qt-sql",
        detect: &["QSqlQuery", "QtSql", "QSqlDatabase", "QSqlQueryModel"],
        markers: &[],
        calls: &[
            // `QSqlQuery q("…")`, `new QSqlQuery("…")`, a temporary: literal
            // text, since `QSqlQuery q(db)` takes a database.
            stmt("QSqlQuery", Any, false),
            stmt("exec", Member, true),
            stmt("prepare", Member, true),
            stmt("setQuery", Member, false).with_group(Read),
        ],
    },
    SqlTextApi {
        languages: CPP,
        library: "libpqxx",
        detect: &["pqxx"],
        markers: &[],
        calls: &[
            stmt("exec", Member, true),
            stmt("exec0", Member, true),
            stmt("exec1", Member, true).with_group(Read),
            stmt("exec_n", Member, true).with_group(Read),
            stmt("exec_params", Member, true),
            stmt("exec_params0", Member, true),
            stmt("exec_params1", Member, true).with_group(Read),
            stmt("query", Member, true).with_group(Read),
            stmt("query1", Member, true).with_group(Read),
            stmt("query_n", Member, true).with_group(Read),
            stmt("query_value", Member, true).with_group(Read),
            stmt("for_query", Member, true).with_group(Read),
            at("prepare", Member, 1, true),
        ],
    },
    // SOCI's `sql << "…"`: literal text only, so a stream write of a
    // variable is never one.
    SqlTextApi {
        languages: CPP,
        library: "soci",
        detect: &["soci"],
        markers: &[],
        calls: &[stmt("<<", Member, false)],
    },
    SqlTextApi {
        languages: CPP,
        library: "SQLiteCpp",
        detect: &["SQLiteCpp"],
        markers: &[],
        calls: &[
            at("Statement", Any, 1, false),
            stmt("exec", Member, true),
            stmt("execAndGet", Member, true).with_group(Read),
        ],
    },
    // FMDB: `[db executeQuery:@"…"]` (the first keyword's argument), and
    // Swift's `db.executeQuery("…", values:)`.
    SqlTextApi {
        languages: &["objc", "swift"],
        library: "FMDB",
        detect: &["FMDB", "FMDatabase", "FMDatabaseQueue", "FMDatabasePool"],
        markers: &["executeQuery:", "executeUpdate:"],
        calls: &[
            stmt("executeQuery", Member, true).with_group(Read),
            stmt("executeUpdate", Member, true),
            stmt("executeStatements", Member, true),
        ],
    },
    // ---- Swift ----
    SqlTextApi {
        languages: SWIFT,
        library: "GRDB",
        detect: &["GRDB", "GRDBQuery"],
        markers: &[],
        calls: &[
            kw("execute", Member, &["sql", "literal"], KEYWORD_ONLY, true),
            kw("fetchAll", Any, &["sql", "literal"], KEYWORD_ONLY, true).with_group(Read),
            kw("fetchOne", Any, &["sql", "literal"], KEYWORD_ONLY, true).with_group(Read),
            kw("fetchCursor", Any, &["sql", "literal"], KEYWORD_ONLY, true)
                .with_group(Read),
            kw("fetchSet", Any, &["sql", "literal"], KEYWORD_ONLY, true).with_group(Read),
            kw(
                "makeStatement",
                Member,
                &["sql", "literal"],
                KEYWORD_ONLY,
                true,
            ),
            kw(
                "cachedStatement",
                Member,
                &["sql", "literal"],
                KEYWORD_ONLY,
                true,
            ),
            kw("SQLRequest", Any, &["sql", "literal"], 0, false).with_group(Read),
            kw("SQL", Any, &["sql"], 0, false),
        ],
    },
    // SQLite.swift: `db.run("…")`, `db.prepare("…")`; both also take query
    // builder values, so literal text only, except `execute` (text only).
    SqlTextApi {
        languages: SWIFT,
        library: "SQLite.swift",
        detect: &["SQLite"],
        markers: &[],
        calls: &[
            stmt("run", Member, false),
            stmt("prepare", Member, false),
            stmt("scalar", Member, false).with_group(Read),
            stmt("execute", Member, true),
        ],
    },
    // PostgresNIO and SQLKit: an interpolation in the literal is a bound
    // parameter (`PostgresQuery`, `SQLQueryString`), unless written
    // `\(unsafeRaw:)`/`\(raw:)`.
    SqlTextApi {
        languages: SWIFT,
        library: "PostgresNIO",
        detect: &["PostgresNIO"],
        markers: &[],
        calls: &[
            stmt("query", Member, true),
            stmt("simpleQuery", Member, true),
        ],
    },
    SqlTextApi {
        languages: SWIFT,
        library: "SQLKit",
        detect: &[
            "SQLKit",
            "FluentSQL",
            "PostgresKit",
            "MySQLKit",
            "SQLiteKit",
        ],
        markers: &[],
        calls: &[stmt("raw", Member, true)],
    },
    // ---- Dart ----
    SqlTextApi {
        languages: DART,
        library: "sqflite",
        detect: &[
            "package:sqflite",
            "package:sqflite_common",
            "package:sqflite_common_ffi",
            "package:sqflite_sqlcipher",
        ],
        markers: &[],
        calls: &[
            stmt("rawQuery", Member, true).with_group(Read),
            stmt("rawQueryCursor", Member, true).with_group(Read),
            stmt("rawInsert", Member, true).with_group(Write),
            stmt("rawUpdate", Member, true).with_group(Write),
            stmt("rawDelete", Member, true).with_group(Write),
            stmt("execute", Member, true),
        ],
    },
    SqlTextApi {
        languages: DART,
        library: "drift",
        detect: &["package:drift", "package:moor"],
        markers: &[],
        calls: &[
            stmt("customSelect", Any, true).with_group(Read),
            stmt("customStatement", Any, true),
            stmt("customUpdate", Any, true).with_group(Write),
            stmt("customInsert", Any, true).with_group(Write),
        ],
    },
    SqlTextApi {
        languages: DART,
        library: "sqlite3",
        detect: &[
            "package:sqlite3",
            "package:sqlite_async",
            "package:powersync",
        ],
        markers: &[],
        calls: &[
            stmt("execute", Member, true),
            stmt("select", Member, false).with_group(Read),
            stmt("prepare", Member, true),
            stmt("getAll", Member, true).with_group(Read),
            stmt("getOptional", Member, true).with_group(Read),
            stmt("get", Member, false).with_group(Read),
        ],
    },
    SqlTextApi {
        languages: DART,
        library: "postgres",
        detect: &["package:postgres"],
        markers: &[],
        calls: &[
            stmt("execute", Member, true),
            stmt("query", Member, true).with_group(Read),
            stmt("mappedResultsQuery", Member, true).with_group(Read),
            stmt("prepare", Member, true),
        ],
    },
    SqlTextApi {
        languages: DART,
        library: "mysql1",
        detect: &["package:mysql1", "package:mysql_client"],
        markers: &[],
        calls: &[
            stmt("query", Member, true),
            stmt("queryMulti", Member, true),
            stmt("execute", Member, true),
            stmt("prepare", Member, true),
        ],
    },
];
