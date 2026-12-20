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

const SPRING_JDBC: &[SqlCall] = &[
    stmt("queryForObject", Member, true),
    stmt("queryForList", Member, true),
    stmt("queryForMap", Member, true),
    stmt("queryForRowSet", Member, true),
    stmt("queryForStream", Member, true),
    stmt("queryForLong", Member, true),
    stmt("queryForInt", Member, true),
    stmt("batchUpdate", Member, true),
    on("query", JDBC_TEMPLATES),
    on("update", JDBC_TEMPLATES),
    on("execute", JDBC_TEMPLATES),
    stmt("query", Member, false),
    stmt("update", Member, false),
    stmt("execute", Member, false),
    // `JdbcClient`, `DatabaseClient` (R2DBC).
    stmt("sql", Member, true),
    proc_name("withProcedureName", &[]),
    proc_name("withFunctionName", &[]),
];

const JDBC: &[SqlCall] = &[
    stmt("executeQuery", Member, true),
    stmt("executeUpdate", Member, true),
    stmt("executeLargeUpdate", Member, true),
    stmt("prepareStatement", Member, true),
    stmt("prepareCall", Member, true),
    stmt("addBatch", Member, true),
    stmt("nativeSQL", Member, true),
    on("execute", JDBC_STATEMENTS),
    stmt("execute", Member, false),
];

/// Every JVM SQL-carrying API cgg reads.
pub(super) const APIS: &[SqlTextApi] = &[
    // ---- Groovy: `groovy.sql.Sql`; a GString's holes are bound
    // parameters (`cgg_lang::sql_text::jvm`). First, so a script importing
    // `java.sql` too names `groovy.sql` for `sql.execute(…)`. ----
    SqlTextApi {
        languages: JVM,
        library: "groovy.sql",
        detect: &["groovy.sql"],
        markers: &[],
        calls: &[
            stmt("rows", Member, true),
            stmt("eachRow", Member, true),
            stmt("firstRow", Member, true),
            stmt("execute", Member, true),
            stmt("executeUpdate", Member, true),
            stmt("executeInsert", Member, true),
            stmt("query", Member, true),
            stmt("call", Member, true),
            stmt("withBatch", Member, false),
            proc_any("callProcedure"),
            second("rows"),
            second("eachRow"),
            second("firstRow"),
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
    SqlTextApi {
        languages: JVM,
        library: "spring-data-jpa",
        detect: &["org.springframework.data.jpa"],
        markers: &[],
        calls: &[
            ann("Query", &["value"], &["nativeQuery"]),
            ann_proc("Procedure", &["value", "procedureName"]),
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
        calls: &[
            ann("Query", &["value"], &[]),
            ann("DatabaseView", &["value", "viewName"], &[]),
            stmt("execSQL", Member, true),
            stmt("query", Member, false),
        ],
    },
    SqlTextApi {
        languages: JVM,
        library: "mybatis",
        detect: &["org.apache.ibatis"],
        markers: &[],
        calls: &[
            ann("Select", &["value"], &[]),
            ann("Insert", &["value"], &[]),
            ann("Update", &["value"], &[]),
            ann("Delete", &["value"], &[]),
        ],
    },
    SqlTextApi {
        languages: JVM,
        library: "jdbi",
        detect: &["org.jdbi", "org.skife.jdbi"],
        markers: &[],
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
        calls: &[
            stmt("fetch", Member, false),
            stmt("fetchOne", Member, false),
            stmt("fetchSingle", Member, false),
            stmt("fetchOptional", Member, false),
            stmt("fetchValue", Member, false),
            stmt("fetchLazy", Member, false),
            stmt("fetchMany", Member, false),
            stmt("fetchStream", Member, false),
            stmt("execute", Member, false),
            stmt("resultQuery", Any, false),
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
        calls: &[
            stmt("createNativeQuery", Member, true),
            stmt("createSQLQuery", Member, true),
            stmt("createNativeMutationQuery", Member, true),
            proc_name("createStoredProcedureQuery", &[]),
            proc_name("createStoredProcedureCall", &[]),
            ann("NamedNativeQuery", &["query"], &[]),
            ann_proc("NamedStoredProcedureQuery", &["procedureName"]),
            ann("SQLInsert", &["sql"], &[]),
            ann("SQLUpdate", &["sql"], &[]),
            ann("SQLDelete", &["sql"], &[]),
            ann("SQLDeleteAll", &["sql"], &[]),
        ],
    },
    SqlTextApi {
        languages: JVM,
        library: "android-sqlite",
        detect: &["android.database.sqlite", "androidx.sqlite"],
        markers: &[],
        calls: &[
            stmt("rawQuery", Member, true),
            stmt("execSQL", Member, true),
            stmt("compileStatement", Member, true),
        ],
    },
    SqlTextApi {
        languages: JVM,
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
