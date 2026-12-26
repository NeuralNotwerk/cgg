//! Nix: names by scope, attribute sets, files loaded by path, and the
//! callable a file is.

use std::fs;
use std::path::Path;

use assert_cmd::prelude::*;
use std::process::Command;
use tempfile::TempDir;

fn run(files: &[(&str, &str)], args: &[&str]) -> serde_json::Value {
    let dir = TempDir::new().unwrap();
    for (rel, body) in files {
        let p = dir.path().join(rel);
        fs::create_dir_all(p.parent().unwrap_or(Path::new("."))).unwrap();
        fs::write(p, body).unwrap();
    }
    let out = Command::cargo_bin("cgg")
        .expect("cgg binary")
        .args(args)
        .args(["--jobs", "1"])
        .arg(dir.path())
        .assert()
        .success();
    serde_json::from_slice(&out.get_output().stdout).expect("json")
}

/// The edges of `files`, one `file:line -> file:line name confidence` each,
/// are `want` and no others.
#[track_caller]
fn edges_with(files: &[(&str, &str)], flags: &[&str], want: &[&str]) {
    let mut args = vec!["-t", "json", "--no-entry-nodes"];
    args.extend(flags);
    let doc = run(files, &args);
    let node = |id: &serde_json::Value| &doc["callables"][id.as_str().unwrap_or("")];
    let file = |n: &serde_json::Value| {
        let path = &doc["files"][n["file"].as_str().unwrap_or("")]["path"];
        let path = path.as_str().unwrap_or("").replace('\\', "/");
        let known = files.iter().map(|(f, _)| *f);
        known
            .filter(|f| path.ends_with(&format!("/{f}")))
            .max_by_key(|f| f.len())
            .unwrap_or("")
    };
    let mut got: Vec<String> = doc["edges"]
        .as_array()
        .unwrap()
        .iter()
        .map(|e| {
            format!(
                "{}:{} -> {}:{} {} {}",
                file(node(&e["src"])),
                e["site_line"],
                file(node(&e["dst"])),
                node(&e["dst"])["start_line"],
                node(&e["dst"])["qualified_name"].as_str().unwrap_or(""),
                e["confidence"].as_str().unwrap_or("")
            )
        })
        .collect();
    got.sort();
    let mut want: Vec<String> = want.iter().map(|w| w.to_string()).collect();
    want.sort();
    assert_eq!(got, want);
}

#[track_caller]
fn edges(files: &[(&str, &str)], want: &[&str]) {
    edges_with(files, &[], want);
}

/// The functions `--dead-code` reports, at any confidence.
fn dead(files: &[(&str, &str)]) -> Vec<String> {
    let args =
        "--no-graph --dead-code --dead-code-format json --dead-code-confidence low";
    let doc = run(files, &args.split(' ').collect::<Vec<_>>());
    let mut names: Vec<String> = doc["findings"]
        .as_array()
        .unwrap()
        .iter()
        .map(|f| f["qualified_name"].as_str().unwrap_or("").to_string())
        .collect();
    names.sort();
    names
}

/// A set's attributes are not in scope of one another, a `rec` set's and a
/// `let`'s are; the innermost binding of a name wins.
#[test]
fn a_bare_name_is_what_its_scope_binds() {
    edges(
        &[(
            "a.nix",
            "{
  f = x: x;
  notInScope = v: f v;
  r = rec {
    g = x: x;
    h = v: g v;
  };
  outer = v:
    let g = z: z;
    in g v;
  other = v:
    let g = z: z;
    in g v;
  none = v: g v;
  param = g: g 1;
}
",
        )],
        &[
            "a.nix:10 -> a.nix:9 g high",
            "a.nix:13 -> a.nix:12 g high",
            "a.nix:6 -> a.nix:5 r.g high",
        ],
    );
}

/// A function of a `let` nested in another shares its name with the file's.
#[test]
fn a_nested_function_does_not_hide_the_files_own() {
    edges(
        &[(
            "a.nix",
            "let
  outer = y:
    let helper = z: z;
    in helper y;
  helper = x: x;
in {
  a = v: helper v;
  b = v: outer v;
}
",
        )],
        &[
            "a.nix:4 -> a.nix:3 helper high",
            "a.nix:7 -> a.nix:5 helper high",
            "a.nix:8 -> a.nix:2 outer high",
        ],
    );
}

/// `with e;` gives the names no scope binds, the innermost set first.
#[test]
fn with_yields_to_every_binding() {
    edges(
        &[
            (
                "a.nix",
                "let
  x = import ./b.nix;
in {
  k = with x; v: g v;
  m = with x;
    let g = y: y;
    in g 1;
  n = v:
    with x;
    let g = y: y;
    in g v;
  p = with x; v: with { g = z: z; }; g v;
  q = with x; { lib }: with lib; g 1;
  r = with x; g: g 1;
}
",
            ),
            ("b.nix", "{\n  g = v: v;\n}\n"),
        ],
        &[
            "a.nix:11 -> a.nix:10 g high",
            "a.nix:12 -> a.nix:12 g high",
            // `lib` may have a `g`.
            "a.nix:13 -> b.nix:2 g medium",
            "a.nix:4 -> b.nix:2 g high",
        ],
    );
}

