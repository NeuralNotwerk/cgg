//! Precision of the SQL host-language labels (0.20.1):
//!
//! - the import gate admits only imports that bring a library's client API
//!   (an import of its error types or error module does not: `from
//!   asyncpg.exceptions import X`, `import java.sql.SQLException`);
//! - a variable holding a statement object a SQL library built is no SQL
//!   text (`stmt = select(T).where(…)`; `session.execute(stmt)`), while a
//!   helper's result stays computed text (`q = build_query(x)`);
//! - node-sqlite3 loaded as `require('sqlite3').verbose()` gates its rows.
//!
//! Fixture functions named `pos_*` must carry a `sql-call:` label, `neg_*`
//! none.

use assert_cmd::Command;
use serde_json::Value;
use std::fs;
use std::path::Path;
use tempfile::TempDir;

const FILES: &[(&str, &str)] = &[
    (
        "go/q.go",
        r#"package q

import "database/sql"

func pos_go1(db *sql.DB, x int) {
	q := build(x)
	db.Query(q)
}

func pos_go2(db *sql.DB, x int) {
	var q string = build(x)
	db.Query(q)
}
"#,
    ),
    (
        "java/P.java",
        r#"import java.sql.Statement;
class P {
    void pos_java2(Statement st, int x) throws Exception {
        String q = build(x);
        st.executeQuery(q);
    }
    void pos_java3(org.jooq.DSLContext ctx, int x) throws Exception {
        var q = build(x);
        st.executeQuery(q);
    }
}
"#,
    ),
    (
        "java/Q.java",
        r#"import java.sql.SQLException;
class Q {
    void neg_java1(Statement st, String q) throws SQLException { st.executeQuery(q); }
}
"#,
    ),
    (
        "js/err.js",
        r#"const { DatabaseError } = require('pg');
function neg_js4(client, q) { return client.query(q); }
"#,
    ),
    (
        "js/kn.js",
        r#"const knexLib = require('knex');
const knex = knexLib({ client: 'pg' });
const { Pool } = require('pg');
const pool = new Pool();
function neg_js5(x) {
  const q = knex('t').where('a', x).toSQL();
  return pool.query(q);
}
function pos_js6(x) {
  const q = buildQuery(x);
  return pool.query(q);
}
"#,
    ),
    (
        "js/tst4.js",
        r#"var sqlite3 = require('sqlite3').verbose();
var db = new sqlite3.Database(':memory:');
function pos_js1(id) {
  db.get('SELECT * FROM Post WHERE id = "' + id + '"');
}
function pos_js2(id) {
  db.all('SELECT * FROM Post WHERE id = ' + id);
}
function pos_js3(h) {
  db.run(`INSERT INTO users(name) VALUES ${h}`);
}
"#,
    ),
    (
        "py/client.py",
        r#"import asyncpg

async def pos_gate3(conn, q):
    return await conn.execute(q)
"#,
    ),
    (
        "py/obj.py",
        r#"import psycopg2
import sqlalchemy as sa
from sqlalchemy import select, text

def neg_obj1(session, x):
    stmt = select(T).where(T.a == x)
    session.execute(stmt)

def neg_obj2(session, x):
    stmt = select(T)
    stmt = stmt.where(T.a == x)
    session.execute(stmt)

def pos_obj3(cur, x):
    q = build_query(x)
    cur.execute(q)

def pos_obj4(cur, x):
    q: str = build_query(x)
    cur.execute(q)

def pos_obj5(cur, x):
    q = "SELECT * FROM t WHERE a = " + x
    cur.execute(q)

def pos_obj6(cur, x):
    cur.execute(x)

def pos_obj7(cur, x):
    q = "SELECT a FROM t WHERE b = {}".format(x)
    cur.execute(q)

def neg_obj8(session, x):
    import sqlalchemy as sa
    q = sa.delete(T).where(T.a == x)
    q = q.returning(T.id)
    session.execute(q)

class Model:
    pred = sa.Column(sa.Text)

    def pos_obj9(self, tp, conn):
        pred = self.pred
        pred = tp.render(pred)
        return conn.execute(text(pred))
"#,
    ),
    (
        "py/svc.py",
        r#"import sqlalchemy as sa
from asyncpg import UndefinedColumnError
from asyncpg.exceptions import UniqueViolationError
from psycopg.errors import UndefinedTable
from sqlalchemy import select

async def neg_gate1(session, ids):
    stmt = select(T).where(T.id.in_(ids))
    return await session.execute(stmt)

async def neg_gate2(conn, ids):
    return await conn.execute(sa.select(sa.column("a")))
"#,
    ),
];

