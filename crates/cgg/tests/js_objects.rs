//! Calls through a JavaScript/TypeScript object literal bound at module
//! level.
//!
//! A function the literal holds is a callable named by its path (`api.save`)
//! whichever way it is written, and a call through the object binds it at
//! `high` where nothing may have replaced it: in the file, through an ES
//! import and through CommonJS.

use std::collections::BTreeSet;
use std::fs;
use std::process::Command;

use assert_cmd::prelude::*;
use tempfile::TempDir;

/// The JSON graph of a run over `files`.
fn graph(files: &[(&str, &str)], args: &[&str]) -> serde_json::Value {
    let dir = TempDir::new().unwrap();
    for (rel, body) in files {
        let path = dir.path().join(rel);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, body).unwrap();
    }
    let out = Command::cargo_bin("cgg")
        .expect("cgg binary")
        .args(["-t", "json", "--jobs", "1"])
        .args(args)
        .arg(dir.path())
        .assert()
        .success();
    serde_json::from_slice(&out.get_output().stdout).expect("json")
}

/// `src -> dst confidence` of every edge.
fn edges(files: &[(&str, &str)]) -> BTreeSet<String> {
    let doc = graph(files, &[]);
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
        .map(|e| {
            let confidence = e["confidence"].as_str().unwrap();
            format!("{} -> {} {confidence}", name(&e["src"]), name(&e["dst"]))
        })
        .collect()
}

fn callables(files: &[(&str, &str)]) -> Vec<String> {
    let doc = graph(files, &[]);
    let mut names: Vec<String> = doc["callables"]
        .as_object()
        .unwrap()
        .values()
        .map(|c| c["qualified_name"].as_str().unwrap().to_string())
        .collect();
    names.sort();
    names
}

/// `name confidence` of every dead-code finding.
fn dead(files: &[(&str, &str)]) -> BTreeSet<String> {
    let args =
        "--dead-code --dead-code-confidence low --dead-code-format json --no-graph";
    let doc = graph(files, &args.split(' ').collect::<Vec<_>>());
    let findings = doc["findings"].as_array().expect("findings");
    findings
        .iter()
        .map(|f| {
            format!(
                "{} {}",
                f["qualified_name"].as_str().unwrap(),
                f["confidence"].as_str().unwrap()
            )
        })
        .collect()
}

#[track_caller]
fn has(got: &BTreeSet<String>, want: &[&str]) {
    for w in want {
        assert!(got.contains(*w), "no `{w}` in {got:#?}");
    }
}

/// The confidences of the edges out of `src`, `dst` first.
fn from<'a>(got: &'a BTreeSet<String>, src: &str) -> Vec<&'a str> {
    let head = format!("{src} -> ");
    got.iter().filter_map(|e| e.strip_prefix(&head)).collect()
}

const API: &str = "function dep() {}
export const api = {
  load() { dep(); },
  save: () => { dep(); },
  del: function () { dep(); },
  dep,
  deep: { go: () => { dep(); } },
};
";

#[test]
fn every_way_to_write_a_member_binds_in_the_file() {
    for ext in ["js", "ts", "tsx", "mjs"] {
        let file = format!("a.{ext}");
        let body = format!(
            "{API}function t1() {{ api.load(); }}
function t2() {{ api.save(); }}
function t3() {{ api.del(); }}
function t4() {{ api.dep(); }}
function t5() {{ api.deep.go(); }}
"
        );
        let got = edges(&[(&file, &body)]);
        let want: BTreeSet<String> = [
            "api.load -> dep high",
            "api.save -> dep high",
            "api.del -> dep high",
            "api.deep.go -> dep high",
            "t1 -> api.load high",
            "t2 -> api.save high",
            "t3 -> api.del high",
            "t4 -> dep high",
            "t5 -> api.deep.go high",
        ]
        .map(String::from)
        .into();
        assert_eq!(got, want, "{ext}");
    }
}

