//! C++ types, scopes and constructions end to end: what a name in lower
//! case, a call's result, a copied field or a capture is typed as, the
//! namespaces macros open, qualified lookup, and what a declaration
//! constructs.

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
        .args(["-t", "json", "--no-entry-nodes"])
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

/// A class named in lower case types a field, a local, a parameter and a
/// result; a typedef of a scalar, a name no scope here declares and `std`'s
/// types do not.
#[test]
fn a_type_named_in_lower_case_is_its_class() {
    assert_eq!(
        edges(&[(
            "a.cpp",
            r#"
namespace det { struct tracer { void on() {} void size() {} }; }
struct other { void on() {} void size() {} };
typedef unsigned count_t;
struct log {
  det::tracer t_;
  void field() { t_.on(); this->t_.on(); }
};
void local() { det::tracer t; t.on(); }
void param(const other& o) { o.on(); }
det::tracer make();
void result() { auto t = make(); t.on(); make().on(); }
void bare() { std::string s; s.size(); count_t n = 0; n.size(); }
namespace det { void inside(tracer* t) { t->on(); } }
"#
        )]),
        [
            "det::inside:14 -> det::tracer::on high",
            "local:9 -> det::tracer::on high",
            "log::field:7 -> det::tracer::on high",
            "param:10 -> other::on high",
            "result:12 -> det::tracer::on high",
            "result:12 -> make high"
        ]
    );
}

/// `p->f()` on what a call returns: the declared return type or the
/// template argument the call writes names the pointee.
#[test]
fn a_smart_pointer_from_a_call_reaches_what_it_holds() {
    assert_eq!(
        edges(&[(
            "a.cpp",
            r#"
struct A { void f() {} };
struct B { void f() {} };
template <class T> class Ptr { public: T* operator->(); };
Ptr<A> made();
template <class T, class... X> Ptr<T> build(X&&... x);
template <class U, class T> T* as(U* u);
struct F { static std::shared_ptr<B> get(); };
void declared() { auto p = made(); p->f(); }
void direct() { made()->f(); F::get()->f(); }
void argument() { auto p = build<B>(1); p->f(); }
void maker() { auto p = std::make_unique<A>(); p->f(); }
void unknown(int* x) { auto p = as<int, A>(x); p->f(); }
"#
        )]),
        [
            "argument:11 -> B::f high",
            "argument:11 -> build high",
            "declared:9 -> A::f high",
            "declared:9 -> made high",
            "direct:10 -> A::f high",
            "direct:10 -> B::f high",
            "direct:10 -> F::get high",
            "direct:10 -> made high",
            "maker:12 -> A::f high",
            "unknown:13 -> A::f medium guessed-type",
            "unknown:13 -> B::f medium guessed-type",
            "unknown:13 -> as high"
        ]
    );
}

/// `shared_ptr<NiceMock<Log>>` holds a class made from `Log`: the call
/// stays the guess by name.
#[test]
fn an_out_of_tree_wrapper_of_a_class_may_have_its_members() {
    assert_eq!(
        edges(&[(
            "a.cpp",
            r#"
struct Log { void put() {} };
void go() { auto l = std::make_shared<NiceMock<Log>>(); l->put(); }
"#
        )]),
        ["go:3 -> Log::put medium name-only"]
    );
}

/// `NodePtr` is a `NodeT*` for any `NodeT`.
#[test]
fn a_template_parameter_behind_an_alias_is_no_class() {
    assert_eq!(
        edges(&[(
            "a.cpp",
            r#"
struct N2 { void pose() {} };
struct Nh { void pose() {} };
template <class NodeT> struct Star {
  typedef NodeT* NodePtr;
  NodePtr add();
  void go() { auto g = add(); g->pose(); }
};
"#
        )]),
        [
            "Star::go:7 -> N2::pose medium guessed-type",
            "Star::go:7 -> Nh::pose medium guessed-type",
            "Star::go:7 -> Star::add high"
        ]
    );
}