#[test]
fn every_way_to_write_a_function_and_a_call() {
    edges(
        &[(
            "a.nix",
            "let
  paren = (x: x);
  inLet = let k = 1; in x: x;
  inWith = with lib; x: x;
  asserted = assert true; x: x;
  either = if true then (x: x) else (y: y);
  \"quoted\" = x: x;
  s = { f = x: x; };
  add = a: b: a;
  inc = add 1;
  functor = { __functor = self: x: x; };
in {
  a = v: paren v;
  b = v: inLet v;
  c = v: inWith v;
  d = v: asserted v;
  e = v: either v;
  f = v: quoted v;
  g = v: (s.f or null) v;
  h = v: s.\"f\" v;
  i = v: (s).f v;
  j = v: (paren) v;
  k = v: inc v;
  l = v: functor v;
  m = v: v |> paren |> inLet;
  n = v: paren <| inLet <| v;
  o = v: v |> add 1;
}
",
        )],
        &[
            "a.nix:13 -> a.nix:2 paren high",
            "a.nix:14 -> a.nix:3 inLet high",
            "a.nix:15 -> a.nix:4 inWith high",
            "a.nix:16 -> a.nix:5 asserted high",
            "a.nix:17 -> a.nix:6 either high",
            "a.nix:18 -> a.nix:7 quoted high",
            "a.nix:19 -> a.nix:8 s.f high",
            "a.nix:20 -> a.nix:8 s.f high",
            "a.nix:21 -> a.nix:8 s.f high",
            "a.nix:22 -> a.nix:2 paren high",
            "a.nix:23 -> a.nix:9 add high",
            "a.nix:24 -> a.nix:11 functor.__functor high",
            "a.nix:25 -> a.nix:2 paren high",
            "a.nix:25 -> a.nix:3 inLet high",
            "a.nix:26 -> a.nix:2 paren high",
            "a.nix:26 -> a.nix:3 inLet high",
            "a.nix:27 -> a.nix:9 add high",
        ],
    );
}

/// A pipe in a string or a comment is text; `->` and `||` are no pipes.
#[test]
fn a_pipe_is_read_only_as_an_operator() {
    edges(
        &[(
            "a.nix",
            "let f = x: x; in {
  a = v: \"x |> y ${v |> f}\"; # |> f
  b = v: f -> true;
  c = v: f || v;
  d = v: '' <| ${v} '';
}
",
        )],
        &["a.nix:2 -> a.nix:1 f high"],
    );
}

/// The right side of `//` wins, unless it lacks the name.
#[test]
fn an_updated_set_has_the_functions_of_both() {
    edges(
        &[(
            "a.nix",
            "{ unknown }:
let
  a = { f = x: x; };
  b = a // {
    f = y: y;
  };
  c = a // unknown;
  g = a // { f = 1; };
in {
  t1 = v: b.f v;
  t2 = v: c.f v;
  t3 = v: (b // { h = 1; }).f v;
  t4 = v: g.f v;
}
",
        )],
        &[
            "a.nix:10 -> a.nix:5 f high",
            "a.nix:11 -> a.nix:3 a.f medium",
            "a.nix:12 -> a.nix:5 f high",
        ],
    );
}

/// `import` of a literal path is that file, through a directory's
/// `default.nix` and whatever arguments; a `let` of the file is not one of
/// its attributes.
#[test]
fn an_imported_set_is_that_files() {
    let main = "let
  x = import ./x.nix;
  y = import ./y { };
  inherit (y) g;
in {
  a = v: x.f v;
  b = v: y.f v;
  c = v: (import ./x.nix).f v;
  d = v: x.s.deep v;
  e = v: g v;
  f = v: x.private v;
  h = v: x.shown v;
}
";
    edges(
        &[
            ("main.nix", main),
            (
                "x.nix",
                "let
  private = x: x;
  shown = x: x;
in {
  inherit shown;
  f = x: private x;
  s.deep = x: x;
}
",
            ),
            ("y/default.nix", "{ }: {\n  f = x: x;\n  g = x: x;\n}\n"),
            ("z/x.nix", "{ f = x: x; }\n"),
        ],
        &[
            "main.nix:10 -> y/default.nix:3 g high",
            "main.nix:12 -> x.nix:3 shown high",
            "main.nix:6 -> x.nix:6 f high",
            "main.nix:7 -> y/default.nix:2 f high",
            "main.nix:8 -> x.nix:6 f high",
            "main.nix:9 -> x.nix:7 s.deep high",
            "x.nix:6 -> x.nix:2 private high",
        ],
    );
}

