//! Statement groups supplied by the API function's name
//! (`SqlCall::group`) for the native wave (Ruby, Rust, C, C++,
//! Objective-C, Swift, Dart) and the scripting wave (Elixir, Erlang,
//! Haskell, OCaml, Clojure, R, Julia, Lua, Perl, PowerShell, Bash, Zig).
//!
//! The text of every fixture is computed (a parameter), so the group can
//! only come from the name: `gi_<group>_<n>` must carry exactly
//! `sql-<group>:api`, `g_none_<n>` a `sql-call:` label and no group at
//! all (a function that runs any statement), and `g_<group>_<n>` the
//! plain `sql-<group>` the text gives where it disagrees with the name.

use assert_cmd::Command;
use serde_json::Value;
use std::collections::BTreeMap;
use std::fs;
use std::path::Path;
use tempfile::TempDir;

const GROUPS: &[&str] = &["read", "write", "schema", "proc", "transaction"];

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
        let name = name.rsplit("::").next().unwrap_or(name);
        let name = name.rsplit('/').next().unwrap_or(name);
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

/// One file per mapping family: `(path, source)`.
const FILES: &[(&str, &str)] = &[
    // ---- Ruby ----
    (
        "rb/app/models/user.rb",
        "class User < ApplicationRecord\n\
         \x20 def self.gi_read_1(sql)\n    connection.select_all(sql)\n  end\n\
         \x20 def self.gi_read_2(sql)\n    find_by_sql(sql)\n  end\n\
         \x20 def self.gi_write_1(sql)\n    connection.exec_insert(sql)\n  end\n\
         \x20 def self.gi_write_2(sql)\n    connection.exec_delete(sql)\n  end\n\
         \x20 def self.g_none_1(sql)\n    connection.execute(sql)\n  end\n\
         end\n",
    ),
    (
        "rb/lite.rb",
        "require 'sqlite3'\n\
         def g_none_xread3(db, sql)\n  db.get_first_row(sql)\nend\n\
         def g_none_2(db, sql)\n  db.execute(sql)\nend\n",
    ),
    // ---- Rust ----
    (
        "rs/sqlx_use.rs",
        "use sqlx::PgPool;\n\
         async fn g_none_xread10(pool: &PgPool, sql: &str) {\n    sqlx::query_as::<_, User>(sql).fetch_all(pool).await;\n}\n\
         async fn g_none_10(pool: &PgPool, sql: &str) {\n    sqlx::query(sql).execute(pool).await;\n}\n",
    ),
    (
        "rs/pg.rs",
        "use tokio_postgres::Client;\n\
         async fn g_none_xread11(client: &Client, sql: &str) {\n    client.query(sql, &[]).await;\n}\n\
         async fn g_none_11(client: &Client, sql: &str) {\n    client.execute(sql, &[]).await;\n}\n",
    ),
    (
        "rs/my.rs",
        "use mysql::prelude::*;\n\
         fn g_none_xread12(conn: &mut Conn, sql: String) {\n    let r: Option<i32> = conn.query_first(sql).unwrap();\n}\n\
         fn g_none_12(conn: &mut Conn, sql: String) {\n    conn.query_drop(sql);\n}\n",
    ),
    (
        "rs/lite.rs",
        "use rusqlite::Connection;\n\
         fn g_write_13(conn: &Connection) {\n    conn.query_row(\"DELETE FROM t RETURNING a\", [], |r| r.get::<_, i32>(0));\n}\n",
    ),
    // ---- C, C++ ----
    (
        "c/lite.c",
        "#include <sqlite3.h>\n\
         void g_none_xread20(sqlite3 *db, const char *sql) {\n    char **r; int n, m;\n    sqlite3_get_table(db, sql, &r, &n, &m, 0);\n}\n\
         void g_none_20(sqlite3 *db, const char *sql) {\n    sqlite3_exec(db, sql, 0, 0, 0);\n}\n",
    ),
    (
        "cpp/pqxx.cpp",
        "#include <pqxx/pqxx>\n\
         void g_none_xread21(pqxx::work &txn, std::string sql) {\n    txn.exec1(sql);\n}\n\
         void g_none_21(pqxx::work &txn, std::string sql) {\n    txn.exec(sql);\n}\n",
    ),
    // ---- Objective-C ----
    (
        "objc/Store.m",
        "#import <FMDB/FMDB.h>\n\
         @implementation Store\n\
         - (void)gi_read_30:(FMDatabase *)db sql:(NSString *)sql {\n    [db executeQuery:sql];\n}\n\
         - (void)g_none_30:(FMDatabase *)db sql:(NSString *)sql {\n    [db executeUpdate:sql];\n}\n\
         @end\n",
    ),
    // ---- Swift ----
    (
        "swift/Grdb.swift",
        "import GRDB\n\
         func g_none_xread31(db: Database, q: String) throws {\n    let rows = try Row.fetchAll(db, sql: q)\n}\n\
         func g_none_31(db: Database, q: String) throws {\n    try db.execute(sql: q)\n}\n",
    ),
    // ---- Dart ----
    (
        "dart/lite.dart",
        "import 'package:sqflite/sqflite.dart';\n\
         Future<void> gi_read_40(Database db, String sql) async {\n  await db.rawQuery(sql);\n}\n\
         Future<void> gi_write_40(Database db, String sql) async {\n  await db.rawInsert(sql);\n}\n\
         Future<void> gi_write_41(Database db, String sql) async {\n  await db.rawDelete(sql);\n}\n\
         Future<void> g_none_40(Database db, String sql) async {\n  await db.execute(sql);\n}\n\
         Future<void> g_write_42(Database db) async {\n  await db.rawQuery('INSERT INTO t VALUES (1)');\n}\n",
    ),
    (
        "dart/drift.dart",
        "import 'package:drift/drift.dart';\n\
         Future<void> gi_write_43(AppDb db, String sql) async {\n  await db.customUpdate(sql);\n}\n\
         Future<void> g_none_41(AppDb db, String sql) async {\n  await db.customStatement(sql);\n}\n",
    ),
    // ---- Erlang ----
    (
        "erl/od.erl",
        "-module(od).\n\
         gi_read_50(R, Sql) -> odbc:select_count(R, Sql).\n\
         g_none_50(R, Sql) -> odbc:sql_query(R, Sql).\n",
    ),
    // ---- Haskell ----
    (
        "hs/Pg.hs",
        "module Pg where\n\
         import Database.PostgreSQL.Simple\n\
         g_none_xread51 conn q = query_ conn q\n\
         g_none_xwrite51 conn q rows = executeMany conn q rows\n\
         g_none_51 conn q = execute_ conn q\n",
    ),
    // ---- OCaml ----
    (
        "ml/caqti.ml",
        "let gi_read_52 q = Caqti_request.find Caqti_type.int Caqti_type.string q\n\
         let g_none_52 q = Caqti_request.exec Caqti_type.int Caqti_type.unit q\n",
    ),
    // ---- Clojure ----
    (
        "clj/jj.clj",
        "(ns app.jj (:require [clojure.java.jdbc :as j]))\n\
         (defn gi_read_53 [db sql] (j/query db [sql]))\n\
         (defn g_none_53 [db sql] (j/execute! db [sql]))\n",
    ),
    (
        "clj/nj.clj",
        "(ns app.nj (:require [next.jdbc :as jdbc]))\n\
         (defn g_none_xwrite54 [ds sql rows] (jdbc/execute-batch! ds sql rows {}))\n\
         (defn g_none_54 [ds sql] (jdbc/execute! ds [sql]))\n",
    ),
    // ---- R ----
    (
        "r/dbi.R",
        "library(DBI)\n\
         gi_read_55 <- function(con, q) dbGetQuery(con, q)\n\
         gi_read_56 <- function(con, q) dbSendQuery(con, q)\n\
         g_none_55 <- function(con, q) dbExecute(con, q)\n",
    ),
    // ---- Julia ----
    (
        "jl/dbi.jl",
        "using SQLite, DBInterface\n\
         function g_none_xwrite57(db, q)\n    DBInterface.executemany(db, q)\nend\n\
         function g_none_57(db, q)\n    DBInterface.execute(db, q)\nend\n",
    ),
    // ---- Lua ----
    (
        "lua/lsq.lua",
        "local sqlite3 = require(\"lsqlite3\")\n\
         local function g_none_xread58(db, q)\n  for row in db:nrows(q) do print(row) end\nend\n\
         local function g_none_58(db, q)\n  db:exec(q)\nend\n",
    ),
    (
        "lua/lapis.lua",
        "local db = require(\"lapis.db\")\n\
         local function gi_read_59()\n  db.select(\"* FROM t WHERE id = ?\", 1)\nend\n",
    ),
    // ---- Perl ----
    (
        "pl/dbi.pl",
        "use DBI;\n\
         sub g_none_xread60 {\n  my ($dbh, $q) = @_;\n  $dbh->selectall_arrayref($q);\n}\n\
         sub g_none_60 {\n  my ($dbh, $q) = @_;\n  $dbh->do($q);\n}\n",
    ),
    // ---- Zig ----
    (
        "zig/lite.zig",
        "const sqlite = @import(\"sqlite\");\n\
         fn g_none_xread61(db: *sqlite.Db, q: []const u8) !void {\n    const row = try db.oneDynamic(i32, q, .{}, .{});\n    _ = row;\n}\n\
         fn g_none_61(db: *sqlite.Db, q: []const u8) !void {\n    try db.execDynamic(q, .{}, .{});\n}\n",
    ),
];

