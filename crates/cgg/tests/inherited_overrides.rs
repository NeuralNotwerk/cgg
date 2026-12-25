//! A call on the calling object to a member its class inherits from another
//! file, with an override further down in the same file: it runs either.

use std::collections::BTreeSet;
use std::fs;

use assert_cmd::Command;
use tempfile::TempDir;

/// `src -> dst confidence` for every edge, by the last two name segments.
fn edges(files: &[(&str, &str)]) -> BTreeSet<String> {
    let td = TempDir::new().unwrap();
    for (rel, body) in files {
        fs::write(td.path().join(rel), body).unwrap();
    }
    let out = Command::cargo_bin("cgg")
        .unwrap()
        .args(["-t", "json", "--no-entry-nodes"])
        .arg(td.path())
        .assert()
        .success();
    let g: serde_json::Value =
        serde_json::from_slice(&out.get_output().stdout).expect("json graph");
    let name = |id: &serde_json::Value| {
        let qn = g["callables"][id.as_str().unwrap()]["qualified_name"]
            .as_str()
            .unwrap()
            .replace("::", ".");
        let segs: Vec<&str> = qn.split('.').collect();
        segs[segs.len().saturating_sub(2)..].join(".")
    };
    g["edges"]
        .as_array()
        .unwrap()
        .iter()
        .map(|e| {
            let conf = e["confidence"].as_str().unwrap();
            format!("{} -> {} {conf}", name(&e["src"]), name(&e["dst"]))
        })
        .collect()
}

type Case = (&'static str, &'static [(&'static str, &'static str)]);

/// `Sub.t` calls `m`, which `Base` (another file) declares and `Deep`
/// (below `Sub`, its own file) overrides.
const CASES: &[Case] = &[
    (
        "ts",
        &[
            ("base.ts", "export class Base { m() {} }\n"),
            (
                "sub.ts",
                "import { Base } from './base';\nexport class Sub extends Base { t() { this.m(); } }\nexport class Deep extends Sub { m() {} }\n",
            ),
        ],
    ),
    (
        "js",
        &[
            ("base.js", "class Base { m() {} }\nmodule.exports = Base;\n"),
            (
                "sub.js",
                "const Base = require('./base');\nclass Sub extends Base { t() { this.m(); } }\nclass Deep extends Sub { m() {} }\n",
            ),
        ],
    ),
    (
        "python",
        &[
            ("base.py", "class Base:\n    def m(self): pass\n"),
            (
                "sub.py",
                "from base import Base\nclass Sub(Base):\n    def t(self): self.m()\nclass Deep(Sub):\n    def m(self): pass\n",
            ),
        ],
    ),
    (
        "ruby",
        &[
            ("base.rb", "class Base\n  def m; end\nend\n"),
            (
                "sub.rb",
                "require_relative 'base'\nclass Sub < Base\n  def t\n    self.m\n  end\nend\nclass Deep < Sub\n  def m; end\nend\n",
            ),
        ],
    ),
    (
        "php",
        &[
            ("Base.php", "<?php\nclass Base { function m() {} }\n"),
            (
                "Sub.php",
                "<?php\nclass Sub extends Base { function t() { $this->m(); } }\nclass Deep extends Sub { function m() {} }\n",
            ),
        ],
    ),
    (
        "java",
        &[
            ("Base.java", "package p;\nclass Base { void m() {} }\n"),
            (
                "Sub.java",
                "package p;\nclass Sub extends Base { void t() { m(); } }\nclass Deep extends Sub { void m() {} }\n",
            ),
        ],
    ),
    (
        "csharp",
        &[
            ("Base.cs", "class Base { public virtual void m() {} }\n"),
            (
                "Sub.cs",
                "class Sub : Base { void t() { m(); } }\nclass Deep : Sub { public override void m() {} }\n",
            ),
        ],
    ),
    (
        "kotlin",
        &[
            (
                "Base.kt",
                "package p\nopen class Base { open fun m() {} }\n",
            ),
            (
                "Sub.kt",
                "package p\nopen class Sub : Base() { fun t() { m() } }\nclass Deep : Sub() { override fun m() {} }\n",
            ),
        ],
    ),
    (
        "scala",
        &[
            (
                "Base.scala",
                "package p\nclass Base { def m(): Unit = {} }\n",
            ),
            (
                "Sub.scala",
                "package p\nclass Sub extends Base { def t(): Unit = { m() } }\nclass Deep extends Sub { override def m(): Unit = {} }\n",
            ),
        ],
    ),
    (
        "groovy",
        &[
            ("Base.groovy", "class Base { def m() {} }\n"),
            (
                "Sub.groovy",
                "class Sub extends Base { def t() { m() } }\nclass Deep extends Sub { def m() {} }\n",
            ),
        ],
    ),
    (
        "swift",
        &[
            ("Base.swift", "class Base { func m() {} }\n"),
            (
                "Sub.swift",
                "class Sub: Base { func t() { m() } }\nclass Deep: Sub { override func m() {} }\n",
            ),
        ],
    ),
    (
        "dart",
        &[
            ("base.dart", "class Base { void m() {} }\n"),
            (
                "sub.dart",
                "import 'base.dart';\nclass Sub extends Base { void t() { m(); } }\nclass Deep extends Sub { void m() {} }\n",
            ),
        ],
    ),
];

#[test]
fn an_inherited_member_overridden_below_runs_either_body() {
    let want: BTreeSet<String> = ["Sub.t -> Base.m medium", "Sub.t -> Deep.m medium"]
        .map(String::from)
        .into();
    for (lang, files) in CASES {
        // Kotlin's `: Base()` calls a constructor, which is no `m`.
        let mut got = edges(files);
        got.retain(|e| e.contains(".m "));
        assert_eq!(got, want, "{lang}");
    }
}

/// C#: a member that is not `virtual` is hidden by `new`, not overridden.
#[test]
fn a_hiding_member_below_is_no_target() {
    let got = edges(&[
        ("Base.cs", "class Base { public void m() {} }\n"),
        (
            "Sub.cs",
            "class Sub : Base { void t() { m(); } }\nclass Deep : Sub { public new void m() {} }\n",
        ),
    ]);
    assert_eq!(got, BTreeSet::from(["Sub.t -> Base.m medium".to_string()]));
}

/// A base outside the tree may hold a body no edge can show, so the one
/// override in sight is not certain; an abstract base holds none.
#[test]
fn an_override_is_kept_when_no_inherited_body_is_in_the_tree() {
    let sub = "abstract class Sub extends Base { void t() { m(); } }\n\
               class Deep extends Sub { void m() {} }\n";
    let outside = format!("package p;\nimport ext.Base;\n{sub}");
    let got = edges(&[("Sub.java", &outside)]);
    assert_eq!(got, BTreeSet::from(["Sub.t -> Deep.m medium".to_string()]));
    let inside = format!("package p;\n{sub}");
    let got = edges(&[
        (
            "Base.java",
            "package p;\nabstract class Base { abstract void m(); }\n",
        ),
        ("Sub.java", &inside),
    ]);
    assert_eq!(got, BTreeSet::from(["Sub.t -> Deep.m high".to_string()]));
}

/// A factory in the base constructs the derived class: no dispatch.
#[test]
fn constructing_a_derived_class_stays_certain() {
    let got = edges(&[(
        "Sub.java",
        "package p;\nimport ext.Base;\n\
         abstract class Sub extends Base { static Sub of() { return new Deep(1); } }\n\
         class Deep extends Sub { Deep(int n) {} }\n",
    )]);
    assert_eq!(
        got,
        BTreeSet::from(["Sub.of -> Deep.Deep high".to_string()])
    );
}
