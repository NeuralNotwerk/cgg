//! OCaml: calls written with `|>` and `@@`, through a functor's parameter
//! and through a first-class module, inside `let%test`, and the values a
//! module binds and reads (`--dead-code`).

use assert_cmd::Command;
use std::collections::BTreeSet;
use std::fs;
use tempfile::TempDir;

fn run(files: &[(&str, &str)], flags: &[&str]) -> serde_json::Value {
    let dir = TempDir::new().unwrap();
    for (name, body) in files {
        let p = dir.path().join(name);
        fs::create_dir_all(p.parent().unwrap()).unwrap();
        fs::write(p, body).unwrap();
    }
    let out = Command::cargo_bin("cgg")
        .unwrap()
        .arg(dir.path())
        .arg("-q")
        .args(flags)
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    serde_json::from_slice(&out.stdout).unwrap()
}

/// Every edge as `"caller -> line callee confidence"`.
fn edges(files: &[(&str, &str)], flags: &[&str]) -> BTreeSet<String> {
    let doc = run(files, &[&["-t", "json"], flags].concat());
    let node = |id: &serde_json::Value| &doc["callables"][id.as_str().unwrap()];
    let text = |v: &serde_json::Value| v.as_str().unwrap().to_string();
    doc["edges"]
        .as_array()
        .unwrap()
        .iter()
        .map(|e| {
            let dst = node(&e["dst"]);
            format!(
                "{} -> {}:{} {}",
                text(&node(&e["src"])["qualified_name"]),
                dst["start_line"],
                text(&dst["qualified_name"]),
                text(&e["confidence"])
            )
        })
        .collect()
}

/// What `--dead-code` reports.
fn dead(files: &[(&str, &str)]) -> BTreeSet<String> {
    let flags = [
        "--dead-code",
        "--dead-code-format",
        "json",
        "--dead-code-confidence",
        "low",
        "--no-graph",
    ];
    let doc = run(files, &flags);
    let findings = doc["findings"].as_array().unwrap();
    let name = |f: &serde_json::Value| f["qualified_name"].as_str().unwrap().to_string();
    findings.iter().map(name).collect()
}

fn set(names: &[&str]) -> BTreeSet<String> {
    names.iter().map(|s| s.to_string()).collect()
}

#[test]
fn pipes_call_their_function() {
    let got = edges(
        &[
            ("b.ml", "let out x = x\n"),
            (
                "a.ml",
                "let f x = x
let g x = x
module N = struct let f x = x end
let chain x = x |> f |> List.rev |> (g)
let back x = f @@ g @@ x
let path x = x |> N.f |> B.out
let once x = x |> f 1
let param f x = x |> f
let local x = let g y = y in x |> g
let compose x = x >>= f
",
            ),
        ],
        &[],
    );
    assert_eq!(
        got,
        set(&[
            "chain -> 1:f high",
            "chain -> 2:g high",
            "back -> 1:f high",
            "back -> 2:g high",
            "path -> 3:N::f high",
            "path -> 1:out high",
            "once -> 1:f high",
            "local -> 9:g high",
        ])
    );
}

const PREFIX: &str = "module type S = sig val g : int -> int end
module A = struct let g x = x end
module B = struct let g x = x end
";

fn functor_edges(rest: &str) -> BTreeSet<String> {
    edges(&[("a.ml", &format!("{PREFIX}{rest}"))], &[])
}

#[test]
fn a_functors_parameter_is_what_it_is_applied_to() {
    let make = "module Make (X : S) = struct let run n = X.g n end\n";
    // One application, but another file may write one: never certain.
    let one = format!("{make}module M = Make (A)\n");
    let to_a = set(&["Make::run -> 2:A::g medium"]);
    assert_eq!(functor_edges(&one), to_a);
    let two = format!("{one}module N = Make (B)\n");
    let both = set(&["Make::run -> 2:A::g medium", "Make::run -> 3:B::g medium"]);
    assert_eq!(functor_edges(&two), both);
    // The cap bounds the guess, and 0 refuses it.
    let file = [("a.ml", &*format!("{PREFIX}{two}"))];
    assert!(edges(&file, &["--fanout-cap", "0"]).is_empty());
    assert_eq!(edges(&file, &["--fanout-cap", "1"]), set(&[]));
    // Not applied: nothing.
    assert_eq!(functor_edges(make), set(&[]));
    // A module of the tree with no `g`, and one outside it.
    let rest = format!(
        "{make}module C = struct end\nmodule M = Make (C)\nmodule N = Make (Z)\n"
    );
    assert_eq!(functor_edges(&rest), set(&[]));
}

#[test]
fn a_functor_only_the_tree_applies_is_certain() {
    let body = format!(
        "{PREFIX}module Make (X : S) = struct let run n = X.g n end\nmodule M = Make (A)\n"
    );
    let certain = set(&["Make::run -> 2:A::g high"]);
    let program = ("dune", "(executable (name a))");
    let library = ("dune", "(library (name a))");
    assert_eq!(edges(&[program, ("a.ml", &body)], &[]), certain);
    let guess = set(&["Make::run -> 2:A::g medium"]);
    assert_eq!(edges(&[library, ("a.ml", &body)], &[]), guess);
    let hidden = ("a.mli", "val x : int\n");
    let shown = ("a.mli", "module Make (X : S) : sig end\n");
    assert_eq!(edges(&[library, ("a.ml", &body), hidden], &[]), certain);
    assert_eq!(edges(&[library, ("a.ml", &body), shown], &[]), guess);
    // An application whose functor cannot be read may be of this one.
    let more = format!("{body}module Other (F : T) = struct module Z = F.Make (B) end\n");
    assert_eq!(edges(&[program, ("a.ml", &more)], &[]), guess);
    // Two modules, or one whose `g` is not seen.
    let more = format!("{body}module N = Make (Missing)\n");
    assert_eq!(edges(&[program, ("a.ml", &more)], &[]), guess);
}

