//! JVM rows (Java, Kotlin, Scala, Groovy) of the SQL-API table.
//!
//! Every row applies to all four languages: a Kotlin, Scala or Groovy file
//! calls JDBC, Spring JDBC or JPA exactly as a Java one does. Rows of a
//! library that wraps another come first (Spring JDBC, jOOQ, JDBI, JPA
//! before JDBC), because a file importing both takes the first row naming
//! the callee.
//!
//! Annotation rows (`SqlShape::Annotation`) label the annotated method;
//! for them `SqlText::Arg::fields` names boolean elements that must be
//! written `true` (`@Query(value = "…", nativeQuery = true)`: JPQL is not
//! SQL).
//!
//! Statement groups (`SqlCall::group`, `.with_group`) are set only where
//! the library's own documentation fixes what the function runs; each
//! family's comment gives the reason. A function documented for any
//! statement, or for statements that return no rows (DDL included), has
//! none. "Returns rows" is not "read": a function that returns rows also
//! runs `INSERT … RETURNING`. A row keeps a group only where the corpus
//! agrees (0.20.1, the 218 corpus repos that use a SQL library; every
//! language sharing the row): at most 5% and at most 2 of its literal-text
//! sites name a statement outside the group, or, with fewer than 5 such
//! sites, where the documentation names the statement kind (SELECT, an
//! insert/update/delete), not merely the result. The measured shares
//! are given per family.

use super::SqlGroup::{Proc, Read, Write};
use super::{SqlCall, SqlShape, SqlText, SqlTextApi, fragment, proc_name, stmt, tag};
use SqlShape::{Annotation, Any, Member, Receiver};

const JVM: &[&str] = &["java", "kotlin", "scala", "groovy"];

/// `@Name("…")` / `@Name(value = "…")`; `require` names elements that must
/// be `true`.
const fn ann(
    callee: &'static str,
    keywords: &'static [&'static str],
    require: &'static [&'static str],
) -> SqlCall {
    SqlCall {
        callee,
        shape: Annotation,
        text: SqlText::Arg {
            index: 0,
            keywords,
            fields: require,
        },
        computed: false,
        group: None,
    }
}