#[test]
fn es_imports_reach_the_members() {
    let got = edges(&[
        ("a.js", API),
        (
            "d.js",
            "function q() {}
export default { save: () => { q(); }, load() { q(); }, q };
",
        ),
        (
            "b.js",
            "import { api, api as other } from './a.js';
import * as ns from './a.js';
import def from './d.js';
export function b1() { api.save(); }
export function b2() { other.del(); }
export function b3() { ns.api.save(); }
export function b4() { api.dep(); }
export function b5() { api.deep.go(); }
export function b6() { def.save(); }
export function b7() { def.load(); }
export function b8() { def.q(); }
",
        ),
    ]);
    has(
        &got,
        &[
            "b1 -> api.save high",
            "b2 -> api.del high",
            "b3 -> api.save high",
            "b4 -> dep high",
            "b5 -> api.deep.go high",
            "b6 -> save high",
            "b7 -> load high",
            "b8 -> q high",
            "save -> q high",
        ],
    );
}

#[test]
fn commonjs_reaches_the_members() {
    let got = edges(&[
        (
            "whole.js",
            "function dep() {}
module.exports = { load() { dep(); }, save: () => { dep(); }, dep };
",
        ),
        (
            "named.js",
            "const api = { load2() {}, save2: () => {} };
module.exports = api;
",
        ),
        ("key.js", "exports.api = { save3: () => {} };\n"),
        (
            "held.js",
            "const api = { save4: () => {} };
function free() {}
module.exports = { api, free };
",
        ),
        (
            "index.js",
            "const held = require('./held');
module.exports = { again: held.api, deep: { free: held.free } };
",
        ),
        (
            "b.js",
            "const whole = require('./whole');
const named = require('./named');
const key = require('./key');
const index = require('./index');
const { save } = require('./whole');
const { save2 } = require('./named');
const { api: m, free: fr } = require('./held');
function b1() { whole.load(); }
function b2() { whole.save(); }
function b3() { whole.dep(); }
function b4() { named.save2(); }
function b5() { key.api.save3(); }
function b6() { save(); }
function b7() { save2(); }
function b8() { m.save4(); }
function b9() { fr(); }
function c1() { index.again.save4(); }
function c2() { index.deep.free(); }
",
        ),
    ]);
    has(
        &got,
        &[
            "b1 -> load high",
            "b2 -> save high",
            "b3 -> dep high",
            "b4 -> api.save2 high",
            "b5 -> api.save3 high",
            "b6 -> save high",
            "b7 -> api.save2 high",
            "b8 -> api.save4 high",
            "b9 -> free high",
            "c1 -> api.save4 high",
            "c2 -> free high",
        ],
    );
}

#[test]
fn a_member_something_may_replace_is_not_high() {
    let got = edges(&[(
        "a.js",
        "const base = {};
const over = { save() {}, ...base };
const later = { ...base, save1() {} };
let re = { save2() {} };
re = other();
const mut = { save3() {}, kept() {} };
mut.save3 = () => {};
const keyed = { save4() {}, [name]: () => {} };
const merged = { save5() {} };
Object.assign(merged, base);
const got = { get save6() { return base; } };
const own = { save7() {}, reset() { this.save7 = null; } };
function t0() { over.save(); }
function t1() { later.save1(); }
function t2() { re.save2(); }
function t3() { mut.save3(); }
function t3k() { mut.kept(); }
function t4() { keyed.save4(); }
function t5() { merged.save5(); }
function t6() { got.save6(); }
function t7() { own.save7(); }
",
    )]);
    has(&got, &["t1 -> later.save1 high", "t3k -> mut.kept high"]);
    for t in ["t0", "t2", "t3", "t4", "t5", "t6", "t7"] {
        let out = from(&got, t);
        assert!(!out.is_empty(), "{t} lost its edge: {got:#?}");
        assert!(out.iter().all(|e| !e.ends_with(" high")), "{t}: {out:?}");
    }
}

