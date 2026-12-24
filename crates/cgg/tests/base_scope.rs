//! Which class a written base names: the one the scope that wrote it
//! means, never another class of its name. `class Base extends Widget`
//! with `Widget` imported from a library says nothing about a `Widget`
//! somewhere else in the tree.

use std::collections::{BTreeMap, BTreeSet};

use super::everyday_calls::{dead, edges};

/// One language: a class `Widget` declaring `draw`, in a package of its
/// own; a `Base` extending the `Widget` its import (`OUT`) names, calling
/// `draw` on `super`, on itself and bare; a caller holding a `Base`. The
/// last field is the import (or the base) that names the tree's `Widget`.
struct Case {
    lang: &'static str,
    files: &'static [(&'static str, &'static str)],
    outside: &'static str,
    inside: &'static str,
    /// Edges into the tree's `Widget.draw` once `inside` is written.
    reached: usize,
    /// How many of them are `high`; the rest are `medium` wherever the base
    /// is declared (a Kotlin `super` call, a Groovy bare call that may mean a
    /// closure's delegate, a Scala `super` a stacked trait).
    high: usize,
}

const CASES: &[Case] = &[
    Case {
        lang: "java",
        files: &[
            (
                "t/Widget.java",
                "package t;\npublic class Widget { public void draw() {} }\n",
            ),
            (
                "a/Base.java",
                "package a;\nimport OUT.Widget;\npublic class Base extends Widget {\n  \
                 void one() { super.draw(); }\n  void two() { this.draw(); }\n  \
                 void three() { draw(); }\n}\n",
            ),
            (
                "a/U.java",
                "package a;\nclass U { Base f; void four(Base q) { q.draw(); }\n  \
                 void five() { f.draw(); } }\n",
            ),
        ],
        outside: "ext.lib",
        inside: "t",
        reached: 5,
        high: 5,
    },
    Case {
        lang: "kotlin",
        files: &[
            ("t/W.kt", "package t\nopen class Widget { fun draw() {} }\n"),
            (
                "a/Base.kt",
                "package a\nimport OUT.Widget\nopen class Base : Widget() {\n  \
                 fun one() { super.draw() }\n  fun two() { this.draw() }\n  \
                 fun three() { draw() }\n}\n",
            ),
            (
                "a/U.kt",
                "package a\nclass U { fun four(q: Base) { q.draw() } }\n",
            ),
        ],
        outside: "ext.lib",
        inside: "t",
        reached: 4,
        high: 4,
    },
    Case {
        lang: "groovy",
        files: &[
            ("t/W.groovy", "package t\nclass Widget { void draw() {} }\n"),
            (
                "a/Base.groovy",
                "package a\nimport OUT.Widget\nclass Base extends Widget {\n  \
                 void one() { super.draw() }\n  void two() { this.draw() }\n  \
                 void three() { draw() }\n}\n",
            ),
            (
                "a/U.groovy",
                "package a\nclass U { void four(Base q) { q.draw() } }\n",
            ),
        ],
        outside: "ext.lib",
        inside: "t",
        reached: 4,
        high: 2,
    },
    Case {
        lang: "scala",
        files: &[
            (
                "t/W.scala",
                "package t\nclass Widget { def draw(): Unit = {} }\n",
            ),
            (
                "a/Base.scala",
                "package a\nimport OUT.Widget\nclass Base extends Widget {\n  \
                 def one(): Unit = { super.draw() }\n  \
                 def two(): Unit = { this.draw() }\n  def three(): Unit = { draw() }\n}\n",
            ),
            (
                "a/U.scala",
                "package a\nclass U { def four(q: Base): Unit = { q.draw() } }\n",
            ),
        ],
        outside: "ext.lib",
        inside: "t",
        reached: 4,
        high: 3,
    },
    Case {
        lang: "csharp",
        files: &[
            (
                "t/W.cs",
                "namespace T { public class Widget { public void Draw() {} } }\n",
            ),
            (
                "a/Base.cs",
                "namespace A { public class Base : OUT.Widget {\n  \
                 void One() { base.Draw(); }\n  void Two() { this.Draw(); }\n  \
                 void Three() { Draw(); }\n} }\n",
            ),
            (
                "a/U.cs",
                "namespace A { class U { void Four(Base q) { q.Draw(); } } }\n",
            ),
        ],
        outside: "Ext.Lib",
        inside: "T",
        reached: 4,
        high: 4,
    },
    Case {
        lang: "cpp",
        files: &[
            (
                "t/w.h",
                "namespace t { class Widget { public: void draw() {} }; }\n",
            ),
            (
                "a/base.h",
                "#include \"../t/w.h\"\nnamespace a { class Base : public OUT::Widget \
                 { public:\n  void one() { Widget::draw(); }\n  \
                 void two() { this->draw(); }\n  void three() { draw(); }\n}; }\n",
            ),
            (
                "a/u.cpp",
                "#include \"base.h\"\nnamespace a { void four(Base &q) { q.draw(); } }\n",
            ),
        ],
        outside: "ext",
        inside: "t",
        reached: 4,
        high: 4,
    },
    Case {
        lang: "python",
        files: &[
            ("t/__init__.py", ""),
            ("a/__init__.py", ""),
            ("t/w.py", "class Widget:\n    def draw(self): pass\n"),
            (
                "a/base.py",
                "from OUT import (Other, Widget)\nclass Base(Widget):\n    \
                 def one(self):\n        super().draw()\n    \
                 def two(self):\n        self.draw()\n",
            ),
            (
                "a/u.py",
                "from a.base import Base\ndef four(q: Base):\n    q.draw()\n",
            ),
        ],
        outside: "extlib",
        inside: "t.w",
        reached: 3,
        high: 2,
    },
    Case {
        lang: "typescript",
        files: &[
            ("t/w.ts", "export class Widget { draw() {} }\n"),
            (
                "a/base.ts",
                "import { Widget } from 'OUT';\nexport class Base extends Widget {\n  \
                 one() { super.draw(); }\n  two() { this.draw(); }\n}\n",
            ),
            (
                "a/u.ts",
                "import { Base } from './base';\n\
                 export function four(q: Base) { q.draw(); }\n",
            ),
        ],
        outside: "ext-lib",
        inside: "../t/w",
        reached: 3,
        high: 3,
    },
    Case {
        lang: "javascript",
        files: &[
            ("t/w.js", "export class Widget { draw() {} }\n"),
            (
                "a/base.js",
                "import { Widget } from 'OUT';\nexport class Base extends Widget {\n  \
                 one() { super.draw(); }\n  two() { this.draw(); }\n}\n",
            ),
            (
                "a/u.js",
                "import { Base } from './base.js';\n\
                 export function four() { const q = new Base(); q.draw(); }\n",
            ),
        ],
        outside: "ext-lib",
        inside: "../t/w.js",
        reached: 3,
        high: 3,
    },
    Case {
        lang: "php",
        files: &[
            (
                "t/W.php",
                "<?php\nnamespace T;\nclass Widget { public function draw() {} }\n",
            ),
            (
                "a/Base.php",
                "<?php\nnamespace A;\nuse OUT\\Widget;\nclass Base extends Widget {\n  \
                 function one() { parent::draw(); }\n  \
                 function two() { $this->draw(); }\n}\n",
            ),
            (
                "a/U.php",
                "<?php\nnamespace A;\nclass U { function four(Base $q) \
                 { $q->draw(); } }\n",
            ),
        ],
        outside: "Ext\\Lib",
        inside: "T",
        reached: 3,
        high: 3,
    },
    Case {
        lang: "ruby",
        files: &[
            (
                "t/w.rb",
                "module T\n  class Widget\n    def draw; end\n  end\nend\n",
            ),
            (
                "a/base.rb",
                "module A\n  class Base < OUT::Widget\n    \
                 def two\n      self.draw\n    end\n    \
                 def three\n      draw()\n    end\n    \
                 def draw\n      super\n    end\n  end\nend\n",
            ),
        ],
        outside: "Ext",
        inside: "T",
        reached: 1,
        high: 1,
    },
    Case {
        lang: "dart",
        files: &[
            ("t/w.dart", "class Widget { void draw() {} }\n"),
            (
                "a/base.dart",
                "import 'OUT';\nclass Base extends Widget {\n  \
                 void one() { super.draw(); }\n  void two() { this.draw(); }\n  \
                 void three() { draw(); }\n}\n",
            ),
            (
                "a/u.dart",
                "import 'base.dart';\nclass U { void four(Base q) { q.draw(); } }\n",
            ),
        ],
        outside: "package:ext/lib.dart",
        inside: "../t/w.dart",
        reached: 4,
        high: 4,
    },
];

