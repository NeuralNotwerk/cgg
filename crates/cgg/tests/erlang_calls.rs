//! Everyday Erlang: functions of several clauses, arity, quoted atoms,
//! `apply`/`spawn`, macros of the file, and the functions named to a
//! registry, a state machine, a test suite or a behaviour.

use super::everyday_calls::{dead, edges, run};
use std::collections::BTreeSet;

/// The callees (`name/first line confidence`) of `caller`.
fn callees(files: &[(&str, &str)], caller: &str, args: &[&str]) -> BTreeSet<String> {
    let mut all = vec!["-t", "json", "--no-entry-nodes"];
    all.extend(args);
    let doc = run(files, &all);
    let node = |id: &serde_json::Value| doc["callables"][id.as_str().unwrap()].clone();
    doc["edges"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|e| node(&e["src"])["qualified_name"] == caller)
        .map(|e| {
            let d = node(&e["dst"]);
            format!(
                "{}@{} {}",
                d["qualified_name"].as_str().unwrap(),
                d["start_line"],
                e["confidence"].as_str().unwrap()
            )
        })
        .collect()
}

fn set(v: &[&str]) -> BTreeSet<String> {
    v.iter().map(|s| s.to_string()).collect()
}

#[test]
fn a_function_of_several_clauses_is_one_callable() {
    let a = "-module(a).
-export([start/1]).
start(X) -> f(X).
f([]) -> g(1);
f([_ | T]) -> f(T);
% another
f(_) -> h().
-ifdef(OLD).
g(X) -> X.
-else.
g(X) -> i(X).
-endif.
h() -> ok.
i(X) -> X.
f(_, _) -> ok.
";
    let files = [("a.erl", a)];
    let doc = run(&files, &["-t", "json"]);
    assert_eq!(doc["callables"].as_object().unwrap().len(), 6);
    assert_eq!(callees(&files, "a:start", &[]), set(&["a:f@4 high"]));
    assert_eq!(
        callees(&files, "a:f", &[]),
        set(&["a:f@4 high", "a:g@9 high", "a:h@13 high"])
    );
    assert_eq!(callees(&files, "a:g", &[]), set(&["a:i@14 high"]));
    let dead: Vec<String> = dead(&files).into_keys().collect();
    assert_eq!(dead, ["a:f"], "only f/2");
}

#[test]
fn a_comment_between_arguments_is_no_argument() {
    let a = "-module(a).
-export([run/1]).
run(X) ->
  f(X, % first
    2),
  apply(b, g, [X, % one, two
    1]).
f(% a, b
  X, _) -> X.
f(X, _, _) -> X.
";
    let b = "-module(b).\n-export([g/2, g/3]).\ng(X, _) -> X.\ng(X, _, _) -> X.\n";
    assert_eq!(
        callees(&[("a.erl", a), ("b.erl", b)], "a:run", &[]),
        set(&["a:f@8 high", "b:g@3 high"])
    );
}

