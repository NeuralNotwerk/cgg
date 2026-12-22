//! Database APIs that carry SQL text, per language and library
//! (`SQL_TEXT_APIS`), read by `cgg_lang::sql_text`.
//!
//! A call counts as a call to a SQL database only when
//!
//! 1. the file imports one of the row's `detect` prefixes (or names one
//!    of its `markers`, method names no other library uses, such as
//!    Prisma's `$queryRaw`), and
//! 2. its callee's last segment is one of the row's `calls` in the
//!    receiver shape the call states, and
//! 3. the text it is handed reads as SQL: a literal (or a concatenation of
//!    literals and same-file constants, or a template whose holes are
//!    read as `?`) that starts with a statement keyword
//!    (`SQL_STATEMENT_KEYWORDS`), a fragment for a `Fragment`/`Template`
//!    row, a procedure name for a `Procedure` row, or text computed at run
//!    time when the call row is `computed`.
//!
//! A later wave adds a language by adding rows here (and, when its shapes
//! are new, a reader in `cgg_lang::sql_text`), then removing the language
//! from `SQL_PENDING`.

/// Where a call's receiver must be.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SqlShape {
    /// Bare (`text("…")`) or through any receiver (`sa.text("…")`).
    Any,
    /// Through a receiver only (`cur.execute(…)`).
    Member,
    /// Through a receiver whose last segment is one of these
    /// (`Model.objects.raw(…)`).
    Receiver(&'static [&'static str]),
    /// A tagged template (`` sql`…` ``, `` prisma.$queryRaw`…` ``): the
    /// template is the text, and its holes are bound parameters.
    Tag,
    /// A construction (`new SqlCommand("…", c)`, `QSqlQuery("…")`).
    Construct,
    /// An annotation or decorator (`@Query("…")`): the annotated
    /// declaration is the host (`cgg_lang::sql_text::jvm`).
    Annotation,
    /// An assignment to a member of this name (`cmd.CommandText = "…"`).
    Property,
}

/// Where the SQL text is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SqlText {
    /// A statement: the argument passed under one of `keywords`, else the
    /// positional argument `index`; when that argument is an object
    /// literal, its value under one of `fields` (`{ text: "…" }`). For an
    /// `Annotation`, `fields` instead names boolean elements that must be
    /// written `true` (`nativeQuery`).
    Arg {
        index: u8,
        keywords: &'static [&'static str],
        fields: &'static [&'static str],
    },
    /// A fragment of a statement (`whereRaw("id = ?")`): no statement
    /// keyword is needed; the verb is `FRAGMENT`.
    Fragment {
        index: u8,
        keywords: &'static [&'static str],
    },
    /// A stored procedure's name (`callproc("p")`, `request.execute("p")`).
    Procedure {
        index: u8,
        keywords: &'static [&'static str],
    },
    /// The tagged template itself; `fragment` admits text that does not
    /// start with a statement keyword.
    Template { fragment: bool },
    /// The value assigned (`Property` shape).
    Assigned,
}

/// One call of a database API.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SqlCall {
    /// The callee's last segment as written (`execute`, `$queryRaw`,
    /// `sql`), the constructed type, the annotation or the member.
    pub callee: &'static str,
    pub shape: SqlShape,
    pub text: SqlText,
    /// Whether text computed at run time with no literal statement head
    /// (`cur.execute(q)`, `q` a parameter) still makes the call a SQL call.
    /// Off for names other libraries use with non-SQL arguments
    /// (`run`, `all`, `get`) and for APIs that also take query-builder
    /// objects (SQLAlchemy `execute(select(…))`).
    pub computed: bool,
    /// The statement group the function's own name fixes, where the
    /// library's documentation does (Spring `queryForList` reads,
    /// `executemany` writes) and the corpus agrees: "returns rows" is not
    /// "read", since such a function also runs `INSERT … RETURNING`. A row
    /// keeps a group only when at most 5% and at most 2 of its
    /// literal-text sites over the corpus repos that use a SQL library name
    /// a statement outside it, or, with fewer than 5 such sites, when the
    /// documentation names the statement kind, not merely the result
    /// (0.20.1; shares in each table's comments). Used only when the text names no statement (it is built
    /// at run time, or a fragment), and then marked inferred; when the
    /// text names one, the text wins and a disagreement is recorded.
    /// `None` for a function that runs any statement (`execute`).
    pub group: Option<SqlGroup>,
}

