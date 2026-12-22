//! SQL-carrying APIs of C#, F#, Go and PHP (`super::SQL_TEXT_APIS` reads
//! them through [`APIS`]).
//!
//! Shapes specific to these languages, read by
//! `cgg_lang::sql_text::dotnet_go_php`:
//!
//! - ADO.NET: a command's text is its constructor's first argument
//!   (`new SqlCommand("…", conn)`, a `Construct` row) or the value
//!   assigned to its `CommandText` (a `Property` row). The call that runs
//!   it (`cmd.ExecuteReader()`, a row whose text is `Assigned`) is the site
//!   for assigned text; an assignment no execute call of the same command
//!   follows in its function is a site of its own. A name with no spaces
//!   handed to a command or a Dapper call of a function that sets
//!   `CommandType.StoredProcedure` is a procedure's name.
//! - EF Core's `FromSql`/`FromSqlInterpolated`/`ExecuteSql…`/`SqlQuery`
//!   take a `FormattableString`: the holes of an interpolated string are
//!   bound parameters (a `Template` row on a call), never dynamic.
//! - Go: a first argument that is a `context.Context` (`ctx`,
//!   `r.Context()`) is skipped, so one row reads `Query(q)`,
//!   `QueryContext(ctx, q)` and pgx's `Query(ctx, q)`. GORM, bun, xorm and
//!   squirrel conditions (`Where("age > ?", n)`) are fragments only when
//!   the text reads as a condition (a `?`, a comparison or a SQL keyword).
//! - PHP has no import for its builtin classes and functions (PDO, mysqli,
//!   SQLite3, `pg_query`): those rows are gated by `markers` (`new PDO`,
//!   `PDO::`, a `PDO $x` parameter, the function names).
//!
//! Statement groups (`SqlCall::group`, `.with_group`) are set only where
//! the library's own documentation fixes what the function runs; each
//! family's comment gives the reason. A function documented for any
//! statement, or for statements that return no rows (DDL included), has
//! none. "Returns rows" is not "read": such a function also runs
//! `INSERT … RETURNING`, so a row keeps a group only when at most 5% and
//! at most 2 of its literal-text sites over the 218 corpus repos that use
//! a SQL library name a statement outside it (0.20.1; a function and its
//! `…Async`/`…Context` form, or a wrapper and the contract it embeds,
//! counted together), or, with fewer than 5 such sites, when its
//! documentation names the statement kind, not merely the result. Also
//! none: ADO.NET `ExecuteNonQuery` and `ExecuteScalar`, Dapper `Execute`,
//! EF Core `ExecuteSql*`, Go `Exec`, PDO `query`/`exec`, Laravel
//! `statement`, Doctrine `executeStatement`.

use super::SqlGroup::{Read, Write};
use super::SqlShape::{Any, Construct, Member, Property, Receiver};
use super::{SqlCall, SqlShape, SqlText, SqlTextApi, fragment, stmt, stmt_kw};

const CS: &[&str] = &["csharp", "fsharp"];
const GO: &[&str] = &["go"];
const PHP: &[&str] = &["php"];
const FS: &[&str] = &["fsharp"];

