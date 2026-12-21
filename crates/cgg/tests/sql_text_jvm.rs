//! Calls that send SQL to a database from Java, Kotlin, Scala and Groovy
//! (`cgg_lang::sql_text::jvm`, the JVM rows of
//! `cgg_core::stdlib::SQL_TEXT_APIS`).
//!
//! Every fixture function is named for what it must get: `pos_<n>` the
//! attribute `sql-call:<library>` and no `dynamic-sql`, `dyn_<n>` that
//! plus `dynamic-sql`, `param_<n>` that plus `dynamic-sql:parameter`,
//! `neg_<n>` no `sql-call:` attribute at all.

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

/// One file per library: `(path, library, source)`.
const JVM_FILES: &[(&str, &str, &str)] = &[
    (
        "java/Jdbc.java",
        "jdbc",
        r#"import java.sql.*;
class Jdbc {
  static final String FIND = "SELECT * FROM users WHERE id = ?";
  void pos_1(Connection c) throws Exception { c.prepareStatement(FIND); }
  void pos_2(Statement st) throws Exception { st.execute("""
      UPDATE t SET a = 1
      """); }
  void pos_3(Connection c) throws Exception { c.prepareCall("{call refresh_stats(?)}"); }
  void pos_4(Statement st) throws Exception { String q = "DELETE FROM t " + "WHERE a = 1"; st.executeUpdate(q); }
  void pos_5(Connection c) throws Exception { c.prepareStatement(Queries.FIND_ALL); }
  void param_1(Statement st, String w) throws Exception {
    String q = "SELECT a FROM t WHERE " + w;
    q += " AND b = 1";
    st.executeQuery(q);
  }
  void param_2(Statement stmt, String t) throws Exception { stmt.execute(String.format("DELETE FROM %s", t)); }
  void param_3(Connection c, String sql) throws Exception { c.prepareStatement(sql); }
  void dyn_1(Statement st) throws Exception { StringBuilder sb = new StringBuilder("SELECT 1"); st.executeQuery(sb.toString()); }
  void param_4(Statement st, StringBuilder sb) throws Exception { st.executeQuery(sb.toString()); }
  void pos_6(Statement st) throws Exception { Runnable r = () -> st.execute(FIND); }
  void neg_1(Statement st) throws Exception { st.execute("hello world"); }
  void neg_2(Executor e, Metrics m) throws Exception { e.executeQuery(m, 1, 2); }
  void pos_7(Connection c) throws Exception {
    PreparedStatement ps = c.prepareStatement("SELECT a FROM t WHERE id = ?");
    ps.setInt(1, 3);
    ps.executeQuery();
    ps.execute();
    ps.addBatch();
  }
  void neg_2(java.util.concurrent.Executor ex, Runnable r) { ex.execute(r); }
  void neg_3(Statement st) throws Exception { st.execute("Select a file to upload."); }
}
"#,
    ),
    (
        "java/SpringJdbc.java",
        "spring-jdbc",
        r#"import org.springframework.jdbc.core.JdbcTemplate;
import java.sql.ResultSet;
class SpringJdbc {
  JdbcTemplate jdbcTemplate;
  void pos_10() { jdbcTemplate.queryForList("SELECT id FROM t"); }
  void param_10(String sql) { jdbcTemplate.update(sql); }
  void pos_11() { jdbcTemplate.execute("CREATE TABLE t (a INT)"); }
  void pos_12(SimpleJdbcCall call) { call.withProcedureName("refresh_stats"); }
  void pos_13(JdbcClient jdbc) { jdbc.sql("SELECT 1").query(); }
  void neg_10(Repo repo, Object o) { repo.update(o); }
  void neg_11(PreparedStatementCreator psc) { jdbcTemplate.query(psc, rs -> {}); }
  void neg_12() { PreparedStatementCreator p = null; jdbcTemplate.update(p); }
}
"#,
    ),
    (
        "java/Repo.java",
        "spring-data-jpa",
        r#"import org.springframework.data.jpa.repository.Query;
import org.springframework.data.jpa.repository.query.Procedure;
interface Repo {
  @Query(value = "SELECT * FROM users WHERE name = ?1", nativeQuery = true)
  List<User> pos_20(String name);
  @Query("SELECT u FROM User u WHERE u.name = ?1")
  List<User> neg_20(String name);
  @Procedure("refresh_stats")
  void pos_21();
  @Procedure(name = "User.plus1")
  Integer neg_21(Integer x);
}
"#,
    ),
    (
        "java/Entity.java",
        "jpa",
        r#"import jakarta.persistence.EntityManager;
class Entity {
  EntityManager em;
  void pos_22() { em.createNativeQuery("SELECT 1"); }
  void param_22(String q) { em.createNativeQuery(q); }
  void pos_23() { em.createStoredProcedureQuery("refresh_stats"); }
  void neg_22() { em.createQuery("SELECT u FROM User u"); }
}
"#,
    ),
    (
        "java/Mapper.java",
        "mybatis",
        r#"import org.apache.ibatis.annotations.Select;
import org.apache.ibatis.annotations.Update;
public interface Mapper {
  @Select("SELECT * FROM t WHERE id = #{id}")
  T pos_30(long id);
  @Select({"SELECT *", "FROM t"})
  List<T> pos_31();
  @Update(Sql.UPDATE_ALL)
  int pos_32();
  T neg_30(long id);
}
"#,
    ),
    (
        "java/Dao.java",
        "jdbi",
        r#"import org.jdbi.v3.sqlobject.statement.SqlQuery;
import org.jdbi.v3.core.Handle;
public interface Dao {
  @SqlQuery("SELECT * FROM datasets WHERE uuid = :uuid")
  Dataset pos_40(UUID uuid);
  default void pos_41(Handle h) { h.createUpdate("DELETE FROM t").execute(); }
}
"#,
    ),
    (
        "java/Jooq.java",
        "jooq",
        r#"import org.jooq.DSLContext;
import org.jooq.impl.DSL;
class Jooq {
  DSLContext ctx;
  void pos_50() { ctx.execute("SET TIME ZONE LOCAL"); }
  Object pos_51() { return DSL.field("DATE_TRUNC('MONTH', {0})", Date.class, x); }
  void neg_50(Select<?> q) { ctx.fetch(q); }
  void neg_51(Record r) { r.field("name"); }
  Object neg_52() { return DSL.table("schema.users"); }
  Object pos_52() { return DSL.condition("TRUE"); }
  Object pos_53() { return DSL.field("count(*)"); }
}
"#,
    ),
    (
        "java/Droid.java",
        "android-sqlite",
        r#"import android.database.sqlite.SQLiteDatabase;
class Droid {
  void pos_60(SQLiteDatabase db) { db.execSQL("CREATE TABLE t (a INTEGER)"); }
  void pos_61(SQLiteDatabase db) { db.rawQuery("SELECT * FROM " + T.TABLE, null); }
  void neg_60(SQLiteDatabase db) { db.query("t", null, null, null, null, null, null); }
}
"#,
    ),
    (
        "kotlin/RoomDao.kt",
        "room",
        r#"import androidx.room.Dao
import androidx.room.Query
import androidx.room.Insert
@Dao
interface RoomDao {
  @Query("SELECT * FROM t WHERE a = :a")
  fun pos_70(a: Int): List<T>
  @Insert
  fun neg_70(t: T)
}
"#,
    ),
    (
        "kotlin/Jdbc.kt",
        "jdbc",
        r#"import java.sql.Connection
const val ALL = "SELECT * FROM t"
class KJdbc {
  fun pos_71(c: Connection) { c.prepareStatement(ALL) }
  fun pos_72(c: Connection) {
    val q = """
        SELECT a
        FROM t
    """.trimIndent()
    c.prepareStatement(q)
  }
  fun param_71(c: Connection, w: String) { c.prepareStatement("SELECT * FROM t WHERE a = $w") }
  fun param_72(c: Connection, w: String) {
    var q = "SELECT * FROM t"
    q += " WHERE " + w
    c.createStatement().executeQuery(q)
  }
  fun neg_71(c: Connection) { c.createStatement().execute("hello") }
}
"#,
    ),
    (
        "kotlin/Exposed.kt",
        "exposed",
        r#"import org.jetbrains.exposed.sql.transactions.transaction
fun pos_73() { transaction { exec("SELECT COUNT(*) FROM t") { rs -> rs.next() } } }
fun param_73(name: String) { transaction { exec("SELECT * FROM \"$name\"") } }
"#,
    ),
    (
        "scala/Doobie.scala",
        "doobie",
        r#"import doobie._
import doobie.implicits._
object Doobie {
  def pos_80(id: Int) = sql"SELECT * FROM t WHERE id = $id".query[Int]
  def pos_81(x: String) = fr"WHERE a = $x"
  def neg_80(x: String) = s"hello $x"
}
"#,
    ),
    (
        "scala/Slick.scala",
        "slick",
        r#"import slick.jdbc.PostgresProfile.api._
object Slick {
  def pos_82() = sqlu"DELETE FROM t"
  def param_82(table: String) = sql"SELECT * FROM #$table".as[Int]
}
"#,
    ),
    (
        "scala/Anorm.scala",
        "anorm",
        r#"import anorm._
object Anorm {
  def pos_83() = SQL("SELECT 1").as(x)
}
"#,
    ),
    (
        "scala/Jdbc.scala",
        "jdbc",
        r#"import java.sql.Connection
object SJdbc {
  def param_84(c: Connection, w: String) = {
    val q = s"SELECT * FROM t WHERE $w"
    c.prepareStatement(q)
  }
  def pos_85(c: Connection) = c.prepareStatement("""SELECT a
     |FROM t""".stripMargin)
  // Infix, without parentheses: `c prepareStatement "…"`.
  def pos_87(c: Connection) = c prepareStatement "DELETE FROM t"
  def param_85(c: Connection, w: String) = c prepareStatement ("SELECT * FROM t WHERE " + w)
  def neg_85(c: Connection) = c prepareStatement "hello there"
  def neg_86(c: Connection) = c + "SELECT 1"
}
"#,
    ),
    (
        "scala/Spark.scala",
        "spark",
        r#"import org.apache.spark.sql.SparkSession
object Spark {
  def pos_86(spark: SparkSession) = spark.sql("SELECT 1")
  def pos_88(spark: SparkSession) = spark sql "SELECT 1"
}
"#,
    ),
    (
        "groovy/Gsql.groovy",
        "groovy.sql",
        r#"import groovy.sql.Sql
import java.sql.Connection
class Gsql {
  def pos_90(Sql sql, String w) { sql.rows("SELECT * FROM t WHERE a = ${w}") }
  def pos_91(Sql sql) { sql.eachRow('SELECT 1') { r -> println r } }
  def pos_92(Sql sql) { sql.call("{call refresh_stats(?)}", [1]) }
  def param_90(Sql sql, String w) {
    def q = "SELECT * FROM t WHERE " + w
    sql.execute(q)
  }
  def neg_90() { "ls -l".execute() }
  def neg_91() { Book.executeQuery("select b from Book b") }
  def pos_93(Sql sql) { Map p = [a: 1]; sql.rows(p, "SELECT * FROM t WHERE a = :a") }
  def param_91(Sql sql, String w) { Map p = [a: 1]; sql.executeUpdate(p, "DELETE FROM t WHERE b = " + w) }
  def neg_92() { Book.executeUpdate("delete from Book") }
  // Command expressions: the same calls without parentheses.
  def pos_94(Sql sql) { sql.execute "INSERT INTO t VALUES (1)" }
  def pos_95(Sql sql) { sql.eachRow "SELECT * FROM t", { r -> println r } }
  def pos_96(Sql sql, String w) { sql.rows "SELECT * FROM t WHERE a = ${w}" }
  def pos_97(Sql sql) { sql?.firstRow 'SELECT 1' }
  def param_92(Sql sql, String w) { sql.executeUpdate "DELETE FROM t WHERE b = " + w }
  def neg_93() { Book.executeQuery "select b from Book b" }
  def neg_94(Sql sql) { sql.execute "hello there" }
  def neg_95() { println "SELECT 1" }
}
"#,
    ),
    (
        "java/None.java",
        "",
        r#"class None {
  void neg_99(Statement st) throws Exception { st.executeQuery("SELECT 1"); }
}
"#,
    ),
];

