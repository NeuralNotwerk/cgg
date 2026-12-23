//! C-family names end to end: what a lambda's parameter or a block's local
//! is typed as, receivers of types the tree does not declare, function
//! names in value position, macros with several definitions, and prototypes
//! several files define.

use assert_cmd::cargo::cargo_bin_cmd;
use serde_json::Value;
use tempfile::TempDir;

/// `caller:line -> callee confidence cause`, sorted, each once.
fn edges(files: &[(&str, &str)]) -> Vec<String> {
    let dir = TempDir::new().unwrap();
    for (name, src) in files {
        let path = dir.path().join(name);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, src).unwrap();
    }
    let out = cargo_bin_cmd!("cgg")
        .args(["-t", "json", "--reference-edges"])
        .arg(dir.path())
        .output()
        .unwrap();
    assert!(out.status.success(), "{out:?}");
    let g: Value = serde_json::from_slice(&out.stdout).unwrap();
    let qn = |id: &Value| {
        g["callables"][id.as_str().unwrap()]["qualified_name"]
            .as_str()
            .unwrap()
            .to_string()
    };
    let mut v: Vec<String> = g["edges"]
        .as_array()
        .unwrap()
        .iter()
        .map(|e| {
            format!(
                "{}:{} -> {} {} {}",
                qn(&e["src"]),
                e["site_line"],
                qn(&e["dst"]),
                e["confidence"].as_str().unwrap(),
                e["uncertain"].as_str().unwrap_or("")
            )
            .trim_end()
            .to_string()
        })
        .collect();
    v.sort();
    v.dedup();
    v
}

const TWO: &str = "struct A { void m(){} };\nstruct Z { void m(){} };\n";

#[test]
fn a_lambda_parameter_has_its_declared_type() {
    let src = format!(
        "{TWO}{}",
        r#"
void value() { auto f = [](A x) { x.m(); }; }
void refs() { auto f = [](const A& x, A* p) { x.m(); p->m(); }; }
void smart() { auto f = [](std::unique_ptr<A> x) { x->m(); }; }
void shadow(Z x) { auto f = [](A x) { x.m(); }; }
void after(Z x) {
  auto f = [](A x) {};
  x.m();
}
struct M { Z x; void run() { auto f = [](A x) { x.m(); }; } };
"#
    );
    assert_eq!(
        edges(&[("a.cpp", &src)]),
        [
            "M::run:12 -> A::m high",
            "after:10 -> Z::m high",
            "refs:5 -> A::m high",
            "shadow:7 -> A::m high",
            "smart:6 -> A::m high",
            "value:4 -> A::m high",
        ]
    );
}

/// A binding of no known type is never the outer one's: the type every
/// other `x` of the file has is a guess.
#[test]
fn an_untyped_binding_hides_the_typed_one_around_it() {
    let src = format!(
        "{TWO}{}",
        "void f(Z x) { auto g = [](auto x) { x.m(); }; }\n\
         void h(Z y) { for (auto& y : ys) { y.m(); } }\n"
    );
    for e in edges(&[("a.cpp", &src)]) {
        assert!(!e.contains("high"), "{e}");
    }
}

#[test]
fn a_block_local_is_typed_over_its_block() {
    let src = format!(
        "{TWO}{}",
        r#"
void sib() {
  { A a; a.m(); }
  { Z a;
    a.m(); }
}
void inner(Z a) {
  { A a; a.m(); }
  a.m();
}
void loops(Z a) {
  for (const A& a : as) a.m();
  if (A* a = get()) a->m();
  try { } catch (const A& a) { a.m(); }
  a.m();
}
"#
    );
    assert_eq!(
        edges(&[("a.cpp", &src)]),
        [
            "inner:10 -> A::m high",
            "inner:11 -> Z::m high",
            "loops:14 -> A::m high",
            "loops:15 -> A::m high",
            "loops:16 -> A::m high",
            "loops:17 -> Z::m high",
            "sib:5 -> A::m high",
            "sib:7 -> Z::m high",
        ]
    );
}

