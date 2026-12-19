//! SQL labelling for the functional and scripting languages (Elixir,
//! Erlang, Haskell, OCaml, Clojure, R, Julia, Lua, Perl, PowerShell, Bash,
//! Zig): `cgg_lang::sql_text::scripting`, rows in
//! `cgg_core::stdlib::sql_text::scripting`.
//!
//! As in `sql_text.rs`, each fixture function is named for what it must
//! get: `pos_<n>` the attribute `sql-call:<library>` (the file's library),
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

/// Attributes of each callable, by the fixture name its qualified name
/// ends with.
fn attributes(g: &Value) -> BTreeMap<String, Vec<String>> {
    let mut out = BTreeMap::new();
    for c in callables(g) {
        let qn = c["qualified_name"].as_str().unwrap_or("");
        let name = qn
            .rsplit(|ch: char| !(ch.is_alphanumeric() || ch == '_'))
            .find(|s| !s.is_empty())
            .unwrap_or(qn)
            .to_string();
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
    (
        "ex/ecto.ex",
        "ecto",
        r###"defmodule App.Stats do
  alias App.Repo
  alias Ecto.Adapters.SQL
  @refresh "REFRESH MATERIALIZED VIEW stats"
  def pos_1(id), do: Repo.query!("SELECT * FROM users WHERE id = $1", [id])
  def pos_2, do: SQL.query(Repo, ~s(DELETE FROM t), [])
  def pos_3, do: Repo.query(@refresh)
  def pos_4 do
    q = "UPDATE t SET a = 1"
    Repo.query(q)
  end
  def param_1(table), do: Repo.query("SELECT * FROM #{table}")
  def param_2(sql), do: Ecto.Adapters.SQL.query!(Repo, sql, [])
  def neg_1, do: Repo.query("hello")
  def neg_2, do: Repo.all(User)
  def neg_3, do: Cache.query("SELECT 1")
end
"###,
    ),
    (
        "ex/frag.ex",
        "ecto",
        r###"defmodule App.Q do
  import Ecto.Query
  def pos_5(n), do: from(u in User, where: fragment("lower(?) = ?", u.name, ^n))
  def neg_4(n), do: from(u in User, where: u.name == ^n)
end
"###,
    ),
    (
        "ex/pgx.ex",
        "postgrex",
        r###"defmodule App.Raw do
  def pos_6(conn), do: Postgrex.query!(conn, "SELECT 1", [])
  def param_3(conn, t), do: Postgrex.query(conn, "SELECT * FROM " <> t, [])
end
"###,
    ),
    (
        "ex/myxql.ex",
        "myxql",
        r###"defmodule App.My do
  def pos_7(conn), do: MyXQL.query!(conn, "SELECT NOW()")
end
"###,
    ),
    (
        "ex/exq.ex",
        "exqlite",
        r###"defmodule App.Lite do
  def pos_8(conn), do: Exqlite.Sqlite3.execute(conn, "CREATE TABLE t (a)")
end
"###,
    ),
    (
        "erl/pg.erl",
        "epgsql",
        r###"-module(pg).
pos_10(C) -> epgsql:squery(C, "SELECT 1").
pos_11(C, Id) -> epgsql:equery(C, "SELECT * FROM t WHERE id = $1", [Id]).
pos_12(C) -> epgsql:squery(C, <<"DELETE FROM t">>).
pos_13(C) ->
    Q = "UPDATE t SET a = 1",
    epgsql:squery(C, Q).
param_10(C, T) -> epgsql:squery(C, "SELECT * FROM " ++ T).
param_11(C, Id) -> epgsql:squery(C, lists:flatten(io_lib:format("SELECT ~p", [Id]))).
dyn_10(C) -> epgsql:squery(C, ["SELECT * FROM t WHERE id = ", id()]).
neg_10(C) -> epgsql:squery(C, "hello").
neg_11(C) -> other:squery(C, "SELECT 1").
"###,
    ),
    (
        "erl/my.erl",
        "mysql",
        r###"-module(my).
pos_14(P) -> mysql:query(P, "SELECT 1").
"###,
    ),
    (
        "erl/odbc.erl",
        "odbc",
        r###"-module(od).
pos_15(R) -> odbc:sql_query(R, "SELECT 1").
"###,
    ),
    (
        "erl/lite.erl",
        "esqlite",
        r###"-module(lite).
pos_16(Db) -> esqlite3:q("SELECT 1", Db).
pos_17(Db) -> esqlite3:exec(Db, "CREATE TABLE t (a)").
"###,
    ),
    (
        "hs/Pg.hs",
        "postgresql-simple",
        r###"{-# LANGUAGE QuasiQuotes #-}
module Pg where
import Database.PostgreSQL.Simple
import Database.PostgreSQL.Simple.SqlQQ
pos_20 conn x = query conn "SELECT * FROM t WHERE id = ?" (Only x)
pos_21 conn = execute_ conn "DELETE FROM t"
pos_22 conn = query_ conn [sql|SELECT 1|]
pos_23 conn = execute_ conn q where q = "UPDATE t SET a = 1"
pos_24 conn = PG.query_ conn topQuery
topQuery = "SELECT 2"
param_20 conn q = execute_ conn q
outer_32 x = withConn pos_32
  where
    pos_32 conn = execute conn qry (Only x)
    qry = "insert into t values (?)"
neg_20 conn = execute_ conn "hello there"
neg_21 xs = filter even xs
"###,
    ),
    (
        "hs/Lite.hs",
        "sqlite-simple",
        r###"module Lite where
import Database.SQLite.Simple
pos_25 conn = execute_ conn "CREATE TABLE t (a INT)"
"###,
    ),
    (
        "hs/My.hs",
        "mysql-simple",
        r###"module My where
import Database.MySQL.Simple
pos_26 conn = query_ conn "SELECT 1"
"###,
    ),
    (
        "hs/Persist.hs",
        "persistent",
        r###"module Persist where
import Database.Persist.Sql
pos_27 = rawSql "SELECT ?? FROM t" []
pos_28 = rawExecute "DELETE FROM t" []
"###,
    ),
    (
        "hs/Ihp.hs",
        "ihp",
        r###"module Ihp where
import IHP.ControllerPrelude
pos_29 = sqlQuery "SELECT id FROM t WHERE a = ?" (Only 1)
"###,
    ),
    (
        "hs/Hasql.hs",
        "hasql",
        r###"{-# LANGUAGE QuasiQuotes #-}
module Hasql where
import qualified Hasql.TH as TH
import Hasql.Statement
pos_30 = [TH.singletonStatement|select 1 :: int4|]
pos_31 = Statement "SELECT 1" enc dec True
"###,
    ),
    (
        "ml/caqti.ml",
        "caqti",
        r###"open Caqti_request.Infix
let pos_40 = (Caqti_type.unit ->. Caqti_type.unit) "DELETE FROM t"
let pos_41 = Caqti_type.(int ->! string) "SELECT name FROM t WHERE id = ?"
let pos_42 = Caqti_type.(int ->* string) @:- "SELECT name FROM t"
let pos_43 = Caqti_request.find Caqti_type.int Caqti_type.string "SELECT 1"
let neg_40 = (int ->! string) "hello"
let pos_47 = "SELECT 1" |> Caqti_type.(unit ->! int)
let dyn_40 = [%string {sql| SELECT * FROM %{table_name ()} |sql}] |> Caqti_type.(unit ->. unit)
let neg_42 = make_query () |> Caqti_type.(unit ->. unit)
"###,
    ),
    (
        "ml/rapper.ml",
        "ppx_rapper",
        r###"let pos_44 = [%rapper get_one {sql| SELECT @int{id} FROM t |sql}]
"###,
    ),
    (
        "ml/lite.ml",
        "sqlite3",
        r###"let pos_45 db = Sqlite3.exec db "CREATE TABLE t (a INT)"
let param_40 db t = Sqlite3.exec db ("SELECT * FROM " ^ t)
let neg_41 db = Sqlite3.close db
"###,
    ),
    (
        "ml/pg.ml",
        "postgresql",
        r###"let c = new Postgresql.connection ()
let pos_46 (conn : Postgresql.connection) = conn#exec "SELECT 1"
"###,
    ),
    (
        "clj/nj.clj",
        "next.jdbc",
        r###"(ns app.nj (:require [next.jdbc :as jdbc] [honey.sql :as hsql]))
(def q-all "SELECT * FROM t")
(defn pos_50 [ds id] (jdbc/execute! ds ["SELECT * FROM t WHERE id = ?" id]))
(defn pos_51 [ds] (jdbc/execute-one! ds [q-all]))
(defn pos_52 [ds] (let [q "DELETE FROM t"] (jdbc/execute! ds [q])))
(defn param_50 [ds t] (jdbc/execute! ds [(str "SELECT * FROM " t)]))
(defn param_51 [ds sql] (jdbc/execute! ds [sql]))
(defn neg_50 [ds m] (jdbc/execute! ds (hsql/format m)))
(defn neg_51 [ds] (jdbc/execute! ds ["hello"]))
(defn neg_52 [mp t] (lib/query mp t))
(defn neg_53 [] (lib/query "SELECT 1"))
"###,
    ),
    (
        "clj/jj.clj",
        "clojure.java.jdbc",
        r###"(ns app.jj (:require [clojure.java.jdbc :as j] [app.lib :as lib]))
(defn pos_53 [db] (j/query db ["SELECT 1"]))
(defn neg_54 [mp t] (lib/query mp "SELECT 2"))
"###,
    ),
    (
        "clj/korma.clj",
        "korma",
        r###"(ns app.k (:require [korma.core :refer :all]))
(defn pos_54 [] (exec-raw ["SELECT 1" []] :results))
"###,
    ),
    (
        "r/dbi.R",
        "DBI",
        r###"library(DBI)
pos_60 <- function(con) {
  dbGetQuery(con, "SELECT * FROM t")
}
pos_61 <- function(con) {
  q <- "UPDATE t SET a = 1"
  dbExecute(con, q)
}
pos_62 <- function(con) DBI::dbSendQuery(con, statement = "SELECT 1")
param_60 <- function(con, x) {
  dbExecute(con, paste0("DELETE FROM t WHERE a = ", x))
}
param_61 <- function(con, q) dbGetQuery(con, q)
neg_60 <- function(con) dbListTables(con)
neg_61 <- function(con) dbGetQuery(con, "hello world")
"###,
    ),
    (
        "r/odbc.R",
        "RODBC",
        r###"library(RODBC)
pos_63 <- function(ch) sqlQuery(ch, "SELECT 1")
"###,
    ),
    (
        "r/sqldf.R",
        "sqldf",
        r###"library(sqldf)
pos_64 <- function() sqldf("SELECT * FROM iris")
"###,
    ),
    (
        "r/glue.R",
        "glue",
        r###"library(glue)
dyn_60 <- function(con) glue_sql("SELECT * FROM {tbl}", .con = con)
"###,
    ),
    (
        "r/dbplyr.R",
        "dbplyr",
        r###"library(dbplyr)
pos_65 <- function() sql("CAST(x AS INT)")
"###,
    ),
    (
        "jl/pq.jl",
        "LibPQ",
        r###"using LibPQ
function pos_70(conn)
    LibPQ.execute(conn, "SELECT 1")
end
function param_70(conn, x)
    LibPQ.execute(conn, "SELECT $x")
end
"###,
    ),
    (
        "jl/dbi.jl",
        "DBInterface",
        r###"using SQLite, DBInterface
function pos_71(db)
    DBInterface.execute(db, "SELECT * FROM t")
end
function pos_72(db)
    q = "DELETE FROM t"
    DBInterface.execute(db, q)
end
function param_71(db, t)
    DBInterface.execute(db, "SELECT * FROM " * t)
end
function neg_70(db)
    DBInterface.close!(db)
end
"###,
    ),
    (
        "lua/luasql.lua",
        "luasql",
        r###"local luasql = require "luasql.postgres"
local function pos_80(conn)
  conn:execute("SELECT * FROM t")
end
local function pos_81(conn)
  local q = "UPDATE t SET a = 1"
  conn:execute(q)
end
local function param_80(conn, id)
  conn:execute("SELECT * FROM t WHERE id = " .. id)
end
local function neg_80(conn)
  conn:close()
end
local function neg_81(conn)
  conn:execute("hello")
end
"###,
    ),
    (
        "lua/lsq.lua",
        "lsqlite3",
        r###"local sqlite3 = require("lsqlite3")
local function pos_82(db)
  for row in db:nrows([[SELECT * FROM t]]) do print(row) end
end
local function param_81(db, n)
  db:exec(string.format("DELETE FROM t WHERE n = '%s'", n))
end
"###,
    ),
    (
        "lua/resty.lua",
        "resty.mysql",
        r###"local mysql = require "resty.mysql"
local function pos_83(db)
  local res = db:query("SELECT 1")
end
"###,
    ),
    (
        "lua/pgmoon.lua",
        "pgmoon",
        r###"local pgmoon = require("pgmoon")
local function pos_84(pg)
  pg:query("SELECT 1")
end
"###,
    ),
    (
        "lua/lapis.lua",
        "lapis.db",
        r###"local db = require("lapis.db")
local function pos_85()
  db.query("SELECT * FROM t WHERE id = ?", 1)
end
local function pos_86()
  db.select("* FROM t WHERE id = ?", 1)
end
"###,
    ),
    (
        "pl/dbi.pl",
        "DBI",
        r###"use DBI;
sub pos_90 {
  my $dbh = shift;
  $dbh->do("DELETE FROM t");
}
sub pos_91 {
  my ($dbh) = @_;
  my $sth = $dbh->prepare(qq{SELECT * FROM t});
}
sub pos_92 {
  my ($dbh) = @_;
  my $q = <<"SQL";
UPDATE t SET a = 1
SQL
  $dbh->do($q);
}
sub pos_93 {
  my ($dbh) = @_;
  my $r = $dbh->selectall_arrayref('SELECT 1', undef);
}
sub param_90 {
  my ($dbh, $id) = @_;
  $dbh->do("DELETE FROM t WHERE id = $id");
}
sub param_91 {
  my ($dbh, $t) = @_;
  my $q = "SELECT * FROM " . $t;
  $dbh->selectrow_array($q);
}
sub dyn_90 {
  my ($dbh) = @_;
  $dbh->do(sprintf("DELETE FROM %s", $TABLE));
}
sub neg_90 {
  my ($dbh) = @_;
  $dbh->disconnect;
}
sub neg_91 {
  my ($self) = @_;
  $self->do("hello there");
}
"###,
    ),
    (
        "pl/mojo.pl",
        "Mojo::Pg",
        r###"use Mojo::Pg;
sub pos_94 {
  my $pg = shift;
  $pg->db->query('SELECT 1');
}
"###,
    ),
    (
        "pl/mojolite.pl",
        "Mojo::SQLite",
        r###"use Mojo::SQLite;
sub pos_95 {
  my $sql = shift;
  $sql->db->query('SELECT 1');
}
"###,
    ),
    (
        "ps/sqlcmd.ps1",
        "SqlServer",
        r###"function pos_100 {
  Invoke-Sqlcmd -ServerInstance srv -Query "SELECT * FROM t"
}
function pos_101 {
  Invoke-Sqlcmd "SELECT 4" -ServerInstance x
}
function pos_102 {
  $q = "UPDATE t SET a = 1"
  invoke-sqlcmd -Query $q
}
function pos_103 {
  Invoke-Sqlcmd -InputFile .\schema.sql
}
function param_100($Table) {
  Invoke-Sqlcmd -Query "SELECT * FROM $Table"
}
function param_101 {
  param([string]$Where)
  Invoke-Sqlcmd -Query ("SELECT * FROM t WHERE {0}" -f $Where)
}
function neg_100 {
  Invoke-Sqlcmd -Query "hello"
}
function neg_101 {
  Get-ChildItem -Path "SELECT 1"
}
"###,
    ),
    (
        "ps/dba.ps1",
        "dbatools",
        r###"function pos_104 {
  Invoke-DbaQuery -SqlInstance srv -Query "SELECT 1"
}
"###,
    ),
    (
        "ps/lite.ps1",
        "PSSQLite",
        r###"function pos_105 {
  Invoke-SqliteQuery -DataSource db -Query "SELECT 1"
}
"###,
    ),
    (
        "ps/ado.ps1",
        "ado.net",
        r###"function pos_106 {
  $c = New-Object System.Data.SqlClient.SqlCommand("SELECT 1", $conn)
}
function pos_107 {
  $c = [System.Data.SqlClient.SqlCommand]::new("DELETE FROM t", $conn)
}
function param_102($A) {
  $cmd = New-Object System.Data.SqlClient.SqlCommand
  $cmd.CommandText = "SELECT " + $A
}
"###,
    ),
    (
        "sh/psql.sh",
        "psql",
        r###"#!/bin/bash
pos_110() {
  psql -U x -c "SELECT * FROM t"
}
pos_111() {
  psql -f schema.sql
}
pos_112() {
  psql -v ON_ERROR_STOP=1 <<-'EOSQL'
	\set x 1
	CREATE USER y;
EOSQL
}
pos_113() {
  docker exec -i pg psql -U postgres -c "CREATE DATABASE x"
}
pos_114() {
  SQL="SELECT 1"
  psql -c"$SQL" db
}
pos_115() {
  psql <<< "SELECT 4"
}
pos_116() {
  echo "SELECT 3" | psql db
}
pos_117() {
  psql db < seed.sql
}
param_110() {
  psql -c "DROP DATABASE $1"
}
neg_110() {
  psql --version
}
neg_111() {
  psql -c "\\dt"
}
neg_112() {
  echo psql -c "SELECT 1"
}
"###,
    ),
    (
        "sh/mysql.sh",
        "mysql",
        r###"#!/bin/sh
pos_118() {
  mysql -u root --execute="SELECT 2"
}
pos_119() {
  sudo mysql -e "CREATE USER a; FLUSH PRIVILEGES"
}
"###,
    ),
    (
        "sh/lite.sh",
        "sqlite3",
        r###"pos_120() {
  sqlite3 db.sqlite "CREATE TABLE t (a)"
}
neg_120() {
  sqlite3 db.sqlite
}
"###,
    ),
    (
        "sh/sqlcmd.sh",
        "sqlcmd",
        r###"pos_121() {
  sqlcmd -S srv -Q "SELECT 1"
}
"###,
    ),
    (
        "sh/bq.sh",
        "bq",
        r###"pos_122() {
  bq query --use_legacy_sql=false "SELECT 1"
}
neg_121() {
  bq ls "SELECT 1"
}
"###,
    ),
    (
        "sh/ch.sh",
        "clickhouse",
        r###"pos_123() {
  clickhouse-client --query "SELECT 1"
}
pos_124() {
  clickhouse client -q "SELECT 2"
}
"###,
    ),
    (
        "sh/duck.sh",
        "duckdb",
        r###"pos_125() {
  duckdb x.db -c "SELECT 42"
}
"###,
    ),
    (
        "zig/lite.zig",
        "zig-sqlite",
        r###"const sqlite = @import("sqlite");
fn pos_130(db: *sqlite.Db) !void {
    try db.exec("CREATE TABLE t (a INT)", .{}, .{});
}
fn pos_131(db: *sqlite.Db) !void {
    const row = try db.one(i32, "SELECT 1", .{}, .{});
    _ = row;
}
fn pos_132(db: *sqlite.Db) !void {
    const q =
        \\SELECT a
        \\FROM t
    ;
    var stmt = try db.prepare(q);
    _ = stmt;
}
fn param_130(db: *sqlite.Db, q: []const u8) !void {
    try db.execDynamic(q, .{}, .{});
}
fn neg_130(db: *sqlite.Db) !void {
    try db.exec("hello", .{}, .{});
}
"###,
    ),
    (
        "none/none.ex",
        "",
        r###"defmodule App.None do
  def neg_200(conn), do: Postgres.query(conn, "SELECT 1")
end
"###,
    ),
    (
        "none/none.pl",
        "",
        r###"sub neg_201 { my ($dbh) = @_; $dbh->do("DELETE FROM t"); }
"###,
    ),
    (
        "none/none.hs",
        "",
        r###"module None where
neg_202 conn = execute_ conn "DELETE FROM t"
"###,
    ),
    (
        "none/none.lua",
        "",
        r###"local function neg_203(conn) conn:execute("SELECT 1") end
"###,
    ),
    (
        "none/none.R",
        "",
        r###"neg_204 <- function(con) dbGetQuery(con, "SELECT 1")
"###,
    ),
    (
        "none/none.sh",
        "",
        r###"neg_205() { mysqldump -e "SELECT 1"; }
"###,
    ),
];