#[test]
fn every_jvm_row_labels_its_calls_and_nothing_else() {
    let tmp = TempDir::new().unwrap();
    for (path, _, src) in JVM_FILES {
        write(tmp.path(), path, src);
    }
    let attrs = attributes(&graph(tmp.path(), &[]));
    let mut errs = Vec::new();
    for (path, lib, src) in JVM_FILES {
        let names = src
            .split(|c: char| !(c.is_alphanumeric() || c == '_'))
            .filter(|w| {
                ["pos_", "dyn_", "param_", "neg_"]
                    .iter()
                    .any(|p| w.starts_with(p))
            });
        for name in names {
            let got = attrs.get(name).cloned().unwrap_or_default();
            let labels: Vec<&String> =
                got.iter().filter(|a| a.starts_with("sql-call:")).collect();
            let dynamic = got.iter().any(|a| a == "dynamic-sql");
            let param = got.iter().any(|a| a == "dynamic-sql:parameter");
            let want_label = format!("sql-call:{lib}");
            let ok = if name.starts_with("neg_") {
                labels.is_empty()
            } else {
                let label_ok = labels.len() == 1 && *labels[0] == want_label;
                label_ok
                    && match () {
                        _ if name.starts_with("pos_") => !dynamic,
                        _ if name.starts_with("dyn_") => dynamic && !param,
                        _ => dynamic && param,
                    }
            };
            if !ok {
                errs.push(format!("{path} {name}: {got:?} (want {want_label})"));
            }
        }
    }
    assert!(errs.is_empty(), "wrong labels:\n{}", errs.join("\n"));
}

