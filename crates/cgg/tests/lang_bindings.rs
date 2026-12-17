//! Bindings a call goes through, per language (0.19.2):
//!
//! * Go: a parameter named like an import and typed by the calling
//!   package's own type is that type, in its function only;
//! * a local or parameter named like a standard-library module is never
//!   that module in the external buckets (Go, Python);
//! * Python: `self.params = {}` types the field as `dict`; `f =
//!   self.loader.load; f()` reads the field; a class-level `f = helper`
//!   or `self.check = self._check` makes `self.f()` the call it holds;
//! * Kotlin: a bare call reaches a top-level function of the caller's own
//!   package with no import, and never one of a package it does not
//!   import; a lambda parameter named like an import shadows it;
//! * Rust: `let p = T::new(..).await?` types `p`; an `if let Some(x)`
//!   over a method-chain `let` types `x`; a by-name binding through a
//!   `use` of another path is not `high`;
//! * Python: `self.f()` never reaches a module function by name.
//!
//! Edges are `(caller qn, callee qn, confidence)`.

use std::collections::BTreeSet;
use std::fs;

use cgg::{RunOptions, analyze};

type Edge = (String, String, String);

fn run(files: &[(&str, &str)], stdlib: bool) -> BTreeSet<Edge> {
    let td = tempfile::TempDir::new().unwrap();
    for (name, body) in files {
        let p = td.path().join(name);
        fs::create_dir_all(p.parent().unwrap()).unwrap();
        fs::write(&p, body).unwrap();
    }
    let mut opts = RunOptions::new(vec![td.path().to_path_buf()]);
    opts.include_stdlib = stdlib;
    let o = analyze(&opts).expect("analyze");
    let g = &o.graph;
    g.edges
        .iter()
        .filter_map(|e| {
            let s = g.callables.get(&e.src)?;
            let d = g.callables.get(&e.dst)?;
            Some((
                s.qualified_name.clone(),
                d.qualified_name.clone(),
                format!("{:?}", e.confidence).to_lowercase(),
            ))
        })
        .collect()
}

fn edges(files: &[(&str, &str)]) -> BTreeSet<Edge> {
    run(files, false)
}

fn has(es: &BTreeSet<Edge>, src: &str, dst: &str) -> bool {
    es.iter().any(|(s, d, _)| s == src && d == dst)
}

fn conf(es: &BTreeSet<Edge>, src: &str, dst: &str) -> Option<String> {
    es.iter()
        .find(|(s, d, _)| s == src && d == dst)
        .map(|(_, _, c)| c.clone())
}

const GO_MOD: &str = "module example.com/m\n\ngo 1.21\n";

#[test]
fn go_parameter_named_like_an_import_takes_its_own_package_type() {
    let es = run(
        &[
            ("go.mod", GO_MOD),
            (
                "main.go",
                "package main\n\nimport \"net/url\"\n\ntype Q struct{}\n\nfunc (q *Q) Parse(s string) {}\n\nfunc main() {\n\turl.Parse(\"x\")\n}\n\nfunc g(url *Q) {\n\turl.Parse(\"x\")\n}\n",
            ),
        ],
        true,
    );
    assert_eq!(
        conf(&es, "main.g", "main.Q.Parse").as_deref(),
        Some("high"),
        "{es:?}"
    );
    // The package's own call is still the standard library's, in the
    // function that has no such parameter.
    assert!(!has(&es, "main.main", "main.Q.Parse"), "{es:?}");
    assert!(has(&es, "main.main", "<stdlib>::url::Parse"), "{es:?}");
    assert!(!has(&es, "main.g", "<stdlib>::url::Parse"), "{es:?}");
}

#[test]
fn go_local_named_like_a_stdlib_package_is_not_stdlib() {
    let es = run(
        &[
            ("go.mod", GO_MOD),
            (
                "main.go",
                "package main\n\nimport (\n\t\"strings\"\n\n\t\"example.com/m/lib\"\n)\n\nfunc main() {\n\tstrings.ToUpper(\"a\")\n}\n\nfunc h() {\n\tstrings := lib.Make()\n\tstrings.Split(\"a\")\n}\n",
            ),
            (
                "lib/lib.go",
                "package lib\n\ntype B struct{}\n\nfunc Make() *B { return &B{} }\n",
            ),
        ],
        true,
    );
    assert!(
        has(&es, "main.main", "<stdlib>::strings::ToUpper"),
        "{es:?}"
    );
    assert!(
        !es.iter()
            .any(|(s, d, _)| s == "main.h" && d.starts_with("<stdlib>::strings")),
        "{es:?}"
    );
}

