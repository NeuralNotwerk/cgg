//! C#: a written type name means the type its own scopes give it — the
//! `using`s of the `namespace` body around it, before those of the file.

use std::collections::BTreeSet;
use std::fs;

use cgg::{RunOptions, analyze};

/// `caller -> file:callee confidence` of every call edge.
fn edges(files: &[(&str, &str)]) -> BTreeSet<String> {
    let td = tempfile::TempDir::new().unwrap();
    for (name, body) in files {
        let p = td.path().join(name);
        fs::create_dir_all(p.parent().unwrap()).unwrap();
        fs::write(&p, body).unwrap();
    }
    let g = analyze(&RunOptions::new(vec![td.path().to_path_buf()]))
        .expect("analyze")
        .graph;
    g.edges
        .iter()
        .filter_map(|e| {
            let s = g.callables.get(&e.src)?;
            let d = g.callables.get(&e.dst)?;
            Some(format!(
                "{} -> {}:{} {}",
                s.qualified_name,
                g.files.get(&d.file)?.path_below_root(),
                d.qualified_name,
                format!("{:?}", e.confidence).to_lowercase()
            ))
        })
        .collect()
}

fn check(files: &[(&str, &str)], want: &[&str]) {
    let want: BTreeSet<String> = want.iter().map(ToString::to_string).collect();
    assert_eq!(edges(files), want);
}

const A: (&str, &str) = (
    "a/a.cs",
    "namespace A { public class U { public static void F() {} public void G() {} } }",
);
const B: (&str, &str) = (
    "b/b.cs",
    "namespace B { public class U { public static void F() {} public void G() {} } }",
);

#[test]
fn a_using_in_a_namespace_body_stops_at_its_end() {
    check(
        &[
            A,
            (
                "m.cs",
                "namespace M { using A; class K { void C() { U.F(); } } }\n\
                 class Z { void C() { U.F(); } void D(U u) { u.G(); } }",
            ),
        ],
        &["M.K.C -> a/a.cs:A.U.F high"],
    );
    check(
        &[
            A,
            (
                "m.cs",
                "namespace M { using static A.U; class K { void C() { F(); } } }\n\
                 class Z { void C() { F(); } }",
            ),
        ],
        &["M.K.C -> a/a.cs:A.U.F high"],
    );
}

#[test]
fn each_namespace_body_reads_its_own_usings() {
    let m = "namespace M { using A; class K { void C() { U.F(); } } }\n\
             namespace N { using B; class K { void C(U u) { u.G(); } } }";
    let want = ["M.K.C -> a/a.cs:A.U.F high", "N.K.C -> b/b.cs:B.U.G high"];
    check(&[A, B, ("m.cs", m)], &want);
    // The two classes in the calling file.
    let one = format!("{}\n{}\n{m}", A.1, B.1);
    check(
        &[("m.cs", &one)],
        &["M.K.C -> m.cs:A.U.F high", "N.K.C -> m.cs:B.U.G high"],
    );
}

#[test]
fn the_bodys_using_wins_over_a_type_further_out() {
    // A type of the same file in another namespace is not in scope.
    let m = format!(
        "{}\nnamespace M {{ using B; class K {{ void C() {{ U.F(); }} }} }}",
        A.1
    );
    check(&[B, ("m.cs", &m)], &["M.K.C -> b/b.cs:B.U.F high"]);
    // The global one is hidden; `medium`, because it might be meant where
    // the tree's `B` is another program's.
    let m = "public class U { public static void F() {} }\n\
             namespace M { using B; class K { void C() { U.F(); } } }";
    check(&[B, ("m.cs", m)], &["M.K.C -> b/b.cs:B.U.F medium"]);
    let m = "namespace M { using X = A.U; class K { void C() { X.F(); } } }\n\
             class X { public static void F() {} }\n\
             namespace N { class K { void C() { X.F(); } } }";
    check(
        &[A, ("m.cs", m)],
        &["M.K.C -> a/a.cs:A.U.F high", "N.K.C -> m.cs:X.F high"],
    );
}