#[test]
fn a_local_or_parameter_of_the_name_is_another_object() {
    let got = edges(&[
        (
            "a.js",
            "export const api = { save: () => {} };
function t1(api) { api.save(); }
function t2() { const api = make(); api.save(); }
function t3() { api.save(); }
",
        ),
        (
            "b.js",
            "import { api } from './a.js';
export function b1(api) { api.save(); }
export function b2() { api.save(); }
",
        ),
    ]);
    has(&got, &["t3 -> api.save high", "b2 -> api.save high"]);
    for t in ["t1", "t2", "b1"] {
        let out = from(&got, t);
        assert!(out.iter().all(|e| !e.ends_with(" high")), "{t}: {out:?}");
    }
}

#[test]
fn this_in_a_member_is_the_object_but_not_in_an_arrow() {
    let got = edges(&[(
        "a.js",
        "const api = {
  load() { this.save(); },
  del: function () { this.save(); },
  arrow: () => { this.save(); },
  save: () => {},
};
",
    )]);
    has(
        &got,
        &["api.load -> api.save high", "api.del -> api.save high"],
    );
    assert!(!got.contains("api.arrow -> api.save high"), "{got:#?}");
}

#[test]
fn a_typed_object_binds_its_own_function() {
    let got = edges(&[
        (
            "a.ts",
            "interface Api { save(): void }
export const typed: Api = { save: () => {} };
export const konst = { load: () => {} } as const;
",
        ),
        (
            "b.ts",
            "import { typed, konst } from './a';
export function b1() { typed.save(); }
export function b2() { konst.load(); }
",
        ),
    ]);
    has(&got, &["b1 -> typed.save high", "b2 -> konst.load high"]);
}

/// A function's calls stay with the function it is written in, unless it is
/// a member of a module-level object.
#[test]
fn literals_elsewhere_make_no_callables() {
    let got = callables(&[(
        "a.js",
        "function dep() {}
function inside() { const o = { a: () => { dep(); }, b: function () {} }; return o; }
function factory() { return { c: () => {}, d: function () {} }; }
configure({ e: () => {}, f: function () {} });
",
    )]);
    assert_eq!(got, ["dep", "factory", "inside"]);
}

/// A resolver map's function is one callable, not one for the literal and
/// one for the framework.
#[test]
fn a_registered_member_is_minted_once() {
    let doc = graph(
        &[
            (
                "package.json",
                r#"{"dependencies": {"@apollo/server": "4"}}"#,
            ),
            (
                "a.js",
                "import { ApolloServer } from '@apollo/server';
function find() {}
const resolvers = { Query: { users: () => find() } };
new ApolloServer({ typeDefs, resolvers });
",
            ),
        ],
        &[],
    );
    let to_find = doc["edges"].as_array().unwrap().iter().filter(|e| {
        doc["callables"][e["dst"].as_str().unwrap()]["simple_name"] == "find"
    });
    assert_eq!(to_find.count(), 1, "{doc:#}");
}

#[test]
fn a_same_named_method_is_not_a_target_of_another_object() {
    let got = edges(&[(
        "a.js",
        "const one = { run: () => {} };
const two = { run: () => {} };
class Three { run() {} }
function t() { one.run(); }
",
    )]);
    assert_eq!(from(&got, "t"), ["one.run high"]);
}

#[test]
fn destructuring_this_binds_the_member() {
    let got = edges(&[(
        "a.js",
        "class A { run() {} }
class C {
  a = new A();
  go() { const { load, save: s } = this; load(); s(); }
  run2() { this.a.run(); }
  load() {}
  save() {}
}
class Other { load() {} save() {} run() {} }
",
    )]);
    has(
        &got,
        &[
            "C.go -> C.load high",
            "C.go -> C.save high",
            "C.run2 -> A.run high",
        ],
    );
}

