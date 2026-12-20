//! Calls that send SQL to a database from C#, F#, Go and PHP
//! (`cgg_lang::sql_text`, rows in
//! `cgg_core::stdlib::sql_text::dotnet_go_php`).
//!
//! Every fixture function is named for what it must get: `pos_<n>` the
//! attribute `sql-call:<library>` (the row's library), `dyn_<n>` that plus
//! `dynamic-sql`, `param_<n>` that plus `dynamic-sql:parameter`, `neg_<n>`
//! no `sql-call:` attribute at all.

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

/// Attributes of each callable, by simple name.
fn attributes(g: &Value) -> BTreeMap<String, Vec<String>> {
    let mut out = BTreeMap::new();
    for c in callables(g) {
        let name = c["simple_name"]
            .as_str()
            .or_else(|| c["qualified_name"].as_str())
            .unwrap_or("")
            .to_string();
        let name = name.rsplit(['.', ':']).next().unwrap_or(&name).to_string();
        let attrs: Vec<String> = c["attributes"]
            .as_array()
            .map(|a| {
                a.iter()
                    .filter_map(|x| x.as_str().map(str::to_string))
                    .collect()
            })
            .unwrap_or_default();
        out.entry(name).or_insert(attrs);
    }
    out
}

/// One file per library: `(path, library, source)`.
const FILES: &[(&str, &str, &str)] = &[
    // ---- C# ----
    (
        "cs/Ado.cs",
        "Npgsql",
        r#"using Npgsql;
class Ado {
  void pos_1(NpgsqlConnection conn) {
    using var cmd = new NpgsqlCommand("SELECT * FROM users", conn);
    cmd.ExecuteReader();
  }
  void pos_2(NpgsqlConnection conn) {
    using var cmd = conn.CreateCommand();
    cmd.CommandText = @"UPDATE t SET a = 1";
    cmd.ExecuteNonQuery();
  }
  void pos_3(NpgsqlConnection conn) {
    var cmd = new NpgsqlCommand { CommandText = """DELETE FROM t""", Connection = conn };
  }
  void pos_4(NpgsqlConnection conn) {
    var cmd = new NpgsqlCommand("refresh_stats", conn) { CommandType = CommandType.StoredProcedure };
  }
  void param_1(NpgsqlConnection conn, string name) {
    using var cmd = conn.CreateCommand();
    cmd.CommandText = $"SELECT * FROM t WHERE n = '{name}'";
    cmd.ExecuteScalar();
  }
  void param_2(NpgsqlConnection conn, string where) {
    var sql = "SELECT * FROM t";
    sql += " WHERE " + where;
    using var cmd = new NpgsqlCommand(sql, conn);
  }
  void dyn_1(NpgsqlConnection conn) {
    using var cmd = conn.CreateCommand();
    cmd.CommandText = string.Format("SELECT * FROM {0}", Config.Table);
    cmd.ExecuteNonQuery();
  }
  System.Data.Common.DbCommand pos_5(NpgsqlConnection conn) {
    var c = conn.CreateCommand();
    c.CommandText = "INSERT INTO t VALUES (1)";
    return c;
  }
  void neg_1(Thing t) {
    t.Execute("hello world");
  }
  void neg_2(NpgsqlConnection conn) {
    using var cmd = new NpgsqlCommand("Select a file to upload.", conn);
  }
}
"#,
    ),
    (
        "cs/Sql.cs",
        "Microsoft.Data.SqlClient",
        r#"using Microsoft.Data.SqlClient;
class SqlRepo {
  const string Query = "SELECT id FROM orders";
  void pos_10(SqlConnection c) {
    using var cmd = new SqlCommand(Query, c);
    cmd.ExecuteReader();
  }
  void pos_11(SqlConnection c) {
    var cmd = new SqlCommand("dbo.usp_refresh", c);
    cmd.CommandType = CommandType.StoredProcedure;
    cmd.ExecuteNonQuery();
  }
}
"#,
    ),
    (
        "cs/Dap.cs",
        "Dapper",
        r#"using Dapper;
using System.Data;
class DapperRepo {
  async Task pos_20(IDbConnection db) {
    var rows = await db.QueryAsync<User>(@"
      SELECT * FROM users WHERE id = @Id", new { Id = 1 });
  }
  void pos_21(IDbConnection db) {
    db.Execute("usp_archive", new { Days = 3 }, commandType: CommandType.StoredProcedure);
  }
  void pos_22(IDbConnection db) {
    db.ExecuteAsync(new CommandDefinition("DELETE FROM t WHERE id = @id", new { id = 1 }));
  }
  void param_20(IDbConnection db, string sql) {
    db.Query<User>(sql);
  }
  void neg_20(Mediator m) {
    m.Execute(new Cmd());
  }
}
"#,
    ),
    (
        "cs/Ef.cs",
        "Microsoft.EntityFrameworkCore",
        r#"using Microsoft.EntityFrameworkCore;
class EfRepo {
  void pos_30(AppDb db, int id) {
    db.Users.FromSqlInterpolated($"SELECT * FROM users WHERE id = {id}").ToList();
  }
  void pos_31(AppDb db) {
    db.Database.ExecuteSqlRaw("UPDATE users SET active = 0");
  }
  void param_30(AppDb db, string table) {
    db.Database.ExecuteSqlRaw($"DELETE FROM {table}");
  }
  void param_31(AppDb db, System.Text.StringBuilder sql) {
    db.Database.SqlQuery<int>(sql.ToString()).ToList();
  }
  void neg_30(AppDb db) {
    db.Users.Where(u => u.Id == 1).ToList();
  }
}
"#,
    ),
    (
        "cs/Plain.cs",
        "",
        r#"class Plain {
  void neg_40(Runner r) { r.ExecuteReader(); }
  void neg_41(Thing cmd) { cmd.CommandText = "Run the build"; }
}
"#,
    ),
    // ---- F# ----
    (
        "fs/Pg.fs",
        "Npgsql.FSharp",
        r#"module Pg
open Npgsql.FSharp
let pos_50 conn =
    conn
    |> Sql.connect
    |> Sql.query "SELECT * FROM users WHERE id = @id"
    |> Sql.execute (fun r -> r.int "id")
let param_50 conn (table: string) =
    conn |> Sql.connect |> Sql.query (sprintf "SELECT * FROM %s" table) |> Sql.executeNonQuery
"#,
    ),
    (
        "fs/Don.fs",
        "Donald",
        r#"module Don
open Donald
let pos_51 conn =
    conn |> Db.newCommand "SELECT 1" |> Db.query (fun rd -> rd.ReadInt32 "x")
"#,
    ),
    (
        "fs/Ado.fs",
        "Microsoft.Data.SqlClient",
        r#"module AdoFs
open Microsoft.Data.SqlClient
let pos_52 (conn: SqlConnection) =
    use cmd = new SqlCommand("SELECT 1", conn)
    cmd.ExecuteNonQuery()
"#,
    ),
    // ---- Go ----
    (
        "go/db.go",
        "database/sql",
        r#"package store

import (
	"context"
	"database/sql"
	"fmt"
)

const listUsers = `SELECT id, name FROM users`

func pos_60(db *sql.DB) {
	db.Query(listUsers)
}

func pos_61(ctx context.Context, db *sql.DB) {
	db.QueryRowContext(ctx, "SELECT name FROM users WHERE id = ?", 1)
}

func pos_62(db *sql.DB) {
	q := "DELETE FROM t " +
		"WHERE id = 1"
	db.Exec(q)
}

func param_60(ctx context.Context, db *sql.DB, table string) {
	db.ExecContext(ctx, fmt.Sprintf("DELETE FROM %s", table))
}

func param_61(db *sql.DB, query string) {
	db.Query(query)
}

func param_62(db *sql.DB, where []string) {
	q := "SELECT * FROM t"
	q += " WHERE " + joinAll(where)
	db.Query(q)
}

func dyn_60(db *sql.DB) {
	q := "SELECT * FROM t"
	q += " WHERE " + filter()
	db.Query(q)
}

func pos_67(db *sql.DB, id int) {
	stmt, err := db.Prepare("SELECT name FROM users WHERE id = ?")
	if err != nil {
		return
	}
	stmt.Query(id)
	stmt.QueryRow(id)
}

func neg_61(s *Store, id int) {
	s.insertStmt.Exec(id)
}

func neg_60(c Client) {
	c.Exec("hello world")
}
"#,
    ),
    (
        "go/pgx.go",
        "pgx",
        r#"package store

import (
	"context"

	"github.com/jackc/pgx/v5/pgxpool"
)

func pos_63(ctx context.Context, pool *pgxpool.Pool) {
	pool.Exec(ctx, "UPDATE t SET a = 1")
}
"#,
    ),
    (
        "go/sqlx.go",
        "sqlx",
        r#"package store

import "github.com/jmoiron/sqlx"

func pos_64(db *sqlx.DB) {
	var us []User
	db.Select(&us, "SELECT * FROM users")
}
"#,
    ),
    (
        "go/gorm.go",
        "gorm",
        r#"package store

import "gorm.io/gorm"

func pos_65(db *gorm.DB) {
	db.Raw("SELECT * FROM users").Scan(&x)
}

func pos_66(db *gorm.DB) {
	db.Where("age > ?", 20).Find(&users)
}

func pos_68(db *gorm.DB) {
	stmt := db.Model(&User{})
	stmt = stmt.Where("age > ?", 20)
}

func neg_65(db *gorm.DB) {
	db.Where(&User{Name: "x"}).Find(&users)
	db.Joins("Company").Find(&users)
}
"#,
    ),
    (
        "go/ent.go",
        "",
        "package ent\n\nimport (\n\t\"context\"\n\t\"database/sql/driver\"\n)\n\nfunc neg_67(ctx context.Context, d Driver, query string) {\n\td.Query(ctx, query, nil, nil)\n}\n",
    ),
    (
        "go/plain.go",
        "",
        r#"package store

func neg_66(db Thing) {
	db.Query("SELECT 1")
}
"#,
    ),
    // ---- PHP ----
    (
        "php/Pdo.php",
        "PDO",
        r#"<?php
class Repo {
  const LIST = 'SELECT * FROM users';
  function pos_70(PDO $pdo) {
    $pdo->query("SELECT * FROM t");
  }
  function pos_71(PDO $pdo) {
    $pdo->query(self::LIST);
  }
  function pos_72(\PDO $pdo) {
    $sql = <<<SQL
      UPDATE t SET a = 1
      SQL;
    $pdo->exec($sql);
  }
  function param_70(PDO $pdo, $name) {
    $pdo->query("SELECT * FROM t WHERE n = '$name'");
  }
  function param_71(PDO $pdo, $table) {
    $sql = 'SELECT * FROM ' . $table;
    $sql .= ' LIMIT 1';
    $pdo->query($sql);
  }
  function pos_73(PDO $pdo, $id) {
    $st = $pdo->prepare('SELECT * FROM t WHERE id = ?');
    $st->execute([$id]);
  }
  function neg_70($client) {
    $client->query('hello world');
  }
}
"#,
    ),
    (
        "php/Lara.php",
        "laravel",
        r#"<?php
namespace App;
use Illuminate\Support\Facades\DB;
class Report {
  function pos_80() {
    return DB::select('SELECT * FROM users WHERE active = ?', [1]);
  }
  function pos_81($q) {
    return $q->whereRaw('price > IF(state = "TX", ?, 100)', [200]);
  }
  function pos_82() {
    return \DB::statement('DROP TABLE tmp');
  }
  function neg_81($q) {
    return $q->orderByRaw('created_at');
  }
  function neg_80() {
    return DB::table('users')->where('id', 1)->get();
  }
}
"#,
    ),
    (
        "php/Dbal.php",
        "doctrine-dbal",
        r#"<?php
use Doctrine\DBAL\Connection;
class Dbal {
  function pos_90(Connection $c) {
    return $c->fetchAllAssociative('SELECT id FROM t');
  }
  function pos_94(Connection $c, $id) {
    $stmt = $c->prepare('UPDATE t SET a = 1 WHERE id = ?');
    return $stmt->executeStatement([$id]);
  }
}
"#,
    ),
    (
        "php/wp.php",
        "wpdb",
        r#"<?php
function pos_91() {
  global $wpdb;
  return $wpdb->get_results("SELECT * FROM wp_posts LIMIT 5");
}
function pos_95($id) {
  global $wpdb;
  return $wpdb->get_row($wpdb->prepare("SELECT * FROM wp_posts WHERE ID = %d", $id));
}
function dyn_91($id) {
  global $wpdb;
  return $wpdb->get_row($wpdb->prepare("SELECT * FROM {$wpdb->posts} WHERE ID = %d", $id));
}
function neg_95($column, $like) {
  global $wpdb;
  return $wpdb->prepare("$column LIKE %s", $like);
}
"#,
    ),
    (
        "php/my.php",
        "mysqli",
        r#"<?php
function pos_92($link) {
  return mysqli_query($link, "SELECT 1");
}
"#,
    ),
    (
        "php/mig.php",
        "doctrine-migrations",
        r#"<?php
use Doctrine\Migrations\AbstractMigration;
final class Version1 extends AbstractMigration {
  public function pos_93($schema): void {
    $this->addSql('CREATE TABLE t (id INT NOT NULL)');
  }
}
"#,
    ),
    (
        "php/plain.php",
        "",
        r#"<?php
function neg_94($db) {
  return $db->query('SELECT 1');
}
class Cmds {
  function neg_96($name) {
    return $this->createCommand($name);
  }
}
"#,
    ),
    // ---- one call per remaining row ----
    (
        "cs/My.cs",
        "MySqlConnector",
        "using MySqlConnector;\nclass My { void pos_100(MySqlConnection c) { new MySqlCommand(\"SELECT 1\", c).ExecuteNonQuery(); } }\n",
    ),
    (
        "cs/Lite.cs",
        "Microsoft.Data.Sqlite",
        "using Microsoft.Data.Sqlite;\nclass Lite { void pos_101(SqliteConnection c) { var k = c.CreateCommand(); k.CommandText = \"PRAGMA journal_mode=WAL\"; k.ExecuteNonQuery(); } }\n",
    ),
    (
        "cs/Ora.cs",
        "Oracle.ManagedDataAccess",
        "using Oracle.ManagedDataAccess.Client;\nclass Ora { void pos_102(OracleConnection c) { new OracleCommand(\"SELECT 1 FROM dual\", c); } }\n",
    ),
    (
        "cs/Ch.cs",
        "ClickHouse.Client",
        "using ClickHouse.Client.ADO;\nclass Ch { void pos_103(ClickHouseConnection c) { using var k = c.CreateCommand(); k.CommandText = \"SELECT count() FROM events\"; k.ExecuteScalar(); } }\n",
    ),
    (
        "cs/Ef6.cs",
        "EntityFramework",
        "using System.Data.Entity;\nclass Ef6 { void pos_104(DbContext db) { db.Database.ExecuteSqlCommand(\"DELETE FROM t\"); } }\n",
    ),
    (
        "cs/Nh.cs",
        "NHibernate",
        "using NHibernate;\nclass Nh { void pos_105(ISession s) { s.CreateSQLQuery(\"SELECT * FROM t\").List(); } }\n",
    ),
    (
        "cs/Poco.cs",
        "PetaPoco",
        "using PetaPoco;\nclass Poco { void pos_106(Database db) { db.Query<User>(\"WHERE id = @0\", 1); } }\n",
    ),
    (
        "cs/Kata.cs",
        "SqlKata",
        "using SqlKata;\nclass Kata { void pos_107(Query q) { q.WhereRaw(\"lower(name) = ?\", \"x\"); } }\n",
    ),
    (
        "fs/Prov.fs",
        "FSharp.Data.SqlClient",
        "module Prov\nopen FSharp.Data\nlet pos_108 (conn: string) =\n    use cmd = new SqlCommandProvider<\"SELECT * FROM t\", \"name=Db\">(conn)\n    cmd.Execute()\n",
    ),
    (
        "go/bun.go",
        "bun",
        "package store\n\nimport \"github.com/uptrace/bun\"\n\nfunc pos_110(db *bun.DB) {\n\tdb.NewRaw(\"SELECT 1\").Scan(ctx, &n)\n}\n",
    ),
    (
        "go/xorm.go",
        "xorm",
        "package store\n\nimport \"xorm.io/xorm\"\n\nfunc pos_111(e *xorm.Engine) {\n\te.Exec(\"UPDATE t SET a = 1\")\n}\n",
    ),
    (
        "go/sq.go",
        "squirrel",
        "package store\n\nimport sq \"github.com/Masterminds/squirrel\"\n\nfunc pos_112() {\n\tsq.Expr(\"NOW()\")\n}\n",
    ),
    (
        "go/goqu.go",
        "goqu",
        "package store\n\nimport \"github.com/doug-martin/goqu/v9\"\n\nfunc pos_113() {\n\tgoqu.L(\"NOW()\")\n}\n",
    ),
    (
        "go/beego.go",
        "beego-orm",
        "package store\n\nimport \"github.com/beego/beego/v2/client/orm\"\n\nfunc pos_114(o orm.Ormer) {\n\to.Raw(\"SELECT 1\").Exec()\n}\n",
    ),
    (
        "php/lite.php",
        "SQLite3",
        "<?php\nfunction pos_120() {\n  $db = new SQLite3('x.db');\n  return $db->querySingle('SELECT 1');\n}\n",
    ),
    (
        "php/pg.php",
        "pgsql",
        "<?php\nfunction pos_121($c) {\n  return pg_query($c, 'SELECT 1');\n}\n",
    ),
    (
        "php/yii.php",
        "yii-db",
        "<?php\nuse yii\\db\\Connection;\nfunction pos_122(Connection $db) {\n  return $db->createCommand('SELECT 1')->queryAll();\n}\n",
    ),
    (
        "php/dru.php",
        "drupal-database",
        "<?php\nuse Drupal\\Core\\Database\\Connection;\nfunction pos_123(Connection $db) {\n  return $db->query('SELECT nid FROM {node}');\n}\n",
    ),
    (
        "php/ci.php",
        "codeigniter-db",
        "<?php\nclass M {\n  function pos_124() {\n    return $this->db->query('SELECT 1');\n  }\n}\n",
    ),
    (
        "php/orm.php",
        "doctrine-orm",
        "<?php\nuse Doctrine\\ORM\\EntityManagerInterface;\nfunction pos_125(EntityManagerInterface $em, $rsm) {\n  return $em->createNativeQuery('SELECT id FROM t', $rsm);\n}\n",
    ),
];

