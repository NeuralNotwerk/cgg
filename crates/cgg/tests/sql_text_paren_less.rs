//! SQL calls written without parentheses label exactly as the same call
//! written with them (`cgg_lang::sql_text`): Groovy command expressions
//! (`sql.execute "…"`), Scala infix calls (`st execute "…"`), Ruby and
//! Lua paren-less calls, Elixir's optional parentheses, and the languages
//! whose application has none (Haskell, OCaml, F#) or whose commands are
//! paren-less already (PowerShell, Bash, Clojure). Each fixture function
//! `paren_<x>` has a `bare_<x>` twin; both must carry the same `sql-*`
//! attributes, and neither may be empty. Perl needs no fixture: every
//! Perl row is a method (`$dbh->do(…)`), and a Perl method call with
//! arguments takes parentheses. Kotlin needs none: it calls a function
//! infix only when it is declared `infix`, which no JVM SQL API is.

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

/// Attributes of each callable, by simple name (the last `.`/`::`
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
        "groovy/G.groovy",
        r#"import groovy.sql.Sql
import java.sql.Statement
class G {
  def paren_g1(Sql sql) { sql.execute("INSERT INTO t VALUES (1)") }
  def bare_g1(Sql sql) { sql.execute "INSERT INTO t VALUES (1)" }
  def paren_g2(Sql sql) { sql.eachRow("SELECT * FROM t", { r -> println r }) }
  def bare_g2(Sql sql) { sql.eachRow "SELECT * FROM t", { r -> println r } }
  def paren_g3(Sql sql, String w) { sql.executeUpdate("DELETE FROM t WHERE b = " + w) }
  def bare_g3(Sql sql, String w) { sql.executeUpdate "DELETE FROM t WHERE b = " + w }
  def paren_g4(Statement st) { st.executeQuery("SELECT 1") }
  def bare_g4(Statement st) { st.executeQuery "SELECT 1" }
}
"#,
    ),
    (
        "scala/S.scala",
        r#"import java.sql.Statement
import org.apache.spark.sql.SparkSession
object S {
  def paren_s1(st: Statement) = st.execute("DELETE FROM t")
  def bare_s1(st: Statement) = st execute "DELETE FROM t"
  def paren_s2(spark: SparkSession) = spark.sql("SELECT 1")
  def bare_s2(spark: SparkSession) = spark sql "SELECT 1"
  def paren_s3(st: Statement) = st.execute("UPDATE t SET a = 1")
  def bare_s3(st: Statement) = st.execute { "UPDATE t SET a = 1" }
}
"#,
    ),
    (
        "ruby/r.rb",
        r#"require 'sqlite3'
require 'pg'
require 'sequel'
class R
  def paren_r1(db) db.execute("INSERT INTO t VALUES (1)") end
  def bare_r1(db) db.execute "INSERT INTO t VALUES (1)" end
  def paren_r2(conn) conn.exec("DELETE FROM t") end
  def bare_r2(conn) conn.exec "DELETE FROM t" end
  def paren_r3(db) db.run("UPDATE t SET a = 1") end
  def bare_r3(db) db.run "UPDATE t SET a = 1" end
end
"#,
    ),
    (
        "ruby/m.rb",
        r#"class M < ActiveRecord::Migration[6.0]
  def paren_r4() execute("CREATE TABLE x (a int)") end
  def bare_r4() execute "CREATE TABLE x (a int)" end
  def paren_r5() User.find_by_sql("SELECT * FROM users") end
  def bare_r5() User.find_by_sql "SELECT * FROM users" end
end
"#,
    ),
    (
        "elixir/e.ex",
        r#"defmodule E do
  alias Ecto.Adapters.SQL
  def paren_e1(), do: Repo.query!("DELETE FROM t")
  def bare_e1(), do: Repo.query! "DELETE FROM t"
  def paren_e2(), do: Ecto.Adapters.SQL.query(Repo, "SELECT 1")
  def bare_e2(), do: Ecto.Adapters.SQL.query Repo, "SELECT 1"
  def paren_e3(), do: SQL.query!(Repo, "UPDATE t SET a = 1")
  def bare_e3(), do: SQL.query! Repo, "UPDATE t SET a = 1"
end
"#,
    ),
    (
        "lua/l.lua",
        r#"local luasql = require "luasql.sqlite3"
function paren_l1(conn) return conn:execute("DELETE FROM t") end
function bare_l1(conn) return conn:execute "DELETE FROM t" end
"#,
    ),
    (
        "haskell/H.hs",
        r#"module H where
import Database.PostgreSQL.Simple
paren_h1 c = execute_ c ("DELETE FROM t")
bare_h1 c = execute_ c "DELETE FROM t"
"#,
    ),
    (
        "ocaml/o.ml",
        r#"let paren_o1 db = Sqlite3.exec db ("DELETE FROM t")
let bare_o1 db = Sqlite3.exec db "DELETE FROM t"
"#,
    ),
    (
        "fsharp/F.fs",
        r#"module F
open Dapper
let paren_f1 (c: System.Data.IDbConnection) = c.Execute("DELETE FROM t")
let bare_f1 (c: System.Data.IDbConnection) = c.Execute "DELETE FROM t"
"#,
    ),
    (
        "ps/p.ps1",
        r#"function paren_p1 { Invoke-Sqlcmd("DELETE FROM t") }
function bare_p1 { Invoke-Sqlcmd -Query "DELETE FROM t" }
"#,
    ),
];

