//! Procedural SQL: procedures in one file call procedures in another, a
//! deployment script's top-level `EXEC` reaches them under
//! `--module-scope-calls`, and dynamic SQL is an attribute.

use std::fs;
use std::path::Path;

use assert_cmd::prelude::*;
use std::process::Command;
use tempfile::TempDir;

fn write(dir: &Path, rel: &str, body: &str) {
    let p = dir.join(rel);
    fs::create_dir_all(p.parent().unwrap()).unwrap();
    fs::write(p, body).unwrap();
}

fn graph(dir: &Path, extra: &[&str]) -> serde_json::Value {
    let out = Command::cargo_bin("cgg")
        .unwrap()
        .args(["-t", "json"])
        .args(extra)
        .arg(dir)
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    serde_json::from_slice(&out.stdout).unwrap()
}

fn edges(g: &serde_json::Value) -> Vec<(String, String)> {
    let c = &g["callables"];
    let qn = |id: &serde_json::Value| {
        c[id.as_str().unwrap()]["qualified_name"]
            .as_str()
            .unwrap()
            .to_string()
    };
    g["edges"]
        .as_array()
        .unwrap()
        .iter()
        .map(|e| (qn(&e["src"]), qn(&e["dst"])))
        .collect()
}

#[test]
fn procedures_link_across_files_and_scripts() {
    let tmp = TempDir::new().unwrap();
    write(
        tmp.path(),
        "db/Sales/Stored Procedures/Recalc.sql",
        "CREATE PROCEDURE Sales.Recalc @Region nvarchar(20)\nAS\nBEGIN\n  \
         DECLARE @sql nvarchar(max) = N'UPDATE t SET x = 1 WHERE r = ''' + @Region + '''';\n  \
         EXEC sp_executesql @sql;\n  EXEC Sales.audit_log @Region;\nEND;\nGO\n",
    );
    write(
        tmp.path(),
        "db/Sales/Stored Procedures/AuditLog.sql",
        "CREATE PROCEDURE Sales.Audit_Log @Region nvarchar(20)\nAS\n  INSERT INTO Sales.Log (Region) VALUES (@Region);\nGO\n",
    );
    write(
        tmp.path(),
        "db/Deploy/PostDeploy.sql",
        "PRINT 'go';\nEXEC Sales.Recalc N'EU';\n",
    );
    let g = graph(tmp.path(), &[]);
    let e = edges(&g);
    assert!(
        e.contains(&("Sales.Recalc".into(), "Sales.Audit_Log".into())),
        "{e:?}"
    );
    let recalc = g["callables"]
        .as_object()
        .unwrap()
        .values()
        .find(|c| c["qualified_name"] == "Sales.Recalc")
        .unwrap();
    let attrs: Vec<&str> = recalc["attributes"]
        .as_array()
        .unwrap()
        .iter()
        .map(|a| a.as_str().unwrap())
        .collect();
    assert_eq!(attrs, ["dynamic-sql", "dynamic-sql:parameter"]);
    // A table is no callee, and the script's EXEC needs a module scope.
    assert!(
        !e.iter()
            .any(|(_, d)| d.contains("Log") && d != "Sales.Audit_Log"),
        "{e:?}"
    );
    assert!(!e.iter().any(|(s, _)| s.contains("PostDeploy")), "{e:?}");
    let g = graph(tmp.path(), &["--module-scope-calls"]);
    let e = edges(&g);
    assert!(
        e.iter()
            .any(|(s, d)| s.ends_with("PostDeploy.sql") && d == "Sales.Recalc"),
        "{e:?}"
    );
}

