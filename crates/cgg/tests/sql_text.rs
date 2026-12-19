//! Calls that send SQL to a database (`cgg_lang::sql_text`,
//! `cgg_core::stdlib::SQL_TEXT_APIS`).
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
        let attrs: Vec<String> = c["attributes"]
            .as_array()
            .map(|a| {
                a.iter()
                    .filter_map(|x| x.as_str().map(str::to_string))
                    .collect()
            })
            .unwrap_or_default();
        out.insert(name, attrs);
    }
    out
}

/// One file per library: `(path, library, source)`.
const PY_FILES: &[(&str, &str, &str)] = &[
    (
        "py/s3.py",
        "sqlite3",
        "import sqlite3\n\
         QUERY = \"SELECT * FROM users\"\n\
         def pos_1(conn):\n    conn.execute(\"SELECT 1\")\n\
         def pos_2(cur):\n    cur.executescript('''\n    CREATE TABLE t (a INT);\n    INSERT INTO t VALUES (1);\n    ''')\n\
         def pos_3(cur):\n    cur.execute(QUERY)\n\
         def pos_4(cur):\n    q = \"DELETE FROM t \" + \"WHERE a = 1\"\n    cur.execute(q)\n\
         def param_1(cur, name):\n    cur.execute(f\"SELECT * FROM t WHERE n = '{name}'\")\n\
         def param_2(cur, table):\n    cur.execute(\"SELECT * FROM %s\" % table)\n\
         def param_3(cur, sql):\n    cur.execute(sql)\n\
         def param_4(cur, where):\n    q = \"SELECT * FROM t\"\n    q += \" WHERE \" + where\n    cur.execute(q)\n\
         def dyn_1(cur):\n    cur.execute(\"SELECT * FROM t WHERE a = {}\".format(CONFIG.x))\n\
         def neg_1(cur):\n    cur.execute(\"hello world\")\n\
         def neg_2(cur):\n    cur.execute(\"Select a file to upload.\")\n\
         def neg_3(pool):\n    pool.submit(\"SELECT 1\")\n\
         def neg_4():\n    execute(\"SELECT 1\")\n",
    ),
    (
        "py/pg2.py",
        "psycopg2",
        "import psycopg2\nfrom psycopg2 import sql\n\
         def pos_10(cur):\n    cur.callproc(\"refresh_stats\", [1])\n\
         def pos_11(cur):\n    cur.execute(sql.SQL(\"SELECT {} FROM t\").format(sql.Identifier(\"a\")))\n\
         def pos_12(cur):\n    cur.executemany(\"INSERT INTO t VALUES (%s)\", rows)\n",
    ),
    (
        "py/pg3.py",
        "psycopg",
        "import psycopg\ndef pos_13(conn):\n    conn.execute(\"UPDATE t SET a = 1\")\n",
    ),
    (
        "py/my.py",
        "pymysql",
        "import pymysql\ndef pos_14(cur):\n    cur.execute(\"SELECT 1\")\n",
    ),
    (
        "py/mydb.py",
        "MySQLdb",
        "import MySQLdb\ndef pos_15(cur):\n    cur.execute(\"SELECT 1\")\n",
    ),
    (
        "py/myc.py",
        "mysql.connector",
        "import mysql.connector\ndef pos_16(cur):\n    cur.callproc(\"p\")\n",
    ),
    (
        "py/ora.py",
        "oracledb",
        "import oracledb\ndef pos_17(cur):\n    cur.callfunc(\"f\", int)\n",
    ),
    (
        "py/odbc.py",
        "pyodbc",
        "import pyodbc\ndef pos_18(cur):\n    cur.execute(\"{call p(?)}\", 1)\n",
    ),
    (
        "py/duck.py",
        "duckdb",
        "import duckdb\ndef pos_19(con):\n    con.sql(\"SELECT 42\")\n",
    ),
    (
        "py/apg.py",
        "asyncpg",
        "import asyncpg\nasync def pos_20(conn):\n    await conn.fetchrow(\"SELECT 1\")\n",
    ),
    (
        "py/aios.py",
        "aiosqlite",
        "import aiosqlite\nasync def pos_21(db):\n    await db.execute(\"SELECT 1\")\n",
    ),
    (
        "py/aiom.py",
        "aiomysql",
        "import aiomysql\nasync def pos_22(cur):\n    await cur.execute(\"SELECT 1\")\n",
    ),
    (
        "py/aiop.py",
        "aiopg",
        "import aiopg\nasync def pos_23(cur):\n    await cur.execute(\"SELECT 1\")\n",
    ),
    (
        "py/sa.py",
        "sqlalchemy",
        "from sqlalchemy import text, select\n\
         def pos_24(session):\n    session.execute(text(\"SELECT 1\"))\n\
         def pos_25(conn):\n    conn.exec_driver_sql(\"SELECT 1\")\n\
         def neg_20(session, User):\n    session.execute(select(User))\n\
         def neg_21(session, User):\n    session.query(User).filter(User.id == 1)\n\
         def neg_22(session, stmt):\n    session.execute(stmt)\n",
    ),
    (
        "py/dj.py",
        "django",
        "from django.db import connection, models\n\
         def pos_26():\n    with connection.cursor() as c:\n        c.execute(\"SELECT 1\")\n\
         def pos_27(Person):\n    Person.objects.raw(\"SELECT * FROM person\")\n\
         def neg_23(Person):\n    Person.objects.filter(name=\"x\")\n",
    ),
    (
        "py/pd.py",
        "pandas",
        "import pandas as pd\ndef pos_28(con):\n    pd.read_sql(\"SELECT 1\", con)\n",
    ),
    (
        "py/spark.py",
        "pyspark",
        "from pyspark.sql import SparkSession\ndef pos_29(spark):\n    spark.sql(\"SELECT 1\")\n",
    ),
    (
        "py/pw.py",
        "peewee",
        "import peewee\ndef pos_30(db):\n    db.execute_sql(\"SELECT 1\")\n",
    ),
    (
        "py/rec.py",
        "records",
        "import records\ndef pos_31(db):\n    db.query(\"SELECT 1\")\n",
    ),
    (
        "py/dbs.py",
        "databases",
        "from databases import Database\nasync def pos_32(database):\n    await database.fetch_all(query=\"SELECT 1\")\n",
    ),
    (
        "py/none.py",
        "",
        "def neg_30(cur):\n    cur.execute(\"SELECT 1\")\n",
    ),
];

