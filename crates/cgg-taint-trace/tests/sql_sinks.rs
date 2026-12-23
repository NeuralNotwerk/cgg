//! `sql` sinks: the SQL text argument of the calls cgg labels as sending
//! SQL (`cgg_lang::sql_text`), by statement group. Bound parameters are
//! never a sink. Each fixture line that must be a finding ends in a
//! `hit` comment naming its groups (`hit:write`), and lines that must not
//! in `clean`.

use std::collections::BTreeSet;
use std::fs;
use std::path::Path;

use cgg_taint_trace::{GraphSource, RulesSource, TaintReport, TraceOptions};
use tempfile::TempDir;

const PYTHON: &str = r#"import sqlite3
from psycopg2 import sql
from sqlalchemy import select, text
from flask import request


def lite(conn):
    q = request.args.get("q")
    cur = conn.cursor()
    cur.execute(f"SELECT * FROM t WHERE name = '{q}'")  # hit:read
    cur.execute("SELECT * FROM t WHERE name = ?", (q,))  # clean
    cur.execute("DELETE FROM t WHERE id = " + q)  # hit:write
    cur.executemany(q, [(1,), (2,)])  # hit:write:inferred
    cur.executemany("INSERT INTO t VALUES (?)", [(q,)])  # clean
    cur.execute(q)  # hit:none
    cur.execute(sql="PRAGMA x", parameters=(q,))  # clean


def schema(conn):
    name = request.args.get("name")
    cur = conn.cursor()
    cur.execute("CREATE TABLE %s (id int)" % name)  # hit:schema
    cur.execute(sql.SQL("SELECT * FROM {}").format(sql.Identifier(name)))  # clean


def alchemy(engine):
    who = request.args.get("who")
    with engine.connect() as c:
        c.execute(text(f"SELECT * FROM t WHERE who = '{who}'"))  # hit:read
        c.execute(text("SELECT * FROM t WHERE who = :w"), {"w": who})  # clean
        stmt = select(T).where(T.who == who)
        c.execute(stmt)  # clean
        stmt = stmt.limit(10)
        c.execute(stmt)  # clean


def helper(cur, cond):
    cur.execute("UPDATE t SET a = 1 WHERE " + cond)  # hit:write


def caller(cur):
    helper(cur, request.args.get("c"))  # reaches the sink in helper
"#;

/// No SQL library imported: `execute` is not a SQL call.
const PYTHON_UNRELATED: &str = r#"from flask import request


def run(engine):
    engine.execute("SELECT 1 WHERE x = " + request.args.get("x"))  # clean
"#;

const JAVASCRIPT: &str = r#"const { Pool } = require("pg");
const mysql = require("mysql2");
const Database = require("better-sqlite3");
const knex = require("knex")({ client: "pg" });
const { PrismaClient } = require("@prisma/client");
const { Sequelize } = require("sequelize");

const pool = new Pool();
const conn = mysql.createConnection({});
const db = new Database("x.db");
const prisma = new PrismaClient();
const sequelize = new Sequelize("sqlite::memory:");

function pgHandler(req) {
  const id = req.query.id;
  pool.query("SELECT * FROM t WHERE id = " + id); // hit:read
  pool.query("SELECT * FROM t WHERE id = $1", [id]); // clean
  pool.query({ text: `DELETE FROM t WHERE id = ${id}`, values: [] }); // hit:write
  pool.query({ text: "DELETE FROM t WHERE id = $1", values: [id] }); // clean
}

function mysqlHandler(req) {
  const n = req.query.n;
  conn.query(`UPDATE t SET n = '${n}'`); // hit:write
  conn.execute("UPDATE t SET n = ?", [n]); // clean
}

function sqliteHandler(req) {
  const n = req.query.n;
  db.prepare("SELECT * FROM t WHERE n = '" + n + "'").all(); // hit:read
  db.prepare("SELECT * FROM t WHERE n = ?").all(n); // clean
}

function knexHandler(req) {
  const n = req.query.n;
  knex.raw("SELECT * FROM t WHERE n = '" + n + "'"); // hit:read
  knex.raw("SELECT * FROM t WHERE n = ?", [n]); // clean
}