#[test]
fn an_empty_list_or_tuple_is_an_argument() {
    let a = "-module(a).
-export([run/0]).
run() -> f([]), g({}), h([$\\\", $'], fn), b:k([]).
f([]) -> ok.
g({}) -> ok.
h([$\\\", $'], fn) -> ok.
";
    let b = "-module(b).\n-export([k/1]).\nk([]) -> ok.\n";
    assert_eq!(
        callees(&[("a.erl", a), ("b.erl", b)], "a:run", &[]),
        set(&["a:f@4 high", "a:g@5 high", "a:h@6 high", "b:k@3 high"])
    );
}

#[test]
fn quotes_an_atom_does_not_need_are_not_its_name() {
    let a = "-module('my.mod').
-export([run/1]).
run(X) -> 'f'(X), 'b':'g'(X), 'my.mod':'Do It'(X), 'other.m':'Go'(X), 'b':'end'(X).
f(X) -> X.
'Do It'(X) -> X.
";
    let b = "-module(b).\n-export([g/1, 'end'/1]).\ng(X) -> X.\n'end'(X) -> X.\n";
    let m = "-module('other.m').\n-export(['Go'/1]).\n'Go'(X) -> X.\n";
    assert_eq!(
        callees(
            &[("a.erl", a), ("b.erl", b), ("other.m.erl", m)],
            "'my.mod':run",
            &[]
        ),
        set(&[
            "'my.mod':'Do It'@5 high",
            "'my.mod':f@4 high",
            "'other.m':'Go'@3 high",
            "b:'end'@4 high",
            "b:g@3 high",
        ])
    );
}

/// `apply(M, F, Args)`, `spawn(M, F, Args)` and `rpc:call(N, M, F, Args)`
/// call `M:F` with as many arguments as the list has; one of unknown
/// length calls `F` of some arity.
#[test]
fn apply_and_spawn_call_the_function_they_name() {
    let a = "-module(a).
-export([one/1, two/1, open/2, var/2]).
one(X) -> apply(b, g, [X]), spawn(?MODULE, loop, [X]).
two(X) -> rpc:call(node(), b, g, [X, 1]).
open(X, T) -> apply(b, g, [X | T]).
var(M, X) -> apply(M, g, [X]), apply(lists, reverse, [X]).
loop(X) -> X.
loop(X, _) -> X.
";
    let b = "-module(b).\n-export([g/1, g/2]).\ng(X) -> X.\ng(X, _) -> X.\n";
    let files = [("a.erl", a), ("b.erl", b)];
    let of = |f: &str| callees(&files, f, &[]);
    assert_eq!(of("a:one"), set(&["a:loop@7 high", "b:g@3 high"]));
    assert_eq!(of("a:two"), set(&["b:g@4 high"]));
    assert_eq!(of("a:open"), set(&["b:g@3 medium", "b:g@4 medium"]));
    assert!(of("a:var").is_empty());
}

#[test]
fn a_macro_of_the_file_makes_the_calls_it_stands_for() {
    let a = "-module(a).
-define(CALL(X), f(X)).
-define(B, b).
-define(SRV, ?MODULE).
-ifdef(DEBUG).
-define(DBG(X), g(X)).
-else.
-define(DBG(X), ok).
-endif.
-export([run/1]).
run(X) -> ?CALL(X), ?B:k(X), ?SRV:h(X), ?DBG(X), ?CALL(X, 1).
f(X) -> X.
g(X) -> X.
h(X) -> X.
";
    let b = "-module(b).\n-export([k/1]).\nk(X) -> X.\n";
    assert_eq!(
        callees(&[("a.erl", a), ("b.erl", b)], "a:run", &[]),
        set(&["a:f@12 high", "a:g@13 medium", "a:h@14 high", "b:k@3 high"])
    );
}

/// `add(user, ?MODULE, on_a, 50)` names the module's exported `on_a`; a
/// message to a process of the module's name, a table's key and a record's
/// name are data.
#[test]
fn a_module_and_function_pair_names_an_exported_function() {
    let a = "-module(a).
-export([start/0, on_a/2, on_l/1, stop/0, key/0, rec/0]).
start() ->
  hooks:add(user, ?MODULE, on_a, 50),
  hooks:run(?MODULE, on_l, [1]),
  hooks:add(user, ?MODULE, priv, 50),
  gen_server:call(?MODULE, stop),
  ets:lookup(?MODULE, key),
  is_record(x, ?MODULE, rec).
on_a(X, _) -> X.
on_l(X) -> X.
stop() -> ok.
key() -> ok.
rec() -> ok.
priv() -> ok.
";
    let files = [("a.erl", a)];
    let dead: Vec<String> = dead(&files).into_keys().collect();
    assert_eq!(dead, ["a:key", "a:priv", "a:rec", "a:stop"]);
    assert!(
        callees(&files, "a:start", &[]).is_empty(),
        "no default edge"
    );
    assert_eq!(
        callees(&files, "a:start", &["--reference-edges"]),
        set(&["a:on_a@10 medium", "a:on_l@11 medium"])
    );
}

#[test]
fn a_state_name_is_the_state_function() {
    let statem = |mode: &str| {
        format!(
            "-module(a).
-behaviour(gen_statem).
-export([init/1, callback_mode/0, idle/3, busy/3, lost/3, handle_event/4]).
init(_) -> {{ok, idle, #{{}}}}.
callback_mode() -> [{mode}, state_enter].
idle(cast, go, D) -> {{next_state, busy, D}}.
busy(_, _, D) -> case D of {{next_state, lost, _}} -> D end.
lost(_, _, D) -> D.
busy(_) -> ok.
"
        )
    };
    let states = |mode: &str| -> Vec<String> {
        dead(&[("a.erl", &statem(mode))]).into_keys().collect()
    };
    // `a:busy` is `busy/1`.
    assert_eq!(states("state_functions"), ["a:busy", "a:lost"]);
    assert_eq!(
        states("handle_event_function"),
        ["a:busy", "a:idle", "a:lost"]
    );
}

/// A module declaring a behaviour of the tree implements its callbacks,
/// by name and arity; `stop/1` is a callback of an `application` only.
#[test]
fn a_behaviours_callbacks_are_called_by_it() {
    let beh = "-module(beh).\n-callback handle(term()) -> ok.\n";
    let old = "-module(old).
-export([behaviour_info/1]).
behaviour_info(callbacks) -> [{go, 1}];
behaviour_info(_) -> undefined.
";
    let one = "-module(one).
-behaviour(beh).
-behavior(old).
-export([handle/1, handle/2, go/1, stop/1]).
handle(X) -> X.
handle(X, _) -> X.
go(X) -> X.
stop(X) -> X.
";
    let app =
        "-module(app).\n-behaviour(application).\n-export([stop/1]).\nstop(_) -> ok.\n";
    let none = "-module(none).\n-export([handle/1]).\nhandle(X) -> X.\n";
    let got = dead(&[
        ("beh.erl", beh),
        ("old.erl", old),
        ("one.erl", one),
        ("app.erl", app),
        ("none.erl", none),
    ]);
    let names: Vec<&str> = got.keys().map(String::as_str).collect();
    // `one:handle` is `handle/2`.
    assert_eq!(names, ["none:handle", "one:handle", "one:stop"]);
}

#[test]
fn a_suite_lists_its_test_cases() {
    let suite = "-module(x_SUITE).
-export([all/0, groups/0]).
all() -> [one, {group, g}, {testcase, tc, [{repeat, 2}]}] ++ [two].
groups() -> [{g, [parallel], [three, {group, h}, {h, [], [four]}]}].
one(_) -> ok.
one() -> [].
two(_) -> ok.
three(_) -> ok.
four(_) -> ok.
tc(_) -> ok.
parallel(_) -> ok.
g(_) -> ok.
other(_) -> ok.
";
    let files = [("x_SUITE.erl", suite)];
    assert_eq!(
        callees(&files, "x_SUITE:all", &["--reference-edges"]),
        set(&[
            "x_SUITE:one@5 high",
            "x_SUITE:tc@10 high",
            "x_SUITE:two@7 high"
        ])
    );
    assert_eq!(
        callees(&files, "x_SUITE:groups", &["--reference-edges"]),
        set(&["x_SUITE:four@9 high", "x_SUITE:three@8 high"])
    );
    assert!(!edges(&files).iter().any(|e| e.contains("x_SUITE:one")));
}

/// `-import(imp, [f/1])` is `imp:f/1`, the copy of `imp` nearest the
/// caller; a bare built-in is no other module's function of its name.
#[test]
fn a_bare_call_is_an_import_a_header_or_a_built_in() {
    let a = "-module(a).
-import(imp, [f/1]).
-import(lists, [map/2]).
-include(\"u.hrl\").
-export([run/1]).
run(X) -> f(X), map(X, X), map_get(X, X), round(X), hf(X).
";
    let imp = "-module(imp).\n-export([f/2, f/1]).\nf(X, _) -> X.\nf(X) -> X.\n";
    let b = "-module(b).
-export([map/2, map_get/2, round/1, hf/1]).
map(X, _) -> X.
map_get(X, _) -> X.
round(X) -> X.
hf(X) -> X.
";
    let c = "-module(c).\n-export([map_get/2]).\nmap_get(X, _) -> X.\n";
    let files = [
        ("x/a.erl", a),
        ("x/imp.erl", imp),
        ("y/imp.erl", imp),
        ("x/u.hrl", "hf(X) -> X.\n"),
        ("x/b.erl", b),
        ("x/c.erl", c),
    ];
    assert_eq!(
        callees(&files, "a:run", &[]),
        set(&["hf@1 high", "imp:f@4 high"])
    );
}

/// The module a file imports from lends it the listed functions only, by
/// name and arity.
#[test]
fn an_import_list_brings_only_what_it_names() {
    let b = "-module(b).
-export([imp/1, imp/2, other/1, round/1, map_get/2, get/2]).
imp(X) -> X.
imp(X, Y) -> {X, Y}.
other(X) -> X.
round(X) -> X.
map_get(X, Y) -> {X, Y}.
get(X, Y) -> {X, Y}.
";
    let z = "-module(z).
-import(b, [imp/1]).
-export([r/1, s/1]).
r(X) -> imp(X, X), other(X), round(X), map_get(X, X), get(X).
s(X) -> imp(X).
";
    let files = [("b.erl", b), ("z.erl", z)];
    assert_eq!(callees(&files, "z:r", &[]), set(&[]));
    assert_eq!(callees(&files, "z:s", &[]), set(&["b:imp@3 high"]));

    // An empty list brings nothing; one holding a macro may bring more.
    let empty = z.replace("[imp/1]", "[]");
    let files = [("b.erl", b), ("z.erl", empty.as_str())];
    assert_eq!(callees(&files, "z:s", &[]), set(&[]));
    let open = z.replace("[imp/1]", "[imp/1, ?MORE/1]");
    let files = [("b.erl", b), ("z.erl", open.as_str())];
    assert!(callees(&files, "z:r", &[]).contains("b:other@5 medium"));
}

/// An included header's function is picked by arity, from the header the
/// file includes.
#[test]
fn a_header_function_is_bound_by_arity() {
    let files = [
        (
            "x/a.erl",
            "-module(a).
-include(\"h.hrl\").
-import(b, [imp/1]).
-export([r/1, s/1, t/1, u/1]).
r(X) -> h(X).
s(X) -> h(X, X).
t(X) -> h(X, X, X).
u(X) -> g(X, X).
",
        ),
        ("x/h.hrl", "h(X) -> X.\nh(X, Y) -> {X, Y}.\n"),
        (
            "y/h.hrl",
            "g(X, Y) -> {X, Y}.\n\nh(X, Y, Z) -> {X, Y, Z}.\n",
        ),
        (
            "x/b.erl",
            "-module(b).\n-export([imp/1, h/3]).\nimp(X) -> X.\nh(X, Y, Z) -> {X, Y, Z}.\n",
        ),
    ];
    assert_eq!(callees(&files, "a:r", &[]), set(&["h@1 high"]));
    assert_eq!(callees(&files, "a:s", &[]), set(&["h@2 high"]));
    assert_eq!(callees(&files, "a:t", &[]), set(&[]));
    assert_eq!(callees(&files, "a:u", &[]), set(&[]));
}
