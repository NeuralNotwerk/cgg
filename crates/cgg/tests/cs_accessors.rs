//! `--dead-code` and C# accessors: one whose property some C# file names is
//! withheld and keeps what it calls alive; one nothing names is reported.
//! The graph is the same either way.

use std::collections::BTreeSet;
use std::fs;

use cgg::{RunOptions, analyze};
use cgg_core::deadcode::SuppressionReason;

const BOX: &str = "public class Box {
    public int Size { get { return Measure(); } set { Store(value); } }
    public int Gone { get { return Lost(); } }
    public string Auto { get; set; }
    public string Unset { get; set; }
    public int this[int i] { get { return At(i); } }
    public event System.Action Moved { add { Hook(value); } remove { } }
    static int Measure() { return 1; }
    static void Store(int n) { }
    static int Lost() { return 2; }
    static int At(int i) { return i; }
    static void Hook(System.Action a) { }
}
";

/// `line:name` of each finding, and the accessors withheld as used.
fn dead(files: &[(&str, &str)]) -> (BTreeSet<String>, u32) {
    let td = tempfile::TempDir::new().unwrap();
    for (name, body) in files {
        fs::write(td.path().join(name), body).unwrap();
    }
    let mut opts = RunOptions::new(vec![td.path().to_path_buf()]);
    opts.dead_code = true;
    let report = analyze(&opts).expect("analyze").dead_code.expect("report");
    let findings = report
        .findings
        .iter()
        .map(|f| format!("{}:{}", f.start_line, f.simple_name))
        .collect();
    let withheld = report
        .summary
        .withheld
        .iter()
        .filter(|w| w.reason == SuppressionReason::PropertyUsedByName)
        .map(|w| w.would_have_reported)
        .sum();
    (findings, withheld)
}

fn set(names: &[&str]) -> BTreeSet<String> {
    names.iter().map(|n| n.to_string()).collect()
}

#[test]
fn an_accessor_is_dead_only_when_nothing_names_its_property() {
    let user = "public class P { static void Main() { var b = new Box();
        System.Console.WriteLine(b.Size + b[1]); b.Auto = \"x\"; b.Moved += null; One(); }
        static void One() { Two(); } static void Two() { Three(); }
        static void Three() { Four(); } static void Four() { } }\n";
    let (found, withheld) = dead(&[("Box.cs", BOX), ("P.cs", user)]);
    assert_eq!(
        found,
        // `Size` is read and never assigned, so its setter is unused; an
        // auto-property is one declaration, used or not.
        set(&["2:set", "3:get", "5:get", "5:set", "9:Store", "10:Lost"]),
    );
    // Size's getter, Auto's two, the indexer's and the event's two.
    assert_eq!(withheld, 6);
}

#[test]
fn a_view_and_a_reflective_name_are_uses() {
    let page = "@model Box\n<b>@Model.Gone</b>\n";
    let user =
        "public class P { static void Main() { typeof(Box).GetProperty(\"Unset\"); } }\n";
    let (found, _) = dead(&[("Box.cs", BOX), ("V.cshtml", page), ("P.cs", user)]);
    for live in ["3:get", "5:get", "5:set", "10:Lost"] {
        assert!(!found.contains(live), "{live}: {found:?}");
    }
    for unused in ["2:get", "2:set", "4:get", "6:get"] {
        assert!(found.contains(unused), "{unused}: {found:?}");
    }
}

/// A property read is no edge of the default graph, nor of the graph a
/// dead-code run draws.
#[test]
fn a_property_read_draws_no_edge() {
    let td = tempfile::TempDir::new().unwrap();
    let user =
        "public class P { static int Main() { var b = new Box(); return b.Size; } }\n";
    fs::write(td.path().join("Box.cs"), BOX).unwrap();
    fs::write(td.path().join("P.cs"), user).unwrap();
    for dead in [false, true] {
        let mut opts = RunOptions::new(vec![td.path().to_path_buf()]);
        opts.dead_code = dead;
        let g = analyze(&opts).expect("analyze").graph;
        assert!(g.edges.iter().all(|e| {
            g.callables
                .get(&e.dst)
                .is_none_or(|c| !matches!(c.simple_name.as_str(), "get" | "set"))
        }));
    }
}
