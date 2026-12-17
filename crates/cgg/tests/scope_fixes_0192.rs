//! Wrong and missing edges fixed in the 0.19.2 round, across the JVM,
//! native and scripting languages. Each test pins the edge that is now
//! produced and the one that is not.

use assert_cmd::Command;
use std::fs;
use std::path::Path;
use tempfile::TempDir;

fn write(dir: &Path, name: &str, body: &str) {
    let p = dir.join(name);
    fs::create_dir_all(p.parent().unwrap()).unwrap();
    fs::write(p, body).unwrap();
}

/// One edge: caller qn, caller file, callee qn, callee file (both paths
/// relative to the tree), confidence.
#[derive(Debug)]
struct E {
    src: String,
    dst: String,
    dst_file: String,
    dst_line: u64,
    confidence: String,
}

fn edges(dir: &Path, extra: &[&str]) -> Vec<E> {
    let out = Command::cargo_bin("cgg")
        .unwrap()
        .arg(dir)
        .args(["-t", "json", "-q", "--no-entry-nodes"])
        .args(extra)
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "cgg failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let g: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    let c = |id: &serde_json::Value| g["callables"][id.as_str().unwrap()].clone();
    g["edges"]
        .as_array()
        .unwrap()
        .iter()
        .map(|e| {
            let s = c(&e["src"]);
            let d = c(&e["dst"]);
            let file = g["files"][d["file"].as_str().unwrap()]["path"]
                .as_str()
                .unwrap()
                .to_string();
            let rel = Path::new(&file)
                .strip_prefix(dir)
                .map(|p| p.to_string_lossy().replace('\\', "/"))
                .unwrap_or(file);
            E {
                src: s["qualified_name"].as_str().unwrap().to_string(),
                dst: d["qualified_name"].as_str().unwrap().to_string(),
                dst_file: rel,
                dst_line: d["start_line"].as_u64().unwrap_or(0),
                confidence: e["confidence"].as_str().unwrap().to_string(),
            }
        })
        .collect()
}

fn find<'e>(edges: &'e [E], src: &str, dst: &str) -> Vec<&'e E> {
    edges
        .iter()
        .filter(|e| e.src == src && e.dst == dst)
        .collect()
}

// A C macro `#undef`d and defined again: each invocation expands the
// definition written last before it, never both.
#[test]
fn a_redefined_c_macro_binds_the_definition_in_effect() {
    let tmp = TempDir::new().unwrap();
    write(
        tmp.path(),
        "a.c",
        "static int one(void) { return 1; }
static int two(void) { return 2; }
#define PICK() one()
int first(void) { return PICK(); }
#undef PICK
#define PICK() two()
int second(void) { return PICK(); }
",
    );
    let e = edges(tmp.path(), &[]);
    let first: Vec<u64> = find(&e, "first", "PICK")
        .iter()
        .map(|e| e.dst_line)
        .collect();
    let second: Vec<u64> = find(&e, "second", "PICK")
        .iter()
        .map(|e| e.dst_line)
        .collect();
    assert_eq!(first, vec![3], "{e:?}");
    assert_eq!(second, vec![6], "{e:?}");
    // The expansion's own call follows the same definition.
    assert!(!find(&e, "first", "one").is_empty(), "{e:?}");
    assert!(find(&e, "first", "two").is_empty(), "{e:?}");
}

// A definition inside a preprocessor branch is a configuration
// alternative, not a redefinition: both stay bound (unchanged).
#[test]
fn macro_alternatives_in_branches_are_not_narrowed() {
    let tmp = TempDir::new().unwrap();
    write(
        tmp.path(),
        "a.c",
        "#ifdef FAST
#define PICK() 1
#else
#define PICK() 2
#endif
int use(void) { return PICK(); }
",
    );
    let e = edges(tmp.path(), &[]);
    assert_eq!(find(&e, "use", "PICK").len(), 2, "{e:?}");
}