const MODULES: &[(&str, &str)] = &[
    (
        "flake.nix",
        "{
  outputs = { self, nixpkgs }: {
    nixosModules.default = import ./module.nix;
    overlays.default = import ./overlay.nix;
    nixosConfigurations.h = nixpkgs.lib.nixosSystem {
      modules = [ ./module.nix ];
    };
  };
}
",
    ),
    (
        "module.nix",
        "{ config, lib, pkgs, ... }:
let mk = x: x;
in {
  imports = [
    ./hw
    ./data.nix
    ./missing.nix
    <nixpkgs/x.nix>
  ];
  a = mk 1;
  b = pkgs.callPackage ./pkg.nix { };
  c = pkgs.tool 1;
}
",
    ),
    ("hw/default.nix", "{ ... }: { }\n"),
    ("data.nix", "{ a = 1; }\n"),
    ("pkg.nix", "{ stdenv }: stdenv.mkDerivation { }\n"),
    (
        "overlay.nix",
        "final: prev: {
  tool = x: final.helper x;
  helper = x: prev.helper x;
}
",
    ),
];

/// A file that is a function is a callable, called by what loads it by its
/// path; one that is a set is none.
#[test]
fn a_file_that_is_a_function_is_a_callable() {
    edges(
        MODULES,
        &[
            "flake.nix:3 -> module.nix:1 module.nix high",
            "flake.nix:4 -> overlay.nix:1 overlay.nix high",
            "flake.nix:6 -> module.nix:1 module.nix high",
            "module.nix:10 -> module.nix:2 mk high",
            "module.nix:11 -> pkg.nix:1 pkg.nix high",
            // The overlay's functions are `pkgs`'.
            "module.nix:12 -> overlay.nix:2 tool medium",
            "module.nix:5 -> hw/default.nix:1 hw/default.nix high",
            // `final` is the set with the overlay in it, `prev` without.
            "overlay.nix:2 -> overlay.nix:3 helper medium",
        ],
    );
}

/// Whatever loads a file from outside the tree is not in it: no file is
/// dead, nor what it calls.
#[test]
fn a_file_nothing_names_is_not_dead() {
    let mut files = MODULES.to_vec();
    files.push((
        "alone.nix",
        "{ lib }:\nlet used = x: x; unused = x: x; in { a = used 1; }\n",
    ));
    assert_eq!(dead(&files), ["outputs", "unused"]);
}

/// A function handed over by name is used.
#[test]
fn a_function_used_as_a_value_is_not_dead() {
    let files = &[(
        "a.nix",
        "{ lib }:
let
  mapped = x: x;
  shown = x: x;
  given = x: x;
  unused = x: x;
in {
  inherit shown;
  a = map mapped [ 1 ];
  b.apply = given;
}
",
    )];
    assert_eq!(dead(files), ["unused"]);
    edges(files, &[]);
    edges_with(
        files,
        &["--reference-edges"],
        &[
            "a.nix:10 -> a.nix:5 given high",
            "a.nix:8 -> a.nix:4 shown high",
            "a.nix:9 -> a.nix:3 mapped high",
        ],
    );
}

/// `lib`, `pkgs` and `config` are not the tree's: a function through one is
/// the one written in the set or file the path names, or none.
#[test]
fn a_path_from_outside_names_the_set_it_ends_in() {
    edges(
        &[
            (
                "m.nix",
                "{ config, lib, pkgs, mine, ... }:
let format = pkgs.formats.json { };
in {
  a = lib.my.strings.quote 1;
  b = lib.quote 1;
  c = format.generate 1;
  d = builtins.quote 1;
  e = pkgs.x.override { };
  f = mine.quote 1;
}
",
            ),
            ("lib/default.nix", "{ strings = import ./strings.nix; }\n"),
            ("lib/strings.nix", "{\n  quote = x: x;\n}\n"),
            (
                "other/gen.nix",
                "{\n  generate = x: x;\n  override = x: x;\n}\n",
            ),
        ],
        &[
            "m.nix:4 -> lib/strings.nix:2 quote medium",
            "m.nix:9 -> lib/strings.nix:2 quote medium",
        ],
    );
}

/// A parameter hides the set of its name, and `args.f` is no function of
/// the file.
#[test]
fn a_parameter_is_not_the_files_set_of_its_name() {
    edges(
        &[(
            "a.nix",
            "let
  f = x: x;
  my = { f = x: x; };
in {
  a = v: my.f v;
  b = my: my.f 1;
  c = args@{ f, ... }: args.f 1;
  d = builtins.f 1;
}
",
        )],
        &["a.nix:5 -> a.nix:3 my.f high"],
    );
}

/// A function is reached by the attribute that holds it, not only by the
/// name it was bound to.
#[test]
fn a_function_is_known_by_the_attributes_that_hold_it() {
    edges(
        &[
            (
                "stubs.nix",
                "{ lib, ... }:
let
  make = x: x;
  private = x: x;
in {
  lib.test.mkStub = make;
}
",
            ),
            (
                "use.nix",
                "{ config, ... }: {
  a = config.lib.test.mkStub 1;
  b = config.lib.test.private 1;
  c = config.lib.other.mkStub 1;
}
",
            ),
        ],
        &["use.nix:2 -> stubs.nix:3 make medium"],
    );
}
