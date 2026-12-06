//! Salesforce Apex: classes and triggers are callables, the platform's
//! entry shapes are entries, and LWC imports of `@salesforce/apex/…`
//! call the Apex method. A LaTeX `.cls` is not Apex.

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

fn run(dir: &Path) -> (String, serde_json::Value) {
    let mermaid = Command::cargo_bin("cgg")
        .unwrap()
        .arg(dir)
        .output()
        .unwrap();
    assert!(mermaid.status.success());
    let json = Command::cargo_bin("cgg")
        .unwrap()
        .args(["-t", "json"])
        .arg(dir)
        .output()
        .unwrap();
    (
        String::from_utf8_lossy(&mermaid.stdout).to_string(),
        serde_json::from_slice(&json.stdout).unwrap(),
    )
}

#[test]
fn apex_entries_and_lwc_links() {
    let tmp = TempDir::new().unwrap();
    write(
        tmp.path(),
        "force-app/classes/ContactController.cls",
        "public with sharing class ContactController {\n\
         \x20 @AuraEnabled(cacheable=true)\n  public static List<Contact> getContactList() { return Helper.load(); }\n}\n",
    );
    write(
        tmp.path(),
        "force-app/classes/Helper.cls",
        "public class Helper {\n  public static List<Contact> load() { return new List<Contact>(); }\n}\n",
    );
    write(
        tmp.path(),
        "force-app/classes/Rest.cls",
        "@RestResource(urlMapping='/x/*')\nglobal class Rest {\n  @HttpGet\n  global static String doGet() { return ''; }\n}\n",
    );
    write(
        tmp.path(),
        "force-app/classes/Job.cls",
        "public class Job implements Queueable {\n  public void execute(QueueableContext c) {}\n}\n",
    );
    write(
        tmp.path(),
        "force-app/triggers/AccountTrigger.trigger",
        "trigger AccountTrigger on Account (before insert) {\n  Helper.load();\n}\n",
    );
    write(
        tmp.path(),
        "force-app/lwc/list/list.js",
        "import { LightningElement } from 'lwc';\n\
         import getContactList from '@salesforce/apex/ContactController.getContactList';\n\
         export default class List extends LightningElement {\n  load() { return getContactList(); }\n}\n",
    );
    write(
        tmp.path(),
        "docs/thesis.cls",
        "\\NeedsTeXFormat{LaTeX2e}\n\\ProvidesClass{thesis}\n",
    );
    let (g, json) = run(tmp.path());
    for entry in [
        "network::apex-aura::",
        "network::apex-rest::",
        "queue::apex-async::Job.execute",
        "lifecycle::apex-trigger::",
    ] {
        assert!(g.contains(entry), "{entry}:\n{g}");
    }
    let cs = &json["callables"];
    let qn = |id: &serde_json::Value| {
        cs[id.as_str().unwrap()]["qualified_name"]
            .as_str()
            .unwrap()
            .to_string()
    };
    let edges: Vec<(String, String)> = json["edges"]
        .as_array()
        .unwrap()
        .iter()
        .map(|e| (qn(&e["src"]), qn(&e["dst"])))
        .collect();
    assert!(
        edges.contains(&(
            "List.load".into(),
            "ContactController.getContactList".into()
        )),
        "{edges:?}"
    );
    assert!(
        edges.contains(&(
            "ContactController.getContactList".into(),
            "Helper.load".into()
        )),
        "{edges:?}"
    );
    assert!(
        edges.contains(&("AccountTrigger".into(), "Helper.load".into())),
        "{edges:?}"
    );
    let get = cs
        .as_object()
        .unwrap()
        .values()
        .find(|c| c["qualified_name"] == "ContactController.getContactList")
        .unwrap();
    assert!(
        get["attributes"].to_string().contains("sharing:with"),
        "{get}"
    );
    let files = json["files"].to_string();
    assert!(
        !files.contains("thesis.cls"),
        "a LaTeX class is not analyzed: {files}"
    );
}