/// `auto x = this->d` and `auto& x = d_` are the field.
#[test]
fn a_copy_of_a_field_has_its_type() {
    assert_eq!(
        edges(&[(
            "a.cpp",
            r#"
struct A { void f() {} };
struct B { void f() {} };
struct K {
  A* d; B e;
  void ptr() { auto x = this->d; x->f(); }
  void ref() { auto& x = e; x.f(); }
  void moved() { auto x = std::move(this->e); x.f(); }
};
"#
        )]),
        [
            "K::moved:8 -> B::f high",
            "K::ptr:6 -> A::f high",
            "K::ref:7 -> B::f high"
        ]
    );
}

/// `[n = Name(n)]` declares `n`; `[n = std::move(n)]` keeps the outer one's
/// type.
#[test]
fn a_lambda_init_capture_has_the_type_of_its_value() {
    assert_eq!(
        edges(&[(
            "a.cpp",
            r#"
struct Name { Name(int); void str() {} };
struct Other { void str() {} };
void made(int n) { auto f = [n = Name(n)] { n.str(); }; }
void moved(Name n) { auto f = [n = std::move(n)] { n.str(); }; }
void hides(Name n, Other o) { auto f = [n = o] { n.str(); }; }
"#
        )]),
        [
            "hides:6 -> Other::str high",
            "made:4 -> Name::Name high",
            "made:4 -> Name::str high",
            "moved:5 -> Name::str high"
        ]
    );
}

/// A class is written before `::`, so what `.` and `->` follow is a
/// variable, and a call of a capitalized function its result.
#[test]
fn a_capitalized_variable_is_a_value() {
    assert_eq!(
        edges(&[(
            "a.cpp",
            r#"
struct Tok { int id() { return 1; } };
struct Oth { int id() { return 2; } };
struct V {
  Tok Build(int);
  int local() { Tok D; return D.id(); }
  int result() { auto D = Build(1); return D.id(); }
  int direct() { return Build(1).id(); }
  int param(Oth& O) { return O.id(); }
  int made() { return Tok().id(); }
};
"#
        )]),
        [
            "V::direct:8 -> Tok::id high",
            "V::direct:8 -> V::Build high",
            "V::local:6 -> Tok::id high",
            "V::made:10 -> Tok::id high",
            "V::param:9 -> Oth::id high",
            "V::result:7 -> Tok::id high",
            "V::result:7 -> V::Build high"
        ]
    );
}

/// More than one level, from a local, a pointer and the class itself.
#[test]
fn a_field_chain_is_followed_to_the_end() {
    assert_eq!(
        edges(&[(
            "a.cpp",
            r#"
struct C { void c() {} };
struct Z { void c() {} };
struct B { C b; std::unique_ptr<Z> z; };
struct A { B a; B* p; };
struct R {
  A d;
  void bare() { d.a.b.c(); }
  void self() { this->d.p->b.c(); }
  void smart() { d.a.z->c(); }
};
void local() { A x; x.a.b.c(); }
void param(A* x) { x->p->b.c(); }
"#
        )]),
        [
            "R::bare:8 -> C::c high",
            "R::self:9 -> C::c high",
            "R::smart:10 -> Z::c high",
            "local:12 -> C::c high",
            "param:13 -> C::c high"
        ]
    );
}