#[test]
fn python_parameter_named_like_a_stdlib_module_is_not_stdlib() {
    let es = run(
        &[(
            "a.py",
            "import json\n\ndef f(data):\n    json.dumps(data)\n\ndef g(json):\n    json.dumps(1)\n",
        )],
        true,
    );
    assert!(has(&es, "a.f", "<stdlib>::json::dumps"), "{es:?}");
    assert!(
        !es.iter()
            .any(|(s, d, _)| s == "a.g" && d.starts_with("<stdlib>::json")),
        "{es:?}"
    );
}

const PY_STORE: &str = "class Store:\n    def get(self, k):\n        pass\n";

#[test]
fn python_self_container_field_is_a_dict() {
    let es = run(
        &[
            ("pkg/__init__.py", ""),
            ("pkg/store.py", PY_STORE),
            (
                "pkg/handler.py",
                "from pkg.store import Store\n\nclass H:\n    def __init__(self):\n        self.params = {}\n        self.other = {}\n\n    def reset(self, o):\n        self.other = o\n\n    def run(self):\n        self.params.get('x')\n        self.other.get('y')\n",
            ),
        ],
        true,
    );
    assert!(
        has(&es, "pkg.handler.H.run", "<stdlib>::dict::get"),
        "{es:?}"
    );
    assert!(
        !has(&es, "pkg.handler.H.run", "pkg.store.Store.get"),
        "{es:?}"
    );
}

#[test]
fn python_rebound_container_field_stays_untyped() {
    let td = tempfile::TempDir::new().unwrap();
    fs::write(td.path().join("store.py"), PY_STORE).unwrap();
    fs::write(
        td.path().join("h.py"),
        "class H:\n    def __init__(self):\n        self.other = {}\n\n    def reset(self, o):\n        self.other = o\n\n    def run(self):\n        self.other.get('y')\n",
    )
    .unwrap();
    let o = analyze(&RunOptions::new(vec![td.path().to_path_buf()])).expect("analyze");
    // `self.other` may hold anything: the site is still an open question
    // about an in-tree `get`, never read as `dict`.
    assert!(
        o.graph
            .unresolved
            .iter()
            .any(|u| u.name == "get" && u.receiver_hint == "self.other"),
        "{:?}",
        o.graph.unresolved
    );
}

#[test]
fn python_member_alias_through_a_self_field() {
    let es = edges(&[(
        "a.py",
        "class Loader:\n    def load(self):\n        pass\n\nclass Other:\n    def load(self):\n        pass\n\nclass Svc:\n    def __init__(self):\n        self.loader = Loader()\n\n    def run(self):\n        f = self.loader.load\n        f()\n",
    )]);
    assert!(has(&es, "a.Svc.run", "a.Loader.load"), "{es:?}");
    assert!(!has(&es, "a.Svc.run", "a.Other.load"), "{es:?}");
}

#[test]
fn python_class_assigned_callable_fields() {
    let es = edges(&[(
        "a.py",
        "def helper():\n    pass\n\ndef cb():\n    pass\n\nclass C:\n    f = helper\n\n    def __init__(self, cb):\n        self.check = self._check\n        self.cb = cb\n\n    def _check(self):\n        pass\n\n    def run(self):\n        self.f()\n        self.check()\n        self.cb()\n",
    )]);
    assert!(has(&es, "a.C.run", "a.helper"), "{es:?}");
    assert!(has(&es, "a.C.run", "a.C._check"), "{es:?}");
    // A field is the class's own assignment, which a subclass may
    // replace: the call it holds is a reading, never `high`.
    assert_eq!(
        conf(&es, "a.C.run", "a.helper").as_deref(),
        Some("medium"),
        "{es:?}"
    );
    // `self.cb` holds the constructor's argument, never the module's `cb`:
    // attribute lookup on `self` does not read module globals.
    assert!(!has(&es, "a.C.run", "a.cb"), "{es:?}");
}