/// The groups a fixture name asks for, and whether they are inferred.
fn wanted(name: &str) -> Option<(Vec<String>, bool)> {
    let (inferred, rest) = if let Some(r) = name.strip_prefix("gi_") {
        (true, r)
    } else if let Some(r) = name.strip_prefix("g_") {
        (false, r)
    } else {
        return None;
    };
    let groups: Vec<String> = rest
        .split('_')
        .filter(|w| GROUPS.contains(w))
        .map(str::to_string)
        .collect();
    Some((groups, inferred))
}

fn fixture() -> TempDir {
    let tmp = TempDir::new().unwrap();
    for (path, body) in FILES {
        write(tmp.path(), path, body);
    }
    tmp
}

#[test]
fn api_names_supply_statement_groups() {
    let tmp = fixture();
    let g: Value =
        serde_json::from_slice(&cgg(tmp.path(), &["-t", "json", "-q"])).unwrap();
    let attrs = attributes(&g);
    let expected = FILES
        .iter()
        .flat_map(|(_, body)| {
            body.split(|c: char| !(c.is_alphanumeric() || c == '_'))
                .filter(|w| wanted(w).is_some())
                .collect::<Vec<_>>()
        })
        .collect::<std::collections::BTreeSet<_>>();
    let mut errs = Vec::new();
    for name in &expected {
        let (want, inferred) = wanted(name).unwrap();
        let Some(got) = attrs.get(*name) else {
            errs.push(format!("{name}: not extracted"));
            continue;
        };
        let mut labels: Vec<String> = got
            .iter()
            .filter(|a| {
                a.strip_prefix("sql-")
                    .map(|r| r.trim_end_matches(":api"))
                    .is_some_and(|g| GROUPS.contains(&g))
            })
            .cloned()
            .collect();
        labels.sort();
        let mut expect: Vec<String> = want
            .iter()
            .map(|g| {
                if inferred {
                    format!("sql-{g}:api")
                } else {
                    format!("sql-{g}")
                }
            })
            .collect();
        expect.sort();
        if labels != expect || !got.iter().any(|a| a.starts_with("sql-call:")) {
            errs.push(format!("{name}: want {expect:?}, got {got:?}"));
        }
    }
    assert!(expected.len() >= 50, "only {} fixtures", expected.len());
    assert!(errs.is_empty(), "wrong group labels:\n{}", errs.join("\n"));
}