impl SqlCall {
    /// The same call with the group its name fixes ([`SqlCall::group`]).
    pub const fn with_group(self, group: SqlGroup) -> SqlCall {
        SqlCall {
            group: Some(group),
            ..self
        }
    }
}

/// What a SQL statement does, coarsely: the statement group a labelled
/// call is put in (`sql-read`, `sql-write`, … on the calling function;
/// `groups` on an `--externals` `sql` site).
#[derive(
    Clone,
    Copy,
    Debug,
    PartialEq,
    Eq,
    Hash,
    PartialOrd,
    Ord,
    serde::Serialize,
    serde::Deserialize,
)]
#[serde(rename_all = "kebab-case")]
pub enum SqlGroup {
    /// Reads rows or metadata (`SELECT`, `SHOW`).
    Read,
    /// Changes rows (`INSERT`, `UPDATE`, `DELETE`, `MERGE`, `TRUNCATE`).
    Write,
    /// Changes the schema or privileges (`CREATE`, `ALTER`, `DROP`,
    /// `GRANT`).
    Schema,
    /// Calls a stored procedure (`CALL p`, `EXEC p`, `callproc("p")`).
    Proc,
    /// Transaction control (`BEGIN`, `COMMIT`, `ROLLBACK`).
    Transaction,
}

impl SqlGroup {
    /// Every group, in canonical order.
    pub const ALL: [SqlGroup; 5] = [
        SqlGroup::Read,
        SqlGroup::Write,
        SqlGroup::Schema,
        SqlGroup::Proc,
        SqlGroup::Transaction,
    ];

    /// The stable slug used in labels, view-ref details, JSON and on the
    /// command line.
    pub fn slug(self) -> &'static str {
        match self {
            SqlGroup::Read => "read",
            SqlGroup::Write => "write",
            SqlGroup::Schema => "schema",
            SqlGroup::Proc => "proc",
            SqlGroup::Transaction => "transaction",
        }
    }

    /// Parse a slug.
    pub fn from_slug(s: &str) -> Option<SqlGroup> {
        SqlGroup::ALL.into_iter().find(|g| g.slug() == s)
    }
}

impl std::fmt::Display for SqlGroup {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.slug())
    }
}

/// Statement verbs whose group the verb alone fixes. Verbs that need the
/// words after them are in [`SQL_CONTEXT_VERBS`]; every other verb
/// (`PRAGMA`, `SET`, `EXPLAIN`, `VACUUM`, `USE`, `DO`, `DECLARE`, `LOCK`,
/// …) has no group: what it does is configuration, maintenance or
/// depends on the dialect.
///
/// `TRUNCATE` is a write: it removes every row and leaves the table's
/// definition as it was (some dialects file it under DDL).
pub const SQL_VERB_GROUPS: &[(&str, SqlGroup)] = &[
    ("SELECT", SqlGroup::Read),
    ("VALUES", SqlGroup::Read),
    ("TABLE", SqlGroup::Read),
    ("SHOW", SqlGroup::Read),
    ("DESCRIBE", SqlGroup::Read),
    ("INSERT", SqlGroup::Write),
    ("UPDATE", SqlGroup::Write),
    ("DELETE", SqlGroup::Write),
    ("MERGE", SqlGroup::Write),
    ("REPLACE", SqlGroup::Write),
    ("UPSERT", SqlGroup::Write),
    ("TRUNCATE", SqlGroup::Write),
    ("CREATE", SqlGroup::Schema),
    ("ALTER", SqlGroup::Schema),
    ("DROP", SqlGroup::Schema),
    ("COMMENT", SqlGroup::Schema),
    ("GRANT", SqlGroup::Schema),
    ("REVOKE", SqlGroup::Schema),
    ("CALL", SqlGroup::Proc),
    ("COMMIT", SqlGroup::Transaction),
    ("ROLLBACK", SqlGroup::Transaction),
    ("SAVEPOINT", SqlGroup::Transaction),
    ("RELEASE", SqlGroup::Transaction),
];

