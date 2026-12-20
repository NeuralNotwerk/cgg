//! Statement groups read off multi-line SQL text in every host language:
//! a `WITH RECURSIVE … UNION … SELECT` holding `--` comment lines and
//! interpolation holes, written with real line breaks (heredocs, text
//! blocks, raw and triple-quoted strings) and with `\n` escapes. A `--`
//! comment ends at the line break, so the main `SELECT` is read and
//! every `g_read_*` function carries `sql-read` (#0.20.1: PHP heredocs
//! lost their line breaks, and escaped line breaks were kept as written).
//!
//! Also: text naming only statements that have no group (`PRAGMA`,
//! `EXPLAIN`) through an API whose name has a group gets no group and no
//! conflict.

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

/// SQL attributes of each `g_*` callable.
fn labels(g: &Value) -> BTreeMap<String, Vec<String>> {
    let cs: Vec<&Value> = match &g["callables"] {
        Value::Array(a) => a.iter().collect(),
        Value::Object(m) => m.values().collect(),
        _ => vec![],
    };
    let mut out = BTreeMap::new();
    for c in cs {
        let n = c["simple_name"]
            .as_str()
            .or_else(|| c["qualified_name"].as_str())
            .unwrap_or("");
        let Some(at) = n.find("g_") else { continue };
        let name: String = n[at..]
            .chars()
            .take_while(|c| c.is_alphanumeric() || *c == '_')
            .collect();
        let attrs = c["attributes"]
            .as_array()
            .map(|a| {
                a.iter()
                    .filter_map(|x| x.as_str())
                    .filter(|x| x.starts_with("sql-"))
                    .map(str::to_string)
                    .collect::<Vec<_>>()
            })
            .unwrap_or_default();
        out.entry(name).or_insert_with(Vec::new).extend(attrs);
    }
    out
}