#[test]
fn a_receiver_of_an_outside_type_names_no_member_here() {
    let src = r#"
struct Mine { void frob(){} };
class Fwd;
struct F { QString s; void go() { s.frob(); } };
void local() { QString s; s.frob(); }
void param(QByteArray& b) { b.frob(); }
void fwd(Fwd* f) { f->frob(); }
template <class T> void tp(T t) { t.frob(); }
void in_tree(Mine m) { m.frob(); }
OutPointer<Mine> made() { return OutPointer<Mine>(); }
void result() { auto p = made(); p->frob(); p.frob(); }
void other(OutPointer<QString> q) { q->frob(); }
"#;
    assert_eq!(
        edges(&[("a.cpp", src)]),
        [
            "in_tree:9 -> Mine::frob high",
            "result:11 -> Mine::frob medium guessed-type",
            "result:11 -> made high",
            "tp:8 -> Mine::frob medium guessed-type"
        ]
    );
}

/// An alias and a class of one name are told apart by scope; where either
/// may be meant the binding is a guess.
#[test]
fn an_alias_is_read_in_its_own_scope() {
    let src = r#"
namespace n { class Node { public: void go(){} }; }
class Data { public: void go(){} };
class Table { public: using Node = Data; void out(Node& x); };
void Table::out(Node& x) { x.go(); }
void plain(n::Node& x) { x.go(); }
#ifdef A
class Zone { public: void z(){} };
#else
using Zone = Data;
#endif
void zone(Zone& q) { q.z(); }
namespace o { using Data = ::Data; }
template <class I> void size(I i) { using Data = typename I::type; }
void local() { using Table = Data; Table t; t.go(); }
void other(Table& t, Data& d) { t.out(d); d.go(); }
"#;
    assert_eq!(
        edges(&[("a.cpp", src)]),
        [
            "Table::out:5 -> Data::go high",
            "local:15 -> Data::go high",
            "other:16 -> Data::go high",
            "other:16 -> Table::out high",
            "plain:6 -> n::Node::go high",
            "zone:12 -> Zone::z medium guessed-type",
        ]
    );
}

#[test]
fn c_values_that_are_no_function_record_nothing() {
    let e = edges(&[
        ("r.h", "enum cmd { run, stop };\n#define LIMIT 4\n"),
        (
            "b.c",
            "void stop(void) {}\nvoid LIMIT(void) {}\nvoid arg(void) {}\n",
        ),
        (
            "a.c",
            "#include \"r.h\"\n\
             void f(void) { c.command = stop; use(LIMIT); }\n\
             int g(void *fn, void *arg) { return pthread_create(&t, 0, fn, arg); }\n",
        ),
    ]);
    assert!(e.is_empty(), "{e:?}");
}

#[test]
fn c_values_behind_a_cast_or_a_macro_are_references() {
    let src = "void one(void) {}\nvoid two(void) {}\nvoid cap(void) {}\n\
               static const struct ent tab[] = { {\"one\", (DL_FUNC) &one, 0} };\n\
               void f(int bits) { cb = (DL_FUNC) &two; RUN_TEST(cap); }\n\
               void bits(void) {}\n\
               int g(int bits) { return (mask) & bits; }\n";
    let e = edges(&[("a.c", src)]);
    assert!(e.contains(&"f:5 -> two high".to_string()), "{e:?}");
    assert!(
        e.contains(&"f:5 -> cap medium preprocessor".to_string()),
        "{e:?}"
    );
    assert!(!e.iter().any(|x| x.contains("-> bits")), "{e:?}");
}

/// A bare C++ name is a function that is no member, or a static member of a
/// class around it.
#[test]
fn a_bare_cpp_value_never_names_an_instance_member() {
    let src = r#"
struct Close { Close(){} };
struct El {
  void url(){}
  static void cb(int){}
  void use() { pass(cb); pass(&El::url); pass(url); }
};
struct Sub : El { void use2() { pass(cb); } };
void freecb(int){}
void go() { pass(url); pass(Close); pass(cb); pass(freecb); }
void sh(int freecb) { pass(freecb); }
"#;
    assert_eq!(
        edges(&[("a.cpp", src)]),
        [
            "El::use:6 -> El::cb high",
            "El::use:6 -> El::url high",
            "Sub::use2:8 -> El::cb high",
            "go:10 -> freecb high",
        ]
    );
}

#[test]
fn objc_message_arguments_and_property_selectors() {
    let src = "static void c_cb(void *x) {}\nvoid other(void) {}\n\
@interface P : NSObject\n@property (strong) id window;\n@end\n\
@implementation P\n\
- (void)go { [self set:c_cb]; [self add:&other with:3]; }\n\
- (void)sel { [x perform:@selector(window)]; [x perform:@selector(go)]; }\n\
@end\n\
@implementation Q\n- (id)window { return nil; }\n@end\n";
    let e = edges(&[("a.m", src)]);
    assert!(e.contains(&"P::go:7 -> c_cb high".to_string()), "{e:?}");
    assert!(e.contains(&"P::go:7 -> other high".to_string()), "{e:?}");
    assert!(e.iter().any(|x| x.contains("-> P::go")), "{e:?}");
    assert!(!e.iter().any(|x| x.contains("Q::window")), "{e:?}");
}