fn sql_attrs(attrs: &BTreeMap<String, Vec<String>>, name: &str) -> Vec<String> {
    let mut v: Vec<String> = attrs
        .get(name)
        .cloned()
        .unwrap_or_default()
        .into_iter()
        .filter(|a| a.starts_with("sql") || a.starts_with("dynamic-sql"))
        .collect();
    v.sort();
    v
}

#[test]
fn paren_less_calls_label_like_parenthesised_ones() {
    let tmp = TempDir::new().unwrap();
    for (path, src) in FILES {
        write(tmp.path(), path, src);
    }
    let attrs = attributes(&graph(tmp.path(), &[]));
    let mut errs = Vec::new();
    for (path, src) in FILES {
        for w in src.split(|c: char| !(c.is_alphanumeric() || c == '_')) {
            let Some(x) = w.strip_prefix("paren_") else {
                continue;
            };
            let paren = sql_attrs(&attrs, w);
            let bare = sql_attrs(&attrs, &format!("bare_{x}"));
            if paren.is_empty() || paren != bare {
                errs.push(format!("{path} {x}: paren {paren:?} bare {bare:?}"));
            }
        }
    }
    assert!(
        errs.is_empty(),
        "paren-less calls differ:\n{}",
        errs.join("\n")
    );
}

/// `--externals`: a Groovy call, with or without parentheses, is one `sql`
/// site, never also the `groovy.sql`/`java.sql` site the resolver left in
/// its external bucket (the label sits at the method's name, where the
/// Groovy plugin records the call).
#[test]
fn groovy_sql_calls_are_counted_once() {
    let tmp = TempDir::new().unwrap();
    write(tmp.path(), FILES[0].0, FILES[0].1);
    let r: Value = serde_json::from_slice(&cgg(
        tmp.path(),
        &[
            "--externals=all",
            "--externals-format",
            "json",
            "--no-graph",
            "-q",
        ],
    ))
    .unwrap();
    let mut sql_lines = Vec::new();
    let mut other = Vec::new();
    for l in r["libraries"].as_array().unwrap() {
        for s in l["sites"].as_array().cloned().unwrap_or_default() {
            let line = s["line"].as_u64().unwrap_or(0);
            if l["kind"] == "sql" {
                sql_lines.push(line);
            } else if s["symbol"]
                .as_str()
                .is_some_and(|y| y.contains("execute") || y.contains("eachRow"))
            {
                other.push(format!("{} {} {line}", l["kind"], s["symbol"]));
            }
        }
    }
    sql_lines.sort();
    assert_eq!(sql_lines, (4..=11).collect::<Vec<u64>>(), "{r}");
    assert!(other.is_empty(), "counted twice: {other:?}");
}
