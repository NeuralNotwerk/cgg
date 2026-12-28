//! TypeScript: calls on values typed by the declarations they are read
//! through (elements, members, results, lambda parameters, type parameters),
//! and JS/TS static methods and class expressions.

use std::collections::BTreeSet;
use std::fs;

use cgg::{RunOptions, analyze};
use tempfile::TempDir;

const TYPES: &str = "export class A { run() {} next(): A | undefined { return undefined }\n\
      static make(): A[] { return []; } }\n\
    export class B { run() {} }\n\
    export class Sub extends A { run() {} }\n\
    export type As = A[]; export type Gen<T> = { items: T[] };\n\
    export const list: A[] = [];\n\
    export async function all(): Promise<A[]> { return []; }\n\
    export function first<T extends A>(xs: T[]): T { return xs[0]; }\n\
    export class Repo<T> { find(): T[] { return []; } one!: T; }\n\
    export interface Ctx { xs: ReadonlyArray<A>; get(k: string): A | null; by: { [k: string]: A } }\n";

/// The distinct `callee confidence` of the function `t` in `body`, with
/// [`TYPES`] in the same file or imported from another.
fn callees(body: &str) -> [BTreeSet<String>; 2] {
    let names = "A, B, Sub, As, Gen, list, all, first, Repo, Ctx";
    let one = vec![("a.ts", format!("{TYPES}{body}"))];
    let two = vec![
        ("a.ts", TYPES.to_string()),
        ("b.ts", format!("import {{ {names} }} from './a';\n{body}")),
    ];
    [one, two].map(|files| of(&files, "t"))
}

fn of(files: &[(&str, String)], caller: &str) -> BTreeSet<String> {
    let td = TempDir::new().unwrap();
    for (name, body) in files {
        fs::write(td.path().join(name), body).unwrap();
    }
    let g = analyze(&RunOptions::new(vec![td.path().to_path_buf()]))
        .expect("analyze")
        .graph;
    let edges = g.edges.iter();
    edges
        .filter(|e| g.callables[&e.src].qualified_name == caller)
        .map(|e| {
            let to = &g.callables[&e.dst];
            let line = to.start_line;
            let sure = format!("{:?}", e.confidence).to_lowercase();
            match files.len() {
                1 if files[0].0.starts_with("line") => {
                    format!("{}:{line} {sure}", to.qualified_name)
                }
                _ => format!("{} {sure}", to.qualified_name),
            }
        })
        .collect()
}

#[track_caller]
fn check(body: &str, want: &[&str]) {
    let want: BTreeSet<String> = want.iter().map(|w| w.to_string()).collect();
    for got in callees(body) {
        assert_eq!(got, want, "{body}");
    }
}

const RUN: &[&str] = &["A.run high"];
const GUESS: &[&str] = &["A.run medium", "B.run medium", "Sub.run medium"];

#[test]
fn an_element_has_the_type_its_collection_declares() {
    for body in [
        "function t(xs: A[]) { xs[0].run(); }",
        "function t(xs: As) { xs[0]!.run(); }",
        "function t(xs: Array<A | undefined>) { xs[0]?.run(); }",
        "function t(xs: readonly A[]) { for (const x of xs) x.run(); }",
        "function t(xs: Set<A>) { for (const x of xs) x.run(); }",
        "function t(m: Map<string, A>) { m.get('k')!.run(); }",
        "function t(m: Map<string, A>) { for (const [, v] of m) v.run(); }",
        "function t(m: Map<string, A[]>) { m.get('k')?.forEach(x => x.run()); }",
        "function t(r: Record<string, A>) { r['x'].run(); Object.values(r)[0].run(); }",
        "async function t(p: Promise<A[]>) { (await p)[0].run(); }",
        "function t(o: { items: A[] }) { o.items[0].run(); }",
        "function t({ items: [x] }: Gen<A>) { x.run(); }",
        "function t(g: Gen<A>) { g.items[0].run(); }",
        "function t(xs: A[][]) { xs[0][1].run(); xs.flat()[0].run(); }",
        "function t() { list[0].run(); }",
        "function t(r: Repo<A>) { r.one.run(); }",
        "function t(xs: A[]) { let x = xs[0]; while (x) { x.run(); x = x.next()!; } }",
        "function t(c: Ctx) { c.xs[0].run(); c.by['z'].run(); }",
    ] {
        let mut want = RUN.to_vec();
        want.extend(body.contains("next").then_some("A.next high"));
        check(body, &want);
    }
}

