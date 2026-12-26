//! Solidity calls settled by declared types (`cgg_resolve::solidity_types`):
//! contracts, casts and call results as receivers, `super` in linearized
//! order, overloads by argument type, `using … for` where it holds, names
//! brought in by imports, constructors of every vintage and Yul functions.
//!
//! Each test lists every edge of its tree, so a call that must *not* bind
//! is checked by its absence.

use assert_cmd::Command;
use std::fs;
use tempfile::TempDir;

fn run(files: &[(&str, &str)], args: &[&str]) -> (TempDir, serde_json::Value, String) {
    let tmp = TempDir::new().unwrap();
    for (p, body) in files {
        let path = tmp.path().join(p);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, body).unwrap();
    }
    let out = Command::cargo_bin("cgg")
        .unwrap()
        .args(["-t", "json"])
        .args(args)
        .arg(tmp.path())
        .output()
        .unwrap();
    let err = String::from_utf8_lossy(&out.stderr).into_owned();
    assert!(out.status.success(), "{err}");
    (tmp, serde_json::from_slice(&out.stdout).unwrap(), err)
}

/// Every edge as `caller > callee:line of its definition`, with ` ?` after
/// one that is not `high`; sorted, one per edge.
fn edges(files: &[(&str, &str)]) -> Vec<String> {
    let (_tmp, g, _) = run(files, &["--no-entry-nodes"]);
    let node = |id: &serde_json::Value| g["callables"][id.as_str().unwrap()].clone();
    let mut v: Vec<String> = g["edges"]
        .as_array()
        .unwrap()
        .iter()
        .map(|e| {
            let (src, dst) = (node(&e["src"]), node(&e["dst"]));
            format!(
                "{} > {}:{}{}",
                src["qualified_name"].as_str().unwrap(),
                dst["qualified_name"].as_str().unwrap(),
                dst["start_line"],
                if e["confidence"] == "high" { "" } else { " ?" }
            )
        })
        .collect();
    v.sort();
    v.dedup();
    v
}

#[track_caller]
fn check(files: &[(&str, &str)], want: &[&str]) {
    let mut want: Vec<String> = want.iter().map(|s| (*s).to_string()).collect();
    want.sort();
    assert_eq!(edges(files), want);
}

#[test]
fn receivers_are_typed_by_casts_results_elements_and_options() {
    check(
        &[(
            "a.sol",
            "interface I { function f(uint x) external payable; }
contract X { function f(uint x) external payable {} function me() public returns (X) {} }
contract C {
  X x; I i; mapping(address => X) m; I[] list; struct S { X x; } S s;
  function cast(address q) public { I(q).f(1); }
  function options() public { x.f{value: 1}(2); i.f{value: 1, gas: 5}(2); }
  function legacy() public { x.f.value(1).gas(3)(2); }
  function element() public { m[msg.sender].f(1); list[0].f(1); s.x.f(1); }
  function result() public { x.me().f(1); }
  function local(I x) public { x.f(1); }
  function untyped(address x) public { x.f(1); }
  function compared(uint n) public { require(n == 1 || X(address(0)).me() == x); }
}
",
        )],
        &[
            "C.cast > I.f:1",
            "C.options > X.f:2",
            "C.options > I.f:1",
            "C.legacy > X.f:2",
            "C.element > X.f:2",
            "C.element > I.f:1",
            "C.result > X.me:2",
            "C.result > X.f:2",
            "C.local > I.f:1",
            "C.compared > X.me:2",
        ],
    );
}

#[test]
fn super_follows_the_linearized_order() {
    check(
        &[(
            "a.sol",
            "contract A { function f() public virtual {} }
contract B is A { function f() public virtual override { super.f(); } }
contract C is A { function f() public virtual override { super.f(); } }
contract D is B, C { function f() public override(B, C) { super.f(); } }
contract E is D { function g() public { f(); this.f(); B.f(); } }
",
        )],
        &[
            "B.f > A.f:1",
            "C.f > A.f:1",
            "D.f > C.f:3",
            "E.g > D.f:4",
            "E.g > B.f:2",
        ],
    );
}

#[test]
fn an_interface_call_stays_on_the_interface() {
    check(
        &[(
            "a.sol",
            "interface I { function f() external; }
contract One is I { function f() external override {} }
contract Use { I i; function a() public { i.f(); } }
",
        )],
        &["Use.a > I.f:1"],
    );
}