async function prismaHandler(req) {
  const n = req.query.n;
  await prisma.$queryRaw`SELECT * FROM t WHERE n = ${n}`; // clean
  await prisma.$queryRawUnsafe("SELECT * FROM t WHERE n = '" + n + "'"); // hit:read
  await prisma.$executeRawUnsafe("DELETE FROM t WHERE n = $1", n); // clean
  await prisma.$executeRawUnsafe(n); // hit:none
}

function sequelizeHandler(req) {
  const n = req.query.n;
  sequelize.query(`DROP TABLE ${n}`); // hit:schema
  sequelize.query("SELECT * FROM t WHERE n = :n", { replacements: { n } }); // clean
}

module.exports = { pgHandler, mysqlHandler, sqliteHandler, knexHandler, prismaHandler, sequelizeHandler };
"#;

fn trace(
    dir: &Path,
    sources: &[&str],
    sinks: &[&str],
    rules: Option<&str>,
) -> anyhow::Result<TaintReport> {
    let graph = cgg::analyze(&cgg::RunOptions {
        jobs: 1,
        ..cgg::RunOptions::new(vec![dir.to_path_buf()])
    })
    .expect("cgg analysis")
    .graph;
    cgg_taint_trace::trace(&TraceOptions {
        root: dir.to_path_buf(),
        sources: sources.iter().map(|s| s.to_string()).collect(),
        sinks: sinks.iter().map(|s| s.to_string()).collect(),
        rules: rules.map(|r| RulesSource::Json(r.to_string())),
        ..TraceOptions::new(GraphSource::Graph(Box::new(graph)))
    })
    .map(|o| o.report)
}

fn tree(files: &[(&str, &str)]) -> TempDir {
    let dir = TempDir::new().unwrap();
    for (name, body) in files {
        fs::write(dir.path().join(name), body).unwrap();
    }
    dir
}

/// The lines of `body` whose marker comment passes `keep`.
fn marked(body: &str, keep: impl Fn(&str) -> bool) -> BTreeSet<u32> {
    body.lines()
        .enumerate()
        .filter_map(|(i, line)| {
            let marker = line.rsplit(['#', '/']).next()?.trim();
            (marker.starts_with("hit:") && keep(marker)).then_some(i as u32 + 1)
        })
        .collect()
}

/// The lines of the trace's sink steps, per finding, in the file named
/// `path` (the graph's paths are absolute here).
fn sink_lines(report: &TaintReport, path: &str) -> BTreeSet<u32> {
    report
        .findings
        .iter()
        .filter_map(|f| f.trace.iter().rev().find(|s| s.kind == "sink"))
        .filter(|s| s.path.ends_with(path))
        .map(|s| s.line)
        .collect()
}

fn groups_of(marker: &str) -> Vec<&str> {
    marker
        .split(':')
        .skip(1)
        .filter(|g| *g != "inferred")
        .collect()
}

#[test]
fn python_sql_text_is_a_sink_and_bound_parameters_are_not() {
    let dir = tree(&[("app.py", PYTHON), ("other.py", PYTHON_UNRELATED)]);
    let report = trace(dir.path(), &[r"request\.args\.get$"], &["sql"], None).unwrap();
    assert_eq!(sink_lines(&report, "app.py"), marked(PYTHON, |_| true));
    assert!(sink_lines(&report, "other.py").is_empty());
    for finding in &report.findings {
        let sql = finding.sql.as_ref().expect("a sql finding names its call");
        assert_eq!(finding.sink, "sql");
        let line = finding
            .trace
            .iter()
            .rev()
            .find(|s| s.kind == "sink")
            .unwrap()
            .line;
        let marker = PYTHON.lines().nth(line as usize - 1).unwrap();
        let marker = marker.rsplit('#').next().unwrap().trim();
        let want: Vec<&str> = groups_of(marker)
            .into_iter()
            .filter(|g| *g != "none")
            .collect();
        assert_eq!(sql.groups, want, "line {line}");
        assert_eq!(
            sql.groups_inferred,
            marker.ends_with(":inferred"),
            "line {line}"
        );
    }
}

#[test]
fn javascript_sql_text_is_a_sink_and_bound_parameters_are_not() {
    let dir = tree(&[("app.js", JAVASCRIPT)]);
    let report = trace(dir.path(), &["public:Handler$@*"], &["sql"], None).unwrap();
    assert_eq!(sink_lines(&report, "app.js"), marked(JAVASCRIPT, |_| true));
    let libraries: BTreeSet<&str> = report
        .findings
        .iter()
        .filter_map(|f| f.sql.as_ref())
        .map(|s| s.library.as_str())
        .collect();
    for library in ["better-sqlite3", "knex", "prisma"] {
        assert!(libraries.contains(library), "{library} in {libraries:?}");
    }
}