/// `@Name("p")` / `@Name(procedureName = "p")`: a stored procedure.
const fn ann_proc(callee: &'static str, keywords: &'static [&'static str]) -> SqlCall {
    SqlCall {
        callee,
        shape: Annotation,
        text: SqlText::Procedure { index: 0, keywords },
        computed: false,
        group: None,
    }
}

/// A call through a receiver of one of `names` whose text may be computed.
const fn on(callee: &'static str, names: &'static [&'static str]) -> SqlCall {
    stmt(callee, Receiver(names), true)
}

/// `groovy.sql.Sql`'s `(Map params, String sql)` overloads: the text is
/// the second argument. Read only after the first argument was refused
/// (declared with a type that holds no text, `Map params`).
const fn second(callee: &'static str) -> SqlCall {
    SqlCall {
        callee,
        shape: Member,
        text: SqlText::Arg {
            index: 1,
            keywords: &[],
            fields: &[],
        },
        computed: true,
        group: None,
    }
}

/// A procedure name through any receiver, or bare.
const fn proc_any(callee: &'static str) -> SqlCall {
    SqlCall {
        callee,
        shape: Any,
        text: SqlText::Procedure {
            index: 0,
            keywords: &[],
        },
        computed: true,
        group: None,
    }
}

/// How code names a Spring `JdbcTemplate`/`NamedParameterJdbcTemplate`:
/// `query`, `update` and `execute` take computed SQL only through one of
/// these (other objects in the same file have methods of those names).
const JDBC_TEMPLATES: &[&str] = &[
    "jdbcTemplate",
    "namedParameterJdbcTemplate",
    "namedJdbcTemplate",
    "namedTemplate",
    "jdbcOperations",
    "namedParameterJdbcOperations",
    "jdbc",
    "getJdbcTemplate()",
    "getNamedParameterJdbcTemplate()",
    "jdbcTemplate()",
];

/// How code names a JDBC `Statement` it hands computed SQL to `execute`.
const JDBC_STATEMENTS: &[&str] = &["stmt", "statement", "st", "smt"];

/// The DSL's static methods: through `DSL` or statically imported (bare).
const JOOQ_DSL: &[&str] = &["DSL", ""];

/// Spring `JdbcOperations`/`NamedParameterJdbcOperations`. Groups:
/// `query*` and `queryFor*` "query given SQL" and map its result rows
/// (read); `update` issues "a single SQL update operation (such as an
/// insert, update or delete statement)" and `batchUpdate` "multiple SQL
/// updates" (write); `execute` is documented as "typically a DDL
/// statement" and `JdbcClient`/`DatabaseClient.sql` takes any statement
/// (none); `SimpleJdbcCall.withProcedureName`/`withFunctionName` call a
/// stored procedure or function (proc).
///
/// Measured: `query` 16, `queryForList` 24, `queryForMap` 12,
/// `queryForObject` 81 literal sites, none outside read; `batchUpdate` 6,
/// all write. `update` had 4 `CREATE` among 98 (4.1%, over 2 sites): no
/// group.
const SPRING_JDBC: &[SqlCall] = &[
    stmt("queryForObject", Member, true).with_group(Read),
    stmt("queryForList", Member, true).with_group(Read),
    stmt("queryForMap", Member, true).with_group(Read),
    stmt("queryForRowSet", Member, true).with_group(Read),
    stmt("queryForStream", Member, true).with_group(Read),
    stmt("queryForLong", Member, true).with_group(Read),
    stmt("queryForInt", Member, true).with_group(Read),
    stmt("batchUpdate", Member, true).with_group(Write),
    on("query", JDBC_TEMPLATES).with_group(Read),
    on("update", JDBC_TEMPLATES),
    on("execute", JDBC_TEMPLATES),
    stmt("query", Member, false).with_group(Read),
    stmt("update", Member, false),
    stmt("execute", Member, false),
    // `JdbcClient`, `DatabaseClient` (R2DBC).
    stmt("sql", Member, true),
    proc_name("withProcedureName", &[]).with_group(Proc),
    proc_name("withFunctionName", &[]).with_group(Proc),
];

/// `java.sql.Statement`/`Connection`. Groups: `executeQuery` "executes
/// the given SQL statement, which returns a single ResultSet", yet 5 of
/// its 572 literal sites in the corpus ran DDL or an INSERT (0.9%, over 2
/// sites: Hive JDBC accepts them), so no group; `prepareCall` (59, all
/// proc) creates "a CallableStatement object for calling database
/// stored procedures" (proc). `executeUpdate`/`executeLargeUpdate` run
/// "an INSERT, UPDATE, or DELETE statement or an SQL statement that
/// returns nothing, such as an SQL DDL statement" (none: in the corpus,
/// computed text handed to `executeUpdate` was DDL at 6 of 7 sites);
/// `prepareStatement`, `addBatch`, `nativeSQL` and `execute` take any
/// statement (none).
const JDBC: &[SqlCall] = &[
    stmt("executeQuery", Member, true),
    stmt("executeUpdate", Member, true),
    stmt("executeLargeUpdate", Member, true),
    stmt("prepareStatement", Member, true),
    stmt("prepareCall", Member, true).with_group(Proc),
    stmt("addBatch", Member, true),
    stmt("nativeSQL", Member, true),
    on("execute", JDBC_STATEMENTS),
    stmt("execute", Member, false),
];

/// Every JVM SQL-carrying API cgg reads.
pub(super) const APIS: &[SqlTextApi] = &[
    // ---- Groovy: `groovy.sql.Sql`; a GString's holes are bound
    // parameters (`cgg_lang::sql_text::jvm`). First, so a script importing
    // `java.sql` too names `groovy.sql` for `sql.execute(…)`.
    // Groups: `rows`/`eachRow`/`firstRow` return or iterate result rows
    // and `query` "performs the given SQL query" over its `ResultSet`
    // (read; 5 literal sites, all read); `executeInsert` runs "the given
    // SQL statement (typically an INSERT statement)" and returns generated
    // keys: typically is not always, and no literal site (none); `call` and `callProcedure` call a stored procedure (proc);
    // `executeUpdate` returns "the number of rows updated or 0 for SQL
    // statements that return nothing" (DDL included), and `execute` and
    // `withBatch` take any statement (none). ----
    SqlTextApi {
        languages: JVM,
        library: "groovy.sql",
        detect: &["groovy.sql"],
        markers: &[],
        calls: &[
            stmt("rows", Member, true).with_group(Read),
            stmt("eachRow", Member, true).with_group(Read),
            stmt("firstRow", Member, true).with_group(Read),
            stmt("execute", Member, true),
            stmt("executeUpdate", Member, true),
            stmt("executeInsert", Member, true),
            stmt("query", Member, true).with_group(Read),
            stmt("call", Member, true).with_group(Proc),
            stmt("withBatch", Member, false),
            proc_any("callProcedure").with_group(Proc),
            second("rows").with_group(Read),
            second("eachRow").with_group(Read),
            second("firstRow").with_group(Read),
            second("execute"),
            second("executeUpdate"),
            second("executeInsert"),
        ],
    },
    SqlTextApi {
        languages: JVM,
        library: "spring-jdbc",
        detect: &["org.springframework.jdbc", "org.springframework.r2dbc"],
        markers: &[],
        calls: SPRING_JDBC,
    },
    // Spring Data JPA: `@Query` is JPQL unless `nativeQuery = true`.
    // Groups: `@Query` runs any statement (a write needs `@Modifying`,
    // which the annotation reader does not read: none); `@Procedure`
    // calls a stored procedure (proc).
    SqlTextApi {
        languages: JVM,
        library: "spring-data-jpa",
        detect: &["org.springframework.data.jpa"],
        markers: &[],
        calls: &[
            ann("Query", &["value"], &["nativeQuery"]),
            ann_proc("Procedure", &["value", "procedureName"]).with_group(Proc),
        ],
    },
    // Spring Data JDBC and R2DBC: `@Query` is SQL.
    SqlTextApi {
        languages: JVM,
        library: "spring-data-jdbc",
        detect: &[
            "org.springframework.data.jdbc",
            "org.springframework.data.r2dbc",
        ],
        markers: &[],
        calls: &[ann("Query", &["value"], &[])],
    },
    SqlTextApi {
        languages: JVM,
        library: "room",
        detect: &["androidx.room", "android.arch.persistence.room"],
        markers: &[],
        // Groups: `@Query` takes a SELECT, INSERT, UPDATE or DELETE
        // (none); a `@DatabaseView`'s value is the view's query (read);
        // `SupportSQLiteDatabase.query` returns a `Cursor` over the rows
        // (read); `execSQL` runs "a single SQL statement that is not a
        // SELECT", DDL included (none).
        calls: &[
            ann("Query", &["value"], &[]),
            ann("DatabaseView", &["value", "viewName"], &[]).with_group(Read),
            stmt("execSQL", Member, true),
            stmt("query", Member, false).with_group(Read),
        ],
    },
    SqlTextApi {
        languages: JVM,
        library: "mybatis",
        detect: &["org.apache.ibatis"],
        markers: &[],
        // Groups: each annotation is the mapped statement of its kind
        // (`@Select` read; `@Insert`, `@Update`, `@Delete` write).
        calls: &[
            ann("Select", &["value"], &[]).with_group(Read),
            ann("Insert", &["value"], &[]).with_group(Write),
            ann("Update", &["value"], &[]).with_group(Write),
            ann("Delete", &["value"], &[]).with_group(Write),
        ],
    },
    SqlTextApi {
        languages: JVM,
        library: "jdbi",
        detect: &["org.jdbi", "org.skife.jdbi"],
        markers: &[],
        // Groups: none. A `Query` (`createQuery`, `Handle.select`,
        // `@SqlQuery`) returns result rows, but 9 of the 50 literal
        // `createQuery` sites were `INSERT/UPDATE … RETURNING` (18%); an
        // `Update` (`createUpdate`, `@SqlUpdate`) ran `CREATE` at 2 of 6,
        // and a `PreparedBatch` is documented as any statement run in a
        // batch; `createCall` ran `CREATE EXTENSION` and a `WITH … SELECT`
        // at both its literal sites; `createScript`/`@SqlScript` and
        // `execute` run any statements.
        calls: &[
            stmt("createQuery", Member, true),
            stmt("createUpdate", Member, true),
            stmt("createCall", Member, true),
            stmt("createScript", Member, true),
            stmt("prepareBatch", Member, true),
            stmt("select", Member, false),
            stmt("execute", Member, false),
            ann("SqlQuery", &["value"], &[]),
            ann("SqlUpdate", &["value"], &[]),
            ann("SqlBatch", &["value"], &[]),
            ann("SqlCall", &["value"], &[]),
            ann("SqlScript", &["value"], &[]),
        ],
    },
    SqlTextApi {
        languages: JVM,
        library: "jooq",
        detect: &["org.jooq"],
        markers: &[],
        // Groups: `DSLContext.fetch*` and `DSL.resultQuery` run "a new
        // query holding plain SQL" and return its records (read);
        // `execute`, `query` and the `DSL` fragments take any SQL (none).
        calls: &[
            stmt("fetch", Member, false).with_group(Read),
            stmt("fetchOne", Member, false).with_group(Read),
            stmt("fetchSingle", Member, false).with_group(Read),
            stmt("fetchOptional", Member, false).with_group(Read),
            stmt("fetchValue", Member, false).with_group(Read),
            stmt("fetchLazy", Member, false).with_group(Read),
            stmt("fetchMany", Member, false).with_group(Read),
            stmt("fetchStream", Member, false).with_group(Read),
            stmt("execute", Member, false),
            stmt("resultQuery", Any, false).with_group(Read),
            stmt("query", Any, false),
            fragment("sql", Receiver(JOOQ_DSL)),
            fragment("field", Receiver(JOOQ_DSL)),
            fragment("condition", Receiver(JOOQ_DSL)),
            fragment("table", Receiver(JOOQ_DSL)),
        ],
    },
    SqlTextApi {
        languages: JVM,
        library: "jpa",
        detect: &["javax.persistence", "jakarta.persistence", "org.hibernate"],
        markers: &[],
        // Groups: Hibernate's `createNativeMutationQuery` takes a native
        // DML (insert, update, delete) statement (write); stored
        // procedure queries and calls (proc); `@SQLInsert`, `@SQLUpdate`,
        // `@SQLDelete`, `@SQLDeleteAll` are an entity's custom DML
        // (write). `createNativeQuery`, `createSQLQuery` and
        // `@NamedNativeQuery` take any statement (none).
        calls: &[
            stmt("createNativeQuery", Member, true),
            stmt("createSQLQuery", Member, true),
            stmt("createNativeMutationQuery", Member, true).with_group(Write),
            proc_name("createStoredProcedureQuery", &[]).with_group(Proc),
            proc_name("createStoredProcedureCall", &[]).with_group(Proc),
            ann("NamedNativeQuery", &["query"], &[]),
            ann_proc("NamedStoredProcedureQuery", &["procedureName"]).with_group(Proc),
            ann("SQLInsert", &["sql"], &[]).with_group(Write),
            ann("SQLUpdate", &["sql"], &[]).with_group(Write),
            ann("SQLDelete", &["sql"], &[]).with_group(Write),
            ann("SQLDeleteAll", &["sql"], &[]).with_group(Write),
        ],
    },
    SqlTextApi {
        languages: JVM,
        library: "android-sqlite",
        detect: &["android.database.sqlite", "androidx.sqlite"],
        markers: &[],
        // Groups: `rawQuery` "runs the provided SQL and returns a Cursor
        // over the result set" (read); `execSQL` runs "a single SQL
        // statement that is NOT a SELECT", DDL included, and
        // `compileStatement` any statement (none).
        calls: &[
            stmt("rawQuery", Member, true).with_group(Read),
            stmt("execSQL", Member, true),
            stmt("compileStatement", Member, true),
        ],
    },
    SqlTextApi {
        languages: JVM,
        // R2DBC, Vert.x, Spark, Exposed, doobie, ScalikeJDBC, skunk, Anorm
        // and Quill run any statement through one call (no groups).
        library: "r2dbc",
        detect: &["io.r2dbc"],
        markers: &[],
        calls: &[stmt("createStatement", Member, true)],
    },
    SqlTextApi {
        languages: JVM,
        library: "vertx-sql-client",
        detect: &[
            "io.vertx.sqlclient",
            "io.vertx.pgclient",
            "io.vertx.mysqlclient",
            "io.vertx.mssqlclient",
            "io.vertx.oracleclient",
            "io.vertx.db2client",
            "io.vertx.jdbcclient",
            "io.vertx.ext.sql",
            "io.vertx.mutiny.sqlclient",
            "io.vertx.mutiny.pgclient",
            "io.vertx.rxjava3.sqlclient",
            "io.vertx.reactivex.sqlclient",
            "io.vertx.kotlin.sqlclient",
        ],
        markers: &[],
        calls: &[
            stmt("query", Member, true),
            stmt("preparedQuery", Member, true),
        ],
    },
    SqlTextApi {
        languages: JVM,
        library: "spark",
        detect: &["org.apache.spark.sql"],
        markers: &[],
        calls: &[stmt("sql", Member, true)],
    },
    SqlTextApi {
        languages: JVM,
        library: "jdbc",
        detect: &["java.sql", "javax.sql"],
        markers: &[],
        calls: JDBC,
    },
    // ---- Kotlin ----
    SqlTextApi {
        languages: JVM,
        library: "exposed",
        detect: &["org.jetbrains.exposed"],
        markers: &[],
        calls: &[stmt("exec", Any, true)],
    },
    // ---- Scala: interpolators (`sql"…"`) are tagged templates whose
    // holes are bound parameters; Slick's `#$x` splices text. ----
    SqlTextApi {
        languages: JVM,
        library: "doobie",
        detect: &["doobie"],
        markers: &[],
        calls: &[
            tag("sql", true),
            tag("fr", true),
            tag("fr0", true),
            on("const", &["Fragment"]),
        ],
    },
    SqlTextApi {
        languages: JVM,
        library: "slick",
        detect: &["slick"],
        markers: &[],
        // Groups: none. `sqlu` is the interpolator "for DML statements
        // which produce a row count instead of a result set", yet 7 of its
        // 10 literal sites ran `ALTER`/`CREATE` (migrations); `sql` takes
        // any statement.
        calls: &[tag("sql", false), tag("sqlu", false)],
    },
    SqlTextApi {
        languages: JVM,
        library: "scalikejdbc",
        detect: &["scalikejdbc"],
        markers: &[],
        calls: &[tag("sql", true), tag("sqls", true), stmt("SQL", Any, true)],
    },
    SqlTextApi {
        languages: JVM,
        library: "skunk",
        detect: &["skunk"],
        markers: &[],
        calls: &[tag("sql", true)],
    },
    SqlTextApi {
        languages: JVM,
        library: "anorm",
        detect: &["anorm"],
        markers: &[],
        calls: &[tag("SQL", false), stmt("SQL", Any, true)],
    },
    SqlTextApi {
        languages: JVM,
        library: "quill",
        detect: &["io.getquill"],
        markers: &[],
        calls: &[tag("infix", true), tag("sql", true)],
    },
];