#[test]
fn overloads_are_picked_by_count_names_and_types() {
    check(
        &[(
            "a.sol",
            "contract C {
  function f() internal {}
  function f(uint a) internal {}
  function f(address a) internal {}
  function f(uint a, uint b) internal {}
  function count() public { f(); f(1, 2); }
  function names() public { f({b: 1, a: 2}); }
  function types(address q) public { f(q); }
  function literal() public { f(7); }
  function unknown() public { f(q()); }
}
",
        )],
        &[
            "C.count > C.f:2",
            "C.count > C.f:5",
            "C.names > C.f:5",
            "C.types > C.f:4",
            "C.literal > C.f:3",
            "C.unknown > C.f:3 ?",
            "C.unknown > C.f:4 ?",
        ],
    );
}

#[test]
fn overloads_of_a_library_are_picked_by_the_receiver_struct() {
    check(
        &[
            (
                "lib/Set.sol",
                "pragma solidity ^0.8.20;
library Set {
  struct A { uint a; } struct B { uint b; }
  function has(A storage s, uint v) internal {}
  function has(B storage s, uint v) internal {}
}
",
            ),
            (
                "c.sol",
                "import {Set} from \"./lib/Set.sol\";
contract C { using Set for Set.A; using Set for Set.B; Set.B private s; mapping(uint => Set.A) t;
  function a() public { s.has(1); }
  function b() public { t[0].has(1); }
  function c() public { Set.has(s, 1); }
}
",
            ),
        ],
        &["C.a > Set.has:5", "C.b > Set.has:4", "C.c > Set.has:5"],
    );
}

#[test]
fn using_for_holds_in_its_own_contract() {
    let body = "library A { function f(uint x) internal {} }
library B { function f(uint x) internal {} }
contract M { using A for uint; function a(uint x) public { x.f(); } }
contract N { using B for uint; function a(uint x) public { x.f(); } }
contract O is M { function b(uint x) public { x.f(); } }
contract P { function b(uint x) public { x.f(); } }
contract Q { using A for address; function b(uint x) public { x.f(); } }
";
    let new = format!("pragma solidity ^0.8.0;\n{body}");
    check(&[("a.sol", &new)], &["M.a > A.f:2", "N.a > B.f:3"]);
    // Inherited until 0.7.
    let old = format!("pragma solidity ^0.6.0;\n{body}");
    check(
        &[("a.sol", &old)],
        &["M.a > A.f:2", "N.a > B.f:3", "O.b > A.f:2"],
    );
}

#[test]
fn using_functions_global_reaches_importers_of_the_type() {
    check(
        &[
            (
                "a.sol",
                "type T is uint256;
using {f, L.z} for T global;
function f(T a) pure returns (T) { return a; }
library L { function z(T a) internal {} }
",
            ),
            (
                "b.sol",
                "import {T} from \"./a.sol\";
contract D { function x(T a, uint b) public { a.f(); a.z(); b.f(); } }
",
            ),
        ],
        &["D.x > f:3", "D.x > L.z:4"],
    );
}

#[test]
fn imported_names_mean_what_the_import_says() {
    check(
        &[
            (
                "x/T.sol",
                "contract T { constructor() {} function f() public {} }
function free(uint x) {}
",
            ),
            (
                "y/T.sol",
                "contract T {
  constructor() {}
  function f() public {}
}
",
            ),
            (
                "x/u.sol",
                "import {T as R, free as go} from \"./T.sol\";
import * as M from \"../y/T.sol\";
contract U { function a(R r, M.T t) public { r.f(); new M.T(); go(1); } }
contract V { function a(M.T t) public { t.f(); } }
",
            ),
            (
                "z.sol",
                "contract W { function a(address q) public { T(q).f(); } }
",
            ),
        ],
        &[
            "U.a > T.f:1",
            "U.a > T.constructor:2",
            "U.a > free:2",
            "V.a > T.f:3",
        ],
    );
}