/// The edges of `case` into the tree's `Widget.draw`, its base read
/// through `import`.
fn into_widget(case: &Case, import: &str) -> BTreeSet<String> {
    let files: Vec<(&str, String)> = case
        .files
        .iter()
        .map(|(p, body)| (*p, body.replace("OUT", import)))
        .collect();
    let files: Vec<(&str, &str)> = files.iter().map(|(p, b)| (*p, b.as_str())).collect();
    edges(&files)
        .into_iter()
        .filter(|e| e.to_lowercase().contains("widget.draw "))
        .collect()
}

#[test]
fn a_base_from_outside_the_tree_is_not_its_namesake() {
    for c in CASES {
        assert_eq!(into_widget(c, c.outside), BTreeSet::new(), "{}", c.lang);
    }
}

#[test]
fn a_base_the_scope_settles_is_still_reached() {
    for c in CASES {
        let got = into_widget(c, c.inside);
        assert_eq!(got.len(), c.reached, "{}: {got:#?}", c.lang);
        let high = got.iter().filter(|e| e.ends_with(" high")).count();
        assert_eq!(high, c.high, "{}: {got:#?}", c.lang);
    }
}

/// A base no scope declares in a file whose `using`s are all the tree's has
/// no known origin: it keeps its namesake, never at `high`. Where a `using`
/// opens a namespace the tree does not declare, the base is that one's.
#[test]
fn a_base_of_unknown_origin_is_never_high() {
    let cs = |using: &str| {
        let base = format!(
            "{using}namespace A {{ public class Base : Widget {{\n  \
             void One() {{ base.Draw(); }}\n  void Two() {{ Draw(); }}\n}} }}\n"
        );
        edges(&[
            (
                "t/W.cs",
                "namespace T { public class Widget { public void Draw() {} } }\n",
            ),
            ("t/L.cs", "namespace Lib { public class Other { } }\n"),
            ("a/Base.cs", &base),
            (
                "a/U.cs",
                "namespace A { class U { void Four(Base q) { q.Draw(); } } }\n",
            ),
        ])
    };
    let unknown = cs("using Lib;\n");
    assert_eq!(unknown.len(), 3, "{unknown:#?}");
    assert!(
        unknown.iter().all(|e| e.ends_with(" medium")),
        "{unknown:#?}"
    );
    let outside = cs("using Ext.Lib;\n");
    assert!(outside.is_empty(), "{outside:#?}");
    let cpp = edges(&[
        (
            "t/w.h",
            "namespace t { class Widget { public: void draw() {} }; }\n",
        ),
        (
            "a/u.cpp",
            "#include \"../t/w.h\"\n#include <ext.h>\nnamespace a {\n\
             class Base : public Widget { public: void one() { draw(); } };\n\
             void four(Base &q) { q.draw(); } }\n",
        ),
    ]);
    assert!(!cpp.iter().any(|e| e.ends_with(" high")), "{cpp:#?}");
}