#[test]
fn embedded_sql_hosts_call_procedures() {
    let tmp = TempDir::new().unwrap();
    let d = tmp.path();
    write(
        d,
        "db/procs.db2",
        "CREATE PROCEDURE MEDIAN_SAL (OUT m DOUBLE)\nLANGUAGE SQL\nBEGIN\n  SET m = 0;\nEND@\n",
    );
    write(
        d,
        "app/client.sqc",
        "#include <stdio.h>\nEXEC SQL INCLUDE SQLCA;\n\
         static void helper(void) { puts(\"x\"); }\n\
         int run_median(void)\n{\n  EXEC SQL BEGIN DECLARE SECTION;\n    double m;\n  EXEC SQL END DECLARE SECTION;\n\
         \x20 helper();\n  EXEC SQL CALL median_sal(:m);\n  EXEC SQL CALL SYSPROC.ADMIN_CMD('x');\n  return 0;\n}\n\
         int run_dyn(char *stmt)\n{\n  EXEC SQL PREPARE s1 FROM :stmt;\n  EXEC SQL EXECUTE s1;\n  return 0;\n}\n",
    );
    let g = graph(d, &[]);
    let e = edges(&g);
    assert!(
        e.contains(&("run_median".into(), "MEDIAN_SAL".into())),
        "{e:?}"
    );
    assert!(e.contains(&("run_median".into(), "helper".into())), "{e:?}");
    assert_eq!(
        e.iter().filter(|(s, _)| s == "run_median").count(),
        2,
        "a system procedure binds nothing: {e:?}"
    );
    let dynamic: Vec<&str> = g["callables"]
        .as_object()
        .unwrap()
        .values()
        .filter(|c| {
            c["attributes"]
                .as_array()
                .is_some_and(|a| a.iter().any(|x| x == "dynamic-sql"))
        })
        .filter_map(|c| c["qualified_name"].as_str())
        .collect();
    assert_eq!(dynamic, vec!["run_dyn"]);
}

/// `(caller, callee, confidence)` of every edge.
fn graded(g: &serde_json::Value) -> Vec<(String, String, String)> {
    let conf = g["edges"].as_array().unwrap().iter();
    edges(g)
        .into_iter()
        .zip(conf.map(|e| e["confidence"].as_str().unwrap().to_string()))
        .map(|((s, d), c)| (s, d, c))
        .collect()
}

fn callees(g: &serde_json::Value, caller: &str) -> Vec<(String, String)> {
    let mut out: Vec<_> = graded(g)
        .into_iter()
        .filter(|(s, _, _)| s == caller)
        .map(|(_, d, c)| (d, c))
        .collect();
    out.sort();
    out
}

fn pairs(want: &[(&str, &str)]) -> Vec<(String, String)> {
    want.iter()
        .map(|(a, b)| (a.to_string(), b.to_string()))
        .collect()
}

#[test]
fn a_bare_call_binds_the_only_procedure_of_the_name_in_another_file() {
    let tmp = TempDir::new().unwrap();
    write(
        tmp.path(),
        "a.sql",
        "CREATE PROCEDURE p() BEGIN SELECT 1; END;\n",
    );
    write(
        tmp.path(),
        "b.sql",
        "CREATE PROCEDURE q() BEGIN CALL p(); END;\n",
    );
    let g = graph(tmp.path(), &[]);
    assert_eq!(callees(&g, "q"), pairs(&[("p", "medium")]));
}

/// A call naming a schema never binds another schema's routine, and says so
/// in the audit; a bare call prefers the caller's own schema.
#[test]
fn schema_qualifiers_are_respected() {
    let tmp = TempDir::new().unwrap();
    write(
        tmp.path(),
        "a.sql",
        "CREATE PROCEDURE one.Shared AS BEGIN SELECT 1; END\nGO\n\
         CREATE PROCEDURE two.Shared AS BEGIN SELECT 2; END\nGO\n\
         CREATE PROCEDURE one.caller AS BEGIN EXEC Shared; END\nGO\n",
    );
    write(
        tmp.path(),
        "b.sql",
        "CREATE PROCEDURE three.lost AS BEGIN EXEC other.Shared; END\nGO\n\
         CREATE PROCEDURE three.named AS BEGIN EXEC [two].[Shared]; END\nGO\n",
    );
    let g = graph(tmp.path(), &[]);
    assert_eq!(callees(&g, "three.lost"), pairs(&[]));
    assert_eq!(callees(&g, "three.named"), pairs(&[("two.Shared", "high")]));
    assert_eq!(callees(&g, "one.caller"), pairs(&[("one.Shared", "high")]));
    assert!(
        g["unresolved"].to_string().contains("other"),
        "a refused call leaves a record: {}",
        g["unresolved"]
    );
}

/// A host program's `EXEC SQL CALL` respects the schema too.
#[test]
fn embedded_calls_respect_the_schema() {
    let tmp = TempDir::new().unwrap();
    write(
        tmp.path(),
        "p.sql",
        "CREATE PROCEDURE one.settle() BEGIN SELECT 1; END;\n",
    );
    write(
        tmp.path(),
        "app.sqc",
        "#include <stdio.h>\nEXEC SQL INCLUDE SQLCA;\n\
         int right(void)\n{\n  EXEC SQL CALL one.settle();\n  return 0;\n}\n\
         int wrong(void)\n{\n  EXEC SQL CALL two.settle();\n  return 0;\n}\n",
    );
    let g = graph(tmp.path(), &[]);
    assert_eq!(
        callees(&g, "right")
            .into_iter()
            .map(|(d, _)| d)
            .collect::<Vec<_>>(),
        ["one.settle"]
    );
    assert_eq!(callees(&g, "wrong"), pairs(&[]));
}