#[test]
fn every_row_labels_its_calls_and_nothing_else() {
    let tmp = TempDir::new().unwrap();
    for (path, _, src) in FILES {
        write(tmp.path(), path, src);
    }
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

/// Procedures a command, a Dapper call or a statement names reach the
/// tree's SQL procedures (`host-sql`); dialect builtins reach nothing and
/// are not listed as procedures.
#[test]
fn host_sql_reaches_in_tree_procedures() {
    let tmp = TempDir::new().unwrap();
    write(
        tmp.path(),
        "db/procs.sql",
        "CREATE PROCEDURE usp_refresh()\nBEGIN\n  SELECT 1;\nEND\n@\n\
         CREATE FUNCTION score(a INT) RETURNS INT\nBEGIN\n  RETURN a;\nEND\n@\n",
    );
    write(
        tmp.path(),
        "Repo.cs",
        r#"using Microsoft.Data.SqlClient;
using Dapper;
class Repo {
  void Run(SqlConnection c) {
    var cmd = new SqlCommand("usp_refresh", c) { CommandType = CommandType.StoredProcedure };
    cmd.ExecuteNonQuery();
  }
  void Rank(SqlConnection c) {
    c.Query<int>("SELECT score(a), GETDATE(), pg_advisory_xact_lock(1) FROM t");
  }
}
"#,
    );
    write(
        tmp.path(),
        "store.go",
        "package store\n\nimport \"database/sql\"\n\nfunc Refresh(db *sql.DB) {\n\tdb.Exec(\"CALL usp_refresh()\")\n}\n",
    );
    write(
        tmp.path(),
        "repo.php",
        "<?php\nfunction rankAll(PDO $pdo) {\n  return $pdo->query('SELECT score(a), NOW(), to_regclass(\\'t\\') FROM t');\n}\n",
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
    let edges: Vec<(String, String)> = g["edges"]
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
    let mut got: Vec<(&str, &str)> = edges
        .iter()
        .map(|(a, b)| (a.rsplit(['.', ':']).next().unwrap(), b.as_str()))
        .collect();
    got.sort();
    assert_eq!(
        got,
        vec![
            ("Rank", "score"),
            ("Refresh", "usp_refresh"),
            ("Run", "usp_refresh"),
            ("rankAll", "score"),
        ]
    );
    // `--externals`: builtins of the dialects are not procedures.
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
    let procs: Vec<String> = r["libraries"]
        .as_array()
        .unwrap()
        .iter()
        .flat_map(|l| l["sites"].as_array().cloned().unwrap_or_default())
        .flat_map(|s| {
            s["sql"]["procedures"]
                .as_array()
                .cloned()
                .unwrap_or_default()
        })
        .filter_map(|p| p.as_str().map(str::to_string))
        .collect();
    for p in &procs {
        assert!(
            matches!(p.as_str(), "score" | "usp_refresh"),
            "builtin listed as a procedure: {procs:?}"
        );
    }
}

/// `--externals`: a labelled call is one `sql` site of its library, the
/// execute call carrying the text assigned to its command.
#[test]
fn externals_report_sql_sites() {
    let tmp = TempDir::new().unwrap();
    let src = |path: &str| FILES.iter().find(|f| f.0 == path).unwrap().2;
    write(tmp.path(), "Ado.cs", src("cs/Ado.cs"));
    write(tmp.path(), "db.go", src("go/db.go"));
    write(tmp.path(), "Pdo.php", src("php/Pdo.php"));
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
    let sql: BTreeMap<String, Vec<String>> = r["libraries"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|l| l["kind"] == "sql")
        .map(|l| {
            (
                l["name"].as_str().unwrap().to_string(),
                l["sites"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .map(|s| s["symbol"].as_str().unwrap().to_string())
                    .collect(),
            )
        })
        .collect();
    for lib in ["Npgsql", "database/sql", "PDO"] {
        assert!(
            sql.get(lib).is_some_and(|s| !s.is_empty()),
            "{lib}: {sql:?}"
        );
    }
    assert!(sql["Npgsql"].iter().any(|s| s == "UPDATE"), "{sql:?}");
    assert!(sql["database/sql"].iter().any(|s| s == "DELETE"), "{sql:?}");
    let t = &r["totals"];
    let by_kind: u64 = t["by_kind"]
        .as_object()
        .unwrap()
        .values()
        .map(|v| v.as_u64().unwrap())
        .sum();
    assert_eq!(by_kind, t["sites"].as_u64().unwrap());
}

/// Labels are part of the default graph and identical at any `--jobs`.
#[test]
fn labels_are_deterministic() {
    let tmp = TempDir::new().unwrap();
    for (path, _, src) in FILES {
        write(tmp.path(), path, src);
    }
    let a = graph(tmp.path(), &["--jobs", "1"]);
    let b = graph(tmp.path(), &["--jobs", "4"]);
    assert_eq!(a["callables"], b["callables"]);
    assert_eq!(a["edges"], b["edges"]);
}