const JS_FILES: &[(&str, &str, &str)] = &[
    (
        "js/pg.js",
        "pg",
        "const { Pool } = require('pg');\n\
         async function pos_50(pool) { await pool.query('SELECT 1'); }\n\
         async function pos_51(pool) { await pool.query({ text: 'SELECT now()' }); }\n\
         async function param_50(pool, id) { await pool.query(`SELECT * FROM t WHERE id = ${id}`); }\n\
         async function neg_50(router) { router.get('SELECT 1'); }\n\
         async function neg_51(pool) { pool.query({ name: 'x' }); }\n",
    ),
    (
        "js/pgp.js",
        "pg-promise",
        "import pgPromise from 'pg-promise';\nfunction pos_52(db) { return db.any('SELECT 1'); }\nfunction neg_52(xs) { return xs.any(fn); }\n",
    ),
    (
        "js/my.js",
        "mysql",
        "const mysql = require('mysql');\nfunction pos_53(c) { c.query({ sql: 'SELECT 1' }); }\n",
    ),
    (
        "js/my2.ts",
        "mysql2",
        "import mysql from 'mysql2/promise';\nexport async function pos_54(c: any) { await c.execute('SELECT 1'); }\n",
    ),
    (
        "js/bs3.ts",
        "better-sqlite3",
        "import Database from 'better-sqlite3';\nexport function pos_55(db: any) { return db.prepare('SELECT 1').all(); }\n",
    ),
    (
        "js/s3.js",
        "sqlite3",
        "const sqlite3 = require('sqlite3');\nfunction pos_56(db) { db.all('SELECT 1', cb); }\nfunction neg_56(m) { m.get(key); }\n",
    ),
    (
        "js/ns.mjs",
        "node:sqlite",
        "import { DatabaseSync } from 'node:sqlite';\nexport function pos_57(db) { db.exec('CREATE TABLE t (a)'); }\n",
    ),
    (
        "js/bun.ts",
        "bun:sqlite",
        "import { Database } from 'bun:sqlite';\nexport function pos_58(db: any) { db.query('SELECT 1').get(); }\n",
    ),
    (
        "js/libsql.ts",
        "@libsql/client",
        "import { createClient } from '@libsql/client';\nexport async function pos_59(c: any) { await c.execute({ sql: 'SELECT 1', args: [] }); }\n",
    ),
    (
        "js/knex.js",
        "knex",
        "const knex = require('knex');\nfunction pos_60(k) { return k('t').whereRaw('id = ?', [1]); }\nfunction pos_61(k) { return k.raw('SELECT 1'); }\n",
    ),
    (
        "js/seq.ts",
        "sequelize",
        "import { Sequelize } from 'sequelize';\nexport async function pos_62(s: any) { await s.query('SELECT 1'); }\n",
    ),
    (
        "js/typeorm.ts",
        "typeorm",
        "import { DataSource } from 'typeorm';\nexport async function pos_63(ds: any) { await ds.query('SELECT 1'); }\n",
    ),
    (
        "js/prisma.ts",
        "prisma",
        "import { prisma } from './db';\n\
         export async function pos_64() { return prisma.$queryRaw`SELECT * FROM t WHERE id = ${1}`; }\n\
         export async function param_64(q: string) { return prisma.$queryRawUnsafe(q); }\n",
    ),
    (
        "js/postgres.js",
        "postgres",
        "import postgres from 'postgres';\nconst sql = postgres();\nexport async function pos_65(id) { return sql`SELECT * FROM t WHERE id = ${id}`; }\n",
    ),
    (
        "js/drizzle.ts",
        "drizzle-orm",
        "import { sql } from 'drizzle-orm';\nexport function pos_66(x: any) { return sql`lower(${x})`; }\n",
    ),
    (
        "js/kysely.ts",
        "kysely",
        "import { sql } from 'kysely';\nexport function pos_67() { return sql`SELECT 1`; }\n",
    ),
    (
        "js/slonik.ts",
        "slonik",
        "import { sql } from 'slonik';\nexport function pos_68() { return sql`SELECT 1`; }\n",
    ),
    (
        "js/vercel.ts",
        "@vercel/postgres",
        "import { sql } from '@vercel/postgres';\nexport async function pos_69() { return sql`SELECT 1`; }\n",
    ),
    (
        "js/neon.ts",
        "@neondatabase/serverless",
        "import { neon } from '@neondatabase/serverless';\nconst sql = neon('x');\nexport async function pos_70() { return sql`SELECT 1`; }\n",
    ),
    (
        "js/mssql.js",
        "mssql",
        "const sql = require('mssql');\nasync function pos_71(request) { await request.execute('usp_refresh'); }\nasync function pos_72(request) { await request.query('SELECT 1'); }\n",
    ),
    (
        "js/duck.js",
        "duckdb",
        "const duckdb = require('duckdb');\nfunction pos_73(db) { db.all('SELECT 42', cb); }\n",
    ),
    (
        "js/none.js",
        "",
        "function neg_70(pool) { pool.query('SELECT 1'); }\nconst x = sql`SELECT 1`;\n",
    ),
];

