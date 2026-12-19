//! SQL labelling for Ruby, Rust, C, C++, Objective-C, Swift and Dart
//! (`cgg_core::stdlib::sql_text::native`, `cgg_lang::sql_text::native`).
//!
//! As in `sql_text.rs`: every fixture function is named for what it must
//! get: `pos_<n>` the attribute `sql-call:<library>` (the row's library),
//! `dyn_<n>` that plus `dynamic-sql`, `param_<n>` that plus
//! `dynamic-sql:parameter`, `neg_<n>` no `sql-call:` attribute at all.

use assert_cmd::Command;
use serde_json::Value;
use std::collections::BTreeMap;
use std::fs;
use std::path::Path;
use tempfile::TempDir;

fn write(dir: &Path, name: &str, body: &str) {
    let p = dir.join(name);
    if let Some(parent) = p.parent() {
        fs::create_dir_all(parent).unwrap();
    }
    fs::write(p, body).unwrap();
}

fn cgg(dir: &Path, args: &[&str]) -> Vec<u8> {
    let out = Command::cargo_bin("cgg")
        .unwrap()
        .arg(dir)
        .args(args)
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "cgg failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    out.stdout
}

fn graph(dir: &Path, extra: &[&str]) -> Value {
    let mut args = vec!["-t", "json", "-q"];
    args.extend_from_slice(extra);
    serde_json::from_slice(&cgg(dir, &args)).unwrap()
}

fn callables(g: &Value) -> Vec<&Value> {
    match &g["callables"] {
        Value::Array(a) => a.iter().collect(),
        Value::Object(m) => m.values().collect(),
        _ => vec![],
    }
}

/// Attributes of each callable, by the last segment of its name.
fn attributes(g: &Value) -> BTreeMap<String, Vec<String>> {
    let mut out = BTreeMap::new();
    for c in callables(g) {
        let name = c["simple_name"]
            .as_str()
            .or_else(|| c["qualified_name"].as_str())
            .unwrap_or("");
        // `A::f`, `A.f`, `A#f`, an Objective-C selector `f:table:`.
        let name = name.rsplit("::").next().unwrap_or(name);
        let name = name.split(':').next().unwrap_or(name);
        let name = name.rsplit(['.', '#']).next().unwrap_or(name).to_string();
        let attrs: Vec<String> = c["attributes"]
            .as_array()
            .map(|a| {
                a.iter()
                    .filter_map(|x| x.as_str().map(str::to_string))
                    .collect()
            })
            .unwrap_or_default();
        out.entry(name).or_insert_with(Vec::new).extend(attrs);
    }
    out
}