/// A statement at positional `index`.
const fn stmt_at(
    callee: &'static str,
    shape: SqlShape,
    index: u8,
    computed: bool,
) -> SqlCall {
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

/// A command run with the text assigned to it (`cmd.ExecuteReader()`).
const fn run_assigned(callee: &'static str) -> SqlCall {
    SqlCall {
        callee,
        shape: Member,
        text: SqlText::Assigned,
        computed: true,
        group: None,
    }
}

/// A command constructed with its text (`new SqlCommand("…", c)`).
const fn construct(callee: &'static str) -> SqlCall {
    SqlCall {
        callee,
        shape: Construct,
        text: SqlText::Arg {
            index: 0,
            keywords: &["cmdText", "commandText", "selectCommandText"],
            fields: &[],
        },
        computed: true,
        group: None,
    }
}

/// A call taking a `FormattableString` (EF Core): an interpolated
/// string's holes are bound parameters.
const fn formattable(callee: &'static str) -> SqlCall {
    SqlCall {
        callee,
        shape: Member,
        text: SqlText::Template { fragment: false },
        computed: false,
        group: None,
    }
}

/// The ADO.NET command's text and the calls that run it, shared by every
/// provider: the commands, then (after `;`) the data adapters.
///
/// Groups: `ExecuteReader` "executes commands that return rows" and
/// `ExecuteXmlReader` returns the rows as XML (read); a data adapter's
/// constructor text is its `SelectCommand` (read). `ExecuteNonQuery` runs
/// "catalog operations … or changes the data", and `ExecuteScalar`, whose
/// documented example is an `INSERT` returning the new identity, any
/// statement (none); so does a command constructed or assigned its text,
/// which any `Execute…` may run (none). Measured: `ExecuteReader(Async)`
/// 65 literal sites (with Dapper's, 66), none outside read; data
/// adapters 15, none.
macro_rules! ado_net {
    ($($ctor:literal),* ; $($adapter:literal),* $(,)?) => {
        &[
            $(construct($ctor),)*
            $(construct($adapter).with_group(Read),)*
            SqlCall {
                callee: "CommandText",
                shape: Property,
                text: SqlText::Assigned,
                computed: true,
                group: None,
            },
            run_assigned("ExecuteReader").with_group(Read),
            run_assigned("ExecuteReaderAsync").with_group(Read),
            run_assigned("ExecuteNonQuery"),
            run_assigned("ExecuteNonQueryAsync"),
            run_assigned("ExecuteScalar"),
            run_assigned("ExecuteScalarAsync"),
            run_assigned("ExecuteXmlReader").with_group(Read),
            run_assigned("ExecuteXmlReaderAsync").with_group(Read),
        ]
    };
}

/// Dapper's extension methods on a connection (`conn.Query<T>(sql, …)`):
/// the receiver is the extension's `this`, the text the first argument.
///
/// Groups: the `Query*` family "executes a query" and maps its rows
/// (`QueryMultiple`: several result sets) and `ExecuteReader` returns a
/// data reader over the rows (read); `Execute` runs any command and
/// returns the affected-row count, and `ExecuteScalar` the first cell of
/// any command, an `INSERT … RETURNING` as often as a `SELECT` (none).
/// Measured: the `Query*` family 27 literal sites, 1 an `INSERT` (3.7%).
const DAPPER: &[SqlCall] = &[
    stmt_kw("Query", &["sql"], true).with_group(Read),
    stmt_kw("QueryAsync", &["sql"], true).with_group(Read),
    stmt_kw("QueryFirst", &["sql"], true).with_group(Read),
    stmt_kw("QueryFirstAsync", &["sql"], true).with_group(Read),
    stmt_kw("QueryFirstOrDefault", &["sql"], true).with_group(Read),
    stmt_kw("QueryFirstOrDefaultAsync", &["sql"], true).with_group(Read),
    stmt_kw("QuerySingle", &["sql"], true).with_group(Read),
    stmt_kw("QuerySingleAsync", &["sql"], true).with_group(Read),
    stmt_kw("QuerySingleOrDefault", &["sql"], true).with_group(Read),
    stmt_kw("QuerySingleOrDefaultAsync", &["sql"], true).with_group(Read),
    stmt_kw("QueryMultiple", &["sql"], true).with_group(Read),
    stmt_kw("QueryMultipleAsync", &["sql"], true).with_group(Read),
    stmt_kw("QueryUnbufferedAsync", &["sql"], true).with_group(Read),
    stmt_kw("Execute", &["sql"], true),
    stmt_kw("ExecuteAsync", &["sql"], true),
    stmt_kw("ExecuteScalar", &["sql"], true),
    stmt_kw("ExecuteScalarAsync", &["sql"], true),
    stmt_kw("ExecuteReader", &["sql"], true).with_group(Read),
    stmt_kw("ExecuteReaderAsync", &["sql"], true).with_group(Read),
    construct("CommandDefinition"),
];

/// `database/sql` (`*sql.DB`, `*sql.Tx`, `*sql.Conn`); `sqlx` and bun
/// embed it.
///
/// Groups: `Query` (and `…Context`) executes "a query that typically
/// returns rows" (read: 147 literal sites, with sqlx's and bun's 155, none
/// outside read). `QueryRow` (and `…Context`) "executes a query that is
/// expected to return at most one row", and 36 of its 306 literal sites
/// were `INSERT/UPDATE … RETURNING` (12%, sqlc output among them): none.
/// `Exec" "executes a query without returning any
/// rows", DDL included, and `Prepare` any statement (none).
const GO_DATABASE_SQL: &[SqlCall] = &[
    stmt("Query", Member, true).with_group(Read),
    stmt("QueryRow", Member, true),
    stmt("Exec", Member, true),
    stmt("Prepare", Member, true),
    stmt("QueryContext", Member, true).with_group(Read),
    stmt("QueryRowContext", Member, true),
    stmt("ExecContext", Member, true),
    stmt("PrepareContext", Member, true),
];

/// GORM, bun, xorm, squirrel: a condition written as SQL.
const fn cond(callee: &'static str) -> SqlCall {
    fragment(callee, Member)
}

/// PDO / SQLite3 / mysqli objects.
const PHP_OBJECT: &[SqlCall] = &[
    stmt("query", Member, true),
    stmt("exec", Member, true),
    stmt("prepare", Member, true),
];

pub(super) const APIS: &[SqlTextApi] = &[
    // ---- C# / F#: ADO.NET providers (first: a file importing one names
    // it), then the generic `System.Data` row ----
    SqlTextApi {
        languages: CS,
        library: "Microsoft.Data.SqlClient",
        detect: &["Microsoft.Data.SqlClient", "System.Data.SqlClient"],
        markers: &[
            "new SqlCommand(",
            "new SqlConnection(",
            "new SqlDataAdapter(",
        ],
        calls: ado_net!["SqlCommand"; "SqlDataAdapter"],
    },
    SqlTextApi {
        languages: CS,
        library: "Npgsql",
        detect: &["Npgsql"],
        markers: &["NpgsqlCommand", "NpgsqlConnection", "NpgsqlDataSource"],
        calls: ado_net!["NpgsqlCommand", "NpgsqlBatchCommand"; "NpgsqlDataAdapter"],
    },
    SqlTextApi {
        languages: CS,
        library: "MySqlConnector",
        detect: &["MySqlConnector", "MySql.Data"],
        markers: &["new MySqlCommand(", "new MySqlConnection("],
        calls: ado_net!["MySqlCommand", "MySqlBatchCommand"; "MySqlDataAdapter"],
    },
    SqlTextApi {
        languages: CS,
        library: "Microsoft.Data.Sqlite",
        detect: &["Microsoft.Data.Sqlite", "System.Data.SQLite"],
        markers: &[
            "new SqliteCommand(",
            "new SqliteConnection(",
            "new SQLiteCommand(",
            "new SQLiteConnection(",
        ],
        calls: ado_net!["SqliteCommand", "SQLiteCommand"; "SQLiteDataAdapter"],
    },
    SqlTextApi {
        languages: CS,
        library: "Oracle.ManagedDataAccess",
        detect: &["Oracle.ManagedDataAccess", "Oracle.DataAccess"],
        markers: &["new OracleCommand(", "new OracleConnection("],
        calls: ado_net!["OracleCommand"; "OracleDataAdapter"],
    },
    SqlTextApi {
        languages: CS,
        library: "ClickHouse.Client",
        detect: &[
            "ClickHouse.Client",
            "ClickHouse.Ado",
            "Octonica.ClickHouseClient",
        ],
        markers: &[],
        calls: ado_net!["ClickHouseCommand";],
    },
    // ---- C#: data access libraries over ADO.NET ----
    SqlTextApi {
        languages: CS,
        library: "Dapper",
        detect: &["Dapper"],
        markers: &[],
        calls: DAPPER,
    },
    SqlTextApi {
        languages: CS,
        library: "Microsoft.EntityFrameworkCore",
        detect: &["Microsoft.EntityFrameworkCore"],
        markers: &[
            "FromSqlRaw",
            "ExecuteSqlRaw",
            "FromSqlInterpolated",
            "ExecuteSqlInterpolated",
            "SqlQueryRaw",
        ],
        // Groups: `FromSql*` "creates a LINQ query based on a raw SQL
        // query" over an entity set and `SqlQuery*` one returning a scalar
        // or unmapped type (read); `ExecuteSql*` "executes the given SQL
        // against the database and returns the number of rows affected",
        // DDL and procedures included (none).
        calls: &[
            stmt("FromSqlRaw", Member, true).with_group(Read),
            stmt("ExecuteSqlRaw", Member, true),
            stmt("ExecuteSqlRawAsync", Member, true),
            stmt("SqlQueryRaw", Member, true).with_group(Read),
            stmt("ExecuteSqlCommand", Member, true),
            stmt("ExecuteSqlCommandAsync", Member, true),
            formattable("FromSqlInterpolated").with_group(Read),
            formattable("FromSql").with_group(Read),
            formattable("ExecuteSqlInterpolated"),
            formattable("ExecuteSqlInterpolatedAsync"),
            formattable("ExecuteSql"),
            formattable("ExecuteSqlAsync"),
            formattable("SqlQuery").with_group(Read),
            // `Database.SqlQuery<T>(sql)` with text built elsewhere.
            stmt("SqlQuery", Receiver(&["Database"]), true).with_group(Read),
        ],
    },
    SqlTextApi {
        languages: CS,
        library: "EntityFramework",
        detect: &["System.Data.Entity"],
        markers: &[],
        // Groups: none. EF6 `SqlQuery` "creates a raw SQL query that will
        // return elements" of any query (3 literal sites, too few to
        // measure), and `ExecuteSqlCommand` runs any command.
        calls: &[
            stmt("SqlQuery", Member, true),
            stmt("ExecuteSqlCommand", Member, true),
            stmt("ExecuteSqlCommandAsync", Member, true),
        ],
    },
    SqlTextApi {
        languages: CS,
        library: "NHibernate",
        detect: &["NHibernate"],
        markers: &[],
        // `CreateSQLQuery` takes any statement (`List` or
        // `ExecuteUpdate` later): no group.
        calls: &[stmt("CreateSQLQuery", Member, true)],
    },
    // PetaPoco/NPoco take a whole statement, or the clauses after an
    // implied `SELECT` (`db.Query<T>("WHERE id = @0")`).
    // Groups: none. `Query`, `Fetch`, `Single…`, `First…` and `Page`
    // "run an SQL query" and return its rows (no literal site in the
    // corpus), and `Execute` and `ExecuteScalar` run any statement.
    SqlTextApi {
        languages: CS,
        library: "PetaPoco",
        detect: &["PetaPoco", "NPoco"],
        markers: &[],
        calls: &[
            stmt("Query", Member, true),
            fragment("Query", Member),
            stmt("Fetch", Member, true),
            fragment("Fetch", Member),
            stmt("Single", Member, false),
            fragment("Single", Member),
            stmt("SingleOrDefault", Member, false),
            fragment("SingleOrDefault", Member),
            stmt("First", Member, false),
            fragment("First", Member),
            stmt("FirstOrDefault", Member, false),
            fragment("FirstOrDefault", Member),
            stmt("Page", Member, false),
            stmt("Execute", Member, true),
            stmt("ExecuteScalar", Member, true),
        ],
    },
    SqlTextApi {
        languages: CS,
        library: "SqlKata",
        detect: &["SqlKata"],
        markers: &[],
        // Groups: `QueryFactory.Select` runs a query and returns its rows
        // and `SelectRaw` writes a select list (read); `Statement` runs
        // any statement, and the other raw clauses belong to a select,
        // update or delete query alike (none).
        calls: &[
            stmt("Select", Member, false).with_group(Read),
            stmt("Statement", Member, false),
            fragment("WhereRaw", Member),
            fragment("OrWhereRaw", Member),
            fragment("SelectRaw", Member).with_group(Read),
            fragment("FromRaw", Member),
            fragment("OrderByRaw", Member),
            fragment("GroupByRaw", Member),
            fragment("HavingRaw", Member),
            fragment("OrHavingRaw", Member),
        ],
    },
    // ---- F#: `Sql.query`, `Db.newCommand` and the provider's text run
    // with any execute function later (no groups). ----
    SqlTextApi {
        languages: FS,
        library: "Npgsql.FSharp",
        detect: &["Npgsql.FSharp"],
        markers: &[],
        calls: &[stmt("query", Receiver(&["Sql"]), true)],
    },
    SqlTextApi {
        languages: FS,
        library: "Donald",
        detect: &["Donald"],
        markers: &[],
        calls: &[stmt("newCommand", Receiver(&["Db"]), true)],
    },
    // FSharp.Data.SqlClient: the statement is the provider's static
    // argument (`SqlCommandProvider<"SELECT …", conn>`).
    SqlTextApi {
        languages: FS,
        library: "FSharp.Data.SqlClient",
        detect: &["FSharp.Data"],
        markers: &["SqlCommandProvider<"],
        calls: &[stmt("SqlCommandProvider", Any, false)],
    },
    SqlTextApi {
        languages: CS,
        library: "ado.net",
        detect: &[
            "System.Data",
            "System.Data.Common",
            "System.Data.Odbc",
            "System.Data.OleDb",
        ],
        markers: &[".CommandText", "CreateCommand()"],
        calls: ado_net!["OdbcCommand", "OleDbCommand"; "OdbcDataAdapter", "OleDbDataAdapter"],
    },
    // ---- Go ----
    // pgx before database/sql: its `Query(ctx, q)` is read the same way.
    // Groups: none. pgx `Query` had 1 `INSERT … RETURNING` among 10
    // literal sites (10%) and `QueryRow` 8 among 24 (33%);
    // `Exec` "executes sql", any statement, and `Prepare`/`Queue` take any
    // (none).
    SqlTextApi {
        languages: GO,
        library: "pgx",
        detect: &["github.com/jackc/pgx"],
        markers: &[],
        calls: &[
            stmt("Query", Member, true),
            stmt("QueryRow", Member, true),
            stmt("Exec", Member, true),
            stmt_at("Prepare", Member, 1, true),
            stmt("Queue", Member, true),
        ],
    },
    SqlTextApi {
        languages: GO,
        library: "sqlx",
        detect: &["github.com/jmoiron/sqlx"],
        markers: &[],
        // Groups: `database/sql`'s (`Query` read, `QueryRow` none), plus
        // `Queryx`, `NamedQuery` and `Select` ("using this DB… scans each
        // row") as `Query` (read), `QueryRowx` and `Get` (one row) as
        // `QueryRow` (none); `MustExec`/`NamedExec` like `Exec`, the
        // `Prepare…` forms, `In` and `Rebind` (none).
        calls: &[
            stmt("Query", Member, true).with_group(Read),
            stmt("QueryRow", Member, true),
            stmt("Exec", Member, true),
            stmt("Prepare", Member, true),
            stmt("QueryContext", Member, true).with_group(Read),
            stmt("QueryRowContext", Member, true),
            stmt("ExecContext", Member, true),
            stmt("PrepareContext", Member, true),
            stmt("Queryx", Member, true).with_group(Read),
            stmt("QueryRowx", Member, true),
            stmt("QueryxContext", Member, true).with_group(Read),
            stmt("QueryRowxContext", Member, true),
            stmt("MustExec", Member, true),
            stmt("MustExecContext", Member, true),
            stmt("NamedExec", Member, true),
            stmt("NamedExecContext", Member, true),
            stmt("NamedQuery", Member, true).with_group(Read),
            stmt("NamedQueryContext", Member, true).with_group(Read),
            stmt("Preparex", Member, true),
            stmt("PreparexContext", Member, true),
            stmt("PrepareNamed", Member, true),
            stmt("PrepareNamedContext", Member, true),
            stmt_at("Select", Member, 1, true).with_group(Read),
            stmt_at("Get", Member, 1, true),
            stmt_at("SelectContext", Member, 1, true).with_group(Read),
            stmt_at("GetContext", Member, 1, true),
            stmt("In", Any, false),
            stmt("Rebind", Member, false),
        ],
    },
    SqlTextApi {
        languages: GO,
        library: "gorm",
        detect: &["gorm.io/gorm", "github.com/jinzhu/gorm"],
        markers: &[],
        // No groups: `Raw` is documented with `SELECT … Scan` and also
        // with `UPDATE … RETURNING`; `Exec` runs any statement; a
        // condition belongs to a select, update or delete alike.
        calls: &[
            stmt("Raw", Member, true),
            stmt("Exec", Member, true),
            cond("Where"),
            cond("Or"),
            cond("Not"),
            cond("Having"),
            cond("Joins"),
            fragment("Expr", Any),
        ],
    },
    SqlTextApi {
        languages: GO,
        library: "bun",
        detect: &["github.com/uptrace/bun"],
        markers: &[],
        // Groups: the embedded `database/sql` `Query` (read), `QueryRow`
        // (none);
        // `NewRaw` scans any statement's result, `Exec` runs any, and a
        // condition belongs to any query (none).
        calls: &[
            stmt("NewRaw", Member, true),
            stmt("Query", Member, true).with_group(Read),
            stmt("QueryRow", Member, true),
            stmt("Exec", Member, false),
            stmt("QueryContext", Member, true).with_group(Read),
            stmt("QueryRowContext", Member, true),
            stmt("ExecContext", Member, true),
            cond("Where"),
            cond("WhereOr"),
            cond("Having"),
            cond("Join"),
            fragment("Safe", Any),
        ],
    },
    SqlTextApi {
        languages: GO,
        library: "xorm",
        detect: &["xorm.io/xorm", "github.com/go-xorm/xorm", "xorm.io/builder"],
        markers: &[],
        // Groups: `Query`, `QueryString`, `QueryInterface` run a query and
        // return its rows as maps (read); `SQL` sets the text of any
        // later operation and `Exec` runs any statement (none).
        calls: &[
            stmt("SQL", Member, true),
            stmt("Exec", Member, true),
            stmt("Query", Member, true).with_group(Read),
            stmt("QueryString", Member, true).with_group(Read),
            stmt("QueryInterface", Member, true).with_group(Read),
            cond("Where"),
            cond("And"),
            cond("Or"),
            cond("Having"),
            cond("Join"),
            fragment("Expr", Any),
        ],
    },
    SqlTextApi {
        languages: GO,
        // beego `Raw`, squirrel and goqu fragments: any statement (no
        // groups).
        library: "beego-orm",
        detect: &[
            "github.com/beego/beego/v2/client/orm",
            "github.com/astaxie/beego/orm",
        ],
        markers: &[],
        calls: &[stmt("Raw", Member, true)],
    },
    SqlTextApi {
        languages: GO,
        library: "squirrel",
        detect: &["github.com/Masterminds/squirrel"],
        markers: &[],
        calls: &[
            fragment("Expr", Any),
            cond("Where"),
            cond("Having"),
            cond("Join"),
        ],
    },
    SqlTextApi {
        languages: GO,
        library: "goqu",
        detect: &["github.com/doug-martin/goqu"],
        markers: &[],
        calls: &[fragment("L", Any), fragment("Literal", Any)],
    },
    SqlTextApi {
        languages: GO,
        library: "database/sql",
        detect: &["database/sql"],
        markers: &["QueryContext(", "QueryRowContext(", "ExecContext("],
        calls: GO_DATABASE_SQL,
    },
    // ---- PHP ----
    SqlTextApi {
        languages: PHP,
        library: "laravel",
        detect: &[
            "Illuminate\\Support\\Facades\\DB",
            "Illuminate\\Database",
            "DB",
        ],
        markers: &["DB::"],
        // Groups: `select`, `selectOne`, `scalar` and `cursor` "run a
        // select statement" and `selectRaw` writes a select list (read);
        // `insert`, `update` and `delete` "run an insert / update /
        // delete statement" (write); `statement`, `affectingStatement`,
        // `unprepared`, `raw` and the other raw clauses take any SQL
        // (none).
        calls: &[
            stmt("select", Receiver(&["DB"]), true).with_group(Read),
            stmt("selectOne", Receiver(&["DB"]), true).with_group(Read),
            stmt("scalar", Receiver(&["DB"]), true).with_group(Read),
            stmt("cursor", Receiver(&["DB"]), true).with_group(Read),
            stmt("insert", Receiver(&["DB"]), true).with_group(Write),
            stmt("update", Receiver(&["DB"]), true).with_group(Write),
            stmt("delete", Receiver(&["DB"]), true).with_group(Write),
            stmt("statement", Receiver(&["DB"]), true),
            stmt("affectingStatement", Receiver(&["DB"]), true),
            stmt("unprepared", Receiver(&["DB"]), true),
            fragment("raw", Receiver(&["DB"])),
            // `DB::connection('x')->select('…')`.
            stmt("select", Member, false).with_group(Read),
            stmt("selectOne", Member, false).with_group(Read),
            stmt("statement", Member, false),
            stmt("unprepared", Member, false),
            fragment("whereRaw", Any),
            fragment("orWhereRaw", Any),
            fragment("selectRaw", Any).with_group(Read),
            fragment("orderByRaw", Any),
            fragment("groupByRaw", Any),
            fragment("havingRaw", Any),
            fragment("orHavingRaw", Any),
            fragment("fromRaw", Any),
        ],
    },
    SqlTextApi {
        languages: PHP,
        library: "doctrine-dbal",
        detect: &["Doctrine\\DBAL"],
        markers: &[],
        // Groups: the `fetch*`/`iterate*` helpers "prepare and execute an
        // SQL query" and return its rows (read: 52 literal sites, none
        // outside read); `executeQuery` executes "an SQL query" and
        // returns its `Result`, but ran `CREATE`/`ALTER`/`UPDATE` at 4 of
        // its 37 literal sites (11%): none;
        // `executeStatement` (and the older `executeUpdate`) are "for DML,
        // DDL, DCL … statements that don't yield a row set", and
        // `prepare`, `query` and `exec` take any statement (none).
        calls: &[
            stmt("executeQuery", Member, true),
            stmt("executeStatement", Member, true),
            stmt("executeUpdate", Member, true),
            stmt("fetchAllAssociative", Member, true).with_group(Read),
            stmt("fetchAssociative", Member, true).with_group(Read),
            stmt("fetchAllNumeric", Member, true).with_group(Read),
            stmt("fetchNumeric", Member, true).with_group(Read),
            stmt("fetchOne", Member, true).with_group(Read),
            stmt("fetchFirstColumn", Member, true).with_group(Read),
            stmt("fetchAllKeyValue", Member, true).with_group(Read),
            stmt("fetchAllAssociativeIndexed", Member, true).with_group(Read),
            stmt("iterateAssociative", Member, true).with_group(Read),
            stmt("iterateNumeric", Member, true).with_group(Read),
            stmt("prepare", Member, true),
            stmt("query", Member, true),
            stmt("exec", Member, true),
        ],
    },
    SqlTextApi {
        languages: PHP,
        // Doctrine ORM `createNativeQuery`, Doctrine Migrations `addSql`,
        // Yii `createCommand`, Drupal `query`, CodeIgniter `query`, PDO,
        // mysqli and pgsql: any statement (no groups).
        library: "doctrine-orm",
        detect: &["Doctrine\\ORM"],
        markers: &[],
        calls: &[stmt("createNativeQuery", Member, true)],
    },
    SqlTextApi {
        languages: PHP,
        library: "doctrine-migrations",
        detect: &["Doctrine\\Migrations"],
        markers: &[],
        calls: &[stmt("addSql", Member, true)],
    },
    SqlTextApi {
        languages: PHP,
        library: "wpdb",
        detect: &[],
        markers: &["$wpdb"],
        // Groups: `get_results`, `get_row`, `get_var` and `get_col`
        // retrieve rows, a row, a value or a column (read); `query` runs
        // "any query" (none).
        calls: &[
            stmt("query", Receiver(&["$wpdb", "wpdb"]), true),
            stmt("get_results", Receiver(&["$wpdb", "wpdb"]), true).with_group(Read),
            stmt("get_var", Receiver(&["$wpdb", "wpdb"]), true).with_group(Read),
            stmt("get_row", Receiver(&["$wpdb", "wpdb"]), true).with_group(Read),
            stmt("get_col", Receiver(&["$wpdb", "wpdb"]), true).with_group(Read),
        ],
    },
    SqlTextApi {
        languages: PHP,
        library: "yii-db",
        detect: &["yii\\db"],
        markers: &["Yii::$app->db", "Yii::$app->getDb()"],
        calls: &[stmt("createCommand", Member, true)],
    },
    SqlTextApi {
        languages: PHP,
        library: "drupal-database",
        detect: &["Drupal\\Core\\Database"],
        markers: &["\\Drupal::database()", "db_query("],
        calls: &[stmt("query", Member, true), stmt("db_query", Any, true)],
    },
    SqlTextApi {
        languages: PHP,
        library: "codeigniter-db",
        detect: &["CodeIgniter\\Database", "Config\\Database"],
        markers: &["$this->db->query("],
        calls: &[
            stmt("query", Receiver(&["db"]), true),
            stmt("simpleQuery", Receiver(&["db"]), true),
        ],
    },
    SqlTextApi {
        languages: PHP,
        library: "PDO",
        detect: &["PDO"],
        markers: &[
            "new PDO(",
            "new \\PDO(",
            "PDO::",
            "PDO $",
            "\\PDO $",
            "PDOStatement",
        ],
        calls: PHP_OBJECT,
    },
    SqlTextApi {
        languages: PHP,
        library: "SQLite3",
        detect: &["SQLite3"],
        markers: &["new SQLite3(", "new \\SQLite3(", "SQLite3 $"],
        // Groups: none. `querySingle` "executes a query and returns a
        // single result" of any statement, with no literal site; `query`, `exec` ("a result-less query") and
        // `prepare` take any statement (none).
        calls: &[
            stmt("query", Member, true),
            stmt("exec", Member, true),
            stmt("prepare", Member, true),
            stmt("querySingle", Member, true),
        ],
    },
    SqlTextApi {
        languages: PHP,
        library: "mysqli",
        detect: &["mysqli"],
        markers: &["mysqli"],
        calls: &[
            stmt_at("mysqli_query", Any, 1, true),
            stmt_at("mysqli_real_query", Any, 1, true),
            stmt_at("mysqli_multi_query", Any, 1, true),
            stmt_at("mysqli_prepare", Any, 1, true),
            stmt("query", Member, true),
            stmt("real_query", Member, true),
            stmt("multi_query", Member, true),
            stmt("prepare", Member, true),
        ],
    },
    SqlTextApi {
        languages: PHP,
        library: "pgsql",
        detect: &[],
        markers: &["pg_query", "pg_prepare", "pg_send_query"],
        calls: &[
            // `pg_query($conn, $sql)`, else `pg_query($sql)`.
            stmt_at("pg_query", Any, 1, true),
            stmt("pg_query", Any, false),
            stmt_at("pg_query_params", Any, 1, true),
            stmt("pg_query_params", Any, false),
            stmt_at("pg_send_query", Any, 1, true),
            stmt_at("pg_send_query_params", Any, 1, true),
            stmt_at("pg_prepare", Any, 2, true),
        ],
    },
];

/// Text a C# function marks as a stored procedure's name: a command or a
/// Dapper call in a function that writes this reads a bare name as one.
pub const STORED_PROCEDURE_MARKER: &str = "CommandType.StoredProcedure";

/// Imports under a row's `detect` prefix that are not the library a
/// program sends SQL through: `(prefix, excluded import)`. Go's
/// `database/sql/driver` is the interface drivers and ORMs implement
/// (ent's generated queries import it beside their own builder).
pub const SQL_IMPORTS_NOT_THE_LIBRARY: &[(&str, &str)] =
    &[("database/sql", "database/sql/driver")];

/// Modules under a SQL library that hold only its error types
/// (`asyncpg.exceptions`, `psycopg.errors`, `psycopg2.errorcodes`,
/// `sqlalchemy.exc`): importing one brings no client API, so it does not
/// gate the library's rows. Compared with each path segment below the
/// row's `detect` prefix, ignoring case.
pub const SQL_ERROR_MODULES: &[&str] = &[
    "exceptions",
    "exception",
    "errors",
    "error",
    "errorcodes",
    "exc",
];

/// Suffixes of error type names (`UndefinedColumnError`, `SQLException`,
/// `DataTruncation` is not one): an import taking only such names out of
/// a library (`from asyncpg import UndefinedColumnError`,
/// `import java.sql.SQLException;`, `use sqlx::Error;`,
/// `import { DatabaseError } from 'pg'`) brings no client API.
pub const SQL_ERROR_NAME_SUFFIXES: &[&str] = &["Error", "Exception", "Warning"];

/// Methods that hand out a database driver's own object (a DB-API or JDBC
/// connection's `cursor`/`createStatement`/`prepareStatement`, an ORM's way
/// down to its driver connection), never an ORM session. In a file whose
/// only import of a library is of its errors, the calls of such an object
/// are the library's.
pub const SQL_DRIVER_OBJECT_METHODS: &[&str] = &[
    // Python DB-API (PEP 249), SQLAlchemy's and Django's way to it.
    "cursor",
    "raw_connection",
    // JDBC.
    "createStatement",
    "prepareStatement",
    "prepareCall",
    // JDBC data sources, Doctrine, Laravel.
    "getConnection",
    "getPdo",
    "getNativeConnection",
];

/// Names a DB-API cursor is handed around by.
pub const SQL_DRIVER_CURSOR_NAMES: &[&str] = &["cursor", "cur"];

/// Those of [`SQL_DRIVER_OBJECT_METHODS`] by which a library hands over the
/// driver's connection: what follows belongs to the driver, whichever
/// library's object it was asked of.
pub const SQL_DRIVER_HANDOVER_METHODS: &[&str] =
    &["raw_connection", "getPdo", "getNativeConnection"];
