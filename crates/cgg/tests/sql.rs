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
