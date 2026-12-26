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

/// `Class.method:line` of every callable the calls of a line reach, by
/// `file:line`, each with its confidence.
fn targets(files: &[(&str, &str)]) -> std::collections::BTreeMap<String, Vec<String>> {
    let tmp = TempDir::new().unwrap();
    for (name, body) in files {
        write(tmp.path(), name, body);
    }
    let (_, json) = run(tmp.path());
    let cs = &json["callables"];
    let file = |c: &serde_json::Value| {
        let path = json["files"][c["file"].as_str().unwrap()]["path"]
            .as_str()
            .unwrap();
        path.rsplit(['/', '\\']).next().unwrap().to_string()
    };
    let mut out = std::collections::BTreeMap::new();
    for e in json["edges"].as_array().unwrap() {
        let (src, dst) = (
            &cs[e["src"].as_str().unwrap()],
            &cs[e["dst"].as_str().unwrap()],
        );
        if src["qualified_name"]
            .as_str()
            .unwrap()
            .starts_with("<framework")
        {
            continue;
        }
        out.entry(format!("{}:{}", file(src), e["site_line"]))
            .or_insert_with(Vec::new)
            .push(format!(
                "{}:{} {}",
                dst["qualified_name"].as_str().unwrap(),
                dst["start_line"],
                e["confidence"].as_str().unwrap()
            ));
    }
    for v in out.values_mut() {
        v.sort();
    }
    out
}

#[track_caller]
fn reaches(
    got: &std::collections::BTreeMap<String, Vec<String>>,
    at: &str,
    want: &[&str],
) {
    let none = Vec::new();
    assert_eq!(got.get(at).unwrap_or(&none), want, "{at}: {got:#?}");
}

const KID: &str = "public class Kid {\n  public Kid nx;\n  public void go() {}\n\
    \x20 public Kid mk() { return this; }\n  public Integer size() { return 0; }\n}\n";

/// Overloads of one argument count are told apart by the declared types,
/// in their own class and from another; an argument of no known type
/// leaves them all, at medium.
#[test]
fn overloads_by_argument_type() {
    let over = "public class Ov {\n\
        \x20 public void f(Integer a) {}\n\
        \x20 public void f(String a) {}\n\
        \x20 public void f(List<Id> a) {}\n\
        \x20 public void f(Account a) {}\n\
        \x20 public void f(SObject a) {}\n\
        \x20 public void t(SObjectType a) {}\n\
        \x20 public void t(String a) {}\n\
        \x20 public void t(SObjectField a) {}\n\
        \x20 void own() {\n    f(1);\n  }\n}\n";
    let used = "public class Use {\n\
        \x20 void a(Ov o, Contact c, List<Id> l, Unk u) {\n\
        \x20   o.f(1);\n\
        \x20   o.f('x' + 1);\n\
        \x20   o.f(l);\n\
        \x20   o.f(new Account());\n\
        \x20   o.f(c);\n\
        \x20   o.f(u.x);\n\
        \x20   o.t(Account.SObjectType);\n\
        \x20   o.t(Account.Name);\n\
        \x20   o.f(null);\n\
        \x20 }\n}\n";
    let got = targets(&[("Ov.cls", over), ("Use.cls", used)]);
    reaches(&got, "Ov.cls:11", &["Ov.f:2 high"]);
    reaches(&got, "Use.cls:3", &["Ov.f:2 high"]);
    reaches(&got, "Use.cls:4", &["Ov.f:3 high"]);
    reaches(&got, "Use.cls:5", &["Ov.f:4 high"]);
    reaches(&got, "Use.cls:6", &["Ov.f:5 high"]);
    reaches(&got, "Use.cls:7", &["Ov.f:6 high"]);
    reaches(&got, "Use.cls:9", &["Ov.t:7 high"]);
    reaches(&got, "Use.cls:10", &["Ov.t:9 high"]);
    for unknown in ["Use.cls:8", "Use.cls:11"] {
        reaches(
            &got,
            unknown,
            &[
                "Ov.f:2 medium",
                "Ov.f:3 medium",
                "Ov.f:4 medium",
                "Ov.f:5 medium",
                "Ov.f:6 medium",
            ],
        );
    }
}

