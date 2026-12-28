//! A call that dispatches on the run-time type of `self`/`this` — written
//! `self.m()`/`this.m()` or as a bare `m()` reaching a member of the
//! calling class — is `high` only when no class derived from the
//! caller's overrides the member; otherwise it is `medium` and also
//! reaches each override. A definition found by name alone through an
//! import that names something else, and a Haskell type class method, are
//! never `high` either.

use std::collections::{BTreeMap, BTreeSet};
use std::fs;

use cgg::{RunOptions, analyze};

/// `(src qn, dst qn)` to the confidences of its edges, one per site.
type Confs = BTreeMap<(String, String), BTreeSet<String>>;

fn confs(files: &[(&str, &str)]) -> Confs {
    confs_with(files, |_| {})
}

fn confs_with(files: &[(&str, &str)], set: impl Fn(&mut RunOptions)) -> Confs {
    let td = tempfile::TempDir::new().unwrap();
    for (name, body) in files {
        let p = td.path().join(name);
        fs::create_dir_all(p.parent().unwrap()).unwrap();
        fs::write(&p, body).unwrap();
    }
    let mut opts = RunOptions::new(vec![td.path().to_path_buf()]);
    opts.no_entry_nodes = true;
    set(&mut opts);
    let o = analyze(&opts).expect("analyze");
    let g = &o.graph;
    let mut out = Confs::new();
    for e in &g.edges {
        let (Some(s), Some(d)) = (g.callables.get(&e.src), g.callables.get(&e.dst))
        else {
            continue;
        };
        out.entry((s.qualified_name.clone(), d.qualified_name.clone()))
            .or_default()
            .insert(format!("{:?}", e.confidence).to_lowercase());
    }
    out
}

fn get<'c>(c: &'c Confs, src: &str, dst: &str) -> Option<&'c BTreeSet<String>> {
    c.get(&(src.to_string(), dst.to_string()))
}

/// `(language, files, caller, base member, override, untouched member)`.
type Row = (
    &'static str,
    &'static [(&'static str, &'static str)],
    &'static str,
    &'static str,
    &'static str,
    &'static str,
);

const ROWS: &[Row] = &[
    (
        "java",
        &[
            (
                "B.java",
                "package p;\npublic class B {\n    public void n() { m(); this.m(); k(); }\n    public void m() {}\n    public void k() {}\n}\n",
            ),
            (
                "C.java",
                "package p;\npublic class C extends B {\n    @Override\n    public void m() {}\n}\n",
            ),
        ],
        "p.B.n",
        "p.B.m",
        "p.C.m",
        "p.B.k",
    ),
    (
        "csharp",
        &[
            (
                "B.cs",
                "namespace P {\npublic class B {\n    public void N() { M(); this.M(); K(); }\n    public virtual void M() {}\n    public void K() {}\n}\n}\n",
            ),
            (
                "C.cs",
                "namespace P {\npublic class C : B {\n    public override void M() {}\n}\n}\n",
            ),
        ],
        "P.B.N",
        "P.B.M",
        "P.C.M",
        "P.B.K",
    ),
    (
        "kotlin",
        &[
            (
                "B.kt",
                "package p\nopen class B {\n    fun n() { m(); this.m(); k() }\n    open fun m() {}\n    fun k() {}\n}\n",
            ),
            (
                "C.kt",
                "package p\nclass C : B() {\n    override fun m() {}\n}\n",
            ),
        ],
        "p.B.n",
        "p.B.m",
        "p.C.m",
        "p.B.k",
    ),
    (
        "scala",
        &[
            (
                "B.scala",
                "package p\nclass B {\n  def n(): Unit = { m(); this.m(); k() }\n  def m(): Unit = {}\n  def k(): Unit = {}\n}\n",
            ),
            (
                "C.scala",
                "package p\nclass C extends B {\n  override def m(): Unit = {}\n}\n",
            ),
        ],
        "B::n",
        "B::m",
        "C::m",
        "B::k",
    ),
    (
        "swift",
        &[
            (
                "B.swift",
                "class B {\n    func n() { m(); self.m(); k() }\n    func m() {}\n    func k() {}\n}\n",
            ),
            ("C.swift", "class C: B {\n    override func m() {}\n}\n"),
        ],
        "B.n",
        "B.m",
        "C.m",
        "B.k",
    ),
    (
        "dart",
        &[
            (
                "b.dart",
                "class B {\n  void n() { m(); this.m(); k(); }\n  void m() {}\n  void k() {}\n}\n",
            ),
            (
                "c.dart",
                "import 'b.dart';\nclass C extends B {\n  @override\n  void m() {}\n}\n",
            ),
        ],
        "B::n",
        "B::m",
        "C::m",
        "B::k",
    ),
    (
        "ruby",
        &[
            (
                "b.rb",
                "class B\n  def n\n    m\n    self.m\n    k\n  end\n  def m; end\n  def k; end\nend\n",
            ),
            ("c.rb", "class C < B\n  def m; end\nend\n"),
        ],
        "B::n",
        "B::m",
        "C::m",
        "B::k",
    ),
    (
        "groovy",
        &[
            (
                "B.groovy",
                "package p\nclass B {\n    def n() { m(); this.m(); k() }\n    def m() {}\n    def k() {}\n}\n",
            ),
            (
                "C.groovy",
                "package p\nclass C extends B {\n    def m() {}\n}\n",
            ),
        ],
        "p.B.n",
        "p.B.m",
        "p.C.m",
        "p.B.k",
    ),
    (
        "python",
        &[
            (
                "b.py",
                "class B:\n    def n(self):\n        self.m()\n        self.k()\n\n    def m(self):\n        pass\n\n    def k(self):\n        pass\n",
            ),
            (
                "c.py",
                "from b import B\n\n\nclass C(B):\n    def m(self):\n        pass\n",
            ),
        ],
        "b.B.n",
        "b.B.m",
        "c.C.m",
        "b.B.k",
    ),
    (
        "typescript",
        &[
            (
                "b.ts",
                "export class B {\n    n() { this.m(); this.k(); }\n    m() {}\n    k() {}\n}\n",
            ),
            (
                "c.ts",
                "import { B } from \"./b\";\nexport class C extends B {\n    m() {}\n}\n",
            ),
        ],
        "B.n",
        "B.m",
        "C.m",
        "B.k",
    ),
];