#[test]
fn a_lambda_parameter_has_the_element_type() {
    for body in [
        "function t(xs: A[]) { xs.forEach(x => x.run()); }",
        "function t(xs: A[]) { xs.filter(x => x).map((x) => { x.run(); }); }",
        "function t(xs: A[]) { xs.find(x => !!x)!.run(); }",
        "function t(xs: A[]) { xs.sort((a, b) => { b.run(); return 0; }); }",
        "function t(xs: A[]) { xs.reduce((n, x) => { x.run(); return n; }, 0); }",
        "function t(m: Map<string, A>) { m.forEach((v) => v.run()); }",
        "function t(s: Set<A>) { s.forEach(function (v) { v.run(); }); }",
        "function t(xs: A[]) { xs.map(x => [1, x] as const).forEach(([, x]) => x.run()); }",
    ] {
        check(body, RUN);
    }
}

#[test]
fn a_result_has_the_type_its_function_declares() {
    check(
        "function t() { A.make()[0].run(); }",
        &["A.make high", "A.run high"],
    );
    check(
        "async function t() { for (const x of await all()) x.run(); }",
        &["A.run high", "all high"],
    );
    check(
        "function t(r: Repo<Sub>) { r.find()[0].run(); }",
        &["Repo.find high", "Sub.run high"],
    );
    check(
        "function t(c: Ctx) { c.get('q')!.run(); }",
        &["A.run high", "Ctx.get high"],
    );
}

/// What a call chooses, a union or an untyped value leaves the reading by
/// name.
#[test]
fn an_unsettled_element_stays_a_guess() {
    for body in [
        "function t(xs: (A | B)[]) { xs[0].run(); }",
        "function t(xs: any[]) { xs.forEach(x => x.run()); }",
        "function t(xs: A[]) { { const xs = other(); xs[0].run(); } }",
        "function t(xs: A[], ys: B[]) { const z = xs[0] ?? ys[0]; z.run(); }",
        "function t(xs: A[]) { xs.filter((x): x is Sub => true)[0].run(); }",
        "function t(xs: A[]) { let x = xs[0]; x = new B(); x.run(); }",
        "function t(xs: A[], ys: B[]) { let x = xs[0]; for (x of ys) x.run(); }",
        "function t(xs: A[]) { try {} catch (xs) { xs[0].run(); } }",
    ] {
        check(body, GUESS);
    }
    let mut want = GUESS.to_vec();
    want.push("first high");
    check("function t(xs: Sub[]) { first(xs).run(); }", &want);
}

#[test]
fn a_built_in_value_has_no_method_of_the_tree() {
    check("function t(xs: string[]) { xs[0].run(); xs.run(); }", &[]);
    let added = "String.prototype.zap = function () {};\n\
        function t(xs: string[]) { xs[0].zap(); }";
    check(added, &["zap medium"]);
}