#[test]
fn kotlin_same_package_bare_call_without_imports() {
    let es = edges(&[
        ("a/One.kt", "package com.ex.a\n\nfun helper(): Int = 1\n"),
        (
            "a/Two.kt",
            "package com.ex.a\n\nfun other() {\n    helper()\n}\n",
        ),
        (
            "a/Three.kt",
            "package com.ex.a\n\nimport kotlin.math.max\n\nfun third() {\n    helper()\n}\n",
        ),
        ("b/Four.kt", "package com.ex.b\n\nfun helper(): Int = 2\n"),
    ]);
    assert!(has(&es, "com.ex.a.other", "com.ex.a.helper"), "{es:?}");
    assert!(has(&es, "com.ex.a.third", "com.ex.a.helper"), "{es:?}");
    // Another package's top-level function needs an import.
    assert!(!has(&es, "com.ex.a.other", "com.ex.b.helper"), "{es:?}");
    assert!(!has(&es, "com.ex.a.third", "com.ex.b.helper"), "{es:?}");
}

#[test]
fn kotlin_lambda_parameter_shadows_an_import() {
    let es = edges(&[
        ("lib/P.kt", "package com.lib\n\nfun process(x: Int) {}\n"),
        (
            "k/L.kt",
            "package k\n\nimport com.lib.process\n\nfun use(items: List<(Int) -> Unit>) {\n    items.forEach { process -> process(1) }\n}\n\nfun direct() {\n    process(2)\n}\n",
        ),
    ]);
    assert!(!has(&es, "k.use", "com.lib.process"), "{es:?}");
    assert!(has(&es, "k.direct", "com.lib.process"), "{es:?}");
}

#[test]
fn rust_awaited_try_constructor_types_its_local() {
    let es = edges(&[
        (
            "Cargo.toml",
            "[package]\nname = \"rs1\"\nversion = \"0.1.0\"\nedition = \"2021\"\n",
        ),
        (
            "src/main.rs",
            "pub struct FooProxy;\nimpl FooProxy {\n    pub async fn new(c: &u8) -> Result<FooProxy, ()> { Ok(FooProxy) }\n    pub fn ping(&self) {}\n}\npub struct BarProxy;\nimpl BarProxy {\n    pub fn ping(&self) {}\n}\npub async fn run(c: &u8) -> Result<(), ()> {\n    let p = FooProxy::new(c).await?;\n    p.ping();\n    Ok(())\n}\nfn main() {}\n",
        ),
    ]);
    assert_eq!(
        conf(&es, "rs1::run", "rs1::FooProxy::ping").as_deref(),
        Some("high"),
        "{es:?}"
    );
    assert!(!has(&es, "rs1::run", "rs1::BarProxy::ping"), "{es:?}");
}

#[test]
fn rust_pattern_over_a_method_chain_let() {
    let es = edges(&[
        (
            "Cargo.toml",
            "[package]\nname = \"rs1\"\nversion = \"0.1.0\"\nedition = \"2021\"\n",
        ),
        (
            "src/main.rs",
            "pub struct Item;\nimpl Item { pub fn go(&self) {} }\npub struct Other;\nimpl Other { pub fn go(&self) {} }\npub struct Repo;\nimpl Repo {\n    pub fn find(&self) -> Option<Item> { None }\n    pub fn first(&self) -> Result<Item, ()> { Err(()) }\n}\npub fn run(r: Repo) {\n    let found = r.find();\n    if let Some(i) = found {\n        i.go();\n    }\n    let res = r.first();\n    if let Ok(j) = res {\n        j.go();\n    }\n    let maybe: Option<Item> = None;\n    if let Some(k) = maybe {\n        k.go();\n    }\n}\nfn main() {}\n",
        ),
    ]);
    assert_eq!(
        conf(&es, "rs1::run", "rs1::Item::go").as_deref(),
        Some("high"),
        "{es:?}"
    );
    assert!(!has(&es, "rs1::run", "rs1::Other::go"), "{es:?}");
}

