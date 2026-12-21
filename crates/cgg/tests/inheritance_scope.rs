//! Which class a base written in a class header names, per language, as
//! the inheritance fan-out (`--dynamic-dispatch`, `--dead-code`) reads it
//! (`cgg_resolve::class_scope`).
//!
//! One row per `INHERITANCE_LANGS` language. Each tree declares two
//! unrelated same-named classes in different packages, namespaces or
//! modules, a subclass of each beside it, and subclasses elsewhere that
//! reach one of them through an import (or, where the language allows,
//! a qualified name). Where the language overloads by parameter list, a
//! same-named member taking other arguments is an overload, not an
//! override. Edges are written `file:line -> file:line`.
//!
//! N/A rows:
//! * Objective-C — one namespace per program: classes and protocols are
//!   keyed by bare name, and a member overrides only the same selector
//!   of the same kind (`-`/`+`).
//! * Swift — no namespace below the module, and the tree records no
//!   module (build target) boundaries, so classes stay keyed by bare
//!   name; only the arity rule applies.
//! * Overload pruning is N/A for TypeScript (a member taking fewer
//!   parameters implements one taking more; overload signatures differ
//!   in count) and for Python, JavaScript, PHP, Ruby and Dart, which do
//!   not overload by parameter list: any same-named member overrides.

use std::collections::BTreeSet;
use std::fs;
use std::path::Path;

use cgg::{RunOptions, analyze};

struct Row {
    lang: &'static str,
    files: &'static [(&'static str, &'static str)],
    /// Inheritance edges that must be present.
    want: &'static [(&'static str, &'static str)],
    /// Inheritance edges that must be absent.
    not: &'static [(&'static str, &'static str)],
}

fn inheritance_edges(files: &[(&str, &str)]) -> BTreeSet<(String, String)> {
    let td = tempfile::TempDir::new().unwrap();
    for (name, body) in files {
        let p = td.path().join(name);
        fs::create_dir_all(p.parent().unwrap()).unwrap();
        fs::write(&p, body).unwrap();
    }
    let o = analyze(&RunOptions {
        dynamic_dispatch: true,
        ..RunOptions::new(vec![td.path().to_path_buf()])
    })
    .expect("analyze");
    let g = &o.graph;
    let at = |id| {
        let c = &g.callables[&id];
        let path = &g.files[&c.file].path;
        let rel = path
            .strip_prefix(td.path())
            .unwrap_or(Path::new(path))
            .to_string_lossy()
            .replace('\\', "/");
        let rel = rel.trim_start_matches("./").to_string();
        format!("{rel}:{}", c.start_line)
    };
    g.edges
        .iter()
        .filter(|e| e.resolver.as_str() == "dispatch:inheritance")
        .map(|e| (at(e.src), at(e.dst)))
        .collect()
}

