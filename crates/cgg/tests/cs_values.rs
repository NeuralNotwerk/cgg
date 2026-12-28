//! C#: calls on values no written type stands beside, typed by the
//! declarations they are read through: elements, members and methods of
//! generic types, queries, lambdas, tuples, and values of outside types.

use std::collections::BTreeSet;
use std::fs;

use cgg::{RunOptions, analyze};

const TYPES: &str = r##"namespace N;
public class Foo { public void Run() {} public int Size() => 1; public Foo Next() => this; }
public class Bar { public void Run() {} public int Size() => 2; }
"##;

/// `caller -> callee confidence` of the calls `body` makes, beside
/// [`TYPES`].
fn edges(body: &str) -> BTreeSet<String> {
    let td = tempfile::TempDir::new().unwrap();
    fs::write(td.path().join("Types.cs"), TYPES).unwrap();
    fs::write(td.path().join("Use.cs"), body).unwrap();
    let g = analyze(&RunOptions::new(vec![td.path().to_path_buf()]))
        .expect("analyze")
        .graph;
    g.edges
        .iter()
        .map(|e| {
            format!(
                "{} -> {} {}",
                g.callables[&e.src].qualified_name,
                g.callables[&e.dst].qualified_name,
                format!("{:?}", e.confidence).to_lowercase()
            )
        })
        .collect()
}

/// Each method of class `A` written as `(name, body, callees named Run)`.
fn runs(decls: &str, cases: &[(&str, &str, &[&str])]) {
    let mut body =
        format!("using Ext; namespace N;\n{decls}\npublic partial class A {{\n");
    for (name, code, _) in cases {
        body.push_str(&format!("void {name}() {{ {code} }}\n"));
    }
    body.push('}');
    let es = edges(&body);
    for (name, code, want) in cases {
        let got: Vec<&str> = es
            .iter()
            .filter_map(|e| e.strip_prefix(&format!("A.{name} -> ")))
            .filter(|e| e.contains(".Run "))
            .collect();
        assert_eq!(got, *want, "{name}: {code}");
    }
}

const FOO: &[&str] = &["Foo.Run high"];
const BAR: &[&str] = &["Bar.Run high"];

#[test]
fn an_element_has_the_type_its_collection_is_written_with() {
    runs(
        "public class Box { public Foo this[int i] => null; }
         public partial class A { Foo[] arr; Foo[][] jag; List<Foo> list; Box box;
           Dictionary<string, Foo> map; Dictionary<string, List<Foo>> deep; Foo[]? opt; }",
        &[
            ("Array", "arr[0].Run();", FOO),
            ("FromEnd", "arr[^1].Run();", FOO),
            ("Jagged", "jag[0][1].Run();", FOO),
            ("List", "list[0].Run();", FOO),
            ("Map", "map[\"a\"].Run();", FOO),
            ("Deep", "deep[\"a\"][0].Run();", FOO),
            ("Conditional", "opt?[0]?.Run();", FOO),
            ("Indexer", "box[0].Run();", FOO),
            ("Local", "var x = arr[0]; x.Run();", FOO),
            ("Each", "foreach (var x in arr) x.Run();", FOO),
            ("EachPair", "foreach (var kv in map) kv.Value.Run();", FOO),
            ("EachPart", "foreach (var (k, v) in map) v.Run();", FOO),
            ("EachValue", "foreach (var v in map.Values) v.Run();", FOO),
            ("Try", "if (map.TryGetValue(\"a\", out var v)) v.Run();", FOO),
        ],
    );
}

#[test]
fn a_type_parameter_is_what_the_type_is_used_with() {
    runs(
        "public class Box<T> { public T V; public T Get() => V; public T this[int i] => V; }
         public class Box { public Bar V; }
         public class FooBox : Box<Foo> { }
         public interface IRun { void Run(); }
         public class Uses<T> where T : IRun { T t; void G() { t.Run(); } }
         public partial class A { Box<Foo> b; Box plain; FooBox f;
           T Id<T>(T t) => t; T First<T>(IEnumerable<T> xs) => default; T Make<T>() => default;
           T Pick<T>(T a, T b) => a; }",
        &[
            ("Method", "b.Get().Run();", FOO),
            ("Field", "b.V.Run();", FOO),
            ("Index", "b[0].Run();", FOO),
            ("Arity", "plain.V.Run();", BAR),
            ("Inherited", "f.Get().Run();", FOO),
            ("Written", "Make<Bar>().Run();", BAR),
            ("Inferred", "Id(new Foo()).Run();", FOO),
            ("Element", "First(new List<Bar>()).Run();", BAR),
            // Two arguments disagree: nothing is known.
            ("Torn", "Pick(new Foo(), new Bar()).Run();", &[]),
        ],
    );
    let es = edges(
        "namespace N; public interface IRun { void Run(); }
         public class Uses<T> where T : IRun { T t; void G() { t.Run(); } }",
    );
    assert!(es.contains("Uses.G -> IRun.Run high"), "{es:?}");
}

#[test]
fn queries_and_lambdas_take_the_element() {
    runs(
        "public partial class A { List<Foo> l; Lazy<Foo> z; Func<Foo> f; Task<Foo> t;
           void On<T>(T v, Action<T> then) {} }",
        &[
            ("First", "l.First(x => x.Size() > 1).Run();", FOO),
            ("Each", "l.ForEach(x => x.Run());", FOO),
            (
                "Chain",
                "l.Where(x => true).Select(x => x.Next()).ToList()[0].Run();",
                FOO,
            ),
            ("Own", "On(new Bar(), x => x.Run());", BAR),
            (
                "Group",
                "foreach (var g in l.GroupBy(x => 1)) foreach (var y in g) y.Run();",
                FOO,
            ),
            (
                "Query",
                "foreach (var y in from x in l where x.Size() > 0 select x) y.Run();",
                FOO,
            ),
            ("Lazy", "z.Value.Run();", FOO),
            ("Delegate", "f().Run();", FOO),
            ("Await", "(await t).Run();", FOO),
        ],
    );
}