/// `(path, source)`: one or two `g_read_*` functions per language and
/// string form.
const FILES: &[(&str, &str)] = &[
    (
        "c/q.c",
        r##"#include <sqlite3.h>
void g_read_c1(sqlite3 *db) {
    sqlite3_exec(db,
        "WITH RECURSIVE t AS (\n"
        "  -- anchor (depth 0)\n"
        "  SELECT 1 AS id\n"
        "  UNION\n"
        "  -- recursive\n"
        "  SELECT id + 1 FROM t\n"
        ")\n"
        "SELECT DISTINCT id FROM t", 0, 0, 0);
}
"##,
    ),
    (
        "clj/e.clj",
        r##"(ns app.e (:require [next.jdbc :as jdbc]))
(defn g_read_clje [ds col]
  (jdbc/execute! ds [(str "WITH RECURSIVE t AS (\n -- anchor (depth 0)\n SELECT " col " AS id\n UNION\n SELECT id + 1 FROM t\n)\nSELECT DISTINCT id FROM t")]))
"##,
    ),
    (
        "clj/q.clj",
        r##"(ns app.q (:require [next.jdbc :as jdbc]))
(defn g_read_clj1 [ds col]
  (jdbc/execute! ds [(str "
    WITH RECURSIVE t AS (
      -- anchor (depth 0)
      SELECT " col " AS id, 1 AS depth FROM e
      UNION
      -- recursive: follow edges
      SELECT e.id, t.depth + 1 FROM e JOIN t ON e.src = t.id
    )
    SELECT DISTINCT id FROM t")]))
"##,
    ),
    (
        "cpp/q.cpp",
        r##"#include <pqxx/pqxx>
void g_read_cpp1(pqxx::work &txn) {
    txn.exec(R"(
    WITH RECURSIVE t AS (
        -- anchor (depth 0)
        SELECT 1 AS id
        UNION
        -- recursive: follow edges
        SELECT id + 1 FROM t
    )
    SELECT DISTINCT id FROM t)");
}
"##,
    ),
    (
        "cs/E.cs",
        r##"using Dapper;
using System.Data;
class E {
    void g_read_cse(IDbConnection c, string col) {
        c.Query<int>("WITH RECURSIVE t AS (\n -- anchor (depth 0)\n SELECT " + col + " AS id\n UNION\n SELECT id + 1 FROM t\n)\nSELECT DISTINCT id FROM t");
    }
}
"##,
    ),
    (
        "cs/Q.cs",
        r##"using Dapper;
using System.Data;
class Q {
    void g_read_cs1(IDbConnection c, string col) {
        c.Query<int>($@"
            WITH RECURSIVE t AS (
                -- anchor (depth 0)
                SELECT {col} AS id, 1 AS depth FROM e
                UNION
                -- recursive: follow edges
                SELECT e.id, t.depth + 1 FROM e JOIN t ON e.src = t.id
            )
            SELECT DISTINCT id FROM t");
    }
    void g_read_cs2(IDbConnection c, string col) {
        c.Query<int>($"""
            WITH RECURSIVE t AS (
                -- anchor (depth 0)
                SELECT {col} AS id, 1 AS depth FROM e
                UNION
                -- recursive: follow edges
                SELECT e.id, t.depth + 1 FROM e JOIN t ON e.src = t.id
            )
            SELECT DISTINCT id FROM t
            """);
    }
}
"##,
    ),
    (
        "dart/e.dart",
        r##"import 'package:sqflite/sqflite.dart';
Future<void> g_read_darte(Database db, String col) async {
  await db.execute("WITH RECURSIVE t AS (\n -- anchor (depth 0)\n SELECT $col AS id\n UNION\n SELECT id + 1 FROM t\n)\nSELECT DISTINCT id FROM t");
}
"##,
    ),
    (
        "dart/q.dart",
        r##"import 'package:sqflite/sqflite.dart';
Future<void> g_read_dart1(Database db, String col) async {
  await db.execute('''
    WITH RECURSIVE t AS (
      -- anchor (depth 0)
      SELECT $col AS id, 1 AS depth FROM e
      UNION
      -- recursive: follow edges
      SELECT e.id, t.depth + 1 FROM e JOIN t ON e.src = t.id
    )
    SELECT DISTINCT id FROM t
  ''');
}
"##,
    ),
    (
        "ex/e.ex",
        r##"defmodule E do
  def g_read_exe(repo, col) do
    Ecto.Adapters.SQL.query!(repo, "WITH RECURSIVE t AS (\n -- anchor (depth 0)\n SELECT #{col} AS id\n UNION\n SELECT id + 1 FROM t\n)\nSELECT DISTINCT id FROM t", [])
  end
end
"##,
    ),
    (
        "ex/q.ex",
        r##"defmodule Q do
  def g_read_ex1(repo, col) do
    Ecto.Adapters.SQL.query!(repo, """
    WITH RECURSIVE t AS (
      -- anchor (depth 0)
      SELECT #{col} AS id, 1 AS depth FROM e
      UNION
      -- recursive: follow edges
      SELECT e.id, t.depth + 1 FROM e JOIN t ON e.src = t.id
    )
    SELECT DISTINCT id FROM t
    """, [])
  end
end
"##,
    ),
    (
        "fs/E.fs",
        r##"module E
open Microsoft.Data.Sqlite
let g_read_fse (c: SqliteConnection) (col: string) =
    let cmd = new SqliteCommand("WITH RECURSIVE t AS (\n -- anchor (depth 0)\n SELECT " + col + " AS id\n UNION\n SELECT id + 1 FROM t\n)\nSELECT DISTINCT id FROM t", c)
    cmd.ExecuteNonQuery()
"##,
    ),
    (
        "fs/Q.fs",
        r##"module Q
open Microsoft.Data.Sqlite
let g_read_fs1 (c: SqliteConnection) (col: string) =
    let cmd = new SqliteCommand($"""
        WITH RECURSIVE t AS (
            -- anchor (depth 0)
            SELECT {col} AS id, 1 AS depth FROM e
            UNION
            -- recursive: follow edges
            SELECT e.id, t.depth + 1 FROM e JOIN t ON e.src = t.id
        )
        SELECT DISTINCT id FROM t""", c)
    cmd.ExecuteNonQuery()
"##,
    ),
    (
        "go/e.go",
        r##"package q

import "database/sql"

func g_read_goe(db *sql.DB, col string) {
	db.Query("WITH RECURSIVE t AS (\n -- anchor (depth 0)\n SELECT " + col + " AS id\n UNION\n SELECT id + 1 FROM t\n)\nSELECT DISTINCT id FROM t")
}
"##,
    ),
    (
        "go/q.go",
        r##"package q

import (
	"database/sql"
	"fmt"
)

func g_read_go1(db *sql.DB, col string) {
	db.Exec(fmt.Sprintf(`
	WITH RECURSIVE t AS (
		-- anchor (depth 0)
		SELECT %s AS id, 1 AS depth FROM e
		UNION
		-- recursive: follow edges
		SELECT e.id, t.depth + 1 FROM e JOIN t ON e.src = t.id
	)
	SELECT DISTINCT id FROM t`, col))
}
"##,
    ),
    (
        "groovy/E.groovy",
        r##"import groovy.sql.Sql
class E {
    def g_read_groovye(Sql sql, String col) {
        sql.rows("WITH RECURSIVE t AS (\n -- anchor (depth 0)\n SELECT " + col + " AS id\n UNION\n SELECT id + 1 FROM t\n)\nSELECT DISTINCT id FROM t")
    }
}
"##,
    ),
    (
        "groovy/Q.groovy",
        r##"import groovy.sql.Sql
class Q {
    def g_read_groovy1(Sql sql, String col) {
        sql.rows("""
            WITH RECURSIVE t AS (
                -- anchor (depth 0)
                SELECT ${col} AS id, 1 AS depth FROM e
                UNION
                -- recursive: follow edges
                SELECT e.id, t.depth + 1 FROM e JOIN t ON e.src = t.id
            )
            SELECT DISTINCT id FROM t
        """.toString())
    }
}
"##,
    ),
    (
        "java/Q.java",
        r##"import java.sql.Connection;
import java.sql.Statement;
class Q {
    void g_read_java1(Statement st, String col) throws Exception {
        st.executeQuery("""
            WITH RECURSIVE t AS (
                -- anchor (depth 0)
                SELECT %s AS id, 1 AS depth FROM e
                UNION
                -- recursive: follow edges
                SELECT e.id, t.depth + 1 FROM e JOIN t ON e.src = t.id
            )
            SELECT DISTINCT id FROM t
            """.formatted(col));
    }
    void g_read_java2(Statement st, String col) throws Exception {
        st.executeQuery("WITH RECURSIVE t AS (\n" +
            "  -- anchor (depth 0)\n" +
            "  SELECT " + col + " AS id FROM e\n" +
            "  UNION\n" +
            "  SELECT id + 1 FROM t\n" +
            ")\n" +
            "SELECT DISTINCT id FROM t");
    }
}
"##,
    ),
    (
        "jl/e.jl",
        r##"using SQLite, DBInterface
function g_read_jle(db, col)
    DBInterface.execute(db, "WITH RECURSIVE t AS (\n -- anchor (depth 0)\n SELECT $col AS id\n UNION\n SELECT id + 1 FROM t\n)\nSELECT DISTINCT id FROM t")
end
"##,
    ),
    (
        "jl/q.jl",
        r##"using SQLite, DBInterface
function g_read_jl1(db, col)
    DBInterface.execute(db, """
    WITH RECURSIVE t AS (
        -- anchor (depth 0)
        SELECT $col AS id, 1 AS depth FROM e
        UNION
        -- recursive: follow edges
        SELECT e.id, t.depth + 1 FROM e JOIN t ON e.src = t.id
    )
    SELECT DISTINCT id FROM t
    """)
end
"##,
    ),
    (
        "js/q.js",
        r##"const { Pool } = require('pg');
const pool = new Pool();
async function g_read_js1(col) {
  return pool.query(`
    WITH RECURSIVE t AS (
      -- anchor (depth 0)
      SELECT ${col} AS id, 1 AS depth FROM e WHERE e.src = $1
      UNION
      -- recursive: follow edges
      SELECT e.id, t.depth + 1 FROM e JOIN t ON e.src = t.id
    )
    SELECT DISTINCT id FROM t
  `, [1]);
}
module.exports = { g_read_js1 };
async function g_read_jse(col) {
  return pool.query("WITH RECURSIVE t AS (\n -- anchor (depth 0)\n SELECT " + col + " AS id\n UNION\n SELECT id + 1 FROM t\n)\nSELECT DISTINCT id FROM t");
}
module.exports.g_read_jse = g_read_jse;
"##,
    ),
    (
        "kt/E.kt",
        r##"import org.springframework.jdbc.core.JdbcTemplate
class E(val jdbc: JdbcTemplate) {
    fun g_read_kte(col: String) {
        jdbc.queryForList("WITH RECURSIVE t AS (\n -- anchor (depth 0)\n SELECT $col AS id\n UNION\n SELECT id + 1 FROM t\n)\nSELECT DISTINCT id FROM t")
    }
}
"##,
    ),
    (
        "kt/Q.kt",
        r##"import org.springframework.jdbc.core.JdbcTemplate
class Q(val jdbc: JdbcTemplate) {
    fun g_read_kt1(col: String) {
        jdbc.queryForList("""
            WITH RECURSIVE t AS (
                -- anchor (depth 0)
                SELECT ${col} AS id, 1 AS depth FROM e
                UNION
                -- recursive: follow edges
                SELECT e.id, t.depth + 1 FROM e JOIN t ON e.src = t.id
            )
            SELECT DISTINCT id FROM t
        """.trimIndent())
    }
}
"##,
    ),
    (
        "lua/e.lua",
        r##"local sqlite3 = require("lsqlite3")
local function g_read_luae(db, col)
  db:exec("WITH RECURSIVE t AS (\n -- anchor (depth 0)\n SELECT " .. col .. " AS id\n UNION\n SELECT id + 1 FROM t\n)\nSELECT DISTINCT id FROM t")
end
"##,
    ),
    (
        "lua/q.lua",
        r##"local sqlite3 = require("lsqlite3")
local function g_read_lua1(db, col)
  db:exec([[
    WITH RECURSIVE t AS (
      -- anchor (depth 0)
      SELECT ]] .. col .. [[ AS id, 1 AS depth FROM e
      UNION
      -- recursive: follow edges
      SELECT e.id, t.depth + 1 FROM e JOIN t ON e.src = t.id
    )
    SELECT DISTINCT id FROM t
  ]])
end
"##,
    ),
    (
        "php/E.php",
        r##"<?php
use Illuminate\Support\Facades\DB;
class E {
    public function g_read_phpe($col) {
        return DB::select("WITH RECURSIVE t AS (\n -- anchor (depth 0)\n SELECT {$col} AS id\n UNION\n SELECT id + 1 FROM t\n)\nSELECT DISTINCT id FROM t");
    }
}
"##,
    ),
    (
        "php/Trav.php",
        r##"<?php
use Illuminate\Support\Facades\DB;
class Trav {
    public function g_read_php1(string $fromCol, int $hops) {
        $sql = <<<SQL
        WITH RECURSIVE t AS (
            -- anchor (depth 0)
            SELECT {$fromCol} AS id, 1 AS depth FROM e WHERE e.src = ?
            UNION
            -- recursive: follow edges
            SELECT e.id, t.depth + 1 FROM e JOIN t ON e.src = t.id
        )
        SELECT DISTINCT id FROM t
        SQL;
        return DB::select($sql, [$hops]);
    }
    public function g_read_php2() {
        $sql = <<<'SQL'
        WITH RECURSIVE t AS (
            -- anchor (depth 0)
            SELECT 1 AS id
            UNION
            -- recursive
            SELECT id + 1 FROM t
        )
        SELECT DISTINCT id FROM t
        SQL;
        return DB::select($sql);
    }
    public function g_read_php3($c) {
        return DB::select("WITH RECURSIVE t AS (
            -- anchor
            SELECT {$c} AS id
            UNION
            SELECT id + 1 FROM t
        )
        SELECT id FROM t");
    }
}
"##,
    ),
    (
        "pl/e.pl",
        r##"use DBI;
sub g_read_ple {
  my ($dbh, $col) = @_;
  $dbh->do("WITH RECURSIVE t AS (\n -- anchor (depth 0)\n SELECT $col AS id\n UNION\n SELECT id + 1 FROM t\n)\nSELECT DISTINCT id FROM t");
}
"##,
    ),
    (
        "pl/q.pl",
        r##"use DBI;
sub g_read_pl1 {
  my ($dbh, $col) = @_;
  $dbh->do(<<"SQL");
WITH RECURSIVE t AS (
  -- anchor (depth 0)
  SELECT $col AS id, 1 AS depth FROM e
  UNION
  -- recursive: follow edges
  SELECT e.id, t.depth + 1 FROM e JOIN t ON e.src = t.id
)
SELECT DISTINCT id FROM t
SQL
}
"##,
    ),
    (
        "ps1/e.ps1",
        r##"function g_read_ps1e {
  param($col)
  Invoke-Sqlcmd -Query "WITH RECURSIVE t AS (`n -- anchor (depth 0)`n SELECT $col AS id`n UNION`n SELECT id + 1 FROM t`n)`nSELECT DISTINCT id FROM t"
}
"##,
    ),
    (
        "ps1/q.ps1",
        r##"function g_read_ps1 {
  param($col)
  Invoke-Sqlcmd -Query @"
WITH RECURSIVE t AS (
  -- anchor (depth 0)
  SELECT $col AS id, 1 AS depth FROM e
  UNION
  -- recursive: follow edges
  SELECT e.id, t.depth + 1 FROM e JOIN t ON e.src = t.id
)
SELECT DISTINCT id FROM t
"@
}
"##,
    ),
    (
        "py/q.py",
        r##"import sqlite3
def g_read_py1(conn, col):
    conn.execute(f"""
    WITH RECURSIVE t AS (
        -- anchor (depth 0)
        SELECT {col} AS id, 1 AS depth FROM e WHERE e.src = ?
        UNION
        -- recursive: follow edges
        SELECT e.id, t.depth + 1 FROM e JOIN t ON e.src = t.id
    )
    SELECT DISTINCT id FROM t
    """, (1,))
def g_read_pye(conn, col):
    conn.execute("WITH RECURSIVE t AS (\n -- anchor (depth 0)\n SELECT " + col + " AS id\n UNION\n SELECT id + 1 FROM t\n)\nSELECT DISTINCT id FROM t")
"##,
    ),
    (
        "r/e.R",
        r##"library(DBI)
g_read_re <- function(con, col) dbExecute(con, paste0("WITH RECURSIVE t AS (\n -- anchor (depth 0)\n SELECT ", col, " AS id\n UNION\n SELECT id + 1 FROM t\n)\nSELECT DISTINCT id FROM t"))
"##,
    ),
    (
        "r/q.R",
        r##"library(DBI)
g_read_r1 <- function(con, col) dbExecute(con, paste0("
  WITH RECURSIVE t AS (
    -- anchor (depth 0)
    SELECT ", col, " AS id, 1 AS depth FROM e
    UNION
    -- recursive: follow edges
    SELECT e.id, t.depth + 1 FROM e JOIN t ON e.src = t.id
  )
  SELECT DISTINCT id FROM t"))
"##,
    ),
    (
        "rb/e.rb",
        r##"require 'sqlite3'
def g_read_rbe(db, col)
  db.execute("WITH RECURSIVE t AS (\n -- anchor (depth 0)\n SELECT #{col} AS id\n UNION\n SELECT id + 1 FROM t\n)\nSELECT DISTINCT id FROM t")
end
"##,
    ),
    (
        "rb/q.rb",
        r##"require 'sqlite3'
def g_read_rb1(db, col)
  db.execute(<<~SQL)
    WITH RECURSIVE t AS (
      -- anchor (depth 0)
      SELECT #{col} AS id, 1 AS depth FROM e
      UNION
      -- recursive: follow edges
      SELECT e.id, t.depth + 1 FROM e JOIN t ON e.src = t.id
    )
    SELECT DISTINCT id FROM t
  SQL
end
"##,
    ),
    (
        "rs/e.rs",
        r##"use rusqlite::Connection;
fn g_read_rse(conn: &Connection, col: &str) {
    conn.execute(&format!("WITH RECURSIVE t AS (\n -- anchor (depth 0)\n SELECT {} AS id\n UNION\n SELECT id + 1 FROM t\n)\nSELECT DISTINCT id FROM t", col), []);
}
"##,
    ),
    (
        "rs/q.rs",
        r##"use rusqlite::Connection;
fn g_read_rs1(conn: &Connection, col: &str) {
    conn.execute(&format!(r#"
    WITH RECURSIVE t AS (
        -- anchor (depth 0)
        SELECT {} AS id, 1 AS depth FROM e
        UNION
        -- recursive: follow edges
        SELECT e.id, t.depth + 1 FROM e JOIN t ON e.src = t.id
    )
    SELECT DISTINCT id FROM t"#, col), []);
}
"##,
    ),
    (
        "scala/E.scala",
        r##"import java.sql.Statement
object E {
  def g_read_scalae(st: Statement, col: String) = st.executeQuery(s"WITH RECURSIVE t AS (\n -- anchor (depth 0)\n SELECT $col AS id\n UNION\n SELECT id + 1 FROM t\n)\nSELECT DISTINCT id FROM t")
}
"##,
    ),
    (
        "scala/Q.scala",
        r##"import java.sql.Statement
object Q {
  def g_read_scala1(st: Statement, col: String) = st.executeQuery(s"""
    WITH RECURSIVE t AS (
      -- anchor (depth 0)
      SELECT $col AS id, 1 AS depth FROM e
      UNION
      -- recursive: follow edges
      SELECT e.id, t.depth + 1 FROM e JOIN t ON e.src = t.id
    )
    SELECT DISTINCT id FROM t
  """)
}
"##,
    ),
    (
        "sh/q.sh",
        r##"#!/bin/bash
g_read_sh1() {
  psql -d db <<SQL
WITH RECURSIVE t AS (
  -- anchor (depth 0)
  SELECT $1 AS id, 1 AS depth FROM e
  UNION
  -- recursive: follow edges
  SELECT e.id, t.depth + 1 FROM e JOIN t ON e.src = t.id
)
SELECT DISTINCT id FROM t;
SQL
}
"##,
    ),
    (
        "swift/E.swift",
        r##"import GRDB
func g_read_swifte(db: Database, col: String) throws {
    try db.execute(sql: "WITH RECURSIVE t AS (\n -- anchor (depth 0)\n SELECT " + col + " AS id\n UNION\n SELECT id + 1 FROM t\n)\nSELECT DISTINCT id FROM t")
}
"##,
    ),
    (
        "swift/Q.swift",
        r##"import GRDB
func g_read_swift1(db: Database, col: String) throws {
    try db.execute(sql: """
    WITH RECURSIVE t AS (
        -- anchor (depth 0)
        SELECT \(col) AS id, 1 AS depth FROM e
        UNION
        -- recursive: follow edges
        SELECT e.id, t.depth + 1 FROM e JOIN t ON e.src = t.id
    )
    SELECT DISTINCT id FROM t
    """)
}
"##,
    ),
    (
        "ts/q.ts",
        r##"import { Pool } from "pg";
const pool = new Pool();
export async function g_read_ts1(col: string) {
  return pool.query(`
    WITH RECURSIVE t AS (
      -- anchor (depth 0)
      SELECT ${col} AS id, 1 AS depth FROM e WHERE e.src = $1
      UNION
      -- recursive: follow edges
      SELECT e.id, t.depth + 1 FROM e JOIN t ON e.src = t.id
    )
    SELECT DISTINCT id FROM t
  `, [1]);
}
"##,
    ),
    (
        "zig/q.zig",
        r##"const sqlite = @import("sqlite");
fn g_read_zig1(db: *sqlite.Db) !void {
    try db.execDynamic(
        \\WITH RECURSIVE t AS (
        \\  -- anchor (depth 0)
        \\  SELECT 1 AS id
        \\  UNION
        \\  -- recursive: follow edges
        \\  SELECT id + 1 FROM t
        \\)
        \\SELECT DISTINCT id FROM t
    , .{}, .{});
}
"##,
    ),
];

#[test]
fn multi_line_text_with_comments_and_holes_is_read() {
    let tmp = TempDir::new().unwrap();
    for (p, b) in FILES {
        write(tmp.path(), p, b);
    }
    let g: Value =
        serde_json::from_slice(&cgg(tmp.path(), &["-t", "json", "-q"])).unwrap();
    let got = labels(&g);
    let mut want: Vec<String> = FILES
        .iter()
        .flat_map(|(_, b)| {
            b.split(|c: char| !(c.is_alphanumeric() || c == '_'))
                .filter(|w| w.starts_with("g_read_"))
                .map(str::to_string)
                .collect::<Vec<_>>()
        })
        .collect();
    want.sort();
    want.dedup();
    assert!(want.len() >= 45, "only {} fixtures", want.len());
    let errs: Vec<String> = want
        .iter()
        .filter(|n| {
            !got.get(*n).is_some_and(|a| {
                a.iter().any(|x| x == "sql-read")
                    && a.iter().any(|x| x.starts_with("sql-call:"))
                    && !a.iter().any(|x| x.ends_with(":api"))
            })
        })
        .map(|n| format!("{n}: {:?}", got.get(n)))
        .collect();
    assert!(errs.is_empty(), "not read:\n{}", errs.join("\n"));
}

/// `\n`/`\r` escapes are line breaks; an escaped backslash is not one.
#[test]
fn an_escaped_backslash_is_no_line_break() {
    let tmp = TempDir::new().unwrap();
    write(
        tmp.path(),
        "q.py",
        "import sqlite3\n\
         def g_none_1(conn):\n    conn.execute(\"SELECT 1; -- a\\\\nUPDATE t SET a = 1\")\n\
         def g_write_1(conn):\n    conn.execute(\"SELECT 1; -- a\\nUPDATE t SET a = 1\")\n",
    );
    let g: Value =
        serde_json::from_slice(&cgg(tmp.path(), &["-t", "json", "-q"])).unwrap();
    let got = labels(&g);
    let groups = |n: &str| -> Vec<String> {
        let mut v: Vec<String> = got[n]
            .iter()
            .filter(|a| !a.starts_with("sql-call:"))
            .cloned()
            .collect();
        v.sort();
        v
    };
    assert_eq!(groups("g_none_1"), vec!["sql-read"], "{got:?}");
    assert_eq!(
        groups("g_write_1"),
        vec!["sql-read", "sql-write"],
        "{got:?}"
    );
}

/// Text naming only ungrouped statements through a read API: no group, no
/// conflict (the text is known, so the name is no fallback, and it does
/// not disagree). A grouped statement outside the API's group still
/// records the conflict.
#[test]
fn ungrouped_statements_record_no_conflict() {
    let tmp = TempDir::new().unwrap();
    write(
        tmp.path(),
        "go/q.go",
        "package q\n\nimport \"database/sql\"\n\n\
         func g_none_1(db *sql.DB) {\n\tdb.Query(\"PRAGMA table_info(t)\")\n}\n\n\
         func g_none_2(db *sql.DB) {\n\tdb.QueryRow(\"EXPLAIN QUERY PLAN SELECT 1\")\n}\n",
    );
    write(
        tmp.path(),
        "java/Q.java",
        "import org.springframework.jdbc.core.JdbcTemplate;\n\
         class Q {\n\
         \x20   JdbcTemplate jdbc;\n\
         \x20   void g_none_3() { jdbc.queryForList(\"PRAGMA foreign_keys\"); }\n\
         \x20   void g_schema_4() { jdbc.queryForList(\"CREATE TABLE t (a int)\"); }\n\
         }\n",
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
    for n in ["g_none_1", "g_none_2", "g_none_3"] {
        let s = by.get(n).unwrap_or_else(|| panic!("{n}: {by:?}"));
        assert!(s.get("groups").is_none(), "{n}: {s}");
        assert!(s.get("groups_inferred").is_none(), "{n}: {s}");
        assert!(s.get("conflicting_api_group").is_none(), "{n}: {s}");
    }
    let s = &by["g_schema_4"];
    assert_eq!(s["groups"], serde_json::json!(["schema"]), "{s}");
    assert_eq!(s["conflicting_api_group"], "read", "{s}");

    let g: Value =
        serde_json::from_slice(&cgg(tmp.path(), &["-t", "json", "-q"])).unwrap();
    let got = labels(&g);
    for n in ["g_none_1", "g_none_2", "g_none_3"] {
        let a = &got[n];
        assert!(a.iter().any(|x| x.starts_with("sql-call:")), "{n}: {a:?}");
        assert!(a.iter().all(|x| x.starts_with("sql-call:")), "{n}: {a:?}");
    }
}