/// One file per library: `(path, library, source)`.
const FILES: &[(&str, &str, &str)] = &[
    // ---- Ruby ----
    (
        "rb/pg_client.rb",
        "pg",
        "require 'pg'\n\
         QUERY = \"SELECT * FROM users\"\n\
         class Repo\n\
         \x20 def pos_1(conn)\n    conn.exec(\"SELECT 1\")\n  end\n\
         \x20 def pos_2(conn)\n    conn.exec_params(\"SELECT * FROM t WHERE a = $1\", [1])\n  end\n\
         \x20 def pos_3(conn)\n    conn.prepare(\"s1\", \"INSERT INTO t VALUES ($1)\")\n  end\n\
         \x20 def pos_4(conn)\n    conn.exec(QUERY)\n  end\n\
         \x20 def pos_5(conn)\n    sql = <<~SQL\n      SELECT a\n      FROM t\n    SQL\n    conn.exec(sql)\n  end\n\
         \x20 def param_1(conn, name)\n    conn.exec(\"SELECT * FROM t WHERE n = '#{name}'\")\n  end\n\
         \x20 def param_2(conn, where)\n    q = \"SELECT * FROM t\"\n    q << \" WHERE \" + where\n    conn.exec(q)\n  end\n\
         \x20 def param_3(conn, sql)\n    conn.exec(sql)\n  end\n\
         \x20 def dyn_1(conn)\n    conn.exec(\"DELETE FROM t WHERE id = %d\" % [@id])\n  end\n\
         \x20 def neg_1(conn)\n    conn.exec(\"hello world\")\n  end\n\
         \x20 def neg_2\n    exec(\"SELECT 1\")\n  end\n\
         end\n",
    ),
    (
        "rb/my.rb",
        "mysql2",
        "require 'mysql2'\ndef pos_10(client)\n  client.query(\"SELECT 1\")\nend\n",
    ),
    (
        "rb/lite.rb",
        "sqlite3",
        "require 'sqlite3'\n\
         def pos_11(db)\n  db.execute_batch(<<-SQL)\n    CREATE TABLE t (a INT);\n  SQL\nend\n\
         def pos_12(db)\n  db.execute(\"SELECT 1\")\nend\n",
    ),
    (
        "rb/seq.rb",
        "sequel",
        "require 'sequel'\n\
         def pos_13\n  DB[\"SELECT * FROM t\"].all\nend\n\
         def pos_14\n  DB.run(\"CREATE TABLE t (a INT)\")\nend\n\
         def pos_15(ds)\n  ds.where(Sequel.lit(\"a > 1\"))\nend\n\
         def neg_10(h)\n  h[\"select\"]\nend\n\
         def neg_11(h)\n  h.fetch(\"update\")\nend\n",
    ),
    (
        "rb/app/models/user.rb",
        "activerecord",
        "class User < ApplicationRecord\n\
         \x20 def self.pos_20(name)\n    find_by_sql([\"SELECT * FROM users WHERE name = ?\", name])\n  end\n\
         \x20 def self.pos_21\n    where(\"created_at > ?\", 1.day.ago)\n  end\n\
         \x20 def self.pos_22\n    connection.select_all(\"SELECT 1\")\n  end\n\
         \x20 def self.pos_23\n    order(Arel.sql(\"lower(name)\"))\n  end\n\
         \x20 def self.param_20(sql)\n    ActiveRecord::Base.connection.execute(sql)\n  end\n\
         \x20 def self.neg_20\n    where(name: \"x\")\n  end\n\
         \x20 def self.neg_21\n    where(\"published\")\n  end\n\
         end\n",
    ),
    (
        "rb/db/migrate/001_add.rb",
        "activerecord",
        "class AddIndex < ActiveRecord::Migration[7.0]\n\
         \x20 def pos_24\n    execute <<~SQL.squish\n      CREATE INDEX i ON t (a)\n    SQL\n  end\n\
         end\n",
    ),
    (
        "rb/plain.rb",
        "",
        "def neg_30(cur)\n  cur.execute(\"SELECT 1\")\nend\n",
    ),
    // ---- Rust ----
    (
        "rs/sqlx_use.rs",
        "sqlx",
        "use sqlx::PgPool;\n\
         const Q: &str = \"SELECT 1\";\n\
         async fn pos_30(pool: &PgPool) {\n    sqlx::query!(\"SELECT * FROM t WHERE id = $1\", 1).fetch_one(pool).await;\n}\n\
         async fn pos_31(pool: &PgPool) {\n    sqlx::query_as!(User, r#\"SELECT id FROM users\"#).fetch_all(pool).await;\n}\n\
         async fn pos_32(pool: &PgPool) {\n    sqlx::query_as::<_, User>(\"SELECT 1\").fetch_one(pool).await;\n}\n\
         async fn pos_33(pool: &PgPool) {\n    sqlx::query(Q).execute(pool).await;\n}\n\
         async fn param_30(pool: &PgPool, table: &str) {\n    sqlx::query(&format!(\"SELECT * FROM {}\", table)).execute(pool).await;\n}\n\
         async fn neg_31(c: &Client, params: &[(&str, &str)]) {\n    c.get(\"x\").query(params).send().await;\n}\n",
    ),
    (
        "rs/diesel_use.rs",
        "diesel",
        "use diesel::prelude::*;\n\
         fn pos_34(conn: &mut PgConnection) {\n    diesel::sql_query(\"UPDATE t SET a = 1\").execute(conn);\n}\n",
    ),
    (
        "rs/lite.rs",
        "rusqlite",
        "use rusqlite::{params, Connection};\n\
         fn pos_35(conn: &Connection) {\n    conn.execute(\"INSERT INTO t (a) VALUES (?1)\", params![1]);\n}\n\
         fn pos_36(conn: &Connection) {\n    let mut stmt = conn.prepare(\"SELECT a FROM t\").unwrap();\n    stmt.execute([]).unwrap();\n}\n\
         fn pos_37(conn: &Connection) {\n    let mut sql = String::from(\"SELECT a FROM t\");\n    sql.push_str(\" WHERE a = 1\");\n    conn.execute_batch(&sql);\n}\n\
         fn param_31(conn: &Connection, sql: &str) {\n    conn.execute(sql, []);\n}\n\
         fn neg_32(stmt: &mut Statement, p: Params) {\n    stmt.execute(p);\n}\n",
    ),
    (
        "rs/pg.rs",
        "tokio-postgres",
        "use tokio_postgres::Client;\n\
         async fn pos_38(client: &Client) {\n    client.query(\"SELECT 1\", &[]).await;\n}\n\
         async fn pos_39(client: &Client) {\n    client.batch_execute(\"BEGIN; COMMIT;\").await;\n}\n\
         async fn neg_39(conn: &mut PgConn, q: Q) {\n    q.execute(conn).await;\n}\n\
         async fn pos_43(client: &Client) {\n    let stmt = client.prepare(\"SELECT a FROM t\").await.unwrap();\n    client.query(&stmt, &[]).await;\n}\n\
         async fn pos_44(client: &Client) -> Result<(), E> {\n    let stmt = client.prepare(\"DELETE FROM t\").await?;\n    client.execute(&stmt, &[]).await?;\n    Ok(())\n}\n",
    ),
    (
        "rs/sea.rs",
        "sea-orm",
        "use sea_orm::{DbBackend, Statement};\n\
         fn pos_40() {\n    Statement::from_string(DbBackend::Postgres, \"SELECT 1\".to_owned());\n}\n",
    ),
    (
        "rs/my.rs",
        "mysql",
        "use mysql::prelude::*;\n\
         fn pos_41(conn: &mut Conn) {\n    conn.query_drop(\"DELETE FROM t\");\n}\n\
         fn pos_45(conn: &mut Conn) {\n    let stmt = conn.prep(\"SELECT a FROM t WHERE b = ?\").unwrap();\n    conn.exec_drop(&stmt, (1,));\n}\n",
    ),
    (
        "rs/tib.rs",
        "tiberius",
        "use tiberius::{Client, Query};\n\
         fn pos_42() {\n    let q = Query::new(\"SELECT @P1\");\n}\n",
    ),
    // ---- C ----
    (
        "c/lite.c",
        "sqlite3",
        "#include <sqlite3.h>\n\
         #define Q \"SELECT * FROM t\"\n\
         void pos_50(sqlite3 *db) {\n    sqlite3_exec(db, \"CREATE TABLE t (a INT);\" \" INSERT INTO t VALUES (1)\", 0, 0, 0);\n}\n\
         void pos_51(sqlite3 *db) {\n    sqlite3_stmt *st;\n    sqlite3_prepare_v2(db, Q, -1, &st, 0);\n}\n\
         void pos_52(sqlite3 *db) {\n    const char *sql = \"DELETE FROM t\";\n    sqlite3_exec(db, sql, 0, 0, 0);\n}\n\
         void param_50(sqlite3 *db, const char *sql) {\n    sqlite3_exec(db, sql, 0, 0, 0);\n}\n\
         void param_51(sqlite3 *db, int id) {\n    char *s = sqlite3_mprintf(\"DELETE FROM t WHERE id = %d\", id);\n    sqlite3_exec(db, s, 0, 0, 0);\n}\n\
         void neg_50(void) {\n    printf(\"SELECT 1\");\n}\n\
         #define LOOP_A LOOP_B\n\
         #define LOOP_B LOOP_A\n\
         void dyn_150(sqlite3 *db) {\n    sqlite3_exec(db, LOOP_A, 0, 0, 0);\n}\n",
    ),
    (
        "c/wrap.c",
        "sqlite3",
        "#include \"db.h\"\nvoid pos_53(sqlite3 *db) {\n    sqlite3_exec(db, \"VACUUM\", 0, 0, 0);\n}\n",
    ),
    (
        "c/pq.c",
        "libpq",
        "#include <libpq-fe.h>\n\
         void pos_54(PGconn *c) {\n    PQexec(c, \"SELECT 1\");\n}\n\
         void pos_55(PGconn *c) {\n    PQprepare(c, \"s\", \"SELECT $1\", 1, 0);\n}\n\
         void neg_51(PGconn *c) {\n    PQexecPrepared(c, \"s\", 1, 0, 0, 0, 0);\n}\n",
    ),
    (
        "c/my.c",
        "mysql",
        "#include <mysql/mysql.h>\nvoid pos_56(MYSQL *m) {\n    mysql_query(m, \"SELECT 1\");\n}\n",
    ),
    (
        "c/odbc.c",
        "odbc",
        "#include <sql.h>\n#include <sqlext.h>\nvoid pos_57(SQLHSTMT h) {\n    SQLExecDirect(h, (SQLCHAR*)\"SELECT 1\", SQL_NTS);\n}\n\
         void pos_196(SQLHSTMT h) {\n    char stmt[64];\n    strcpy((char *)stmt, \"DROP TABLE t\");\n    SQLExecDirect(h, (SQLCHAR *)stmt, SQL_NTS);\n}\n\
         void pos_197(SQLHSTMT h) {\n    char stmt[64];\n    sprintf(stmt, \"DELETE FROM t\");\n    SQLExecDirect(h, stmt, SQL_NTS);\n}\n\
         void param_198(SQLHSTMT h, int id) {\n    char stmt[64];\n    sprintf(stmt, \"DELETE FROM t WHERE id = %d\", id);\n    SQLExecDirect(h, stmt, SQL_NTS);\n}\n\
         void param_199(SQLHSTMT h, const char *t) {\n    char stmt[64];\n    strcpy(stmt, \"SELECT * FROM \");\n    strcat(stmt, t);\n    SQLExecDirect(h, stmt, SQL_NTS);\n}\n",
    ),
    // ---- C++ ----
    (
        "cpp/qt.cpp",
        "qt-sql",
        "#include <QSqlQuery>\n\
         void pos_60() {\n    QSqlQuery q(\"SELECT 1\");\n}\n\
         void pos_61() {\n    QSqlQuery q;\n    q.prepare(QStringLiteral(\"INSERT INTO t VALUES (?)\"));\n}\n\
         void pos_62() {\n    auto *q = new QSqlQuery(\"SELECT 2\");\n}\n\
         void param_60(QSqlQuery &q, const QString &t) {\n    q.exec(QString(\"SELECT * FROM %1\").arg(t));\n}\n\
         void neg_60(QSqlDatabase db) {\n    QSqlQuery q(db);\n}\n",
    ),
    (
        "cpp/pqxx.cpp",
        "libpqxx",
        "#include <pqxx/pqxx>\n\
         void pos_63(pqxx::work &txn) {\n    txn.exec(\"SELECT 1\");\n}\n\
         void pos_64(pqxx::connection &c) {\n    c.prepare(\"s\", \"SELECT $1\");\n}\n\
         void param_61(pqxx::work &txn, std::string sql) {\n    txn.exec(sql);\n}\n",
    ),
    (
        "cpp/soci.cpp",
        "soci",
        "#include <soci/soci.h>\n\
         void pos_65(soci::session &sql) {\n    int n;\n    sql << \"SELECT count(*) FROM t\", soci::into(n);\n}\n\
         void neg_61(std::ostream &os, std::string s) {\n    os << s;\n}\n",
    ),
    (
        "cpp/sqlitecpp.cpp",
        "SQLiteCpp",
        "#include <SQLiteCpp/SQLiteCpp.h>\n\
         void pos_66(SQLite::Database &db) {\n    SQLite::Statement st(db, \"SELECT 1\");\n}\n\
         void pos_67(SQLite::Database &db) {\n    db.exec(\"DROP TABLE t\");\n}\n",
    ),
    (
        "cpp/lite.cpp",
        "sqlite3",
        "#include <sqlite3.h>\n#include <string>\n\
         void pos_68(sqlite3 *db) {\n    std::string sql = \"SELECT 1\";\n    sqlite3_exec(db, sql.c_str(), 0, 0, 0);\n}\n",
    ),
    // ---- Objective-C ----
    (
        "objc/Store.m",
        "FMDB",
        "#import <FMDB/FMDB.h>\n\
         @implementation Store\n\
         - (void)pos_70:(FMDatabase *)db {\n    [db executeUpdate:@\"DELETE FROM t\"];\n}\n\
         - (void)pos_71:(FMDatabase *)db {\n    FMResultSet *s = [db executeQuery:@\"SELECT * FROM t WHERE a = ?\", @1];\n}\n\
         - (void)param_70:(FMDatabase *)db table:(NSString *)table {\n    [db executeQuery:[NSString stringWithFormat:@\"SELECT * FROM %@\", table]];\n}\n\
         - (void)neg_70:(Foo *)f {\n    [f runQuery:@\"SELECT 1\"];\n}\n\
         @end\n",
    ),
    (
        "objc/Raw.m",
        "sqlite3",
        "#import <sqlite3.h>\n\
         @implementation Raw\n\
         - (void)pos_72:(sqlite3 *)db {\n    sqlite3_exec(db, \"SELECT 1\", NULL, NULL, NULL);\n}\n\
         @end\n",
    ),
    // ---- Swift ----
    (
        "swift/Grdb.swift",
        "GRDB",
        "import GRDB\n\
         func pos_80(db: Database) throws {\n    try db.execute(sql: \"INSERT INTO t VALUES (?)\", arguments: [1])\n}\n\
         func pos_81(db: Database) throws {\n    let rows = try Row.fetchAll(db, sql: \"SELECT * FROM t\")\n}\n\
         func pos_82(db: Database, id: Int) throws {\n    try db.execute(literal: \"DELETE FROM t WHERE id = \\(id)\")\n}\n\
         func param_80(db: Database, name: String) throws {\n    try db.execute(sql: \"SELECT * FROM \\(name)\")\n}\n\
         func neg_80(db: Database, request: Request) throws {\n    try request.execute(db)\n}\n",
    ),
    (
        "swift/Lite.swift",
        "sqlite3",
        "import SQLite3\n\
         func pos_83(db: OpaquePointer?) {\n    sqlite3_exec(db, \"PRAGMA journal_mode=WAL\", nil, nil, nil)\n}\n",
    ),
    (
        "swift/SqliteSwift.swift",
        "SQLite.swift",
        "import SQLite\n\
         func pos_84(db: Connection) throws {\n    try db.run(\"CREATE TABLE t (a INT)\")\n}\n\
         func neg_81(db: Connection, users: Table) throws {\n    try db.prepare(users)\n}\n",
    ),
    (
        "swift/Pg.swift",
        "PostgresNIO",
        "import PostgresNIO\n\
         func pos_85(conn: PostgresConnection, id: Int) async throws {\n    try await conn.query(\"SELECT * FROM t WHERE id = \\(id)\", logger: logger)\n}\n",
    ),
    (
        "swift/Kit.swift",
        "SQLKit",
        "import SQLKit\n\
         func pos_86(db: SQLDatabase) async throws {\n    try await db.raw(\"SELECT 1\").run()\n}\n\
         func param_81(db: SQLDatabase, t: String) async throws {\n    try await db.raw(\"SELECT * FROM \\(unsafeRaw: t)\").run()\n}\n",
    ),
    // ---- Dart ----
    (
        "dart/lite.dart",
        "sqflite",
        "import 'package:sqflite/sqflite.dart';\n\
         Future<void> pos_90(Database db) async {\n  await db.rawQuery('SELECT * FROM t WHERE a = ?', [1]);\n}\n\
         Future<void> pos_91(Database db) async {\n  const sql = '''\n    CREATE TABLE t (a INTEGER)\n  ''';\n  await db.execute(sql);\n}\n\
         Future<void> param_90(Database db, String table) async {\n  await db.rawQuery('SELECT * FROM $table');\n}\n\
         Future<void> neg_90(Database db) async {\n  await db.query('t', where: 'a = ?');\n}\n",
    ),
    (
        "dart/drift.dart",
        "drift",
        "import 'package:drift/drift.dart';\n\
         Future<void> pos_92(AppDb db) async {\n  await db.customSelect('SELECT 1').get();\n}\n",
    ),
    (
        "dart/pg.dart",
        "postgres",
        "import 'package:postgres/postgres.dart';\n\
         Future<void> pos_93(Connection conn) async {\n  await conn.execute(Sql.named('SELECT * FROM t WHERE id = @id'), parameters: {'id': 1});\n}\n",
    ),
    (
        "dart/sq3.dart",
        "sqlite3",
        "import 'package:sqlite3/sqlite3.dart';\n\
         void pos_94(Database db) {\n  db.execute('CREATE TABLE t (a INT)');\n}\n\
         void neg_195(AppDb db) {\n  db.select(db.storeEntity).get();\n}\n",
    ),
    (
        "dart/my.dart",
        "mysql1",
        "import 'package:mysql1/mysql1.dart';\n\
         Future<void> pos_95(MySqlConnection conn) async {\n  await conn.query('SELECT 1');\n}\n",
    ),
];