#[test]
fn a_dispatched_call_overridden_below_is_a_guess_and_reaches_the_override() {
    for (lang, files, caller, base, over, other) in ROWS {
        let c = confs(files);
        let to_base = get(&c, caller, base);
        assert!(
            to_base.is_some_and(|s| !s.contains("high")),
            "{lang}: {caller} -> {base} must be bound, never high: {c:?}"
        );
        let to_over = get(&c, caller, over);
        assert!(
            to_over.is_some_and(|s| s.iter().all(|x| x == "medium")),
            "{lang}: {caller} -> {over} must be a medium edge: {c:?}"
        );
        assert_eq!(
            get(&c, caller, other).map(|s| s.iter().cloned().collect::<Vec<_>>()),
            Some(vec!["high".to_string()]),
            "{lang}: {caller} -> {other} has no override and stays high: {c:?}"
        );
    }
}

/// C++: a `virtual` member overridden below is a guess; its overrides are
/// reached only through the opt-in dynamic fan-out. A non-virtual member
/// is hidden, not overridden, and stays certain.
#[test]
fn cpp_this_call_to_an_overridden_virtual_is_a_guess() {
    let c = confs(&[
        (
            "b.h",
            "class B {\npublic:\n    void n() { m(); this->m(); k(); }\n    virtual void m() {}\n    void k() {}\n};\n",
        ),
        (
            "c.h",
            "#include \"b.h\"\nclass C : public B {\npublic:\n    void m() override {}\n    void k() {}\n};\n",
        ),
    ]);
    assert!(
        get(&c, "B::n", "B::m").is_some_and(|s| !s.contains("high")),
        "{c:?}"
    );
    assert!(get(&c, "B::n", "C::m").is_none(), "{c:?}");
    assert!(
        get(&c, "B::n", "B::k").is_some_and(|s| s.contains("high")),
        "{c:?}"
    );
    assert!(get(&c, "B::n", "C::k").is_none(), "{c:?}");
}

/// C#: a member that is not `virtual` is hidden by a derived `new`
/// member, never overridden: the call is the member's, certain, and
/// never the derived class's.
#[test]
fn csharp_non_virtual_member_hidden_below_stays_certain() {
    let c = confs(&[(
        "B.cs",
        "namespace P {\npublic class B {\n    public void N() { M(); this.M(); }\n    public void M() {}\n}\npublic class C : B { public new void M() {} }\n}\n",
    )]);
    assert_eq!(
        get(&c, "P.B.N", "P.B.M").map(|s| s.iter().cloned().collect::<Vec<_>>()),
        Some(vec!["high".to_string()]),
        "{c:?}"
    );
    assert!(get(&c, "P.B.N", "P.C.M").is_none(), "{c:?}");
}