/// The namesake can sit in the file that imports the base.
#[test]
fn a_nested_namesake_in_the_same_file_is_not_the_imported_base() {
    let cases: &[(&str, &str)] = &[
        (
            "A.java",
            "package a;\nimport ext.Widget;\n\
             class Other { static class Widget { void draw() {} } }\n\
             class Base extends Widget { void one() { super.draw(); }\n  \
             void two() { this.draw(); }\n  void three() { draw(); } }\n\
             class U { void four(Base b) { b.draw(); } }\n",
        ),
        (
            "a.kt",
            "package k\nimport ext.Widget\nclass Other { class Widget { fun draw() {} } }\n\
             class Base : Widget() { fun one() { super.draw() }\n  \
             fun two() { this.draw() }\n  fun three() { draw() } }\n\
             fun four(b: Base) { b.draw() }\n",
        ),
        (
            "a.py",
            "from ext import Widget\nclass Other:\n    class Widget:\n        \
             def draw(self): pass\nclass Base(Widget):\n    def one(self):\n        \
             super().draw()\n    def two(self):\n        self.draw()\n\
             def four(b: Base):\n    b.draw()\n",
        ),
        (
            "a.cs",
            "using W = Ext.Lib.Widget;\nnamespace T { public class Widget \
             { public void Draw() {} } }\nnamespace A { class Base : W {\n  \
             void One() { base.Draw(); }\n  void Two() { this.Draw(); }\n  \
             void Three() { Draw(); } }\n\
             class U { void Four(Base b) { b.Draw(); } } }\n",
        ),
        (
            "a.cpp",
            "namespace t { class Widget { public: void draw() {} }; }\n\
             namespace a { class Base : public ext::Widget { public:\n  \
             void one() { Widget::draw(); }\n  void two() { this->draw(); }\n  \
             void three() { draw(); } };\nvoid four(Base &q) { q.draw(); } }\n",
        ),
    ];
    for (path, body) in cases {
        assert_eq!(edges(&[(path, body)]), BTreeSet::new(), "{path}");
    }
}