fn labels(dir: &Path) -> Vec<(String, Vec<String>)> {
    let out = Command::cargo_bin("cgg")
        .unwrap()
        .arg(dir)
        .args(["-t", "json", "-q"])
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let g: Value = serde_json::from_slice(&out.stdout).unwrap();
    let cs: Vec<&Value> = match &g["callables"] {
        Value::Array(a) => a.iter().collect(),
        Value::Object(m) => m.values().collect(),
        _ => vec![],
    };
    cs.iter()
        .map(|c| {
            let name = c["simple_name"].as_str().unwrap_or("").to_string();
            let attrs = c["attributes"]
                .as_array()
                .map(|a| {
                    a.iter()
                        .filter_map(|x| x.as_str())
                        .filter(|x| x.starts_with("sql-") || x.starts_with("dynamic-sql"))
                        .map(str::to_string)
                        .collect()
                })
                .unwrap_or_default();
            (name, attrs)
        })
        .collect()
}

#[test]
fn client_imports_statement_objects_and_node_sqlite3() {
    let tmp = TempDir::new().unwrap();
    for (name, body) in FILES {
        let p = tmp.path().join(name);
        fs::create_dir_all(p.parent().unwrap()).unwrap();
        fs::write(p, body).unwrap();
    }
    let mut errs = Vec::new();
    let mut seen = 0;
    for (name, attrs) in labels(tmp.path()) {
        let labelled = attrs.iter().any(|a| a.starts_with("sql-call:"));
        if name.starts_with("pos_") {
            seen += 1;
            if !labelled {
                errs.push(format!("{name}: want a sql-call label, got {attrs:?}"));
            }
        } else if name.starts_with("neg_") {
            seen += 1;
            if !attrs.is_empty() {
                errs.push(format!("{name}: want no SQL label, got {attrs:?}"));
            }
        }
    }
    assert!(seen >= 23, "only {seen} fixtures found");
    assert!(errs.is_empty(), "{}", errs.join("\n"));
}

/// Which library a call's text goes to when the file admits several, which
/// calls an error-only import still leaves the driver's, and the two literal
/// readings (`""`, two heredocs on a line).
const RECEIVER_FILES: &[(&str, &str)] = &[
    (
        "py/two.py",
        r#"import sqlite3
import psycopg2

def lib_psycopg2():
    conn = psycopg2.connect("x")
    cur = conn.cursor()
    cur.execute("SELECT 1")

def lib_sqlite3():
    with sqlite3.connect("x") as c:
        c.execute("SELECT 1")

class Store:
    def __init__(self):
        self.db = psycopg2.connect("x")

    def lib_psycopg2_field(self):
        self.db.cursor().execute("SELECT 1")
"#,
    ),
    (
        "java/Two.java",
        r#"import java.sql.Statement;
import org.springframework.jdbc.core.JdbcTemplate;
class Two {
    void lib_jdbc(Statement st) throws Exception { st.execute("DELETE FROM t"); }
    void lib_spring_jdbc(JdbcTemplate t) { t.execute("DELETE FROM t"); }
}
"#,
    ),
    (
        "py/err.py",
        r#"from psycopg2.errors import UndefinedTable
from sqlalchemy.exc import DBAPIError

def lib_psycopg2_cursor(cursor, q):
    cursor.execute(q)

async def none_session(session, stmt):
    await session.execute(stmt)

async def none_self(self, stmt):
    await self.session.execute(stmt)
"#,
    ),
    (
        "java/Err.java",
        r#"import java.sql.SQLException;
class Err {
    void lib_jdbc_chain(Db ds) throws SQLException {
        ds.getConnection().createStatement().executeUpdate("DROP TABLE t");
    }
}
"#,
    ),
    (
        "php/R.php",
        r#"<?php
use Doctrine\DBAL\Exception;
class R {
    function lib_doctrine_dbal() {
        return $this->getEntityManager()->getConnection()->prepare('SELECT 1');
    }
}
"#,
    ),
    (
        "go/e.go",
        r#"package q

import "database/sql"

func none_empty(db *sql.DB) {
	db.QueryRow("")
}
"#,
    ),
];

