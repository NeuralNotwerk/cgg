//! JSP pages and tag files are read as Java: their calls, EL getters,
//! tag-file and include edges, and unencoded output as metadata.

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

#[test]
fn jsp_pages_call_beans_tags_and_includes() {
    let tmp = TempDir::new().unwrap();
    write(
        tmp.path(),
        "src/main/java/app/model/Person.java",
        "package app.model;\npublic class Person {\n  public String getFirstName() { return \"\"; }\n}\n",
    );
    write(
        tmp.path(),
        "src/main/webapp/WEB-INF/tags/layout.tag",
        "<%@ attribute name=\"pageName\" required=\"true\" %>\n<html><body><jsp:doBody/></body></html>\n",
    );
    write(
        tmp.path(),
        "src/main/webapp/WEB-INF/jsp/footer.jspf",
        "<footer>${year}</footer>\n",
    );
    write(
        tmp.path(),
        "src/main/webapp/WEB-INF/jsp/owner.jsp",
        "<%@ taglib prefix=\"app\" tagdir=\"/WEB-INF/tags\" %>\n\
         <%@ taglib prefix=\"c\" uri=\"http://java.sun.com/jsp/jstl/core\" %>\n\
         <app:layout pageName=\"owners\">\n\
         <c:out value=\"${owner.firstName}\"/>\n\
         <p>${error.message}</p>\n\
         <%@ include file=\"footer.jspf\" %>\n\
         </app:layout>\n",
    );
    let out = Command::cargo_bin("cgg")
        .unwrap()
        .args(["-t", "json"])
        .arg(tmp.path())
        .output()
        .unwrap();
    assert!(out.status.success());
    let g: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    let c = &g["callables"];
    let qn = |id: &serde_json::Value| {
        c[id.as_str().unwrap()]["qualified_name"]
            .as_str()
            .unwrap()
            .to_string()
    };
    let edges: Vec<(String, String, u64)> = g["edges"]
        .as_array()
        .unwrap()
        .iter()
        .map(|e| {
            (
                qn(&e["src"]),
                qn(&e["dst"]),
                e["site_line"].as_u64().unwrap(),
            )
        })
        .collect();
    for (from, to, line) in [
        ("Jsp_owner._jspService", "Tag_layout.doTag", 3),
        ("Jsp_owner._jspService", "app.model.Person.getFirstName", 4),
        ("Jsp_owner._jspService", "Jsp_footer._jspService", 6),
    ] {
        assert!(
            edges
                .iter()
                .any(|(s, t, l)| s == from && t == to && *l == line),
            "{from} -> {to} at line {line}: {edges:?}"
        );
    }
    let page = c
        .as_object()
        .unwrap()
        .values()
        .find(|v| v["qualified_name"] == "Jsp_owner._jspService")
        .unwrap();
    assert_eq!(
        page["attributes"][0], "@UnencodedOutput(lines = \"5\")",
        "only the bare EL on line 5 is unencoded: {page}"
    );
}