/// An import from the tree under another name, a wildcard import and a
/// re-export all lead to the class they name.
#[test]
fn a_renamed_or_handed_on_base_is_followed() {
    let py = edges(&[
        ("t/__init__.py", "from t.w import Widget\n"),
        ("t/w.py", "class Widget:\n    def draw(self): pass\n"),
        ("x.py", "class Widget:\n    def draw(self): pass\n"),
        (
            "a.py",
            "from t import Widget as W, other\nclass Base(W):\n    \
             def one(self):\n        super().draw()\n",
        ),
    ]);
    assert_eq!(
        py,
        BTreeSet::from(["a.Base.one -> t.w.Widget.draw medium".to_string()])
    );
    let java = edges(&[
        (
            "t/Widget.java",
            "package t;\npublic class Widget { public void draw() {} }\n",
        ),
        (
            "x/Widget.java",
            "package x;\npublic class Widget { public void draw() {} }\n",
        ),
        (
            "a/Base.java",
            "package a;\nimport t.*;\nclass Base extends Widget { void one() \
             { super.draw(); } }\n",
        ),
    ]);
    assert_eq!(
        java,
        BTreeSet::from(["a.Base.one -> t.Widget.draw medium".to_string()])
    );
}

/// `_hook` overrides nothing the tree declares: the library behind the
/// imported `Pane` may call it, whatever a `Pane` elsewhere declares.
#[test]
fn an_outside_base_with_a_namesake_keeps_its_contract() {
    let files = |with: bool| -> BTreeMap<String, String> {
        let mut f = vec![(
            "a.py",
            "from ext import Pane\nclass Base(Pane):\n    def _hook(self): pass\n",
        )];
        if with {
            f.push(("t.py", "class Pane:\n    def other(self): pass\n"));
        }
        dead(&f)
    };
    assert_eq!(files(false)["a.Base._hook"], "medium");
    assert_eq!(files(true)["a.Base._hook"], "medium");
}

/// A Groovy field, `super` and a construction name the same-package Java
/// class, not a Groovy class of the name elsewhere.
#[test]
fn a_type_of_another_jvm_language_is_not_its_namesake() {
    let e = edges(&[
        (
            "a/J.java",
            "package a;\npublic class J { public J(int x) {}\n  \
             public void only() {} public void go() {} }\n",
        ),
        (
            "b/J.groovy",
            "package b\nclass J { J(int x) {}\n  void only() {}\n  void go() {} }\n",
        ),
        (
            "a/U.groovy",
            "package a\nclass U { J j\n  void f1() { j.only() }\n  \
             void f2() { this.j.only() }\n  void f3() { new J(1) }\n  \
             void f4(b.J x) { x.go() } }\n",
        ),
        (
            "a/V.groovy",
            "package a\nclass V extends J { void g1() { super.go() } }\n",
        ),
        (
            "a/K.kt",
            "package a\nclass K(val j: J) { fun k1() { j.only() }\n  \
             fun k2() { J(3) } }\n",
        ),
        ("b/J.kt", "package b\nclass KJ { fun only() {} }\n"),
    ]);
    assert_eq!(
        e,
        BTreeSet::from(
            [
                "a.K.k1 -> a.J.only high",
                "a.K.k2 -> a.J.J high",
                "a.U.f1 -> a.J.only high",
                "a.U.f2 -> a.J.only high",
                "a.U.f3 -> a.J.J high",
                "a.U.f4 -> b.J.go high",
                "a.V.g1 -> a.J.go high",
            ]
            .map(String::from)
        )
    );
}