/// Verbs whose group the words after them decide, read by
/// `cgg_lang::plugins::sql::read_text`: `WITH` (its main statement, plus
/// `write` for a data-modifying CTE), `COPY` (`FROM` writes, `TO` reads,
/// `COPY INTO` none), `BEGIN` (a transaction, or a block: none), `START
/// TRANSACTION`, `SET TRANSACTION`, `LOAD DATA` (write), `EXEC p` and
/// `EXECUTE p` (proc; `EXEC (@sql)`, `EXECUTE IMMEDIATE` and `EXECUTE
/// plan(…)` none).
pub const SQL_CONTEXT_VERBS: &[&str] = &[
    "WITH", "COPY", "BEGIN", "START", "SET", "LOAD", "EXEC", "EXECUTE",
];

/// The group a statement verb (uppercase) fixes by itself.
pub fn sql_verb_group(verb: &str) -> Option<SqlGroup> {
    SQL_VERB_GROUPS
        .iter()
        .find(|(v, _)| *v == verb)
        .map(|(_, g)| *g)
}

/// One library: the import evidence and its calls.
#[derive(Clone, Copy, Debug)]
pub struct SqlTextApi {
    /// Plugin ids the row applies to.
    pub languages: &'static [&'static str],
    /// The library, as the `sql-call:<library>` attribute and the
    /// `--externals` `sql` exit name it.
    pub library: &'static str,
    /// Import or include prefixes (matched on `.`, `/`, `:` boundaries).
    pub detect: &'static [&'static str],
    /// Callee names that are evidence of the library by themselves, read
    /// when no `detect` prefix is imported (the client is often created
    /// in another file and imported from there).
    pub markers: &'static [&'static str],
    pub calls: &'static [SqlCall],
}

const fn stmt(callee: &'static str, shape: SqlShape, computed: bool) -> SqlCall {
    SqlCall {
        callee,
        shape,
        text: SqlText::Arg {
            index: 0,
            keywords: &[],
            fields: &[],
        },
        computed,
        group: None,
    }
}

const fn stmt_kw(
    callee: &'static str,
    keywords: &'static [&'static str],
    computed: bool,
) -> SqlCall {
    SqlCall {
        callee,
        shape: SqlShape::Member,
        text: SqlText::Arg {
            index: 0,
            keywords,
            fields: &[],
        },
        computed,
        group: None,
    }
}

/// `x.m(sql)` or `x.m({ text|sql: … })`.
const fn stmt_obj(
    callee: &'static str,
    fields: &'static [&'static str],
    computed: bool,
) -> SqlCall {
    SqlCall {
        callee,
        shape: SqlShape::Member,
        text: SqlText::Arg {
            index: 0,
            keywords: &[],
            fields,
        },
        computed,
        group: None,
    }
}