#[test]
fn every_native_row_labels_its_calls_and_nothing_else() {
    let tmp = TempDir::new().unwrap();
    for (path, _, src) in FILES {
        write(tmp.path(), path, src);
    }
    write(tmp.path(), "c/db.h", "#include <sqlite3.h>\n");
    let attrs = attributes(&graph(tmp.path(), &[]));
    let mut errs = Vec::new();
    for (path, lib, src) in FILES {
        for name in src
            .split(|c: char| !(c.is_alphanumeric() || c == '_'))
            .filter(|w| {
                ["pos_", "neg_", "dyn_", "param_"]
                    .iter()
                    .any(|p| w.starts_with(p))
            })
        {
            let got = attrs.get(name).cloned().unwrap_or_default();
            let labels: Vec<&String> =
                got.iter().filter(|a| a.starts_with("sql-call:")).collect();
            let want = format!("sql-call:{lib}");
            let dynamic = got.iter().any(|a| a == "dynamic-sql");
            let param = got.iter().any(|a| a == "dynamic-sql:parameter");
            let ok = if name.starts_with("neg_") {
                labels.is_empty()
            } else {
                labels == vec![&want]
                    && (name.starts_with("pos_") && !dynamic
                        || name.starts_with("dyn_") && dynamic && !param
                        || name.starts_with("param_") && dynamic && param)
            };
            if !ok {
                errs.push(format!("{path} {name}: {got:?}"));
            }
        }
    }
    assert!(errs.is_empty(), "wrong labels:\n{}", errs.join("\n"));
}