/// Where the text names a statement the API name disagrees with, the text
/// wins and the name's group is recorded as the conflict.
#[test]
fn the_text_wins_over_the_api_name() {
    let tmp = fixture();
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
    let mut by: BTreeMap<String, Value> = BTreeMap::new();
    for lib in r["libraries"].as_array().unwrap() {
        if lib["kind"] != "sql" {
            continue;
        }
        for s in lib["sites"].as_array().cloned().unwrap_or_default() {
            let c = s["caller_qualified_name"]
                .as_str()
                .unwrap_or("")
                .to_string();
            let c = c.rsplit(['.', ':', '/']).next().unwrap_or(&c).to_string();
            by.insert(c, s["sql"].clone());
        }
    }
    // rusqlite `query_row` has no API group (0.20.1): no conflict.
    let s = &by["g_write_13"];
    assert_eq!(s["groups"], serde_json::json!(["write"]), "{s}");
    assert!(s.get("conflicting_api_group").is_none(), "{s}");
    for name in ["g_write_42"] {
        let s = by.get(name).unwrap_or_else(|| panic!("{name}: {by:?}"));
        assert_eq!(s["groups"], serde_json::json!(["write"]), "{name}");
        assert!(s.get("groups_inferred").is_none(), "{name}: {s}");
        assert_eq!(s["conflicting_api_group"], "read", "{name}");
    }
    for name in ["gi_read_40", "gi_write_40"] {
        let s = &by[name];
        assert_eq!(s["groups_inferred"], true, "{name}: {s}");
        assert!(s.get("conflicting_api_group").is_none(), "{name}: {s}");
    }
    assert!(
        by["g_none_40"].get("groups").is_none(),
        "{}",
        by["g_none_40"]
    );
}