/// Types, methods and variables match in any case.
#[test]
fn names_in_any_case() {
    let got = targets(&[
        (
            "Util.cls",
            "public class Util {\n  public Integer getId() { return 1; }\n\
             \x20 public static void Fmt() {}\n}\n",
        ),
        (
            "Other.cls",
            "public class Other {\n  public Integer getID() { return 1; }\n}\n",
        ),
        (
            "K.cls",
            "public class K {\n  void a(util u) {\n    U.getid();\n  }\n\
             \x20 void b(OTHER o) {\n    o.getId();\n  }\n\
             \x20 void c() {\n    UTIL.fmt();\n  }\n}\n",
        ),
    ]);
    reaches(&got, "K.cls:3", &["Util.getId:2 high"]);
    reaches(&got, "K.cls:6", &["Other.getID:2 high"]);
    reaches(&got, "K.cls:9", &["Util.Fmt:3 high"]);
}

/// A method of a platform value is no in-tree method of the name; a class
/// of the tree that shares a platform type's name is reached by its path.
#[test]
fn platform_receivers() {
    let got = targets(&[
        (
            "Sh.cls",
            "public class Sh {\n\
             \x20 public class Database {\n    public void insert(Object o) {}\n  }\n\
             \x20 public class Iterator {\n    public Object next() { return null; }\n\
             \x20   public Object getDescribe() { return null; }\n    public void put(Object a, Object b) {}\n  }\n\
             \x20 void own(Iterator i) {\n    i.next();\n  }\n}\n",
        ),
        (
            "U.cls",
            "public class U {\n  void a(Account a, Map<String, Object> m, Iterator<String> it) {\n\
             \x20   Contact.SObjectType.getDescribe();\n\
             \x20   a.getSObjectType().getDescribe();\n\
             \x20   m.put('a', null);\n\
             \x20   Database.insert(a);\n\
             \x20   it.next();\n\
             \x20   new Sh.Iterator().next();\n  }\n}\n",
        ),
    ]);
    reaches(&got, "Sh.cls:11", &["Sh.Iterator.next:6 high"]);
    for line in 3..=7 {
        reaches(&got, &format!("U.cls:{line}"), &[]);
    }
    reaches(&got, "U.cls:8", &["Sh.Iterator.next:6 high"]);
}

/// A call through a platform interface that a class of the tree
/// implements may run that class's method.
#[test]
fn platform_interfaces_keep_their_implementers() {
    let got = targets(&[
        (
            "Impl.cls",
            "public class Impl implements Callable {\n\
             \x20 public Object call(String a, Map<String, Object> m) { return null; }\n}\n",
        ),
        (
            "Not.cls",
            "public class Not {\n  public Integer compareTo(Object o) { return 1; }\n}\n",
        ),
        (
            "U.cls",
            "public class U {\n  void a(Callable c, Comparable k) {\n\
             \x20   c.call('x', null);\n    k.compareTo(null);\n  }\n}\n",
        ),
    ]);
    reaches(&got, "U.cls:3", &["Impl.call:2 medium"]);
    reaches(&got, "U.cls:4", &[]);
}

/// The type of a call's result, a collection's element, a field of a
/// field, a cast and a conditional.
#[test]
fn chains_and_collections() {
    let got = targets(&[
        ("Kid.cls", KID),
        (
            "Oth.cls",
            "public class Oth {\n  public void go() {}\n  public Kid mk() { return null; }\n}\n",
        ),
        (
            "M.cls",
            "public class M {\n  Map<String, List<Kid>> ml;\n  Kid k;\n\
             \x20 void a(Kid[] arr, Boolean b, Object o, List<Kid> ks) {\n\
             \x20   k.mk().nx.go();\n\
             \x20   ml.get('a')[0].go();\n\
             \x20   arr[1]?.go();\n\
             \x20   (b ? k : arr[0]).go();\n\
             \x20   ((Kid) o).go();\n\
             \x20   for (Kid q : ks) { q.go(); }\n\
             \x20   ks.size();\n\
             \x20   { Oth z; z.go(); }\n\
             \x20   { Kid z; z.go(); }\n  }\n}\n",
        ),
    ]);
    reaches(&got, "M.cls:5", &["Kid.go:3 high", "Kid.mk:4 high"]);
    for line in [6, 7, 8, 9, 10, 13] {
        reaches(&got, &format!("M.cls:{line}"), &["Kid.go:3 high"]);
    }
    reaches(&got, "M.cls:11", &[]);
    reaches(&got, "M.cls:12", &["Oth.go:2 high"]);
}