#[test]
fn a_using_picks_the_type_of_a_file_scoped_namespace() {
    let body = "public class U { public static void F() {} public void G() {} }";
    check(
        &[
            ("a.cs", &format!("namespace A;\n{body}")),
            ("b.cs", &format!("namespace B;\n{body}")),
            (
                "m.cs",
                "using A;\nnamespace M;\nclass K { void C() { U.F(); } void D(U u) { u.G(); } }",
            ),
        ],
        &["K.C -> a.cs:U.F high", "K.D -> a.cs:U.G high"],
    );
}

#[test]
fn an_inherited_member_type_hides_a_usings() {
    check(
        &[
            A,
            (
                "c.cs",
                "namespace Q { public class Base { public class U { public static void F() {} } } }",
            ),
            (
                "m.cs",
                "using A; using Q;\nnamespace M { class K : Base { void C() { U.F(); } } }",
            ),
        ],
        &["M.K.C -> c.cs:Q.Base.U.F high"],
    );
}

#[test]
fn a_type_outside_the_tree_is_not_the_trees_namesake() {
    // `U` here comes from a package: no scope of the site declares it.
    check(
        &[
            A,
            (
                "m.cs",
                "using Vendor;\nnamespace M { class K { void C(U u) { u.G(); U.F(); } } }",
            ),
        ],
        &[],
    );
}

#[test]
fn copies_of_a_type_bind_the_one_beside_the_caller() {
    let copy = "namespace S { public class U { public static void F() {} } }";
    let m = "namespace S { class K { void C() { U.F(); } } }";
    check(
        &[("x/u.cs", copy), ("y/u.cs", copy), ("x/m.cs", m)],
        &["S.K.C -> x/u.cs:S.U.F medium"],
    );
    // A class of the global namespace beside the caller, and one of the
    // caller's namespace in another program.
    let own = "public class U { public static void F() {} }";
    check(
        &[("x/u.cs", own), ("y/u.cs", copy), ("x/m.cs", m)],
        &["S.K.C -> x/u.cs:U.F medium"],
    );
}

#[test]
fn an_inherited_property_is_typed_by_the_base_that_declares_it() {
    check(
        &[
            (
                "i.cs",
                "namespace S;\npublic interface ITrack { void Go(); }\n\
                 public class Track : ITrack { public void Go() {} public static void No() {} }",
            ),
            (
                "agg.cs",
                "using S;\nnamespace M;\n\
                 public abstract class Agg { protected ITrack Track { get; private set; } }",
            ),
            (
                "m.cs",
                "namespace M;\npublic class K : Agg { void C() { Track.Go(); } }",
            ),
            // Another `Agg`, of another namespace.
            (
                "other.cs",
                "namespace O;\npublic abstract class Agg { protected string Track { get; set; } }",
            ),
        ],
        &["K.C -> i.cs:ITrack.Go high"],
    );
}

/// `E.X` through the namespace alone names one class, as an import does.
#[test]
fn a_qualified_type_of_the_same_namespace_is_certain() {
    let two = [
        (
            "e.cs",
            "namespace P { public class E { public class X { public void Go() {} public static void S() {} } } }",
        ),
        (
            "d.cs",
            "namespace P { public class D { public class X { public void Go() {} public static void S() {} } } }",
        ),
    ];
    let body = "class K { E.X f; void A() { E.X x = null; x.Go(); } void B(E.X x) { x.Go(); } \
                void C() { E.X.S(); } void D() { f.Go(); } }";
    let same = format!("namespace P {{ {body} }}");
    check(
        &[two[0], two[1], ("m.cs", &same)],
        &[
            "P.K.A -> e.cs:P.E.X.Go high",
            "P.K.B -> e.cs:P.E.X.Go high",
            "P.K.C -> e.cs:P.E.X.S high",
            "P.K.D -> e.cs:P.E.X.Go high",
        ],
    );
    let used = format!("using P;\nnamespace Q {{ {body} }}");
    check(
        &[two[0], two[1], ("m.cs", &used)],
        &[
            "Q.K.A -> e.cs:P.E.X.Go high",
            "Q.K.B -> e.cs:P.E.X.Go high",
            "Q.K.C -> e.cs:P.E.X.S high",
            "Q.K.D -> e.cs:P.E.X.Go high",
        ],
    );
}