#[test]
fn a_name_means_the_nearest_declaration() {
    runs(
        "public class Task<T> { public Bar Result; }
         public class S { public static S Instance { get; } public Foo F; public class In { public static Bar B; } }
         public class Has { public Foo Foo { get; } }
         public partial class A { Foo x; Has h; Task<Foo> t; (Foo a, Bar b) Two() => default; }",
        &[
            // A type of the tree is not the library's of its name.
            ("Named", "t.Result.Run();", BAR),
            ("Hidden", "var x = new List<Bar>()[0]; x.Run();", BAR),
            ("Around", "{ var x = new List<Bar>(); } x.Next().Run();", FOO),
            ("Static", "S.Instance.F.Run();", FOO),
            ("Nested", "S.In.B.Run();", BAR),
            // A member called what its type is.
            ("Same", "h.Foo.Run();", FOO),
            ("Anonymous", "var t = new { E = x, h.Foo }; t.E.Run();", FOO),
            ("AnonymousOwn", "var t = new { h.Foo }; t.Foo.Run();", FOO),
            ("Pattern", "if ((object)h is Has { Foo: var z }) z.Run();", FOO),
            ("Labelled", "var t = (Foo: x, 1); t.Foo.Run();", FOO),
            ("Global", "global::N.S.Instance.F.Run();", FOO),
            ("Tuple", "Two().b.Run();", BAR),
            ("Parts", "var (p, q) = Two(); q.Run();", BAR),
        ],
    );
    let es = edges(
        "namespace N; public record R(Foo F, Bar B) { void Go() { B.Run(); } }
         public class A { void F(R r) { var (f, b) = r; f.Run(); } void G(R r) { r.B.Run(); } }",
    );
    for want in [
        "R.Go -> Bar.Run high",
        "A.F -> Foo.Run high",
        "A.G -> Bar.Run high",
    ] {
        assert!(es.contains(want), "{want}: {es:?}");
    }
}

#[test]
fn a_value_of_an_outside_type_has_no_method_of_the_tree() {
    let es = edges(
        "using Org.Ext; namespace N;
         public class Mine { public int Zorp() => 1; public int Only() => 1; }
         public class Own : IHandler { public void Handle() {} }
         public static class X { public static void Tap([NotNull] this Node n) {} }
         public class A {
           void F(Node n) { n.Parent().Zorp(); }
           void G(Node n) { var p = n.Parent; p.Zorp(); }
           void H(Node n) { n.Parent().Handle(); }
           void I(Node n) { n.Parent().Tap(); }
           void J(Node n) { n.Wrap(new Mine()).Only(); }
           void K(Node n) { n.Make<Mine>().Only(); }
           void L(dynamic n) { n.Parent().Only(); }
         }",
    );
    let of = |m: &str| -> Vec<&str> {
        es.iter()
            .filter_map(|e| e.strip_prefix(&format!("A.{m} -> ")))
            .filter(|e| !e.starts_with("Mine.Mine"))
            .collect()
    };
    assert_eq!(of("F"), [""; 0]);
    assert_eq!(of("G"), [""; 0]);
    // What the tree implements, extends or passes in may be the value.
    assert_eq!(of("H"), ["Own.Handle medium"]);
    assert_eq!(of("I"), ["X.Tap medium"]);
    for m in ["J", "K", "L"] {
        assert_eq!(of(m), ["Mine.Only medium"], "{m}");
    }
}

#[test]
fn an_extension_of_a_sequence_takes_every_collection() {
    let es = edges(
        "namespace N;
         public static class X { public static void Each<T>(this IEnumerable<T> xs, int n) {} }
         public class Queue<T> { }
         public class A { List<Foo> l;
           void F(List<Foo> p) { p.Each(1); } void G() { l.Each(1); }
           void H() { var s = new HashSet<Foo>(); s.Each(1); }
           void I(Queue<Foo> q) { q.Each(1); } }",
    );
    for (m, want) in [("F", true), ("G", true), ("H", true), ("I", false)] {
        let got = es.contains(&format!("A.{m} -> X.Each medium"));
        assert_eq!(got, want, "{m}: {es:?}");
    }
}

#[test]
fn a_method_an_outside_base_may_declare_keeps_its_named_callee() {
    let es = edges(
        "using Org.Ext; namespace N;
         public interface ISvc : ICrud<Foo> { }
         public class Svc : ISvc { public void Update() {} }
         public class A { ISvc Svc { get; } void F() { Svc.Update(); } }",
    );
    assert!(
        es.iter().any(|e| e.starts_with("A.F -> Svc.Update")),
        "{es:?}"
    );
}

#[test]
fn type_arguments_call_the_method_beside_a_delegate_field() {
    let es = edges(
        "namespace N;
         public class Outer { static void Gen<T>() {}
           class In { Action<int> Gen; void F() { Gen<int>(); } void G() { Gen(1); } } }
         public class A { static void Loc<T>() {} void H(Action<int> Loc) { Loc<int>(); }
           void I(Action<int> Loc) { Loc(1); } }",
    );
    let want: BTreeSet<String> = ["Outer.In.F -> Outer.Gen high", "A.H -> A.Loc high"]
        .map(String::from)
        .into();
    assert_eq!(es, want);
}