/// A `Map` or a `Set` the file declares or imports is that one.
#[test]
fn a_class_named_like_a_built_in_type_is_the_tree_s() {
    let map = "export class Map { get(k: string): Z { return new Z(); } }\n\
        export class Z { run() {} }\nexport class A { run() {} }\n";
    let body = "export function t(m: Map) { m.get('a').run(); }\n";
    let import = "import { Map } from './a';\n";
    for files in [
        vec![("a.ts", format!("{map}{body}"))],
        vec![
            ("a.ts", map.to_string()),
            ("b.ts", format!("{import}{body}")),
        ],
    ] {
        let want = ["Map.get high", "Z.run high"].map(str::to_string);
        assert_eq!(of(&files, "t"), BTreeSet::from(want));
    }
    // A package's: nothing is known of its elements.
    let outside = "import { Set } from 'immutable';\n\
        function t(s: Set<A>) { for (const x of s) x.run(); }\n";
    let got = of(&[("a.ts", format!("{map}{outside}"))], "t");
    let want = ["A.run medium", "Z.run medium"].map(str::to_string);
    assert_eq!(got, BTreeSet::from(want));
}

#[test]
fn a_type_parameter_has_its_bound_in_its_own_code() {
    check(
        "function t<T extends A>(x: T, ys: T[]) { x.run(); ys[0].run(); }",
        RUN,
    );
    check("function t<A>(xs: A[]) { xs[0].run(); }", GUESS);
    let class =
        "class H<T extends A> { constructor(private x: T) {} go() { this.x.run(); } }";
    for files in [
        vec![("a.ts", format!("{TYPES}{class}"))],
        vec![
            ("a.ts", TYPES.to_string()),
            ("b.ts", format!("import {{ A }} from './a';\n{class}")),
        ],
    ] {
        assert_eq!(
            of(&files, "H.go"),
            BTreeSet::from(["A.run high".to_string()])
        );
    }
}

#[test]
fn this_in_a_static_method_is_the_class() {
    let class = "class S {\n static b() {}\n b() {}\n static t() { this.b(); }\n\
        i() { this.b(); }\n static f = () => { this.b(); }\n}\n\
        class U extends S { static u() { super.b(); } v() { this.b(); } }\n\
        function c() { S.b(); }\nfunction d() { new S().b(); }\n";
    for name in ["line.js", "line.ts"] {
        let files = [(name, class.to_string())];
        for (caller, line) in [
            ("S.t", 2),
            ("S.f", 2),
            ("U.u", 2),
            ("c", 2),
            ("S.i", 3),
            ("U.v", 3),
            ("d", 3),
        ] {
            let want = BTreeSet::from([format!("S.b:{line} high")]);
            assert_eq!(of(&files, caller), want, "{caller} in {name}");
        }
    }
}

#[test]
fn a_class_expression_has_the_name_of_its_variable() {
    let lib = "export const C = class { go() {} static mk() { return new C(); } };\n\
        export const D = class Named { go() {} };\nexport class E { go() {} }\n";
    let body = "export function t() { new C().go(); C.mk(); }\n\
        export function u() { const d = new D(); d.go(); }\n";
    let import = "import { C, D } from './a';\n";
    for files in [
        vec![("a.ts", format!("{lib}{body}"))],
        vec![
            ("a.ts", lib.to_string()),
            ("b.ts", format!("{import}{body}")),
        ],
        vec![("a.js", format!("{lib}{body}"))],
    ] {
        let want = ["C.go high", "C.mk high"].map(str::to_string);
        assert_eq!(of(&files, "t"), BTreeSet::from(want));
        assert_eq!(
            of(&files, "u"),
            BTreeSet::from(["Named.go high".to_string()])
        );
    }
}

/// A minified file's one-letter variables name no class: `new O()` in one
/// bundle does not reach a class another bundle holds in its own `O`.
#[test]
fn a_class_expression_in_a_minified_file_has_no_name() {
    let pad = format!("var pad = \"{}\";\n", "x".repeat(2100));
    let class = "var O = class { constructor() { this.a = 1; } go() {} };\n";
    let user = "function t(f) { return new O(f); }\n";
    let minified = vec![
        ("a.js", format!("{pad}{class}")),
        ("b.js", format!("{pad}{user}")),
    ];
    assert_eq!(of(&minified, "t"), BTreeSet::new());
}
