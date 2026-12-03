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

/// Spring MVC dispatch: a controller's view name reaches its JSP through
/// the configured view resolver, a throw reaches its `@ExceptionHandler`
/// and the error view, and a redirect is no view.
#[test]
fn spring_views_and_errors_dispatch_to_pages_and_handlers() {
    let tmp = TempDir::new().unwrap();
    write(
        tmp.path(),
        "src/main/resources/spring/mvc-config.xml",
        "<beans xmlns:mvc=\"http://www.springframework.org/schema/mvc\">\n\
         <mvc:view-resolvers><mvc:jsp prefix=\"/WEB-INF/jsp/\" suffix=\".jsp\"/></mvc:view-resolvers>\n\
         <bean class=\"org.springframework.web.servlet.handler.SimpleMappingExceptionResolver\">\n\
         <property name=\"defaultErrorView\" value=\"exception\"/></bean></beans>\n",
    );
    write(
        tmp.path(),
        "src/main/java/app/web/VetController.java",
        "package app.web;\nimport org.springframework.stereotype.Controller;\n\
         @Controller\npublic class VetController {\n\
         \x20 private static final String FORM = \"vets/form\";\n\
         \x20 public String list() { return \"vets/vetList\"; }\n\
         \x20 public String form() { return FORM; }\n\
         \x20 public String save() { return \"redirect:/vets\"; }\n\
         \x20 public String crash() { throw new IllegalStateException(\"boom\"); }\n\
         \x20 @org.springframework.web.bind.annotation.ExceptionHandler(IllegalStateException.class)\n\
         \x20 public String onState() { return \"exception\"; }\n\
         \x20 @org.springframework.web.bind.annotation.ExceptionHandler(Exception.class)\n\
         \x20 public String onAny() { return \"exception\"; }\n}\n",
    );
    for (page, body) in [
        ("vets/vetList.jsp", "<p>vets</p>\n"),
        ("vets/form.jsp", "<p>form</p>\n"),
        ("exception.jsp", "<p>${exception.message}</p>\n"),
    ] {
        write(
            tmp.path(),
            &format!("src/main/webapp/WEB-INF/jsp/{page}"),
            body,
        );
    }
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
    let dispatch: Vec<(String, String)> = g["edges"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|e| e["via"]["kind"] == "dispatch")
        .map(|e| (qn(&e["src"]), qn(&e["dst"])))
        .collect();
    for (from, to) in [
        ("app.web.VetController.list", "Jsp_vetList._jspService"),
        ("app.web.VetController.form", "Jsp_form._jspService"),
        (
            "app.web.VetController.crash",
            "app.web.VetController.onState",
        ),
        ("app.web.VetController.crash", "Jsp_exception._jspService"),
    ] {
        assert!(
            dispatch.iter().any(|(s, t)| s == from && t == to),
            "{from} -> {to}: {dispatch:?}"
        );
    }
    // The specific handler wins over the catch-all.
    assert!(
        !dispatch
            .iter()
            .any(|(s, t)| s == "app.web.VetController.crash"
                && t == "app.web.VetController.onAny"),
        "{dispatch:?}"
    );
    assert!(
        !dispatch
            .iter()
            .any(|(s, _)| s == "app.web.VetController.save"),
        "{dispatch:?}"
    );
}

/// A custom tag of a `uri` taglib reaches the handler class its descriptor
/// names: the setters of the attributes written and the tag lifecycle,
/// inherited ones included; a library located through `web.xml` too.
#[test]
fn uri_taglib_tags_reach_their_handler_classes() {
    let tmp = TempDir::new().unwrap();
    write(
        tmp.path(),
        "src/com/ex/BaseTag.java",
        "package com.ex;\npublic class BaseTag { public int doEndTag() { return 6; } }\n",
    );
    write(
        tmp.path(),
        "src/com/ex/GridTag.java",
        "package com.ex;\npublic class GridTag extends BaseTag {\n\
         \x20 public void setRows(Object r) { }\n  public int doStartTag() { return 1; }\n  public void unused() { }\n}\n",
    );
    write(
        tmp.path(),
        "src/com/ex/PagerTag.java",
        "package com.ex;\npublic class PagerTag { public void doTag() { } }\n",
    );
    write(
        tmp.path(),
        "web/WEB-INF/ui.tld",
        "<taglib><short-name>ui</short-name><uri>http://ex.com/ui</uri>\n\
         <tag><name>grid</name><tag-class>com.ex.GridTag</tag-class></tag></taglib>\n",
    );
    write(
        tmp.path(),
        "web/WEB-INF/tld/pg.tld",
        "<taglib><short-name>pg</short-name>\n\
         <tag><name>pager</name><tag-class>com.ex.PagerTag</tag-class></tag></taglib>\n",
    );
    write(
        tmp.path(),
        "web/WEB-INF/web.xml",
        "<web-app><jsp-config><taglib><taglib-uri>/pg</taglib-uri>\
         <taglib-location>/WEB-INF/tld/pg.tld</taglib-location></taglib></jsp-config></web-app>\n",
    );
    write(
        tmp.path(),
        "web/list.jsp",
        "<%@ taglib prefix=\"ui\" uri=\"http://ex.com/ui\" %>\n<%@ taglib prefix=\"pg\" uri=\"/pg\" %>\n\
         <ui:grid rows=\"${rows}\"/>\n<pg:pager/>\n",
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
        .filter(|e| e["resolver"] == "jsp-tag")
        .map(|e| {
            (
                qn(&e["src"]),
                qn(&e["dst"]),
                e["site_line"].as_u64().unwrap(),
            )
        })
        .collect();
    let mut want = vec![
        (
            "Jsp_list._jspService".to_string(),
            "com.ex.GridTag.setRows".to_string(),
            3,
        ),
        (
            "Jsp_list._jspService".to_string(),
            "com.ex.GridTag.doStartTag".to_string(),
            3,
        ),
        (
            "Jsp_list._jspService".to_string(),
            "com.ex.BaseTag.doEndTag".to_string(),
            3,
        ),
        (
            "Jsp_list._jspService".to_string(),
            "com.ex.PagerTag.doTag".to_string(),
            4,
        ),
    ];
    let mut got = edges.clone();
    got.sort();
    want.sort();
    assert_eq!(got, want);
}
