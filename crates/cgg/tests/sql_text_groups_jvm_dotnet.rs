//! Statement groups the API function's name supplies (`SqlCall::group`)
//! in the JVM (Java, Kotlin, Scala, Groovy) and C#, Go and PHP rows of
//! `cgg_core::stdlib::SQL_TEXT_APIS`.
//!
//! Each fixture function hands the API text computed at run time, so the
//! name is all that can place it. Fixture functions are named
//! `gi_<group>_<n>` for an inferred group (`sql-<group>:api`),
//! `g_<group>_<n>` for a group read off the text, and `g_none_<n>` for a
//! labelled call with no group (a function documented for any statement,
//! DDL included). `conflict_<family>` callers write text outside the
//! name's group: the text wins and `--externals` records the conflict.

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

/// Attributes of each callable, by simple name (the last `.`/`:`
/// segment).
fn attributes(g: &Value) -> BTreeMap<String, Vec<String>> {
    let mut out = BTreeMap::new();
    for c in callables(g) {
        let name = c["simple_name"]
            .as_str()
            .or_else(|| c["qualified_name"].as_str())
            .unwrap_or("");
        let name = name.rsplit(['.', ':']).next().unwrap_or(name).to_string();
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

const FILES: &[(&str, &str)] = &[
    (
        "java/Jdbc.java",
        r#"import java.sql.*;
class Jdbc {
  void g_none_xread1(Statement st, String sql) throws Exception { st.executeQuery(sql); }
  void g_none_7(Statement st, String sql) throws Exception { st.executeUpdate(sql); }
  void g_none_8(Statement st, String sql) throws Exception { st.executeLargeUpdate(sql); }
  void gi_proc_1(Connection c, String sql) throws Exception { c.prepareCall(sql); }
  void g_none_1(Connection c, String sql) throws Exception { c.prepareStatement(sql); }
  void g_none_2(Statement stmt, String sql) throws Exception { stmt.execute(sql); }
  void conflict_jvm(Connection c) throws Exception { c.prepareCall("DELETE FROM t"); }
}
"#,
    ),
    (
        "java/Spring.java",
        r#"import org.springframework.jdbc.core.JdbcTemplate;
class Spring {
  JdbcTemplate jdbcTemplate;
  void gi_read_2(String sql) { jdbcTemplate.queryForList(sql); }
  void gi_read_3(String sql) { jdbcTemplate.queryForObject(sql, Integer.class); }
  void g_none_xwrite3(String sql) { jdbcTemplate.update(sql); }
  void gi_write_4(String sql) { jdbcTemplate.batchUpdate(sql); }
  void g_none_3(String sql) { jdbcTemplate.execute(sql); }
  void g_schema_1() { jdbcTemplate.batchUpdate("CREATE TABLE t (a INT)"); }
}
"#,
    ),
    (
        "java/Jdbi.java",
        r#"import org.jdbi.v3.core.Handle;
class Jdbi {
  void g_none_xread4(Handle h, String sql) { h.createQuery(sql); }
  void g_none_xwrite5(Handle h, String sql) { h.createUpdate(sql); }
  void g_none_xproc2(Handle h, String sql) { h.createCall(sql); }
  void g_none_4(Handle h, String sql) { h.createScript(sql); }
}
"#,
    ),
    (
        "java/Hib.java",
        r#"import org.hibernate.Session;
class Hib {
  void gi_write_6(Session s, String sql) { s.createNativeMutationQuery(sql); }
  void g_none_5(Session s, String sql) { s.createNativeQuery(sql); }
}
"#,
    ),
    (
        "java/Droid.java",
        r#"import android.database.sqlite.SQLiteDatabase;
class Droid {
  void gi_read_5(SQLiteDatabase db, String sql) { db.rawQuery(sql, null); }
  void g_none_6(SQLiteDatabase db, String sql) { db.execSQL(sql); }
}
"#,
    ),
    (
        "java/Mapper.java",
        r#"import org.apache.ibatis.annotations.Select;
import org.apache.ibatis.annotations.Update;
interface Mapper {
  @Select("SELECT * FROM t") void g_read_2();
  @Update("UPDATE t SET a = 1") void g_write_7();
}
"#,
    ),
    (
        "kotlin/K.kt",
        r#"import java.sql.Statement
fun g_none_xread20(st: Statement, sql: String) { st.executeQuery(sql) }
fun g_none_20(st: Statement, sql: String) { st.executeUpdate(sql) }
"#,
    ),
    (
        "scala/S.scala",
        r#"import java.sql.Statement
object S {
  def g_none_xread30(st: Statement, sql: String) = st.executeQuery(sql)
  def g_none_30(st: Statement, sql: String) = st.executeUpdate(sql)
}
"#,
    ),
    (
        "groovy/G.groovy",
        r#"import groovy.sql.Sql
class G {
  def gi_read_40(Sql db, String q) { db.rows(q) }
  def g_none_xwrite40(Sql db, String q) { db.executeInsert(q) }
  def g_none_40(Sql db, String q) { db.execute(q) }
  def g_none_41(Sql db, String q) { db.executeUpdate(q) }
}
"#,
    ),
    (
        "cs/Ado.cs",
        r#"using System.Data.SqlClient;
class Ado {
  void gi_read_50(SqlConnection c, string q) { var cmd = c.CreateCommand(); cmd.CommandText = q; cmd.ExecuteReader(); }
  void g_none_54(SqlConnection c, string q) { var cmd = c.CreateCommand(); cmd.CommandText = q; cmd.ExecuteScalar(); }
  void g_none_50(SqlConnection c, string q) { var cmd = c.CreateCommand(); cmd.CommandText = q; cmd.ExecuteNonQuery(); }
  void gi_read_52(SqlConnection c, string q) { var a = new SqlDataAdapter(q, c); }
  void g_none_51(SqlConnection c, string q) { var k = new SqlCommand(q, c); }
}
"#,
    ),
    (
        "cs/Dap.cs",
        r#"using System.Data;
using Dapper;
class Dap {
  void gi_read_53(IDbConnection db, string sql) { db.Query<int>(sql); }
  void gi_read_54(IDbConnection db, string sql) { db.QuerySingleOrDefault<int>(sql); }
  void g_none_52(IDbConnection db, string sql) { db.Execute(sql); }
  void g_none_55(IDbConnection db, string sql) { db.ExecuteScalar<int>(sql); }
  void conflict_dotnet(IDbConnection db) { db.Query<int>("DELETE FROM t"); }
}
"#,
    ),
    (
        "cs/Ef.cs",
        r#"using Microsoft.EntityFrameworkCore;
class Ef {
  void gi_read_55(AppDb db, string sql) { db.Users.FromSqlRaw(sql); }
  void g_none_53(AppDb db, string sql) { db.Database.ExecuteSqlRaw(sql); }
}
"#,
    ),
    (
        "go/db.go",
        r#"package store

import (
	"context"
	"database/sql"
)

func gi_read_60(db *sql.DB, q string) { db.Query(q) }
func g_none_xread61(ctx context.Context, db *sql.DB, q string) { db.QueryRowContext(ctx, q) }
func g_none_60(db *sql.DB, q string) { db.Exec(q) }
func conflict_go(db *sql.DB) { db.Query("DELETE FROM t") }
"#,
    ),
    (
        "go/x.go",
        r#"package store

import "github.com/jmoiron/sqlx"

func gi_read_62(db *sqlx.DB, q string) { var xs []int; db.Select(&xs, q) }
func g_none_61(db *sqlx.DB, q string) { db.MustExec(q) }
"#,
    ),
    (
        "go/p.go",
        r#"package store

import (
	"context"

	"github.com/jackc/pgx/v5"
)

func g_none_xread63(ctx context.Context, c *pgx.Conn, q string) { c.QueryRow(ctx, q) }
func g_none_62(ctx context.Context, c *pgx.Conn, q string) { c.Exec(ctx, q) }
"#,
    ),
    (
        "go/g.go",
        r#"package store

import "gorm.io/gorm"

func g_none_63(db *gorm.DB, q string) { db.Raw(q) }
"#,
    ),
    (
        "php/laravel.php",
        r#"<?php
use Illuminate\Support\Facades\DB;
function gi_read_70($q) { return DB::select($q); }
function gi_write_70($q) { return DB::insert($q); }
function gi_write_71($q) { return DB::delete($q); }
function g_none_70($q) { return DB::statement($q); }
function conflict_php() { return DB::select("CREATE TABLE t (a INT)"); }
"#,
    ),
    (
        "php/wp.php",
        r#"<?php
function gi_read_71($q) { global $wpdb; return $wpdb->get_results($q); }
function g_none_71($q) { global $wpdb; return $wpdb->query($q); }
"#,
    ),
    (
        "php/dbal.php",
        r#"<?php
use Doctrine\DBAL\Connection;
function g_none_xread72(Connection $c, $q) { return $c->executeQuery($q); }
function gi_read_73(Connection $c, $q) { return $c->fetchAllAssociative($q); }
function g_none_72(Connection $c, $q) { return $c->executeStatement($q); }
"#,
    ),
    (
        "php/pdo.php",
        r#"<?php
function g_none_73(PDO $pdo, $q) { return $pdo->query($q); }
function g_none_74(PDO $pdo, $q) { return $pdo->exec($q); }
"#,
    ),
];

fn fixture() -> TempDir {
    let tmp = TempDir::new().unwrap();
    for (path, body) in FILES {
        write(tmp.path(), path, body);
    }
    tmp
}

/// The groups a fixture name asks for, and whether they are inferred.
fn wanted(name: &str) -> Option<(Vec<String>, bool)> {
    let (inferred, rest) = if let Some(r) = name.strip_prefix("gi_") {
        (true, r)
    } else if let Some(r) = name.strip_prefix("g_") {
        (false, r)
    } else if name.starts_with("conflict_") {
        return Some((vec![], false));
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

#[test]
fn api_names_supply_groups_for_computed_text() {
    let tmp = fixture();
    let g: Value =
        serde_json::from_slice(&cgg(tmp.path(), &["-t", "json", "-q"])).unwrap();
    let attrs = attributes(&g);
    let mut errs = Vec::new();
    let mut seen = 0;
    for (name, got) in &attrs {
        let Some((want, inferred)) = wanted(name) else {
            continue;
        };
        if name.starts_with("conflict_") {
            // The text's group, never the name's.
            seen += 1;
            if got.iter().any(|a| a.ends_with(":api")) {
                errs.push(format!("{name}: inferred label beside text: {got:?}"));
            }
            continue;
        }
        seen += 1;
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
    let fixtures = FILES
        .iter()
        .flat_map(|(_, b)| {
            b.split(|c: char| !c.is_alphanumeric() && c != '_')
                .filter(|w| {
                    w.starts_with("g_")
                        || w.starts_with("gi_")
                        || w.starts_with("conflict_")
                })
                .collect::<Vec<_>>()
        })
        .collect::<std::collections::BTreeSet<_>>();
    assert_eq!(
        seen,
        fixtures.len(),
        "fixtures missing from the graph: {fixtures:?} vs {:?}",
        attrs.keys().collect::<Vec<_>>()
    );
    assert!(errs.is_empty(), "wrong group labels:\n{}", errs.join("\n"));
}

#[test]
fn text_wins_and_the_conflict_is_recorded() {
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
    let mut by: BTreeMap<String, Vec<Value>> = BTreeMap::new();
    for l in r["libraries"].as_array().unwrap() {
        if l["kind"] != "sql" {
            continue;
        }
        for s in l["sites"].as_array().cloned().unwrap_or_default() {
            let c = s["caller_qualified_name"].as_str().unwrap_or("");
            let c = c.rsplit(['.', ':']).next().unwrap_or(c).to_string();
            by.entry(c).or_default().push(s["sql"].clone());
        }
    }
    // (caller, the text's group, the name's group the text overrode)
    for (caller, group, api) in [
        ("conflict_jvm", "write", "proc"),
        ("g_schema_1", "schema", "write"),
        ("conflict_dotnet", "write", "read"),
        ("conflict_go", "write", "read"),
        ("conflict_php", "schema", "read"),
    ] {
        let s = &by.get(caller).unwrap_or_else(|| panic!("{caller}: {by:?}"))[0];
        assert_eq!(s["groups"], serde_json::json!([group]), "{caller}: {s}");
        assert!(s.get("groups_inferred").is_none(), "{caller}: {s}");
        assert_eq!(s["conflicting_api_group"], api, "{caller}: {s}");
    }
    // An inferred site per family says so.
    for caller in ["gi_read_2", "gi_read_50", "gi_read_60", "gi_read_70"] {
        let s = &by[caller][0];
        assert_eq!(s["groups"], serde_json::json!(["read"]), "{caller}: {s}");
        assert_eq!(s["groups_inferred"], true, "{caller}: {s}");
    }
    // A name that fixes nothing leaves the site ungrouped.
    for caller in ["g_none_2", "g_none_50", "g_none_60", "g_none_73"] {
        let s = &by[caller][0];
        assert!(s.get("groups").is_none(), "{caller}: {s}");
        assert!(s.get("conflicting_api_group").is_none(), "{caller}: {s}");
    }
}

#[test]
fn inferred_groups_are_deterministic() {
    let tmp = fixture();
    let a: Value =
        serde_json::from_slice(&cgg(tmp.path(), &["-t", "json", "-q", "--jobs", "1"]))
            .unwrap();
    let b: Value =
        serde_json::from_slice(&cgg(tmp.path(), &["-t", "json", "-q", "--jobs", "4"]))
            .unwrap();
    assert_eq!(a["callables"], b["callables"]);
    assert_eq!(a["edges"], b["edges"]);
}