#[test]
fn members_of_an_object_in_use_are_low_findings() {
    let got = dead(&[(
        "a.js",
        "function used() {}
export const api = { orphan: () => {}, called: () => {} };
export function t() { api.called(); }
const options = { hook: () => { used(); } };
register(options);
export default { data: () => ({}), created() {} };
",
    )]);
    has(
        &got,
        &[
            "api.orphan medium",
            "options.hook low",
            "data low",
            "created low",
        ],
    );
    // What a handler calls is not dead for the handler being unseen.
    for live in ["used", "api.called"] {
        assert!(
            !got.iter().any(|f| f.split(' ').next() == Some(live)),
            "{live}: {got:#?}"
        );
    }
}

/// Jest swaps `__mocks__/<package>` in for the package; what ships calls the
/// package.
#[test]
fn a_mock_of_a_package_stands_in_for_it_in_tests_only() {
    let got = edges(&[
        ("package.json", r#"{"dependencies": {"some-store": "1"}}"#),
        (
            "__mocks__/some-store.ts",
            "const Store = { connect: () => {} };
export function track() {}
export default Store;
",
        ),
        (
            "src/p.ts",
            "import Store, { track } from 'some-store';
export function ships() { Store.connect(); track(); }
",
        ),
        (
            "tests/p.test.ts",
            "import Store, { track } from 'some-store';
function check() { Store.connect(); track(); }
",
        ),
    ]);
    has(
        &got,
        &["check -> Store.connect high", "check -> track high"],
    );
    assert_eq!(from(&got, "ships"), Vec::<&str>::new());
}

const NEST: (&str, &str) = (
    "nest.js",
    "const nest = { users: { list() { return inner(); }, all: () => inner() } };\n\
     function inner() {}\n\
     module.exports = { nest };\n",
);

#[test]
fn a_destructured_member_is_the_member() {
    let got = edges(&[(
        "a.js",
        "const nest = { users: { list() {}, all: () => 1, dep }, top: () => 1 };\n\
         function dep() {}\n\
         function a() { const { list } = nest.users; list(); }\n\
         function b() { const { all: z } = nest.users; z(); }\n\
         function c() { const { users } = nest; users.list(); users.all(); }\n\
         function d() { const { users: { list } } = nest; list(); }\n\
         function e() { const list = nest.users.list; list(); }\n\
         function g() { const { dep } = nest.users; dep(); }\n\
         const { all } = nest.users;\n\
         function h() { all(); }\n",
    )]);
    has(
        &got,
        &[
            "a -> nest.users.list high",
            "b -> nest.users.all high",
            "c -> nest.users.list high",
            "c -> nest.users.all high",
            "d -> nest.users.list high",
            "e -> nest.users.list high",
            "g -> dep high",
            "h -> nest.users.all high",
        ],
    );
}

#[test]
fn a_destructured_member_of_something_else_is_not() {
    let got = edges(&[(
        "a.js",
        "const nest = { users: { list() {} } };\n\
         function parameter(nest) { const { list } = nest.users; list(); }\n\
         function both(list) { var { list } = nest.users; list(); }\n\
         function again(x) { let { list } = nest.users; list = x; list(); }\n\
         function fallback(x) { const { list = x } = nest.users; list(); }\n\
         function later() { const { list } = nest.users; return (list) => list(); }\n",
    )]);
    for f in ["parameter", "both", "again", "fallback", "later"] {
        assert!(
            from(&got, f).iter().all(|e| !e.ends_with(" high")),
            "{f}: {got:?}"
        );
    }
}

#[test]
fn a_member_destructured_from_another_module_binds() {
    let got = edges(&[
        NEST,
        (
            "use.js",
            "const { nest } = require('./nest');\n\
             const m = require('./nest');\n\
             function a() { const { list } = nest.users; list(); }\n\
             function b() { const { all: y } = m.nest.users; y(); }\n\
             const { users } = require('./nest').nest;\n\
             function c() { users.list(); }\n\
             const { list: top } = require('./nest').nest.users;\n\
             function d() { top(); }\n",
        ),
    ]);
    has(
        &got,
        &[
            "a -> nest.users.list high",
            "b -> nest.users.all high",
            "c -> nest.users.list high",
            "d -> nest.users.list high",
        ],
    );
}

#[test]
fn a_call_on_a_require_reads_the_module() {
    let got = edges(&[
        (
            "m.js",
            "const api = { save() {}, del: () => {} };\n\
             function plain() {}\n\
             module.exports = { api, plain, opts: { deep() {} } };\n",
        ),
        ("n.js", "exports.api = { run: () => {} };\n"),
        (
            "other.js",
            "class K { run() {} deep() {} }\nmodule.exports = K;\n",
        ),
        (
            "use.js",
            "function a() { require('./m').api.save(); require('./m').api.del(); }\n\
             function b() { require('./m').plain(); }\n\
             function c() { require('./n').api.run(); }\n\
             function d() { require('./m').opts.deep(); }\n",
        ),
    ]);
    has(
        &got,
        &[
            "a -> api.save high",
            "a -> api.del high",
            "b -> plain high",
            "c -> api.run high",
            "d -> deep high",
        ],
    );
    assert_eq!(from(&got, "c").len(), 1, "{got:?}");
    assert_eq!(from(&got, "d").len(), 1, "{got:?}");
}

#[test]
fn a_member_a_spread_brings_is_what_is_spread() {
    let got = edges(&[
        (
            "base.js",
            "export const base = { shared() {}, arrow: () => {} };\n",
        ),
        (
            "x.js",
            "import { base } from './base';\n\
             const local = { loc: () => {}, over() {} };\n\
             export const x = { ...base, own() {} };\n\
             const z = { early() {}, ...local };\n\
             const u = { ...local, ...unknown() };\n\
             const w = { ...local };\n\
             w.loc = other;\n\
             function a() { x.shared(); x.arrow(); }\n\
             function b() { z.loc(); }\n\
             function c() { u.loc(); }\n\
             function d() { w.loc(); }\n",
        ),
        (
            "use.ts",
            "import { x } from './x';\nexport function k() { x.shared(); x.arrow(); }\n",
        ),
    ]);
    has(
        &got,
        &[
            "a -> base.shared high",
            "a -> base.arrow high",
            "b -> local.loc high",
            "k -> base.shared high",
            "k -> base.arrow high",
        ],
    );
    for f in ["c", "d"] {
        assert!(
            from(&got, f).iter().all(|e| !e.ends_with(" high")),
            "{f}: {got:?}"
        );
    }
}

#[test]
fn a_member_used_only_as_a_value_is_live() {
    let files = [
        (
            "p.ts",
            "export namespace Parser {\n\
               export function to() { helper(); }\n\
               function helper() {}\n\
               export function other() {}\n\
               export function unused() {}\n\
             }\n\
             export const toMarkdown = Parser.to;\n\
             export namespace Q { export const o = Parser.other; }\n",
        ),
        (
            "obj.js",
            "const api = { save: () => {}, load() {}, unused: () => {}, count: 1 };\n\
             export const save = api.save;\n\
             register(api.load);\n\
             register(api.count);\n\
             export class K { count() {} }\n",
        ),
        (
            "use.ts",
            "import { toMarkdown } from './p';\n\
             import { save } from './obj';\n\
             export function u() { toMarkdown(); save(); }\n",
        ),
    ];
    let found = dead(&files);
    let named = |n: &str| found.iter().any(|f| f.split(' ').next() == Some(n));
    for live in ["Parser.to", "Parser.helper", "Parser.other", "api.load"] {
        assert!(!named(live), "{live}: {found:?}");
    }
    for unused in ["Parser.unused", "api.unused", "K.count"] {
        assert!(named(unused), "{unused}: {found:?}");
    }
    has(
        &edges(&files),
        &["u -> Parser.to high", "u -> api.save high"],
    );
}

#[test]
fn of_several_spreads_the_last_to_carry_the_name_is_meant() {
    let files = |checks: &'static str| {
        [
            (
                "schemas.ts",
                "export function never() {}\nexport function size() {}\n",
            ),
            ("checks.ts", checks),
            (
                "z.ts",
                "import * as s from './schemas';\n\
                 import * as c from './checks';\n\
                 export const z = { ...s, ...c };\n\
                 function a() { z.never(); }\n\
                 function b() { z.size(); }\n",
            ),
            (
                "use.ts",
                "import { z } from './z';\n\
                 export function u() { z.never(); z.size(); }\n",
            ),
        ]
    };
    let got = edges(&files("export function size() {}\n"));
    has(
        &got,
        &["a -> never high", "b -> size high", "u -> never high"],
    );
    assert_eq!(from(&got, "b").len(), 1, "{got:?}");
    // What the later module exports is not all known.
    let got = edges(&files("export * from 'lib';\nexport function size() {}\n"));
    has(&got, &["a -> never medium", "u -> never medium"]);
}

