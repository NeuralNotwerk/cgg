# typescript

> 0.17.1 (`integrate/0171`, 2026-12-08): an assigned `x = require('m')` is scoped to the function local or parameter it writes (§04). Evidence: the `typescript` rows of `crates/cgg/tests/scoped_imports.rs`.
>
> Re-checked against 0.17.0 (2026-12-08): `nestjs-middleware` shipped in 0.16.0 (87 rules), synthetic nodes carry `synthetic_kind` (0.16.0), a `require` bound inside a function or block applies only there (0.16.1), inheritance fan-out resolves a base through the file's imports before its name (0.16.1; not under a `.`/`./x` root, §16), and `-t json` edges below `high` carry an `uncertain` cause (0.17.0). `file:line` citations were moved with the code through the 0.15.1→0.17.0 diff; ones marked as drifted before still may be.
>
> Re-checked against 0.15.1 (2026-12-04): `this.<field>` receivers are typed from typed fields, parameter properties, `new T()` initializers and `inject(T)` (0.15.0), JSX elements naming a component are calls (0.15.0), Next.js, Koa, Socket.IO and tRPC enumerate and GraphQL resolver maps are entered, client/server channels link TS clients to servers, tsconfig `paths` targets are read, and the rule count is 86.
>
> Revised 2026-11-25 against cgg 0.13.3: calls now carry arity (overload narrowing), annotated and constructed locals type receivers, class fields holding functions are methods, `super(…)` and value references (including `bind` and JSX attributes) are recorded, `override` is an attribute, test callbacks enter through the JS/TS harness rules, unreachable regions are consumed, `ts-node` scripts are TypeScript, and the lowercase-name guess is medium. `file:line` citations not otherwise revised date from the 0.11.0 audit and may have drifted.

The TypeScript plugin (`TypeScriptPlugin`, `crates/cgg-lang/src/plugins/typescript.rs`, 372 lines at 0.17.0 including tests) is a thin wrapper. It owns detection, grammar choice and the `signals()` manifest, and hands extraction to the JavaScript plugin's `JsWalker` (`plugins/javascript.rs`, 2,602 lines at 0.17.0; typescript.rs:85-86). The walker ignores type annotations, so TypeScript extracts exactly what JavaScript extracts. A few node kinds exist only in TypeScript and the walker handles them: `interface_declaration`, `abstract_class_declaration`, `method_signature`/`abstract_method_signature`, `import_require_clause`, `export =` and `accessibility_modifier`.

Grammar and resolver:

- **Grammar.** The `tree-sitter-typescript` crate from crates.io, `= "0.23"` (Cargo.toml:85). Nothing is vendored. The plugin has two grammars: `LANGUAGE_TYPESCRIPT` for `.ts`/`.mts`/`.cts` and `LANGUAGE_TSX` for everything else (typescript.rs:44-62).
- **Resolver.** There is no TypeScript-specific resolver kind. Resolution goes through the generic intra-file and cross-file passes. Many arms are written `"javascript" | "typescript"`: intra_file.rs:53, 125, 368; cross_file.rs:397, 1824, 4983, 5679, 6468, 6688; heads.rs:110, 486, 690; modules.rs:190, 266.

Declared signals (typescript.rs:33-42): `unreachable`, `dyn_uses`, `attributes`, `impls` and `value_refs`. The plugin does **not** declare `visibility`, `exports` or `test_defs`. The dead-code capability table at runtime matches this: `visibility: none, exports: none, test_tagging: none, max_confidence: medium` (fixture f5).

Fixtures: every `fN` cited below lives under `<scratch>/parity/typescript/fN/`. Each was run with `target/release/cgg . -t json -o out.json` (plus the flags named) and read from `out.json` and `out.json.audit.json`.

## 01. Detection & parsing

**Supported**

- **Extensions `.ts`, `.tsx`, `.mts`, `.cts`** (typescript.rs:22-24).
  - Fixture f6: `a.mts` is detected via `extension:.mts` and `b.cts` via `extension:.cts`.
  - detect.rs:683-684 test table has `("e.ts","typescript")` and `("f.tsx","typescript")`.
- **Shebangs `ts-node`, `tsx`, `deno`, `bun`** (typescript.rs:25-27). Since WS25 the interpreter is the program's basename (or the first operand after `env`) and must equal a keyword, so `ts-node` is no longer claimed by JavaScript's `node`. Fixture (0.13.3) f3: `#!/usr/bin/env ts-node` → `typescript`, `shebang:ts-node`.
  - Fixture f6: `#!/usr/bin/env -S deno run` is detected as `shebang:deno`, and `#!/usr/bin/env bun` as `shebang:bun`.
- **Per-file grammar** via `ts_language_for` (typescript.rs:54-62). `.ts`/`.mts`/`.cts` use the TypeScript grammar, so `<Foo>x` is a type assertion and `<T>(x) => x` is a generic arrow. `.tsx` and any other extension use TSX.
  - Test: `ts_files_use_the_typescript_grammar` (typescript.rs:141).
  - Fixture f6: `gen.ts` with `const r = <T,>(x: T) => x` and `<Foo>bar` parses with status `ok`, and `caller2 -> g` and `caller2 -> r` resolve at `high`.
- **Parse errors are tolerated.** The file is still extracted with `parse_status = "error"`. This is generic behaviour (cgg/src/lib.rs ~457).
- **Depth skip.** A tree deeper than `MAX_TREE_DEPTH` = 4000 is skipped as `TooDeep` (cgg/src/lib.rs:157, 454). This is generic.
- **Minified handling.**
  - `locals::collect` is skipped when any line is over 2,000 bytes (`MINIFIED_LINE_BYTES`, cgg/src/lib.rs:161).
  - JS/TS lexical narrowing is applied only when locals were read (intra_file.rs:366-369).
  - `--skip-minified` (walker) drops `*.min.js`-style files. That walker test is JS-named (cgg-walk/src/lib.rs:564-643).
- **Built-in deny of `node_modules`** (cgg-walk/src/lib.rs:50).
- **`tsconfig.json`/`jsconfig.json`, `package.json`, `deno.json(c)` and `jsr.json`** are read per file for package names and alias keys (`manifest::js_module_manifest`, manifest.rs:230-287). JSON-with-comments is accepted (`read_jsonc`, manifest.rs:439; test `jsonc_comments_and_trailing_commas`).

**Not supported / partial**

- **No content detection.** Nothing sniffs TypeScript inside `.js` or extensionless files.
- **No re-parse fallback.** There is nothing like C#'s `#if` blanking. A `.tsx` file that uses `<T>x` assertions or `<T>(x)=>` generics (illegal in TSX) is parsed as an error.
- **`.d.ts` files are walked**, but their `declare` items produce no callables (see §02).
- **`.vue`, `.svelte` and `.astro` single-file components are not parsed.** The rule gaps say so (rules.rs:11556 `vue`, 11590 `svelte`, 1943 `astro`).

## 02. Callables extracted

All shapes below were confirmed by fixture f1 (`shapes.ts`) unless another fixture is named. Qualified names are formed by `JsWalker::qn`, which joins the class/interface scope stack with `.` (javascript.rs:152-158). Qualified names carry **no module or file path**: a top-level `plain` is just `plain`, and `Box.run` is just `Box.run`.

**Supported**

- `function plain(a: number) {}` → `FreeFunction` `plain` (`record_function`, javascript.rs:285).
- `function* gen(){}` and `async function f(){}` → `FreeFunction` (`generator_function_declaration`, javascript.rs:164).
- `const arrow = (x: string) => x`, `const fexpr = function named(){}`, `let g = function*(){}` → a `FreeFunction` named after the variable (`try_record_named_fn`, javascript.rs:474). Only the `arrow_function`, `function_expression` and `generator_function` value kinds count.
  - Fixture f1: `fexpr` is recorded and `named` is not.