#[test]
fn an_elixir_module_calls_its_own_function_over_a_used_ones() {
    let e = edges(&[(
        "m.ex",
        "defmodule M do\n  defmacro __using__(_) do\n    quote do\n      \
         import M\n    end\n  end\n  def f, do: 1\n  def g, do: 1\nend\n\
         defmodule M.P do\n  use M\n  def f, do: 2\n  def u, do: f()\n  \
         def v, do: g()\nend\n",
    )]);
    assert!(e.contains("M.P.u -> M.P.f high"), "{e:#?}");
    assert!(!e.iter().any(|e| e.starts_with("M.P.u -> M.f")), "{e:#?}");
    assert!(e.iter().any(|e| e.starts_with("M.P.v -> M.g")), "{e:#?}");
}

/// A class written in a package's `__init__.py` is the one an import of the
/// package names.
#[test]
fn python_base_in_a_package_init() {
    let got = edges(&[
        ("p/__init__.py", "class S:\n    def fc(self): pass\n"),
        (
            "q.py",
            "from p import S\nclass M(S):\n    def a(self): pass\n\
             class O(M):\n    def fc(self):\n        super().fc()\n",
        ),
    ]);
    assert!(
        got.iter().any(|e| e == "q.O.fc -> p.__init__.S.fc high"),
        "{got:#?}"
    );
}

/// Constructing a class local to a test method, with the method's own class
/// of the same name around it, enters the local class's base.
#[test]
fn python_local_class_is_constructed_through_its_own_base() {
    let got = edges(&[
        (
            "item.py",
            "class Item:\n    def __init__(self, a=None): pass\n",
        ),
        (
            "test_item.py",
            "from item import Item\n\
             class TestItem:\n    def test_a(self):\n        class TestItem(Item):\n            n = 1\n        i = TestItem()\n\
             \x20   def test_b(self):\n        class E(Item):\n            pass\n        E(3)\n",
        ),
    ]);
    for t in ["test_a", "test_b"] {
        let want = format!("test_item.TestItem.{t} -> item.Item.__init__ medium");
        assert!(got.contains(&want), "{want}: {got:#?}");
    }
}

/// `new Visitor()` in a class whose base is the outside `Visitor` is not a
/// construction of the tree's own `Visitor`.
#[test]
fn java_construction_of_the_outside_base() {
    let got = edges(&[
        (
            "a/Scan.java",
            "package a;\nimport ext.Visitor;\nclass Scan extends Visitor {\n\
             \x20 Visitor sub() { return new Visitor(1) { }; }\n}\n",
        ),
        (
            "b/Deps.java",
            "package b;\nclass Deps {\n  class Visitor extends ext.Visitor {\n\
             \x20   Visitor(int n) { }\n  }\n}\n",
        ),
    ]);
    assert!(got.iter().all(|e| !e.contains("b.Deps")), "{got:#?}");
}

/// A Kotlin class over a Java base: the inherited member keeps its `high`
/// when another Kotlin class has the base's name.
#[test]
fn kotlin_member_of_a_java_base_with_a_kotlin_namesake() {
    let got = edges(&[
        (
            "f/Suite.java",
            "package f;\npublic class Suite {\n  public int file(String n) { return 1; }\n}\n",
        ),
        (
            "o/Suite.kt",
            "package o\n\nopen class Suite {\n    fun file(n: String): Int = 2\n}\n",
        ),
        (
            "k/Mine.kt",
            "package k\n\nimport f.Suite\n\nclass Mine : Suite() {\n    fun go() {\n        file(\"x\")\n    }\n}\n",
        ),
    ]);
    assert!(
        got.iter().any(|e| e == "k.Mine.go -> f.Suite.file high"),
        "{got:#?}"
    );
    assert!(got.iter().all(|e| !e.contains("-> o.Suite")), "{got:#?}");
}