#[test]
fn a_remapped_import_reaches_the_file_with_that_tail() {
    check(
        &[
            (
                "lib/oz/contracts/token/Coin.sol",
                "contract Coin { constructor(string memory n) {} function mint() internal {} }
",
            ),
            (
                "src/A.sol",
                "import {Coin} from \"@oz/token/Coin.sol\";
contract A is Coin(\"x\") { constructor() { mint(); } }
",
            ),
        ],
        &["A.constructor > Coin.mint:1", "A.constructor > Coin.constructor:1"],
    );
}

#[test]
fn an_import_whose_directories_differ_is_a_guess() {
    check(
        &[
            (
                "src/other/Coin.sol",
                "contract Coin { function mint() public {} }
",
            ),
            (
                "src/A.sol",
                "import {Coin} from \"src/token/Coin.sol\";
contract A { function f(Coin c) public { c.mint(); } }
",
            ),
        ],
        &["A.f > Coin.mint:1 ?"],
    );
}

#[test]
fn names_from_a_package_outside_the_tree_stay_outside() {
    check(
        &[
            (
                "a.sol",
                "import {IERC20} from \"@oz/IERC20.sol\";
import \"@oz/Ownable.sol\";
contract C is Ownable { IERC20 t; function a() public { t.transfer(); _check(); } }
",
            ),
            (
                "b.sol",
                "interface IERC20 { function transfer(uint a) external; }
contract Z { function _check() internal {} function transfer() public {} }
",
            ),
        ],
        &[],
    );
}

#[test]
fn a_function_named_after_its_contract_constructs_it_before_0_5() {
    let body = "contract Own { function Own(uint x) { } }
contract Tok is Own { function Tok() Own(3) { } function mk() { new Own(1); } }
";
    let old = format!("pragma solidity ^0.4.18;\n{body}");
    check(
        &[("a.sol", &old)],
        &[
            "Tok.constructor > Own.constructor:2",
            "Tok.mk > Own.constructor:2",
        ],
    );
    let (_t, g, _) = run(
        &[(
            "a.sol",
            "pragma solidity ^0.8.0;\ncontract Own { function Own2() public {} }\n\
             library L { function M() internal {} }\n",
        )],
        &["--no-entry-nodes"],
    );
    let names: Vec<&str> = g["callables"]
        .as_object()
        .unwrap()
        .values()
        .map(|c| c["qualified_name"].as_str().unwrap())
        .collect();
    assert!(
        !names.iter().any(|n| n.ends_with("constructor")),
        "{names:?}"
    );
}

#[test]
fn a_function_with_no_visibility_is_public_in_a_contract() {
    let (_t, g, _) = run(
        &[(
            "a.sol",
            "pragma solidity ^0.4.18;
contract C { function open() {} function shut() internal {} }
",
        )],
        &[],
    );
    let text = g.to_string();
    assert!(text.contains("solidity-public::open"), "{text}");
    assert!(!text.contains("solidity-public::shut"), "{text}");
}

#[test]
fn yul_functions_are_called_inside_their_block() {
    check(
        &[(
            "a.sol",
            "contract C {
  function a() public { assembly {
    function dbl(x) -> y { y := mul(x, 2) }
    let r := dbl(3) helper() pop(add(r, 1)) } }
  function b() public { assembly { pop(dbl(1)) } }
  function helper() internal {} function add(uint a, uint b) internal {}
}
",
        )],
        &["C.a > C.a.dbl:3"],
    );
}

#[test]
fn a_function_handed_over_as_a_value_is_a_reference() {
    let files = [(
        "a.sol",
        "contract C {
  function sq(uint x) internal {} function un(uint x) internal {}
  function ap(function(uint) internal f) internal { f(1); }
  function run(uint un) public { ap(sq); un + 1; }
}
",
    )];
    check(&files, &["C.run > C.ap:3"]);
    let (_t, g, _) = run(&files, &["--no-entry-nodes", "--reference-edges"]);
    let to = |name: &str| {
        g["edges"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|e| {
                g["callables"][e["dst"].as_str().unwrap()]["qualified_name"] == name
            })
            .count()
    };
    assert_eq!((to("C.sq"), to("C.un")), (1, 0), "{g:#}");
}

#[test]
fn a_vendored_library_is_detected_by_the_path_after_lib() {
    let test = |path: &str| {
        let body = format!(
            "import {{Test}} from \"{path}\";\n\
             contract T is Test {{ function testA() public {{}} }}\n"
        );
        run(&[("test/T.sol", &body)], &[]).2
    };
    for path in [
        "forge-std/Test.sol",
        "../lib/forge-std/src/Test.sol",
        "../node_modules/forge-std/src/Test.sol",
    ] {
        assert!(test(path).contains("foundry ("), "{path}");
    }
    for path in [
        "../lib/other/forge-std.sol",
        "../mylib/forge-std/src/Test.sol",
    ] {
        assert!(!test(path).contains("foundry ("), "{path}");
    }
}