#[test]
fn parameters_are_followed_through_modules_and_functors() {
    // `include X`, `open X`, `X` handed on, and the second argument.
    let got = functor_edges(
        "module Gen (D : S) (X : S) = struct
  include X
  let own n = g n
  let other n = D.g n
end
module Make (X : S) = Gen (B) (X)
module M = Make (A)
let through n = M.g n
module Opens (X : S) = struct
  open X
  let run n = g n
  let std a b = compare a b
end
module C = struct let g x = x let compare a b = a end
module O = Opens (C)
",
    );
    assert_eq!(
        got,
        set(&[
            "Gen::own -> 2:A::g medium",
            "Gen::other -> 3:B::g medium",
            "through -> 2:A::g medium",
            "Opens::run -> 17:C::g medium",
        ])
    );
}

#[test]
fn a_functors_result_has_its_own_argument() {
    let make = "module Make (X : S) = struct include X let twice n = g (g n) end\n";
    let got = functor_edges(&format!(
        "{make}module M = Make (A)\nmodule N = Make (B)\nlet m x = M.g x\nlet n x = N.g x\n"
    ));
    assert!(got.contains("m -> 2:A::g medium"), "{got:?}");
    assert!(got.contains("n -> 3:B::g medium"), "{got:?}");
    assert!(!got.contains("m -> 3:B::g medium"), "{got:?}");
    assert!(!got.contains("n -> 2:A::g medium"), "{got:?}");
    assert!(got.contains("Make::twice -> 2:A::g medium"), "{got:?}");
    assert!(got.contains("Make::twice -> 3:B::g medium"), "{got:?}");
}

#[test]
fn first_class_modules_that_are_written_out() {
    let got = functor_edges(
        "let pattern (module M : S) = M.g 1
let unpack ~(m : (module S)) = let module M = (val m) in M.g 1
let calls () = pattern (module A); unpack ~m:(module B)
let choice c = let module M = (val (if c then (module A) else (module B)) : S) in M.g 1
let certain () = let (module M : S) = (module A) in M.g 1
let half c m = let module M = (val (if c then (module A) else m) : S) in M.g 1
let unknown m = let module M = (val m : S) in M.g 1
",
    );
    assert_eq!(
        got,
        set(&[
            "pattern -> 2:A::g medium",
            "unpack -> 3:B::g medium",
            "calls -> 4:pattern high",
            "calls -> 5:unpack high",
            "choice -> 2:A::g medium",
            "choice -> 3:B::g medium",
            "certain -> 2:A::g high",
            "half -> 2:A::g medium",
        ])
    );
}

/// A name an `open` of an unread module may bring is no function of a
/// module of the file that is not in scope.
#[test]
fn a_function_out_of_scope_is_not_an_opened_modules() {
    let got = functor_edges(
        "module Make (X : S) = struct open X let run n = helper n end
module Un = struct let helper x = x end
",
    );
    assert_eq!(got, set(&[]));
}

#[test]
fn inline_tests_are_callables() {
    let src = "let one x = x
let two x = x
let three x = x
let four x = x
let unused x = x
let%test \"one\" = one 1 = 1
let%test _ = two 1 = 1
let%test_unit \"three\" = ignore (three 1)
let%expect_test \"four\" =
  print_int (four 1);
  [%expect {| 1 |}]
let%test_module \"m\" = (module struct
  let five x = x
  let%test \"in\" = five 1 = 1
end)
";
    assert_eq!(
        edges(&[("a.ml", src)], &[]),
        set(&[
            "test_at_6 -> 1:one high",
            "test_at_7 -> 2:two high",
            "test_unit_at_8 -> 3:three high",
            "expect_test_at_9 -> 4:four high",
            "test_at_14 -> 13:five high",
        ])
    );
    // What only tests call is no finding of an ordinary report.
    assert_eq!(dead(&[("a.ml", src)]), set(&["unused"]));
}

#[test]
fn values_that_are_read_are_not_dead() {
    let files = [
        (
            "a.ml",
            "let get p h = (p, h)
let handler _ = 1
let routes = [ get \"/\" handler ]
let limit = 3
let label = \"x\"
let unread = make ()
let shadowed = 1
let start ~label r = (label, r)
let pick c = if c then handler else handler
let go shadowed = start ~label routes; shadowed
let () = ignore (go, pick)
",
        ),
        ("b.ml", "let () = print_int A.limit\n"),
    ];
    assert_eq!(dead(&files), set(&["unread", "shadowed"]));
    // The reads are the report's: no edge of the default graph.
    let got = edges(&files, &[]);
    assert_eq!(
        got,
        set(&["routes -> 1:get high", "go -> 8:start high"]),
        "{got:?}"
    );
}

/// `let _ = …` and the value of an unread `let` run when the module is
/// loaded.
#[test]
fn what_a_module_runs_when_loaded_is_live() {
    let src =
        "let start () = 1\nlet make () = 2\nlet _ = start ()\nlet unread = make ()\n";
    assert_eq!(dead(&[("a.ml", src)]), set(&["unread"]));
}

#[test]
fn a_module_handed_outside_the_tree_is_used() {
    let src = "module Key = struct
  let compare a b = a - b
end
module Base = struct let hash x = x end
module Both = struct include Base let equal a b = a = b end
module Alone = struct let lost x = x end
module M = Map.Make (Key)
module Wrap (K : S) = struct module H = Hashtbl.Make (K) end
module W = Wrap (Both)
let () = register (module Packed)
";
    assert_eq!(dead(&[("a.ml", src)]), set(&["Alone::lost"]));
}