fn fixture_tree() -> TempDir {
    let tmp = TempDir::new().unwrap();
    for (path, _, src) in FILES {
        write(tmp.path(), path, src);
    }
    tmp
}

#[test]
fn every_row_labels_its_calls_and_nothing_else() {
    let tmp = fixture_tree();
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
            let Some(got) = attrs.get(name).cloned() else {
                errs.push(format!("{path} {name}: no callable"));
                continue;
            };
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

/// Host calls naming procedures the tree defines in a `.sql` file reach
/// them (`host-sql`), from every language with a procedure form.
#[test]
fn host_sql_reaches_in_tree_procedures() {
    let tmp = TempDir::new().unwrap();
    write(
        tmp.path(),
        "db/procs.sql",
        "CREATE PROCEDURE refresh_stats(IN x INT)\nBEGIN\n  SELECT 1;\nEND\n@\n",
    );
    write(
        tmp.path(),
        "a.pl",
        "use DBI;\nsub run { my ($dbh) = @_; $dbh->do(\"CALL refresh_stats(1)\"); }\n",
    );
    write(
        tmp.path(),
        "a.ex",
        "defmodule A do\n  def go, do: Repo.query!(\"CALL refresh_stats(2)\")\nend\n",
    );
    write(
        tmp.path(),
        "a.sh",
        "nightly() {\n  psql -c \"CALL refresh_stats(3)\"\n}\n",
    );
    let g = graph(tmp.path(), &[]);
    let names: BTreeMap<String, String> = callables(&g)
        .iter()
        .map(|c| {
            (
                c["id"].as_str().unwrap_or("").to_string(),
                c["qualified_name"].as_str().unwrap_or("").to_string(),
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
    let got: Vec<(&str, &str)> = edges
        .iter()
        .map(|(a, b)| (a.as_str(), b.as_str()))
        .collect();
    assert_eq!(
        got,
        vec![
            ("A::go", "refresh_stats"),
            ("nightly", "refresh_stats"),
            ("run", "refresh_stats"),
        ]
    );
}

/// `--externals`: each labelled call is one `sql` site, never also a
/// third-party or process site of its own, and the totals add up.
#[test]
fn externals_count_each_sql_call_once() {
    let tmp = fixture_tree();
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
    let libs = r["libraries"].as_array().unwrap();
    let sql: Vec<(String, String, u64)> = libs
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
                    (
                        name.clone(),
                        s["path"].as_str().unwrap_or("").to_string(),
                        s["line"].as_u64().unwrap_or(0),
                    )
                })
        })
        .collect();
    assert!(sql.len() > 60, "{} sql sites", sql.len());
    // No other site sits on a line a sql site holds with the same callee
    // library: a call counted twice would.
    let mut errs = Vec::new();
    for l in libs.iter().filter(|l| l["kind"] != "sql") {
        for s in l["sites"].as_array().cloned().unwrap_or_default() {
            let file = s["path"].as_str().unwrap_or("");
            let line = s["line"].as_u64().unwrap_or(0);
            let sym = s["symbol"].as_str().unwrap_or("");
            if sql.iter().any(|(_, f, n)| f == file && *n == line)
                && [
                    "query",
                    "execute",
                    "exec",
                    "do",
                    "psql",
                    "Invoke-Sqlcmd",
                    "squery",
                ]
                .iter()
                .any(|c| sym.ends_with(c))
            {
                errs.push(format!("{file}:{line} {} {sym}", l["kind"]));
            }
        }
    }
    assert!(errs.is_empty(), "counted twice:\n{}", errs.join("\n"));
    let t = &r["totals"];
    let by_kind: u64 = t["by_kind"]
        .as_object()
        .unwrap()
        .values()
        .map(|v| v.as_u64().unwrap())
        .sum();
    assert_eq!(by_kind, t["sites"].as_u64().unwrap());
}

/// Labels are identical at any `--jobs`.
#[test]
fn labels_are_deterministic() {
    let tmp = fixture_tree();
    let a = graph(tmp.path(), &["--jobs", "1"]);
    let b = graph(tmp.path(), &["--jobs", "4"]);
    assert_eq!(a["callables"], b["callables"]);
    assert_eq!(a["edges"], b["edges"]);
}