/// A definition found by name alone, whose name the file imports from a
/// path that names something else, is a guess; the imported one is not.
#[test]
fn an_import_naming_something_else_vouches_for_nothing_found_by_name() {
    let rust = confs(&[
        (
            "Cargo.toml",
            "[package]\nname = \"demo\"\nversion = \"0.1.0\"\n",
        ),
        (
            "src/lib.rs",
            "mod a;\nmod b;\nuse ext::helper;\nuse crate::b::right;\npub fn run() { helper(); right(); }\n",
        ),
        ("src/a.rs", "pub fn helper() {}\n"),
        ("src/b.rs", "pub fn right() {}\n"),
    ]);
    assert!(
        get(&rust, "demo::run", "demo::a::helper").is_none_or(|s| !s.contains("high")),
        "{rust:?}"
    );
    assert!(
        get(&rust, "demo::run", "demo::b::right").is_some_and(|s| s.contains("high")),
        "{rust:?}"
    );
    let groovy = confs(&[
        (
            "Main.groovy",
            "package app\nimport static lib.Util.helper\nimport static app.Other.right\nclass Main { def run() { helper(); right() } }\n",
        ),
        (
            "Other.groovy",
            "package app\nclass Other {\n static def right() {}\n static def helper() {}\n}\n",
        ),
    ]);
    assert!(
        get(&groovy, "app.Main.run", "app.Other.helper")
            .is_none_or(|s| !s.contains("high")),
        "{groovy:?}"
    );
    assert!(
        get(&groovy, "app.Main.run", "app.Other.right")
            .is_some_and(|s| s.contains("high")),
        "{groovy:?}"
    );
}

/// Haskell: which instance's method a call runs is chosen by its
/// argument's type, so the tree's only instance is still a guess; a
/// plain function stays certain.
#[test]
fn haskell_type_class_method_is_never_certain() {
    let c = confs(&[
        (
            "Pretty.hs",
            "module Pretty where\n\nclass Pretty a where\n  pretty :: a -> String\n\ndata Foo = Foo\n\ninstance Pretty Foo where\n  pretty _ = \"foo\"\n",
        ),
        (
            "Main.hs",
            "module Main where\nimport Pretty\n\nrender :: Pretty a => a -> String\nrender x = pretty x\n\nhelper :: Int -> Int\nhelper n = n + 1\n\nmain :: IO ()\nmain = putStrLn (render Foo) >> print (helper 1)\n",
        ),
    ]);
    assert!(
        get(&c, "Main.render", "Pretty.pretty").is_some_and(|s| !s.contains("high")),
        "{c:?}"
    );
    assert!(
        get(&c, "Main.main", "Main.helper").is_some_and(|s| s.contains("high")),
        "{c:?}"
    );
}

