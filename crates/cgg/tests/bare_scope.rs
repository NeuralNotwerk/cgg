//! A bare call (no receiver) binds only what the language's scope rules
//! let it name. Every `absent` row below was a `high` edge before 0.18.2:
//! a member of an unrelated type or module of the same file (`Helper()` in
//! `Svc.Run` bound to `Other.Helper`), or the call of a name an import
//! binds to a module (`from pkg import config; config()` bound to another
//! file's `config`). The `present` rows are what the same scope rules do
//! reach — the calling type, its enclosing types, its bases, an import —
//! and must keep their confidence.

use assert_cmd::Command;
use std::fs;
use std::path::Path;
use tempfile::TempDir;

fn write(dir: &Path, name: &str, body: &str) {
    let p = dir.join(name);
    fs::create_dir_all(p.parent().unwrap()).unwrap();
    fs::write(p, body).unwrap();
}

/// Every edge of the run as `(caller, callee, confidence)`.
fn edges(dir: &Path) -> Vec<(String, String, String)> {
    let out = Command::cargo_bin("cgg")
        .unwrap()
        .arg(dir)
        .args(["-t", "json", "-q", "--no-entry-nodes"])
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "cgg failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let g: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    let qn = |id: &serde_json::Value| {
        g["callables"][id.as_str().unwrap()]["qualified_name"]
            .as_str()
            .unwrap()
            .to_string()
    };
    g["edges"]
        .as_array()
        .unwrap()
        .iter()
        .map(|e| {
            (
                qn(&e["src"]),
                qn(&e["dst"]),
                e["confidence"].as_str().unwrap().to_string(),
            )
        })
        .collect()
}

struct Case {
    lang: &'static str,
    files: &'static [(&'static str, &'static str)],
    /// `(caller, callee)`: no edge at all.
    absent: &'static [(&'static str, &'static str)],
    /// `(caller, callee, confidence)`: exactly this edge.
    present: &'static [(&'static str, &'static str, &'static str)],
}