/// JVM host code naming a procedure the tree defines in a `.sql` file
/// reaches it, `Via::Ffi("host-sql")`.
#[test]
fn jvm_host_sql_reaches_in_tree_procedures() {
    let tmp = TempDir::new().unwrap();
    write(
        tmp.path(),
        "db/procs.sql",
        "CREATE PROCEDURE refresh_stats(IN x INT)\nBEGIN\n  SELECT 1;\nEND\n@\n",
    );
    for (path, _, src) in JVM_FILES {
        write(tmp.path(), path, src);
    }
    let g = graph(tmp.path(), &[]);
    let names: BTreeMap<String, String> = callables(&g)
        .iter()
        .map(|c| {
            let q = c["qualified_name"].as_str().unwrap_or("");
            (
                c["id"].as_str().unwrap_or("").to_string(),
                q.rsplit(['.', ':']).next().unwrap_or(q).to_string(),
            )
        })
        .collect();
    let mut got: Vec<(String, String)> = g["edges"]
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
    got.sort();
    got.dedup();
    let want: Vec<(String, String)> = ["pos_12", "pos_21", "pos_23", "pos_3", "pos_92"]
        .iter()
        .map(|s| (s.to_string(), "refresh_stats".to_string()))
        .collect();
    assert_eq!(got, want);
}