/// Host code of these languages reaches a procedure the tree defines in a
/// `.sql` file, `Via::Ffi("host-sql")`.
#[test]
fn native_hosts_reach_in_tree_procedures() {
    let tmp = TempDir::new().unwrap();
    write(
        tmp.path(),
        "db/procs.sql",
        "CREATE PROCEDURE refresh_stats(IN x INT)\nBEGIN\n  SELECT 1;\nEND\n@\n",
    );
    write(
        tmp.path(),
        "app.rb",
        "require 'pg'\ndef run_rb(conn)\n  conn.exec(\"CALL refresh_stats(1)\")\nend\n",
    );
    write(
        tmp.path(),
        "app.rs",
        "use tokio_postgres::Client;\nasync fn run_rs(c: &Client) {\n    c.execute(\"CALL refresh_stats($1)\", &[&1]).await;\n}\n",
    );
    write(
        tmp.path(),
        "app.c",
        "#include <libpq-fe.h>\nvoid run_c(PGconn *c) {\n    PQexec(c, \"CALL refresh_stats(1)\");\n}\n",
    );
    let g = graph(tmp.path(), &[]);
    let names: BTreeMap<String, String> = callables(&g)
        .iter()
        .map(|c| {
            (
                c["id"].as_str().unwrap_or("").to_string(),
                c["simple_name"].as_str().unwrap_or("").to_string(),
            )
        })
        .collect();
    let mut edges: Vec<(String, String)> = g["edges"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|e| e["via"]["family"] == "host-sql")
        .map(|e| {
            (
                names[e["src"].as_str().unwrap()].clone(),
                names[e["dst"].as_str().unwrap()].clone(),
            )
        })
        .collect();
    edges.sort();
    let want: Vec<(String, String)> = ["run_c", "run_rb", "run_rs"]
        .iter()
        .map(|s| (s.to_string(), "refresh_stats".to_string()))
        .collect();
    assert_eq!(edges, want);
}

