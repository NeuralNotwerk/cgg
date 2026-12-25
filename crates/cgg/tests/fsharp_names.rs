//! What a name means in F#: pipes, the modules an `open` brings in, module
//! abbreviations, the types members belong to, and a file that does not
//! parse.

use super::everyday_calls::{dead, edges, run};
use std::collections::BTreeSet;

fn set(v: &[&str]) -> BTreeSet<String> {
    v.iter().map(|s| s.to_string()).collect()
}

/// The callees (with confidence) of `caller`.
fn from(files: &[(&str, &str)], caller: &str) -> BTreeSet<String> {
    let head = format!("{caller} -> ");
    edges(files)
        .iter()
        .filter_map(|e| e.strip_prefix(&head).map(str::to_string))
        .collect()
}

/// `caller`'s calls in one file, as the callee's first line.
fn lines(src: &str, caller: &str) -> Vec<u64> {
    let doc = run(&[("A.fs", src)], &["-t", "json", "--no-entry-nodes"]);
    let node = |id: &serde_json::Value| &doc["callables"][id.as_str().unwrap()];
    let mut out: Vec<u64> = doc["edges"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|e| node(&e["src"])["qualified_name"] == caller)
        .map(|e| node(&e["dst"])["start_line"].as_u64().unwrap())
        .collect();
    out.sort_unstable();
    out
}

/// Every callable's name and first and last line.
fn defs(src: &str) -> BTreeSet<(String, u64, u64)> {
    let doc = run(&[("A.fs", src)], &["-t", "json", "--no-entry-nodes"]);
    doc["callables"]
        .as_object()
        .unwrap()
        .values()
        .map(|c| {
            (
                c["qualified_name"].as_str().unwrap().to_string(),
                c["start_line"].as_u64().unwrap(),
                c["end_line"].as_u64().unwrap(),
            )
        })
        .collect()
}

#[test]
fn a_pipe_calls_what_it_feeds() {
    let src = "module A\nlet f x = x\nlet g a b = a\nlet h a b c = a\n\
               let one x = x |> f\nlet two x = (x, x) ||> g\n\
               let three x = (x, x, x) |||> h\nlet back x = f <| x\n\
               let part x = x |> g 1\nlet m x = x |> List.map f\n\
               let none x = x |> ignore\n";
    let files = [("A.fs", src)];
    assert_eq!(from(&files, "A.one"), set(&["A.f high"]));
    assert_eq!(from(&files, "A.two"), set(&["A.g high"]));
    assert_eq!(from(&files, "A.three"), set(&["A.h high"]));
    assert_eq!(from(&files, "A.back"), set(&["A.f high"]));
    assert_eq!(from(&files, "A.part"), set(&["A.g high"]));
    // `f` is an argument here, not called by the pipe.
    assert_eq!(from(&files, "A.m"), set(&[]));
    assert_eq!(from(&files, "A.none"), set(&[]));
}

#[test]
fn an_open_brings_in_its_module_and_no_other() {
    let lib = (
        "L.fs",
        "namespace App\nmodule One =\n    let f x = x\n    let only x = x\n\
         module Two =\n    let f x = x\n\
         module Far =\n    let g x = x\n\
         [<AutoOpen>]\nmodule Auto =\n    let auto x = x\n",
    );
    let user = (
        "U.fs",
        "module App.User\nopen App.One\nopen App.Two\nlet a x = f x\n\
         let b x = only x\nlet c x = g x\nlet d x = auto x\n",
    );
    let files = [lib, user];
    assert_eq!(from(&files, "App.User.a"), set(&["App.Two.f high"]), "last");
    assert_eq!(from(&files, "App.User.b"), set(&["App.One.only high"]));
    assert_eq!(from(&files, "App.User.c"), set(&[]), "not opened");
    assert_eq!(from(&files, "App.User.d"), set(&["App.Auto.auto high"]));
    // An `open` in a nested module ends with it.
    let user = (
        "U.fs",
        "module User\nmodule In =\n    open App.One\n    let a x = f x\n\
         module Out =\n    let b x = f x\n",
    );
    let files = [lib, user];
    assert_eq!(from(&files, "User.In.a"), set(&["App.One.f high"]));
    assert_eq!(from(&files, "User.Out.b"), set(&[]));
}

#[test]
fn an_abbreviation_reaches_a_dotted_module() {
    let lib = (
        "L.fs",
        "namespace App\nmodule Deep =\n    let f x = x\n\
         module Other =\n    let f x = x\n    let g x = x\n",
    );
    let user = (
        "U.fs",
        "module User\nmodule D = App.Deep\nlet g = App.Other.g\n\
         let a x = D.f x\nlet b x = g x\n",
    );
    let files = [lib, user];
    assert_eq!(from(&files, "User.a"), set(&["App.Deep.f high"]));
    assert_eq!(from(&files, "User.b"), set(&["App.Other.g high"]));
}

