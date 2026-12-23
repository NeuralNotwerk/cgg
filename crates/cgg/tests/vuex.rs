//! Vuex actions and mutations called by name.

use std::collections::BTreeSet;
use std::fs;
use std::process::Command;

use assert_cmd::prelude::*;
use tempfile::TempDir;

/// `src -> dst confidence` of every edge the names draw.
fn edges(files: &[(&str, &str)]) -> BTreeSet<String> {
    let dir = TempDir::new().unwrap();
    for (rel, body) in files {
        let path = dir.path().join(rel);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, body).unwrap();
    }
    let out = Command::cargo_bin("cgg")
        .expect("cgg binary")
        .args(["-t", "json", "--jobs", "1"])
        .arg(dir.path())
        .assert()
        .success();
    let doc: serde_json::Value =
        serde_json::from_slice(&out.get_output().stdout).expect("json");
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
        .filter(|e| e["resolver"] == "cross-file:vuex")
        .map(|e| {
            let confidence = e["confidence"].as_str().unwrap();
            format!("{} -> {} {confidence}", name(&e["src"]), name(&e["dst"]))
        })
        .collect()
}

fn set(want: &[&str]) -> BTreeSet<String> {
    want.iter().map(|s| s.to_string()).collect()
}

const USER: (&str, &str) = (
    "store/modules/user.js",
    "const mutations = { SET(state, u) {}, CLEAR: (state) => {} };\n\
     const actions = {\n\
       login({ commit, dispatch }, u) {\n\
         commit('SET', u); dispatch('refresh'); dispatch('nowhere');\n\
         dispatch('shop/add', 1, { root: true });\n\
       },\n\
       refresh: async (ctx) => { ctx.commit('CLEAR'); },\n\
       logout: { root: true, handler(ctx) { ctx.commit('CLEAR'); } },\n\
     };\n\
     export default { namespaced: true, mutations, actions };\n",
);

const CART: (&str, &str) = (
    "store/modules/cart.js",
    "export default {\n\
       namespaced: true,\n\
       mutations: { PUSH(state, i) {} },\n\
       actions: { add({ commit }, i) { commit('PUSH', i); } },\n\
     };\n",
);

#[test]
fn names_lead_through_the_modules_of_the_store() {
    let got = edges(&[
        USER,
        CART,
        (
            "store/index.js",
            "import Vuex from 'vuex';\n\
             import user from './modules/user';\n\
             import cart from './modules/cart';\n\
             export default new Vuex.Store({\n\
               modules: { user, shop: cart },\n\
               mutations: { INC(state) {} },\n\
               actions: { boot({ commit, dispatch }) { commit('INC'); dispatch('user/login'); } },\n\
             });\n",
        ),
        (
            "main.js",
            "import store from './store';\n\
             export function start() {\n\
               store.dispatch('user/login'); store.dispatch('user/logout');\n\
               store.commit('INC'); store.dispatch('login'); store.dispatch('add');\n\
             }\n\
             export function local(store) { store.dispatch('user/login'); }\n\
             export default { methods: { go() { this.$store.dispatch('user/refresh'); } } };\n",
        ),
    ]);
    assert_eq!(
        got,
        set(&[
            "start -> actions.login high",
            "start -> actions.logout.handler high",
            "start -> INC high",
            "go -> actions.refresh medium",
            "boot -> INC high",
            "boot -> actions.login high",
            "add -> PUSH high",
            "actions.login -> mutations.SET high",
            "actions.login -> actions.refresh high",
            "actions.login -> add high",
            "actions.refresh -> mutations.CLEAR high",
            "actions.logout.handler -> mutations.CLEAR high",
        ])
    );
}

#[test]
fn modules_a_directory_holds_go_by_their_file_names() {
    let got = edges(&[
        USER,
        (
            "store/index.js",
            "import Vuex from 'vuex'\n\
             const files = require.context('./modules', true, /\\.js$/)\n\
             const modules = files.keys().reduce((modules, modulePath) => {\n\
               const moduleName = modulePath.replace(/^\\.\\/(.*)\\.\\w+$/, '$1')\n\
               modules[moduleName] = files(modulePath).default\n\
               return modules\n\
             }, {})\n\
             const store = new Vuex.Store({ modules })\n\
             export default store\n",
        ),
        (
            "main.ts",
            "import store from './store';\n\
             export function start() { store.dispatch(`user/login`); }\n",
        ),
    ]);
    assert!(got.contains("start -> actions.login high"), "{got:?}");
}

#[test]
fn another_store_is_no_vuex_store() {
    let got = edges(&[
        USER,
        (
            "main.js",
            "import { createStore } from 'redux';\n\
             const store = createStore({ modules: {}, actions: { ping() {} } });\n\
             export function start() { store.dispatch('ping'); store.dispatch('login'); }\n\
             export function go(commit) { commit('SET'); }\n",
        ),
    ]);
    assert!(
        got.iter()
            .all(|e| !e.starts_with("start") && !e.starts_with("go")),
        "{got:?}"
    );
}