/// What an import vouches for when the lookup found the callee by name:
/// in Rust, a module above the callee's (a `pub use` re-export); in
/// TypeScript, the callee's file through a package name. Both stay
/// `high`; a TypeScript import of a file that does not hold the callee
/// does not.
#[test]
fn an_import_of_the_callee_module_or_file_still_vouches() {
    let rust = confs(&[
        (
            "Cargo.toml",
            "[package]\nname = \"demo\"\nversion = \"0.1.0\"\n",
        ),
        ("src/lib.rs", "pub mod config;\npub mod app;\n"),
        ("src/config/mod.rs", "mod session;\npub use session::*;\n"),
        ("src/config/session.rs", "pub fn stop() {}\n"),
        (
            "src/app.rs",
            "use crate::config::stop;\npub fn quit() { stop(); }\n",
        ),
    ]);
    assert!(
        get(&rust, "demo::app::quit", "demo::config::session::stop")
            .is_some_and(|s| s.contains("high")),
        "{rust:?}"
    );
    // A path of the caller's own crate whose module the qualified name
    // does not spell (a binary rooted below `src/`) still names the one
    // definition the compiler found.
    let bin = confs(&[
        (
            "Cargo.toml",
            "[package]\nname = \"demo\"\nversion = \"0.1.0\"\n[[bin]]\nname = \"d\"\npath = \"crates/core/main.rs\"\n",
        ),
        ("crates/core/main.rs", "mod flags;\nfn main() {}\n"),
        ("crates/core/flags/mod.rs", "mod parse;\nmod defs;\n"),
        (
            "crates/core/flags/parse.rs",
            "pub(crate) fn parse_low(x: i32) -> i32 { x }\n",
        ),
        (
            "crates/core/flags/defs.rs",
            "use crate::flags::parse::parse_low;\nfn run() { parse_low(1); }\n",
        ),
    ]);
    assert!(
        bin.iter().any(|(k, v)| k.0.ends_with("defs::run")
            && k.1.ends_with("parse::parse_low")
            && v.contains("high")),
        "{bin:?}"
    );
    // An integration test's shared helpers (`tests/common/mod.rs`,
    // `mod common; use common::f;`).
    let shared = confs(&[
        (
            "Cargo.toml",
            "[package]\nname = \"demo\"\nversion = \"0.1.0\"\n",
        ),
        ("src/lib.rs", "pub fn lib_fn() {}\n"),
        ("tests/common/mod.rs", "pub fn make_cmd() -> i32 { 1 }\n"),
        (
            "tests/it.rs",
            "mod common;\nuse common::make_cmd;\n#[test]\nfn runs() { make_cmd(); }\n",
        ),
    ]);
    assert!(
        shared.iter().any(|(k, v)| k.0.ends_with("::runs")
            && k.1.ends_with("make_cmd")
            && v.contains("high")),
        "{shared:?}"
    );
    // The default export is a wrapped value the module lookup cannot
    // follow, so the call is found by name.
    let ts = confs(&[
        ("pkgs/lib/package.json", "{\"name\":\"@scope/lib\"}\n"),
        ("pkgs/other/package.json", "{\"name\":\"@scope/other\"}\n"),
        (
            "pkgs/lib/src/getHooks.ts",
            "function wrap(f: any) { return f; }\nexport function getHooks() { return 1; }\nexport default wrap(getHooks);\n",
        ),
        (
            "pkgs/other/src/helper.ts",
            "export function helper() { return 2; }\nexport default helper;\n",
        ),
        (
            "app/main.ts",
            "import getHooks from \"@scope/lib/src/getHooks\";\nimport helper from \"@scope/lib/src/helper\";\nexport function run() { getHooks(); helper(); }\n",
        ),
    ]);
    assert!(
        get(&ts, "run", "getHooks").is_some_and(|s| s.contains("high")),
        "{ts:?}"
    );
    // `helper` is imported from a file that does not exist; the one
    // found by name is another package's.
    assert!(
        get(&ts, "run", "helper").is_none_or(|s| !s.contains("high")),
        "{ts:?}"
    );
    // A relative import of a directory's index whose default export is
    // the wrapped function.
    let rel = confs(&[
        (
            "ui/filters/index.ts",
            "function wrap(f: any) { return f; }\nfunction Filters() { return 1; }\nexport default wrap(Filters);\n",
        ),
        (
            "ui/filters/index.test.ts",
            "import Filters from \"./index\";\nexport function check() { Filters(); }\n",
        ),
    ]);
    assert!(
        get(&rel, "check", "Filters").is_some_and(|s| s.contains("high")),
        "{rel:?}"
    );
}

/// `--dynamic-dispatch` links a Python `Protocol` to the classes that have
/// its every method, whether they name it or not.
#[test]
fn a_python_protocol_reaches_the_classes_that_fit_it() {
    let files = &[
        (
            "p.py",
            "from typing import Protocol\nclass Store(Protocol):\n    \
             def save(self): ...\n    def load(self): ...\n\
             class Named(Store):\n    def save(self): pass\n    def load(self): pass\n\
             def use(s: Store): s.save()\n",
        ),
        (
            "q.py",
            "class Base:\n    def load(self): pass\n\
             class Disk(Base):\n    def save(self): pass\n\
             class Half:\n    def save(self): pass\n",
        ),
        (
            "tests/test_p.py",
            "class Fake:\n    def save(self): pass\n    def load(self): pass\n",
        ),
    ];
    let on = confs_with(files, |o| o.dynamic_dispatch = true);
    let low = |dst: &str, src: &str| {
        let c = get(&on, src, dst).map(|c| c.iter().map(String::as_str).collect());
        c == Some(vec!["low"])
    };
    assert!(low("q.Disk.save", "p.Store.save"), "{on:#?}");
    assert!(low("q.Base.load", "p.Store.load"), "{on:#?}");
    assert!(
        get(&on, "p.Store.save", "p.Named.save").is_some(),
        "{on:#?}"
    );
    assert!(get(&on, "p.Store.save", "q.Half.save").is_none(), "{on:#?}");
    assert!(!on.keys().any(|(_, d)| d.contains("Fake")), "{on:#?}");
    let off = confs(files);
    assert!(
        get(&off, "p.Store.save", "q.Disk.save").is_none(),
        "{off:#?}"
    );
}
