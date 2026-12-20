//! Statement groups of calls that send SQL (`cgg_core::stdlib::SqlGroup`):
//! the `sql-<group>` labels of the default graph, `sql-<group>:api` when
//! the API function's name supplied the group, and the `--externals`
//! site fields and `sql:<group>` filter.
//!
//! Fixture functions are named `g_<groups>_<n>`, the groups joined by
//! `_` in canonical order (`g_read_1`, `g_read_write_2`), `gi_<group>_<n>`
//! for an inferred group, and `g_none_<n>` for a labelled call with no
//! group.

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

const PY: &str = "import sqlite3\nimport psycopg2\nimport asyncpg\nimport pandas as pd\n\
def g_read_1(cur):\n    cur.execute(\"SELECT * FROM t\")\n\
def g_write_1(cur):\n    cur.execute(\"INSERT INTO t VALUES (?)\", (1,))\n\
def g_write_2(cur):\n    cur.execute(\"UPDATE t SET a = 1\")\n\
def g_write_3(cur):\n    cur.execute(\"DELETE FROM t\")\n\
def g_schema_1(cur):\n    cur.execute(\"CREATE TABLE t (a INT)\")\n\
def g_schema_2(cur):\n    cur.execute(\"DROP TABLE t\")\n\
def g_proc_1(cur):\n    cur.callproc(\"refresh\", [1])\n\
def g_proc_2(cur):\n    cur.execute(\"CALL refresh(1)\")\n\
def g_transaction_1(cur):\n    cur.execute(\"BEGIN\")\n\
def g_transaction_2(cur):\n    cur.execute(\"COMMIT\")\n\
def g_read_2(cur):\n    cur.execute(\"WITH x AS (SELECT 1) SELECT * FROM x\")\n\
def g_write_4(cur):\n    cur.execute(\"WITH x AS (SELECT 1) INSERT INTO t SELECT * FROM x\")\n\
def g_read_write_1(cur):\n    cur.execute(\"WITH d AS (DELETE FROM t RETURNING *) SELECT * FROM d\")\n\
def g_write_schema_1(cur):\n    cur.executescript('''\n    CREATE TABLE t (a INT);\n    INSERT INTO t VALUES (1);\n    ''')\n\
def g_read_write_2(cur):\n    cur.execute(\"SELECT 1\")\n    cur.execute(\"DELETE FROM t\")\n\
def g_none_1(cur):\n    cur.execute(\"PRAGMA journal_mode=WAL\")\n\
def g_none_2(cur, sql):\n    cur.execute(sql)\n\
def gi_write_1(cur, sql, rows):\n    cur.executemany(sql, rows)\n\
def g_write_5(cur, rows):\n    cur.executemany(\"INSERT INTO t VALUES (?)\", rows)\n\
def g_read_3(cur, rows):\n    cur.executemany(\"SELECT * FROM t WHERE a = ?\", rows)\n\
async def gi_read_1(conn, q):\n    return await conn.fetch(q)\n\
def gi_read_2(q, conn):\n    return pd.read_sql(q, conn)\n\
def g_write_6(cur, sql, rows):\n    cur.executemany(sql, rows)\n    cur.execute(\"UPDATE t SET a = 2\")\n\
def g_copy_write_1(cur):\n    cur.execute(\"COPY t FROM STDIN\")\n\
def g_copy_read_1(cur):\n    cur.execute(\"COPY (SELECT a FROM t) TO STDOUT\")\n";

const JS: &str = "import { PrismaClient } from '@prisma/client';\nimport knex from 'knex';\n\
async function g_read_10(prisma) { return prisma.$queryRaw`SELECT * FROM t WHERE id = ${1}`; }\n\
async function gi_read_10(prisma, q) { return prisma.$queryRawUnsafe(q); }\n\
async function gi_write_10(prisma, q) { return prisma.$executeRawUnsafe(q); }\n\
async function g_read_11(prisma) { return prisma.$executeRawUnsafe('SELECT 1'); }\n\
function gi_read_11(db) { return db('t').selectRaw('count(*) as n'); }\n\
function g_none_10(db) { return db('t').whereRaw('a = ?', [1]); }\n";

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

#[test]
fn labels_carry_statement_groups() {
    let tmp = TempDir::new().unwrap();
    write(tmp.path(), "app.py", PY);
    write(tmp.path(), "app.ts", JS);
    let attrs = attributes(&graph(tmp.path(), &[]));
    let mut errs = Vec::new();
    let mut seen = 0;
    for (name, got) in &attrs {
        let Some((want, inferred)) = wanted(name) else {
            continue;
        };
        seen += 1;
        let labels: Vec<&String> = got
            .iter()
            .filter(|a| {
                a.strip_prefix("sql-")
                    .map(|r| r.trim_end_matches(":api"))
                    .is_some_and(|g| GROUPS.contains(&g))
            })
            .collect();
        let expect: Vec<String> = want
            .iter()
            .map(|g| {
                if inferred {
                    format!("sql-{g}:api")
                } else {
                    format!("sql-{g}")
                }
            })
            .collect();
        let mut l: Vec<String> = labels.iter().map(|s| s.to_string()).collect();
        l.sort();
        let mut e = expect.clone();
        e.sort();
        if l != e || !got.iter().any(|a| a.starts_with("sql-call:")) {
            errs.push(format!("{name}: want {expect:?}, got {got:?}"));
        }
    }
    assert!(seen >= 30, "only {seen} fixtures found: {attrs:?}");
    assert!(errs.is_empty(), "wrong group labels:\n{}", errs.join("\n"));
}

