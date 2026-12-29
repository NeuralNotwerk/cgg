//! Python values whose type an annotation, a constructor or a declared result
//! gives: what a collection, a `with` or an `await` hands out, and values that
//! come from outside the tree.

use std::collections::BTreeSet;
use std::fs;
use std::path::Path;

use assert_cmd::prelude::*;
use std::process::Command;
use tempfile::TempDir;

/// The JSON graph of `files`.
fn graph(files: &[(&str, &str)]) -> serde_json::Value {
    let dir = TempDir::new().unwrap();
    for (rel, body) in files {
        let p = dir.path().join(rel);
        fs::create_dir_all(p.parent().unwrap_or(Path::new("."))).unwrap();
        fs::write(p, body).unwrap();
    }
    let out = Command::cargo_bin("cgg")
        .expect("cgg binary")
        .args(["-t", "json", "--jobs", "1", "--no-entry-nodes"])
        .arg(dir.path())
        .assert()
        .success();
    serde_json::from_slice(&out.get_output().stdout).expect("json graph")
}

/// The edges of `files`, `caller -> callee confidence`.
fn edges(files: &[(&str, &str)]) -> BTreeSet<String> {
    let doc = graph(files);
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

/// `caller` has exactly the edges `want`.
#[track_caller]
fn only(es: &BTreeSet<String>, caller: &str, want: &[&str]) {
    let head = format!("{caller} -> ");
    let got: Vec<&str> = es.iter().filter_map(|e| e.strip_prefix(&head)).collect();
    assert_eq!(got, want, "{caller}: {es:#?}");
}

/// `a.py`: two classes answering `run`, then `body`.
fn with_runners(body: &str) -> BTreeSet<String> {
    let two = "class A:\n    def run(self): pass\n    def kid(self) -> 'A': ...\n\
               class B:\n    def run(self): pass\n";
    edges(&[("a.py", &format!("{two}{body}"))])
}

#[test]
fn an_element_of_a_typed_collection_has_its_type() {
    for body in [
        "def f(xs: list[A]):\n    for x in xs:\n        x.run()\n",
        "def f(xs: list[A]):\n    xs[0].run()\n",
        "def f(d: dict[str, A]):\n    d['k'].run()\n",
        "def f(d: dict[str, A]):\n    for v in d.values():\n        v.run()\n",
        "def f(d: dict[str, A]):\n    for k, v in d.items():\n        v.run()\n",
        "def f(xs: list[A]):\n    return [x.run() for x in xs]\n",
        "def f(xs: list[A]):\n    for i, x in enumerate(xs):\n        x.run()\n",
        "def f(xs: list[A]):\n    x = xs.pop()\n    x.run()\n",
        "def f(xs: list[A], ys: list[B]):\n    for x, y in zip(xs, ys):\n        x.run()\n",
        "def f(*xs: A):\n    xs[0].run()\n",
        "from typing import Optional, List\ndef f(xs: Optional[List['A']]):\n    xs[0].run()\n",
    ] {
        only(&with_runners(body), "a.f", &["a.A.run high"]);
    }
}

#[test]
fn a_with_and_an_await_hand_out_the_declared_type() {
    let es = with_runners(
        "from contextlib import contextmanager\n\
         from typing import Iterator\n\
         class Store:\n    def __enter__(self): return self\n    def run(self): pass\n\
         def open_store() -> Store: ...\n\
         @contextmanager\ndef lent() -> Iterator[A]:\n    yield A()\n\
         class Repo:\n    async def find(self) -> A: ...\n\
         def f():\n    with open_store() as s:\n        s.run()\n\
         def g():\n    with lent() as s:\n        s.run()\n\
         async def h(repo: Repo):\n    x = await repo.find()\n    x.run()\n",
    );
    only(&es, "a.f", &["a.Store.run high", "a.open_store high"]);
    only(&es, "a.g", &["a.A.run high", "a.lent high"]);
    only(&es, "a.h", &["a.A.run high", "a.Repo.find high"]);
}

/// A value of a dependency's type runs no method of the tree, however it is
/// reached.
#[test]
fn a_value_from_outside_names_no_method() {
    let es = edges(&[(
        "a.py",
        "from ext import Node\n\
         class Using:\n    def zorp(self): return 1\n\
         def called(n: Node):\n    n.parent().zorp()\n\
         def held(n: Node):\n    n.child.zorp()\n\
         def built():\n    n = Node()\n    n.parent().zorp()\n\
         def each(n: Node):\n    for c in n.children():\n        c.zorp()\n",
    )]);
    for caller in ["called", "held", "built", "each"] {
        only(&es, &format!("a.{caller}"), &[]);
    }
}

/// One that may be, or give back, something of the tree keeps its candidates.
#[test]
fn a_value_that_may_be_of_the_tree_keeps_its_candidates() {
    for body in [
        "def f(n):\n    n.parent().zorp()\n",
        "def f(n: Node, u):\n    n.wrap(u).zorp()\n",
        "def f(n: Node, u):\n    if u:\n        n = u\n    n.a.zorp()\n",
        "def f(q: Queue):\n    q.get().zorp()\n",
        "def f():\n    m = Mock()\n    m.a.zorp()\n",
    ] {
        let es = edges(&[(
            "a.py",
            &format!(
                "from ext import Node\nfrom queue import Queue\n\
                 from unittest.mock import Mock\n\
                 class Using:\n    def zorp(self): return 1\n{body}"
            ),
        )]);
        only(&es, "a.f", &["a.Using.zorp medium"]);
    }
    // A class of the tree derives from the outside type.
    let es = edges(&[(
        "a.py",
        "from ext import Node\nclass Sub(Node):\n    def zorp(self): return 1\n\
         def f(n: Node):\n    n.parent().zorp()\n",
    )]);
    only(&es, "a.f", &["a.Sub.zorp medium"]);
}

/// The class an import names, among two of one name.
#[test]
fn a_type_is_the_one_its_module_imports() {
    let class = "class A:\n    def run(self): pass\n";
    let es = edges(&[
        ("pkg/__init__.py", ""),
        ("pkg/one.py", class),
        ("pkg/two.py", class),
        (
            "pkg/use.py",
            "from .two import A\ndef f(xs: list[A]):\n    xs[0].run()\n",
        ),
    ]);
    only(&es, "pkg.use.f", &["pkg.two.A.run high"]);
}

/// An object declared to be of a protocol or an abstract class runs an
/// implementation; one only declared by name is not among them.
#[test]
fn a_declaration_without_a_body_gives_way_to_its_implementations() {
    let es = edges(&[(
        "a.py",
        "from abc import ABC, abstractmethod\nfrom typing import Protocol\n\
         class Store(Protocol):\n    def save(self): ...\n    def load(self): ...\n\
         class Mem:\n    def save(self): pass\n    def load(self): pass\n\
         class Unrelated:\n    def save(self): pass\n\
         class Base(ABC):\n    @abstractmethod\n    def go(self): ...\n\
         class One(Base):\n    def go(self): pass\n\
         class Other:\n    def go(self): pass\n\
         def get() -> Store: ...\ndef mk() -> Base: ...\n\
         def f():\n    get().save()\ndef g():\n    mk().go()\n",
    )]);
    only(&es, "a.f", &["a.Mem.save medium", "a.get high"]);
    only(&es, "a.g", &["a.One.go medium", "a.mk high"]);
}

/// A derived class that overrides the method may be what a declared result
/// is; what is constructed on the spot is what it says.
#[test]
fn an_override_below_a_declared_type_stands_beside_its_method() {
    let es = edges(&[(
        "a.py",
        "class Base:\n    def go(self): pass\nclass One(Base):\n    def go(self): pass\n\
         class Other:\n    def go(self): pass\ndef mk() -> Base: ...\n\
         class Holder:\n    def __init__(self):\n        self.made = Base()\n\
         def f():\n    mk().go()\ndef g(h: Holder):\n    h.made.go()\n",
    )]);
    only(
        &es,
        "a.f",
        &["a.Base.go medium", "a.One.go medium", "a.mk high"],
    );
    only(&es, "a.g", &["a.Base.go high"]);
}

/// With more implementations than `--fanout-cap` the call stays unresolved,
/// so that none of them reads as dead.
#[test]
fn too_many_implementations_leave_the_call_open() {
    let classes: String = (0..12)
        .map(|i| format!("class C{i}:\n    def go(self): pass\n"))
        .collect();
    let es = edges(&[(
        "a.py",
        &format!(
            "from typing import Protocol\nclass P(Protocol):\n    def go(self): ...\n\
             {classes}def mk() -> P: ...\ndef f():\n    mk().go()\n"
        ),
    )]);
    only(&es, "a.f", &["a.mk high"]);
}

/// Overrides of an abstract method are told by their base instead.
#[test]
fn too_many_overrides_leave_the_declared_method() {
    let classes: String = (0..12)
        .map(|i| format!("class C{i}(P):\n    def go(self): pass\n"))
        .collect();
    let es = edges(&[(
        "a.py",
        &format!(
            "from abc import ABC, abstractmethod\nclass P(ABC):\n    @abstractmethod\n\
             \x20   def go(self): ...\n{classes}def mk() -> P: ...\ndef f():\n    mk().go()\n"
        ),
    )]);
    only(&es, "a.f", &["a.P.go high", "a.mk high"]);
}

/// The same through a variable, whose type was only a guess before.
#[test]
fn a_variable_holding_a_protocol_reaches_its_implementations() {
    let es = edges(&[(
        "a.py",
        "from typing import Protocol\nclass P(Protocol):\n    def go(self): ...\n\
         class Base:\n    def go(self): return 1\nclass One(Base):\n    def go(self): return 2\n\
         def get() -> P | None: ...\ndef f():\n    p = get()\n    assert p\n    p.go()\n",
    )]);
    only(
        &es,
        "a.f",
        &["a.Base.go medium", "a.One.go medium", "a.get high"],
    );
}

/// What other code assigns an attribute of the name on some object
/// (`mock.fields = …`) does not make a class doubt its own.
#[test]
fn an_own_attribute_keeps_its_class_whatever_others_assign() {
    let es = edges(&[
        (
            "a.py",
            "class F:\n    def go(self): pass\n\
             class S:\n    def __init__(self):\n        self.fields = F()\n\
             \x20   def one(self):\n        self.fields.go()\n\
             \x20   def two(self):\n        fields = self.fields\n\
             \x20       fields.size = 1\n        fields.go()\n\
             class T:\n    def go(self): pass\n",
        ),
        (
            "b.py",
            "from a import S\ndef t(mock):\n    mock.fields = object()\n\
             def u(s: S):\n    s.fields.go()\n",
        ),
    ]);
    only(&es, "a.S.one", &["a.F.go high"]);
    only(&es, "a.S.two", &["a.F.go high"]);
    // Here it may be the object `t` was given.
    only(&es, "b.u", &["a.F.go medium"]);
}

/// `isinstance` tells the class where it holds, until the name is assigned.
#[test]
fn a_checked_name_is_of_the_class_it_was_checked_for() {
    let classes = "class A:\n    def run(self): pass\n\
                   class B:\n    def run(self): pass\n\
                   class A3(B):\n    def run(self): pass\n";
    let body = "def branch(x):\n    if isinstance(x, A): x.run()\n\
        def other(x):\n    if isinstance(x, A): pass\n    else: x.run()\n\
        def negated(x):\n    if not isinstance(x, A): pass\n    else: x.run()\n\
        def early(x):\n    if not isinstance(x, A): return\n    x.run()\n\
        def raises(x):\n    if not isinstance(x, A):\n        raise TypeError\n\
        \x20   for _ in x: x.run()\n\
        def falls(x):\n    if not isinstance(x, A): print(x)\n    x.run()\n\
        def again(x, y):\n    if isinstance(x, A):\n        x = y\n        x.run()\n\
        def loop(x, y):\n    if isinstance(x, A):\n        for i in y:\n\
        \x20           x.run()\n            x = i\n\
        def both(x):\n    return isinstance(x, A) and x.run()\n\
        def either(x):\n    return not isinstance(x, A) or x.run()\n\
        def open(x):\n    return isinstance(x, A) or x.run()\n\
        def one(x):\n    return x.run() if isinstance(x, A) else None\n\
        def many(xs):\n    return [x.run() for x in xs if isinstance(x, A)]\n\
        def holds(x):\n    assert isinstance(x, A)\n    x.run()\n\
        def inner(x):\n    if isinstance(x, A):\n        return lambda x: x.run()\n\
        def narrower(x: B):\n    if isinstance(x, A3): x.run()\n    x.run()\n\
        def wider(x: A3):\n    if isinstance(x, B): x.run()\n\
        def two(x: object):\n    if isinstance(x, (A, B)): x.run()\n\
        def text(x):\n    if isinstance(x, str): x.run()\n";
    let src = format!("{classes}{body}");
    let es = edges(&[("m.py", src.as_str())]);
    for f in [
        "branch", "negated", "early", "raises", "both", "either", "one", "many", "holds",
    ] {
        only(&es, &format!("m.{f}"), &["m.A.run high"]);
    }
    // Several classes have a `run`: a value of no known type binds none.
    for f in ["other", "falls", "again", "loop", "open", "inner"] {
        only(&es, &format!("m.{f}"), &[]);
    }
    only(&es, "m.narrower", &["m.A3.run high", "m.B.run high"]);
    only(&es, "m.wider", &["m.A3.run high"]);
    // A `B` may be an `A3`, whose own `run` it is then.
    only(
        &es,
        "m.two",
        &["m.A.run medium", "m.A3.run medium", "m.B.run medium"],
    );
    only(&es, "m.text", &[]);
}

/// `Blueprint.add_rule` calls `App.add_rule` on an `App` it holds: that says nothing
/// of which of them a value of no known type is.
#[test]
fn a_class_that_holds_another_does_not_stand_for_it() {
    let es = edges(&[
        (
            "a.py",
            "class App:\n    def add_rule(self): pass\n\
             class Blueprint:\n    def __init__(self, apps: list[App]):\n\
             \x20       self.apps = apps\n    def add_rule(self):\n\
             \x20       for app in self.apps: app.add_rule()\n",
        ),
        ("b.py", "def t(app):\n    app.add_rule()\n"),
    ]);
    only(&es, "a.Blueprint.add_rule", &["a.App.add_rule high"]);
    only(
        &es,
        "b.t",
        &["a.App.add_rule medium", "a.Blueprint.add_rule medium"],
    );
}

/// The same with both classes in one file.
#[test]
fn a_queue_of_queues_does_not_stand_for_one() {
    let es = edges(&[
        (
            "a.py",
            "class One:\n    def put_one(self): pass\n\
             class Many:\n    def __init__(self):\n\
             \x20       self.of: dict[str, One] = {}\n    def put_one(self):\n\
             \x20       q = self.of['a']\n        q.put_one()\n",
        ),
        ("b.py", "def t(q):\n    q.put_one()\n"),
    ]);
    only(&es, "a.Many.put_one", &["a.One.put_one high"]);
    only(
        &es,
        "b.t",
        &["a.Many.put_one medium", "a.One.put_one medium"],
    );
}

/// A value declared `type[Base]` may be any class derived from it; a class
/// written by its name is that one.
#[test]
fn a_class_held_as_a_value_may_be_a_derived_one() {
    let es = edges(&[
        (
            "a.py",
            "class Base:\n    @classmethod\n    def tools(cls): pass\n\
             class One(Base):\n    @classmethod\n    def tools(cls): pass\n",
        ),
        (
            "b.py",
            "import a\nfrom a import Base, One\n\
             ALL: list[type[Base]] = [One]\n\
             def every():\n    for p in ALL: p.tools()\n\
             def named():\n    a.Base.tools()\n",
        ),
    ]);
    only(
        &es,
        "b.every",
        &["a.Base.tools medium", "a.One.tools medium"],
    );
    only(&es, "b.named", &["a.Base.tools high"]);
}

/// A class made over a parameter (`class Q(base)`) may have all a `Protocol`
/// asks for: it stays among those that answer.
#[test]
fn a_class_over_a_parameter_may_implement_a_protocol() {
    let es = edges(&[
        (
            "a.py",
            "from typing import Protocol\nclass Queue(Protocol):\n\
             \x20   def put_one(self): ...\n    def close_it(self): ...\n\
             def make(base):\n    class Made(base):\n\
             \x20       def put_one(self): pass\n    return Made\n\
             class Whole:\n    def put_one(self): pass\n    def close_it(self): pass\n\
             class Part:\n    def put_one(self): pass\n",
        ),
        (
            "b.py",
            "from a import Queue\ndef t(qs: dict[str, Queue]):\n    qs['a'].put_one()\n",
        ),
    ]);
    only(
        &es,
        "b.t",
        &["a.Whole.put_one medium", "a.make.Made.put_one medium"],
    );
}

/// Each of many checks in one function is read where it holds.
#[test]
fn many_checks_of_one_name_are_all_read() {
    let checks = "    if isinstance(x, A): x.run()\n".repeat(60);
    let src = format!(
        "class A:\n    def run(self): pass\nclass B:\n    def run(self): pass\n\
         def f(x):\n{checks}"
    );
    let g = graph(&[("m.py", src.as_str())]);
    let sure = |e: &&serde_json::Value| e["confidence"] == "high";
    assert_eq!(
        g["edges"].as_array().unwrap().iter().filter(sure).count(),
        60
    );
}

#[test]
fn a_module_name_holds_what_its_call_returns() {
    let es = edges(&[
        (
            "cfg.py",
            "class A:\n    def run(self): pass\nclass B:\n    def run(self): pass\n\
             def make() -> A: ...\none = make()\n\
             two = make()\ndef swap():\n    global two\n    two = B()\n\
             lazy = None\ndef get():\n    global lazy\n    if lazy is None:\n        \
             lazy = A()\n    lazy.run()\n\
             if swap:\n    alt = A()\nelse:\n    alt = B()\n\
             three = make()\n",
        ),
        (
            "m.py",
            "import cfg\nfrom cfg import one, two as t, alt\n\
             def direct(): one.run()\n\
             def through(): cfg.one.run()\n\
             def reassigned(): t.run()\n\
             def either(): alt.run()\n\
             def own(one): one.run()\n\
             def patched(): cfg.three.run()\n",
        ),
        (
            "tests/test_m.py",
            "import cfg\nclass R:\n    def run(self): pass\n\
             def test_it():\n    cfg.three = R()\n",
        ),
    ]);
    only(&es, "m.direct", &["cfg.A.run high"]);
    only(&es, "m.through", &["cfg.A.run high"]);
    // Every value it is given somewhere, none of them for certain.
    only(
        &es,
        "m.reassigned",
        &["cfg.A.run medium", "cfg.B.run medium"],
    );
    only(&es, "m.either", &["cfg.A.run medium", "cfg.B.run medium"]);
    only(&es, "cfg.get", &["cfg.A.run high"]);
    // A parameter of the name is not the module's.
    assert!(
        !es.iter()
            .any(|e| e.starts_with("m.own") && e.ends_with("high"))
    );
    only(&es, "m.patched", &["cfg.A.run medium"]);
}

#[test]
fn a_class_over_a_parameter_hands_out_its_argument() {
    let head = "from typing import Generic, TypeVar\nT = TypeVar('T')\nU = TypeVar('U')\n\
                class Pair(Generic[T, U]):\n    def one(self) -> T: ...\n    \
                def two(self) -> U: ...\n\
                class Box(Generic[T]):\n    def get(self) -> T: ...\n\
                class Below(Box[B]): pass\n\
                class New[X]:\n    def get(self) -> X: ...\n\
                class Turned(Pair[U, T], Generic[T, U]): pass\n";
    for (body, want) in [
        ("def f(b: Box[A]): b.get().run()\n", "a.A.run high"),
        ("def f(p: Pair[A, B]): p.two().run()\n", "a.B.run high"),
        ("def f(b: Below): b.get().run()\n", "a.B.run high"),
        ("def f(b: New[A]): b.get().run()\n", "a.A.run high"),
        ("def f(): Box[A]().get().run()\n", "a.A.run high"),
        ("def f(t: Turned[A, B]): t.one().run()\n", "a.B.run high"),
    ] {
        let es = with_runners(&format!("{head}{body}"));
        assert!(es.contains(&format!("a.f -> {want}")), "{body}: {es:#?}");
        let runs = es
            .iter()
            .filter(|e| e.starts_with("a.f") && e.contains(".run"));
        assert_eq!(runs.count(), 1, "{body}: {es:#?}");
    }
    // Too few arguments say nothing of the second.
    let es = with_runners(&format!("{head}def f(p: Pair[A]): p.two().run()\n"));
    assert!(!es.iter().any(|e| e.contains(".run high")), "{es:#?}");
}

#[test]
fn a_value_of_two_classes_reaches_both() {
    let both = &["a.A.run medium", "a.B.run medium"][..];
    for body in [
        "def f(x: A | B): x.run()\n",
        "from typing import Union\ndef f(x: Union[A, B]): x.run()\n",
        "def f(c):\n    if c:\n        x = A()\n    else:\n        x = B()\n    x.run()\n",
        "def f(x: A | B):\n    match x:\n        case other:\n            other.run()\n",
    ] {
        only(&with_runners(body), "a.f", both);
    }
}

#[test]
fn a_match_tells_the_class_of_its_case() {
    let es = with_runners(
        "def cls(v):\n    match v:\n        case A(): v.run()\n\
         def named(v):\n    match v:\n        case B() as z: z.run()\n\
         def part(v):\n    match v:\n        case [A() as z, *_]: z.run()\n\
         def later(v):\n    match v:\n        case A(): pass\n    v = B()\n    v.run()\n",
    );
    only(&es, "a.cls", &["a.A.run high"]);
    only(&es, "a.named", &["a.B.run high"]);
    only(&es, "a.part", &["a.A.run high"]);
    only(&es, "a.later", &["a.B.run high"]);
}

#[test]
fn a_check_reads_attributes_guards_and_the_other_side() {
    let es = with_runners(
        "from typing import TypeGuard, TypeIs\n\
         def is_a(v) -> TypeIs[A]: ...\n\
         def is_b(v) -> TypeGuard[B]: ...\n\
         def is_big(v) -> bool: ...\n\
         def narrowed(v):\n    if is_a(v): v.run()\n\
         def guarded(v):\n    if is_b(v): v.run()\n\
         def plain(v):\n    if is_big(v): v.run()\n\
         def other(v: A | B):\n    if isinstance(v, A): return\n    v.run()\n\
         class K:\n    def own(self):\n        if isinstance(self.x, A): self.x.run()\n    \
         def set(self):\n        if isinstance(self.x, A):\n            \
         self.x = make()\n            self.x.run()\n",
    );
    let has = |e: &str| es.contains(e);
    assert!(has("a.narrowed -> a.A.run high"), "{es:#?}");
    assert!(has("a.guarded -> a.B.run high"), "{es:#?}");
    only(&es, "a.other", &["a.B.run high"]);
    only(&es, "a.K.own", &["a.A.run high"]);
    for f in ["a.plain", "a.K.set"] {
        let head = format!("{f} -> a.A.run high");
        assert!(!has(&head), "{es:#?}");
    }
}

#[test]
fn an_enum_member_has_the_methods_of_its_class() {
    let es = edges(&[(
        "a.py",
        "from enum import Enum\nclass A:\n    def lab(self): pass\n\
         class E(Enum):\n    X = 1\n    def lab(self): pass\n\
         class N:\n    X = A\n    Y = A()\n\
         def member(): E.X.lab()\ndef cls(): N.X.lab()\ndef inst(): N.Y.lab()\n",
    )]);
    only(&es, "a.member", &["a.E.lab high"]);
    // The tree's own `Enum` is a plain class: `X` is the number.
    let own = edges(&[(
        "a.py",
        "class Enum: pass\nclass E(Enum):\n    X = 1\n    def lab(self): pass\n\
         def member(): E.X.lab()\n",
    )]);
    assert!(!own.contains("a.member -> a.E.lab high"), "{own:#?}");
    only(&es, "a.inst", &["a.A.lab high"]);
}

#[test]
fn a_lambda_is_given_the_elements_of_what_it_is_mapped_over() {
    let es = with_runners(
        "def key(xs: list[A]): sorted(xs, key=lambda x: x.run())\n\
         def mapped(xs: list[B]): map(lambda x: x.run(), xs)\n\
         def first(xs: list[A]): (xs or [])[0].run()\n\
         def copied(xs: list[B]): [*xs][0].run()\n",
    );
    only(&es, "a.key", &["a.A.run high"]);
    only(&es, "a.mapped", &["a.B.run high"]);
    only(&es, "a.first", &["a.A.run high"]);
    // More may be added to a list written out.
    only(&es, "a.copied", &["a.B.run medium"]);
    // The file's own `map` may do anything with it.
    let own = with_runners(
        "def map(f, x): ...\ndef f(xs: list[A]): map(lambda x: x.run(), xs)\n",
    );
    only(&own, "a.f", &["a.map high"]);
}

#[test]
fn an_awaited_classmethod_that_builds_its_class_returns_one() {
    let es = edges(&[(
        "a.py",
        "class S:\n    @classmethod\n    async def open(cls):\n        return cls()\n    \
         @classmethod\n    async def opt(cls, c):\n        if c: return other()\n        \
         return cls()\n    def put(self): pass\nclass Q:\n    def put(self): pass\n\
         async def f():\n    s = await S.open()\n    s.put()\n\
         async def g():\n    s = await S.opt(1)\n    s.put()\n",
    )]);
    only(&es, "a.f", &["a.S.open high", "a.S.put high"]);
    assert!(!es.contains("a.g -> a.S.put high"), "{es:#?}");
}

/// `x: Base = Derived()` may be given any other `Base` later.
#[test]
fn a_declared_module_name_reaches_every_implementation() {
    let es = edges(&[(
        "a.py",
        "from abc import ABC, abstractmethod\nclass E(ABC):\n    @abstractmethod\n    \
         def go(self): ...\nclass J(E):\n    def go(self): pass\n\
         class P(E):\n    def go(self): pass\n\
         g: E = J()\ndef f(): g.go()\ndef s(e):\n    global g\n    g = e\n",
    )]);
    only(&es, "a.f", &["a.J.go medium", "a.P.go medium"]);
}

/// `cfg.x = …` in another file is one more value of `cfg`'s `x`.
#[test]
fn a_value_another_file_sets_stands_beside_the_module_s() {
    let es = edges(&[
        (
            "cfg.py",
            "class A:\n    def run(self): pass\nclass B:\n    def run(self): pass\n\
             def mk() -> A: ...\nx = mk()\ny = mk()\n",
        ),
        (
            "set.py",
            "import cfg, other\ndef go():\n    cfg.x = cfg.B()\n    other.y = 3\n",
        ),
        (
            "m.py",
            "import cfg\ndef f(): cfg.x.run()\ndef g(): cfg.y.run()\n",
        ),
    ]);
    only(&es, "m.f", &["cfg.A.run medium", "cfg.B.run medium"]);
    // Another module's `y`.
    only(&es, "m.g", &["cfg.A.run high"]);
}

/// Both classes, and `u()`, which says nothing of what it returns.
fn with_unknown(body: &str) -> BTreeSet<String> {
    let head = "class A:\n    def run(self): pass\n\
        class B:\n    def run(self): pass\ndef u(): return zz()\n";
    edges(&[("a.py", &format!("{head}{body}"))])
}

/// What one branch leaves unknown makes the class another gives a guess.
#[test]
fn a_value_unknown_on_one_way_is_not_certain() {
    let es = with_unknown(
        "def param(c=None):\n    if c is None:\n        c = B()\n    c.run()\n\
         def short(c=None):\n    c = c or B()\n    c.run()\n\
         def copy(p):\n    x = p\n    if x is None: x = B()\n    x.run()\n\
         def call(k):\n    if k: x = B()\n    else: x = zz()\n    x.run()\n\
         def tried(p):\n    x = p\n    try: x = B()\n    except E: pass\n    x.run()\n\
         def handler():\n    try: x = zz()\n    except E: x = B()\n    x.run()\n\
         def caught(k):\n    x = B()\n    try:\n        if k:\n            \
         x = zz()\n            raise E\n    except E: x.run()\n\
         def loop(p):\n    x = p\n    for i in p: x = B()\n    x.run()\n\
         def again(p):\n    x = B()\n    for i in p:\n        x.run()\n        x = zz()\n\
         def inner():\n    x = B()\n    def set(p):\n        nonlocal x\n        x = p\n    \
         set(1)\n    x.run()\n",
    );
    for f in [
        "param", "short", "copy", "call", "tried", "handler", "caught", "loop", "again",
    ] {
        let to: Vec<_> = es
            .iter()
            .filter_map(|e| e.strip_prefix(&format!("a.{f} -> a.")))
            .collect();
        assert_eq!(to, ["B.run medium"], "{f}: {es:#?}");
    }
    assert!(es.contains("a.inner -> a.B.run medium"), "{es:#?}");
}

/// `if not isinstance(x, A): x = B()` leaves an `A` where it is skipped.
#[test]
fn a_skipped_check_tells_the_class() {
    let es = with_unknown(
        "def f(x):\n    if not isinstance(x, A):\n        x = B()\n    x.run()\n\
         def g(x):\n    if not isinstance(x, (A, B)):\n        raise E\n    x.run()\n",
    );
    only(&es, "a.f", &["a.A.run medium", "a.B.run medium"]);
}

/// `None`, and a value that never reaches the call, take nothing away.
#[test]
fn a_value_that_never_reaches_the_call_leaves_it_certain() {
    let es = with_unknown(
        "def null(k):\n    x = None\n    if k: x = B()\n    x.run()\n\
         def typed(c: B | None = None):\n    if c is None: c = zz()\n    c.run()\n\
         def orelse(c: B = None):\n    c = c or zz()\n    c.run()\n\
         def returns(k):\n    if k:\n        x = zz()\n        return x\n    \
         else: x = B()\n    x.run()\n\
         def raises(p):\n    x = p\n    try: x = B()\n    except E: raise\n    x.run()\n\
         def both(p, k):\n    x = p\n    if k: x = B()\n    else: x = B()\n    x.run()\n\
         def skips(ps):\n    for p in ps:\n        if p: x = B()\n        else:\n            \
         x = zz()\n            continue\n        x.run()\n\
         def over(p):\n    x = p\n    x = B()\n    x.run()\n\
         def closed():\n    x = zz()\n    x = B()\n    def go(): x.run()\n    return go\n\
         def clears():\n    x = B()\n    def end():\n        nonlocal x\n        x = None\n    \
         x.run()\n",
    );
    for f in [
        "null",
        "typed",
        "orelse",
        "returns",
        "raises",
        "both",
        "skips",
        "over",
        "closed.go",
        "clears",
    ] {
        only(&es, &format!("a.{f}"), &["a.B.run high"]);
    }
}

/// A parameter declared a `str` and given an object of the tree since.
#[test]
fn a_plain_declared_type_says_nothing_of_a_later_value() {
    let es = edges(&[(
        "a.py",
        "class A:\n    def zorp(self): pass\nall = []\n\
         def f(p: str = ''):\n    p = next(iter([x for x in all if x.n == p]), None)\n    \
         p.zorp()\n",
    )]);
    only(&es, "a.f", &["a.A.zorp medium"]);
}

/// `finally` runs after a `return` too.
#[test]
fn a_value_returned_with_reaches_finally() {
    let es = with_unknown(
        "def f(k):\n    x = B()\n    try:\n        if k:\n            x = zz()\n            \
         return 1\n    finally:\n        x.run()\n",
    );
    assert!(!es.contains("a.f -> a.B.run high"), "{es:#?}");
}

/// A field is as certain as all it is given.
#[test]
fn a_field_given_something_unknown_is_not_certain() {
    let es = with_unknown(
        "class K:\n    def __init__(self, x):\n        self.x = x\n        self.n = None\n        \
         self.b = B()\n        self.t: B = x\n    def set(self):\n        self.x = B()\n        \
         self.n = B()\n        self.t = zz()\n        self.x.run()\n    \
         def put(self):\n        self.x = zz()\n        self.x.run()\n    \
         def go(self): self.x.run()\n    def null(self): self.n.run()\n    \
         def only(self): self.b.run()\n    def typed(self): self.t.run()\n",
    );
    only(&es, "a.K.go", &["a.B.run medium"]);
    only(&es, "a.K.put", &["a.B.run medium"]);
    // Given just before the call, whatever it is elsewhere.
    only(&es, "a.K.set", &["a.B.run high"]);
    for f in ["null", "only", "typed"] {
        only(&es, &format!("a.K.{f}"), &["a.B.run high"]);
    }
}

/// `self.b = self.b[1:]` is what the field's class says of it.
#[test]
fn a_field_made_from_itself_keeps_its_class() {
    let es = edges(&[(
        "a.py",
        "class B:\n    def run(self): pass\n    def __getitem__(self, i) -> 'B': ...\n\
         class K:\n    def __init__(self): self.b = B()\n    \
         def cut(self): self.b = self.b[1]\n    def go(self): self.b.run()\n",
    )]);
    only(&es, "a.K.go", &["a.B.run high"]);
}

/// At module level, as its functions find it when it has run.
#[test]
fn a_module_name_unknown_on_one_way_is_not_certain() {
    let es = with_unknown(
        "if zz: x = B()\nelse: x = zz()\ny = zz()\ny = B()\nz = None\nif zz: z = B()\n\
         def f(): x.run()\ndef g(): y.run()\ndef h(): z.run()\n",
    );
    only(&es, "a.f", &["a.B.run medium"]);
    only(&es, "a.g", &["a.B.run high"]);
    only(&es, "a.h", &["a.B.run high"]);
}

/// `self.m = M()`, then a call: whatever a library made of it elsewhere.
#[test]
fn a_field_given_just_before_the_call_is_certain() {
    let es = edges(&[(
        "a.py",
        "from lib import wrap, Mod\nclass B(Mod):\n    def run(self): pass\n\
         class K:\n    def set(self):\n        self.m = B()\n        self.m.run()\n        \
         self.m = wrap(self.m)\n    def go(self): self.m.run()\n",
    )]);
    only(&es, "a.K.set", &["a.B.run high"]);
    only(&es, "a.K.go", &["a.B.run medium"]);
}

/// `self.up = self.up.up` asks for `up` while `up` is being read.
#[test]
fn a_field_made_through_the_same_field_of_another_is_read_once() {
    let es = edges(&[(
        "a.py",
        "class N:\n    def __init__(self): self.up = N()\n    \
         def climb(self):\n        self.up = self.up.up\n        self.up.run()\n    \
         def run(self): pass\n\
         class P:\n    def __init__(self): self.q = Q()\n    \
         def go(self):\n        self.q = self.q.p.q\n        self.q.run()\n\
         class Q:\n    def __init__(self): self.p = P()\n    \
         def go(self): self.p = self.p.q.p\n    def run(self): pass\n",
    )]);
    only(&es, "a.N.climb", &["a.N.run high"]);
    only(&es, "a.P.go", &["a.Q.run high"]);
}