/// A program's statements are the body of `Program.<Main>`, a lambda's
/// and a loop's included; a local function's calls stay its own.
#[test]
fn top_level_statements_have_a_caller() {
    let lib = (
        "Lib.cs",
        "namespace Lib { public class H { public H() {} public static void Run() {} public void Go() {} } }",
    );
    check(
        &[
            lib,
            (
                "Program.cs",
                "using Lib;\n#if DEBUG\nH.Run();\n#endif\nvar h = new H();\n\
                 foreach (var a in args) { h.Go(); }\napp.MapGet(\"/x\", () => H.Run());\n\
                 Local();\nvoid Local() { h.Go(); }\nclass Inner { void Z() { H.Run(); } }\n",
            ),
        ],
        &[
            "Program.<Main> -> Lib.cs:Lib.H.Run high",
            "Program.<Main> -> Lib.cs:Lib.H.H high",
            "Program.<Main> -> Lib.cs:Lib.H.Go high",
            "Program.<Main> -> Program.cs:Local high",
            "Local -> Lib.cs:Lib.H.Go high",
            "Inner.Z -> Lib.cs:Lib.H.Run high",
        ],
    );
    // Local functions alone, and statements below a type (what is left
    // of a class the parser lost), are no program.
    for text in ["void F() { Lib.H.Run(); }\n", "class A { }\nLib.H.Run();\n"] {
        let es = edges(&[lib, ("a.cs", text)]);
        assert!(!es.iter().any(|e| e.starts_with("Program.")), "{es:?}");
    }
}

/// A receiver's type owns the member itself: neither a namespace of its
/// name nor a type around the member's class passes for it.
#[test]
fn an_enclosing_type_or_namespace_is_no_receiver() {
    check(
        &[
            (
                "sel.cs",
                "namespace P.filter {\n\
                 class Lam { void Opt(int m) { Go(filter => filter.Opt(m)); } void Go(object f) {} }\n\
                 interface Look { int At(int i); }\n\
                 interface Sel : Look {\n\
                 static bool Nil(Sel sel) { return sel.At(0) == 1; }\n\
                 class NullSel : Sel { public int At(int i) { return 1; } } } }\n",
            ),
            (
                "outer.cs",
                "namespace Q {\n\
                 class Outer { public class Util { public static void Go() {} } }\n\
                 class User { void M() { Util.Go(); } }\n\
                 class Sub : Outer { void N() { Util.Go(); } } }\n",
            ),
            (
                "util.cs",
                "namespace Q { class Util { public static void Go() {} } }\n",
            ),
        ],
        &[
            "P.filter.Lam.Opt -> sel.cs:P.filter.Lam.Go high",
            "P.filter.Sel.Nil -> sel.cs:P.filter.Look.At high",
            "Q.User.M -> util.cs:Q.Util.Go high",
            "Q.Sub.N -> outer.cs:Q.Outer.Util.Go high",
        ],
    );
}

/// An array has no member of its element type.
#[test]
fn an_array_is_not_its_element() {
    check(
        &[(
            "a.cs",
            "class Foo { public Foo() {} public void CopyTo() {} public void Run() {} }\n\
             class U {\n\
             Foo[] fs; Foo[] Ps { get; set; } Foo[][] jag; Foo one;\n\
             void A(Foo[] xs) { xs.CopyTo(); fs.CopyTo(); this.fs.CopyTo(); Ps.CopyTo(); jag.CopyTo(); }\n\
             void B(object q) { var m = new Foo[3]; m.CopyTo(); if (q is Foo[] w) w.CopyTo(); ((Foo[])q).CopyTo(); }\n\
             void C(Foo[,] md) { md.CopyTo(); }\n\
             void D(Foo[] xs) { one.CopyTo(); foreach (Foo f in xs) f.Run(); }\n\
             }\n",
        )],
        &["U.D -> a.cs:Foo.Run high", "U.D -> a.cs:Foo.CopyTo high"],
    );
}

/// The extension methods an array takes are those of its own type, of a
/// generic array and of what it converts to.
#[test]
fn an_array_takes_its_own_extension_methods() {
    check(
        &[(
            "a.cs",
            "class Foo { }\n\
             static class X {\n\
             public static void Render(this Foo[] xs) {} public static void One(this Foo x) {}\n\
             public static void Each<T>(this T[] x) {} public static void Seq<T>(this IEnumerable<T> x) {}\n\
             public static void Hex(this byte[] b) {} }\n\
             class U { Foo[] fs; Foo one; byte[] raw;\n\
             void A() { fs.Render(); fs.Each(); fs.Seq(); raw.Hex(); raw.Seq(); one.One(); }\n\
             void B() { fs.One(); raw.Render(); one.Render(); one.Each(); } }\n",
        )],
        &[
            "U.A -> a.cs:X.Render medium",
            "U.A -> a.cs:X.Each medium",
            "U.A -> a.cs:X.Seq medium",
            "U.A -> a.cs:X.Hex medium",
            "U.A -> a.cs:X.One medium",
        ],
    );
}