// `const f = @import("x.zig").f;` then `f()`: the `f` of `x.zig`, never a
// same-named function of another file.
#[test]
fn a_zig_import_member_alias_binds_its_one_declaration() {
    let tmp = TempDir::new().unwrap();
    write(tmp.path(), "x.zig", "pub fn f() void {}\n");
    write(tmp.path(), "y.zig", "pub fn f() void {}\n");
    write(
        tmp.path(),
        "main.zig",
        "const f = @import(\"x.zig\").f;\npub fn main() void {\n    f();\n}\n",
    );
    let e = edges(tmp.path(), &[]);
    let got: Vec<(&str, &str)> = find(&e, "main", "f")
        .iter()
        .map(|e| (e.dst_file.as_str(), e.confidence.as_str()))
        .collect();
    assert_eq!(got, vec![("x.zig", "high")], "{e:?}");
}

// Two modules imported under one alias both answer `U.name`.
#[test]
fn a_haskell_alias_names_every_module_imported_under_it() {
    let tmp = TempDir::new().unwrap();
    write(
        tmp.path(),
        "A.hs",
        "module A where\nimport qualified B as U\nimport qualified C as U\nmain = U.f 1 >> U.g 2 >> U.h 3\n",
    );
    write(tmp.path(), "B.hs", "module B where\nf x = x\nh x = x\n");
    write(tmp.path(), "C.hs", "module C where\ng x = x\nh x = x\n");
    write(tmp.path(), "D.hs", "module D where\nf x = x\n");
    let e = edges(tmp.path(), &[]);
    assert_eq!(find(&e, "A.main", "B.f").len(), 1, "{e:?}");
    assert_eq!(find(&e, "A.main", "C.g").len(), 1, "{e:?}");
    assert!(find(&e, "A.main", "D.f").is_empty(), "{e:?}");
    // Both modules under `U` declare `h`: each a candidate, neither
    // certain.
    for m in ["B.h", "C.h"] {
        let got: Vec<&str> = find(&e, "A.main", m)
            .iter()
            .map(|e| e.confidence.as_str())
            .collect();
        assert_eq!(got, vec!["medium"], "{m}: {e:?}");
    }
}

// `import X.T (k)` names its module `X.T` only: its last segment is no
// alias competing with a later `import qualified Y.T as T`.
#[test]
fn an_unaliased_haskell_import_is_no_alias() {
    let tmp = TempDir::new().unwrap();
    write(
        tmp.path(),
        "A.hs",
        "module A where\nimport X.T (k)\nimport qualified Y.T as T\nmain = T.append 1\n",
    );
    write(
        tmp.path(),
        "X/T.hs",
        "module X.T where\nk = 1\nappend x = x\n",
    );
    write(tmp.path(), "Y/T.hs", "module Y.T where\nappend x = x\n");
    let e = edges(tmp.path(), &[]);
    let y: Vec<&str> = find(&e, "A.main", "Y.T.append")
        .iter()
        .map(|e| e.confidence.as_str())
        .collect();
    assert_eq!(y, vec!["high"], "{e:?}");
    assert!(find(&e, "A.main", "X.T.append").is_empty(), "{e:?}");
}

// `-import(b, [g/1])`: a bare `g(…)` is `b:g`, certainly, and never a
// same-named function of another module.
#[test]
fn an_erlang_import_list_binds_its_functions() {
    let tmp = TempDir::new().unwrap();
    write(
        tmp.path(),
        "a.erl",
        "-module(a).\n-import(b, [g/1]).\n-export([f/0]).\nf() -> g(1).\n",
    );
    write(
        tmp.path(),
        "b.erl",
        "-module(b).\n-export([g/1]).\ng(X) -> X.\n",
    );
    write(
        tmp.path(),
        "c.erl",
        "-module(c).\n-export([g/1]).\ng(X) -> X.\n",
    );
    let e = edges(tmp.path(), &[]);
    let b: Vec<&str> = find(&e, "a:f", "b:g")
        .iter()
        .map(|e| e.confidence.as_str())
        .collect();
    assert_eq!(b, vec!["high"], "{e:?}");
    assert!(find(&e, "a:f", "c:g").is_empty(), "{e:?}");
}