/// Embedded `EXEC SQL` in C keeps its own label, beside the client rows.
#[test]
fn embedded_sql_is_unchanged() {
    let tmp = TempDir::new().unwrap();
    write(
        tmp.path(),
        "e.sqc",
        "#include <stdio.h>\nvoid emb(void) {\n    EXEC SQL DELETE FROM t;\n}\n",
    );
    let attrs = attributes(&graph(tmp.path(), &[]));
    assert_eq!(
        attrs
            .get("emb")
            .map(|a| a.iter().filter(|x| x.starts_with("sql-call:")).count()),
        Some(1),
        "{attrs:?}"
    );
    assert!(attrs["emb"].contains(&"sql-call:embedded-sql".to_string()));
}

/// Labels are identical at any `--jobs`.
#[test]
fn native_labels_are_deterministic() {
    let tmp = TempDir::new().unwrap();
    for (path, _, src) in FILES {
        write(tmp.path(), path, src);
    }
    let a = graph(tmp.path(), &["--jobs", "1"]);
    let b = graph(tmp.path(), &["--jobs", "4"]);
    assert_eq!(a["callables"], b["callables"]);
    assert_eq!(a["edges"], b["edges"]);
}

/// `--externals=sql`: a Rust macro and a C call are `sql` sites named by
/// their verb.
#[test]
fn native_externals_sites() {
    let tmp = TempDir::new().unwrap();
    write(
        tmp.path(),
        "a.rs",
        "use sqlx::PgPool;\nasync fn f(p: &PgPool) {\n    sqlx::query!(\"DELETE FROM t\").execute(p).await;\n}\n",
    );
    write(
        tmp.path(),
        "a.c",
        "#include <sqlite3.h>\nvoid g(sqlite3 *db) {\n    sqlite3_exec(db, \"UPDATE t SET a = 1\", 0, 0, 0);\n}\n",
    );
    let r: Value = serde_json::from_slice(&cgg(
        tmp.path(),
        &[
            "--externals=sql",
            "--externals-format",
            "json",
            "--no-graph",
            "-q",
        ],
    ))
    .unwrap();
    let mut got: Vec<(String, String)> = r["libraries"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|l| l["kind"] == "sql")
        .flat_map(|l| {
            let name = l["name"].as_str().unwrap_or("").to_string();
            l["sites"]
                .as_array()
                .cloned()
                .unwrap_or_default()
                .into_iter()
                .map(move |s| {
                    (name.clone(), s["symbol"].as_str().unwrap_or("").to_string())
                })
        })
        .collect();
    got.sort();
    assert_eq!(
        got,
        vec![
            ("sqlite3".to_string(), "UPDATE".to_string()),
            ("sqlx".to_string(), "DELETE".to_string())
        ]
    );
}