/// A bare Clojure call counts only when the file refers the name from the
/// library (`:refer [query]`, `:refer :all`, `:use`); a function of the
/// file's own named like a library one does not, and neither does a call
/// in a `(comment …)` or `#_` form.
#[test]
fn clojure_bare_calls_need_a_refer() {
    let tmp = TempDir::new().unwrap();
    write(
        tmp.path(),
        "clj/local.clj",
        "(ns app.local (:require [next.jdbc :as jdbc]))\n\
         (defn query [db q] (jdbc/execute! db [q]))\n\
         (defn neg_c1 [db] (query db \"SELECT 1\"))\n\
         (defn neg_c2 [ds] (comment (jdbc/execute! ds [\"DELETE FROM t\"])) nil)\n\
         (defn neg_c3 [ds] #_(jdbc/execute! ds [\"DELETE FROM t\"]) nil)\n\
         (defn pos_c0 [ds] (jdbc/execute! ds [\"DELETE FROM t\"]))\n",
    );
    write(
        tmp.path(),
        "clj/refer.clj",
        "(ns app.refer (:require [next.jdbc.sql :refer [insert! query]]))\n\
         (defn pos_c1 [db] (query db [\"SELECT 1\"]))\n\
         (defn neg_c4 [db] (execute! db [\"SELECT 1\"]))\n",
    );
    write(
        tmp.path(),
        "clj/all.clj",
        "(ns app.all (:require [clojure.java.jdbc :refer :all]))\n\
         (defn pos_c2 [db] (query db [\"SELECT 1\"]))\n",
    );
    write(
        tmp.path(),
        "clj/use.clj",
        "(ns app.use (:use [clojure.java.jdbc]))\n\
         (defn pos_c3 [db] (query db [\"SELECT 1\"]))\n",
    );
    let g: Value =
        serde_json::from_slice(&cgg(tmp.path(), &["-t", "json", "-q"])).unwrap();
    let attrs = attributes(&g);
    let labelled = |n: &str| {
        attrs
            .get(n)
            .unwrap_or_else(|| panic!("{n} not extracted: {attrs:?}"))
            .iter()
            .any(|a| a.starts_with("sql-call:"))
    };
    for n in ["pos_c0", "pos_c1", "pos_c2", "pos_c3"] {
        assert!(labelled(n), "{n}: {:?}", attrs[n]);
    }
    for n in ["neg_c1", "neg_c2", "neg_c3", "neg_c4"] {
        assert!(!labelled(n), "{n}: {:?}", attrs[n]);
    }
}