#[test]
fn group_filters_select_sites_by_statement_group() {
    let dir = tree(&[("app.py", PYTHON), ("app.js", JAVASCRIPT)]);
    let sources = [r"request\.args\.get$", "public:Handler$@*"];
    for (sink, groups) in [
        ("sql:write,schema", &["write", "schema"][..]),
        ("sql:read", &["read"][..]),
        ("sql:schema", &["schema"][..]),
        ("sql:none", &["none"][..]),
        ("sql:write,sql:none", &["write", "none"][..]),
    ] {
        let report = trace(dir.path(), &sources, &[sink], None).unwrap();
        let keep = |m: &str| groups_of(m).iter().any(|g| groups.contains(g));
        assert_eq!(
            sink_lines(&report, "app.py"),
            marked(PYTHON, keep),
            "{sink}"
        );
        assert_eq!(
            sink_lines(&report, "app.js"),
            marked(JAVASCRIPT, keep),
            "{sink}"
        );
    }
}

#[test]
fn rules_file_selects_sql_sinks() {
    let dir = tree(&[("app.py", PYTHON)]);
    let rules = r#"{"rules": [{"id": "ddl", "sources": ["request\\.args\\.get$"],
                               "sinks": ["sql:schema"]}]}"#;
    let report = trace(dir.path(), &[], &[], Some(rules)).unwrap();
    let keep = |m: &str| groups_of(m).contains(&"schema");
    assert_eq!(sink_lines(&report, "app.py"), marked(PYTHON, keep));
    assert!(report.findings.iter().all(|f| f.rule == "ddl"));
}

#[test]
fn malformed_sql_sinks_are_errors() {
    let dir = tree(&[("app.py", PYTHON)]);
    for bad in ["sql:writes", "sql:", "sql:write,"] {
        let err = trace(dir.path(), &[r"request\.args\.get$"], &[bad], None).unwrap_err();
        assert!(
            format!("{err:#}").contains("invalid SQL sink"),
            "{bad}: {err:#}"
        );
    }
    let model = r#"{"rules": [{"id": "r", "sources": ["s$"], "sinks": ["k$"]}],
                    "models": [{"kind": "tito", "selector": "sql", "to": "return",
                                "provenance": "x"}]}"#;
    let err = trace(dir.path(), &[], &[], Some(model)).unwrap_err();
    assert!(format!("{err:#}").contains("SQL sink set"), "{err:#}");
}

#[test]
fn other_sinks_carry_no_sql_field() {
    let dir = tree(&[("app.py", PYTHON)]);
    let report = trace(
        dir.path(),
        &[r"request\.args\.get$"],
        &[r"execute$@#0"],
        None,
    )
    .unwrap();
    assert!(!report.findings.is_empty());
    let json = serde_json::to_string(&report).unwrap();
    assert!(!json.contains("\"sql\""), "{json}");
}

#[test]
fn sql_sent_inside_a_driver_callback_is_a_sink() {
    let app = r#"const mysql = require("mysql");
const pool = mysql.createPool({});
function callback(q) {
  pool.getConnection((err, connection) => {
    connection.query("SELECT * FROM t WHERE a = " + q);
  });
}
function promised(q) {
  return new Promise((resolve, reject) => {
    pool.getConnection(function (err, connection) {
      connection.query("SELECT * FROM t WHERE a = " + q, (e, rows) => resolve(rows));
    });
  });
}
function bound(q) {
  return new Promise((resolve, reject) => {
    pool.getConnection((err, connection) => {
      connection.query("SELECT * FROM t WHERE a = ?", [q], (e, rows) => resolve(rows));
    });
  });
}
callback(input());
promised(input());
bound(input());
"#;
    for name in ["app.js", "app.ts"] {
        let dir = tree(&[(name, app)]);
        let report = trace(dir.path(), &["^input$"], &["sql"], None).unwrap();
        let sinks: Vec<u32> = report
            .findings
            .iter()
            .map(|finding| finding.trace.last().unwrap().line)
            .collect();
        assert_eq!(sinks, [5, 11], "{name}: {:#?}", report.findings);
    }
}