/// An overloaded call binds the overloads its argument count leaves, in the
/// same file and from another.
#[test]
fn overloads_are_narrowed_by_argument_count() {
    let tmp = TempDir::new().unwrap();
    let body = "RETURNS int AS $$ BEGIN RETURN 1; END; $$ LANGUAGE plpgsql;";
    write(
        tmp.path(),
        "a.sql",
        &format!(
            "CREATE FUNCTION f(a int) {body}\nCREATE FUNCTION f(a int, b int) {body}\n\
             CREATE FUNCTION g() RETURNS int AS $$ BEGIN RETURN f(1, 2); END; $$ LANGUAGE plpgsql;\n"
        ),
    );
    write(
        tmp.path(),
        "b.sql",
        "CREATE FUNCTION h() RETURNS int AS $$ BEGIN PERFORM f(1); END; $$ LANGUAGE plpgsql;\n",
    );
    let g = graph(tmp.path(), &[]);
    let line = |caller: &str| -> Vec<u64> {
        let c = &g["callables"];
        g["edges"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|e| c[e["src"].as_str().unwrap()]["qualified_name"] == caller)
            .map(|e| {
                c[e["dst"].as_str().unwrap()]["start_line"]
                    .as_u64()
                    .unwrap()
            })
            .collect()
    };
    assert_eq!(line("g"), [2], "two arguments: the second f");
    assert_eq!(line("h"), [1], "one argument: the first f");
}

/// Every trigger form calls its function, is a root for dead code, and
/// leaves no external named after the `PROCEDURE` keyword.
#[test]
fn triggers_call_their_function_and_are_roots() {
    let tmp = TempDir::new().unwrap();
    write(
        tmp.path(),
        "a.sql",
        "CREATE FUNCTION tf() RETURNS trigger AS $$ BEGIN RETURN NEW; END; $$ LANGUAGE plpgsql;\n\
         CREATE TRIGGER t1 BEFORE INSERT ON t FOR EACH ROW EXECUTE FUNCTION tf();\n\
         CREATE CONSTRAINT TRIGGER t2 AFTER INSERT ON t DEFERRABLE FOR EACH ROW EXECUTE PROCEDURE tf();\n\
         CREATE EVENT TRIGGER t3 ON ddl_command_start EXECUTE FUNCTION tf();\n\
         GRANT EXECUTE ON FUNCTION tf() TO bob;\n",
    );
    let g = graph(tmp.path(), &["--include-external"]);
    for t in ["t1", "t2", "t3"] {
        assert_eq!(callees(&g, t), pairs(&[("tf", "high")]), "{t}");
    }
    assert_eq!(edges(&g).len(), 3, "{:?}", edges(&g));
    let out = Command::cargo_bin("cgg")
        .unwrap()
        .args(["--dead-code", "--no-graph", "-q"])
        .arg(tmp.path())
        .output()
        .unwrap();
    let text = String::from_utf8_lossy(&out.stdout);
    for name in ["tf", "t1", "t2", "t3"] {
        assert!(
            !text
                .split(|c: char| !c.is_alphanumeric())
                .any(|w| w == name),
            "{name} is reached: {text}"
        );
    }
}

/// REGRESSION: a migration history redefines a function with other
/// signatures; a file that defines the one its call fits calls that one.
#[test]
fn a_same_file_definition_wins_over_other_migrations() {
    let tmp = TempDir::new().unwrap();
    let body = "RETURNS float AS $$ BEGIN RETURN 1; END; $$ LANGUAGE plpgsql;";
    for i in 0..12 {
        write(
            tmp.path(),
            &format!("m{i}/up.sql"),
            &format!("CREATE FUNCTION rank(score{i} int, at{i} time) {body}\n"),
        );
    }
    write(
        tmp.path(),
        "last/up.sql",
        &format!(
            "CREATE FUNCTION rank(score numeric, published time) {body}\n\
             CREATE FUNCTION scaled(a numeric, b time) RETURNS float AS $$ BEGIN \
             RETURN rank(a, b); END; $$ LANGUAGE plpgsql;\n"
        ),
    );
    let g = graph(tmp.path(), &[]);
    assert_eq!(callees(&g, "scaled"), pairs(&[("rank", "high")]));
}