/// Two packages declaring one class name: each file means its own, at
/// medium, and a file as near to both means neither.
#[test]
fn copies_of_a_class() {
    let util = "public class Util {\n  public static void f() {}\n}\n";
    let user = "public class NAME {\n  void a() {\n    Util.f();\n  }\n}\n";
    let got = targets(&[
        ("pa/Util.cls", util),
        ("pb/Util.cls", util),
        ("pa/UseA.cls", &user.replace("NAME", "UseA")),
        ("UseC.cls", &user.replace("NAME", "UseC")),
    ]);
    reaches(&got, "UseA.cls:3", &["Util.f:2 medium"]);
    reaches(&got, "UseC.cls:3", &[]);
}

/// `this(…)` is another constructor than the one it is written in.
#[test]
fn constructor_delegation() {
    let got = targets(&[
        (
            "T.cls",
            "public class T extends B {\n\
         \x20 public T(SObjectType a) { super(); }\n\
         \x20 public T(Unk r) {\n    this(r.get());\n  }\n}\n\
         ",
        ),
        ("B.cls", "public virtual class B {\n  public B() {}\n}\n"),
    ]);
    reaches(&got, "T.cls:2", &["B.B:2 high"]);
    reaches(&got, "T.cls:4", &["T.T:2 high"]);
}

fn dead(dir: &Path) -> Vec<String> {
    let out = Command::cargo_bin("cgg")
        .unwrap()
        .args(["--dead-code", "--dead-code-format", "json", "--no-graph"])
        .args(["--dead-code-confidence", "low", "-o"])
        .arg(dir.join("g.json"))
        .arg(dir)
        .output()
        .unwrap();
    assert!(out.status.success());
    let report = fs::read_to_string(dir.join("g.json.deadcode.json")).unwrap();
    let dead: serde_json::Value = serde_json::from_str(&report).unwrap();
    let mut found: Vec<String> = dead["findings"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|f| f["qualified_name"].as_str())
        .map(str::to_string)
        .collect();
    found.sort();
    found
}

/// A property's `get` and `set` with bodies are callables; field
/// initializers and initializer blocks are the class's own; `testMethod`
/// marks a test. An accessor is reported dead only when nothing in the
/// tree, a Visualforce page included, names the property.
#[test]
fn accessors_initializers_and_test_methods() {
    let class = "public class P {\n\
        \x20 public Integer cnt {\n    get { return g1(); }\n    set { s1(value); }\n  }\n\
        \x20 public Integer auto { get; set; }\n\
        \x20 public Integer page { get { return g2(); } }\n\
        \x20 public Integer lost { get { return 1; } }\n\
        \x20 Integer x = init();\n\
        \x20 static Integer y = sinit();\n\
        \x20 Integer g1() { return 1; }\n  Integer g2() { return 1; }\n  void s1(Integer v) {}\n\
        \x20 Integer init() { return 1; }\n  static Integer sinit() { return 1; }\n}\n";
    let test = "@isTest\nprivate class PT {\n  static testMethod void old() {\n\
        \x20   P p = new P();\n    p.cnt = p.cnt + 1;\n  }\n\
        \x20 static void helper() {}\n}\n";
    let page = "<apex:page controller=\"P\">{!PAGE}</apex:page>\n";
    let files = [("P.cls", class), ("PT.cls", test), ("Q.page", page)];
    let got = targets(&files);
    reaches(&got, "P.cls:3", &["P.g1:11 high"]);
    reaches(&got, "P.cls:4", &["P.s1:13 high"]);
    reaches(&got, "P.cls:9", &["P.init:14 high"]);
    reaches(&got, "P.cls:10", &["P.sinit:15 high"]);
    let tmp = TempDir::new().unwrap();
    for (name, body) in files {
        write(tmp.path(), name, body);
    }
    let (g, json) = run(tmp.path());
    for want in ["test::apex-test", "visualforce::/apex/Q", "P.page.get"] {
        assert!(g.contains(want), "{want}: {g}");
    }
    let names = json["callables"].to_string();
    assert!(!names.contains("P.auto"), "{names}");
    assert_eq!(dead(tmp.path()), ["P.lost.get", "PT.helper"]);
}