// A Scala self-type (`this: Logging =>`) declared in one file brings the
// members of a trait declared in another; a companion object's members
// are not in the class's bare scope (nor the class's in the object's).
#[test]
fn scala_self_types_cross_files_and_companions_stay_apart() {
    let tmp = TempDir::new().unwrap();
    write(
        tmp.path(),
        "A.scala",
        "package p\ntrait Logging { def log(s: String): Unit = () }\n",
    );
    write(
        tmp.path(),
        "B.scala",
        "package p
class Service { this: Logging =>
  def run(): Unit = log(\"x\")
}
class Circle(r: Double) { def area(): Double = unit() * r }
object Circle { def unit(): Double = 3.14 }
class Imported(r: Double) {
  import Circle._
  def area(): Double = unit() * r
}
trait Reflect { def cleanUp(): Unit = () }
object Reflect extends Reflect { def run(): Unit = cleanUp() }
case class Conf(port: Int = 80)
object Conf { def createWithDefaults(): Conf = apply() }
",
    );
    let e = edges(tmp.path(), &[]);
    assert_eq!(find(&e, "Service::run", "Logging::log").len(), 1, "{e:?}");
    assert_eq!(
        find(&e, "Reflect::run", "Reflect::cleanUp").len(),
        1,
        "{e:?}"
    );
    assert!(find(&e, "Circle::area", "Circle::unit").is_empty(), "{e:?}");
    assert!(
        !find(&e, "Imported::area", "Circle::unit").is_empty(),
        "{e:?}"
    );
    // A case class's synthesized `apply` is its companion object's own.
    assert!(
        !find(&e, "Conf::createWithDefaults", "Conf::apply").is_empty(),
        "{e:?}"
    );
}

// A bare call written in a macro's `quote` runs in the module the macro
// expands into: it keeps a guess at another module's function rather
// than being refused by the defining module's scope (the by-name step
// runs only in a file with some import, `require Logger` here).
#[test]
fn elixir_calls_in_a_quote_are_not_judged_by_the_defining_module() {
    let tmp = TempDir::new().unwrap();
    write(
        tmp.path(),
        "macros.ex",
        "defmodule MyMacros do
  require Logger
  defmacro __using__(_opts) do
    quote do
      def run, do: helper()
    end
  end
  def outside, do: helper()
end
",
    );
    write(
        tmp.path(),
        "user.ex",
        "defmodule User do\n  use MyMacros\n  def helper, do: :ok\nend\n",
    );
    let e = edges(tmp.path(), &[]);
    let quoted: Vec<&str> = find(&e, "MyMacros::run", "User::helper")
        .iter()
        .map(|e| e.confidence.as_str())
        .collect();
    assert_eq!(quoted, vec!["medium"], "{e:?}");
    assert!(
        find(&e, "MyMacros::outside", "User::helper").is_empty(),
        "{e:?}"
    );
}

// A CMake function is global once defined: a subdirectory calls the
// helper its parent `include()`d.
#[test]
fn cmake_functions_are_callable_from_any_file() {
    let tmp = TempDir::new().unwrap();
    write(
        tmp.path(),
        "CMakeLists.txt",
        "include(cmake/helpers.cmake)\nadd_subdirectory(sub)\n",
    );
    write(
        tmp.path(),
        "cmake/helpers.cmake",
        "function(my_helper)\n  message(STATUS \"hi\")\nendfunction()\n",
    );
    write(
        tmp.path(),
        "sub/CMakeLists.txt",
        "function(sub_fn)\n  my_helper()\nendfunction()\nsub_fn()\n",
    );
    let e = edges(tmp.path(), &[]);
    let got: Vec<&str> = find(&e, "sub_fn", "my_helper")
        .iter()
        .map(|e| e.confidence.as_str())
        .collect();
    assert_eq!(got, vec!["medium"], "{e:?}");
}

// `import ./helpers.nix` is that file; `import ./helpers` the directory's
// `default.nix`. Both exist, and each call reaches only its own.
#[test]
fn a_nix_path_import_names_one_file() {
    for (import, want) in [
        ("./helpers.nix", "helpers.nix"),
        ("./helpers", "helpers/default.nix"),
    ] {
        let tmp = TempDir::new().unwrap();
        write(tmp.path(), "helpers.nix", "{ double = x: x * 2; }\n");
        write(
            tmp.path(),
            "helpers/default.nix",
            "{ double = x: x + x; }\n",
        );
        write(
            tmp.path(),
            "main.nix",
            &format!("let helpers = import {import}; in {{ y = helpers.double 3; }}\n"),
        );
        let e = edges(tmp.path(), &["--module-scope-calls"]);
        let got: Vec<&str> = e
            .iter()
            .filter(|e| e.dst == "double")
            .map(|e| e.dst_file.as_str())
            .collect();
        assert_eq!(got, vec![want], "{import}: {e:?}");
    }
}

// A C-family field read handed to a registration call (`obj->cb`,
// `menu.find_usage`) is a function pointer at most, never the function
// of that name.
#[test]
fn c_field_reads_are_not_registrar_values() {
    let tmp = TempDir::new().unwrap();
    write(
        tmp.path(),
        "g.c",
        "typedef struct { void (*cb)(void); void (*find_usage)(void); } Obj;
static void cb(void) {}
static void find_usage(void) {}
static void on_click(void) {}
void g_signal_connect(void *o, const char *s, void *f, void *d);
#define G_CALLBACK(f) ((void*)(f))
void setup(Obj *obj, Obj menu) {
  g_signal_connect(obj, \"clicked\", G_CALLBACK(obj->cb), 0);
  g_signal_connect(obj, \"x\", G_CALLBACK(on_click), menu.find_usage);
}
",
    );
    let e = edges(tmp.path(), &["--reference-edges"]);
    assert!(!find(&e, "setup", "on_click").is_empty(), "{e:?}");
    assert!(find(&e, "setup", "cb").is_empty(), "{e:?}");
    assert!(find(&e, "setup", "find_usage").is_empty(), "{e:?}");
}

// `parent.isVisible()` inside `Gizmo.isVisible`, `parent` a `Group`
// that inherits the method: a recursive call through another object,
// found cross-file through the base chain. Cross-file used to drop every
// self-edge as a duplicate of intra-file's.
#[test]
fn a_recursive_call_through_an_inheriting_type_is_kept() {
    let tmp = TempDir::new().unwrap();
    write(
        tmp.path(),
        "p/Gizmo.java",
        "package p;
public class Gizmo {
    public Group parent;
    public boolean isVisible() {
        return parent != null && parent.isVisible();
    }
}
",
    );
    write(
        tmp.path(),
        "p/Group.java",
        "package p;\npublic class Group extends Gizmo {\n    public void add(Gizmo g) {}\n}\n",
    );
    let e = edges(tmp.path(), &[]);
    let got: Vec<&str> = find(&e, "p.Gizmo.isVisible", "p.Gizmo.isVisible")
        .iter()
        .map(|e| e.confidence.as_str())
        .collect();
    assert_eq!(got, vec!["high"], "{e:?}");
}

// `m(23)` inside `Sub.m()` calls the inherited `m(int)`, never `Sub.m`
// itself: a self-edge whose parameter list cannot take the arguments is
// no recursive call.
#[test]
fn a_call_the_callers_own_parameters_cannot_take_is_no_recursion() {
    let tmp = TempDir::new().unwrap();
    write(
        tmp.path(),
        "Test.java",
        "class Sup {
    public int m() { return 42; }
    public int m(int x) { return x + 19; }
}
class Mid extends Sup {
    public int m() { return super.m(); }
}
class Sub extends Mid {
    public int m() { return m(23); }
}
",
    );
    let e = edges(tmp.path(), &[]);
    assert!(find(&e, "Sub.m", "Sub.m").is_empty(), "{e:?}");
}
