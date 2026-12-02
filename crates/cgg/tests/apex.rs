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