#[test]
fn rust_by_name_binding_through_an_import_of_another_path_is_not_high() {
    let es = edges(&[
        (
            "Cargo.toml",
            "[package]\nname = \"rs2\"\nversion = \"0.1.0\"\nedition = \"2021\"\n\n[dependencies]\next = \"1\"\n",
        ),
        (
            "src/main.rs",
            "mod a;\nmod b;\nmod c;\nuse ext::helper;\nuse crate::b::other;\nuse crate::b::third as renamed;\nuse c::inner::fourth;\nfn main() {\n    helper();\n    other();\n    renamed();\n    fourth();\n}\n",
        ),
        ("src/a.rs", "pub fn helper() {}\n"),
        ("src/b.rs", "pub fn other() {}\npub fn third() {}\n"),
        ("src/c.rs", "pub mod inner {\n    pub fn fourth() {}\n}\n"),
    ]);
    // `use ext::helper`, `ext` a dependency the manifest declares, names
    // an outside crate's `helper`, not this one.
    assert_ne!(
        conf(&es, "rs2::main", "rs2::a::helper").as_deref(),
        Some("high"),
        "{es:?}"
    );
    // Imports naming the callee's path stay certain, renamed or not.
    assert_eq!(
        conf(&es, "rs2::main", "rs2::b::other").as_deref(),
        Some("high"),
        "{es:?}"
    );
    assert_eq!(
        conf(&es, "rs2::main", "rs2::b::third").as_deref(),
        Some("high"),
        "{es:?}"
    );
    // A head naming a module of the tree is no outside crate.
    assert_eq!(
        conf(&es, "rs2::main", "rs2::c::inner::fourth").as_deref(),
        Some("high"),
        "{es:?}"
    );
}

#[test]
fn python_class_field_a_subclass_reassigns_is_not_certain() {
    let es = edges(&[(
        "a.py",
        "class Text:\n    def __init__(self, u):\n        pass\n\nclass Html(Text):\n    def __init__(self, u):\n        pass\n\nclass T:\n    response_class = Text\n\n    def test_a(self):\n        self.response_class('x')\n\nclass H(T):\n    response_class = Html\n",
    )]);
    // `test_a` also runs on `H`, where the field holds `Html`.
    assert_eq!(
        conf(&es, "a.T.test_a", "a.Text.__init__").as_deref(),
        Some("medium"),
        "{es:?}"
    );
}

/// A typed call reaches every `#[cfg]` twin of the method (one file, one
/// qualified name), as an overload set, never the one indexed last.
#[test]
fn rust_typed_call_reaches_every_cfg_twin() {
    let td = tempfile::TempDir::new().unwrap();
    for (name, body) in [
        (
            "Cargo.toml",
            "[package]\nname = \"rs3\"\nversion = \"0.1.0\"\nedition = \"2021\"\n",
        ),
        (
            "src/main.rs",
            "mod output;\nuse crate::output::OutputType;\nfn run(o: Option<OutputType>, t: &OutputType) {\n    if let Some(ot) = &o {\n        ot.is_pager();\n    }\n    t.is_pager();\n}\nfn main() {}\n",
        ),
        (
            "src/output.rs",
            "pub enum OutputType { Stdout }\nimpl OutputType {\n    #[cfg(feature = \"paging\")]\n    pub(crate) fn is_pager(&self) -> bool { true }\n    #[cfg(not(feature = \"paging\"))]\n    pub(crate) fn is_pager(&self) -> bool { false }\n}\n",
        ),
    ] {
        let p = td.path().join(name);
        fs::create_dir_all(p.parent().unwrap()).unwrap();
        fs::write(&p, body).unwrap();
    }
    let o = analyze(&RunOptions::new(vec![td.path().to_path_buf()])).expect("analyze");
    let g = &o.graph;
    for line in [5, 7] {
        let mut lines: Vec<(u32, String)> = g
            .edges
            .iter()
            .filter(|e| e.site_line == line)
            .filter_map(|e| {
                let d = g.callables.get(&e.dst)?;
                (d.simple_name == "is_pager")
                    .then(|| (d.start_line, format!("{:?}", e.confidence).to_lowercase()))
            })
            .collect();
        lines.sort();
        assert_eq!(
            lines,
            vec![(4, "medium".to_string()), (6, "medium".to_string())],
            "line {line}"
        );
    }
}