/// Every branch's macro and what each expands to, none of them certain,
/// in the defining file, behind a quoted include and under an include root.
#[test]
fn a_macro_of_several_branches_reaches_each() {
    let header = "#ifdef Z\n#define TW() t1()\n#else\n#define TW() t2()\n#endif\n\
                  #define ONE() t1()\n";
    let e = edges(&[
        ("inc/lib/d.h", header),
        (
            "src/u.c",
            "#include <lib/d.h>\nvoid t1(void) {}\nvoid t2(void) {}\n\
             void a(void) { TW(); }\nvoid b(void) { ONE(); }\n",
        ),
    ]);
    assert_eq!(
        e,
        [
            "a:4 -> TW medium preprocessor",
            "a:4 -> t1 medium preprocessor",
            "a:4 -> t2 medium preprocessor",
            "b:5 -> ONE high",
            "b:5 -> t1 medium preprocessor",
        ]
    );
}

/// A conditional rename behind an include root does not hide the call.
#[test]
fn a_rename_behind_an_include_root_hides_no_body_call() {
    let e = edges(&[
        (
            "z/lib.h",
            "#ifdef P\n#define fin z_fin\n#endif\nint fin(int);\n",
        ),
        (
            "z/fin.c",
            "#include \"lib.h\"\nint fin(int n) { return n; }\n",
        ),
        (
            "ex/a.c",
            "#include \"lib.h\"\n#define BYE(n) do { fin(n); } while (0)\n\
             void f(void) { BYE(1); }\n",
        ),
    ]);
    assert!(
        e.contains(&"f:3 -> fin medium preprocessor".to_string()),
        "{e:?}"
    );
}

/// `unlikely(f(x))` in a macro's body still calls `f`; a macro that drops
/// its argument does not.
#[test]
fn a_call_a_transparent_macro_wraps_in_a_body_is_made() {
    let src = "#ifdef G\n#define unlikely(x) __builtin_expect(!!(x), 0)\n#else\n\
               #define unlikely(x) !!(x)\n#endif\n#define DROP(x) 0\n\
               int valid(int n) { return n; }\nint gone(int n) { return n; }\n\
               #define GET(n) { if (unlikely(!valid(n))) return 1; DROP(gone(n)); }\n\
               int f(int n) { GET(n); return 0; }\n";
    let e = edges(&[("a.c", src)]);
    assert!(
        e.contains(&"f:10 -> valid medium preprocessor".to_string()),
        "{e:?}"
    );
    assert!(!e.iter().any(|x| x.contains("gone")), "{e:?}");
}

#[test]
fn a_function_of_several_branches_is_not_certain_across_files() {
    let e = edges(&[
        ("d.h", "int fn(void);\n"),
        (
            "d.c",
            "#include \"d.h\"\n#ifdef Z\nint fn(void) { return 1; }\n#else\n\
             int fn(void) { return 2; }\n#endif\n",
        ),
        ("u.c", "#include \"d.h\"\nvoid a(void) { fn(); }\n"),
    ]);
    assert_eq!(e, ["a:2 -> fn medium preprocessor"]);
}

#[test]
fn an_own_prototype_with_competing_bodies_is_not_certain() {
    // (One body beside it is the program's own: `resolve.rs`,
    // `cpp_free_function_declared_in_several_programs_…`.)
    let body = "void *copy(void *d, unsigned long n) { return d; }\n";
    let user = "void *copy(void *d, unsigned long n);\nvoid u(void) { copy(0, 1); }\n";
    let e = edges(&[
        ("app/m.c", user),
        ("app/shim.c", body),
        ("app/fake.c", body),
    ]);
    assert!(
        !e.is_empty() && e.iter().all(|x| !x.contains("high")),
        "{e:?}"
    );
    // Static functions of one name in two files stay their own.
    let st = "static int s(void) { return 1; }\nint k(void) { return s(); }\n";
    assert_eq!(edges(&[("a.c", st), ("b.c", st)]), ["k:2 -> s high"]);
}