/// The labels are identical at any `--jobs`. (That groups add no edge is
/// checked over the corpus: graph-ab, edges unchanged.)
#[test]
fn group_labels_are_deterministic() {
    let tmp = TempDir::new().unwrap();
    write(tmp.path(), "app.py", PY);
    write(tmp.path(), "app.ts", JS);
    let a = graph(tmp.path(), &["--jobs", "1"]);
    let b = graph(tmp.path(), &["--jobs", "4"]);
    assert_eq!(a["callables"], b["callables"]);
    assert_eq!(a["edges"], b["edges"]);
}

fn externals(dir: &Path, spec: &str) -> Value {
    serde_json::from_slice(&cgg(
        dir,
        &[
            &format!("--externals={spec}"),
            "--externals-format",
            "json",
            "--no-graph",
            "-q",
        ],
    ))
    .unwrap()
}

fn sql_sites(r: &Value) -> Vec<(String, Value)> {
    r["libraries"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|l| l["kind"] == "sql")
        .flat_map(|l| l["sites"].as_array().cloned().unwrap_or_default())
        .map(|s| {
            (
                s["caller_qualified_name"]
                    .as_str()
                    .unwrap_or("")
                    .to_string(),
                s["sql"].clone(),
            )
        })
        .collect()
}

#[test]
fn externals_sites_carry_groups_inferred_and_conflict() {
    let tmp = TempDir::new().unwrap();
    write(
        tmp.path(),
        "app.py",
        "import sqlite3\n\
         def reader(cur):\n    cur.execute(\"SELECT * FROM t\")\n\
         def bulk(cur, sql, rows):\n    cur.executemany(sql, rows)\n\
         def odd(cur, rows):\n    cur.executemany(\"SELECT * FROM t WHERE a = ?\", rows)\n\
         def setup(cur):\n    cur.execute(\"CREATE TABLE t (a INT)\")\n\
         def any_sql(cur, q):\n    cur.execute(q)\n",
    );
    let r = externals(tmp.path(), "sql");
    let by: BTreeMap<String, Value> = sql_sites(&r)
        .into_iter()
        .map(|(c, s)| (c.rsplit('.').next().unwrap_or(&c).to_string(), s))
        .collect();
    assert_eq!(by["reader"]["groups"], serde_json::json!(["read"]));
    assert!(by["reader"].get("groups_inferred").is_none());
    assert_eq!(by["bulk"]["groups"], serde_json::json!(["write"]));
    assert_eq!(by["bulk"]["groups_inferred"], true);
    assert_eq!(by["odd"]["groups"], serde_json::json!(["read"]));
    assert_eq!(by["odd"]["conflicting_api_group"], "write");
    assert_eq!(by["setup"]["groups"], serde_json::json!(["schema"]));
    assert!(by["any_sql"].get("groups").is_none(), "{:?}", by["any_sql"]);

    // `sql:<group>` keeps only those sites; the rest are withheld.
    let w = externals(tmp.path(), "sql:write,sql:schema");
    let mut callers: Vec<String> = sql_sites(&w)
        .into_iter()
        .map(|(c, _)| c.rsplit('.').next().unwrap_or(&c).to_string())
        .collect();
    callers.sort();
    assert_eq!(callers, vec!["bulk", "setup"]);
    assert_eq!(w["totals"]["withheld"]["sql"], 3);
    let t = &w["totals"];
    let by_kind: u64 = t["by_kind"]
        .as_object()
        .unwrap()
        .values()
        .map(|v| v.as_u64().unwrap())
        .sum();
    assert_eq!(by_kind, t["sites"].as_u64().unwrap());

    // The text report names the groups (stderr, with no `-o`).
    let out = Command::cargo_bin("cgg")
        .unwrap()
        .arg(tmp.path())
        .args(["--externals=sql", "--no-graph"])
        .output()
        .unwrap();
    let report = String::from_utf8_lossy(&out.stderr).into_owned();
    assert!(
        report.contains("groups   read ×2 · write ×1 (1 inferred) · schema ×1 · none ×1"),
        "{report}"
    );
}

#[test]
fn an_unknown_group_is_refused() {
    let tmp = TempDir::new().unwrap();
    write(tmp.path(), "a.py", "def f():\n    pass\n");
    let out = Command::cargo_bin("cgg")
        .unwrap()
        .arg(tmp.path())
        .args(["--externals=sql:writes", "--no-graph", "-q"])
        .output()
        .unwrap();
    assert!(!out.status.success());
    assert!(String::from_utf8_lossy(&out.stderr).contains("unknown SQL statement group"));
}