#[test]
fn a_value_hides_an_opened_function() {
    let lib = ("L.fs", "module Lib\nlet f x = x\nlet g x = x\n");
    let user = (
        "U.fs",
        "module User\nopen Lib\nlet f = List.head []\nlet a x = f x\nlet b x = g x\n",
    );
    let files = [lib, user];
    assert_eq!(from(&files, "User.a"), set(&[]));
    assert_eq!(from(&files, "User.b"), set(&["Lib.g high"]));
}

#[test]
fn only_a_recursive_let_calls_itself() {
    let src = "module A\nlet f x = x\nlet outer () =\n    let f = fun y -> f y\n    f 1\n\
               let rec loop x = loop x\nlet string x = string x\n\
               let rec even x = odd x\nand odd x = even x\n";
    assert_eq!(lines(src, "A.f"), [2], "the `f` before it");
    assert_eq!(lines(src, "A.outer"), [4]);
    assert_eq!(lines(src, "A.loop"), [6]);
    assert_eq!(lines(src, "A.string"), [0u64; 0]);
    assert_eq!(lines(src, "A.even"), [9]);
    assert_eq!(lines(src, "A.odd"), [8]);
    // Every function of a `module rec` sees itself.
    assert_eq!(lines("module rec A\nlet f x = f x\n", "A.f"), [2]);
}

#[test]
fn members_belong_to_every_kind_of_type() {
    let src = "module A\ntype R = { X: int } with\n    member r.Go() = 1\n\
               type U =\n    | C of int\n    static member Make(x) = C x\n\
               type Box<'T>(v: 'T) =\n    member _.Get() = v\n\
               let a () = U.Make 1\n";
    let names: Vec<String> = defs(src).into_iter().map(|d| d.0).collect();
    for want in ["R.Go", "U.Make", "Box.Get", "Box.Box"] {
        assert!(names.iter().any(|n| n == want), "{want}: {names:?}");
    }
    assert_eq!(from(&[("A.fs", src)], "A.a"), set(&["U.Make high"]));
}

#[test]
fn an_extension_does_not_outrank_the_types_own_member() {
    let src = "module A\ntype Environment with\n    static member Get(v, d) =\n\
               \x20       match Environment.Get v with\n        | null -> d\n        | x -> x\n\
               type T = { X: int }\ntype T with\n    static member Mk(v) = { X = v }\n\
               let own () = T.Mk 1\nlet outside () = Environment.Get(1, 2)\n";
    let files = [("A.fs", src)];
    assert_eq!(from(&files, "A.own"), set(&["T.Mk high"]));
    assert_eq!(from(&files, "A.outside"), set(&["Environment.Get medium"]));
}

#[test]
fn a_member_of_a_value_is_never_a_let() {
    let src = "module A\nlet className x = x\nlet a () = prop.className 1\n\
               let b () = A.className 1\n";
    let files = [("A.fs", src)];
    assert_eq!(from(&files, "A.a"), set(&[]));
    assert_eq!(from(&files, "A.b"), set(&["A.className high"]));
}

#[test]
fn an_abstract_slot_leads_to_what_implements_it() {
    let src = "module A\ntype I =\n    abstract Run : int -> int\n    abstract Name : string\n\
               type Impl() =\n    interface I with\n        member _.Run x = x\n        \
               member _.Name = \"\"\n    member _.Unused() = 1\n\
               [<EntryPoint>]\nlet main argv =\n    let i : I = Impl()\n    i.Run 1\n";
    assert!(defs(src).iter().any(|d| d.0 == "I.Run"), "{:?}", defs(src));
    assert!(!defs(src).iter().any(|d| d.0 == "I.Name"), "a property");
    let d = dead(&[("A.fs", src)]);
    assert!(!d.keys().any(|n| n.contains("Run")), "{d:?}");
    assert!(d.keys().any(|n| n.contains("Unused")), "{d:?}");
}

#[test]
fn a_file_that_does_not_parse_keeps_its_modules() {
    let src = "module Top.Mod\nlet bad = ( ! ]\nmodule Inner =\n    let f x = x\n\
               let g x = Inner.f x\n";
    let user = "module User\nlet a x = Top.Mod.g x\nlet b x = Top.Mod.Inner.f x\n";
    let files = [("A.fs", src), ("U.fs", user)];
    assert_eq!(
        from(&files, "Top.Mod.g"),
        set(&["Top.Mod.Inner.f high"]),
        "{:?}",
        defs(src)
    );
    assert_eq!(from(&files, "User.a"), set(&["Top.Mod.g high"]));
    assert_eq!(from(&files, "User.b"), set(&["Top.Mod.Inner.f high"]));
    // A `let` the parser runs into the next one ends where that starts.
    let src = "module B\nlet label x =\n    let by =\n        |> Option.defaultValue 1\n\
               let span y =\n    match y with\n    | Ok _ ->\n        | Error e -> e\n";
    let d = defs(src);
    let end = |n: &str| d.iter().find(|d| d.0 == n).map(|d| d.2);
    assert_eq!(end("B.label"), Some(4), "{d:?}");
    assert_eq!(end("B.span"), Some(8), "{d:?}");
}