#[test]
fn the_receiver_decides_the_library() {
    let tmp = TempDir::new().unwrap();
    for (name, body) in RECEIVER_FILES {
        let p = tmp.path().join(name);
        fs::create_dir_all(p.parent().unwrap()).unwrap();
        fs::write(p, body).unwrap();
    }
    let out = Command::cargo_bin("cgg")
        .unwrap()
        .arg(tmp.path())
        .args([
            "--externals=sql",
            "--externals-format",
            "json",
            "--no-graph",
        ])
        .arg("-q")
        .output()
        .unwrap();
    let doc: Value = serde_json::from_slice(&out.stdout).unwrap();
    let mut got: Vec<(String, String)> = Vec::new();
    for l in doc["libraries"].as_array().unwrap() {
        for c in l["callers"].as_array().unwrap() {
            let qn = c["qualified_name"].as_str().unwrap();
            let name = qn.rsplit(['.', ':']).next().unwrap();
            got.push((name.to_string(), l["name"].as_str().unwrap().to_string()));
        }
    }
    got.sort();
    let want = [
        ("lib_doctrine_dbal", "doctrine-dbal"),
        ("lib_jdbc", "jdbc"),
        ("lib_jdbc_chain", "jdbc"),
        ("lib_psycopg2", "psycopg2"),
        ("lib_psycopg2_cursor", "psycopg2"),
        ("lib_psycopg2_field", "psycopg2"),
        ("lib_spring_jdbc", "spring-jdbc"),
        ("lib_sqlite3", "sqlite3"),
    ];
    let want: Vec<(String, String)> = want
        .iter()
        .map(|(a, b)| (a.to_string(), b.to_string()))
        .collect();
    assert_eq!(got, want);
}

fn sql_sites(dir: &Path) -> Vec<(u64, String)> {
    let out = Command::cargo_bin("cgg")
        .unwrap()
        .arg(dir)
        .args([
            "--externals=sql",
            "--externals-format",
            "json",
            "--no-graph",
        ])
        .arg("-q")
        .output()
        .unwrap();
    let doc: Value = serde_json::from_slice(&out.stdout).unwrap();
    let mut out: Vec<(u64, String)> = doc["libraries"]
        .as_array()
        .unwrap()
        .iter()
        .flat_map(|l| l["sites"].as_array().unwrap())
        .map(|s| {
            (
                s["line"].as_u64().unwrap(),
                s["symbol"].as_str().unwrap().to_string(),
            )
        })
        .collect();
    out.sort();
    out
}

#[test]
fn two_heredocs_on_one_line_keep_their_own_text() {
    let tmp = TempDir::new().unwrap();
    fs::write(
        tmp.path().join("a.rb"),
        "require 'pg'\ndef run(conn)\n  conn.exec(<<~A); conn.exec(<<~B)\n    SELECT 1\n  A\n    \
         DELETE FROM t\n  B\nend\n",
    )
    .unwrap();
    assert_eq!(
        sql_sites(tmp.path()),
        [(3, "DELETE".to_string()), (3, "SELECT".to_string())]
    );
}

/// An edge drawn from the called name alone does not take a SQL site away;
/// a receiver naming the in-tree class does.
#[test]
fn a_guessed_edge_does_not_hide_a_sql_site() {
    let tmp = TempDir::new().unwrap();
    fs::write(
        tmp.path().join("Reports.groovy"),
        "import org.hibernate.SessionFactory\nclass Reports {\n  SessionFactory sessionFactory\n  \
         def dataService\n  def hidden(String q) {\n    \
         sessionFactory.currentSession.createNativeQuery(q)\n  }\n}\n",
    )
    .unwrap();
    fs::write(
        tmp.path().join("Wrapper.groovy"),
        "class Wrapper {\n  def createNativeQuery(String q) { return q }\n}\n",
    )
    .unwrap();
    fs::write(
        tmp.path().join("Calls.groovy"),
        "import java.sql.Connection\nclass Calls {\n  def dataService\n  def own() {\n    \
         dataService.executeQuery(\"SELECT 1\")\n  }\n}\n",
    )
    .unwrap();
    fs::write(
        tmp.path().join("DataService.groovy"),
        "class DataService {\n  def executeQuery(String q) { return q }\n}\n",
    )
    .unwrap();
    assert_eq!(sql_sites(tmp.path()), [(6, "<dynamic>".to_string())]);
}