- **Overloaded functions.** `function over(a: string): void; function over(a: number): void; function over(a: any) {...}` gives one callable, `over`, for the implementation body only. The overload signatures (`function_signature`) are not definitions (fixture f1: one `over`, line 9).
- **Class members** (`record_method`, javascript.rs:820):
  - `constructor` → `Constructor`.
  - `get x()` / `set x()` → `Property`. Fixture f1 records two `Box.size` entries, one for the getter and one for the setter.
  - `static make()` → `StaticMethod`.
  - Others → `InherentMethod`. This covers `async *iter()`, `#secret()` (qn `Box.#secret`), computed `[Symbol.iterator]()` (qn `Box.[Symbol.iterator]`) and string-named `"quoted name"()` (qn `Box."quoted name"`).
  - Test: `class_with_types` (typescript.rs:233).
- **Class fields holding functions** (`handler = () => {…}`, `static make = function(){}`, `private save = (x) => {…}`) are methods of the class (WS22). Fixture (0.13.3) f1: `K.handler` is a `method` and `K.handler -> K.hook` is high.
- **Test callbacks** of `describe`/`it`/`test`/hooks in test files are `handler_at_<line>` closures (§11).
- **Class expressions.** `const C2 = class Inner { m2(){} }` gives `Inner.m2`. The scope is the class's own name, not the variable (fixture f1).
- **`abstract class`** (`abstract_class_declaration`, javascript.rs:170) owns its members. `abstract draw(): void;` → `TraitMethod` with attribute `abstract` (`record_signature`, javascript.rs:361).
- **Interface methods.** `interface Shape { area(): number; }` → `Shape.area`, `TraitMethod`, attributes `["abstract"]`, `vis = Public` (javascript.rs:195-223). Interface properties (`size: number`, `cb: () => void`) are not callables.
  - Test: `interface_and_abstract_members_are_bodiless_declarations` (typescript.rs:338).
- **Object-literal members.**
  - `{ m() {} }` → `m` (InherentMethod) and `{ get g() {} }` → `g` (Property). Neither has an owner: the qn is `m`, not `obj.m`, because `method_definition` is recorded with the current class scope, which is empty here (fixture f1).
  - `{ p: function pn() {} }` → `pn` (`extract_named_fn_child` on `pair`, javascript.rs:262, 1117).
- **Named function expressions.**
  - Returned: `return function retNamed() {}` → `retNamed` (javascript.rs:262).
  - Passed as an argument: `defineGetter(o, 'x', function name(){})` → `name` (`extract_named_fn_args`, javascript.rs:1163).
- **CommonJS assignment.** `exports.cjs = function cjsFn(){}` → `cjs`, and `module.exports.other = () => 1` → `other`. Chained `a.b = c.d = function(){}` also works (`extract_assignment_fn`, javascript.rs:985). Fixture f1.
- **Nested functions.** `function outer(){ function inner(){} const innerArrow = () => inner(); }` → `inner` and `innerArrow`. Each is its own node, and the qn is **not** prefixed by `outer`.
- **Local arrows inside a method** get the *class* scope. In fixture f8, `const helper = () => 1` inside `Holder.act` became the callable `Holder.helper`.
- **Synthesized inline handlers.** `app.post('/users', (req,res) => {...})` → `NamedClosure` `handler_at_<line>` with attribute `synthetic` (since 0.16.0 `-t json` also gives it `synthetic_kind: "closure"`; its entry node is `"entry"`; fixture 0.17.0 `b/typescript/syn`). This happens only when the callee's last segment is a registrar verb of some TypeScript rule and the call has the registration shape (`extract_inline_handler`, javascript.rs:2012). Fixture f5: `handler_at_6`.
- **Decorators** on methods and functions are collected as attributes (`attrs::collect_with_preceding`, javascript.rs:344). Fixture f1: `Decorated.onClick` has `["@HostListener('click')"]`.
- **Base types** from `extends`/`implements` (`attrs::base_types`, attrs.rs:187) are copied onto each member's `DefRecord::base_types`.
  - Test: `A.draw` has `base_types == ["B","Shape","L<X>"]` (typescript.rs:313).
- **Class-member visibility** (`class_member_vis`, javascript.rs:2150):
  - `private`/`protected`/`public` → `Vis::Private`/`Protected`/`Public`.
  - `#name` → `Private`.
  - No modifier → `Public`.
  - Free functions and object-literal members → `Unknown`.
  - `DefRecord::visibility` (the native token) is deliberately left empty.
  - Tests: `class_member_visibility_is_read_from_the_grammar` (typescript.rs:254) and `functions_and_object_methods_have_no_visibility` (typescript.rs:301).

**Not supported / partial** (all from fixture f1 unless noted)

- **Object-literal arrow properties** (`{ q: () => 1 }`) are not extracted.
- **`namespace NS { export function inNs(){} }` and `module M {}`.** The members are extracted, but the namespace is not a scope, so the qn is `inNs`, not `NS.inNs`. Consequence in fixture f8: `NS.inNs()` is unresolved with `candidates-in-other-files` even though the definition is in the same file.
- **Ambient declarations** (`declare function ambient(...)`, all of `.d.ts`), overload signatures and class method overload signatures (`method(): void;` in a class body) are not extracted (javascript.rs:214-223 accepts `method_signature` only inside `interface_body`).
- **`enum`** produces nothing.
- **Type aliases with method members** (`type T = { z(): void }`) are deliberately not extracted (test at typescript.rs:318-319).
- **Class nodes.** cgg mints no node for a class and writes no `ClassDecl`/`class_fields` for TypeScript; since 0.15.0 each class's typed fields are recorded as `this.<field>` local types of its methods (`record_this_fields`, §05).
- **Nested qualified names** do not include the enclosing function, so same-named nested helpers in one file share a qn (fixture f10: `inner` twice).

## 03. Call-site forms

Calls are recorded by `record_call` (javascript.rs:1911) for `call_expression` and `new_expression`. The callee must be either an `identifier` (bare) or a `member_expression` (receiver.method). Any other callee kind returns without recording (javascript.rs:1250).

**Supported**

- **Bare.** `helper(1)` → `RefRecord{name:"helper"}`. Fixture f2 line 31: `calls -> helper` at `high` via an import.
- **Method.** `obj.run()` → name `run`, receiver hint `obj`. Test: `call_expressions` (typescript.rs:326).
- **Deep receivers.** `a.b.c.deep()` → receiver hint `a.b.c`. Fixture f14: bound by name to the free function `deep` at `medium`.
- **Constructor.** `new Box(1)` is recorded with the name `Box` (the `constructor` field). It resolves to `Box.constructor` through step 6 (`constructor_names` → `["constructor"]`, cross_file.rs:426).
  - Fixture f1: `Box.make -> Box.constructor` at `medium`.
  - A class with no constructor gives `class-without-explicit-init` (fixture f2).
- **Receiver shapes are peeled** by `receiver::peel` (javascript.rs:1222-1236). The tables are in receiver.rs:60-69 and 170-205.
  - Kept as a value: `(f).m()`, `(await p).m()`, `f!.m()` (`non_null_expression`).
  - Typed: `(o as Foo).m()`, `(<Foo>o).m()` (`type_assertion`) and `new Foo().m()` set `typed_receiver = true`, receiver `Foo`.
  - Tests: `typescript_as_assertion_and_new` (receiver.rs:491) and `ts_type_assertions_parse_and_type_their_receiver` (crates/cgg/tests/resolve.rs:3177). Fixture f2 lines 24, 25 and 27 are `high`.