/// Visualforce pages enter their controller and the actions their
/// expressions name; an Aura bundle's `component.get("c.m")` calls the
/// controller's Apex method, and `{!c.h}` enters its JS controller.
#[test]
fn visualforce_and_aura() {
    let tmp = TempDir::new().unwrap();
    write(
        tmp.path(),
        "force-app/classes/Panel_CTRL.cls",
        "public with sharing class Panel_CTRL {\n  public Panel_CTRL() {}\n\
         \x20 public PageReference saveSettings() { return null; }\n  public void unused() {}\n}\n",
    );
    write(
        tmp.path(),
        "force-app/pages/Panel.page",
        "<apex:page controller=\"Panel_CTRL\">\n  <apex:commandButton action=\"{!saveSettings}\"/>\n</apex:page>\n",
    );
    write(
        tmp.path(),
        "force-app/classes/HH_LCTRL.cls",
        "public class HH_LCTRL {\n  @AuraEnabled\n  public static Object getHousehold(Id id) { return null; }\n  @AuraEnabled\n  public static Object getHousehold(String id) { return null; }\n}\n",
    );
    write(
        tmp.path(),
        "force-app/classes/HH2_LCTRL.cls",
        "public class HH2_LCTRL {\n  @AuraEnabled\n  public static Object getHousehold(Id id) { return null; }\n}\n",
    );
    write(
        tmp.path(),
        "force-app/aura/HH/HH.cmp",
        "<aura:component controller=\"HH_LCTRL\">\n  <aura:handler name=\"init\" value=\"{!this}\" action=\"{!c.doInit}\"/>\n</aura:component>\n",
    );
    write(
        tmp.path(),
        "force-app/aura/HH/HHController.js",
        "({\n  doInit: function (component, event, helper) {\n    helper.load(component);\n  }\n})\n",
    );
    write(
        tmp.path(),
        "force-app/aura/HH/HHHelper.js",
        "({\n  load: function (component) {\n    const action = component.get(\"c.getHousehold\");\n    $A.enqueueAction(action);\n  }\n})\n",
    );
    let (g, json) = run(tmp.path());
    for entry in ["network::visualforce::/apex/Panel ", "ui::aura::HH:doInit "] {
        assert!(g.contains(entry), "{entry}:\n{g}");
    }
    let cs = &json["callables"];
    let qn = |id: &serde_json::Value| {
        cs[id.as_str().unwrap()]["qualified_name"]
            .as_str()
            .unwrap()
            .to_string()
    };
    let edges: Vec<(String, String, String, String)> = json["edges"]
        .as_array()
        .unwrap()
        .iter()
        .map(|e| {
            (
                qn(&e["src"]),
                qn(&e["dst"]),
                e["confidence"].as_str().unwrap_or("").to_string(),
                e["uncertain"].as_str().unwrap_or("").to_string(),
            )
        })
        .collect();
    // Two same-named @AuraEnabled methods: a fan-out, so `candidates`.
    let load: Vec<_> = edges.iter().filter(|(s, ..)| s == "load").collect();
    assert_eq!(load.len(), 2, "{edges:?}");
    assert!(
        load.iter()
            .all(|(_, _, c, u)| c == "medium" && u == "candidates"),
        "{edges:?}"
    );
    assert!(
        edges
            .iter()
            .any(|(s, t, ..)| s.contains("visualforce") && t == "Panel_CTRL.saveSettings"),
        "{edges:?}"
    );
    assert!(
        !edges
            .iter()
            .any(|(s, t, ..)| s.contains("visualforce") && t == "Panel_CTRL.unused"),
        "{edges:?}"
    );
}

/// An LWC bundle: a template `on…={handler}` is a ui entry on the
/// component's method, an `@wire(apexMethod)` member an `lwc-wire` entry on
/// the Apex method (and on the member when it is a method), and the LWC
/// lifecycle callbacks and `@api` methods are live.
#[test]
fn lwc_templates_wires_and_lifecycle() {
    let tmp = TempDir::new().unwrap();
    write(
        tmp.path(),
        "force-app/main/default/classes/Ctl.cls",
        "public with sharing class Ctl {\n\
         \x20 @AuraEnabled(cacheable=true) public static List<String> rows() { return null; }\n\
         \x20 @AuraEnabled(cacheable=true) public static String one(String id) { return null; }\n}\n",
    );
    let dir = "force-app/main/default/lwc/rowList";
    write(
        tmp.path(),
        &format!("{dir}/rowList.js"),
        "import { LightningElement, wire, api } from 'lwc';\n\
         import rows from '@salesforce/apex/Ctl.rows';\n\
         import one from '@salesforce/apex/Ctl.one';\n\
         export default class RowList extends LightningElement {\n\
         \x20 @wire(rows) data;\n\
         \x20 @wire(one, { id: '$id' })\n  wiredOne({ data }) {}\n\
         \x20 connectedCallback() { this.load(); }\n  load() {}\n\
         \x20 @api refresh() {}\n  handleClick() {}\n  unused() {}\n}\n",
    );
    write(
        tmp.path(),
        &format!("{dir}/rowList.html"),
        "<template><button onclick={handleClick}>go</button></template>\n",
    );
    let (g, _) = run(tmp.path());
    for entry in [
        "lwc-wire::rowList.data",
        "lwc-wire::rowList.wiredOne",
        "ui::lwc::rowList:handleClick",
    ] {
        assert!(g.contains(entry), "{entry}:\n{g}");
    }
    let edges: Vec<(&str, &str)> = g
        .lines()
        .filter_map(|l| l.trim().split_once(" -->"))
        .filter_map(|(a, b)| Some((a.trim(), b.rsplit(' ').next()?.trim())))
        .collect();
    let id = |needle: &str| -> String {
        g.lines()
            .find(|l| l.contains(needle) && l.contains("[\""))
            .and_then(|l| l.trim().split('[').next())
            .unwrap_or_else(|| panic!("{needle}:\n{g}"))
            .to_string()
    };
    for (from, to) in [
        ("lwc-wire::rowList.data", "\"Ctl.rows\""),
        ("lwc-wire::rowList.wiredOne", "\"Ctl.one\""),
        ("lwc-wire::rowList.wiredOne", "\"RowList.wiredOne\""),
    ] {
        let (f, t) = (id(from), id(to));
        assert!(
            edges.iter().any(|(a, b)| *a == f && *b == t),
            "{from} -> {to}:\n{g}"
        );
    }
    let out = Command::cargo_bin("cgg")
        .unwrap()
        .args([
            "--dead-code",
            "--dead-code-format",
            "json",
            "--no-graph",
            "-o",
        ])
        .arg(tmp.path().join("g.json"))
        .arg(tmp.path())
        .output()
        .unwrap();
    assert!(out.status.success());
    let dead: serde_json::Value = serde_json::from_str(
        &fs::read_to_string(tmp.path().join("g.json.deadcode.json")).unwrap(),
    )
    .unwrap();
    let found: Vec<&str> = dead["findings"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|f| f["qualified_name"].as_str())
        .collect();
    assert_eq!(found, vec!["RowList.unused"], "{dead}");
}