/// `helper.f()` in an Aura bundle is the function of that bundle's helper
/// or of the component it extends, and of nothing else.
#[test]
fn aura_helpers_are_their_bundles() {
    let lwc = "import { LightningElement } from 'lwc';\n\
        export default class List extends LightningElement {\n\
        \x20 load() {}\n  gone() {}\n  up() {}\n}\n";
    let controller = "({\n  go: function (component, event, hlp) {\n\
        \x20   hlp.load(component);\n    hlp.up(component);\n    hlp.gone();\n  }\n})\n";
    let got = targets(&[
        ("lwc/list/list.js", lwc),
        ("aura/Box/Box.cmp", "<aura:component extends=\"c:base\"/>\n"),
        ("aura/Box/BoxController.js", controller),
        (
            "aura/Box/BoxRenderer.js",
            "({\n  render: function (component, helper) {\n    helper.load();\n  }\n})\n",
        ),
        ("aura/Box/BoxHelper.js", "({\n  load: function (c) {}\n})\n"),
        (
            "aura/Base/Base.cmp",
            "<aura:component extensible=\"true\"/>\n",
        ),
        (
            "aura/Base/BaseHelper.js",
            "({\n\n  up: function (c) {}\n})\n",
        ),
        (
            "aura/Far/FarController.js",
            &controller.replace("hlp", "helper"),
        ),
        (
            "aura/Far/FarHelper.js",
            "({\n\n\n  load: function (c) {}\n})\n",
        ),
        ("C.cls", "public class C {\n  public void gone() {}\n}\n"),
    ]);
    reaches(&got, "BoxController.js:3", &["load:2 high"]);
    reaches(&got, "BoxController.js:4", &["up:3 high"]);
    reaches(&got, "BoxController.js:5", &[]);
    reaches(&got, "BoxRenderer.js:3", &["load:2 high"]);
    reaches(&got, "FarController.js:3", &["load:4 high"]);
    reaches(&got, "FarController.js:4", &[]);
}

/// In a helper `this` is the helper, outside a nested function of its own
/// `this`, and so is a local that is only ever given it.
#[test]
fn an_aura_helper_calls_itself() {
    let lwc = "import { LightningElement } from 'lwc';\n\
        export default class List extends LightningElement {\n\
        \x20 up() {}\n  gone() {}\n  own() {}\n}\n";
    let helper = "({\n\
        \x20 own: function (c) {},\n\
        \x20 a: function (c) {\n\
        \x20   this.own(c);\n\
        \x20   this.up(c);\n\
        \x20   this.gone(c);\n\
        \x20   var self = this, late, two = this;\n\
        \x20   late = this;\n\
        \x20   two = c.other();\n\
        \x20   run(function () {\n\
        \x20     self.own(c);\n\
        \x20     late.up(c);\n\
        \x20     self.gone(c);\n\
        \x20   });\n\
        \x20   run(() => {\n\
        \x20     this.up(c);\n\
        \x20   });\n\
        \x20   run(function (self) {\n\
        \x20     self.up(c);\n\
        \x20     const me = this;\n\
        \x20     me.up(c);\n\
        \x20   });\n\
        \x20   two.up(c);\n\
        \x20   this.late = function () {};\n\
        \x20   this.late();\n\
        \x20 }\n})\n";
    let got = targets(&[
        ("lwc/list/list.js", lwc),
        ("aura/Box/Box.cmp", "<aura:component extends=\"c:Base\"/>\n"),
        ("aura/Box/BoxHelper.js", helper),
        (
            "aura/Box/BoxController.js",
            "({\n  go: function (c) {\n    this.own(c);\n    var s = this;\n\
             \x20   s.own(c);\n  }\n})\n",
        ),
        (
            "aura/Box/BoxRenderer.js",
            "({\n  render: function (c) {\n    this.own(c);\n  }\n})\n",
        ),
        ("aura/Base/Base.cmp", "<aura:component/>\n"),
        (
            "aura/Base/BaseHelper.js",
            "({\n\n  up: function (c) {}\n})\n",
        ),
        ("C.cls", "public class C {}\n"),
    ]);
    reaches(&got, "BoxHelper.js:4", &["own:2 high"]);
    reaches(&got, "BoxHelper.js:5", &["up:3 high"]);
    reaches(&got, "BoxHelper.js:6", &[]);
    reaches(&got, "BoxHelper.js:11", &["own:2 high"]);
    reaches(&got, "BoxHelper.js:12", &["up:3 high"]);
    reaches(&got, "BoxHelper.js:13", &[]);
    reaches(&got, "BoxHelper.js:16", &["up:3 high"]);
    reaches(&got, "BoxHelper.js:25", &["late:24 high"]);
    // Another object, which the helper's functions are not claimed for.
    for line in ["19", "21", "23"] {
        let at = format!("BoxHelper.js:{line}");
        let to = got.get(&at).cloned().unwrap_or_default();
        assert!(!to.iter().any(|t| t.ends_with(" high")), "{at}: {to:?}");
    }
    for at in [
        "BoxController.js:3",
        "BoxController.js:5",
        "BoxRenderer.js:3",
    ] {
        let to = got.get(at).cloned().unwrap_or_default();
        assert!(!to.iter().any(|t| t.ends_with(" high")), "{at}: {to:?}");
    }
}