const CASES: &[Case] = &[
    // ---- a member of an unrelated type of the same file ----------------
    Case {
        lang: "csharp",
        files: &[(
            "A.cs",
            "using static Demo.Util;
namespace Demo {
  public static class Util { public static void Stat() {} }
  public class Other { public void Helper() {} }
  public class Base { public void Inh() {} }
  public class Svc : Base {
    void Own() {}
    void Run() { Helper(); Own(); Inh(); Stat(); }
    class Inner { void Go() { Static(); } }
    static void Static() {}
  }
}
",
        )],
        absent: &[("Demo.Svc.Run", "Demo.Other.Helper")],
        present: &[
            ("Demo.Svc.Run", "Demo.Svc.Own", "high"),
            ("Demo.Svc.Run", "Demo.Base.Inh", "high"),
            ("Demo.Svc.Run", "Demo.Util.Stat", "high"),
            ("Demo.Svc.Inner.Go", "Demo.Svc.Static", "high"),
        ],
    },
    Case {
        lang: "swift",
        files: &[(
            "a.swift",
            "import Foundation
protocol P {}
extension P { func pdef() {} }
class Other { func helper() {} }
class Base { func inh() {} }
class Svc: Base, P {
  func own() {}
  func run() { helper(); own(); inh(); pdef(); ext(); free() }
  struct Inner { func go() { helper2() } }
  static func helper2() {}
}
extension Svc { func ext() {} }
func free() {}
",
        )],
        absent: &[("Svc.run", "Other.helper")],
        present: &[
            ("Svc.run", "Svc.own", "high"),
            ("Svc.run", "Base.inh", "high"),
            ("Svc.run", "P.pdef", "high"),
            ("Svc.run", "Svc.ext", "high"),
            ("Svc.run", "free", "high"),
            ("Svc.Inner.go", "Svc.helper2", "high"),
        ],
    },
    Case {
        lang: "cpp",
        files: &[(
            "a.cpp",
            "#include <vector>
namespace ns { void free() {} }
struct Y { friend void hidden(Y&) {} };
void k() { Y y; hidden(y); }
class Other { public: void helper() {} };
class Base { public: void inh() {} };
class Svc : public Base {
 public:
  void own() {}
  void run() { helper(); own(); inh(); ns::free(); }
  struct Inner { void go() { stat(); } };
  static void stat() {}
};
",
        )],
        // C++ keeps it as a guess: namespace functions are recorded like
        // members and argument-dependent lookup reaches what no enclosing
        // scope names.
        absent: &[],
        present: &[
            ("Svc::run", "Other::helper", "medium"),
            ("Svc::run", "Svc::own", "high"),
            ("Svc::run", "Base::inh", "high"),
            ("Svc::run", "ns::free", "high"),
            ("Svc::Inner::go", "Svc::stat", "high"),
            // A friend defined in its class is found by argument-dependent
            // lookup.
            ("k", "Y::hidden", "high"),
        ],
    },
    Case {
        lang: "swift",
        files: &[
            (
                "Other.swift",
                "import Foundation\nclass Other { func helper() {} }\n",
            ),
            (
                "Svc.swift",
                "import Foundation\nclass Svc { func run() { helper() } }\n",
            ),
        ],
        absent: &[("Svc.run", "Other.helper")],
        present: &[],
    },
    Case {
        lang: "swift",
        files: &[
            (
                "Base.swift",
                "import Foundation\nclass Base { func inh() {} }\n",
            ),
            (
                "Svc.swift",
                "import Foundation\nclass Svc: Base { func run() { inh() } }\n",
            ),
        ],
        absent: &[],
        present: &[("Svc.run", "Base.inh", "medium")],
    },
    // A lambda with receiver (Kotlin) or a closure delegate (Groovy) can
    // supply the receiver: the member is kept, never `high`.
    Case {
        lang: "python",
        files: &[
            ("tracecat/__init__.py", ""),
            ("tracecat/config.py", "X = 1\n"),
            ("tests/test_other.py", "def config():\n    return 1\n"),
            (
                "app/main.py",
                "from tracecat import config\n\n\ndef f():\n    return config()\n",
            ),
        ],
        absent: &[("main.f", "test_other.config")],
        present: &[],
    },
    // The package declares no `config` at all: the import vouches for
    // nothing found under the name elsewhere.
    Case {
        lang: "python",
        files: &[
            ("tracecat/__init__.py", ""),
            ("tests/test_other.py", "def config():\n    return 1\n"),
            (
                "app/main.py",
                "from tracecat import config\n\n\ndef f():\n    return config()\n",
            ),
        ],
        absent: &[],
        present: &[("main.f", "test_other.config", "medium")],
    },
    // A package that re-binds the name to its function still calls it.
    Case {
        lang: "python",
        files: &[
            ("tracecat/__init__.py", "from .config import config\n"),
            ("tracecat/config.py", "def config():\n    return 1\n"),
            ("tests/test_other.py", "def config():\n    return 1\n"),
            (
                "app/main.py",
                "from tracecat import config\n\n\ndef f():\n    return config()\n",
            ),
        ],
        absent: &[("main.f", "test_other.config")],
        present: &[("main.f", "tracecat.config.config", "high")],
    },
];

#[test]
fn bare_calls_bind_only_what_scope_reaches() {
    let mut failures = Vec::new();
    for (i, case) in CASES.iter().enumerate() {
        let tmp = TempDir::new().unwrap();
        for (name, body) in case.files {
            write(tmp.path(), name, body);
        }
        let got = edges(tmp.path());
        for (src, dst) in case.absent {
            if let Some(e) = got.iter().find(|(s, d, _)| s == src && d == dst) {
                failures.push(format!("[{i} {}] unexpected edge {e:?}", case.lang));
            }
        }
        for (src, dst, conf) in case.present {
            if !got
                .iter()
                .any(|(s, d, c)| s == src && d == dst && c == conf)
            {
                failures.push(format!(
                    "[{i} {}] missing {src} -> {dst} ({conf}); got {got:?}",
                    case.lang
                ));
            }
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}