#[test]
fn every_row_labels_its_calls_and_nothing_else() {
    let tmp = TempDir::new().unwrap();
    for (path, _, src) in PY_FILES.iter().chain(JS_FILES) {
        write(tmp.path(), path, src);
    }
    let attrs = attributes(&graph(tmp.path(), &[]));
    let mut errs = Vec::new();
    for (path, lib, src) in PY_FILES.iter().chain(JS_FILES) {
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

/// A host call naming a procedure the tree defines in a `.sql` file
/// reaches it, `Via::Ffi("host-sql")`; a builtin reaches nothing.
#[test]
fn host_sql_reaches_in_tree_procedures() {
    let tmp = TempDir::new().unwrap();
    write(
        tmp.path(),
        "db/procs.sql",
        "CREATE PROCEDURE refresh_stats(IN x INT)\nBEGIN\n  SELECT 1;\nEND\n@\n\
         CREATE FUNCTION score(a INT) RETURNS INT\nBEGIN\n  RETURN a;\nEND\n@\n\
         CREATE PROCEDURE usp_refresh()\nBEGIN\n  SELECT 1;\nEND\n@\n",
    );
    write(
        tmp.path(),
        "app.py",
        "import psycopg2\n\
         def run(cur):\n    cur.callproc(\"refresh_stats\", [1])\n\
         def rank(cur):\n    cur.execute(\"SELECT score(a), count(*) FROM t\")\n\
         def call(cur):\n    cur.execute(\"CALL REFRESH_STATS(2)\")\n",
    );
    write(
        tmp.path(),
        "app.js",
        "const sql = require('mssql');\nasync function go(request) { await request.execute('usp_refresh'); }\n",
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
    let mut edges: Vec<(String, String, String)> = g["edges"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|e| e["via"]["family"] == "host-sql")
        .map(|e| {
            (
                names[e["src"].as_str().unwrap()].clone(),
                names[e["dst"].as_str().unwrap()].clone(),
                e["confidence"].as_str().unwrap().to_string(),
            )
        })
        .collect();
    edges.sort();
    let want = vec![
        ("app.call", "refresh_stats", "high"),
        ("app.rank", "score", "high"),
        ("app.run", "refresh_stats", "high"),
        ("go", "usp_refresh", "high"),
    ];
    let got: Vec<(&str, &str, &str)> = edges
        .iter()
        .map(|(a, b, c)| (a.as_str(), b.as_str(), c.as_str()))
        .collect();
    assert_eq!(got, want);
}

/// `--externals`: a labelled call is one `sql` site of its library, named
/// by its verb, carrying the statement; nothing is counted twice.
#[test]
fn externals_report_sql_sites() {
    let tmp = TempDir::new().unwrap();
    write(
        tmp.path(),
        "app.py",
        "import sqlite3\n\
         def run(name):\n    conn = sqlite3.connect('x.db')\n    cur = conn.cursor()\n\
         \x20   cur.execute(\"SELECT id FROM t WHERE n = ?\", (name,))\n\
         \x20   cur.execute(\"CALL p(1)\")\n    cur.execute(name)\n",
    );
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
    let sql = r["libraries"]
        .as_array()
        .unwrap()
        .iter()
        .find(|l| l["kind"] == "sql" && l["name"] == "sqlite3")
        .expect("a sql library");
    let sites: Vec<(String, Value)> = sql["sites"]
        .as_array()
        .unwrap()
        .iter()
        .map(|s| (s["symbol"].as_str().unwrap().to_string(), s["sql"].clone()))
        .collect();
    assert_eq!(sites.len(), 3, "{sites:?}");
    assert_eq!(sites[0].0, "SELECT");
    assert_eq!(sites[1].0, "CALL");
    assert_eq!(sites[1].1["procedures"][0], "p");
    assert_eq!(sites[2].0, "<dynamic>");
    assert_eq!(sites[2].1["dynamic"], true);
    assert_eq!(sites[2].1["parameter"], true);
    // The execute sites are no longer stdlib sites too.
    let std_execute = r["libraries"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|l| l["kind"] == "stdlib")
        .flat_map(|l| l["sites"].as_array().cloned().unwrap_or_default())
        .filter(|s| s["symbol"].as_str().unwrap_or("").ends_with("execute"))
        .count();
    assert_eq!(std_execute, 0);
    let t = &r["totals"];
    let by_kind: u64 = t["by_kind"]
        .as_object()
        .unwrap()
        .values()
        .map(|v| v.as_u64().unwrap())
        .sum();
    assert_eq!(by_kind, t["sites"].as_u64().unwrap());
    // The exit nodes in the graph.
    let g = graph(tmp.path(), &["--externals=all"]);
    let qns: Vec<String> = callables(&g)
        .iter()
        .filter_map(|c| c["qualified_name"].as_str().map(str::to_string))
        .collect();
    assert!(qns.iter().any(|q| q == "<sql>::sqlite3::SELECT"), "{qns:?}");
    assert!(
        qns.iter().any(|q| q == "<sql>::sqlite3::<dynamic>"),
        "{qns:?}"
    );
}

/// Labels are part of the default graph and identical at any `--jobs`.
#[test]
fn labels_are_deterministic() {
    let tmp = TempDir::new().unwrap();
    for (path, _, src) in PY_FILES.iter().chain(JS_FILES) {
        write(tmp.path(), path, src);
    }
    let a = graph(tmp.path(), &["--jobs", "1"]);
    let b = graph(tmp.path(), &["--jobs", "4"]);
    assert_eq!(a["callables"], b["callables"]);
    assert_eq!(a["edges"], b["edges"]);
}

/// Every registered plugin has SQL rows, or is listed as not applicable
/// or as pending a later wave — never both.
#[test]
fn every_registered_language_has_rows_or_a_reason() {
    use cgg_core::stdlib::{SQL_NA, SQL_PENDING, SQL_TEXT_APIS};
    let reg = cgg_lang::PluginRegistry::with_v1_plugins();
    let has_rows = |id: &str| SQL_TEXT_APIS.iter().any(|a| a.languages.contains(&id));
    let na = |id: &str| SQL_NA.iter().any(|(l, _)| *l == id);
    let pending = |id: &str| SQL_PENDING.contains(&id);
    let mut errs = Vec::new();
    for p in reg.all() {
        let id = p.id();
        let n = [has_rows(id), na(id), pending(id)]
            .iter()
            .filter(|x| **x)
            .count();
        if n != 1 {
            errs.push(format!(
                "{id}: rows={} na={} pending={}",
                has_rows(id),
                na(id),
                pending(id)
            ));
        }
    }
    for id in SQL_NA
        .iter()
        .map(|(l, _)| *l)
        .chain(SQL_PENDING.iter().copied())
    {
        if !reg.all().iter().any(|p| p.id() == id) {
            errs.push(format!("{id}: not a registered plugin"));
        }
    }
    assert!(errs.is_empty(), "{}", errs.join("\n"));
}