- **Optional chaining.** `this?.m()` → `P.m` at `high` (fixture f14), and `makeService()?.stop()` is recorded (fixture f2).
- **Chained calls.** `makeService().run()` records both calls, but the inner call's return type is **not** used for the outer one, so `run` fans out (fixture f2 line 41: `Service.run` + `Other.run`, medium).
- **Explicit generics.** `helper<number>(5)` is recorded under the bare name, read from the tree (fixture f2 line 40: `high`).
- **Tagged templates.** `` sql`select 1` `` is recorded as a call to `sql` (fixture f14: `high`).
- **IIFE body calls.** `(async () => { await later(); })()` attributes `later()` to the enclosing callable (fixture f14).
- **Decorator calls.** `@Component({...})` and `@HostListener('click')` are recorded as bare calls (fixture f1 audit: `Component`, `Input` and `HostListener` in `external_calls`).
- **Registrar arguments** (`registrar::capture`, registrar.rs:424, called at javascript.rs:1273). Gated on the call's last segment being a registrar verb of a TypeScript rule (`registrar_verbs_for("typescript")`, rules.rs ~11915).
  - The verbs are: `get`, `post`, `put`, `delete`, `patch`, `head`, `options`, `all`, `use`, `route`, `on`, `once`, `addListener`, `prependListener`, `prependOnceListener`, `Worker`, `Piscina`, `process`, the Electron `ipcMain.*`/`app.on` set, `addEventListener`, `serve`, `middy`, `Function`/`NodejsFunction`/…, the Azure/GCP/Firebase trigger verbs, `notFound`, `onError`, `registerComponent`, …, the restify `del`/`opts`/`pre`.
  - Identifier arguments become value refs (`VALUE_REF_HINT`). String arguments become string refs, with the first string being the route.
  - Fixture f7 with `--reference-edges`: `app.get('/a', h1)`, `em.on('evt', h2)` and `process.on('exit', h3)` give `reg -> h1/h2/h3` as `Via::Reference`, `medium`.
- **Arity** (WS28). Every TypeScript call and `new` records `RefRecord::arity`; a spread leaves it unknown. TypeScript is in `OVERLOAD_ARITY_LANGS` (type_hints.rs:2635), and `accepts_arity` reads optional `x?:`, rest parameters and `this:` (which takes no argument). Fixture (0.13.3) f2: `interface I { m(a: string): void; m(a: string, b: number): void }`, then `x.m("a")` and `x.m("a", 1)` through `x: I` each bind their one overload at high; `x.m(...[])` binds both at medium.
- **`super(…)`** in a constructor (WS21) resolves through the base chain to the base constructor. Fixture (0.13.3) f1: `K.constructor -> P.constructor` high.
- **Value references** (WS26), recorded under `--reference-edges` or `--dead-code` exactly as in JavaScript (the walker is shared; see `javascript.md` §03): arguments, array elements, object values and shorthand, assignment/declarator/field values, `export default`, `return`, arrow bodies, JSX attributes, and bound functions (`f.bind(x)`, `this.m.bind(this)`). Fixture (0.13.3) f1: `const al = helper` gives `ts -> helper` (reference, high).
- **Member-read aliases** (`const f = obj.load; f()`) are rewritten to `obj.load()` and typed like any receiver (`cgg_lang::member_aliases`).

**Not supported / partial**