const fn proc_name(callee: &'static str, keywords: &'static [&'static str]) -> SqlCall {
    SqlCall {
        callee,
        shape: SqlShape::Member,
        text: SqlText::Procedure { index: 0, keywords },
        computed: true,
        group: None,
    }
}

const fn fragment(callee: &'static str, shape: SqlShape) -> SqlCall {
    SqlCall {
        callee,
        shape,
        text: SqlText::Fragment {
            index: 0,
            keywords: &[],
        },
        computed: false,
        group: None,
    }
}

const fn tag(callee: &'static str, fragment: bool) -> SqlCall {
    SqlCall {
        callee,
        shape: SqlShape::Tag,
        text: SqlText::Template { fragment },
        computed: false,
        group: None,
    }
}

use SqlGroup::{Read, Write};
use SqlShape::{Any, Member};

mod dotnet_go_php;
mod jvm;
mod native;
mod scripting;
pub use dotnet_go_php::{
    SQL_DRIVER_CURSOR_NAMES, SQL_DRIVER_HANDOVER_METHODS, SQL_DRIVER_OBJECT_METHODS,
    SQL_ERROR_MODULES, SQL_ERROR_NAME_SUFFIXES, SQL_IMPORTS_NOT_THE_LIBRARY,
    STORED_PROCEDURE_MARKER,
};

/// Every table of rows: the core's, then one per later wave.
const TABLES: &[&[SqlTextApi]] = &[
    SQL_TEXT_APIS,
    jvm::APIS,
    native::NATIVE_APIS,
    scripting::SCRIPTING_APIS,
    dotnet_go_php::APIS,
];

const PY: &[&str] = &["python"];
const JS: &[&str] = &["javascript", "typescript"];

/// Python DB-API 2.0 cursors and connections (PEP 249). `executemany`
/// (write): 67 literal sites over the corpus, every one a data change
/// (one statement per parameter row; DDL takes no parameters).
const DB_API: &[SqlCall] = &[
    stmt("execute", Member, true),
    stmt("executemany", Member, true).with_group(Write),
    proc_name("callproc", &["procname"]),
];

/// asyncpg, aiosqlite, aiomysql, aiopg connections and pools. asyncpg
/// `fetch`/`fetchrow`/`fetchval` (read): 17 literal sites, none outside
/// read.
const PY_ASYNC: &[SqlCall] = &[
    stmt("execute", Member, true),
    stmt("executemany", Member, true).with_group(Write),
    stmt("executescript", Member, true),
    stmt("fetch", Member, true).with_group(Read),
    stmt("fetchrow", Member, true).with_group(Read),
    stmt("fetchval", Member, true).with_group(Read),
    stmt("prepare", Member, true),
    stmt("cursor", Member, false),
    proc_name("callproc", &["procname"]),
];

/// sqlite3, node-sqlite3 and the `sqlite` wrapper: `run`/`all`/`get`/
/// `each` take non-SQL arguments elsewhere, so they need literal text.
/// No groups: `get`/`all`/`each` "run the SQL query … and call the
/// callback" with its rows, any statement, `run` retrieves no result data,
/// and `exec` "runs all SQL queries in the supplied string".
const JS_SQLITE: &[SqlCall] = &[
    stmt("exec", Member, true),
    stmt("prepare", Member, true),
    stmt("run", Member, false),
    stmt("all", Member, false),
    stmt("get", Member, false),
    stmt("each", Member, false),
];

const KNEX_FRAGMENTS: &[SqlCall] = &[
    stmt("raw", Member, true),
    fragment("whereRaw", Member),
    fragment("orWhereRaw", Member),
    fragment("andWhereRaw", Member),
    fragment("havingRaw", Member),
    fragment("orHavingRaw", Member),
    fragment("selectRaw", Member).with_group(Read),
    fragment("orderByRaw", Member),
    fragment("groupByRaw", Member),
    fragment("joinRaw", Member),
    fragment("fromRaw", Member),
];

/// Every SQL-carrying API cgg reads, per language and library; later
/// waves' rows are in the submodules (`TABLES`), read through
/// [`sql_text_apis`].
pub const SQL_TEXT_APIS: &[SqlTextApi] = &[
    // ---- Python ----
    SqlTextApi {
        languages: PY,
        library: "sqlite3",
        detect: &["sqlite3"],
        markers: &[],
        calls: &[
            stmt("execute", Member, true),
            stmt("executemany", Member, true).with_group(Write),
            stmt("executescript", Member, true),
        ],
    },
    SqlTextApi {
        languages: PY,
        library: "psycopg2",
        detect: &["psycopg2"],
        markers: &[],
        calls: &[
            stmt("execute", Member, true),
            stmt("executemany", Member, true).with_group(Write),
            proc_name("callproc", &["procname"]),
            stmt("execute_values", Any, true),
            stmt("execute_batch", Any, true),
            stmt("SQL", Any, false),
        ],
    },
    SqlTextApi {
        languages: PY,
        library: "psycopg",
        detect: &["psycopg", "psycopg_pool"],
        markers: &[],
        calls: &[
            stmt("execute", Member, true),
            stmt("executemany", Member, true).with_group(Write),
            stmt("SQL", Any, false),
        ],
    },
    SqlTextApi {
        languages: PY,
        library: "pymysql",
        detect: &["pymysql"],
        markers: &[],
        calls: DB_API,
    },
    SqlTextApi {
        languages: PY,
        library: "MySQLdb",
        detect: &["MySQLdb"],
        markers: &[],
        calls: DB_API,
    },
    SqlTextApi {
        languages: PY,
        library: "mysql.connector",
        detect: &["mysql.connector"],
        markers: &[],
        calls: DB_API,
    },
    SqlTextApi {
        languages: PY,
        library: "oracledb",
        detect: &["oracledb", "cx_Oracle"],
        markers: &[],
        calls: &[
            stmt("execute", Member, true),
            stmt("executemany", Member, true).with_group(Write),
            proc_name("callproc", &["name"]),
            proc_name("callfunc", &["name"]),
        ],
    },
    SqlTextApi {
        languages: PY,
        library: "pyodbc",
        detect: &["pyodbc"],
        markers: &[],
        calls: DB_API,
    },
    SqlTextApi {
        languages: PY,
        library: "duckdb",
        detect: &["duckdb"],
        markers: &[],
        calls: &[
            stmt("execute", Member, true),
            stmt("executemany", Member, true).with_group(Write),
            stmt("sql", Member, true),
            stmt("query", Member, true),
        ],
    },
    SqlTextApi {
        languages: PY,
        library: "asyncpg",
        detect: &["asyncpg"],
        markers: &[],
        calls: PY_ASYNC,
    },
    SqlTextApi {
        languages: PY,
        library: "aiosqlite",
        detect: &["aiosqlite"],
        markers: &[],
        calls: PY_ASYNC,
    },
    SqlTextApi {
        languages: PY,
        library: "aiomysql",
        detect: &["aiomysql"],
        markers: &[],
        calls: PY_ASYNC,
    },
    SqlTextApi {
        languages: PY,
        library: "aiopg",
        detect: &["aiopg"],
        markers: &[],
        calls: PY_ASYNC,
    },
    // SQLAlchemy: `text()` carries SQL; `execute` only literal text (2.0
    // hands it `select(…)` objects).
    SqlTextApi {
        languages: PY,
        library: "sqlalchemy",
        detect: &["sqlalchemy"],
        markers: &[],
        calls: &[
            stmt("text", Any, true),
            stmt("exec_driver_sql", Member, true),
            stmt("execute", Member, false),
        ],
    },
    SqlTextApi {
        languages: PY,
        library: "django",
        detect: &["django.db"],
        markers: &[],
        calls: &[
            stmt("execute", Member, true),
            stmt("executemany", Member, true).with_group(Write),
            proc_name("callproc", &["procname"]),
            stmt("raw", SqlShape::Receiver(&["objects"]), true).with_group(Read),
            stmt("RawSQL", Any, false),
        ],
    },
    SqlTextApi {
        languages: PY,
        library: "pandas",
        detect: &["pandas"],
        markers: &[],
        calls: &[
            SqlCall {
                callee: "read_sql",
                shape: Any,
                text: SqlText::Arg {
                    index: 0,
                    keywords: &["sql"],
                    fields: &[],
                },
                computed: true,
                group: Some(Read),
            },
            SqlCall {
                callee: "read_sql_query",
                shape: Any,
                text: SqlText::Arg {
                    index: 0,
                    keywords: &["sql"],
                    fields: &[],
                },
                computed: true,
                group: Some(Read),
            },
        ],
    },
    SqlTextApi {
        languages: PY,
        library: "pyspark",
        detect: &["pyspark"],
        markers: &[],
        calls: &[stmt_kw("sql", &["sqlQuery"], true)],
    },
    SqlTextApi {
        languages: PY,
        library: "peewee",
        detect: &["peewee", "playhouse"],
        markers: &[],
        calls: &[
            stmt("execute_sql", Member, true),
            stmt("raw", Member, false),
        ],
    },
    SqlTextApi {
        languages: PY,
        library: "records",
        detect: &["records"],
        markers: &[],
        calls: &[stmt("query", Member, true)],
    },
    SqlTextApi {
        languages: PY,
        library: "databases",
        detect: &["databases"],
        markers: &[],
        calls: &[
            stmt_kw("execute", &["query"], true),
            // No groups: `fetch_*`/`iterate` return the rows and
            // `execute_many` runs one statement per value set, of any
            // kind, and no literal site in the corpus says otherwise.
            stmt_kw("execute_many", &["query"], true),
            stmt_kw("fetch_all", &["query"], true),
            stmt_kw("fetch_one", &["query"], true),
            stmt_kw("fetch_val", &["query"], true),
            stmt_kw("iterate", &["query"], false),
        ],
    },
    // ---- JavaScript / TypeScript ----
    SqlTextApi {
        languages: JS,
        library: "pg",
        detect: &["pg", "pg-pool"],
        markers: &[],
        calls: &[stmt_obj("query", &["text"], true)],
    },
    SqlTextApi {
        languages: JS,
        library: "pg-promise",
        detect: &["pg-promise"],
        markers: &[],
        calls: &[
            stmt("query", Member, true),
            stmt("none", Member, false),
            stmt("one", Member, false),
            stmt("oneOrNone", Member, false),
            stmt("many", Member, false),
            stmt("manyOrNone", Member, false),
            stmt("any", Member, false),
            stmt("result", Member, false),
            stmt("multi", Member, false),
        ],
    },
    SqlTextApi {
        languages: JS,
        library: "mysql",
        detect: &["mysql"],
        markers: &[],
        calls: &[stmt_obj("query", &["sql"], true)],
    },
    SqlTextApi {
        languages: JS,
        library: "mysql2",
        detect: &["mysql2"],
        markers: &[],
        calls: &[
            stmt_obj("query", &["sql"], true),
            stmt_obj("execute", &["sql"], true),
        ],
    },
    SqlTextApi {
        languages: JS,
        library: "better-sqlite3",
        detect: &["better-sqlite3"],
        markers: &[],
        calls: &[stmt("prepare", Member, true), stmt("exec", Member, true)],
    },
    SqlTextApi {
        languages: JS,
        library: "sqlite3",
        detect: &["sqlite3", "sqlite"],
        markers: &[],
        calls: JS_SQLITE,
    },
    SqlTextApi {
        languages: JS,
        library: "node:sqlite",
        detect: &["node:sqlite"],
        markers: &[],
        calls: &[stmt("prepare", Member, true), stmt("exec", Member, true)],
    },
    SqlTextApi {
        languages: JS,
        library: "bun:sqlite",
        detect: &["bun:sqlite"],
        markers: &[],
        calls: &[
            stmt("query", Member, true),
            stmt("prepare", Member, true),
            stmt("exec", Member, true),
            stmt("run", Member, false),
        ],
    },
    SqlTextApi {
        languages: JS,
        library: "@libsql/client",
        detect: &["@libsql/client"],
        markers: &[],
        calls: &[stmt_obj("execute", &["sql"], true)],
    },
    SqlTextApi {
        languages: JS,
        library: "knex",
        detect: &["knex"],
        markers: &[],
        calls: KNEX_FRAGMENTS,
    },
    SqlTextApi {
        languages: JS,
        library: "sequelize",
        detect: &["sequelize", "sequelize-typescript"],
        markers: &[],
        calls: &[stmt("query", Member, true), fragment("literal", Member)],
    },
    SqlTextApi {
        languages: JS,
        library: "typeorm",
        detect: &["typeorm", "@nestjs/typeorm"],
        markers: &[],
        calls: &[stmt("query", Member, true)],
    },
    SqlTextApi {
        languages: JS,
        library: "prisma",
        detect: &["@prisma/client"],
        markers: &[
            "$queryRaw",
            "$executeRaw",
            "$queryRawUnsafe",
            "$executeRawUnsafe",
        ],
        // `$queryRaw*` "returns actual database records (for example,
        // SELECT)" (read: 23 literal sites, one a `WITH … SELECT` that
        // also writes); `$executeRaw*` "returns the number of affected
        // rows (UPDATE, DELETE)", yet 1 of its 12 literal sites was a
        // SELECT (8%): none.
        calls: &[
            tag("$queryRaw", false).with_group(Read),
            tag("$executeRaw", false),
            stmt("$queryRaw", Member, false).with_group(Read),
            stmt("$executeRaw", Member, false),
            stmt("$queryRawUnsafe", Member, true).with_group(Read),
            stmt("$executeRawUnsafe", Member, true),
        ],
    },
    // `` sql`…` `` tagged templates: a whole statement (postgres.js,
    // Slonik, Vercel/Neon) or a fragment of one (Drizzle, Kysely).
    SqlTextApi {
        languages: JS,
        library: "postgres",
        detect: &["postgres"],
        markers: &[],
        calls: &[tag("sql", true), stmt("unsafe", Member, true)],
    },
    SqlTextApi {
        languages: JS,
        library: "drizzle-orm",
        detect: &["drizzle-orm"],
        markers: &[],
        calls: &[tag("sql", true), fragment("raw", Member)],
    },
    SqlTextApi {
        languages: JS,
        library: "kysely",
        detect: &["kysely"],
        markers: &[],
        calls: &[tag("sql", true), fragment("raw", Member)],
    },
    SqlTextApi {
        languages: JS,
        library: "slonik",
        detect: &["slonik"],
        markers: &[],
        calls: &[tag("sql", true), tag("unsafe", true)],
    },
    SqlTextApi {
        languages: JS,
        library: "@vercel/postgres",
        detect: &["@vercel/postgres"],
        markers: &[],
        calls: &[tag("sql", true), stmt("query", Member, true)],
    },
    SqlTextApi {
        languages: JS,
        library: "@neondatabase/serverless",
        detect: &["@neondatabase/serverless"],
        markers: &[],
        calls: &[tag("sql", true), stmt("query", Member, true)],
    },
    SqlTextApi {
        languages: JS,
        library: "mssql",
        detect: &["mssql"],
        markers: &[],
        calls: &[
            stmt("query", Member, true),
            stmt("batch", Member, true),
            tag("query", true),
            proc_name("execute", &[]),
        ],
    },
    SqlTextApi {
        languages: JS,
        library: "duckdb",
        detect: &["duckdb", "@duckdb/node-api"],
        markers: &[],
        calls: &[
            stmt("run", Member, false),
            stmt("all", Member, false),
            stmt("exec", Member, true),
            stmt("prepare", Member, true),
        ],
    },
];

/// Words a SQL statement starts with. Words that also open ordinary
/// prose (`SHOW`, `SET`, `USE`, …, `SQL_PROSE_KEYWORDS`) count only when
/// written in capitals or when the text ends without sentence
/// punctuation.
pub const SQL_STATEMENT_KEYWORDS: &[&str] = &[
    "SELECT",
    "WITH",
    "INSERT",
    "UPDATE",
    "DELETE",
    "MERGE",
    "REPLACE",
    "UPSERT",
    "CALL",
    "EXEC",
    "EXECUTE",
    "CREATE",
    "ALTER",
    "DROP",
    "TRUNCATE",
    "PRAGMA",
    "BEGIN",
    "COMMIT",
    "ROLLBACK",
    "SAVEPOINT",
    "RELEASE",
    "VACUUM",
    "ANALYZE",
    "EXPLAIN",
    "SET",
    "SHOW",
    "GRANT",
    "REVOKE",
    "DECLARE",
    "LOCK",
    "COPY",
    "ATTACH",
    "DETACH",
    "REINDEX",
    "USE",
    "DESCRIBE",
    "VALUES",
    "START",
    "LISTEN",
    "NOTIFY",
    "UNLISTEN",
    "PREPARE",
    "DEALLOCATE",
    "COMMENT",
    "REFRESH",
    "CLUSTER",
    "DO",
    "TABLE",
    "LOAD",
    "INSTALL",
];

/// Words that make a fragment SQL when it has no space, operator or hole
/// (`DSL.condition("TRUE")`); any `SQL_STATEMENT_KEYWORDS` word counts too.
/// A bare name (`DSL.table("users")`, `Arel.sql("id")`) is not SQL text.
pub const SQL_FRAGMENT_KEYWORDS: &[&str] = &[
    "WHERE",
    "AND",
    "OR",
    "NOT",
    "NULL",
    "TRUE",
    "FALSE",
    "FROM",
    "JOIN",
    "ON",
    "AS",
    "IN",
    "IS",
    "LIKE",
    "ILIKE",
    "BETWEEN",
    "ORDER",
    "GROUP",
    "BY",
    "LIMIT",
    "OFFSET",
    "HAVING",
    "DISTINCT",
    "CASE",
    "WHEN",
    "THEN",
    "ELSE",
    "END",
    "ASC",
    "DESC",
    "EXISTS",
    "UNION",
    "DEFAULT",
    "CURRENT_TIMESTAMP",
    "CURRENT_DATE",
    "CURRENT_TIME",
    "LOCALTIMESTAMP",
    "NOW",
];

/// Statement keywords that also open English prose.
pub const SQL_PROSE_KEYWORDS: &[&str] = &[
    "SET", "SHOW", "USE", "DO", "START", "BEGIN", "VALUES", "DESCRIBE", "LOCK",
    "COMMENT", "ANALYZE", "EXPLAIN", "RELEASE", "REFRESH", "TABLE", "LOAD", "INSTALL",
    "REPLACE", "CALL", "COPY", "CLUSTER", "DELETE", "UPDATE", "SELECT", "CREATE", "DROP",
];

/// Languages with no SQL client in practice, or whose query language is
/// not SQL, and why. A language leaves this list when it gets rows.
pub const SQL_NA: &[(&str, &str)] = &[
    (
        "sql",
        "SQL files are the database side: their procedures are callables and their calls edges (`plugins/sql.rs`)",
    ),
    (
        "apex",
        "Salesforce's SOQL/SOSL (`[SELECT …]`, `Database.query`) is not SQL and reaches no SQL database",
    ),
    ("asm", "assembly has no database client"),
    ("verilog", "hardware description: no database client"),
    ("vhdl", "hardware description: no database client"),
    ("glsl", "shader code: no database client"),
    ("cmake", "build language: no database client"),
    ("starlark", "build language: no database client"),
    ("nix", "package language: no database client"),
    ("hcl", "infrastructure configuration: no database client"),
    ("fortran", "no SQL client in practice"),
    (
        "solidity",
        "contracts run on a chain, with no database client",
    ),
    ("ql", "CodeQL queries read a CodeQL database, not SQL"),
    ("lean", "no SQL client in practice"),
    ("proto", "interface language: declares no calls"),
    ("smithy", "interface language: declares no calls"),
    ("graphql", "interface language: declares no calls"),
    ("openapi", "interface language: declares no calls"),
    ("asyncapi", "interface language: declares no calls"),
    (
        "kivy",
        "Kivy rules call Python; the Python files they bind hold any SQL",
    ),
];

/// Languages the survey (`dev_docs/sql-host-languages.md`) gives SQL
/// clients that have no rows yet: later waves add their rows and remove
/// them here.
pub const SQL_PENDING: &[&str] = &[];

/// The rows for one language.
pub fn sql_text_apis(language: &str) -> impl Iterator<Item = &'static SqlTextApi> + '_ {
    TABLES
        .iter()
        .flat_map(|t| t.iter())
        .filter(move |a| a.languages.contains(&language))
}

/// Built-in functions of the common SQL dialects beyond `stdlib/sql.txt`
/// (`stdlib/sql_dialects.txt`), uppercase: read only for SQL text handed
/// to a database API from host code.
pub fn is_sql_dialect_builtin(upper: &str) -> bool {
    use std::collections::HashSet;
    use std::sync::OnceLock;
    static SET: OnceLock<HashSet<&'static str>> = OnceLock::new();
    SET.get_or_init(|| {
        include_str!("sql_dialects.txt")
            .lines()
            .map(str::trim)
            .filter(|l| !l.is_empty() && !l.starts_with('#'))
            .collect()
    })
    .contains(upper)
}