const ROWS: &[Row] = &[
    Row {
        lang: "java",
        files: &[
            (
                "a/Shape.java",
                "package a;\npublic abstract class Shape { public abstract void draw(); }\n",
            ),
            (
                "a/Square.java",
                "package a;\npublic class Square extends Shape { public void draw() {} }\n",
            ),
            (
                "b/Shape.java",
                "package b;\npublic interface Shape { void draw(); }\n",
            ),
            (
                "b/Circle.java",
                "package b;\npublic class Circle implements Shape { public void draw() {} }\n",
            ),
            (
                "c/Sq.java",
                "package c;\nimport a.Shape;\npublic class Sq extends Shape { public void draw() {} }\n",
            ),
            // A simple name nothing in view declares is outside the tree.
            (
                "d/Un.java",
                "package d;\npublic class Un extends Shape { public void draw() {} }\n",
            ),
            // A qualified base headed by an import, and a member type
            // inherited from the enclosing class's superclass.
            (
                "o/Outer.java",
                "package o;\npublic class Outer { public static abstract class Inner { public abstract void run(); } }\n",
            ),
            (
                "o/Base.java",
                "package o;\npublic class Base { public static class Node { public void visit() {} } }\n",
            ),
            (
                "o/Sub.java",
                "package o;\npublic class Sub extends Base {\n  static class Leaf extends Node { public void visit() {} }\n}\n",
            ),
            (
                "q/Impl.java",
                "package q;\nimport o.Outer;\npublic class Impl extends Outer.Inner { public void run() {} }\n",
            ),
            // A primitive array is a reference type a type variable can
            // stand for; a primitive is not.
            (
                "g/Gen.java",
                "package g;\npublic abstract class Gen<T> {\n  abstract void each(T in, int i);\n  abstract void one(T in);\n}\n",
            ),
            (
                "g/Arr.java",
                "package g;\npublic class Arr extends Gen<double[]> {\n  void each(double[] in, int i) {}\n  void one(double in) {}\n}\n",
            ),
            // An anonymous class body naming a member type its enclosing
            // anonymous class inherits.
            (
                "r/Reg.java",
                "package r;\npublic interface Reg {\n  interface Prod { int h(); }\n  Prod make();\n}\n",
            ),
            (
                "u/UseReg.java",
                "package u;\nimport r.Reg;\nclass UseReg {\n  Reg r = new Reg() {\n    public Reg.Prod make() {\n      return new Prod() {\n        public int h() { return 0; }\n      };\n    }\n  };\n}\n",
            ),
        ],
        want: &[
            ("a/Shape.java:2", "a/Square.java:2"),
            ("b/Shape.java:2", "b/Circle.java:2"),
            ("a/Shape.java:2", "c/Sq.java:3"),
            ("o/Outer.java:2", "q/Impl.java:3"),
            ("o/Base.java:2", "o/Sub.java:3"),
            ("g/Gen.java:3", "g/Arr.java:3"),
            ("r/Reg.java:3", "u/UseReg.java:7"),
        ],
        not: &[
            ("a/Shape.java:2", "b/Circle.java:2"),
            ("b/Shape.java:2", "a/Square.java:2"),
            ("b/Shape.java:2", "c/Sq.java:3"),
            ("a/Shape.java:2", "d/Un.java:2"),
            ("b/Shape.java:2", "d/Un.java:2"),
            ("g/Gen.java:4", "g/Arr.java:4"),
        ],
    },
    Row {
        lang: "kotlin",
        files: &[
            (
                "a/Shape.kt",
                "package a\nabstract class Shape { abstract fun draw() }\nclass Square : Shape() { override fun draw() {} }\n",
            ),
            (
                "b/Shape.kt",
                "package b\ninterface Shape { fun draw() }\nclass Circle : Shape { override fun draw() {} }\n",
            ),
            (
                "c/Sq.kt",
                "package c\nimport a.Shape\nclass Sq : Shape() { override fun draw() {} }\nclass Odd : Shape() { fun draw(x: Int) {} }\n",
            ),
            (
                "d/Un.kt",
                "package d\nimport b.*\nclass Un : Shape { override fun draw() {} }\n",
            ),
        ],
        want: &[
            ("a/Shape.kt:2", "a/Shape.kt:3"),
            ("b/Shape.kt:2", "b/Shape.kt:3"),
            ("a/Shape.kt:2", "c/Sq.kt:3"),
            ("b/Shape.kt:2", "d/Un.kt:3"),
        ],
        not: &[
            ("a/Shape.kt:2", "b/Shape.kt:3"),
            ("b/Shape.kt:2", "a/Shape.kt:3"),
            ("b/Shape.kt:2", "c/Sq.kt:3"),
            ("a/Shape.kt:2", "c/Sq.kt:4"),
            ("a/Shape.kt:2", "d/Un.kt:3"),
        ],
    },
    Row {
        lang: "groovy",
        files: &[
            (
                "a/Shape.groovy",
                "package a\nabstract class Shape { abstract void draw() }\nclass Square extends Shape { void draw() {} }\n",
            ),
            (
                "b/Shape.groovy",
                "package b\ninterface Shape { void draw() }\nclass Circle implements Shape { void draw() {} }\n",
            ),
            (
                "c/Sq.groovy",
                "package c\nimport a.Shape\nclass Sq extends Shape { void draw() {} }\nclass Odd extends Shape { void draw(int x) {} }\n",
            ),
        ],
        want: &[
            ("a/Shape.groovy:2", "a/Shape.groovy:3"),
            ("b/Shape.groovy:2", "b/Shape.groovy:3"),
            ("a/Shape.groovy:2", "c/Sq.groovy:3"),
        ],
        not: &[
            ("a/Shape.groovy:2", "b/Shape.groovy:3"),
            ("b/Shape.groovy:2", "a/Shape.groovy:3"),
            ("b/Shape.groovy:2", "c/Sq.groovy:3"),
            ("a/Shape.groovy:2", "c/Sq.groovy:4"),
        ],
    },
    Row {
        lang: "csharp",
        files: &[
            (
                "A.cs",
                "namespace A {\npublic abstract class Shape { public abstract void Draw(); }\npublic class Square : Shape { public override void Draw() {} }\n}\n",
            ),
            (
                "B.cs",
                "namespace B {\npublic interface Shape { void Draw(); }\npublic class Circle : Shape { public void Draw() {} }\n}\n",
            ),
            (
                "C.cs",
                "using A;\nnamespace C {\npublic class Sq : Shape { public override void Draw() {} }\npublic class Odd : Shape { public void Draw(int x) {} }\n}\n",
            ),
            (
                "D.cs",
                "namespace B.Inner {\npublic class Nested : Shape { public void Draw() {} }\n}\n",
            ),
            // File-scoped namespaces, which the qualified names leave out.
            (
                "E.cs",
                "namespace E.Fs;\npublic interface IShape { void Draw(); }\n",
            ),
            (
                "F.cs",
                "namespace E.Fs.Sub;\npublic class Impl : IShape { public void Draw() {} }\n",
            ),
            (
                "G.cs",
                "namespace G;\npublic interface IShape { void Draw(); }\n",
            ),
        ],
        want: &[
            ("A.cs:2", "A.cs:3"),
            ("B.cs:2", "B.cs:3"),
            ("A.cs:2", "C.cs:3"),
            // An enclosing namespace's type.
            ("B.cs:2", "D.cs:2"),
            ("E.cs:2", "F.cs:2"),
        ],
        not: &[
            ("A.cs:2", "B.cs:3"),
            ("B.cs:2", "A.cs:3"),
            ("B.cs:2", "C.cs:3"),
            ("A.cs:2", "C.cs:4"),
            ("A.cs:2", "D.cs:2"),
            ("G.cs:2", "F.cs:2"),
        ],
    },
    Row {
        lang: "scala",
        files: &[
            (
                "a/Shape.scala",
                "package a\nabstract class Shape { def draw(): Unit }\nclass Square extends Shape { def draw(): Unit = {} }\n",
            ),
            (
                "b/Shape.scala",
                "package b\ntrait Shape { def draw(): Unit }\nclass Circle extends Shape { def draw(): Unit = {} }\n",
            ),
            (
                "c/Sq.scala",
                "package c\nimport a.Shape\nclass Sq extends Shape { def draw(): Unit = {} }\nclass Odd extends Shape { def draw(x: Int): Unit = {} }\n",
            ),
            (
                "d/Un.scala",
                "package d\nclass Un extends b.Shape { def draw(): Unit = {} }\n",
            ),
        ],
        want: &[
            ("a/Shape.scala:2", "a/Shape.scala:3"),
            ("b/Shape.scala:2", "b/Shape.scala:3"),
            ("a/Shape.scala:2", "c/Sq.scala:3"),
            ("b/Shape.scala:2", "d/Un.scala:2"),
        ],
        not: &[
            ("a/Shape.scala:2", "b/Shape.scala:3"),
            ("b/Shape.scala:2", "a/Shape.scala:3"),
            ("b/Shape.scala:2", "c/Sq.scala:3"),
            ("a/Shape.scala:2", "c/Sq.scala:4"),
            ("a/Shape.scala:2", "d/Un.scala:2"),
        ],
    },
    Row {
        lang: "php",
        files: &[
            (
                "a/Shape.php",
                "<?php\nnamespace A;\nabstract class Shape { abstract public function draw(); }\nclass Square extends Shape { public function draw() {} }\n",
            ),
            (
                "b/Shape.php",
                "<?php\nnamespace B;\ninterface Shape { public function draw(); }\nclass Circle implements Shape { public function draw() {} }\n",
            ),
            (
                "c/Sq.php",
                "<?php\nnamespace C;\nuse A\\Shape;\nclass Sq extends Shape { public function draw() {} }\n",
            ),
            (
                "d/Un.php",
                "<?php\nnamespace D;\nuse B;\nclass Un implements B\\Shape { public function draw() {} }\n",
            ),
        ],
        want: &[
            ("a/Shape.php:3", "a/Shape.php:4"),
            ("b/Shape.php:3", "b/Shape.php:4"),
            ("a/Shape.php:3", "c/Sq.php:4"),
            ("b/Shape.php:3", "d/Un.php:4"),
        ],
        not: &[
            ("a/Shape.php:3", "b/Shape.php:4"),
            ("b/Shape.php:3", "a/Shape.php:4"),
            ("b/Shape.php:3", "c/Sq.php:4"),
            ("a/Shape.php:3", "d/Un.php:4"),
        ],
    },
    Row {
        lang: "ruby",
        files: &[
            (
                "a/shape.rb",
                "module A\n  class Shape\n    def draw; end\n  end\n  class Square < Shape\n    def draw; end\n  end\nend\n",
            ),
            (
                "b/shape.rb",
                "module B\n  class Shape\n    def draw; end\n  end\n  class Circle < Shape\n    def draw; end\n  end\nend\n",
            ),
            (
                "c/sq.rb",
                "module A\n  module C\n    class Sq < Shape\n      def draw; end\n    end\n  end\nend\nclass Top < B::Shape\n  def draw; end\nend\n",
            ),
        ],
        want: &[
            ("a/shape.rb:3", "a/shape.rb:6"),
            ("b/shape.rb:3", "b/shape.rb:6"),
            ("a/shape.rb:3", "c/sq.rb:4"),
            ("b/shape.rb:3", "c/sq.rb:9"),
        ],
        not: &[
            ("a/shape.rb:3", "b/shape.rb:6"),
            ("b/shape.rb:3", "a/shape.rb:6"),
            ("b/shape.rb:3", "c/sq.rb:4"),
            ("a/shape.rb:3", "c/sq.rb:9"),
        ],
    },
    Row {
        lang: "typescript",
        files: &[
            (
                "a/shape.ts",
                "export abstract class Shape { abstract draw(): void; }\nexport class Square extends Shape { draw(): void {} }\n",
            ),
            (
                "b/shape.ts",
                "export interface Shape { draw(): void; }\nexport class Circle implements Shape { draw(): void {} }\n",
            ),
            (
                "c/sq.ts",
                "import { Shape } from '../a/shape';\nimport { Shape as B } from '../b/shape';\nexport class Sq extends Shape { draw(): void {} }\nexport class Sq2 implements B { draw(): void {} }\n",
            ),
        ],
        want: &[
            ("a/shape.ts:1", "a/shape.ts:2"),
            ("b/shape.ts:1", "b/shape.ts:2"),
            ("a/shape.ts:1", "c/sq.ts:3"),
            ("b/shape.ts:1", "c/sq.ts:4"),
        ],
        not: &[
            ("a/shape.ts:1", "b/shape.ts:2"),
            ("b/shape.ts:1", "a/shape.ts:2"),
            ("b/shape.ts:1", "c/sq.ts:3"),
            ("a/shape.ts:1", "c/sq.ts:4"),
        ],
    },
    Row {
        lang: "javascript",
        files: &[
            (
                "a/shape.js",
                "export class Shape { draw() {} }\nexport class Square extends Shape { draw() {} }\n",
            ),
            (
                "b/shape.js",
                "export class Shape { draw() {} }\nexport class Circle extends Shape { draw() {} }\n",
            ),
            (
                "c/sq.js",
                "import { Shape } from '../a/shape';\nconst ns = require('../b/shape');\nclass Sq extends Shape { draw() {} }\nclass Sq2 extends ns.Shape { draw() {} }\n",
            ),
        ],
        want: &[
            ("a/shape.js:1", "a/shape.js:2"),
            ("b/shape.js:1", "b/shape.js:2"),
            ("a/shape.js:1", "c/sq.js:3"),
            ("b/shape.js:1", "c/sq.js:4"),
        ],
        not: &[
            ("a/shape.js:1", "b/shape.js:2"),
            ("b/shape.js:1", "a/shape.js:2"),
            ("b/shape.js:1", "c/sq.js:3"),
            ("a/shape.js:1", "c/sq.js:4"),
        ],
    },
    Row {
        lang: "python",
        files: &[
            (
                "a/shape.py",
                "class Shape:\n    def draw(self): pass\nclass Square(Shape):\n    def draw(self): pass\n",
            ),
            (
                "b/shape.py",
                "class Shape:\n    def draw(self): pass\nclass Circle(Shape):\n    def draw(self): pass\n",
            ),
            (
                "c/sq.py",
                "from a.shape import Shape\nfrom b import shape as bs\nclass Sq(Shape):\n    def draw(self): pass\nclass Sq2(bs.Shape):\n    def draw(self): pass\n",
            ),
        ],
        want: &[
            ("a/shape.py:2", "a/shape.py:4"),
            ("b/shape.py:2", "b/shape.py:4"),
            ("a/shape.py:2", "c/sq.py:4"),
            ("b/shape.py:2", "c/sq.py:6"),
        ],
        not: &[
            ("a/shape.py:2", "b/shape.py:4"),
            ("b/shape.py:2", "a/shape.py:4"),
            ("b/shape.py:2", "c/sq.py:4"),
            ("a/shape.py:2", "c/sq.py:6"),
        ],
    },
    Row {
        lang: "dart",
        files: &[
            (
                "a/shape.dart",
                "abstract class Shape { void draw(); }\nclass Square extends Shape { void draw() {} }\n",
            ),
            (
                "b/shape.dart",
                "abstract class Shape { void draw(); }\nclass Circle extends Shape { void draw() {} }\n",
            ),
            (
                "c/sq.dart",
                "import '../a/shape.dart';\nimport '../b/shape.dart' as b;\nclass Sq extends Shape { void draw() {} }\nclass Sq2 extends b.Shape { void draw() {} }\n",
            ),
        ],
        want: &[
            ("a/shape.dart:1", "a/shape.dart:2"),
            ("b/shape.dart:1", "b/shape.dart:2"),
            ("a/shape.dart:1", "c/sq.dart:3"),
            ("b/shape.dart:1", "c/sq.dart:4"),
        ],
        not: &[
            ("a/shape.dart:1", "b/shape.dart:2"),
            ("b/shape.dart:1", "a/shape.dart:2"),
            ("b/shape.dart:1", "c/sq.dart:3"),
            ("a/shape.dart:1", "c/sq.dart:4"),
        ],
    },
    Row {
        lang: "solidity",
        files: &[
            (
                "a/Shape.sol",
                "pragma solidity ^0.8.0;\nabstract contract Shape { function draw() public virtual; }\ncontract Square is Shape { function draw() public override {} }\n",
            ),
            (
                "b/Shape.sol",
                "pragma solidity ^0.8.0;\nabstract contract Shape { function draw() public virtual; }\ncontract Circle is Shape { function draw() public override {} }\n",
            ),
            (
                "c/Sq.sol",
                "pragma solidity ^0.8.0;\nimport \"../a/Shape.sol\";\ncontract Sq is Shape { function draw() public override {} }\ncontract Odd is Shape { function draw(uint x) public {} }\n",
            ),
        ],
        want: &[
            ("a/Shape.sol:2", "a/Shape.sol:3"),
            ("b/Shape.sol:2", "b/Shape.sol:3"),
            ("a/Shape.sol:2", "c/Sq.sol:3"),
        ],
        not: &[
            ("a/Shape.sol:2", "b/Shape.sol:3"),
            ("b/Shape.sol:2", "a/Shape.sol:3"),
            ("b/Shape.sol:2", "c/Sq.sol:3"),
            ("a/Shape.sol:2", "c/Sq.sol:4"),
        ],
    },
    Row {
        lang: "swift",
        files: &[(
            "Shapes.swift",
            "class Base { func draw() {} }\nclass Kid: Base { func draw(x: Int) {} }\nclass Kid2: Base { override func draw() {} }\n",
        )],
        want: &[("Shapes.swift:1", "Shapes.swift:3")],
        not: &[("Shapes.swift:1", "Shapes.swift:2")],
    },
    Row {
        lang: "objc",
        files: &[
            // The superclass is declared in a header (read by the C plugin).
            ("Kid.h", "@interface Kid : Base\n@end\n"),
            (
                "Base.m",
                "@protocol Drawable <NSObject>\n- (void)draw;\n@optional\n- (void)glow;\n@end\n\
                 @interface Base : NSObject <Drawable>\n@end\n\
                 @implementation Base\n- (void)draw { }\n- (void)tap:(id)a with:(id)b { }\n+ (id)make { return nil; }\n@end\n",
            ),
            (
                "Kid.m",
                "#import \"Kid.h\"\n@implementation Kid\n- (void)draw { }\n- (void)tap:(id)a other:(id)b { }\n- (void)tap:(id)a with:(id)b { }\n+ (id)make { return nil; }\n@end\n",
            ),
            (
                "Other.m",
                "@interface Pen : NSObject\n@end\n@implementation Pen\n- (void)draw { }\n- (void)glow { }\n@end\n\
                 @interface Base (Shiny) <Shiny>\n@end\n\
                 @protocol Shiny\n- (void)shine;\n@end\n\
                 @interface Sun : NSObject\n@end\n@interface Sun () <Shiny>\n@end\n\
                 @implementation Sun\n- (void)shine { }\n@end\n",
            ),
        ],
        want: &[
            // protocol requirement -> adopter, and its subclass
            ("Base.m:2", "Base.m:9"),
            ("Base.m:2", "Kid.m:3"),
            // superclass method -> override, through the header
            ("Base.m:9", "Kid.m:3"),
            ("Base.m:10", "Kid.m:5"),
            // class methods override class methods
            ("Base.m:11", "Kid.m:6"),
            // a protocol a class extension adopts
            ("Other.m:10", "Other.m:17"),
        ],
        not: &[
            // a class that adopts nothing, sharing the selector
            ("Base.m:2", "Other.m:4"),
            ("Base.m:9", "Other.m:4"),
            // an @optional requirement nobody in the chain implements
            ("Base.m:4", "Other.m:5"),
            // another selector with the same first keyword
            ("Base.m:10", "Kid.m:4"),
        ],
    },
];