/// The paths of the files `caller`'s calls lead to, with the confidence.
fn targets(files: &[(&str, &str)], caller: &str) -> Vec<String> {
    let doc = run(files, &["-t", "json", "--no-entry-nodes"]);
    let node = |id: &serde_json::Value| &doc["callables"][id.as_str().unwrap()];
    let mut out: Vec<String> = doc["edges"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|e| node(&e["src"])["qualified_name"] == caller)
        .map(|e| {
            let file = node(&e["dst"])["file"].as_str().unwrap();
            let path = doc["files"][file]["path"].as_str().unwrap();
            let project = path.rsplit('/').nth(1).unwrap();
            format!("{project} {}", e["confidence"].as_str().unwrap())
        })
        .collect();
    out.sort_unstable();
    out
}

#[test]
fn a_module_two_projects_declare_is_the_callers_own_copy() {
    let lib = "module Common\nlet go x = x\n";
    let files = [
        ("src/A/Common.fs", lib),
        (
            "src/A/sub/M.fs",
            "module MA\nopen Common\nlet r () = go 1\n",
        ),
        ("src/B/Common.fs", lib),
        ("src/B/sub/M.fs", "module MB\nlet r () = Common.go 1\n"),
        (
            "test/T.fs",
            "module T\nopen Common\nlet r () = go 1\nlet q () = Common.go 1\n",
        ),
    ];
    assert_eq!(targets(&files, "MA.r"), ["A medium"]);
    assert_eq!(targets(&files, "MB.r"), ["B medium"]);
    // No copy is nearer: both stay candidates.
    assert_eq!(targets(&files, "T.r"), ["A medium", "B medium"]);
    assert_eq!(targets(&files, "T.q"), ["A medium", "B medium"]);
}

#[test]
fn two_extensions_of_one_type_are_not_copies() {
    let files = [
        (
            "lib/T.fs",
            "namespace L\ntype T() =\n    member _.A() = 1\n",
        ),
        (
            "app/X/E.fs",
            "module EX\nopen L\ntype T with\n    static member from(x: int) = x\n",
        ),
        (
            "app/Y/E.fs",
            "module EY\nopen L\ntype T with\n    static member from(x: string) = x\n",
        ),
        (
            "app/Y/sub/U.fs",
            "module U\nopen L\nopen EX\nopen EY\nlet r () = T.from 1\n",
        ),
    ];
    assert_eq!(targets(&files, "U.r"), ["X medium", "Y medium"]);
}

/// The callables a rule enters.
fn entered(src: &str, rule: &str) -> BTreeSet<String> {
    let doc = run(&[("A.fs", src)], &["-t", "json"]);
    let name = |id: &serde_json::Value| {
        doc["callables"][id.as_str().unwrap()]["qualified_name"]
            .as_str()
            .unwrap()
            .to_string()
    };
    doc["edges"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|e| name(&e["src"]).contains(rule))
        .map(|e| name(&e["dst"]))
        .collect()
}

#[test]
fn entry_points_and_tests_are_entered() {
    let src = "module P\nlet run a = 0\n[<EntryPoint>]\nlet start argv = run argv\n";
    assert_eq!(entered(src, "fsharp-entrypoint"), set(&["P.start"]));
    let plain = "module P\nopen System\nlet start argv = 0\n";
    assert_eq!(entered(plain, "fsharp-entrypoint"), set(&[]));
    for (open, attribute) in [
        ("Xunit", "Fact"),
        ("Xunit", "Theory; InlineData(1)"),
        ("FsCheck.Xunit", "Property"),
        ("FsCheck.NUnit", "Property(MaxTest = 10)"),
        ("NUnit.Framework", "Test"),
        ("Microsoft.VisualStudio.TestTools.UnitTesting", "TestMethod"),
    ] {
        let src = format!(
            "module T\nopen {open}\n[<{attribute}>]\nlet t () = ()\nlet no () = ()\n"
        );
        assert_eq!(entered(&src, "fsharp-nunit"), set(&["T.t"]), "{attribute}");
        let d = dead(&[("A.fs", src.as_str())]);
        assert!(!d.keys().any(|n| n.contains("T.t")), "{attribute}: {d:?}");
    }
    let other = "module T\nopen Foo.Bar\n[<Property>]\nlet t () = ()\n";
    assert_eq!(entered(other, "fsharp-nunit"), set(&[]));
}

#[test]
fn a_function_passed_by_name_or_assigned_is_not_dead() {
    let src = "module P\nlet used = fun x -> x\n[<EntryPoint>]\nlet main argv =\n    \
               let one = fun x -> used x\n    let two = fun x -> x\n    let three = fun x -> x\n    \
               let four = fun x -> x\n    run (onMatch = one)\n    \
               Box.Box<int>(1, onChange = two, z = 3)\n    el.onclick <- three\n    0\n";
    let d = dead(&[("P.fs", src)]);
    let d: Vec<&str> = d.keys().map(String::as_str).collect();
    assert_eq!(d, ["P.four"]);
}