- **Element access calls** (`obj['run']()`), call-on-call (`fnReturningFn()()`'s outer call), `new (getCls())()` and dynamic `import('./m')` are not recorded as calls because the callee is not an identifier or member expression (fixtures f2 and f17). In fixture f8, `import('./lazy').then(m => m.lazyFn())` only gave `lazyFn` at `medium`, by name.
- **`helper.call(null, 1)` / `.apply`** are recorded as a call to `call` on receiver `helper`. They never reach `helper` (fixture f2: external `call`). `.bind` in a value position is a reference (above).
- **A local alias of a function** (`const al = helper; al(1)`) gives only a reference edge to `helper`, never a call edge (fixture f1, 0.13.3).
- **JSX elements** (0.15.0) naming a component are calls of it (fixture: `<Inner />` → `Outer -> Inner` high). JSX attribute values (`onClick={this.clicked}`) are references since WS26. `.tsx` is parsed with the TSX grammar, so `<T>x` assertions are misread there.
- **Paren-less calls**, call operators (`call_operator_names` has no JS/TS entry; cross_file.rs:405) and kwargs: not applicable or none.

## 04. Imports & module resolution

**Import forms recorded** (javascript.rs:521-936)

- `import { a, b as c } from './m'` → `from-import`, alias `a, b as c`.
- `import d from './m'` → `from-import`, alias `default as d`.
- `import * as ns from './m'` → `import`, alias `ns`.
- `import './side'` → `import` with an empty alias.
- `import type { T } from './t'` → same as a value import. Test: `import_from_captured` (typescript.rs:317).
- `import x = require('./m')` → `import`, alias `x`. Test: `import_equals_require_binds_the_module` (typescript.rs:174). Fixture f15: `lib.cjsFn()` is `high`.
- `const x = require('m')` / `const {a, b: c} = require('m')` / `x = require('m')` (CommonJS, javascript.rs:521, 565).
- **Scoped `require`** (0.16.1, shared JS walker): a `const`/`let` `require` inside a block binds only in that block, a `var` one in its function (`try_record_require`, javascript.rs:1143-1153); a module-level one binds the file. Fixture (0.17.0, `b/typescript/scoped`, the `scoped_imports.rs` row): `a` → `m.ts` `f` high, `b` → `n.ts` `f` high, no cross edges. Since 0.17.1 an assigned `x = require('m')` is scoped to the function local or parameter it writes (javascript.md §04; second `typescript` row of `scoped_imports.rs`).
- **Re-exports.**
  - `export * from`, `export * as ns from` and `export { a as b } from` → `re-export` (plus an `import` record) (`record_reexport`, javascript.rs:802).
  - `export { a, b as c }` and `export default foo|function foo|class|new Api()` → `local-export`.
  - `export = value` → default export. Test: `export_assignment_is_the_default_export` (typescript.rs:187).
  - An unreadable default becomes `<value> as default` (`UNKNOWN_EXPORT`). Test: `unreadable_default_exports_are_marked_unknown`.
- **CommonJS exports.** `module.exports = …` / `exports.k = …` → `local-export`/`re-export` (`try_record_cjs_export`, javascript.rs:1558). Test: `local_exports_and_commonjs_exports_are_recorded`.
- **Package records** (`FileFacts::packages`, typescript.rs:79-84, `push_package_name` javascript.rs:95):
  - the nearest `package.json` name;
  - every ancestor `deno.json`/`deno.jsonc`/`jsr.json` name and its local import-map keys;
  - the nearest `tsconfig.json`/`jsconfig.json` `compilerOptions.paths` keys, following a relative `extends` chain (bounded depth; manifest.rs:388-421);
  - `package-name` and `package-export` (from the `exports` map) import records.
  - Test: `js_names_from_package_deno_and_tsconfig` (manifest.rs:563).

**Resolution**

- **Module-scoped resolution** (`modules.rs`, JS/TS share `add_js_file`, `js_resolve` and `resolve_js`; modules.rs:266, 479, 1727).
  - **Relative specifiers** are probed with extensions in the order `ts, tsx, js, jsx, mjs, cjs, mts, cts`, then `index.*`. `./svc.js` written in a `.ts` source maps to `svc.ts` (`js_probe`, modules.rs:868).
  - **Workspace packages by name** resolve to `index`, `mod`, `src/index` or `src/mod`, or to a sub-path. The `exports` map sub-path names its file. Tests: `js_workspace_package_resolves_through_its_root` (cross_file.rs:15527) and `js_exports_map_subpath_names_its_file` (12970).
  - **Path aliases** (`@/`, `~`, `#`, `$`, tsconfig `paths` prefixes, Deno `/x`) are matched by path suffix with nearest-importer ranking. Test: `js_alias_prefers_the_module_nearest_the_importer` (12409). Fixture f8: `import { coreFn } from '@core/svc'` → `coreFn` at `high`.
  - **Bare specifiers** match only whole and only inside the importer's own package. Test: `js_bare_specifiers_name_packages_not_lookalike_files` (13014).
- **Barrel files.** Calls are followed through them. Fixture f2: `lib.helper(2)` and `lib.Service.create()` through `export * from './svc'` are `high`. Fixture f3: `aliasHelper` via `export { helper as aliasHelper } from './a'` is `high`.
  - Integration test: `ts_namespace_import_resolves` (crates/cgg/tests/resolve.rs:1389).
- **Cross-language imports.** TypeScript importing JavaScript resolves through the same index (fixture f15: `import { jsFn } from './lib'` with `lib.js` → `high`). JS/TS is **not** a language family (lang_family.rs:33, commented out), so an *un-imported* bare call does not reach a `.js` definition (fixture f15: `onlyJs` is unresolved).
- **External-module refusal** (`heads.rs` `WorkspaceVocab`/`FileHeads`, heads.rs:110, 253-285, 486-516, 690). A call through, or naming, an import of a non-workspace specifier goes to the external bucket and is never name-matched. Fixture f2: `axios.get` → external, and `readFile` from `'fs'` → stdlib. Fixture f8: `chunk` from `lodash` → external.
- **Stdlib heads.** `console.log`, `JSON.parse`, `Math.max`, `Promise.all` and `Object.keys` are kept out of workspace binding by stdlib-name heads (heads.rs:852). Fixture f17: `console.log` was not bound to the workspace method `Q.log`.
- **`not-in-imported-module`.** A call through an import whose module file is not in the tree is refused.
  - Fixture f12: `native.plus` via `require('./nat.node')` → `not-in-imported-module {module: './nat.node'}`.
  - Unit test: `js_module_without_a_file_is_refused` (cross_file.rs:15252).
- **Bare-name imports.** A bare call to a JS/TS name imported from a relative module is **not** tried by bare name (cross_file.rs:1820-1825); it is followed to the file instead.

**Not supported / partial**

- **A missing member of an in-tree module.** Fixture f9: `import * as lib from './svc'; lib.missing()` landed only in the audit's `external_calls` bucket with `no-candidate-in-file`. No `not-in-imported-module` record appeared in the graph's unresolved list. The cause was not traced (unverified).
- **Stale audit entries and phantom exit edges for aliased imports.** Fixtures f2 and f3: `aliasHelper()` and `h2()` (an `import { helper as h2 }`) are bound at `high`, yet also stay in the audit `external_calls` bucket. With `--include-external` they additionally get a spurious `<external>::aliasHelper` exit edge (fixture f2 `out2.json`).
- **tsconfig `paths` targets** are read since 0.11.1 (0.15.1 fixture: `@app/core` binds `there` high through `paths`).
- **Dynamic `import()`** creates no module binding (fixture f8).
- **TypeScript `namespace`/`module` blocks and `declare module 'x'`** are not module scopes.

## 05. Type inference & receiver typing

The JS walker records no `scoped_types`, `class_fields` or `classes`. Typing comes from:

1. parameter annotations parsed from `signature_hint`;
2. receiver peeling (casts and `new`);
3. constructed (`new T()`) and annotated (`const t: T = …`) locals, where `FileFacts::locals` says that declaration is the binding in scope (WS23); a constructed `let`/`var` reassigned in its scope (`REASSIGNED_LOCAL`) types nothing;
4. the generic "variable named like a type the file declares" heuristic (weak);
5. return types for the return-type map.

**Supported**

- **Parameter annotations** on function declarations, methods, arrow functions and function expressions. Fixture f16: `const f = (s: Service) => s.run()` → `Service.run` at `high`, and `function (o: Other)` → `Other.run` at `high`. Fixture f2: params typed with imported classes → `high`.
- **Nullable/optional unwrapping** through `declared_type`, driven by `MAYBE_TYPE_WRAPPERS["typescript"] = ["NonNullable","Readonly"]` and `NULL_TYPE_MEMBERS["typescript"] = ["null","undefined","void"]` (stdlib.rs:120, 133).
  - `a: Foo | undefined`, `b?: Foo`, `c: null | Foo` and `e: Foo = new Foo()` all type as `Foo`. `d: Foo | Bar` stays untyped.
  - Tests: `optional_and_nullable_parameters_are_their_type` (type_hints.rs ~3419), plus annotation.rs:180-255.
  - Fixture f2: `o?: Other` and `n: Service | null = null` → `high`.
- **Return types.** `extract_return_type("typescript", "function f(): Foo | undefined")` gives `Foo`, and `Foo | Bar` gives none (type_hints.rs:3745-3755). They feed `build_return_type_map`.
- **Casts and constructions** (§03): `as`, `<T>x` and `new T()` set `typed_receiver`.
- **Lowercase-name heuristic** (`find_constructor_assignments`, type_hints.rs:3801): a receiver spelled as a lower-cased type name that the **same file** declares is typed as that type. Fixture f16: `lower(service: any) { service.run() }` → `Service.run` even though the parameter is `any`. The guess is weak and binds at **medium** since WS19 (fixture f4, 0.13.3; it was `high` in 0.11.0).

**Not supported / partial**

- **Annotated and `new`-initialised locals are typed** (supported since WS23). Fixture (0.13.3) f1: `const s: Service = makeService(); s.run()` and `const s2 = new Service(); s2.run()` both bind `Service.run` at high.
- **Return-type-initialised locals** (`const s3 = makeService()`) and chained calls (`makeService().run()`) still fan out (fixture f1, 0.13.3: `Service.run` + `Other.run` at medium). TypeScript is not in `CALL_RESULT_LANGS`.
- **Class fields and parameter properties** (typed since 0.15.0, `JsWalker::record_this_fields`):
  - typed fields, constructor parameter properties, `new T()` field initializers and Angular `inject(T)` type `this.<field>` in each of the class's own methods (0.15.1 fixture: `this.zq.m()` and `this.zp.m()` → `A.m` high; `this.s.run()` with `s: Svc` imported → `Svc.run` high cross-file);
  - `Partial<T>`/`Readonly<T>`/`Pick<T,…>`/… fields read as `T` (`TS_MEMBER_PRESERVING_TYPES`; fields only: a `p: Partial<A>` parameter stays untyped);
  - exceptions: a class whose base chain leaves the tree (an imported or computed base) and that declares no member of the called name keeps the untyped reading (`TsClassIndex::field_call_typable`); module augmentation regressed (CHANGELOG 0.15.0 Known gaps).
- **Typed closure parameters** inside calls (`[x].forEach((x: Other) => x.run())`) fan out, because the inline arrow is not a callable and TypeScript has no `scoped_types` / `closure_types.rs` support (fixture f16).
- **Generic bounds.** `function g<T extends Service>(t: T) { t.run() }` gives receiver `T` and is left unresolved (`candidates-in-other-files`, fixture f16).
- **Top types.** `any`, `unknown` and `object` are not in `TOP_TYPES` (TS has no `TOP_TYPES` row). Fixture f16 behaved as untyped (`a.run()` fans out), apart from the name heuristic above.
- **Missing tables and passes.**
  - No `CALLBACK_TYPE_CONSTRUCTORS` entry, so `settle_closure_args` does not apply.
  - No `CAST_INTRINSICS` / `CONSTRUCTING_METHODS` entries (stdlib.rs:35-58).
  - No implicit receivers.
  - Local types are matched to the binding in scope (WS23), not file-wide.
- **Type information is not module-aware.** CHANGELOG.md:45-49: "Python and JS/TS record types without the module they came through, so there the type must be declared in the calling file or imported by name…".

## 06. Inheritance, dispatch & overloading

**Supported**

- **Base records.** `extends` and `implements` lists go onto each member's `base_types` (§02). The resolver derives class bases from those (dispatch.rs:121-127: only Java and C# use exact class records). TypeScript writes **no** `FileFacts::classes`.
- **`this.m()`** binds to the caller's own class first (intra-file). Inherited members resolve through the recorded bases.
  - Fixture f4: `Dog.speak -> Animal.base` via `this.base()` across files at `medium`.
  - Fixture f14: `this?.m()` → `P.m` at `high` within one file.
- **`super.m()`** resolves through the base chain. Fixture f4: `Dog.speak -> Animal.move` and `Dog.move -> Animal.move` at `medium`; `Puppy.bark -> Dog.bark` at `high` (same file as `Dog`).
- **Interface- and abstract-typed receivers** bind to the declaration. Fixture f4: `g: Greeter` → `Greeter.greet` at `high`, and `a: Animal` → `Animal.speak`/`Animal.move` at `high`.
- **Override below a typed receiver.** `d: Dog` with `d.move()` → `Dog.move` at `high`, and `d.base()` (inherited) → `Animal.base` at `medium`.
- **Abstract narrowing.** Interface and abstract members carry the `abstract` attribute, so duck-typed fan-out drops them when a concrete candidate survives. Fixture f8: `y.only()` → `Gi.only` + `Gj.only`, with the interface `G.only` dropped.
- **`--dynamic-dispatch` / `--dead-code` inheritance fan-out.** TypeScript is in `INHERITANCE_LANGS` (dispatch.rs:143). Fixture f4 with `--dynamic-dispatch` gives `Animal.speak -> Dog.speak/Cat.speak`, `Greeter.greet -> Dog.greet`, `Animal.move -> Dog.move` and `Dog.bark -> Puppy.bark`, all `Via::Dynamic`, `low`, `dispatch:inheritance`.
  - Since 0.16.1 the base is resolved through the file's imports (`cgg-resolve/src/class_scope.rs`: named/aliased `from-import` items and namespace imports, the name as a fallback), so a same-named class or interface in another module no longer receives the overrides (test `crates/cgg/tests/inheritance_scope.rs`, typescript row). Fixture (0.17.0, `b/typescript/inh`, run from an absolute path): `a/base.ts` and `b/base.ts` both declare `Base.m`, `c.ts` imports `./a/base` → only `a/base.ts Base.m -> D.m`. Run as `cgg .`, both bases link to `D.m` (§16).
- **Overload sets.** TypeScript is in `binds_same_name_set` (intra_file.rs:1212), so a same-file, same-qn set binds every member at `medium` rather than `ambiguous-in-file`. CHANGELOG.md:261 reports "+2,891" TypeScript edges from this. In practice the only same-qn pairs the walker emits are getter/setter pairs (`Box.size` ×2) and same-named nested helpers, because overload signatures are not extracted (§02).

**Not supported / partial**

- **Arity narrowing** now applies (§03): an overload set narrowed to one by argument count is `high` when the lookup is otherwise certain.
- **The `override` modifier is recorded as an attribute** (`attrs::with_override_marker`). Fixture (0.13.3) f1: `K.hook` attributes `['override']`.
- **Mixins** (`class X extends Mixin(Base)`), declaration merging, interface `extends` chains for dispatch beyond `base_types` and `implements` of an out-of-tree interface: unverified, or not modelled beyond the base-type strings.
- **`member_of_calling_class` / bare calls to inherited members.** A bare `helper()` never reaches a method: `bare_call_is_never_a_method` includes TypeScript (intra_file.rs:50-55). This is correct language semantics.
- **No extension methods and no traits.** Not applicable to the language.

## 07. Scoping & shadowing

**Supported**

- **`FileFacts::locals`** via `JS_SPEC` (locals.rs:152-181, 382). It reads parameters (including `required_parameter` and `optional_parameter`), arrow parameters, `variable_declarator`, `for…in` and `catch`. Patterns are object, array, pair, assignment and rest.
- **Lexical narrowing of nested definitions.** TypeScript is in `lexically_scoped` (intra_file.rs:145), applied only when locals were read (intra_file.rs:145).
  - Fixture f10: `outer1` and `outer2` each bind their own `inner` at `high`.
- **A local definition beats an import.** Fixture f10: `const other = () => 0; other()` binds to the local arrow callable, not to the imported `other`.
- **Locals shadowing a receiver head.** Step 0c skips module resolution when a local shadows the receiver head (cross_file.rs:6468-6470), and `external_head` checks `shadows_receiver_head` (heads.rs:709).
- **Conditional definitions** (`if (c) { function condDef(){} }`) are extracted and bind at `high` (fixture f10). They have no `DefRecord::conditional` tagging.

**Not supported / partial**

- **A parameter does not shadow an imported name.**
  - Fixture f10: `import { helper } from './a'; function p(helper: () => void) { helper(); }` produced `p -> helper` (the imported function) at **`high`**. This is a wrong edge that the shadowed-by-local rule should have prevented. Unverified why. CLAUDE.md states that locals and parameters shadow import names. Still reproduces in 0.13.3 (fixture f3: `p(other: () => void) { other(); }` → imported `other`, high) and in 0.15.1. A receiver through such a parameter (`there.run()` with `there: Svc2`) binds the parameter's type, not the import.
- **Out-of-scope nested definitions.** Within one file, a lone nested function called from a function that does not enclose it is kept at `medium` (fixture f1, 0.13.3: `outer3 -> inner` medium). From another file it is never a bare-name candidate (`cross_file::nested_function_ids`, WS33). Lambda and arrow parameters are `LocalBinding::param` and shadow.
- **No positional shadowing.** It is limited to OCaml, F# and Lua per CLAUDE.md.
- **Block scoping inside one function is not modelled.** `blocks` covers statement blocks for locals only. Unverified for `let` redeclaration in sibling blocks.

## 08. Macros, preprocessor & codegen

- **Macros, `#define` and `#if`: not applicable.** TypeScript has none of them.
- **Decorators** are the closest construct. They are recorded as attribute strings on methods and functions (`@Get(':id')`, `@HostListener('click')`), and the decorator call itself is recorded as a call (§03). Decorators on a class are recorded only as calls, because a class is not a callable.
- **Generics/templates.** Type arguments are dropped from call names (§03). No specialization records.
- **Generated-code tagging (`macro:<name>`), `name_mentions` and quote/unquote: none.** The JS walker never writes `name_mentions` (`grep name_mentions plugins/javascript.rs` finds nothing).
- **Build-time codegen** (GraphQL codegen, Prisma client, napi `index.d.ts`) is only seen if the generated files are committed. They are then ordinary TypeScript.

## 09. FFI & cross-language links

- **napi.** A Rust `#[napi]` export links to a TypeScript (or JavaScript) callable *of the same simple name* (Pass B, ffi.rs:192-264; `allowed_source_languages("napi") = ["javascript","typescript"]`, ffi.rs:704-711).
  - Fixture f12: TS `export function plus` in `index.ts` → `plus -> nat::plus`, `Via::Ffi("napi")`, `medium`.
  - This is a name-twin link between callables, not a call-site link.
  - **No snake_case→camelCase mapping**: napi's `sum_nums` is exposed as `sumNums`, which was not linked (fixture f12).
- **wasm-bindgen.** It is not language-restricted (`allowed_source_languages` returns `None`). Fixture f12: TS `wasm_fn` → `nat::wasm_fn`, `Via::Ffi("wasm-bindgen")`, `medium`. Test: `wasm_bindgen_links_rust_to_javascript` (ffi.rs:1136).
- **Descriptor links.** A Protobuf `rpc` links to a TS method whose owner names the service, matched case-insensitively. Fixture f13: `Greeter.SayHello -> GreeterService.sayHello`, `Via::Descriptor("grpc")`, `low`. The match is language-agnostic (descriptor.rs:24-37, 95-104).
- **Not applicable to TypeScript:** PyO3, JNI, P/Invoke, `extern "C"` and asm.
- **Markup code-behind: none.** `markup_kinds_for` has only C# entries (rules.rs ~11813-11818). Angular (2+) templates, `.vue` and `.svelte` are not read (0.15.1 fixture: `XComponent.onClick` is a medium finding). AngularJS 1.x templates are read: `ng-*` bindings are `ui` entries (`angularjs`, 0.15.0). JSX elements are calls (§03).
- **`ffi-export` framework entries** mint nodes on the Rust side only (fixture f12).
- **Client/server links** (0.15.1): tRPC (`x.a.b.useQuery()` → the procedure; fixture: `useGreet -> handler_at_4`, `dispatch:trpc`), GraphQL operations (`gql` documents → resolvers by coordinate), HTTP, SignalR, Electron IPC and Workers RPC clients link to their servers (`dispatch`, `low`, resolver `channel`).

## 10. Frameworks & entry points

At the 0.11.0 audit there were 44 built-in rules with `language: "typescript"`; at 0.15.1 there were **86**, and 0.16.0 added `nestjs-middleware` (**87** at 0.17.0; rules.rs line numbers below date from 0.11.0). New TS-only rows: tsoa, routing-controllers, inversify-express-utils, tsed, midway, type-graphql, nestjs-graphql, sequelize-typescript, typeorm-listeners and typeorm-subscribers, plus the rows shared with JavaScript (`javascript.md` §10). Rule language is matched exactly (`frameworks/mod.rs:82-111`), so JavaScript rules do not apply to `.ts` files. Detection is by import specifier (`detect`). `node: true` mints a `<framework-entry>` node; `node: false` only marks roots. "Gap" means the rule detects the framework but enumerates no entries; its `gap` text is reported.

**Enumerating rules**

| rule id | kind | trigger | rules.rs |
| --- | --- | --- | --- |
| express | network | registrars `get post put delete patch head options all use route` | 426 |
| nestjs | network | method decorators `Get Post Put Delete Patch Head Options All MessagePattern EventPattern Sse SubscribeMessage` | 446 |
| nestjs-middleware | network | base types `NestMiddleware CanActivate NestInterceptor PipeTransform ExceptionFilter` (methods `use canActivate intercept transform catch`); registrar `consumer.apply` (0.16.0; fixture 0.17.0 `b/typescript/nest`: `LoggerMiddleware.use` and `AuthGuard.canActivate` are entries) | 3336 (0.17.0) |
| nestjs-schedule | schedule | decorators `Cron Interval Timeout` | 476 |
| bullmq | queue | registrars `Worker process on` | 510 |
| worker-threads | queue | registrars `Worker Piscina`, plus self-module markers `parentPort`/`workerData` (rules.rs:11668) | 547 |
| electron | queue | registrars `ipcMain.handle/handleOnce/on/once`, `ipcRenderer.on/once`, `contextBridge.exposeInMainWorld`, `app.on/once` | 1996 |
| cloudflare-workers | network | registrar `addEventListener`; methods `fetch scheduled queue email trace tail` | 2100 |
| deno-http | network | registrar `serve`; method `fetch` (gap text notes limits) | 2157 |
| hono | network | registrars HTTP verbs + `use on notFound onError` | 2211 |
| aws-lambda | network | attributes `injectLambdaContext captureLambdaHandler logMetrics captureMethod`; registrar `middy`; methods `handler lambdaHandler` | 4100 |
| aws-cdk | network | registrars `Function DockerImageFunction SingletonFunction NodejsFunction GoFunction`; `string_targets: true` (`handler: "module.fn"`) | 4284 |
| azure-functions | network | registrars `http timer storageBlob storageQueue serviceBusQueue serviceBusTopic eventHub eventGrid cosmosDB` (handler in the options object) | 4441 |
| firebase-functions | network | v2 registrars `onRequest onCall onDocument* onValue* onMessagePublished onSchedule onObjectFinalized` | 4512 |
| gcp-functions | network | registrars `http cloudEvent typed` | 4810 |
| node-event-emitter | lifecycle | registrars `on once addListener prependListener prependOnceListener` (detect `events`, `node:events`, `node:process`, `stream`, …) | 6948 |
| loopback | network | decorators `get post put patch del head options` | 8458 |
| restify | network | registrars `get post put patch del head opts pre` | 8640 |
| angular | lifecycle (node:false) | base types `OnInit OnDestroy … ErrorHandler`; methods `ngOnInit … transform handleError` | 11316 |
| angular-host | lifecycle | decorator `HostListener` | 11364 |
| angular-router | lifecycle (node:false) | base types `CanActivate … HttpInterceptor`; methods `canActivate … intercept` | 11381 |
| react | lifecycle (node:false) | methods `componentDidMount … UNSAFE_componentWillUpdate` (14 names; **no `render`**) | 11414 |
| react-native | lifecycle | registrars `registerComponent registerHeadlessTask registerRunnable registerRootComponent` | 11534 |

**Gap rules** (detected, no entries): `hapi`, `fastify`, `remix`, `sveltekit`, `nuxt`, `astro`, `adonisjs`, `feathers`, `oak`, `bun-serve`, `react-hooks` (JSX calls are read, no entries), `vue` and `svelte`; `graphql-yoga`/`apollo-server` defer to `graphql-resolvers`. Since the 0.11.0 audit `nextjs` enumerates through `FILE_ROUTERS` (0.15.0), `koa` through registrars (0.15.1, #23), `socket-io` through `on`/`once`, and `trpc` through `frameworks::trpc` (0.15.1 fixture: `<framework-entry>::network::trpc::greet -> handler_at_4`). The test rules `vitest`, `jest` and `playwright` are covered in §11.

**Evidence from fixtures**

- Fixture f5:
  - `express::get("/users") -> listUsers` and `express::post("/users") -> handler_at_6`.
  - `nestjs::Get(":id") -> CatsController.findOne` and `nestjs::CatsController.create`.
  - `nestjs-schedule::Cron("* * * * *") -> CatsController.tick`.
  - `angular-host::HostListener("window:resize") -> XComponent.onResize`.
  - `XComponent.ngOnInit` is rooted by `angular:base-type`, and `Old.componentDidMount` by `react:base-type`.
- Fixture f7: `node-event-emitter::on("evt") -> h2` and `on("exit") -> h3`.
- Integration tests in crates/cgg/tests/frameworks.rs: `aws_cdk_typescript_binds_a_handler_from_an_options_object` (961), `cloudflare_worker_module_handlers_are_entries` (1068), `a_closure_with_no_route_string_still_registers` (1117, `main.ts`), and the `every_cloud_platform_and_language_pair_enumerates` table (1363; the azure/gcp/aws-lambda/firebase TypeScript rows at 1272-1356).

**Helper tables**

- `member_sources_for`, `signature_methods_for`, `container_attributes_for`, `markup_kinds_for` and `visibility_entries_for` have **no TypeScript entries** (rules.rs ~11680-11860).
- `self_module_markers_for("worker-threads","typescript")` is the only TypeScript helper entry (rules.rs:11668).

**Parity gaps against JavaScript.** These JavaScript rule ids have no TypeScript twin: `express-gateway`, `meteor`, `polka` and `sails` (compared by script over `SPECS`). TypeScript-only rules (0.15.1): `adonisjs`, `angular`, `angular-host`, `angular-router`, `aws-cdk`, `bun-serve`, `inversify-express-utils`, `loopback`, `midway`, `nestjs`, `nestjs-graphql`, `nestjs-schedule`, `oak`, `routing-controllers`, `sequelize-typescript`, `tsed`, `tsoa`, `type-graphql`, `typeorm-listeners` and `typeorm-subscribers` (`trpc` now has a JavaScript row too).

## 11. Test harness entries

- **Harness rules** (WS24): `vitest`, `jest`, `mocha`, `node-test`, `playwright` and `js-test-globals` have TypeScript copies (rules.rs:9592 onward). Their block verbs gate only files `classify_test_file` marks as test code, called bare or chained off another block verb; each callback becomes a `handler_at_<line>` closure with the description as its route, and each harness mints one `<framework-entry>::test::<id>` node. Harness choice per file is as in JavaScript (`javascript.md` §11). Fixture (0.13.3) f4: `test/a.test.ts` importing `vitest` gives `<framework-entry>::test::vitest -> handler_at_3` and `handler_at_3 -> prod` (high).
  - **Quirk**: two callbacks on one line (`describe('s', () => { it('x', () => {…}); });`) are both named `handler_at_3`; the audit then shows `value-ref-ambiguous` records named `handler_at_3` (fixture f4).
- **Name-based test roots.** `is_test_name` falls back to the generic `test_` / `Test` prefix for TypeScript (roots.rs:975-990). Fixture f5: `test_named` → `builtin:test-name` test-entry root. There is no `it`/`describe` convention.
- **Test-file classification** (`testfile.rs:84-96`):
  - Names `.test.{js,jsx,ts,tsx,mjs,cjs}` and `.spec.{js,jsx,ts,tsx}`.
  - The generic directories `test`, `tests`, `__tests__`, `spec`, `specs`, `testdata`, `e2e`, `Tests`, `Test` (testfile.rs:35-45).
  - Tests: `src/a.test.ts` and `src/a.spec.tsx` are test files, and `src/attest.ts` is not (testfile.rs:197-204).
  - Since 0.11.1 the list also has `.test.mts`/`.test.cts` and `.spec.mjs`/`.cjs`/`.mts`/`.cts` (testfile.rs:89-100).
- **No `TEST_CLASS_MEMBERS_ARE_ROOTS`** (rules.rs ~11806: only python, php and ruby).
- **No `test_defs` signal.** The capability table shows `test_tagging: none` (fixture f5).

## 12. Dead-code analysis

Measured capabilities (fixture f5, `--dead-code-format json`):

```text
class: degraded, visibility: none, attributes: full, value_references: full,
dispatch: full, exports: none, test_tagging: none, max_confidence: medium
```

**Roots that apply to TypeScript**

- `framework:entry-node` and `framework:rule` (§10).
- `toplevel:invocation`: a call at module level roots its target (roots.rs:553-610). Fixture f5: `usedTopLevel`, and `listUsers` via a module-level value ref.
- `builtin:lifecycle`:
  - `CONVENTIONAL_METHODS` (`toString`, `equals`, `hashCode`, `describe`, …; roots.rs:162-170). Fixture f5: `XComponent.toString` is rooted.
  - Dunder names, since TypeScript is in `DUNDER_LANGS` (roots.rs:218).
  - **No TypeScript entry in `LIFECYCLE` or `LANG_ENTRY`.**
- `builtin:test-name` (§11) and `UNIVERSAL_ENTRY` `main` (roots.rs:20).
- `dispatch:inheritance` under `--dead-code` (TypeScript is in `INHERITANCE_LANGS`, deadcode/mod.rs:342).
- `framework:test-harness` for the JS/TS harness nodes (§11).

**Signals extracted**

- Attributes and decorators.
- Value refs (WS26 value positions plus registrar arguments, §03).
- `dyn_uses` (`require` literal, §15).
- `unreachable` regions (`cfg::unreachable_after_terminator` with the `JS` spec, cfg.rs:135, 181; typescript.rs:89-90).
- Impls (via `base_types`).

**Caps and evidence**

- **Every TypeScript finding caps at `medium`** with `language-lacks-visibility`, because the plugin does not declare the `visibility` signal (javascript.rs:1374-1380 explains why: TypeScript `private` is compile-time only). Fixture f5: all 14 findings are `medium`, including `CatsController.unusedPriv` with `private-visibility` evidence.
- `public-visibility:public` evidence is recorded for class members (fixtures f5 and f11).
- `name-collides-with-screened-site:module-load` lowers the score but does not cap (fixture f5, `reflected` vs `require('reflected')`).
- The blind spot named in the report is `obj[expr] dynamic property access` (caps.rs:58).

**Not supported / partial**

- **`export` is not a root.** The `exports` signal is absent, so `export function exportedButUnused()` is reported (fixture f5, `risk: language-lacks-visibility, name-matches-unresolved-site`). The `lang:export` rule reads `FileFacts::exports`, which the JS walker never writes (roots.rs:890-915).
- **`implements-external-contract`** applies: an `override` member whose base is outside the tree carries it. Fixture (0.13.3) f1: `class Ext extends ExternalBase { override foo() }` → `Ext.foo` medium with `implements-external-contract`.
- **Missing roots and refs that produce false findings:**
  - Function components rendered nowhere in the tree (only by a router or outside) are reported; a rendered component has its caller (0.15.1 fixture: `Card -> Inner` high).
  - React `render` is not in the `react` methods (fixture f5: `Old.render` is reported).
- **Unreachable regions are consumed** under `--dead-code` (`cgg_resolve::unreachable`): an edge from a site after a terminator is capped at medium and keeps nothing alive. Fixture (0.13.3) f3: `return 1; other();` gave `q -> other` medium.
- **Unresolved-doubt visibility filtering** is implemented only for Java and C# (deadcode/mod.rs:662-675). TypeScript `private` members get no such narrowing.

## 13. Builtins & stdlib tables

- **`crates/cgg-core/src/stdlib/typescript.txt`**: 594 lines (JavaScript's has 569), loaded by `stdlib_names("typescript")` (stdlib.rs:188, 229).
  - Content: globals (`console`, `JSON`, `Math`, `Promise`, `parseInt`, `setTimeout`, …), common method names (`push`, `keys`, `log`, `parse`, …) and TypeScript utility types (`Awaited`, `Exclude`, `Extract`, `NonNullable`, `InstanceType`, `ConstructorParameters`, …).
  - Diff against JavaScript: TypeScript lacks `addListener`, `bind`, `call`, `close`, `emit`, `on` and others that `javascript.txt` has, and adds the utility and iterator types.
- **Stdlib behaviour.** Calls whose bare name or receiver head is a stdlib name go to the audit's `stdlib_calls` bucket, and with `--include-stdlib` to `<stdlib>::name` exit nodes (fixture f2 `out2.json`: `<stdlib>::readFile`, `<stdlib>::setTimeout`; fixture f17: `console.log`, `JSON.parse`, `Math.max`, `Promise.all`, `Object.keys`, `parseInt`).
  - **Array literals are not stdlib.** `[1,2].map` was classified as `<external>::[1,2]::map`. `xs.push` with `xs: string[]` was external, not stdlib.
- **Type tables:**
  - `MAYBE_TYPE_WRAPPERS`: `NonNullable`, `Readonly` (stdlib.rs:120).
  - `NULL_TYPE_MEMBERS`: `null`, `undefined`, `void` (stdlib.rs:133).
  - No TypeScript entry in `UNION_TYPE_CONSTRUCTORS`, `CALLBACK_TYPE_CONSTRUCTORS`, `TOP_TYPES`, `CAST_INTRINSICS` or `CONSTRUCTING_METHODS`.
  - `Partial<T>`, `Required<T>`, `Pick<T,…>`… are read as `T` for class fields (`TS_MEMBER_PRESERVING_TYPES`: `Partial`, `Readonly`, `Required`, `NonNullable`, `Pick`, `Omit`; 0.15.0); `Promise` is an `AWAITABLE_TYPES` entry, never a receiver type.
- **Not applicable:** a `rust_types`-like wrapper table and implicit packages.
- **`DYN_MODULE_LOADERS`** includes `require` (facts.rs:165).
- **`--externals[=KINDS]`** (0.12.0) attributes every post-reconciliation stdlib/external site to a library and kind without changing any in-tree edge. Row: `crates/cgg/tests/externals.rs:144`.

## 14. Confidence & certainty

**Paths observed at `high`**

- Intra-file single-candidate binds (fixtures f1, f5, f6, f10, f14).
- Import-anchored calls: named, default, namespace, barrel, alias and `import =` imports (fixtures f2, f3, f8, f15).
- Receivers typed by a parameter annotation, cast, assertion, `new`, an annotated or constructed local in scope (WS23), or a typed `this.<field>` (0.15.0; fixture: `this.s.run()` → `Svc.run` high cross-file) (fixtures f2, f16). This holds even when the type is imported rather than declared in the calling file (fixture f2 lines 11-13).
- Interface- and abstract-typed receivers binding to the declaration (fixture f4).
- `super.m()` within one file (fixture f4, `Puppy.bark`).
- The certainty rule for typed receivers in JS/TS is `in_caller_file` (cross_file.rs:5679-5680).

**What stays `medium`**

- By-name matches (unique names), duck-typed fan-out and constructors via step 6 (fixture f1).
- Inherited members and `super` across files (fixture f4).
- Dynamic-import members.
- Every value-ref (`Via::Reference`) edge.
- Overload-set binds when more than one overload survives the arity check.

**What is `low`**

- `dispatch:inheritance` edges, framework-entry edges, descriptor links and exit nodes.

**What is wrongly `high`**

- A function-typed parameter not shadowing an imported function of its name in a bare call (fixture f10: `p -> helper` `high`; still at 0.15.1). A receiver through such a parameter (`function s(there: Svc2) { there.run() }`) binds the parameter's type correctly.
- Fixed since 0.11.0: the lowercase-name heuristic is now `medium`, and unreachable-code edges are `medium` under `--dead-code`.

**Mermaid.** Arrows with no `high` site get a leading `?` (fixture f9 mermaid output: `N4 -->|?2x| N0`).

`weak_receiver_type` marks heuristic and return-type receivers; they bind at `medium`.

**`uncertain` cause.** Since 0.17.0 a `medium`/`low` edge in `-t json` carries an `uncertain` cause (`Uncertainty`, `cgg-core/src/graph.rs:68`). For TypeScript, fixtures (0.17.0, `b/typescript/unc`) give `guessed-type` (name-convention receiver), `out-of-scope` (another function's nested function) and, under `--dead-code`, `unreachable`; by-name fan-out gives `candidates` or `name-only`, and a surviving overload set `overloads` (`intra_file.rs:946`; not reproduced by fixture).

## 15. Dynamic use & reflection

- **dynuse coverage.**
  - `REFLECTIVE["typescript"] = ["require"]` (dynuse.rs:50). JavaScript also has `importScripts`.
  - A string literal argument of `require('x')` is captured as a `DynUse`. Since `require` is in `DYN_MODULE_LOADERS`, it is screened as `module-load`, which does **not** cap findings (fixture f5: `reflected` has `name-collides-with-screened-site:module-load` and stays `medium`).
- **No reflection screen for TypeScript:**
  - Bracket access (`o['plainTarget']()`) is not captured (fixture f11: `plainTarget` is a plain finding).
  - `Reflect.get(o, 'reflTarget')` is not captured (fixture f11).
  - `Function.prototype.call/apply/bind`, `eval`, `new Function` and dynamic `import('x')` are not captured (`import` is not in the list and is not recorded as a call, §03).
- **Blind spot disclosed** in every report: `obj[expr] dynamic property access` (caps.rs:58).

## 16. Known gaps & limitations

These were found while cataloguing. Each is cross-referenced to the section with its evidence.

1. **Return types are not applied** (§05). Return-type locals and chains (`const x = mk(); x.run(); mk().run()`), typed inline closures and generic bounds fall back to by-name fan-out (0.15.1 re-check). Class fields and constructor parameter properties are typed since 0.15.0, and annotated and `new`-initialised locals since WS23.
2. **Object-literal arrow properties are not callables**, and namespace members lose their namespace qualifier, so `NS.f()` fails to resolve (fixture f8; f1 in 0.13.3). Class-field functions are methods since WS22.
3. ~~JSX element names are not calls~~: since 0.15.0 a JSX element naming a component is a call of it. Value positions (including JSX attributes) are references since WS26.
4. **Two test callbacks on one line share a `handler_at_<line>` name** (§11, fixture f4).
5. **Dead code is capped at `medium`, with no export roots** (§12). `export` is not a root and React `render` is not rooted.
6. **Wrong `high` edge (partly fixed):** a bare call through a function-typed parameter named like an imported function still binds the import at `high` (0.15.1 fixture: `function p(helper: () => void) { helper(); }` → `p -> helper`). A receiver through such a parameter binds the parameter's type (0.15.1). In the 0.15.1 re-check an `any`-annotated `svc.run()` fanned out by name at `medium`.
7. **Missing call shapes** (§03): `obj['m']()`, `import()`, `f()()` and `.call`/`.apply` are not linked; a local function alias is a reference, not a call.
8. **Detection** (§01): fixed in WS25; `ts-node` scripts are TypeScript.
9. **Audit and exit-node inconsistency** (§04): calls bound through aliased imports (`import { a as b }` and barrel aliases) also remain in `external_calls`, and with `--include-external` gain a phantom `<external>::name` edge (fixtures f2, f3). A missing member of an in-tree namespace import (`lib.missing()`) surfaced as external `no-candidate-in-file` instead of `not-in-imported-module` (fixture f9; still at 0.15.1, `core.missing` → `<external>::core::missing`; cause unverified).
10. **FFI** (§09): napi name-twin linking does not convert snake_case to camelCase.
11. **Frameworks** (§10): Fastify, hapi, Remix, SvelteKit, Nuxt, Astro, AdonisJS, Feathers, Oak, `Bun.serve`, Vue and Svelte are pure gaps. Next.js file routes, tRPC procedures, GraphQL resolver maps (`graphql-resolvers`, also covering Yoga and Apollo maps) and Koa enumerate since 0.15.x, and React function components are reached as JSX calls. JavaScript-only rules (`express-gateway`, `meteor`, `polka`, `sails`) have no TypeScript twin.
12. **JS/TS family.** It is not a language family (lang_family.rs:33 commented out). An un-imported bare call between `.ts` and `.js` files does not bind (fixture f15).
13. **CHANGELOG follow-ups naming JS/TS:**
    - ~~"a JS/TS path alias is matched by path suffix, not read from `tsconfig` `paths` targets"~~ fixed in 0.11.1.
    - "a JS module that builds its exports at run time and an npm package the tree also has a directory named like … are refused as `not-in-imported-module` rather than external" (CHANGELOG.md:1321-1324). The `next/headers` half is fixed (0.11.1); run-time-built exports remain.
    - "a JS/TS prop holding a bound action creator of the same name when the file does not import it" (CHANGELOG.md:1351-1352).
    - "TS `Log` matched by name" was reverted from `high` promotion (CHANGELOG.md:85).
14. **Inheritance base resolution depends on how the root is written** (found 0.17.0, §06): under a root written `.` or `./x`, `--dynamic-dispatch` falls back to the base's name and links same-named bases in other modules to every override; the same tree given as `x` or an absolute path resolves the base through the import. JavaScript behaves the same; Python does not.
15. **Ignored tests**: none for TypeScript; the workspace's seven `#[ignore]` tests (0.17.0) are six template-rewrite tests (`razor.rs`, `erb.rs`, `eex.rs`, `haml.rs`) and one micro-benchmark (`intra_file.rs`, `enclosing_lookup_linear_vs_index_micro`).

## Summary scorecard

| section | support | note |
| --- | --- | --- |
| 01 Detection & parsing | full | 4 extensions, TS/TSX grammar split; `ts-node`/`tsx`/`deno`/`bun` shebangs |
| 02 Callables extracted | partial | functions, methods, class-field functions, accessors, interface/abstract members, test callbacks; no namespace scoping, overload signatures or `declare` |
| 03 Call-site forms | partial | bare/member/new/`super()`/casts/generics/optional chaining, arity, value refs, member-read aliases; no `obj['m']()`, `import()` |
| 04 Imports & module resolution | full | ESM/CJS/`import =` (block/function-scoped `require` since 0.16.1), barrels, tsconfig/package/deno manifests, external refusal; audit residue for aliased imports |
| 05 Type inference & receiver typing | partial | parameter annotations, casts, annotated and constructed locals, `this.` fields (0.15.0); return-typed locals and inline closures untyped |
| 06 Inheritance, dispatch & overloading | partial | bases, super, interface dispatch, inheritance fan-out (base resolved through imports since 0.16.1, except under a `./` root), `override` attribute, arity narrowing |
| 07 Scoping & shadowing | partial | locals and lexical narrowing; a parameter does not shadow an import (wrong `high` edge) |
| 08 Macros, preprocessor & codegen | n/a | no macros; decorators recorded as attributes and calls |
| 09 FFI & cross-language links | partial | napi/wasm-bindgen name twins (no camelCase), protobuf rpc links, client/server channels (tRPC, GraphQL, HTTP, …; 0.15.1); no Angular 2+ markup |
| 10 Frameworks & entry points | partial | 87 rules (0.17.0; `nestjs-middleware` since 0.16.0); most enumerate (Express, NestJS, Angular, Next.js, Koa, tRPC, GraphQL, cloud functions, …); 13 framework rows are gaps |
| 11 Test harness entries | full | vitest/jest/mocha/node-test/playwright/js-test-globals harness nodes over `handler_at_*` callbacks |
| 12 Dead-code analysis | partial | capped at `medium`; no export roots; override contract cap and unreachable regions work |
| 13 Builtins & stdlib tables | partial | 594-name stdlib list plus null/maybe tables; no top types or cast tables |
| 14 Confidence & certainty | partial | `high` for import-anchored and typed-receiver calls (incl. `this.` fields); one wrong-`high` class remains (function-typed parameter vs import) |
| 15 Dynamic use & reflection | minimal | only the `require` literal (module-load); no bracket/Reflect/import() screens |
| 16 Known gaps & limitations | n/a | 14 items listed above |