/// `--externals`: a JVM call or annotation is a `sql` site of its library.
#[test]
fn jvm_externals_report_sql_sites() {
    let tmp = TempDir::new().unwrap();
    write(
        tmp.path(),
        "A.java",
        r#"import java.sql.*;
import org.apache.ibatis.annotations.Select;
class A {
  void run(Connection c, String w) throws Exception {
    c.prepareStatement("SELECT id FROM t WHERE n = ?");
    c.prepareStatement(w);
  }
}
interface M {
  @Select("SELECT * FROM u")
  U one();
}
"#,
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
    let sites = |lib: &str| -> Vec<String> {
        r["libraries"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|l| l["kind"] == "sql" && l["name"] == lib)
            .flat_map(|l| l["sites"].as_array().cloned().unwrap_or_default())
            .map(|s| s["symbol"].as_str().unwrap_or("").to_string())
            .collect()
    };
    assert_eq!(sites("jdbc"), vec!["SELECT", "<dynamic>"], "{r}");
    assert_eq!(sites("mybatis"), vec!["SELECT"], "{r}");
    let t = &r["totals"];
    let by_kind: u64 = t["by_kind"]
        .as_object()
        .unwrap()
        .values()
        .map(|v| v.as_u64().unwrap())
        .sum();
    assert_eq!(by_kind, t["sites"].as_u64().unwrap());
}

/// JVM labels are identical at any `--jobs`.
#[test]
fn jvm_labels_are_deterministic() {
    let tmp = TempDir::new().unwrap();
    for (path, _, src) in JVM_FILES {
        write(tmp.path(), path, src);
    }
    let a = graph(tmp.path(), &["--jobs", "1"]);
    let b = graph(tmp.path(), &["--jobs", "4"]);
    assert_eq!(a["callables"], b["callables"]);
    assert_eq!(a["edges"], b["edges"]);
}