/// What the tree's own `#define`s say of a macro written alone on a line;
/// one it does not define changes nothing.
#[test]
fn a_macro_opens_and_closes_a_namespace() {
    assert_eq!(
        edges(&[
            (
                "config.h",
                r#"#pragma once
#define LIB_BEGIN_NAMESPACE \
  namespace lib {           \
  inline namespace v1 {
#define LIB_END_NAMESPACE }  /* v1 */ }
#define LIB_NAME lib
#define LIB_OPEN(x) namespace LIB_NAME { namespace x {
#define LIB_CLOSE }}
"#
            ),
            (
                "a.h",
                r#"#pragma once
#include "config.h"
LIB_BEGIN_NAMESPACE
namespace detail {
inline int help(int x) { return x; }
}
struct S { int m() { return detail::help(2); } };
inline int pub(int x) { return detail::help(x); }
LIB_END_NAMESPACE
"#
            ),
            (
                "b.cpp",
                r#"#include "a.h"
LIB_OPEN(sub)
void in() { pub(1); }
LIB_CLOSE
UNKNOWN_BEGIN
void out() { lib::pub(1); lib::sub::in(); }
UNKNOWN_END
"#
            )
        ]),
        [
            "lib::sub::in:3 -> lib::v1::pub high",
            "lib::v1::S::m:7 -> lib::v1::detail::help high",
            "lib::v1::pub:8 -> lib::v1::detail::help high",
            "out:6 -> lib::sub::in high",
            "out:6 -> lib::v1::pub high"
        ]
    );
}

/// The grammar ends such a `#define` early.
#[test]
fn a_macro_with_crlf_line_ends_closes_its_namespace() {
    assert_eq!(
        edges(&[(
            "a.cpp",
            "#define NS_BEGIN \\\r\n  namespace lib  \\\r\n  {\r\n#define NS_END   \\\r\n  }  // lib\r\nNS_BEGIN\r\nvoid a() {}\r\nNS_END\r\nvoid b() { lib::a(); }\r\nNS_BEGIN\r\nvoid c() { a(); }\r\nNS_END\r\n"
        )]),
        ["b:9 -> lib::a high", "lib::c:11 -> lib::a high"]
    );
}

/// Which `#if` branch a build takes is not known.
#[test]
fn a_macro_that_is_empty_somewhere_opens_nothing() {
    assert_eq!(
        edges(&[(
            "a.cpp",
            r#"#ifdef NAMED
#define NS_BEGIN namespace lib {
#define NS_END }
#else
#define NS_BEGIN
#define NS_END
#endif
NS_BEGIN
void a() {}
NS_END
void b() { a(); }
"#
        )]),
        ["b:11 -> a high"]
    );
}

/// `detail::f()` in `lib::io` is `lib::detail`'s, not `other::detail`'s.
#[test]
fn a_qualified_name_is_looked_up_from_the_scopes_around() {
    assert_eq!(
        edges(&[
            (
                "d.h",
                r#"#pragma once
namespace lib { namespace detail { inline void f(int) {} } }
namespace other { namespace detail { inline void f(int) {} } }
"#
            ),
            (
                "a.cpp",
                r#"#include "d.h"
namespace lib { namespace io { void go() { detail::f(1); } } }
namespace other { void go() { detail::f(1); } }
"#
            )
        ]),
        [
            "lib::io::go:2 -> lib::detail::f high",
            "other::go:3 -> other::detail::f high"
        ]
    );
}

/// Beside `T x;`: `T x[2];`, `while (T x{1})`, `T x = {1};`, and the base's
/// constructor a `using Base::Base;` inherits.
#[test]
fn arrays_conditions_and_braces_construct() {
    assert_eq!(
        edges(&[(
            "a.cpp",
            r#"
class A { public: A() {} A(int) {} explicit operator bool() const; };
class In { public: In(int, int) {} };
class Der : public In { public: using In::In; };
void array() { A x[3]; A* p[3]; }
void loop() { while (A y{1}) {} }
void cond() { if (A y{1}) {} }
void braces() { A x = {4}; }
void inherited() { Der d(1, 2); }
"#
        )]),
        [
            "array:5 -> A::A high",
            "braces:8 -> A::A high",
            "cond:7 -> A::A high",
            "inherited:9 -> In::In high",
            "loop:6 -> A::A high"
        ]
    );
}

/// `TEST_F(Fx, One)` is a member of a class derived from `Fx`. A member of
/// another class stays a guess, and a free function is found as anywhere.
#[test]
fn a_function_a_macro_makes_reaches_its_fixture_only() {
    assert_eq!(
        edges(&[(
            "a.cpp",
            r#"
class Fx : public ::testing::Test { protected: void help() {} };
class Zz { public: void lone() {} void both() {} };
void both() {}
TEST_F(Fx, One) { help(); lone(); both(); }
TEST(Suite, Two) { lone(); both(); }
template <class T> class Gen : public ::testing::Test { protected: void run() {} };
using GenInt = Gen<int>;
TEST_F(GenInt, Three) { run(); }
"#
        )]),
        [
            "TEST:6 -> Zz::lone medium out-of-scope",
            "TEST:6 -> both high",
            "TEST_F:5 -> Fx::help high",
            "TEST_F:5 -> Zz::lone medium out-of-scope",
            "TEST_F:5 -> both high",
            "TEST_F:9 -> Gen::run high"
        ]
    );
}

/// Through a namespace alias it is the class it names; a template parameter
/// is no certain class.
#[test]
fn a_base_is_read_where_it_is_written() {
    assert_eq!(
        edges(&[(
            "a.cpp",
            r#"
namespace real { struct Core { void cm() {} }; }
namespace al = real;
struct D1 : al::Core { void t() { cm(); } };
template <class Core> struct D2 : Core { void own() {} void t() { this->own(); this->cm(); } };
"#
        )]),
        [
            "D1::t:4 -> real::Core::cm high",
            "D2::t:5 -> D2::own high",
            "D2::t:5 -> real::Core::cm medium name-only"
        ]
    );
}

/// `using std::swap;`: the overload the tree adds is one of many.
#[test]
fn std_functions_a_using_brings_stay_a_guess() {
    assert_eq!(
        edges(&[(
            "a.cpp",
            r#"
struct J { int* p; void swap(int& o) { using std::swap; swap(*p, o); } };
namespace std { inline void swap(J& a, J& b) {} }
"#
        )]),
        ["J::swap:2 -> std::swap medium out-of-scope"]
    );
}

/// `using namespace a; using namespace b;` opens `a::b`; `other::b` stays
/// closed.
#[test]
fn a_directive_is_read_through_the_one_before_it() {
    assert_eq!(
        edges(&[(
            "a.cpp",
            r#"
namespace a { namespace b { void f() {} } }
namespace other { namespace b { void g() {} } }
using namespace a;
using namespace b;
void go() { f(); }
void no() { g(); }
"#
        )]),
        [
            "go:6 -> a::b::f high",
            "no:7 -> other::b::g medium out-of-scope"
        ]
    );
}

/// `details::make_unique` is the tree's own; `std::sort` and `ext::sort` are
/// not `lib::sort`.
#[test]
fn a_qualified_name_std_has_too_is_found_by_its_path() {
    assert_eq!(
        edges(&[
            (
                "d.h",
                r#"#pragma once
namespace lib { namespace details { template <class T> T* make_unique(int) { return new T; } } }
namespace lib { inline void sort(int) {} }
"#
            ),
            (
                "a.cpp",
                r#"#include "d.h"
struct Fm {};
namespace lib { void go() { details::make_unique<Fm>(1); } }
void out() { lib::sort(1); std::sort(1); ext::sort(1); }
"#
            )
        ]),
        [
            "lib::go:3 -> lib::details::make_unique high",
            "out:4 -> lib::sort high"
        ]
    );
}

/// The class has a constructor of its name, and a member defined where only a
/// `using namespace` places it.
#[test]
fn a_cast_keeps_the_path_it_writes() {
    assert_eq!(
        edges(&[
            (
                "b.h",
                r#"#pragma once
namespace N { class D : public Outside { public: D(int); void f(int n = 1); int g(); }; }
"#
            ),
            (
                "b.cpp",
                r#"#include "b.h"
using namespace N;
int D::g() { return 1; }
"#
            ),
            (
                "a.cpp",
                r#"#include "b.h"
void go(Outside* o) { static_cast<N::D*>(o)->f(); }
"#
            )
        ]),
        ["go:2 -> N::D::f high"]
    );
}

/// The grammar reads its body as a function.
#[test]
fn a_loop_macro_in_a_method_is_no_class_of_its_own() {
    assert_eq!(
        edges(&[(
            "a.cpp",
            r#"
#include <list.h>
struct K { static int str(int); void go(int* all); };
int K::str(int x) { return x; }
void K::go(int* all) {
  int* h = 0;
  each_Item(h, all)
  {
    int a = str(1);
  }
}
"#
        )]),
        ["each_Item:9 -> K::str high"]
    );
}

/// The dots of `Ts...` are no part of a path.
#[test]
fn a_member_of_a_variadic_template_has_its_class() {
    assert_eq!(
        edges(&[
            (
                "v.h",
                r#"#pragma once
namespace dap {
template <class T0, class... Ts> class variant { public: template <class T> bool is() const; void set(int); };
template <class T0, class... Ts> template <class T> bool variant<T0, Ts...>::is() const { return true; }
template <class T0, class... Ts> void variant<T0, Ts...>::set(int) {}
class any { public: template <class T> bool is() const { return false; } void set(int) {} };
}
"#
            ),
            (
                "a.cpp",
                r#"#include "v.h"
void go() { dap::variant<int, long> v; v.is<int>(); v.set(1); }
"#
            )
        ]),
        [
            "go:2 -> dap::variant<T0, Ts...>::is high",
            "go:2 -> dap::variant<T0, Ts...>::set high"
        ]
    );
}

/// As a receiver's type, in a tree with a class of its name, and as a base.
#[test]
fn a_template_parameter_may_be_any_class() {
    assert_eq!(
        edges(&[
            (
                "t.cpp",
                r#"
struct T : ext::Lib { void z() {} };
"#
            ),
            (
                "a.cpp",
                r#"
struct S1 { void put(int) {} };
struct S2 { void put(int) {} };
template <typename T> void param(T& x) { x.put(1); }
template <typename Args> void base(int n) { struct Mine : public Args { int k; }; Mine m; m.put(n); }
"#
            )
        ]),
        [
            "base:5 -> S1::put medium guessed-type",
            "base:5 -> S2::put medium guessed-type",
            "param:4 -> S1::put medium candidates",
            "param:4 -> S2::put medium candidates"
        ]
    );
}

/// A member a base declares in a header, its body outside the tree, hides a
/// free function of the name from a bare call and from `this->f()`; not
/// where the class's own chain has no such member, where the member takes
/// other arguments, or where C++ does not look (`::f()`, a base that depends
/// on a template parameter, a block's `using`).
#[test]
fn a_member_only_a_header_declares_hides_a_free_function() {
    let base = "namespace x { struct B { void hook(); void loc(); }; }\n\
                namespace y { struct B { int z; }; }\n\
                struct Two { void hook(int, int); };\n\
                template <class T> struct TB { void hook(); };\n";
    let calls = "#include \"b.h\"\n\
                 void hook() {}\n\
                 void loc() {}\n\
                 struct A : x::B { void run(); };\n\
                 void A::run() { hook(); }\n\
                 struct A1 : A { void run() { hook(); } };\n\
                 struct A2 : A { void run() { this->hook(); } };\n\
                 struct A3 : A { struct In { void run() { hook(); } }; };\n\
                 struct A4 : TB<int> { void run() { hook(); } };\n\
                 struct N1 : A { void run() { ::hook(); } };\n\
                 struct N2 : y::B { void run() { hook(); } };\n\
                 struct N3 : Two { void run() { hook(); } };\n\
                 struct N4 { x::B b; void run() { hook(); } };\n\
                 struct N5 : Outside { void run() { hook(); } };\n\
                 template <class T> struct N6 : TB<T> { void run() { hook(); } };\n\
                 struct N7 : A { void run() { using ::loc; loc(); } };\n\
                 void run() { hook(); }\n";
    let got = edges(&[("b.h", base), ("a.cpp", calls)]);
    assert_eq!(
        got,
        [
            "A1::run:6 -> x::B::hook high",
            "A2::run:7 -> x::B::hook high",
            "A3::In::run:8 -> x::B::hook high",
            "A4::run:9 -> TB::hook high",
            "A::run:5 -> x::B::hook high",
            "N1::run:10 -> hook high",
            "N2::run:11 -> hook high",
            "N3::run:12 -> hook high",
            "N4::run:13 -> hook high",
            "N5::run:14 -> hook high",
            "N6::run:15 -> hook high",
            "N7::run:16 -> loc medium out-of-scope",
            "run:17 -> hook high",
        ]
    );
}

/// Of two classes with one bare name, a base is the one its path names, also
/// where the member has a body.
#[test]
fn a_base_is_not_a_class_that_shares_its_name() {
    let src = "namespace x { struct B { void hook() {} }; }\n\
               namespace y { struct B {}; struct C : B { void run() { hook(); } }; }\n\
               void hook() {}\n\
               struct D : y::B { void run() { hook(); } };\n\
               struct E : x::B { void run() { hook(); } };\n\
               namespace z { using namespace x; struct F : B { void run() { hook(); } }; }\n";
    assert_eq!(
        edges(&[("a.cpp", src)]),
        [
            "D::run:4 -> hook high",
            "E::run:5 -> x::B::hook high",
            "y::C::run:2 -> hook high",
            "z::F::run:6 -> x::B::hook high",
        ]
    );
}

/// `using Box<T>::go;` in a class brings the member of a base that depends
/// on a template parameter.
#[test]
fn a_using_of_a_dependent_bases_member_is_followed() {
    let src = "template <class T> struct Box { void go() {} void stay() {} };\n\
               void go() {}\n\
               void stay() {}\n\
               template <class T> struct Y : Box<T> {\n\
               using Box<T>::go;\n\
               void a() { go(); }\n\
               void b() { stay(); }\n\
               void c() { this->stay(); }\n\
               };\n";
    assert_eq!(
        edges(&[("a.cpp", src)]),
        [
            "Y::a:6 -> Box::go high",
            "Y::b:7 -> stay high",
            "Y::c:8 -> Box::stay high",
        ]
    );
}

/// `this->make().f()` and `auto x = this->make(); x.f();` are typed by the
/// member's declared result, the class's own or a base's, and never by a
/// function or an unrelated class's member of the name.
#[test]
fn a_member_called_on_this_types_its_result() {
    let src = "struct Q { void f() {} };\n\
               struct R { void f() {} };\n\
               R mine();\n\
               struct Base { std::unique_ptr<Q> up() { return nullptr; } };\n\
               struct Other { Q* layout() { return nullptr; } };\n\
               struct Y : Base {\n\
               Q mine() { return Q(); }\n\
               Q* ptr(int a) { return nullptr; }\n\
               void y1() { this->mine().f(); }\n\
               void y2() { auto w = this->mine(); w.f(); }\n\
               void y3() { this->ptr(1)->f(); }\n\
               void y4() { this->up()->f(); }\n\
               };\n\
               struct W : ext::Widget {\n\
               void w1() { this->layout()->f(); }\n\
               void w2() { layout()->f(); }\n\
               };\n";
    let got = edges(&[("a.cpp", src)]);
    let to_f: Vec<&str> = got
        .iter()
        .filter(|e| e.contains("::f "))
        .map(String::as_str)
        .collect();
    assert_eq!(
        to_f,
        [
            "W::w1:15 -> Q::f medium candidates",
            "W::w1:15 -> R::f medium candidates",
            "W::w2:16 -> Q::f medium candidates",
            "W::w2:16 -> R::f medium candidates",
            "Y::y1:9 -> Q::f high",
            "Y::y2:10 -> Q::f high",
            "Y::y3:11 -> Q::f high",
            "Y::y4:12 -> Q::f high",
        ]
    );
}

/// `T x = 3;` runs a constructor, and a constant is never copied: a copy or
/// move constructor is no candidate. A variable or a user-defined literal
/// may be one.
#[test]
fn a_constant_constructs_without_the_copy_constructor() {
    let src = "struct T { T(int a) {}\n\
               T(const T& o) {}\n\
               T(T&& o) {} };\n\
               typedef int Num;\n\
               void a() { T x = 3; }\n\
               void b() { T x(-3); }\n\
               void c() { T x{3}; }\n\
               void d() { T x(5_km); }\n\
               void e(T y) { T x = y; }\n\
               void f() { Num n = 3; }\n";
    assert_eq!(
        edges(&[("a.cpp", src)]),
        [
            "a:5 -> T::T high",
            "b:6 -> T::T high",
            "c:7 -> T::T high",
            "d:8 -> T::T medium candidates",
        ]
    );
}

/// A base written through a typedef or `using` is the class it stands for: a
/// bare call searches it before the namespace.
#[test]
fn a_base_named_through_an_alias_is_searched() {
    assert_eq!(
        edges(&[
            (
                "b.h",
                "void hook();\nnamespace n { struct B { void hook(); }; typedef B TB; using UB = TB; }\ntemplate <class T> struct Tr { using Base = n::B; };\nstruct Own { void hook(); };\n"
            ),
            (
                "a.cpp",
                r#"
#include "b.h"
void hook() {}
void n::B::hook() {}
void Own::hook() {}
struct A : n::TB { void go() { hook(); } };
struct C : n::UB { void go() { hook(); } };
namespace n { struct D : TB { void go() { hook(); } }; }
struct E { void go() { hook(); } };
typedef Own TB;
struct F : TB { void go() { hook(); } };
"#
            )
        ]),
        [
            "A::go:6 -> n::B::hook high",
            "C::go:7 -> n::B::hook high",
            "E::go:9 -> hook high",
            "F::go:11 -> Own::hook high",
            "n::D::go:8 -> n::B::hook high",
        ]
    );
}

const STORE: &str = r#"
#include <memory>
struct P { void f() {} }; struct Q { void f() {} };
struct S {
  P* mk(); P* mk(int); Q* other(); S& self(); std::shared_ptr<P> sp(); std::vector<P> all();
  static S& inst(); template <class T> T* as(); Q d; P* p;
};
"#;

/// A method's result is typed from any receiver whose type is known.
#[test]
fn a_method_result_has_its_declared_type() {
    let got = edges(&[
        ("s.h", STORE),
        (
            "a.cpp",
            r#"
#include "s.h"
void a(S& x) { x.mk()->f(); }
void b(S* x) { auto p = x->other(); p->f(); }
void c() { S::inst().self().mk(1)->f(); }
void d(S x) { x.sp()->f(); x.sp().get()->f(); }
void e(S x) { auto q = &x.d; q->f(); x.p->f(); }
void g(S x) { auto y = x.other(); { auto y = x.mk(); y->f(); } }
struct T { S s; Q d; void h() { auto z = &d; z->f(); s.mk()->f(); } };
"#,
        ),
    ]);
    let to: Vec<&String> = got.iter().filter(|e| e.contains("::f ")).collect();
    assert_eq!(
        to,
        [
            "T::h:9 -> P::f high",
            "T::h:9 -> Q::f high",
            "a:3 -> P::f high",
            "b:4 -> Q::f high",
            "c:5 -> P::f high",
            "d:6 -> P::f high",
            "e:7 -> P::f high",
            "e:7 -> Q::f high",
            "g:8 -> P::f high",
        ]
    );
}

/// An unknown receiver, a container, and a result the declaration does not
/// say settle nothing.
#[test]
fn a_result_that_is_not_known_is_not_typed() {
    let got = edges(&[
        ("s.h", STORE),
        (
            "a.cpp",
            r#"
#include "s.h"
void a(Unknown& x) { x.mk()->f(); }
void b(S x) { x.all().f(); }
void c(S x) { x.gone()->f(); }
template <class S> void d(S x) { x.mk()->f(); }
"#,
        ),
    ]);
    assert!(
        !got.iter().any(|e| e.contains("::f high")),
        "a guess is not certain: {got:?}"
    );
}

/// `return {…}`, a constant argument and the member objects a constructor
/// makes before its body construct what they name.
#[test]
fn members_returns_and_constants_construct() {
    assert_eq!(
        edges(&[(
            "a.cpp",
            r#"
struct M { M() {} M(int a) {} M(const M& o) {} };
struct H { H(); H(int); H(char* c); M a; M b{3}; M* q; static M s; };
H::H() {}
H::H(int x) : a(4) {}
H::H(char* c) : H() {}
struct D { D() = default; M m; };
M r() { return {5}; }
M* n() { return {}; }
auto t() -> M { return {}; }
void l() { auto z = [] { return 1; }; new M(3); }
struct B { B(int, int) {} };
struct K : B { using B::B; K(int, char) {} static K mk() { return {1, 2}; } };
"#
        )]),
        [
            "D::D:7 -> M::M high",
            "H::H:4 -> M::M high",
            "H::H:5 -> M::M high",
            "H::H:6 -> H::H high",
            "K::mk:13 -> B::B medium candidates",
            "K::mk:13 -> K::K medium candidates",
            "l:11 -> M::M high",
            "r:8 -> M::M high",
            "t:10 -> M::M high",
        ]
    );
}

/// A value of the class itself is copied or moved, by no constructor of the
/// tree when the class writes none; what may be such a value is `medium`.
#[test]
fn an_object_of_the_class_is_copied_not_converted() {
    let files = [
        (
            "s.h",
            "struct State;\nstruct Snap { Snap(State* s); int x; };\nstruct Id { Id(); Id(const Id& o); };\nstruct View { View(std::string_view n); int n; };\nstruct Der : View { Der(); };\n",
        ),
        (
            "s.cpp",
            "#include \"s.h\"\nSnap::Snap(State* s) {}\nId::Id() {}\nId::Id(const Id& o) {}\nView::View(std::string_view n) {}\n",
        ),
        (
            "m.cpp",
            "#include \"s.h\"\nstruct A { Snap a;\n  A(const Snap& s) : a(s) {}\n  A(State* t) : a(t) {}\n  A(Snap&& s, int) : a(std::move(s)) {}\n  A(float f) : a(f.get()) {}\n};\nstruct B { View v;\n  B(const std::string& t) : v(t) {}\n  B(const Der& d) : v(d) {}\n};\nstruct C { Id id;\n  C(const Id& i) : id(i) {}\n};\nSnap ret(State* s) { return {s}; }\nSnap ret2(Snap s) { return {s}; }\nvoid loc(Snap s) { Snap a(s); }\nvoid loc2(Snap s) { auto* p = new Snap(s); }\nvoid loc3(State* t) { Snap b(t); }\n",
        ),
    ];
    let got = edges(&files);
    let of = |line: u32| -> Vec<&str> {
        let at = format!(":{line} -> ");
        got.iter()
            .filter_map(|e| e.split_once(&at).map(|(_, to)| to))
            .collect()
    };
    for copied in [3, 5, 16, 17, 18] {
        assert!(of(copied).is_empty(), "{copied}: {got:?}");
    }
    assert_eq!(of(4), ["Snap::Snap high"], "{got:?}");
    assert_eq!(of(6), ["Snap::Snap medium candidates"], "{got:?}");
    assert_eq!(of(9), ["View::View high"], "{got:?}");
    assert_eq!(of(10), ["View::View medium candidates"], "{got:?}");
    assert_eq!(of(19), ["Snap::Snap high"], "{got:?}");
}

/// Where the edges of `caller` lead: `file:line confidence`, sorted.
fn targets(files: &[(&str, &str)], caller: &str) -> Vec<String> {
    let dir = TempDir::new().unwrap();
    for (name, src) in files {
        std::fs::write(dir.path().join(name), src).unwrap();
    }
    let out = cargo_bin_cmd!("cgg")
        .args(["-t", "json", "--no-entry-nodes"])
        .arg(dir.path())
        .output()
        .unwrap();
    let g: Value = serde_json::from_slice(&out.stdout).unwrap();
    let node = |id: &Value| &g["callables"][id.as_str().unwrap()];
    let mut to: Vec<String> = g["edges"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|e| node(&e["src"])["qualified_name"] == caller)
        .map(|e| {
            let n = node(&e["dst"]);
            let file = &g["files"][n["file"].as_str().unwrap()]["path"];
            let file = file.as_str().unwrap().rsplit('/').next().unwrap();
            format!(
                "{file}:{} {}",
                n["start_line"],
                e["confidence"].as_str().unwrap()
            )
        })
        .collect();
    to.sort();
    to
}

/// A construction reaches the body of its constructor, also where the body
/// words its parameter differently and the class writes its copies out.
#[test]
fn a_constant_reaches_the_body_of_the_constructor() {
    let files = [
        (
            "n.h",
            "struct Name {\n  Name(const Name& a) = default;\n  Name(Name&& a) = default;\n  explicit Name(std::string_view content);\n};\n",
        ),
        (
            "n.cpp",
            "#include \"n.h\"\nstatic void parse() {}\nName::Name(const std::string_view sw) { parse(); }\n",
        ),
        (
            "m.cpp",
            "#include \"n.h\"\nvoid f() { use(Name(\"a\")); }\n",
        ),
    ];
    assert_eq!(targets(&files, "f"), ["n.cpp:3 high"]);
}

/// A copy constructor is not the declaration of another with one parameter:
/// that one's body stays a candidate beside it.
#[test]
fn a_declared_copy_constructor_hides_no_other() {
    let files = [
        (
            "f.h",
            "struct Par { int a; };\nclass Filter {\npublic:\n  Filter(Par p);\nprivate:\n  Filter(const Filter &);\n};\n",
        ),
        (
            "f.cpp",
            "#include \"f.h\"\nstatic void deep() {}\nFilter::Filter(Par p) { deep(); }\n",
        ),
        (
            "m.cpp",
            "#include \"f.h\"\nvoid a() { Par p; Filter f{p}; }\n",
        ),
    ];
    assert_eq!(targets(&files, "a"), ["f.cpp:3 medium", "f.h:6 medium"]);
}