/// An inherited field's type is read by the file that declares it.
#[test]
fn an_inherited_field_is_typed_by_the_file_that_declares_it() {
    check(
        &[
            (
                "a.cs",
                "using Lib.Data;\nnamespace A { public class Base { protected Repo Repo; protected Repo Prop { get; set; } } }",
            ),
            (
                "b.cs",
                "using A; using Other;\nnamespace B { public class Kid : Base {\n\
                 void X() { this.Repo.Find(); } void Y() { Prop.Find(); } } }",
            ),
            (
                "d.cs",
                "namespace Lib.Data { public class Repo { public void Find() {} } }",
            ),
            (
                "e.cs",
                "namespace Other { public class Repo { public void Find() {} } }",
            ),
        ],
        &[
            "B.Kid.X -> d.cs:Lib.Data.Repo.Find high",
            "B.Kid.Y -> d.cs:Lib.Data.Repo.Find high",
        ],
    );
}

const KID: &str = "void X() { Go(); } void Y() { this.Go(); } void Z() { base.Go(); }";

/// A bare, `this.` or `base.` call reaches the base the class's own scopes
/// name, not another of its name.
#[test]
fn an_inherited_member_is_the_scoped_bases() {
    let lib = (
        "lib.cs",
        "namespace Lib { public class Base { protected void Go() {} } }",
    );
    let zed = (
        "zed.cs",
        "namespace Zed { public class Base { protected void Go() {} } }",
    );
    let want = [
        "App.Kid.X -> lib.cs:Lib.Base.Go high",
        "App.Kid.Y -> lib.cs:Lib.Base.Go high",
        "App.Kid.Z -> lib.cs:Lib.Base.Go high",
    ];
    for kid in [
        format!("namespace App {{ using Lib; public class Kid : Base {{ {KID} }} }}"),
        format!("using Lib;\nnamespace App {{ public class Kid : Base {{ {KID} }} }}"),
    ] {
        check(&[lib, zed, ("app.cs", &kid)], &want);
    }
}

/// `using` of a namespace the tree does not declare gives a base no scope
/// declares: it is not the tree's class of that name.
#[test]
fn a_base_of_an_outside_namespace_is_not_the_trees() {
    let unrel = (
        "u.cs",
        "namespace Unrel { public class Controller { protected void Go() {} } }",
    );
    let kid = format!(
        "using Vendor.Mvc;\nnamespace A {{ public class Kid : Controller {{ {KID} }} }}"
    );
    check(&[unrel, ("a.cs", &kid)], &[]);
    // A nested class may name a type the class around it inherits.
    check(
        &[(
            "a.cs",
            "using Vendor.Mvc;\n\
             namespace Q { class Big { protected class Spec { public void Ex() {} } } }\n\
             namespace Q { class My : Big { class S : Spec { void T() { base.Ex(); } } } }",
        )],
        &["Q.My.S.T -> a.cs:Q.Big.Spec.Ex medium"],
    );
}

/// The caller's own namespace hides a `using`'s type; type parameters make
/// two types of one name.
#[test]
fn a_type_of_the_own_namespace_is_certain() {
    let own = (
        "c.cs",
        "namespace App { public class C { public C(int x) {} } }",
    );
    let user = (
        "u.cs",
        "using Lib;\nnamespace App { class U { void X() { var c = new C(1); } } }",
    );
    check(
        &[
            own,
            user,
            (
                "lib/l.cs",
                "namespace Lib { public class C { public C(int x) {} } }",
            ),
        ],
        &["App.U.X -> c.cs:App.C.C high"],
    );
    check(
        &[
            own,
            user,
            (
                "lib/l.cs",
                "namespace Lib { public class C<T> { public C(int x) {} } }",
            ),
        ],
        &["App.U.X -> c.cs:App.C.C medium"],
    );
}
