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

/// What an untyped value or another variable of the name leaves the reading
/// by name.
#[test]
fn an_unsettled_element_stays_a_guess() {
    for body in [
        "function t(xs: any[]) { xs.forEach(x => x.run()); }",
        "function t(xs: A[]) { { const xs = other(); xs[0].run(); } }",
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

/// A union gives a guess among its own parts.
#[test]
fn a_union_reaches_its_parts() {
    for body in [
        "function t(xs: (A | B)[]) { xs[0].run(); }",
        "function t(x: A | B | undefined) { x?.run(); }",
        "type U = A | B; function t(x: U) { x.run(); }",
        "function t(xs: A[], ys: B[]) { const z = xs[0] ?? ys[0]; z.run(); }",
    ] {
        check(body, EITHER);
    }
    check("function t(x: A & { n: number }) { x.run(); }", RUN);
}

const EITHER: &[&str] = &["A.run medium", "B.run medium"];
const B_RUN: &[&str] = &["B.run high"];

/// A test tells a union's part where it holds.
#[test]
fn a_test_narrows_a_union() {
    for body in [
        "function t(x: A | B) { if (x instanceof A) x.run(); }",
        "function t(x: A | B) { if (x instanceof B) { return; } x.run(); }",
        "function t(x: A | B) { if (!(x instanceof A)) throw 1; x.run(); }",
        "function t(x: A | B) { if (x instanceof B) {} else { x.run(); } }",
        "function t(x: A | B) { x instanceof A && x.run(); }",
        "function t(x: A | B) { return x instanceof A ? x.run() : 0; }",
        "function t(o: { x: A | B }) { if (o.x instanceof A) o.x.run(); }",
        "function t(x: any) { if (x instanceof A) x.run(); }",
        "function t(x: A | B) { while (x instanceof A) x.run(); }",
        "function t(x: A | B[]) { if (!Array.isArray(x)) x.run(); }",
        "function t(x: A | string) { if (typeof x !== 'string') x.run(); }",
        "function t(xs: (A | B)[]) { \
            xs.filter((x): x is A => x instanceof A)[0].run(); }",
    ] {
        check(body, RUN);
    }
    check(
        "function t(x: A | B) { if (!(x instanceof A)) x.run(); }",
        B_RUN,
    );
    check(
        "function is(x: any): x is A { return true; }\n\
         function t(x: A | B) { if (is(x)) x.run(); }",
        &["A.run high", "is high"],
    );
}

#[test]
fn a_literal_property_tells_a_union_s_part() {
    let types = "type U = { kind: 'a'; v: A } | { kind: 'b'; v: B };\n";
    for (body, want) in [
        ("function t(u: U) { if (u.kind === 'a') u.v.run(); }", RUN),
        ("function t(u: U) { if (u.kind !== 'a') u.v.run(); }", B_RUN),
        (
            "function t(u: U) { switch (u.kind) { case 'a': break; case 'b': u.v.run(); } }",
            B_RUN,
        ),
        ("function t(u: U) { u.v.run(); }", EITHER),
        (
            "function t(u: U) { if (u.kind === 'a' || q()) u.v.run(); }",
            EITHER,
        ),
    ] {
        check(&format!("{types}{body}"), want);
    }
}

/// Written again, seen from a function that runs later, or another variable:
/// the test says nothing.
#[test]
fn a_test_does_not_outlive_its_value() {
    for body in [
        "function t(x: A | B) { if (x instanceof A) { x = q(); x.run(); } }",
        "function t(x: A | B) { if (x instanceof A) { [x] = q(); x.run(); } }",
        "function t(x: A | B) { if (x instanceof A) { for (;;) { x.run(); x = q(); } } }",
        "function t(x: A | B) { if (x instanceof A) { q(() => x.run()); } x = q(); }",
        "function t(x: A | B) { if (x instanceof A) {} x.run(); }",
        "function t(x: A | B) { if (x instanceof A || q()) x.run(); }",
        "function t(o: { x: A | B }) { if (o.x instanceof A) { o.x = q(); o.x.run(); } }",
        "function t(o: { x: A | B }) { if (o.x instanceof A) { o = q(); o.x.run(); } }",
        "function t(x: A | B, y: A | B) { if (x instanceof A) y.run(); }",
        "function t(x: A | B) { try { if (!(x instanceof A)) throw 1; } catch {} x.run(); }",
    ] {
        check(body, EITHER);
    }
}

#[test]
fn a_base_class_s_type_arguments_are_followed() {
    let bases = "class ARepo extends Repo<A> {}\n\
        class Two<X, Y> extends Repo<Y> {}\n\
        class Swap<P> extends Two<B, P> {}\n\
        class Dflt<T = A> { one!: T }\n\
        interface IRepo<T> { find(): T[] }\n\
        interface AIRepo extends IRepo<A> {}\n";
    for (body, more) in [
        (
            "function t(r: ARepo) { r.find()[0].run(); }",
            "Repo.find high",
        ),
        (
            "function t(r: Swap<A>) { r.find()[0].run(); }",
            "Repo.find high",
        ),
        (
            "function t(r: AIRepo) { r.find()[0].run(); }",
            "IRepo.find high",
        ),
        ("function t(r: Dflt) { r.one.run(); }", "A.run high"),
        ("function t(r: ARepo) { r.one.run(); }", "A.run high"),
    ] {
        check(&format!("{bases}{body}"), &["A.run high", more]);
    }
}

/// Through `import * as`, re-exports and a package of the tree.
#[test]
fn a_namespace_import_s_values_are_typed() {
    let body = "export function t() { ns.list[0].run(); }\n\
        export async function u() { (await ns.all())[0].run(); }\n";
    for (index, import) in [
        (None, "import * as ns from './a';\n"),
        (
            Some("export * from './a';\n"),
            "import * as ns from './i';\n",
        ),
    ] {
        let mut files = vec![
            ("a.ts", TYPES.to_string()),
            ("b.ts", format!("{import}{body}")),
        ];
        files.extend(index.map(|i| ("i.ts", i.to_string())));
        let want = BTreeSet::from(["A.run high".to_string()]);
        assert_eq!(of(&files, "t"), want, "{import}");
        let want = ["A.run high", "all high"].map(str::to_string);
        assert_eq!(of(&files, "u"), BTreeSet::from(want), "{import}");
    }
}

/// A type alias that shares its name with a namespace, handed on by another
/// module.
#[test]
fn an_alias_beside_a_namespace_of_its_name_is_read() {
    let files = [
        (
            "g.ts",
            "export type Getter<T> = () => Promise<T>;\n\
             export namespace Getter { export function of() {} }\n",
        ),
        ("a.ts", "export class A { run() {} }\n"),
        (
            "i.ts",
            "export { Getter } from './g';\nexport * from './a';\n",
        ),
        (
            "b.ts",
            "import { A, Getter } from './i';\n\
             export async function t(g: Getter<A>) { (await g()).run(); }\n",
        ),
    ]
    .map(|(n, b)| (n, b.to_string()));
    assert_eq!(of(&files, "t"), BTreeSet::from(["A.run high".to_string()]));
}

/// `zap` is no method of a type a package declares; a class of the tree that
/// extends one of them may give it.
#[test]
fn a_value_of_an_outside_type_reaches_no_class_of_its_own() {
    let body = "import { Node } from 'ext';\n\
        function t(n: Node, ns: Node[]) { n.zap(); ns[0].zap(); }\n";
    let own = "class Mine { zap() {} }\n";
    let sub = "class Mine extends Node { zap() {} }\n";
    let got = of(&[("a.ts", format!("{body}{own}"))], "t");
    assert_eq!(got, BTreeSet::new());
    let got = of(&[("a.ts", format!("{body}{sub}"))], "t");
    assert_eq!(got, BTreeSet::from(["Mine.zap medium".to_string()]));
}

/// The methods of a literal a call is given for a parameter of an interface
/// type are that interface's; those of another literal are dead.
#[test]
fn a_literal_given_to_a_call_implements_the_parameter_s_type() {
    let td = TempDir::new().unwrap();
    let body = "interface Job { go(): void }\ninterface Opts { job: Job; all: Job[] }\n\
        function reg(j: Job) { j.go(); }\nfunction regAll(o: Opts) { o.job.go(); }\n\
        class Host { constructor(j: Job) { j.go(); } }\n\
        export function main() {\n\
        reg({ go() { one(); } });\n\
        regAll({ job: { go() { two(); } }, all: [{ go() { three(); } }] });\n\
        new Host({ go() { four(); } });\n\
        const idle = { go() { five(); } };\n}\nmain();\n\
        function one() {}\nfunction two() {}\nfunction three() {}\n\
        function four() {}\nfunction five() {}\n";
    fs::write(td.path().join("a.ts"), body).unwrap();
    let mut opts = RunOptions::new(vec![td.path().to_path_buf()]);
    opts.dead_code = true;
    let out = analyze(&opts).expect("analyze");
    let report = out.dead_code.expect("a dead-code report");
    let dead: BTreeSet<&str> = report
        .findings
        .iter()
        .map(|f| f.qualified_name.as_str())
        .filter(|n| ["one", "two", "three", "four", "five"].contains(n))
        .collect();
    assert_eq!(dead, BTreeSet::from(["five"]));
}

/// `new C()` runs a constructor of the file's own `C`, or of its base.
#[test]
fn a_class_without_a_constructor_is_no_other_file_s() {
    let other = "export class C { constructor() { this.a = 1; } }\n";
    let base = "export class Base { constructor() { this.b = 1; } }\n";
    for ext in ["js", "ts"] {
        let names = ["a", "b", "c"].map(|n| format!("{n}.{ext}"));
        for (own, want) in [
            (
                "class C { go() {} }\nexport function t() { new C(); }",
                &[][..],
            ),
            (
                "export function t() { class C { go() {} } return new C(); }",
                &[],
            ),
            (
                "import { Base } from './c';\nclass C extends Base {}\n\
                 export function t() { new C(); }",
                &["Base.constructor medium"],
            ),
        ] {
            let files = [
                (names[0].as_str(), own.to_string()),
                (names[1].as_str(), other.to_string()),
                (names[2].as_str(), base.to_string()),
            ];
            let want = want.iter().map(|w| w.to_string()).collect();
            assert_eq!(of(&files, "t"), want, "{own}");
        }
    }
}

/// A name another function binds is not bound here, and another file's class
/// in a function is reached by an imported name alone.
#[test]
fn a_bare_name_is_read_in_its_own_scope() {
    let module = "export class Ghost { constructor() { this.a = 1; } }\n";
    let inner = "!function () { class Ghost { constructor() { this.a = 1; } } }();\n";
    let calls = "import x from 'y';\nexport function u(Ghost) { return Ghost; }\n\
        export function t() { return new Ghost(); }\n";
    let bound = "function t(Ghost) { return new Ghost(); }\n";
    for (caller, target) in [(calls, module), (calls, inner), (bound, inner)] {
        let files = [("a.js", caller.to_string()), ("b.js", target.to_string())];
        assert_eq!(of(&files, "t"), BTreeSet::new(), "{caller}{target}");
    }
    // A script's class is global.
    let files = [
        ("a.js", "function t() { return new Ghost(); }\n".to_string()),
        ("b.js", module.replace("export ", "")),
    ];
    let want = BTreeSet::from(["Ghost.constructor medium".to_string()]);
    assert_eq!(of(&files, "t"), want);
}

/// Jest's stand-in for a package is not that package.
#[test]
fn a_mock_of_a_package_is_not_its_module() {
    let td = TempDir::new().unwrap();
    let class = "export class P { static get(): P { return new P(); } go() {} }\n";
    let user = "import { P } from 'pkg';\n\
        export function t() { const p = P.get(); p.go(); }\n";
    for (name, body) in [
        ("__mocks__/pkg.ts", class),
        ("modules/pkg/src/index.ts", class),
        ("modules/pkg/package.json", "{\"name\": \"pkg\"}"),
        ("src/a.ts", user),
    ] {
        let path = td.path().join(name);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, body).unwrap();
    }
    let g = analyze(&RunOptions::new(vec![td.path().to_path_buf()]))
        .expect("analyze")
        .graph;
    let mock = |id: &cgg_core::CallableId| {
        let file = &g.files[&g.callables[id].file];
        file.path.to_string_lossy().contains("__mocks__")
    };
    let sure = cgg_core::Confidence::High;
    assert!(!g.edges.iter().any(|e| {
        e.confidence == sure && g.callables[&e.src].qualified_name == "t" && mock(&e.dst)
    }));
}