const SHARED: (&str, &str) = (
    "api.js",
    "function load() {}\n\
     const api = { load, save() {} };\n\
     module.exports = { api, load };\n",
);

#[test]
fn a_member_of_an_import_that_is_written_is_not_certain() {
    for use_file in ["use.js", "use.ts"] {
        let got = edges(&[
            SHARED,
            (
                use_file,
                "import { api } from './api';\n\
                 function stub() {}\n\
                 function direct() { api.load = stub; api.load(); }\n\
                 function read() { const { load: l } = api; l(); }\n\
                 function other() { api.save(); }\n\
                 function hidden(api) { api.save = stub; }\n",
            ),
        ]);
        has(
            &got,
            &[
                "direct -> load medium",
                "read -> load medium",
                "other -> api.save high",
            ],
        );
    }
}

#[test]
fn a_name_given_two_values_is_not_certain() {
    for use_file in ["use.js", "use.ts"] {
        let got = edges(&[
            SHARED,
            (
                use_file,
                "import { api, load } from './api';\n\
                 function stub() {}\n\
                 function swapped() {}\n\
                 swapped = stub;\n\
                 function member() { let f = api.load; f = stub; f(); }\n\
                 function arrow() { let g = () => {}; g = stub; g(); }\n\
                 function named() { swapped(); }\n\
                 function cleared() { let h = api.save; h(); h = null; }\n\
                 function inner() { let i = api.save; { let i = 1; i = 2; } i(); }\n",
            ),
        ]);
        has(
            &got,
            &[
                "member -> load medium",
                "arrow -> g medium",
                "named -> swapped medium",
                "cleared -> api.save high",
                "inner -> api.save high",
            ],
        );
    }
}

