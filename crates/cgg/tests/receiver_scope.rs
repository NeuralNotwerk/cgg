//! What a receiver or bare name can reach, per language:
//!
//! * a parameter or local beats an import of the same name;
//! * Python `import a, b` is two imports;
//! * Python `for` targets and comprehension variables are locals;
//! * `self.m()` / `this.m()` reaches the calling class and its bases,
//!   never an unrelated class of the caller's file;
//! * a builtin container's method (`params.get` on a dict literal) is
//!   no in-tree class's;
//! * Go `n := NewServer()` reads `NewServer`'s declared result, and
//!   `x := &T{}` types `x`;
//! * a TypeScript module augmentation's member is reached through the
//!   dependency's type.
//!
//! Edges are `(caller qn, callee qn, confidence)`.

use std::collections::BTreeSet;
use std::fs;

use cgg::{RunOptions, analyze};

type Edge = (String, String, String);

/// `(language, files, caller, base member, unrelated member)`.
type SelfRow = (
    &'static str,
    &'static [(&'static str, &'static str)],
    &'static str,
    &'static str,
    &'static str,
);

fn edges(files: &[(&str, &str)]) -> BTreeSet<Edge> {
    let td = tempfile::TempDir::new().unwrap();
    for (name, body) in files {
        let p = td.path().join(name);
        fs::create_dir_all(p.parent().unwrap()).unwrap();
        fs::write(&p, body).unwrap();
    }
    let o = analyze(&RunOptions::new(vec![td.path().to_path_buf()])).expect("analyze");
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

fn has(es: &BTreeSet<Edge>, src: &str, dst: &str) -> bool {
    es.iter().any(|(s, d, _)| s == src && d == dst)
}

fn conf(es: &BTreeSet<Edge>, src: &str, dst: &str) -> Option<String> {
    es.iter()
        .find(|(s, d, _)| s == src && d == dst)
        .map(|(_, _, c)| c.clone())
}

#[test]
fn a_parameter_named_like_an_import_shadows_it_js() {
    let es = edges(&[
        ("actions.js", "export function save(x) { return x; }\n"),
        (
            "comp.js",
            "import { save } from './actions';\nexport function Comp({ save }) {\n  save(1);\n}\nexport function Other() {\n  save(2);\n}\n",
        ),
    ]);
    assert!(!has(&es, "Comp", "save"), "{es:?}");
    assert!(has(&es, "Other", "save"), "{es:?}");
}

#[test]
fn a_parameter_named_like_an_import_shadows_it_python() {
    let es = edges(&[
        ("helpers.py", "def save(x):\n    return x\n"),
        (
            "main.py",
            "from helpers import save\n\ndef comp(save):\n    save(1)\n\ndef other():\n    save(2)\n",
        ),
    ]);
    assert!(!has(&es, "main.comp", "helpers.save"), "{es:?}");
    assert!(has(&es, "main.other", "helpers.save"), "{es:?}");
}

#[test]
fn python_multi_module_import_lets_each_module_resolve() {
    let es = edges(&[
        ("mylib.py", "def go():\n    return 1\n"),
        ("app.py", "import os, mylib\n\ndef run():\n    mylib.go()\n"),
    ]);
    assert!(has(&es, "app.run", "mylib.go"), "{es:?}");
}

#[test]
fn python_loop_and_comprehension_targets_shadow_module_functions() {
    let es = edges(&[(
        "main.py",
        "def handler(x):\n    return x\n\ndef a(hs):\n    for handler in hs:\n        handler(1)\n\ndef b(hs):\n    return [handler(1) for handler in hs]\n\ndef c():\n    handler(2)\n",
    )]);
    assert!(!has(&es, "main.a", "main.handler"), "{es:?}");
    assert!(!has(&es, "main.b", "main.handler"), "{es:?}");
    assert!(has(&es, "main.c", "main.handler"), "{es:?}");
}

/// One row per language with classes: `S` derives from `Base` declared
/// in another file, and an unrelated class beside `S` declares the same
/// member. `self.inh()`/`this.inh()` is `Base`'s.
#[test]
fn self_calls_reach_the_calling_class_and_its_bases() {
    let rows: &[SelfRow] = &[
        (
            "python",
            &[
                (
                    "base.py",
                    "class Base:\n    def inh(self):\n        return 1\n",
                ),
                (
                    "main.py",
                    "from base import Base\n\nclass Unrelated:\n    def inh(self):\n        return 2\n\nclass S(Base):\n    def run(self):\n        self.inh()\n",
                ),
            ],
            "main.S.run",
            "base.Base.inh",
            "main.Unrelated.inh",
        ),
        (
            "java",
            &[
                (
                    "p/Base.java",
                    "package p;\npublic class Base {\n  public int inh() { return 1; }\n}\n",
                ),
                (
                    "p/Main.java",
                    "package p;\nclass Unrelated {\n  int inh() { return 2; }\n}\nclass S extends Base {\n  void run() { this.inh(); }\n}\n",
                ),
            ],
            "p.S.run",
            "p.Base.inh",
            "p.Unrelated.inh",
        ),
        (
            "csharp",
            &[
                (
                    "Base.cs",
                    "namespace P {\npublic class Base {\n  public int Inh() { return 1; }\n}\n}\n",
                ),
                (
                    "Main.cs",
                    "namespace P {\nclass Unrelated {\n  public int Inh() { return 2; }\n}\nclass S : Base {\n  void Run() { this.Inh(); }\n}\n}\n",
                ),
            ],
            "P.S.Run",
            "P.Base.Inh",
            "P.Unrelated.Inh",
        ),
        (
            "kotlin",
            &[
                (
                    "Base.kt",
                    "package p\nopen class Base {\n  fun inh(): Int = 1\n}\n",
                ),
                (
                    "Main.kt",
                    "package p\nclass Unrelated {\n  fun inh(): Int = 2\n}\nclass S : Base() {\n  fun run() { this.inh() }\n}\n",
                ),
            ],
            "p.S.run",
            "p.Base.inh",
            "p.Unrelated.inh",
        ),
        (
            "typescript",
            &[
                (
                    "base.ts",
                    "export class Base {\n  inh(): number { return 1; }\n}\n",
                ),
                (
                    "main.ts",
                    "import { Base } from './base';\nclass Unrelated {\n  inh(): number { return 2; }\n}\nclass S extends Base {\n  run() { this.inh(); }\n}\n",
                ),
            ],
            "S.run",
            "Base.inh",
            "Unrelated.inh",
        ),
        (
            "dart",
            &[
                ("base.dart", "class Base {\n  int inh() { return 1; }\n}\n"),
                (
                    "main.dart",
                    "import 'base.dart';\nclass Unrelated {\n  int inh() { return 2; }\n}\nclass S extends Base {\n  void run() { this.inh(); }\n}\n",
                ),
            ],
            "S::run",
            "Base::inh",
            "Unrelated::inh",
        ),
        (
            "swift",
            &[
                (
                    "Base.swift",
                    "class Base {\n  func inh() -> Int { return 1 }\n}\n",
                ),
                (
                    "Main.swift",
                    "class Unrelated {\n  func inh() -> Int { return 2 }\n}\nclass S: Base {\n  func run() { self.inh() }\n}\n",
                ),
            ],
            "S.run",
            "Base.inh",
            "Unrelated.inh",
        ),
        (
            "ruby",
            &[
                ("base.rb", "class Base\n  def inh\n    1\n  end\nend\n"),
                (
                    "main.rb",
                    "require_relative 'base'\nclass Unrelated\n  def inh\n    2\n  end\nend\nclass S < Base\n  def run\n    self.inh()\n  end\nend\n",
                ),
            ],
            "S::run",
            "Base::inh",
            "Unrelated::inh",
        ),
        (
            "scala",
            &[
                (
                    "Base.scala",
                    "package p\nclass Base {\n  def inh(): Int = 1\n}\n",
                ),
                (
                    "Main.scala",
                    "package p\nclass Unrelated {\n  def inh(): Int = 2\n}\nclass S extends Base {\n  def run(): Unit = {\n    this.inh()\n  }\n}\n",
                ),
            ],
            "S::run",
            "Base::inh",
            "Unrelated::inh",
        ),
    ];
    for (lang, files, caller, base, unrelated) in rows {
        let es = edges(files);
        assert!(!has(&es, caller, unrelated), "{lang}: {es:?}");
        assert!(has(&es, caller, base), "{lang}: {es:?}");
    }
}

#[test]
fn a_self_call_to_a_derived_class_member_is_a_guess() {
    let es = edges(&[(
        "main.py",
        "class Base:\n    def run(self):\n        self.hook()\n\nclass D(Base):\n    def hook(self):\n        return 1\n",
    )]);
    assert_eq!(
        conf(&es, "main.Base.run", "main.D.hook").as_deref(),
        Some("medium"),
        "{es:?}"
    );
}

#[test]
fn a_builtin_container_receiver_is_no_in_tree_class() {
    // Neither cgg nor a reader of its refusals may take `params.get` for
    // `Client.get`: the receiver is typed as the builtin.
    let td = tempfile::TempDir::new().unwrap();
    fs::write(
        td.path().join("client.py"),
        "class Client:\n    def get(self, k):\n        return k\n",
    )
    .unwrap();
    fs::write(
        td.path().join("web.py"),
        "def h():\n    params = {}\n    params.get('x')\n    xs = []\n    xs.append(1)\n",
    )
    .unwrap();
    fs::write(
        td.path().join("store.js"),
        "export class Store {\n  push(x) { return x; }\n}\nexport function f() {\n  const arr = [];\n  arr.push(1);\n}\n",
    )
    .unwrap();
    let o = analyze(&RunOptions::new(vec![td.path().to_path_buf()])).expect("analyze");
    for e in &o.graph.edges {
        let d = &o.graph.callables[&e.dst];
        assert!(
            d.qualified_name != "client.Client.get" && d.qualified_name != "Store.push",
            "{}",
            d.qualified_name
        );
    }
    let audit = serde_json::to_string(&o.events).unwrap();
    assert!(
        !audit.contains("\"receiver_hint\":\"params\""),
        "params.get is refused as an untyped receiver: {audit}"
    );
}

#[test]
fn a_rebound_container_local_stays_untyped() {
    // Two bindings of the name in the function: neither is the type.
    let es = edges(&[(
        "web.py",
        "class Client:\n    def get(self, k):\n        return k\n\ndef h(flag):\n    params = {}\n    if flag:\n        params = Client()\n    params.get('x')\n",
    )]);
    assert!(has(&es, "web.h", "web.Client.get"), "{es:?}");
}

#[test]
fn go_new_function_reads_its_declared_result() {
    let es = edges(&[
        ("go.mod", "module m\n\ngo 1.21\n"),
        (
            "a.go",
            "package m\n\ntype Logger struct{}\n\nfunc (l *Logger) Zap() {}\n\ntype Server struct{}\n\nfunc (s *Server) Zap() {}\n\nfunc NewServer() *Logger { return &Logger{} }\n\nfunc NewThing() {}\n\nfunc Run() {\n\tn := NewServer()\n\tn.Zap()\n}\n",
        ),
    ]);
    assert!(has(&es, "m.Run", "m.Logger.Zap"), "{es:?}");
    assert!(!has(&es, "m.Run", "m.Server.Zap"), "{es:?}");
}

#[test]
fn go_new_function_without_a_result_keeps_its_name_reading() {
    let es = edges(&[
        ("go.mod", "module m\n\ngo 1.21\n"),
        (
            "a.go",
            "package m\n\ntype Server struct{}\n\nfunc (s *Server) Zap() {}\n\ntype Other struct{}\n\nfunc (o *Other) Zap() {}\n\nfunc NewServer() {}\n\nfunc Run() {\n\tn := NewServer()\n\tn.Zap()\n}\n",
        ),
    ]);
    assert!(has(&es, "m.Run", "m.Server.Zap"), "{es:?}");
    assert!(!has(&es, "m.Run", "m.Other.Zap"), "{es:?}");
}

#[test]
fn go_composite_literal_of_the_package_types_its_local() {
    let es = edges(&[
        ("go.mod", "module m\n\ngo 1.21\n"),
        (
            "a.go",
            "package m\n\ntype T struct{}\n\nfunc (t *T) Run() {}\n\nfunc Use() {\n\tx := &T{}\n\tx.Run()\n\ty := T{}\n\ty.Run()\n}\n",
        ),
        (
            "b.go",
            "package m\n\ntype U struct{}\n\nfunc (u *U) Run() {}\n",
        ),
    ]);
    assert!(has(&es, "m.Use", "m.T.Run"), "{es:?}");
    assert!(!has(&es, "m.Use", "m.U.Run"), "{es:?}");
}

#[test]
fn go_composite_literal_type_ends_with_its_block() {
    // `x` is a `T` only in the block declaring it: the sibling function's
    // `x` is not typed by it.
    let es = edges(&[
        ("go.mod", "module m\n\ngo 1.21\n"),
        (
            "a.go",
            "package m\n\ntype T struct{}\n\nfunc (t *T) Run() {}\n\nfunc A() {\n\tx := &T{}\n\tx.Run()\n}\n\nfunc B(x interface{ Run() }) {\n\tx.Run()\n}\n",
        ),
    ]);
    assert!(has(&es, "m.A", "m.T.Run"), "{es:?}");
    assert_ne!(
        conf(&es, "m.B", "m.T.Run").as_deref(),
        Some("high"),
        "{es:?}"
    );
}

#[test]
fn typescript_module_augmentation_member_is_reached_through_the_dependency_type() {
    let es = edges(&[
        (
            "augment.ts",
            "import { Router } from 'express-like';\n\ndeclare module 'express-like' {\n  interface Router {\n    mountAll(prefix: string): void;\n  }\n}\n",
        ),
        (
            "svc.ts",
            "import { Router } from 'express-like';\n\nexport class Svc {\n  private router: Router;\n  constructor() {\n    this.router = new Router();\n  }\n  start() {\n    this.router.mountAll('/x');\n    this.router.use('/y');\n  }\n}\n",
        ),
        (
            "other.ts",
            "export class Router {\n  use(p: string) { return p; }\n}\n",
        ),
    ]);
    assert!(has(&es, "Svc.start", "Router.mountAll"), "{es:?}");
    // Every other member of the dependency's type stays the dependency's.
    assert!(!has(&es, "Svc.start", "Router.use"), "{es:?}");
}

/// Kotlin looks a call up among functions apart from values: a `val`
/// named like an imported function leaves `message(…)` to the import,
/// while a parameter of that name is the callback it is called as.
#[test]
fn kotlin_local_value_keeps_the_import_and_a_parameter_shadows_it() {
    let es = edges(&[
        (
            "a/Msg.kt",
            "package a\n\nfun message(k: String): String = k\n",
        ),
        (
            "b/Use.kt",
            "package b\n\nimport a.message\n\nfun g(): String {\n    val message = message(\"k\")\n    return message + message(\"j\")\n}\n\nfun h(message: (String) -> String): String {\n    return message(\"x\")\n}\n",
        ),
    ]);
    assert!(has(&es, "b.g", "a.message"), "{es:?}");
    assert!(!has(&es, "b.h", "a.message"), "{es:?}");
    // A parameter of another type is no callable: the import stands.
    let es = edges(&[
        (
            "a/Msg.kt",
            "package a\n\nfun message(k: String): String = k\n",
        ),
        (
            "b/Use.kt",
            "package b\n\nimport a.message\n\nfun k(message: String): String {\n    return message(message)\n}\n",
        ),
    ]);
    assert!(has(&es, "b.k", "a.message"), "{es:?}");
}

/// A same-file `newHandler()` with a declared result types its local for
/// the same-file link, so a handler factory handed to a registrar
/// (`r.Post("/", h.Create())`) keeps its edge.
#[test]
fn go_same_file_constructor_result_types_a_registrar_argument() {
    let es = edges(&[
        ("go.mod", "module m\n\ngo 1.21\n"),
        (
            "h.go",
            "package m\n\ntype Handler struct{}\n\nfunc NewHandler() *Handler { return &Handler{} }\n\nfunc (h *Handler) Create() func() { return func() {} }\n\ntype Party interface{ Post(p string, f func()) }\n\nfunc Install(sp Party) {\n\thandler := NewHandler()\n\tsp.Post(\"/\", handler.Create())\n}\n",
        ),
    ]);
    assert!(has(&es, "m.Install", "m.Handler.Create"), "{es:?}");
}

/// A mixin's class extends a parameter: its base chain is decided at run
/// time, so `this.m()` keeps the file's `m` as a guess, never `high`.
#[test]
fn a_mixin_with_a_value_base_keeps_its_self_calls_as_guesses() {
    let es = edges(&[(
        "p.js",
        "class Tokenizer {\n  match(t) { return t; }\n}\n\
         const flow = (superClass) => class FlowMixin extends superClass {\n  parse() { return this.match(1); }\n};\n\
         class Parser extends flow(Tokenizer) {}\nmodule.exports = Parser;\n",
    )]);
    assert_eq!(
        conf(&es, "FlowMixin.parse", "Tokenizer.match").as_deref(),
        Some("medium"),
        "{es:?}"
    );
}

/// `self.m()` from the base's own `n` may run a subclass's override: the
/// edge to `B.m` is a guess whether the override sits in the base's file
/// or another one. A sibling class that does not override keeps `high`.
#[test]
fn a_self_call_overridden_below_the_caller_is_not_certain() {
    let base = "class B:\n    def m(self):\n        return 1\n\n    def n(self):\n        return self.m()\n";
    let sub = "\n\nclass C(B):\n    def m(self):\n        return 2\n";
    let same = edges(&[("b.py", &format!("{base}{sub}"))]);
    assert_eq!(
        conf(&same, "b.B.n", "b.B.m").as_deref(),
        Some("medium"),
        "{same:?}"
    );
    let split = edges(&[
        ("b.py", base),
        ("c.py", &format!("from b import B{sub}")),
        (
            "d.py",
            "from b import B\n\n\nclass D(B):\n    def k(self):\n        return self.m()\n",
        ),
    ]);
    assert_eq!(
        conf(&split, "b.B.n", "b.B.m").as_deref(),
        Some("medium"),
        "{split:?}"
    );
    // D overrides nothing and nothing derives from D: certain.
    assert_eq!(
        conf(&split, "d.D.k", "b.B.m").as_deref(),
        Some("high"),
        "{split:?}"
    );
}

/// Without any override the same call stays certain.
#[test]
fn a_self_call_with_no_override_below_stays_certain() {
    let es = edges(&[(
        "b.py",
        "class B:\n    def m(self):\n        return 1\n\n    def n(self):\n        return self.m()\n\n\nclass C(B):\n    def k(self):\n        return 2\n",
    )]);
    assert_eq!(
        conf(&es, "b.B.n", "b.B.m").as_deref(),
        Some("high"),
        "{es:?}"
    );
}

/// Java `this.m()` overridden in a subclass is a guess; a `private`
/// member is not dispatched, so a same-named subclass method leaves it
/// certain.
#[test]
fn java_this_call_overridden_below_is_not_certain_unless_private() {
    let es = edges(&[(
        "B.java",
        "class B {\n    void m() {}\n    private void p() {}\n    void n() { this.m(); this.p(); }\n}\nclass C extends B {\n    void m() {}\n    void p() {}\n}\n",
    )]);
    assert_eq!(conf(&es, "B.n", "B.m").as_deref(), Some("medium"), "{es:?}");
    assert_eq!(conf(&es, "B.n", "B.p").as_deref(), Some("high"), "{es:?}");
}

/// An inherited member two ancestors declare is no single declaration.
#[test]
fn an_inherited_self_call_declared_by_two_ancestors_is_not_certain() {
    let es = edges(&[(
        "b.py",
        "class A:\n    def m(self):\n        return 0\n\n\nclass B(A):\n    def m(self):\n        return 1\n\n\nclass C(B):\n    def n(self):\n        return self.m()\n",
    )]);
    let c = conf(&es, "b.C.n", "b.B.m");
    assert!(c.as_deref() != Some("high"), "{es:?}");
}

/// `self` in a function nested in a method is the method's: the call is
/// judged against the enclosing class, which nothing derives from here.
#[test]
fn a_self_call_in_a_nested_function_is_judged_by_the_enclosing_class() {
    let es = edges(&[(
        "b.py",
        "class Base:\n    pass\n\n\nclass B(Base):\n    def m(self):\n        return 1\n\n    def n(self):\n        def go():\n            return self.m()\n        return go()\n",
    )]);
    assert_eq!(
        conf(&es, "b.B.n.go", "b.B.m").as_deref(),
        Some("high"),
        "{es:?}"
    );
}

/// C#: `global using global::N;` makes `N`'s types visible everywhere,
/// exactly like `global using N;` (and `using global::N;` like
/// `using N;`). A property typed by such a type binds its member; the
/// `global::` alias qualifier never makes the type look external.
#[test]
fn a_csharp_using_through_the_global_alias_makes_a_type_visible() {
    let model = (
        "Data/Models/Manager.cs",
        "namespace App.Data.Models {\n  public class Manager {\n    internal async Task InsertAsync(string[] p) { }\n  }\n}\n",
    );
    let view = (
        "ViewModels/Vm.cs",
        "namespace App.ViewModels {\n  public class Vm {\n    public Manager Model => null;\n    void Go(string[] p) {\n      Model.InsertAsync(p);\n    }\n  }\n}\n",
    );
    for usings in [
        "global using global::App.Data.Models;\n",
        "global using App.Data.Models;\n",
    ] {
        let es = edges(&[model, view, ("GlobalUsings.cs", usings)]);
        assert!(
            has(
                &es,
                "App.ViewModels.Vm.Go",
                "App.Data.Models.Manager.InsertAsync"
            ),
            "{usings}: {es:#?}"
        );
    }
    let local = (
        "ViewModels/Vm.cs",
        "using global::App.Data.Models;\nnamespace App.ViewModels {\n  public class Vm {\n    public Manager Model => null;\n    void Go(string[] p) {\n      Model.InsertAsync(p);\n    }\n  }\n}\n",
    );
    let es = edges(&[model, local]);
    assert!(
        has(
            &es,
            "App.ViewModels.Vm.Go",
            "App.Data.Models.Manager.InsertAsync"
        ),
        "{es:#?}"
    );
}

/// `s.look()` on a `Sel` is no member of a type nested in `Sel`, and
/// `m.f()` none of a type in module `m`: the receiver is the member's own
/// owner, or the call is the cross-file resolver's.
#[test]
fn a_nested_types_member_is_not_the_outer_types() {
    // `(files, wrong callee)`: no `high` edge.
    type Row = (&'static [(&'static str, &'static str)], &'static str);
    let rows: &[Row] = &[
        (
            &[(
                "a.py",
                "class Sel:\n    class Null:\n        def look(self): return 1\n\
                 def f(s: Sel):\n    s.look()\n",
            )],
            "a.Sel.Null.look",
        ),
        (
            &[(
                "a.py",
                "class Sel:\n    class Null:\n        @staticmethod\n        \
                 def make(): return 2\ndef f():\n    Sel.make()\n",
            )],
            "a.Sel.Null.make",
        ),
        // `json.dumps` in a file called `json.py` is the library's.
        (
            &[(
                "p/json.py",
                "import json\nclass Provider:\n    def dumps(self, o): return o\n\
                 def f(o):\n    return json.dumps(o)\n",
            )],
            "p.json.Provider.dumps",
        ),
        // A module and its function are not a method of the function's name.
        (
            &[(
                "a.py",
                "import copy\nclass Params:\n    def copy(self): return 1\n\
                 def f(x):\n    return copy.copy(x)\n",
            )],
            "a.Params.copy",
        ),
        (
            &[(
                "a.ts",
                "class Sel { x = class In { look() {} } }\n\
                 function f(s: Sel) { s.look(); }\n",
            )],
            "Sel.In.look",
        ),
        (
            &[(
                "a.js",
                "class Sel { x = class In { static make() {} } }\n\
                 function f() { Sel.make(); }\n",
            )],
            "Sel.In.make",
        ),
        (
            &[(
                "src/lib.rs",
                "mod sel { pub struct Null; impl Null { pub fn make() {} } }\n\
                 fn f() { sel::make(); }\n",
            )],
            "crate::sel::Null::make",
        ),
        (
            &[(
                "a.swift",
                "class Sel { class Null { func look() {} } }\n\
                 func f(s: Sel) { s.look() }\n",
            )],
            "Sel.Null.look",
        ),
        (
            &[(
                "a.swift",
                "class Sel { class Null { static func make() {} } }\n\
                 func f() { Sel.make() }\n",
            )],
            "Sel.Null.make",
        ),
        (
            &[(
                "Sel.cls",
                "public class Sel {\n  public class Null { public void look() {} }\n\
                 public static void f(Sel s) { s.look(); }\n}\n",
            )],
            "Sel.Null.look",
        ),
        (
            &[(
                "a.pl",
                "package Sel::In; sub make { 1 }\npackage main;\n\
                 sub f { Sel->make(); }\n",
            )],
            "Sel::In::make",
        ),
    ];
    for (files, callee) in rows {
        let es = edges(files);
        assert!(
            !es.iter().any(|(_, d, c)| d == callee && c == "high"),
            "{files:?}: {es:?}"
        );
    }
}

/// What the receiver does own, or inherits, or a module re-exports, is
/// still bound at `high`.
#[test]
fn an_owners_own_member_is_kept_beside_a_nested_types() {
    // `(files, caller, callees)`: each a `high` edge.
    type Row = (
        &'static [(&'static str, &'static str)],
        &'static str,
        &'static [&'static str],
    );
    let rows: &[Row] = &[
        (
            &[(
                "a.py",
                "class Base:\n    def look(self): return 0\nclass Sel(Base):\n    \
                 class Null:\n        def look(self): return 1\n        \
                 @staticmethod\n        def make(): return 2\n    \
                 def own(self): return 1\n\
                 def f(s: Sel):\n    s.look()\n    s.own()\n    Sel.Null.make()\n",
            )],
            "a.f",
            &["a.Base.look", "a.Sel.own", "a.Sel.Null.make"],
        ),
        // Through the module, its package, and a package's re-export.
        (
            &[
                ("pkg/__init__.py", "from .util import solo\n"),
                (
                    "pkg/util.py",
                    "import pkg\nfrom pkg import util\ndef solo(): pass\n\
                     def other(): pass\ndef f():\n    pkg.solo()\n    util.other()\n",
                ),
            ],
            "pkg.util.f",
            &["pkg.util.solo", "pkg.util.other"],
        ),
        (
            &[
                (
                    "base.ts",
                    "export class Base { look() {} static make() {} }\n",
                ),
                (
                    "a.ts",
                    "import { Base } from './base';\n\
                     class Sel extends Base { x = class In { look() {} static make() {} } }\n\
                     function f(s: Sel) { s.look(); Sel.make(); }\n",
                ),
            ],
            "f",
            &["Base.look", "Base.make"],
        ),
        (
            &[(
                "a.ts",
                "namespace NS {\n  export function g() {}\n  \
                 export class C { static mk() {} }\n  \
                 export namespace Deep { export function d() {} }\n}\n\
                 function f() { NS.g(); NS.C.mk(); NS.Deep.d(); }\n",
            )],
            "f",
            &["NS.g", "NS.C.mk", "NS.Deep.d"],
        ),
        (
            &[(
                "src/lib.rs",
                "mod sel {\n  pub fn free() {}\n  pub mod deep { pub fn d() {} }\n  \
                 pub use self::deep::d;\n  pub struct N; impl N { pub fn mk() {} }\n}\n\
                 fn f() { sel::free(); sel::d(); sel::deep::d(); sel::N::mk(); }\n",
            )],
            "crate::f",
            &[
                "crate::sel::free",
                "crate::sel::deep::d",
                "crate::sel::N::mk",
            ],
        ),
        // A receiver typed with its arguments, as the `impl` writes them.
        (
            &[(
                "src/lib.rs",
                "pub struct Args<'t>(&'t str);\n\
                 impl<'t> Args<'t> { fn get(&self) {} }\n\
                 fn f<'t>(a: Args<'t>) { a.get(); }\n",
            )],
            "crate::f",
            &["crate::Args<'t>::get"],
        ),
        (
            &[(
                "a.swift",
                "class Sel { class Null { static func make() {} }\n  func own() {} }\n\
                 extension Sel { func more() {} }\n\
                 func f(s: Sel) { s.own(); s.more(); Sel.Null.make() }\n",
            )],
            "f",
            &["Sel.own", "Sel.more", "Sel.Null.make"],
        ),
        (
            &[(
                "Sel.cls",
                "public class Sel {\n  public class Null { public Null() {} \
                 public void look() {} }\n  public void own() {}\n\
                 public static void f(Sel s) { s.own(); Sel.Null n = new Sel.Null(); n.look(); }\n}\n",
            )],
            "Sel.f",
            &["Sel.own", "Sel.Null.Null", "Sel.Null.look"],
        ),
        (
            &[(
                "a.pl",
                "package Sel::In; sub make { 1 }\npackage Sel; sub own { 1 }\n\
                 package main;\nsub f { Sel->own(); Sel::In->make(); }\n",
            )],
            "main::f",
            &["Sel::own", "Sel::In::make"],
        ),
    ];
    for (files, caller, callees) in rows {
        let es = edges(files);
        for callee in *callees {
            assert_eq!(
                conf(&es, caller, callee).as_deref(),
                Some("high"),
                "{callee}: {es:?}"
            );
        }
    }
}

/// An untyped Rust value named as the module of the type (`info` in
/// `info.rs`) is probably of that type, never certainly.
#[test]
fn a_rust_value_named_as_its_types_module_is_a_guess() {
    let es = edges(&[
        (
            "Cargo.toml",
            "[package]\nname = \"app\"\nversion = \"0.1.0\"\n",
        ),
        ("src/lib.rs", "mod info;\nmod url;\n"),
        (
            "src/url.rs",
            "pub struct U;\nimpl U { pub fn host(&self) {} }\n",
        ),
        (
            "src/info.rs",
            "pub struct Conn;\nimpl Conn { pub fn host(&self) {} pub fn port() {} }\n\
             fn f(r: ext::R) { let info = r.info(); info.host(); }\n\
             fn g() { crate::info::port(); }\n",
        ),
    ]);
    let c = |s, d| conf(&es, s, d);
    assert_eq!(
        c("app::info::f", "app::info::Conn::host").as_deref(),
        Some("medium"),
        "{es:?}"
    );
    assert!(!has(&es, "app::info::f", "app::url::U::host"), "{es:?}");
    assert_ne!(
        c("app::info::g", "app::info::Conn::port").as_deref(),
        Some("high"),
        "{es:?}"
    );
}