#[test]
fn every_inheritance_language_has_a_row() {
    let mut langs: Vec<&str> = ROWS.iter().map(|r| r.lang).collect();
    langs.sort();
    let mut want = vec![
        "csharp",
        "dart",
        "groovy",
        "java",
        "javascript",
        "kotlin",
        "objc",
        "php",
        "python",
        "ruby",
        "scala",
        "solidity",
        "swift",
        "typescript",
    ];
    want.sort();
    assert_eq!(langs, want);
}

/// The Objective-C fan-out is opt-in: without `--dynamic-dispatch` (or
/// `--dead-code`) the graph carries none of it.
#[test]
fn objc_dispatch_is_opt_in() {
    let row = ROWS.iter().find(|r| r.lang == "objc").unwrap();
    let td = tempfile::TempDir::new().unwrap();
    for (name, body) in row.files {
        fs::write(td.path().join(name), body).unwrap();
    }
    let o = analyze(&RunOptions::new(vec![td.path().to_path_buf()])).expect("analyze");
    assert!(
        o.graph
            .edges
            .iter()
            .all(|e| !e.resolver.as_str().starts_with("dispatch:"))
    );
}

#[test]
fn bases_resolve_through_each_languages_scopes_and_imports() {
    let mut failures = Vec::new();
    for row in ROWS {
        let got = inheritance_edges(row.files);
        for (p, c) in row.want {
            if !got.contains(&(p.to_string(), c.to_string())) {
                failures.push(format!("{}: missing {p} -> {c}", row.lang));
            }
        }
        for (p, c) in row.not {
            if got.contains(&(p.to_string(), c.to_string())) {
                failures.push(format!("{}: unexpected {p} -> {c}", row.lang));
            }
        }
        if failures.iter().any(|f| f.starts_with(row.lang)) {
            failures.push(format!("{}: got {got:?}", row.lang));
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}
