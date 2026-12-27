//! QL names, read through the modules of the tree: imports, aliases, nested
//! modules, classes and predicate parameters.
//! Each row is a small tree with every edge its graph must have, and no
//! other; ` ?` follows an edge that is not `high`.

use crate::idl_names::Row;

const ROWS: &[Row] = &[
    (
        "reexport",
        &[
            (
                "lib/DataFlow.qll",
                r#"module DataFlow { import internal.DataFlowImpl }
"#,
            ),
            (
                "lib/internal/DataFlowImpl.qll",
                r#"import DataFlowPublic
"#,
            ),
            (
                "lib/internal/DataFlowPublic.qll",
                r#"class Node extends int { Node() { this = 1 } string asExpr() { result = "x" } }
predicate localFlow(Node a, Node b) { a = b }
predicate top(int a) { a = 1 }
"#,
            ),
            (
                "q/Q.ql",
                r#"import lib.DataFlow
class S extends DataFlow::Node { string k() { result = this.asExpr() } }
predicate p(DataFlow::Node n) { n.asExpr() = "a" and DataFlow::localFlow(n, n) }
from DataFlow::Node m where DataFlow::top(m)
select m.asExpr()
"#,
            ),
        ],
        &[
            r#"q/Q.ql:Q::S::k -> lib/internal/DataFlowPublic.qll:DataFlowPublic::Node::asExpr"#,
            r#"q/Q.ql:Q::p -> lib/internal/DataFlowPublic.qll:DataFlowPublic::Node::asExpr"#,
            r#"q/Q.ql:Q::p -> lib/internal/DataFlowPublic.qll:DataFlowPublic::localFlow"#,
            r#"q/Q.ql:Q::select -> lib/internal/DataFlowPublic.qll:DataFlowPublic::Node::asExpr"#,
            r#"q/Q.ql:Q::select -> lib/internal/DataFlowPublic.qll:DataFlowPublic::top"#,
        ],
    ),
    (
        "reexport_under_alias",
        &[
            (
                "Q.ql",
                r#"import lib.DataFlow
import lib.Other
predicate p(DataFlow::Node n) { n.asExpr() = "a" and DataFlow::localFlow(n, n) }
predicate r(Node n) { n.asExpr() = "a" and localFlow(n, n) }
"#,
            ),
            (
                "lib/DataFlow.qll",
                r#"module DataFlow { private import Impl as I import I }
"#,
            ),
            (
                "lib/Impl.qll",
                r#"class Node extends int { Node() { this = 1 } string asExpr() { result = "x" } }
predicate localFlow(Node a, Node b) { a = b }
"#,
            ),
            (
                "lib/Other.qll",
                r#"class Node extends int { Node() { this = 1 } string asExpr() { result = "x" } }
predicate localFlow(Node a, Node b) { a = b }
"#,
            ),
        ],
        &[
            r#"Q.ql:Q::p -> lib/Impl.qll:Impl::Node::asExpr"#,
            r#"Q.ql:Q::p -> lib/Impl.qll:Impl::localFlow"#,
            r#"Q.ql:Q::r -> lib/Other.qll:Other::Node::asExpr"#,
            r#"Q.ql:Q::r -> lib/Other.qll:Other::localFlow"#,
        ],
    ),
    (
        "import_alias",
        &[
            (
                "A.qll",
                r#"import B
"#,
            ),
            (
                "B.qll",
                r#"predicate b(int x) { x = 1 }
class K extends int { K() { this = 1 } predicate m() { any() } }
"#,
            ),
            (
                "Q.ql",
                r#"import A as Al
predicate p(Al::K k) { Al::b(k) and k.m() }
"#,
            ),
        ],
        &[
            r#"Q.ql:Q::p -> B.qll:B::K::m"#,
            r#"Q.ql:Q::p -> B.qll:B::b"#,
        ],
    ),
    (
        "module_instance",
        &[
            (
                "Lib.qll",
                r#"import M
private module Cfg implements Sig { predicate f(int x) { x = 1 } }
module Flow = Make<Cfg>;
"#,
            ),
            (
                "M.qll",
                r#"signature module Sig { predicate f(int x); }
module Make<Sig C> { predicate run(int x) { C::f(x) } class T extends int { T() { this = 1 } predicate tm() { any() } } }
"#,
            ),
            (
                "Q.ql",
                r#"import Lib
predicate p(int x) { Flow::run(x) }
predicate r(Flow::T t) { t.tm() }
"#,
            ),
        ],
        &[
            r#"M.qll:M::Make::run -> M.qll:M::Sig::f"#,
            r#"Q.ql:Q::p -> M.qll:M::Make::run"#,
            r#"Q.ql:Q::r -> M.qll:M::Make::T::tm"#,
        ],
    ),
    (
        "nested_aliases",
        &[
            (
                "Lib.qll",
                r#"module Make<Sig C> { predicate run(int x) { x = 1 } }
module Outer { module Flow = Make<Cfg>; predicate o(int x) { Flow::run(x) } }
module Two { module Flow = Make2<Cfg>; predicate o(int x) { Flow::run(x) } }
module Make2<Sig C> { predicate run(int x) { x = 1 } }
"#,
            ),
            (
                "Q.ql",
                r#"import Lib
predicate p(int x) { Outer::Flow::run(x) }
predicate q(int x) { Two::Flow::run(x) }
"#,
            ),
        ],
        &[
            r#"Lib.qll:Lib::Outer::o -> Lib.qll:Lib::Make::run"#,
            r#"Lib.qll:Lib::Two::o -> Lib.qll:Lib::Make2::run"#,
            r#"Q.ql:Q::p -> Lib.qll:Lib::Make::run"#,
            r#"Q.ql:Q::q -> Lib.qll:Lib::Make2::run"#,
        ],
    ),
    (
        "predicate_parameter",
        &[(
            "P.qll",
            r#"signature predicate pick(int x);
predicate q(int x, int y) { x = y }
predicate q(int x) { x = 5 }
module M<pick/1 q> { predicate a(int x) { q(x) } predicate b(int x) { q(x, x) } }
"#,
        )],
        &[r#"P.qll:P::M::b -> P.qll:P::q@2"#],
    ),
    (
        "parameter_other_arity",
        &[(
            "P.qll",
            r#"bindingset[x]
signature int fn(int x);
module M<fn/1 g> { int a(int x) { result = g(x) } }
int g(int x, int y) { result = x + y }
int h(int x) { result = g(x, x) }
"#,
        )],
        &[r#"P.qll:P::h -> P.qll:P::g"#],
    ),
    (
        "import_of_import",
        &[
            (
                "A.qll",
                r#"module In { predicate i(int x) { x = 1 } }
"#,
            ),
            (
                "B.qll",
                r#"import A
import In
"#,
            ),
            (
                "Q.ql",
                r#"import B
predicate p(int x) { In::i(x) }
predicate q(int x) { i(x) }
"#,
            ),
        ],
        &[
            r#"Q.ql:Q::p -> A.qll:A::In::i"#,
            r#"Q.ql:Q::q -> A.qll:A::In::i"#,
        ],
    ),
    (
        "module_that_imports",
        &[
            (
                "A.qll",
                r#"module Pub { predicate i(int x) { x = 1 } class C extends int { C() { this = 1 } predicate m() { any() } } }
module W { import Pub }
"#,
            ),
            (
                "Q.ql",
                r#"import A
predicate p(int x) { W::i(x) }
predicate q(W::C c) { c.m() }
"#,
            ),
        ],
        &[
            r#"Q.ql:Q::p -> A.qll:A::Pub::i"#,
            r#"Q.ql:Q::q -> A.qll:A::Pub::C::m"#,
        ],
    ),
    (
        "private_import",
        &[
            (
                "A.qll",
                r#"private import B
module N { import B }
"#,
            ),
            (
                "B.qll",
                r#"predicate deep(int x) { x = 1 }
"#,
            ),
            (
                "C.qll",
                r#"predicate deep(int x) { x = 1 }
"#,
            ),
            (
                "Q.ql",
                r#"import A
import C
predicate p(int x) { N::deep(x) }
predicate q(int x) { deep(x) }
"#,
            ),
        ],
        &[
            r#"Q.ql:Q::p -> B.qll:B::deep"#,
            r#"Q.ql:Q::q -> C.qll:C::deep"#,
        ],
    ),
    (
        "instance_of",
        &[(
            "A.qll",
            r#"class B extends int { B() { this = 1 } predicate m() { any() } predicate m(int x) { x = 1 } }
class I extends int { I() { this = 1 } string nm() { result = "" } }
class D extends B instanceof I { D() { this.nm() = "a" and nm() = "b" } predicate x() { this.m(1) and super.nm() = "" and this.m() } }
"#,
        )],
        &[
            r#"A.qll:A::D::D -> A.qll:A::I::nm"#,
            r#"A.qll:A::D::x -> A.qll:A::B::m@1"#,
            r#"A.qll:A::D::x -> A.qll:A::I::nm"#,
        ],
    ),
    (
        "private_branches",
        &[
            (
                "A.qll",
                r#"private newtype TK = TPlain() or TFancy(int n) { n = 1 }
class K extends TK { string s() { this = TPlain() and result = "" } }
"#,
            ),
            (
                "B.qll",
                r#"newtype TK2 = TPlain() or TOther()
"#,
            ),
            (
                "Q.ql",
                r#"import A
import B
predicate z(K k, TK2 t) { t = TPlain() and k.s() = "" }
"#,
            ),
        ],
        &[
            r#"A.qll:A::K::s -> A.qll:A::TPlain"#,
            r#"Q.ql:Q::z -> A.qll:A::K::s"#,
            r#"Q.ql:Q::z -> B.qll:B::TPlain"#,
        ],
    ),
    (
        "own_module_first",
        &[(
            "A.qll",
            r#"predicate loc(int x) { x = 1 }
module M { predicate loc(int x) { x = 2 } predicate u(int x) { loc(x) } module N { predicate w(int x) { loc(x) } } }
predicate v(int x) { loc(x) and M::loc(x) and M::N::w(x) }
"#,
        )],
        &[
            r#"A.qll:A::M::N::w -> A.qll:A::M::loc"#,
            r#"A.qll:A::M::u -> A.qll:A::M::loc"#,
            r#"A.qll:A::v -> A.qll:A::M::N::w"#,
            r#"A.qll:A::v -> A.qll:A::M::loc"#,
            r#"A.qll:A::v -> A.qll:A::loc"#,
        ],
    ),
    (
        "alias_loop",
        &[(
            "A.qll",
            r#"module A = B::X;
module B = A::Y;
predicate p(int x) { A::z(x) or B::q(x) }
"#,
        )],
        &[],
    ),
    (
        "file_named_as_alias",
        &[
            (
                "A.qll",
                r#"module Flow { predicate f(int x) { x = 1 } }
"#,
            ),
            (
                "B.qll",
                r#"import A as A
module Flow = A::Flow;
predicate p(int x) { Flow::f(x) }
"#,
            ),
        ],
        &[r#"B.qll:B::p -> A.qll:A::Flow::f"#],
    ),
    (
        "class_aliases",
        &[
            (
                "A.qll",
                r#"class Node = Impl::Node;
module Impl { class Node extends int { Node() { this = 1 } string t() { result = "" } } }
"#,
            ),
            (
                "B.qll",
                r#"import A
module G { class Node extends A2 { string z() { result = this.t() } } class A2 = Node0; }
class Node0 extends Node { override string t() { result = super.t() } }
predicate p(Node n, G::Node g) { n.t() = g.z() and g.t() = "" }
"#,
            ),
        ],
        &[
            r#"B.qll:B::G::Node::z -> B.qll:B::Node0::t"#,
            r#"B.qll:B::Node0::t -> A.qll:A::Impl::Node::t"#,
            r#"B.qll:B::p -> A.qll:A::Impl::Node::t"#,
            r#"B.qll:B::p -> B.qll:B::G::Node::z"#,
            r#"B.qll:B::p -> B.qll:B::Node0::t"#,
        ],
    ),
    (
        "two_libraries",
        &[
            (
                "Q.ql",
                r#"import java
from Call c, Expr e
where e = c.getArg(0).getChild() and exists(Expr z | z.getChild() = e) and c.getChild() = e
select c, e.toString(), c.toString(), count(Expr q | q = c.getArg(1))
"#,
            ),
            (
                "cpp.qll",
                r#"import lib2.Expr
"#,
            ),
            (
                "java.qll",
                r#"import lib.Expr
"#,
            ),
            (
                "lib/Expr.qll",
                r#"class Expr extends int { Expr() { this = 1 } Expr getChild() { result = this } string toString() { result = "e" } }
class Call extends Expr { override string toString() { result = "c" } Expr getArg(int i) { result = this.getChild() and i = 0 } }
"#,
            ),
            (
                "lib2/Expr.qll",
                r#"class Expr extends int { Expr() { this = 1 } Expr getChild() { result = this } string toString() { result = "e" } }
"#,
            ),
        ],
        &[
            r#"Q.ql:Q::select -> lib/Expr.qll:Expr::Call::getArg"#,
            r#"Q.ql:Q::select -> lib/Expr.qll:Expr::Call::toString"#,
            r#"Q.ql:Q::select -> lib/Expr.qll:Expr::Expr::getChild"#,
            r#"Q.ql:Q::select -> lib/Expr.qll:Expr::Expr::getChild ?"#,
            r#"Q.ql:Q::select -> lib/Expr.qll:Expr::Expr::toString"#,
            r#"lib/Expr.qll:Expr::Call::getArg -> lib/Expr.qll:Expr::Expr::getChild"#,
        ],
    ),
    (
        "signatures",
        &[(
            "A.qll",
            r#"module Cfg { predicate isSource(int n) { n = 1 } }
signature module CSig { predicate isSource(int n); default predicate isSink(int n) { none() } }
module Global<CSig C> { predicate flow(int a) { C::isSource(a) and C::isSink(a) } }
module MyFlow = Global<Cfg>;
predicate use(int x) { MyFlow::flow(x) and Global<Cfg>::flow(x) }
"#,
        )],
        &[
            r#"A.qll:A::Global::flow -> A.qll:A::CSig::isSink"#,
            r#"A.qll:A::Global::flow -> A.qll:A::CSig::isSource"#,
            r#"A.qll:A::use -> A.qll:A::Global::flow"#,
        ],
    ),
    (
        "recursion",
        &[(
            "A.qll",
            r#"predicate a(int x) { b(x) }
predicate b(int x) { a(x) and a+(x) and not b(x+1) }
int g(int x) { result = x } 
predicate h(int y) { y = g(g(y)) and y = max(int i | i = g(1)) }
"#,
        )],
        &[
            r#"A.qll:A::a -> A.qll:A::b"#,
            r#"A.qll:A::b -> A.qll:A::a"#,
            r#"A.qll:A::b -> A.qll:A::b"#,
            r#"A.qll:A::h -> A.qll:A::g"#,
        ],
    ),
    (
        "private_predicate",
        &[
            (
                "A.qll",
                r#"private predicate hid(int x) { x = 1 }
module P { private predicate hid2(int x) { x = 1 } }
"#,
            ),
            (
                "B.qll",
                r#"predicate hid(int x) { x = 2 }
"#,
            ),
            (
                "Q.ql",
                r#"import A
import B
predicate z(int x) { hid(x) and P::hid2(x) }
"#,
            ),
        ],
        &[
            r#"Q.ql:Q::z -> A.qll:A::P::hid2"#,
            r#"Q.ql:Q::z -> B.qll:B::hid"#,
        ],
    ),
    (
        "pack_import",
        &[
            (
                "java/Loc.qll",
                r#"private import util.Loc as Sh
module Inst = Sh::Make<Foo>;
class L = Inst::L;
"#,
            ),
            (
                "java/Q.ql",
                r#"import Loc
from L l select l.f()
"#,
            ),
            (
                "shared/util/Loc.qll",
                r#"module Make<S X> { class L extends int { L() { this = 1 } string f() { result = "" } } }
"#,
            ),
        ],
        &[r#"java/Q.ql:Q::select -> shared/util/Loc.qll:Loc::Make::L::f"#],
    ),
    (
        "casts",
        &[(
            "A.qll",
            r#"class E extends int { E() { this = 1 } string n() { result = "" } }
class X extends E { X() { this = 2 } override string n() { result = "x" } }
class Y extends E, X { }
predicate p(Y y) { y.n() = "" and y.(X).n() = "" and ((E)y).n() = "" and any(X q).n() = "" }
"#,
        )],
        &[
            r#"A.qll:A::p -> A.qll:A::E::n"#,
            r#"A.qll:A::p -> A.qll:A::E::n ?"#,
            r#"A.qll:A::p -> A.qll:A::X::n"#,
            r#"A.qll:A::p -> A.qll:A::X::n ?"#,
        ],
    ),
    (
        "alias_same_name",
        &[
            (
                "A.qll",
                r#"module Flow { predicate f(int x) { x = 1 } }
"#,
            ),
            (
                "B.qll",
                r#"import A as Z
module Flow = Z::Flow;
predicate p(int x) { Flow::f(x) }
"#,
            ),
        ],
        &[r#"B.qll:B::p -> A.qll:A::Flow::f"#],
    ),
    (
        "import_as_own_name",
        &[
            (
                "A.qll",
                r#"module Flow { predicate f(int x) { x = 1 } }
"#,
            ),
            (
                "B.qll",
                r#"import A as A
module Flo = A::Flow;
predicate p(int x) { Flo::f(x) }
"#,
            ),
        ],
        &[r#"B.qll:B::p -> A.qll:A::Flow::f"#],
    ),
    (
        "alias_of_import",
        &[
            (
                "A.qll",
                r#"module Flow { predicate f(int x) { x = 1 } }
"#,
            ),
            (
                "B.qll",
                r#"import A
module Flow2 = Flow;
predicate p(int x) { Flow2::f(x) and A::Flow::f(x) }
"#,
            ),
        ],
        &[r#"B.qll:B::p -> A.qll:A::Flow::f"#],
    ),
    (
        "nearest_override",
        &[(
            "A.qll",
            r#"class E extends int { E() { this = 1 } string n() { result = "" } }
class X extends E { X() { this = 2 } override string n() { result = "x" } }
class Y extends E, X { }
predicate p(Y y) { y.n() = "" }
"#,
        )],
        &[r#"A.qll:A::p -> A.qll:A::X::n"#],
    ),
    (
        "casts_to_base",
        &[(
            "A.qll",
            r#"class E extends int { E() { this = 1 } string n() { result = "" } }
class X extends E { X() { this = 2 } override string n() { result = "x" } }
predicate p(X y) { ((E)y).n() = "" and any(X q).n() = "" }
"#,
        )],
        &[
            r#"A.qll:A::p -> A.qll:A::E::n"#,
            r#"A.qll:A::p -> A.qll:A::E::n ?"#,
            r#"A.qll:A::p -> A.qll:A::X::n ?"#,
        ],
    ),
];

#[test]
fn a_ql_name_is_looked_up_through_the_modules() {
    crate::idl_names::check(ROWS);
}