/// An interface of the tree has the methods of the platform interface it
/// extends; both reach the class that implements the former.
#[test]
fn a_platform_interface_behind_one_of_the_tree() {
    let got = targets(&[
        ("Cb.cls", "public interface Cb extends Callable { }\n"),
        ("Plain.cls", "public interface Plain { }\n"),
        (
            "Impl.cls",
            "public class Impl implements Cb {\n\
             \x20 public Object call(String a, Map<String, Object> m) { return null; }\n}\n",
        ),
        (
            "Direct.cls",
            "public class Direct implements Callable, Plain {\n\n\
             \x20 public Object call(String a, Map<String, Object> m) { return null; }\n}\n",
        ),
        (
            "Use.cls",
            "public class Use {\n  void a(Cb c) {\n    c.call('x', null);\n\
             \x20   c.call('x');\n    c.toString();\n  }\n\
             \x20 void b(Callable c) {\n    c.call('x', null);\n  }\n\
             \x20 void d(Plain p) {\n    p.call('x', null);\n  }\n}\n",
        ),
    ]);
    reaches(&got, "Use.cls:3", &["Impl.call:2 medium"]);
    reaches(&got, "Use.cls:4", &[]);
    reaches(&got, "Use.cls:5", &[]);
    reaches(
        &got,
        "Use.cls:8",
        &["Direct.call:3 medium", "Impl.call:2 medium"],
    );
    let plain = got.get("Use.cls:11").cloned().unwrap_or_default();
    assert!(!plain.iter().any(|t| t.starts_with("Impl")), "{plain:?}");
}

#[test]
fn dead_code_follows_interfaces_in_any_case() {
    let tmp = TempDir::new().unwrap();
    write(
        tmp.path(),
        "classes/lib_ISend.cls",
        "public interface lib_ISend {\n  void send(String s);\n}\n",
    );
    write(
        tmp.path(),
        "classes/lib_Mail.cls",
        "public class lib_Mail implements LIB_isend, Comparable {\n\
         \x20 public void SEND(String s) { }\n\
         \x20 public Integer compareTo(Object o) { return 0; }\n\
         \x20 private void compare(Object o) { }\n\
         \x20 public Integer level { get { return 1; } }\n\
         \x20 public Integer spare { get { return 2; } }\n}\n",
    );
    write(
        tmp.path(),
        "classes/Run.cls",
        "public class Run {\n\
         \x20 @InvocableMethod\n  public static void go(List<String> l) {\n\
         \x20   lib_ISend s = Make.one();\n    s.send('x');\n\
         \x20   page.bind('level');\n  }\n}\n",
    );
    let found = dead(tmp.path());
    assert!(!found.iter().any(|n| n.contains("SEND")), "{found:?}");
    assert!(!found.iter().any(|n| n.contains("compareTo")), "{found:?}");
    assert!(found.iter().any(|n| n.ends_with(".compare")), "{found:?}");
    // A name in a string may bind the property.
    assert!(!found.iter().any(|n| n.contains("level")), "{found:?}");
    assert!(found.iter().any(|n| n.contains("spare")), "{found:?}");
}

/// `--fanout-cap 0` never guesses: the implementers of a platform
/// interface are a guess.
#[test]
fn a_platform_interface_reaches_no_implementer_at_cap_zero() {
    let tmp = TempDir::new().unwrap();
    write(
        tmp.path(),
        "classes/Job.cls",
        "public class Job implements Callable {\n\
         \x20 public Object call(String a, Map<String, Object> m) { return null; }\n}\n",
    );
    write(
        tmp.path(),
        "classes/Run.cls",
        "public class Run {\n  void go(Callable c) { c.call('x', null); }\n}\n",
    );
    let edges = |cap: &str| {
        let out = Command::cargo_bin("cgg")
            .unwrap()
            .args(["-t", "json", "--fanout-cap", cap])
            .arg(tmp.path())
            .output()
            .unwrap();
        let v: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
        v["edges"].as_array().unwrap().len()
    };
    assert_eq!(edges("0"), 0);
    assert_eq!(edges("8"), 1);
}