#[test]
fn a_name_or_export_written_once_stays_certain() {
    let got = edges(&[
        (
            "lib.js",
            "exports.a = function () {};\n\
             module.exports.b = () => {};\n\
             let late = () => {};\n\
             function own() { late(); }\n\
             function done() { late = null; }\n",
        ),
        (
            "use.js",
            "const lib = require('./lib');\n\
             function u() { lib.a(); lib.b(); }\n",
        ),
    ]);
    has(&got, &["u -> a high", "u -> b high", "own -> late high"]);
}

#[test]
fn a_member_an_importer_overwrites_is_not_certain_elsewhere() {
    let files = |writer: &'static str| {
        [
            SHARED,
            (
                writer,
                "const { api } = require('./api');\n\
                 function stub() {}\n\
                 api.load = stub;\n",
            ),
            (
                "use.js",
                "const { api, load } = require('./api');\n\
                 function u() { api.load(); }\n\
                 function v() { api.save(); }\n\
                 function w() { load(); }\n",
            ),
        ]
    };
    let got = edges(&files("patch.js"));
    has(
        &got,
        &["u -> load medium", "v -> api.save high", "w -> load high"],
    );
    // A test's stub does not outlive the test.
    let got = edges(&files("patch.test.js"));
    has(&got, &["u -> load high"]);
}