#[test]
fn a_bare_builtin_is_never_a_named_schemas_function() {
    let tmp = TempDir::new().unwrap();
    write(
        tmp.path(),
        "a.sql",
        "CREATE FUNCTION app.count(a int) RETURNS int AS $$ SELECT 1 $$ LANGUAGE sql;\n\
         CREATE FUNCTION app.bare() RETURNS int AS $$ SELECT count(*) FROM t $$ LANGUAGE sql;\n\
         CREATE FUNCTION app.named() RETURNS int AS $$ SELECT app.count(1) $$ LANGUAGE sql;\n",
    );
    let g = graph(tmp.path(), &[]);
    assert_eq!(callees(&g, "app.bare"), pairs(&[]));
    assert_eq!(callees(&g, "app.named"), pairs(&[("app.count", "high")]));
}

#[test]
fn the_last_of_many_migrations_binds() {
    let tmp = TempDir::new().unwrap();
    let versions = |dir: &str, name: &dyn Fn(usize) -> String| {
        for i in 1..=7 {
            let params: Vec<String> =
                (1..=i).map(|n| format!("p{n} int DEFAULT 1")).collect();
            write(
                tmp.path(),
                &format!("{dir}/{}", name(i)),
                &format!(
                    "CREATE FUNCTION {dir}_f({}) RETURNS int AS $$ SELECT 1 $$ LANGUAGE sql;\n",
                    params.join(", ")
                ),
            );
        }
        write(
            tmp.path(),
            &format!("{dir}/caller.sql"),
            &format!(
                "CREATE FUNCTION {dir}_g() RETURNS int AS $$ SELECT {dir}_f(1) $$ LANGUAGE sql;\n"
            ),
        );
    };
    versions("m", &|i| format!("2020-0{i}-01_x/up.sql"));
    versions("n", &|i| format!("part{}.sql", "x".repeat(i)));
    write(
        tmp.path(),
        "app.py",
        "import psycopg2\ndef run(cur):\n    cur.execute(\"SELECT m_f(1)\")\n",
    );
    let g = graph(tmp.path(), &[]);
    let last = pairs(&[("m_f", "medium")]);
    assert_eq!(callees(&g, "m_g"), last);
    assert_eq!(callees(&g, "app.run"), last);
    let dst: Vec<_> = g["edges"]
        .as_array()
        .unwrap()
        .iter()
        .map(|e| {
            let file = g["callables"][e["dst"].as_str().unwrap()]["file"].as_str();
            g["files"][file.unwrap()]["path"].to_string()
        })
        .collect();
    assert!(dst.iter().all(|p| p.contains("2020-07-01_x")), "{dst:?}");
    // A statement of the third migration runs before the later ones.
    write(tmp.path(), "m/2020-03-01_x/use.sql", "SELECT m_f(1);\n");
    let scoped = graph(tmp.path(), &["--module-scope-calls"]);
    let c = &scoped["callables"];
    let bound: Vec<_> = scoped["edges"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|e| c[e["src"].as_str().unwrap()]["simple_name"] == "<module>")
        .map(|e| {
            let file = c[e["dst"].as_str().unwrap()]["file"].as_str().unwrap();
            let path = scoped["files"][file]["path"].as_str().unwrap();
            path.replace('\\', "/")
        })
        .collect();
    assert!(
        matches!(&bound[..], [p] if p.ends_with("m/2020-03-01_x/up.sql")),
        "{bound:?}"
    );
    // Names that give no order bind nothing.
    assert_eq!(callees(&g, "n_g"), pairs(&[]));
}

#[test]
fn a_bare_host_call_finds_another_schemas_routine_by_name_only() {
    let tmp = TempDir::new().unwrap();
    write(
        tmp.path(),
        "p.sql",
        "CREATE PROCEDURE dbo.one AS SELECT 1\nGO\nCREATE PROCEDURE sales.two AS SELECT 1\nGO\n\
         CREATE FUNCTION app.rows_of(a int) RETURNS int AS $$ SELECT 1 $$ LANGUAGE sql;\n",
    );
    write(
        tmp.path(),
        "app.py",
        "import psycopg2\ndef run(cur):\n    cur.callproc(\"one\")\n    \
         cur.callproc(\"two\")\n    cur.execute(\"SELECT * FROM app.rows_of(1)\")\n",
    );
    let g = graph(tmp.path(), &[]);
    assert_eq!(
        callees(&g, "app.run"),
        pairs(&[
            ("app.rows_of", "high"),
            ("dbo.one", "high"),
            ("sales.two", "medium"),
        ])
    );
}
