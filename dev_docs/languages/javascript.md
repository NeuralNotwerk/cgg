# javascript

> 0.17.1 (`integrate/0171`, 2026-12-08): an assigned `x = require('m')` is scoped to the function local or parameter it writes (§04). Evidence: `crates/cgg/tests/scoped_imports.rs` and fixtures under `target/scratch/fx0171docs/sc/`.
>
> Re-checked against 0.17.0 (2026-12-08): a `require` bound inside a function or block applies only there (0.16.1), inheritance fan-out resolves a base through the file's imports before falling back to its name (0.16.1; not when the analyzed root is written `.`/`./x`, §16), and `-t json` edges below `high` carry an `uncertain` cause (0.17.0). `file:line` citations were moved with the code through the 0.15.1→0.17.0 diff; ones marked as drifted before still may be.
>
> Re-checked against 0.15.1 (2026-12-04): JSX elements naming a component are calls (0.15.0), a named function handed to a registrar is the only node minted, Express route-less `use`, Koa, Socket.IO and Next.js file routes enumerate, the harness rules are listed correctly, client/server channels link JS clients to servers, and the rule count is 70.
>
> Revised 2026-11-25 against cgg 0.13.3: class fields holding functions are methods, function values (including `bind`) are references, constructed/annotated locals and member-read aliases type receivers, test callbacks enter through jest/vitest/mocha/node-test/playwright/js-test-globals harness nodes, unreachable regions are consumed, lambda parameters shadow, receiver fan-out keeps methods, and other files' nested functions are refused. `file:line` citations not otherwise revised date from the 0.11.0 audit and may have drifted.

The JavaScript plugin (`JavaScriptPlugin`, `crates/cgg-lang/src/plugins/javascript.rs`, 2,602 lines at 0.17.0 including inline tests) uses the crates.io grammar `tree-sitter-javascript` (`tree_sitter_javascript::LANGUAGE`, javascript.rs:45-47); nothing is vendored. A single recursive walker, `JsWalker` (javascript.rs:119-1357), records definitions, call sites, ESM/CommonJS imports, re-exports and local exports. Its scope stack holds only class and interface names, never functions or object literals. The walker is `pub(crate)` and is reused unchanged by the TypeScript plugin (`typescript.rs:12,76`). That is why the walker has branches for TypeScript-only node kinds (`interface_declaration`, `abstract_class_declaration`, `method_signature`, `import_require_clause`) that never fire on JavaScript input. The plugin declares the signals `unreachable`, `attributes`, `impls` and `value_refs` (javascript.rs:35-43). It does **not** declare `visibility`, `exports`, `test_defs` or `dyn_uses`. No resolver kind is declared, and resolution is handled by the generic pipeline. JS has JS/TS-specific branches in `cgg-resolve`:

- `modules.rs`: `ModuleIndex`/`FileModules`, which follows imports to files.
- `heads.rs`: npm-package external-head refusal.
- `cross_file.rs`: step 0c, `bare_qns`, the `constructor` mapping and `in_caller_file` anchoring.
- `intra_file.rs`: lexical scoping gated on locals.

Fixtures cited below live under `<scratch>/parity/javascript/` (f1 … f11). They were run with `target/release/cgg` 0.11.0 using `-t json -o out.json`, and dumped with `show.py` in the same directory.

## 01. Detection & parsing

- **Extensions `.js`, `.mjs`, `.cjs`, `.jsx`.** Evidence: javascript.rs:29-31; detect.rs:681-682 test table (`c.js`, `d.mjs`); `crates/cgg/tests/detect.rs:70` (`j.js`). Fixture f6: `x.cjs` → `extension:.cjs` and `x.mjs` → `extension:.mjs`.
- **`.jsx` is parsed with the plain JavaScript grammar**, which accepts JSX (fixture f3 `comp.jsx` parsed `ok`). There is no `ts_language_for` override and no separate JSX grammar.
- **Shebang `node`**: `#!/usr/bin/env node` with no extension is detected as `javascript` (`shebang:node`). Evidence: javascript.rs:32-34; test `node_shebang_maps_to_javascript` (detect.rs:876).
  - Fixture f6: `#!/usr/bin/env nodejs` and `#!/usr/bin/env -S node --experimental` are both detected as JavaScript. Since WS25 the interpreter is the program's basename or the first operand after `env` (options skipped) and must equal a keyword (`node`, `nodejs`; javascript.rs:33) or the keyword plus a version, so `ts-node` is no longer claimed by `node`.
  - **Not JS**: `#!/usr/bin/env bun` and `#!/usr/bin/env deno` are detected as **typescript** (fixture f6, `shebang:bun`, `shebang:deno`).
- **Unsupported extensions**: `.es6` is skipped as `unknown-extension` (fixture f6). `.vue`, `.svelte` and `.astro` are not parsed at all; this is stated in the `vue`/`svelte`/`astro` rule gaps (rules.rs:11602, 11636, 1921).
- **Content detection**: none for JS. (Content sniffs exist for `.h` C/C++ headers, OpenAPI/AsyncAPI and SSM YAML/JSON, `.cls` LaTeX vs Apex, and Jinja templates under `templates/`.)
- **Re-parse/fallback**: none. A file with syntax errors is still extracted with `parse_status = "error"` (cgg/src/lib.rs:460-464). **Partial**: error recovery can misclassify definitions. Fixture f6: in `broken.js` (`function broken( { return 1;` followed by `function ok(){}`), `ok` was extracted with kind `inherentmethod`.
- **Depth skip**: a tree deeper than `MAX_TREE_DEPTH` = 4000 is skipped as `SkipReason::TooDeep` (cgg/src/lib.rs:157, 454-459). This is shared by every language.
- **Minified handling** has three layers:
  1. `--skip-minified` (off by default) skips `*.min.{js,mjs,cjs}` and any `.js/.mjs/.cjs` file averaging over 2,000 bytes per line (`MINIFIABLE_EXTS`, cgg-walk/src/lib.rs:80; test `minified_js_is_skipped_by_name_and_by_line_length`, cgg-walk lib.rs:812). Fixture f11 with `--skip-minified`: `1 minified` skipped.
  2. Without the flag, a file with any line over 2,000 bytes gets no `FileFacts::locals` (`MINIFIED_LINE_BYTES`, cgg/src/lib.rs:161, 481-489). Lexical narrowing is then also off for that file (intra_file.rs:366-369).
  3. `CertainCtx::minified_caller` (cross_file.rs:6228) means a minified calling file (average line over 1,000 bytes) never gets a **cross-file** `high`. Fixture f11: *intra-file* edges in a 6 KB single-line bundle were still `high` (`a -> b`, `c -> K.m`).
- **Line-length cap**: none. `max_line_bytes` is not overridden (default `None`, cgg-lang lib.rs:686-688).
- **Manifest reading during extraction** (`manifest::js_module_manifest`, manifest.rs:232-291):
  - The nearest named `package.json`.
  - Every `deno.json`/`deno.jsonc`/`jsr.json` above the file, with their local `imports` keys.
  - `compilerOptions.paths` keys of the nearest `tsconfig.json` **or `jsconfig.json`**, following `extends`.
  - The `exports` map of the owning package.
  - The results go to `FileFacts::packages` and to `package-name`/`package-export` import records (javascript.rs:59-66, 96-116).

## 02. Callables extracted

Qualified names are the class/interface scope joined with `.` (`JsWalker::qn`, javascript.rs:153-159). **There is no module or file prefix.** JS QNs are bare: `plain`, `Base.run`. `cross_file.rs:6685-6688` calls this out as `bare_qns` ("every lookup of one below by exact name is a lookup by bare name").

- **Function declaration** `function plain(a){}` → `FreeFunction`, QN `plain` (record_function, javascript.rs:285-308). Test `function_declarations` (javascript.rs:2291). Fixture f1.
- **Generator declaration** `function* gen(){}` → `FreeFunction` (javascript.rs:163). Fixture f1 `gen`.
- **Async function** `async function asyncFn(){}` → `FreeFunction`. There is no `AsyncFunction` variant for JS, unlike Rust. Fixture f1 `asyncFn` kind `function`.
- **Named arrow or function expression in a declaration**, e.g. `const arrow = (x) => …`, `let fexpr = function(){}`, `const genExpr = function*(){}`, `var named = function inner(){}`. These become `FreeFunction` named after the **variable**: `named`, not `inner` (try_record_named_fn, javascript.rs:474-519). Test `arrow_function_named` (javascript.rs:2304). Fixture f1: `arrow`, `fexpr`, `genExpr`, `named`.
- **Class members** (`record_method`, javascript.rs:820; test `class_methods` javascript.rs:2318):
  - `constructor(){}` → `Constructor`, QN `Base.constructor`.
  - Instance method → `InherentMethod` `Base.run`.
  - `static make(){}` → `StaticMethod`. It is reported with kind `method` in the JSON.
  - `get label(){}` / `set label(v){}` → `Property`. The getter and setter are **two nodes with the same QN** (fixture f1: `Base.label` twice; f9: object-literal `v` twice).
  - `#secret(){}` → QN `Base.#secret`, `Vis::Private` (test `class_member_visibility_follows_private_names`, javascript.rs:1578).
- **Class expression** `const K = class Kls { m(){} }` uses the class's own name: QN `Kls.m`. **Partial**: an anonymous class expression (`const K = class { m(){} }`) pushes no scope (javascript.rs:176-184), so its members get bare QNs. Fixture f4: `Kls.m`.
- **Object-literal methods** `const obj = { m(){} }` → a `method_definition` with **no owner**: QN `m`, kind `method`, `Vis::Unknown` (fixture f1 `m`; test javascript.rs:1578-1597).
- **Object-literal pair with a *named* function** `{ r: function rr(){} }` → `FreeFunction` named after the function (`rr`), not the key (extract_named_fn_child, javascript.rs:1117-1161). Fixture f1.
- **Named function returned** `return function name(){}` → `FreeFunction` (javascript.rs:262-266).
- **Named function passed as an argument** `defineGetter(obj,'x',function name(){})` → `FreeFunction` (extract_named_fn_args, javascript.rs:1163-1202). The README row "defineGetter" refers to this.
  - A registrar call with a *named* function expression (`process.on('exit', function onExit(){})`) mints only `onExit`, not a second `handler_at_<line>`, and the entry targets `onExit` (0.15.1 fixture); an anonymous one is `handler_at_<line>`. (At 0.11.0 both were minted and `onExit` read dead.)
- **Named IIFE** `(function iife(){ … })()` is extracted (fixture f4 `iife`).
- **Member assignments** of a function, including chained ones, become `FreeFunction` named after the **property** with **no owner** (extract_assignment_fn, javascript.rs:408-472):
  - `exports.cjsA = function(){}`, `module.exports.cjsB = () => …`, `obj.assigned = function(){}`.
  - `Legacy.prototype.greet = function(){}` → QN `greet`.
  - `req.get = req.header = function header(){}` (chained).
  - Fixture f1: `cjsA`, `cjsB`, `assigned`. Fixture f4: `greet`.
  - `Legacy.prototype.shout = function shoutNamed(){}` → QN `shout`; the function's own name is dropped.
- **`module.exports = function(){}`** → a definition named `exports` (comment at javascript.rs:933-937).
- **Constructor functions** `function Legacy(name){ this.name = name }` are plain `FreeFunction`s. `new Legacy()` binds to them (fixture f4 `caller -> Legacy` high).
- **Synthetic inline handlers**: an anonymous closure passed to a **registrar-verb** call with a registration shape (route string) becomes `NamedClosure` `handler_at_<line>`, attribute `synthetic` (extract_inline_handler, javascript.rs:1283-1357). Fixture f3: `handler_at_8` for `router.post('/admin', function(req,res){…})` and `handler_at_3` for `parentPort.on('message', m => …)`.
- **Bodiless/abstract members** (`method_signature`, `abstract_method_signature` → `TraitMethod` tagged `abstract`, javascript.rs:214-223, 361-393) are TypeScript-only node kinds. They are not applicable to JavaScript.
- **Bases on members**: every method record carries the enclosing class's `extends` list in `DefRecord::base_types` (`attrs::base_types`, javascript.rs:172, 352). This is the only class record JS writes; `FileFacts::classes` is not written (grep finds no `classes.push` in javascript.rs).
- **Class fields holding a function** (`field = () => this.run()`, `static sfield = function(){}`) are methods of the class (`field_definition`/`public_field_definition`, javascript.rs:213; WS22). Fixture (0.13.3) f1: `Base.field` and `Base.sfield` are `method` nodes, and `Base.field -> Base.run` is high.
- **Test callbacks**: in a file classified as test code, a callback of `describe`/`it`/`test`/hooks (and `.only`/`.skip` chains), called bare or chained off another block verb, is a synthetic `handler_at_<line>` closure with the description as its route (section 11).
- **Decorators** `@logged run(){}` are captured into `attributes` (`attrs::collect_with_preceding`, javascript.rs:305, 351). Fixture f9: `Svc.run ['@logged']`.
- **Not extracted** (fixture evidence):
  - **Anonymous object-literal values**: `{ p: function(){}, q: () => 4 }`. Fixture f1: `obj.p()`/`obj.q()` produced no edge.
  - **Anonymous default export** `export default function () {}` (fixture f4: no node).
  - **Anonymous IIFE / arrow IIFE** `(() => { cb(); })()`. Fixture f4: `cb` recorded `no-enclosing-callable`.
  - **Anonymous callbacks** that are not on a registrar verb or a test-block verb in a test file: `.map(x => …)`. Their calls are attributed to the enclosing named function, or to none at top level.
  - **Class `static { }` blocks**. Fixture f9: `Svc.init()` inside one → `no-enclosing-callable`.
  - **Destructured declarations** `const { a } = …`: only an `identifier` declarator name is read (javascript.rs:484-486).
  - **`Object.assign(X.prototype, { wave(){} })`** members are owner-less `wave` (fixture f4).
- **Overloads/clauses**: not applicable; JS has no overloading. A redefinition yields two same-QN nodes.
- **Operators**: not applicable; JS has no operator overloading.

## 03. Call-site forms

`record_call` (javascript.rs:1911) handles `call_expression` and `new_expression`.

- **Bare call** `plain(1)` → name `plain`, empty receiver (test `call_expressions_captured`, javascript.rs:1616). Fixture f1 high intra-file.
- **Method call** `obj.run()` → name `run`, `receiver_hint` = the object text (fixture f1).
- **Constructor** `new Base(1)` is read from the `constructor` field and recorded as a call to `Base` (javascript.rs:1205-1214). At resolution, step 6 maps it onto `Base.constructor` (`constructor_names`, cross_file.rs:426). Fixture f1: `useAll -> Base.constructor` medium.
  - With no explicit constructor, the site is recorded as `class-without-explicit-init` (fixture f2 `Store`, f5 `Animal`).
  - A subclass with no constructor bound to the base's constructor (medium) and also left a `no-candidate-in-file` record (fixture f1 `new Child(2)`).
- **`new obj.Ctor()`** is recorded with name `Ctor` and receiver `obj` (same code path). Fixture f1 produced no edge (no candidate).
- **Optional call / optional member** `plain?.(1)`, `obj?.m()` both resolve (fixture f1: `plain` high at L58, `m` medium at L59).
- **Chained calls** `plain(1).toString()` record both calls (fixture f1 `plain` high). `getThing().run()` is recorded with receiver `getThing()`. It **fans out by name** to every `run` in the tree (fixture f1: `Base.run` and `Child.run`, medium).
- **Receiver shapes** (`receiver::peel`, javascript.rs:1226-1242; receiver.rs:54-135):
  - Parentheses and `await` are peeled.
  - `(new Child(3)).run()` → typed receiver `Child` (`typed_receiver = true`). Fixture f1: `Child.run` **high**.
- **Tagged template** ``tagged`hi` `` is recorded as a call (fixture f9 `useTag -> tagged` high). A call inside a template substitution `` `${plain(4)}` `` is recorded (fixture f1 L63 high).
- **`yield*`/`await` operands** are ordinary calls (fixture f9 `g -> other`, `aw -> fetchIt`).
- **Super calls** `super.step()` → receiver `super`, resolved through the base chain (section 06). A bare `super()` in a constructor produced no edge in fixture f5 (the base had no constructor).
- **Private method call** `this.#secret()` → `Base.#secret` high (fixture f1).
- **Value references / callbacks passed as values** (WS26): registrar-verb arguments are still captured by `registrar::capture`. In addition, under `--reference-edges` or `--dead-code` (`ExtractCtx::reference_sites`), a function named bare, through `this`, or through a namespace/`require` import is a `RefRecord::value_ref` in call arguments, array elements, object values and shorthand (`{ k: f }`, `{ f }`), assignment/declarator/class-field values, `export default`, `module.exports = f`, `return`, arrow bodies and JSX attributes (`onClick={this.handle}`). A bound function is the function: `f.bind(x)` and `this.m.bind(this)` name `f`/`m` (`JS_FUNCTION_VALUE_ADAPTERS`, stdlib.rs:442). A member read through any other receiver, a string or object key spelling the name, and a name a parameter or local binds are not references; nothing is recorded in a minified file.
  - Fixture (0.13.3) f1 with `--dead-code`: `[1].map(mapper)`, `{ k: mapper }` and `setTimeout(helper.bind(null), 1)` each gave a `reference` edge, high intra-file. Fixture f2: `onClick={this.handle}` → `Widget.handle` and `onFocus={onClickH}` → `onClickH`.
- **Member-read aliases**: `const f = b.step; f()` is rewritten to `b.step()` (`cgg_lang::member_aliases`, `type_hints::rewrite_member_alias_calls`) and typed like any receiver. Fixture f1: `useAll -> Base.step` high.
- **String targets**: registrar capture also emits `STRING_REF_HINT` records for string arguments other than the route. An only argument is kept: `new Worker('./w.js')` (registrar.rs:452-462). They are used only by framework rules.
- **`fn.call/apply`, `Reflect.apply`**: recorded as calls named `call`/`apply` on receiver `fn`. They never reach `fn` (fixture f2, 0.13.3: `cleanup.call(null)` is refused `candidates-in-other-files`). `fn.bind(x)` in a value position is a reference to `fn` (above).
- **Computed member** `obj["m"]()` / `this[name]()`: the `function` is a `subscript_expression`, which `record_call` drops (`_ => return`, javascript.rs:1248). Fixture f1 L60 and f4: no record.
- **Dynamic import** `import('./b.js').then(m => m.later())`: not modelled as an import. `m.later()` fell back to by-name (fixture f4 `later` medium). In fixture f2, `m.doWork()` fanned out to both `doWork`s.
- **JSX** (0.15.0): an element naming a component (`<Widget/>`, `<UI.Button>`) is a call of that component (0.15.1 fixture: `Page -> Widget` high). Intrinsic elements are not. Attribute values such as `onClick={this.handle}` are value references (above).
- **Arity**: not recorded (`arity: None`; JS is not in `OVERLOAD_ARITY_LANGS`, type_hints.rs:2635).
- **Keyword arguments**: not applicable (`kwargs: Vec::new()`).
- **Explicit generics / paren-less calls / `path_receiver` / `dot_call`**: never set by the JS plugin.
- **Registrar verbs** for JS are the union of the JS rules' `registrars` (`registrar_verbs_for`, rules.rs:11957-11978):
  - HTTP verbs plus `all`, `use`, `route`, `on`, `once`, `addListener`, `prependListener`, `prependOnceListener`, `notFound`, `onError`.
  - `del`, `opts`, `pre`.
  - `Worker`, `Piscina`, `process`.
  - `ipcMain.*`, `ipcRenderer.*`, `contextBridge.exposeInMainWorld`, `app.on`, `app.once`.
  - `addEventListener`, `serve`, `middy`.
  - Azure: `http`, `timer`, `storageBlob`, …
  - Firebase v2: `onRequest`, `onCall`, `onDocument*`, …
  - GCP: `http`, `cloudEvent`, `typed`.
  - React Native: `registerComponent`, …
  - User-authored rules add verbs through `ExtractCtx` (test cgg-lang lib.rs:790: `middy`).
  - A JS/TS options object (`{ handler: async () => … }`) is searched for inline closures (registrar.rs:623).

## 04. Imports & module resolution

Import records written by the plugin:

- **ESM named import** `import { helper, scale as s } from './utils.js'` → `from-import` with alias `helper, scale as s` (record_import, javascript.rs:650-788; test `esm_imports_captured` javascript.rs:2368).
- **Default import** `import x from 'm'` → `from-import` item `default as x` (javascript.rs:736-739).
- **Namespace import** `import * as ns from 'm'` → `import` with alias `ns`.
- **Side-effect import** `import './polyfill'` → `import` with an empty alias.
- **CommonJS require**:
  - `const m = require('./m')` → `import` alias `m`.
  - `const { a, b: c } = require('./m')` → `from-import` `a, c` (try_record_require, javascript.rs:565-648). **Partial**: for `b: c` only the local name `c` is kept, not the `orig as local` pair.
  - **Scoped** (0.16.1): a `const`/`let` `require` inside a block carries that block's span as its `ImportRecord::scope`, a `var` one the enclosing function's (`try_record_require`, javascript.rs:1143-1153); a module-level `require` binds the whole file. Fixture (0.17.0, `b/javascript/scoped`, the `scoped_imports.rs` row): `a` (`const x = require('./m'); x.f()`) → `m.js` `f` high, `b` (`var x = require('./n')`) → `n.js` `f` high, no cross edges.
  - Assigned `x = require('m')` → `import` (javascript.rs:521-563; test `export_from_and_assigned_require_are_imports`). Since 0.17.1 it is scoped to the binding it writes: when the innermost declaration of `x` around it is a function's local or parameter (`let x; try { x = require('m') } catch …`), the import holds over that local's binding span and the local is the import's binding, not a shadow of it (`scope::FileLocals`); an assignment to a module-level or undeclared name writes the outer binding and stays file-wide. Row `javascript` (second) of `crates/cgg/tests/scoped_imports.rs`; fixture `target/scratch/fx0171docs/sc/js`: `a` → `m.js` `f`, `b` → `n.js` `f`, and `d` (through module-level `g` assigned in `c`) → `m.js` `f`, all high.
- **Re-exports** (record_reexport, javascript.rs:802-840; test `es_reexports_are_recorded` javascript.rs:2213): `export * from`, `export * as ns from` and `export { a, b as c, default as D } from` become `re-export` records, plus a plain `import` record.
- **Local exports** (record_local_export, javascript.rs:872-921) become `local-export` records:
  - `export { run as go }`.
  - `export default name`, `export default function f(){}` and `export default new Api()`.
  - An unreadable value is recorded as `<value> as default` (`UNKNOWN_EXPORT`, javascript.rs:103). Test `unreadable_default_exports_are_marked_unknown` (javascript.rs:2233).
- **CommonJS exports** (try_record_cjs_export, javascript.rs:939-1074; test `local_exports_and_commonjs_exports_are_recorded` javascript.rs:2262):
  - `module.exports = ident`, `= function`, `= class X`, `= new X()`.
  - `module.exports = { a, b: c, k: require('./m'), ...require('./a') }`.
  - `module.exports = require('./m')` → `*, default` re-export.
  - `exports.k = v` and `module.exports.k = require('./m')`.
- **Package identity**:
  - `package-name` records the nearest `package.json`/`deno.json`/`jsr.json` name.
  - `package-export` records the specifiers the package's `exports` map gives this file (push_package_name, javascript.rs:96-116; manifest.rs:291-341).
  - `FileFacts::packages` holds every name and alias the file is importable under, including tsconfig/jsconfig `paths` keys.

Resolution:

- **Step 0c, module-scoped lookup**: a call written through an import of a workspace module is looked up only in the file that import names. This follows re-exports, `paths`, and `package.json`/`deno.json` `exports`; it never matches by name elsewhere (cross_file.rs:6462-6475; `ModuleIndex`, modules.rs:190-266). Tests:
  - `js_module_binding_picks_the_imported_file_in_either_order` (cross_file.rs:15134)
  - `js_require_follows_commonjs_exports` (11866)
  - `js_barrel_reexports_are_followed_and_a_missing_name_refused` (11903)
  - `js_commonjs_instance_export_reaches_its_class` (12365)
  - `js_values_and_chains_are_not_refused` (12617)
  - `js_namespace_member_called_and_nested_definitions` (12786)
  - `js_unreadable_values_are_not_proof_of_absence` (13091)
  - `js_readable_modules_stay_decisive` (13158)
  - `crates/cgg/tests/resolve.rs::js_esm_import_resolves` (1340)
- **Fixture f2**: every one of these was **high**:
  - Through a barrel and a workspace package name: `coreDefault()` (default export of `@acme/core`), `doWork()`, `core.doWork()`, and `utility()` (`export { util as utility }`) → `util`.
  - jsconfig `paths` alias `@lib/aliased` → `viaAlias`.
  - CJS `cjs.a()`, `cjs.bee()` → `b`, destructured `a()`/`bee()`.
  - Instance export `store.get()` → `Store.get` (`module.exports = new Store()`).
- **not-in-imported-module**: a name the imported module does not provide is refused. Fixture f7: `native.plain()` through `require('./index.node')` → `not-in-imported-module` (`{'module': './index.node'}`).
  - **Partial**: in fixture f2, `core.missing()` through the workspace package `@acme/core` was filed as **external** (`<external>::core::missing` with `--include-external`), not `not-in-imported-module`.
  - CHANGELOG.md:1320-1323 lists related misses: "a JS module that builds its exports at run time and an npm package the tree also has a directory named like (`next/headers`) are refused as `not-in-imported-module` rather than external".
- **External-module refusal** (`heads.rs`): every JS import binds its local name; a specifier that is not a workspace module is external (heads.rs:486-509). The workspace vocabulary is built from:
  - JS file paths.
  - `FileFacts::packages`: npm names, plus alias prefixes for `*`/`/` keys (heads.rs:110-118).
  - Tests: `npm_package_names` (heads.rs:1277), `js_path_aliases_and_workspace_packages_are_not_external` (heads.rs:1446), `a_bare_name_the_file_defines_is_never_refused` (heads.rs:1433), `js_dependency_head_refused_workspace_package_kept` (cross_file.rs:14622), `crates/cgg/tests/resolve.rs::js_dependency_call_is_external_but_a_workspace_package_resolves` (2724).
  - Fixture f2: `express()`, `_.map()` and `express().get()` were external; `readFileSync` from `fs` and `path.join` were stdlib.
- **Imports are never matched by bare name** for JS/TS: a relative import does not add the bare source name to `direct_imports` (cross_file.rs:1818-1830).
- **Global by-simple fallback (step 1d)**: a file with *any* import binds an unresolved bare name to an in-tree callable with ≤3 same-named candidates, at medium (cross_file.rs:7101-7113). Fixtures:
  - f2: a bare `start()` that nothing imported binds every same-named candidate (≤3) at medium (0.15.1 fixture: both `start`s, one in `./c.js` and one in `./d.js`).
  - f7: bare `plain(3)` → `wrap.js::plain` medium, with no import of `wrap.js`.
- **Doubled reporting, cause unverified**: with `--include-external`, fixture f2 also minted `<external>::utility`, `<external>::cjs::bee` and `<external>::bee` for sites that also had a high edge (`util`, `b`). Renamed exports appear in both buckets.
- **Not supported**:
  - Dynamic `import()` (fixtures f2, f4).
  - `require(variable)`.
  - Bundler-only aliases (webpack/babel) with no tsconfig/jsconfig/deno entry (CHANGELOG.md:1214).
  - A tsconfig `paths` alias is matched by key and prefix, not resolved through its target list (CHANGELOG.md:1324-1325: "a JS/TS path alias is matched by path suffix, not read from `tsconfig` `paths` targets").

## 05. Type inference & receiver typing

- **No declared types**: JavaScript has no annotations. The plugin writes `local_types` only for constructed locals (WS23) and TS `this.` fields; no `scoped_types`, `class_fields` or `module_typed_locals`. `collect_param_types` reads parameter types from `signature_hint`, and JS signatures carry none. README.md:487's "Type inference: params" for JavaScript is therefore not borne out (unverified, no fixture shows a parameter-typed binding).
- **Receiver shape typing** (`receiver::peel`, receiver.rs:54-135, 200): `new Foo().m()` and `(new Foo()).m()` give `typed_receiver = true` and type `Foo`. Fixture f1: `(new Child(3)).run()` → `Child.run` high.
- **Name-convention typing** (`find_constructor_assignments`, type_hints.rs:3801): a receiver whose name is a lower-cased class name declared **in the same file** is typed as that class. Fixture f1: `base.step()` → `Base.step` **medium** (a weak guess; since WS19, intra-file).
  - **Partial**: the same file's `b.run()` (`const b = new Base(1)`) and `c.step()` (`const c = new Child(2)`) were **not** typed and fanned out to `Base.*` and `Child.*` (medium).
- **Constructed locals** (WS23): `const t = new Svc()` (and `let`/`var`) types `t` where that declaration is the binding in scope (`FileFacts::locals`); a constructed `let`/`var` reassigned in its scope (`REASSIGNED_LOCAL`) types nothing. Fixture (0.13.3) f1: `const b = new Base(1); b.run()` → `Base.run` high and `const c = new Child(2); c.run()` → `Child.run` high (both fanned out in 0.11.0).
- **`this.field = new Foo()` field typing**: not supported. Fixture (0.13.3) f1: `this.repo.find()` with `this.repo = new Repo()` is `candidates-in-other-files` (2 candidates) although `Repo.find` is in the same file.
- **`declared_type` tables**: `NULL_TYPE_MEMBERS` has a `javascript` row (`null`, `undefined`, `void`; stdlib.rs:134). It has no effect without annotations; the row exists because the walker is shared with TypeScript. JS has no `MAYBE_TYPE_WRAPPERS` row (TypeScript does, stdlib.rs:689).
- **Return-type propagation**: `build_return_type_map` reads declared return types, which JS has none of. `javascript` appears in `lang_tallies_table!` (type_hints.rs:337-354), but only for profiling counters.
- **Closure parameter typing, implicit receivers, casts** (`CAST_INTRINSICS`), `CONSTRUCTING_METHODS`: none for JS (stdlib.rs:35-58).
- **Weak receiver types**: set for the name-convention guess. Fixture (0.17.0, `b/javascript/unc`): `function v(o) { o.m(); }` with `class O` → `O.m` medium, `uncertain: guessed-type`.
- **Call operator** (step 7, `call_operator_names`): no JS entry (cross_file.rs:438).

## 06. Inheritance, dispatch & overloading

- **Base records**: `extends X` on a class is copied into each method's `base_types` (section 02). This is read by `resolve_via_bases` and by `dispatch::inheritance_fanout`. JS is in `INHERITANCE_LANGS` (dispatch.rs:143) and not in `CLASS_RECORDS_ARE_EXACT` (dispatch.rs:132).
- **`super.m()`**:
  - Fixture f1 (same file): `super.step()` → `Base.step` **high**, `super.run()` → `Base.run` high.
  - Fixture f5 (base imported from another file): `super.speak()` → `Animal.speak` **medium**.
  - JS is not one of the "every class recorded" languages, so `super-base-out-of-graph` refusal does not apply (CLAUDE.md lists Python, Kotlin, Java, C#).
- **Inherited `this.m()`**: fixture f5 `this.speak()` in `Dog` → `Animal.speak` medium.
- **Inherited static**: fixture f5 `Dog.create()` → `Animal.create` medium.
- **`this.m()` from a class field initializer**: ambiguous. Fixture f1 L18: `this.run()` inside `field = () => this.run()` → `ambiguous-in-file` (`Base.run`, `Child.run`).
- **`member_of_calling_class` / `overrides_below`**: Java/C#/Ruby/Scala features. For JS, a bare call never reaches a method (`bare_call_is_never_a_method`, intra_file.rs:50-55; cross_file.rs:4983-4985), so they do not apply.
- **`--dynamic-dispatch` / `inheritance_fanout`**: fixture f5 with `--dynamic-dispatch` added `Animal.sound -> Dog.sound` (low, `dispatch:inheritance`, via `dynamic`). It also runs under `--dead-code`.
  - Since 0.16.1 the base is resolved through the file's imports (`cgg-resolve/src/class_scope.rs`: ESM `from-import` items, namespace/`require` aliases, then the name as a fallback), so a same-named class in another module no longer receives the overrides (test `crates/cgg/tests/inheritance_scope.rs`, javascript row). Fixture (0.17.0): the test row's tree run as an absolute path gives `a/shape.js Shape.draw -> Sq.draw` and `b/shape.js Shape.draw -> Sq2.draw` only. Run as `cgg .` or `cgg ./x`, the same tree still links both `Shape.draw`s to `Sq.draw` and `Sq2.draw` (§16).
- **Interface/trait impls**: no JS construct. `implements` is TypeScript.
- **Prototype inheritance**: not modelled.
  - `Legacy.prototype.greet = function(){}` is an owner-less `greet`, so `l.greet()` binds by name only (fixture f4 medium).
  - `Object.assign(X.prototype, {…})` mixins: not modelled (fixture f4 `wave`).
  - `extends mixin(Base)` (a call expression in the heritage clause): **unverified**. `attrs::base_types` keeps only type-name-shaped parts (attrs.rs:320-332).
- **Extension methods, traits, included modules**: not applicable.
- **Arity overload narrowing**: not applicable (JS is not in `OVERLOAD_ARITY_LANGS`, type_hints.rs:2635).
- **Duck-typed fan-out**:
  - An untyped receiver fans out to every same-named callable up to `--fanout-cap` (default 5). JS is in `RECEIVER_METHOD_LANGS` (cross_file.rs:6715): a set mixing methods and free functions keeps the methods, and when one candidate calls another through a `high` edge the site goes to that facade only. Fixture (0.13.3) f3: `x.sound()` with a class method `A.sound` and a free `sound` bound only `A.sound` (medium); in 0.11.0 the free function was bound too.
  - Over the cap, nothing is bound. Fixture f5: `x.close()` with 7 `close`s → `candidates-in-other-files {'candidates': 7}`.

## 07. Scoping & shadowing

- **`FileFacts::locals`**: the JS spec (`JS_SPEC`, locals.rs:152-181) covers parameters (including destructured and rest), `variable_declarator` names, `for…in/of` bindings, `catch` parameters and arrow parameters. Bindings are collected only **inside functions**: module-level `const top` is not a binding. Test `javascript_params_locals_and_closure_params` (locals.rs:3820). A declaration is not in scope in its own initializer (test `a_declaration_is_not_in_scope_in_its_own_initializer`, locals.rs:3838, JS case at 742).
- **shadowed-by-local**: fixture f5 `function shadowTest(a1) { return a1(); }` → `a1` recorded `shadowed-by-local`, never bound to the file's `a1`. Test `a_parameter_or_local_shadows_the_files_function` (intra_file.rs:1520). A local equal to its own `require`, or a same-named member alias (`var pick = H.pick`), keeps the import reading (CHANGELOG.md:561-577; test `a_same_named_member_alias_is_not_a_binding`, locals.rs:3945).
- **Lexical narrowing of nested definitions**: JS is in `lexically_scoped` (intra_file.rs:145). It applies only when the file's locals were read, so not in minified files (intra_file.rs:363-369). Fixture f5: `outerA -> inner` and `outerB -> inner` each bound to their own nested `inner` (high).
- **Lambda and arrow parameters shadow**: they are `LocalBinding::param`, so `(go) => go()` never binds a function named `go`.
- **Other files' nested functions** are never bare-name candidates (`cross_file::nested_function_ids`, WS33). Fixture (0.13.3) f1: `inner()` in `b.js` against `a.js`'s nested `inner` is `candidates-in-other-files`.
- **Nested named functions** are extracted with the enclosing *class* scope, not the function scope. Fixture f1: `nested`, `nestedArrow` inside `outer` have QNs `nested`, `nestedArrow`.
- **A local named arrow shadows a same-named global**: fixture f5 `const close = () => 1; close()` → the local `close` (high).
- **Positional shadowing** (OCaml/F#/Lua): not applied to JS.
- **Conditional definitions** (`DefRecord::conditional`, PHP): not applicable. Two same-named definitions in one file stay ambiguous: test `a_repeated_name_in_a_language_without_overloading_stays_ambiguous` (intra_file.rs:2107) uses a JS minified-bundle case.
- **Module-level bindings**: a module-level `const f = viaVar` is neither a local nor a definition, so `f()` produced nothing (fixture f4).

## 08. Macros, preprocessor & codegen

- **Macros / `#define` / `#if`**: not applicable. JavaScript has no macro system.
- **Generated code tagging (`macro:<name>`)**: not applicable.
- **`name_mentions`**: not written by the JS plugin (grep of javascript.rs finds no `name_mentions`).
- **JSX**: an element naming a component (`<Panel/>`, `<UI.Button>`) is a call of that component; intrinsic elements are not (0.15.0, section 03).
- **Bundler/transpiler output** (Babel, webpack): analyzed as ordinary JS unless `--skip-minified` (section 01).
- **Synthetic closures** (`handler_at_<line>`, attribute `synthetic`) are the only generated nodes (section 02).

## 09. FFI & cross-language links

- **napi / wasm-bindgen**: `allowed_source_languages("napi")` = `javascript`, `typescript` (ffi.rs:704-711). Pass B (ffi.rs:192-264) links an exported Rust callable to a **same-simple-name callable** in JS (callable → callable, medium, `Via::Ffi`). It does not link from a JS *call site*.
  - Fixture f7: a JS `function plain()` → Rust `native::plain` (medium, `ffi-linker`).
  - The Rust `#[napi] fn sum_values` was **not** linked to a JS `sumValues`: there is no snake_case → camelCase mapping (grep for `camel` in ffi.rs finds nothing).
  - Test `wasm_bindgen_links_rust_to_javascript` (ffi.rs:1136).
- **JS → native module calls**: `require('./index.node')` names a file cgg does not analyze. Calls through it are `not-in-imported-module` (fixture f7).
- **PyO3, JNI, P/Invoke, extern C, asm**: not applicable to JS.
- **Descriptor links** (`descriptor::link_descriptors`, descriptor.rs:121): language-agnostic. A protobuf `rpc` binds to a host method whose owner contains the service name (case-insensitive). Fixture f8: `Greeter.SayHello` (proto) → `GreeterService.sayHello` (JS), low, `descriptor-linker`.
- **Markup code-behind** (`markup.rs`, `markup_kinds_for`): C# only (rules.rs:27977). Not applicable.
- **Client/server links** (0.15.1): a JS client call is a `channel-call` that the linker binds to the server's handler (`dispatch`, `low`, resolver `channel`): fetch/axios → HTTP routes (fixture: `fetchUsers -> listUsers`, `http`), Socket.IO, Electron IPC, EventEmitter `emit` → `on` (fixture: `fire -> onData`, `event-emitter`), React Native bridges, Workers RPC, tRPC and GraphQL clients (CLAUDE.md, `frameworks::channels`).

## 10. Frameworks & entry points

Every `RuleSpec` with `language: "javascript"` at the 0.11.0 audit (37 rules, extracted from `crates/cgg-core/src/frameworks/rules.rs`; line numbers date from then). At 0.15.1 there are **70**; the rows added since are oclif, elysia, phaser, obsidian, lwc, lit, mcp-sdk, mcp-handler, cloudflare-agents(-lifecycle), cloudflare-workers-rpc, vercel-ai(-hooks), mastra(-workflows, -agent), langchain-js(-callbacks), openai-agents(-handoffs, -hooks), claude-agent-sdk, vscode-extension, vscode-lm-tools, hocuspocus(-lifecycle), graphql-resolvers, mocha, node-test, js-test-globals, signalr-client and angularjs. Unless noted, `node: true`. "detect" is the import specifier prefix that turns a rule on.

| rule id (line) | kind | trigger | enumerates? |
| --- | --- | --- | --- |
| `express` (407) | network | detect `express`; registrars get/post/put/delete/patch/head/options/all/use/route | yes. Fixture f3: `express::get("/users") -> listUsers` and `post("/admin") -> handler_at_8`. Tests `shape_b_express_named_handler_binds_to_its_route`, `shape_c_anonymous_handler_still_gets_its_route_named` (tests/frameworks.rs:835,165). `app.use(mw)`/`app.use(arrow)` is an entry named by the handler (0.15.1, #24; fixture: `express::mw -> mw`, `express::handler_at_7`); outside Express files a verb needs a router-like receiver (`app`, `router`, …) |
| `bullmq` (494) | queue | detect `bullmq`, `bull`; registrars Worker/process/on | yes (unverified by fixture) |
| `worker-threads` (528) | queue | detect `worker_threads`, `piscina`, `node:worker_threads`; registrars Worker/Piscina; `self_module_markers_for` = `parentPort`, `workerData` (rules.rs:11694-11701) | module-path entry for an uncalled, non-synthetic function of the worker file (frameworks/mod.rs:1780-1870; test `shape_f_worker_module_path_rescues_a_whole_file`, tests/frameworks.rs:1088). Fixture f3 got none: the worker's only function was called from a synthetic closure ("detected, but no entry point matched") |
| `nextjs` (565) | network | detect `next`, `next/`; `FILE_ROUTERS` (`app/**/page`, `app/**/route` HTTP methods, `pages/*` default + data functions, root `middleware`) | yes since 0.15.0, file-system routes routed by path (fixture: `nextjs::/users -> UsersPage`, `nextjs::/about -> getStaticProps`) |
| `koa` (1717) | network | registrars `router.get…`, `api.*`, `app.use`, `koa.use` | yes since 0.15.1 (#23). Fixture: `koa::get("/k") -> kget` |
| `hapi` (1751), `fastify` (1785), `remix` (1819), `sveltekit` (1853), `nuxt` (1887), `astro` (1921) | network | detect only | **no**: each has a `gap` text |
| `electron` (1967) | queue | detect `electron`; registrars `ipcMain.handle/handleOnce/on/once`, `ipcRenderer.on/once`, `contextBridge.exposeInMainWorld`, `app.on/once` | yes. Test `electron_ipc_handlers_are_entries_and_other_on_calls_are_not` (tests/frameworks.rs:927) |
| `socket-io` (2027) | network | registrars `on`/`once`, gated on a Socket.IO import, never Node core server events (0.15.1, #20) | yes. Fixture: `socket-io::on("chat") -> onChat`; emits from `socket.io-client` link to handlers (`dispatch`, `channel`) |
| `cloudflare-workers` (2061) | network | detect `cloudflare:*`, `@cloudflare/*`; registrar `addEventListener`; methods fetch/scheduled/queue/email/trace/tail | yes. Test `cloudflare_legacy_addeventlistener_binds` (tests/frameworks.rs:1881) |
| `deno-http` (2141) | network | detect `jsr:@std/http`, `@std/http`, `https://deno.land`; registrar `serve`; method `fetch` | yes (unverified by fixture) |
| `hono` (2192) | network | detect `hono`, `@hono`; HTTP verbs plus all/use/on/notFound/onError | yes (unverified by fixture) |
| `aws-lambda` (4129) | network | detect `aws-lambda`, `@aws-lambda-powertools`, `@middy/core`; registrar `middy`; methods `handler`, `lambdaHandler` | yes. Fixture f3: `aws-lambda::handler -> handler` (exports.handler) and `aws-lambda::base -> base` (middy-wrapped). The gap notes detection is per language, run-wide |
| `azure-functions` (4412) | network | detect `@azure/functions`; registrars http/timer/storageBlob/… | yes, the v4 options-object `handler`. Test `azure_functions_binds_the_attribute_and_the_options_object` (tests/frameworks.rs:1785). The v3 model is invisible (gap) |
| `firebase-functions` (4473) | network | detect `firebase-functions`; v2 registrars onRequest/onCall/onDocument*/… | yes, v2 only |
| `gcp-functions` (4792) | network | detect `@google-cloud/functions-framework`; registrars http/cloudEvent/typed | yes. Test `gcp_functions_binds_every_runtime_shape` (tests/frameworks.rs:1746). Legacy `exports.x` invisible (gap) |
| `node-event-emitter` (6918) | lifecycle | detect `events`, `node:events`, `node:process`, `node:stream`, `stream`, `eventemitter3/2`; registrars on/once/addListener/prependListener/prependOnceListener | yes. Fixture f3: `on("data") -> onData`, `on("exit") -> handler_at_7`, `on("message") -> handler_at_3` (the last from `parentPort.on` in the worker) |
| `feathers` (8442), `express-gateway` (8568), `meteor` (8585), `sails` (8602) | network | detect only | **no** (gaps: services are object properties or config strings) |
| `graphql-yoga` (8497), `apollo-server` (8543) | network | detect only | resolver maps are entered by `graphql-resolvers` (their gap texts say so) |
| `graphql-resolvers` (0.15.1) | network | resolver maps | yes, routed `Query.field` |
| `restify` (8619) | network | registrars get/post/put/patch/del/head/opts/pre | yes (unverified by fixture) |
| `polka` (8663) | network | HTTP verbs plus all/use | yes (unverified by fixture) |
| `vitest` (8716), `jest` (8750), `playwright` (8820) | **test** | block-verb registrars (`describe`/`it`/`test`/hooks) | yes, one harness node each (section 11; fixture: `test::vitest -> handler_at_2`); also `mocha`, `node-test`, `js-test-globals` |
| `react` (11447) | lifecycle, `node: false` | detect `react`, `react-dom`; methods componentDidMount, componentDidUpdate, componentWillUnmount, componentDidCatch, shouldComponentUpdate, getSnapshotBeforeUpdate, getDerivedStateFromProps, getDerivedStateFromError, componentWillMount/ReceiveProps/Update and `UNSAFE_` variants | root mark only. Fixture f3: `Widget.componentDidMount` root (`react:base-type`). **`render` is not in the list**: fixture f3 reported `Widget.render` dead (medium) |
| `react-hooks` (11496) | lifecycle | detect `react` | no entries; JSX elements are calls (0.15.0; fixture: `Page -> Card` high), hook callbacks and `on*` props are not entries |
| `react-native` (11513) | lifecycle | registrars registerComponent/registerHeadlessTask/registerRunnable/registerRootComponent | yes (unverified by fixture) |
| `vue` (11574), `svelte` (11608) | lifecycle | detect only | **no** (`.vue`/`.svelte` not parsed) |

- **Shapes supported** (registrar.rs header):
  - B: a named handler argument.
  - C: an inline closure (synthetic `handler_at_<line>`).
  - E: a string target, through `string_targets`. No JS rule sets `string_targets: true`.
  - F: a worker module path.
  - Test `ordinary_callbacks_do_not_mint_synthesized_handlers` (tests/frameworks.rs:957) and `a_registrar_binds_the_handler_named_in_argument_position` (frameworks/mod.rs:5227).
  - Test `a_registrar_naming_nothing_visible_is_dropped_not_guessed` (frameworks/mod.rs:5418).
- **`member_sources_for`, `signature_methods_for`, `container_attributes_for`, `markup_kinds_for`, `visibility_entries_for`**: no JS entries (rules.rs:11714-11874).
- **Detection prefixes** are exercised by `crates/cgg/tests/detect_prefixes.rs` (JS form `const _x = require('{prefix}')`, line 36).
- **Decorator (attribute) rules**: only `lwc` (`@api`) and `cloudflare-agents` (`@callable`, `@unstable_callable`) use attributes (fixture: `C.doIt` rooted from `@api`). Other decorator matching is TypeScript/NestJS.

## 11. Test harness entries

- **Rules of kind `test`** for JS (WS24): `vitest`, `jest`, `mocha`, `node-test`, `playwright` and `js-test-globals` (rules.rs:9362-9584). Each mints ONE `<framework-entry>::test::<id>` node with an entry edge to each test callback. The block verbs gate only files `classify_test_file` marks as test code, and only called bare or chained off another block verb (`re.test(s)` is not a test). Harness choice is per file (`HarnessChoice`, resolve frameworks/mod.rs:1678; `harness_globals_rank`, rules.rs:27913): the harness the file imports, else the tree's globals harness (Jest, Mocha or Vitest, detected by import or config file), else `js-test-globals`. There are no `ava`, `tap`, `jasmine` or `cypress` rules.
- **Test blocks are callables**: each `describe`/`it`/`test`/hook callback is a `handler_at_<line>` closure (attribute `synthetic`, `test_role = support`) whose route is the description; a function passed by name (`test("x", namedCase)`) is entered too. Fixture (0.13.3) f1 (`test/a.test.js`, no harness import, `jest` only in `devDependencies`): `<framework-entry>::test::js-test-globals` → `handler_at_2` (`describe`) and `handler_at_3` (`it`), and `handler_at_3 -> useAll` high. Production code reached only from tests is `only-used-by-tests`, not dead.
- **Test-file classification** (`testfile.rs`):
  - By name, `.test.{js,jsx,mjs,cjs}` and `.spec.{js,jsx,mjs,cjs}` (testfile.rs:84-100; the `.spec.mjs`/`.cjs` arms were added in 0.11.1).
  - By directory, `test`, `tests`, `__tests__`, `spec`, `specs`, `testdata`, `e2e` (testfile.rs:35-45; test `generic_test_directories_are_the_weakest_signal`, testfile.rs:293).
- **`TEST_CLASS_MEMBERS_ARE_ROOTS`**: python, php and ruby only (rules.rs:27971). Not JS.
- **`test_defs` signal**: not declared, so the dead-code capability table shows `test_tagging: none` (fixture f3 dc.json).

## 12. Dead-code analysis

- **Capability row** (fixture f3 `dc.json`): `class: degraded`, `visibility: none`, `attributes: full`, `value_references: full`, `dispatch: full`, `exports: none`, `test_tagging: none`, **`max_confidence: medium`**.
  - The class is `Degraded` because the plugin does not declare `visibility` (caps.rs:163-173).
  - JS findings therefore never reach `high`: every finding in fixtures f3/f9 is `medium` or `low`.
- **Visibility**: class members get `Vis::Public`/`Private` (`#name`) through `class_member_vis` (javascript.rs:1382-1408). Module-level `export` is not modelled, so the signal is not claimed (javascript.rs:340-344, README.md:1527-1530). Evidence kinds seen: `language-lacks-visibility`, `public-visibility`.
- **Exports are not roots**: the JS plugin writes no `FileFacts::exports`, so the "declared exports are public API" root (roots.rs:890-915) never fires for JS. Fixture f3: `export function FnComp` reported `never-referenced`.
- **Roots seen** (fixture f3 `roots`; 0.13.3 adds `framework:test-harness` for the test harness nodes):
  - `framework:entry-node` (synthesized entries).
  - `framework:rule` (`react:base-type` for `componentDidMount`).
  - `toplevel:invocation`, a call from module top level (`em.on('data', onData)`, `app.get('/users', listUsers)`, and the call inside an anonymous `it(…)` block).
- **Conventional names**: JS is in `DUNDER_LANGS` (roots.rs:218), and `CONVENTIONAL_METHODS` (`toString`, `describe`, …; roots.rs:162-170) are roots.
- **`main`**: `UNIVERSAL_ENTRY` (roots.rs:20).
- **Implicitly invokable kinds**: getters, setters and constructors carry `implicitly-invokable-kind` evidence (fixture f9: `v`, `Svc.constructor`).
- **Doubt**: a same-named unresolved site downgrades a finding to `low` with `name-matches-unresolved-site` (fixture f9: `Repo.find` low).
- **Blind spot** listed for JS: "obj[expr] dynamic property access" (caps.rs:57).
- **Unreachable code**: `cfg::unreachable_after_terminator` with the `JS` spec runs under `--dead-code`. The spec has return/throw/break/continue terminators and hoisted function/class/var declarations (cfg.rs:135-150; javascript.rs:74-76; tests at cfg.rs:297-303).
  - Consumed by `cgg_resolve::unreachable`: under `--dead-code` an edge from a site in a region is capped at medium and keeps nothing alive (`incoming-only-from-unreachable-code`). Fixture (0.13.3) f1: `return 1; helper();` gave `dead -> helper` medium.
- **Caps**: `implements-external-contract` (needs `@Override`/`override` or an outside base). A JS class extending an outside base (`React.Component`) is not shown capped (fixture f3: `Widget.render` medium, but that is already the language cap). `macro-generated` is not applicable. `reflection` caps come from `dyn_uses` (section 15).
- **Synthetic closures and harness**: `handler_at_*` closures are rooted through their entry nodes.

## 13. Builtins & stdlib tables

- **`crates/cgg-core/src/stdlib/javascript.txt`**: 569 names, loaded as `("javascript", parse(JAVASCRIPT))` (stdlib.rs:187, 228).
  - Includes globals and methods: `console`, `log`, `map`, `then`, `push`, `join`, `AbortController`, …
  - Includes regex `$1`…`$9`.
  - Includes Node core module names (`fs` at line 176, `path` at 332).
- **Use**:
  - The step 1d by-simple fallback skips stdlib names (cross_file.rs:7110-7112).
  - Stdlib heads are classified in heads.rs:794.
  - With `--include-stdlib`, calls become `<stdlib>::…` exit nodes. Fixture f2: `readFileSync` (imported from `fs`) → `<stdlib>::readFileSync`, `path.join` → `<stdlib>::path::join`.
  - With `--include-external`, external package calls become `<external>::…` (fixture f2: `express`, `_::map`).
- **`CAST_INTRINSICS`, `CONSTRUCTING_METHODS`, `TOP_TYPES`, `CALLBACK_TYPE_CONSTRUCTORS`, `UNION_TYPE_CONSTRUCTORS`, `MAYBE_TYPE_WRAPPERS`**: no JS row (stdlib.rs:35-160).
- **`NULL_TYPE_MEMBERS`** has a `javascript` row (stdlib.rs:134). It is inert without annotations.
- **Implicit packages** (`SCALA_IMPLICIT_PACKAGES`-style): none for the screen; JS globals are covered by the stdlib name list. `IMPLICIT_IMPORTS` lists JS/TS globals for framework evidence only (0.14.0).
- **`rust_types`-like wrapper tables**: not applicable.
- **`--externals[=KINDS]`** (0.12.0) attributes every post-reconciliation stdlib/external site to a library and kind without changing any in-tree edge. Row: `crates/cgg/tests/externals.rs:116`.

## 14. Confidence & certainty

- **High** (observed):
  - Intra-file bare calls (`plain`, `helper`).
  - `this.m()` within the declaring class (`Base.run -> Base.step`).
  - `this.#m()`.
  - Optional-chained and tagged-template calls.
  - A typed receiver from `new X()` in the expression (`(new Child(3)).run()`).
  - A receiver typed by a constructed local in scope (`const b = new Base(1); b.run()`, fixture f1 0.13.3), and a member-read alias of one.
  - Same-file `super.m()`.
  - Import-anchored cross-file calls (fixture f2: ESM, CJS, barrel, workspace package, jsconfig alias, instance export; `CertainCtx::path`, cross_file.rs:5559-5571).
  - `new Dog()` imported → `Dog.constructor` high (fixture f5).
- **Typed-owner anchoring**: for JS the candidates must be **in the calling file** (`anchored`, cross_file.rs:5657-5679: `"javascript" | "typescript" => in_caller_file`). Only a lookup that reaches the `OwnerFacts` arm by bare type name is held to the caller's file; an imported type is bound `high` through the module path (`new Svc().run()` with `Svc` imported is high).
- **Medium**:
  - Duck-typed and by-name fan-out (`b.run()`, `x.sound()`, `getThing().run()`).
  - The name-convention receiver (`base.step()` → `Base.step`), weak.
  - Cross-file inherited members and cross-file `super` (fixture f5).
  - Step 1d by-simple fallback (fixtures f2, f7).
  - Constructor mapping through step 6 when the class is not directly imported (fixture f1 `Base.constructor` medium).
  - Object-literal method by name (`obj.m()` → `m`).
  - FFI Pass B.
  - `--reference-edges` edges.
- **Low**: framework-entry edges, descriptor links, inheritance dispatch (`--dynamic-dispatch`).
- **`uncertain` cause**: since 0.17.0 a `medium`/`low` edge in `-t json` carries an `uncertain` cause (`Uncertainty`, `cgg-core/src/graph.rs:68`). For JavaScript, fixtures (0.17.0, `b/javascript/unc`) give `guessed-type` (name-convention receiver), `out-of-scope` (another function's nested function) and, under `--dead-code`, `unreachable`; by-name fan-out gives `candidates` or `name-only` (`cross_file::cause_of`).
- **Never cross-file high**: a minified calling file (`minified_caller`, cross_file.rs:6228). Intra-file edges in a minified file remain high (fixture f11).
- **Mermaid `?` marker**: language-agnostic. An arrow with no `high` site gets a leading `?` (CLAUDE.md, cgg-format mermaid).

## 15. Dynamic use & reflection

- **`dynuse` coverage**: `REFLECTIVE` for `javascript` = `require`, `importScripts` (dynuse.rs:49). Both are in `DYN_MODULE_LOADERS` (facts.rs:203), so they count as **module-load** screens, which do not cap findings. JS has **no reflection screen**: `obj['name']()`, `this[name]()`, `Reflect.get/apply`, `globalThis['f']` and `eval` are not captured. Extraction runs only under dead-code signals (javascript.rs:77-79). The plugin does not declare the `dyn_uses` signal (javascript.rs:35-43).
- **Computed member calls** are dropped at extraction (section 03). This is the blind spot "obj[expr] dynamic property access" (caps.rs:57).
- **`eval`, `new Function(...)`**: recorded as ordinary calls named `eval`/`Function`. They are opaque; fixture f4 showed no edge to `helper` from `eval('helper(1)')`.
- **`require(variable)`, dynamic `import(x)`**: no import record and no dyn-use (`require(name)` with a non-literal argument is ignored, dynuse.rs:117-125).
- **`Function.prototype.call/apply/bind`**: not followed (fixture f4).

## 16. Known gaps & limitations

- **Callables missing**: anonymous object-literal function values; anonymous default exports; anonymous IIFEs; `static {}` blocks (fixtures f1, f4, f9).
- **Owner-less QNs**: object-literal methods, `X.prototype.m = …`, `exports.m = …` and nested functions get bare QNs. Prototype classes cannot be told apart, and calls on them bind by name (fixtures f1, f4).
- **Duplicate QNs** for getter/setter pairs (fixture f1 `Base.label` ×2).
- **No field type inference**: `this.f = new Foo(); this.f.m()` is not typed (fixture f1, 0.13.3; still fans out to `Foo.m` and `Bar.m` at 0.15.1). Constructed locals are typed since WS23.
- **Dynamic import / computed access / `call`/`apply`** are not followed (fixtures f4, f2).
- **JSX element names are calls** since 0.15.0 (`<Panel/>` → `Panel`). A class component's element reaches no method, and its `render` is not rooted (next item). JSX attribute values are references under `--dead-code`/`--reference-edges` (section 03).
- **The `react` rule omits `render`** (rules.rs:11475-11498; fixture f3 `Widget.render` dead).
- **Detect-only web frameworks**: hapi, fastify, remix, sveltekit, nuxt, astro, feathers, express-gateway, meteor, sails (`gap_for`, rules.rs:~28445). Koa, socket-io and Next.js (file routes) enumerate, and Yoga/Apollo resolver maps are entered by `graphql-resolvers`.
- ~~Named-function-in-registrar duplicate~~: fixed; the entry targets the named function (0.15.1 re-check).
- ~~Express `app.use(fn)` without a route~~: an entry since 0.15.1 (#24), when the receiver is router-named and the file imports Express.
- **Dead-code ceiling is medium** (no `visibility`/`exports` signal); exports are not roots (section 12).
- **No camelCase napi mapping** (section 09).
- **External vs not-in-imported-module** misfiling for an unknown member of a workspace package (`core.missing`, still `<external>::core::missing` at 0.15.1). Run-time-built exports remain; tsconfig `paths` targets and `next/…`-style directories are handled since 0.11.1.
- **Bundler-only aliases** are not read (CHANGELOG.md:1214).
- **Inheritance base resolution depends on how the root is written** (found 0.17.0): with a root written `.` or `./x` (file paths `./a/shape.js`), `--dynamic-dispatch` falls back to the base's name and links same-named bases in other modules to each override; the same tree given as `x` or an absolute path resolves the base through the import (section 06). Python is not affected.
- **WS14 follow-up**: "a JS/TS prop holding a bound action creator of the same name when the file does not import it" (CHANGELOG.md:1351-1352).
- **Shebang**: `node` and `nodejs` (the interpreter must equal the keyword since WS25, so `ts-node` is TypeScript); `bun`/`deno` scripts are classed as TypeScript (fixture f6).
- **`.es6`, `.vue`, `.svelte`, `.astro`** are not analyzed.
- **Parse errors** can misclassify functions as methods (fixture f6 `ok`).
- **Ignored tests**: none for JavaScript; the workspace's seven `#[ignore]` tests (0.17.0) are six template-rewrite tests (`razor.rs`, `erb.rs`, `eex.rs`, `haml.rs`) and one micro-benchmark (`intra_file.rs`, `enclosing_lookup_linear_vs_index_micro`).

## Summary scorecard

| section | support | note |
| --- | --- | --- |
| 01 Detection & parsing | full | `.js/.mjs/.cjs/.jsx` and the `node` shebang; JSX via the JS grammar; minified handling; no error-recovery re-parse |
| 02 Callables extracted | partial | functions, arrows, classes, class-field functions, accessors, CJS assignments, test callbacks; anonymous object values and IIFEs missing; owner-less prototype and object members |
| 03 Call-site forms | partial | bare, member, `new`, optional, tagged, chained, value refs (incl. `bind`, JSX attributes), member-read aliases, JSX component elements (0.15.0); computed access, call/apply, dynamic import missing |
| 04 Imports & module resolution | full | ESM, CJS (block/function-scoped `require` since 0.16.1), re-export barrels, default/instance exports, package.json/deno/jsconfig/tsconfig names and exports; dynamic import missing |
| 05 Type inference & receiver typing | partial | `new X().m()`, constructed locals in scope, member-read aliases, same-file lowercase-name convention (weak, medium); no field typing |
| 06 Inheritance, dispatch & overloading | partial | `extends` bases, `super`, inherited members, inheritance fan-out (base resolved through imports since 0.16.1, except under a `./` root); prototype/mixin inheritance not modelled; no overloads |
| 07 Scoping & shadowing | full | locals, shadowed-by-local, lexical nesting (not in minified files) |
| 08 Macros, preprocessor & codegen | n/a | no macro system; only synthetic `handler_at_*` closures; JSX component elements are calls |
| 09 FFI & cross-language links | partial | napi/wasm-bindgen callable-to-callable by exact name only; descriptor links work; client/server channels (HTTP, Socket.IO, IPC, events, …; 0.15.1) |
| 10 Frameworks & entry points | partial | 70 rules (0.15.1); most enumerate (express incl. route-less `use`, koa, socket-io, nextjs file routes, hono, electron, lambda, cloud functions, event emitter, agent/MCP SDKs, …); hapi, fastify, remix, sveltekit, nuxt, astro, feathers, express-gateway, meteor, sails, vue, svelte are detect-only gaps |
| 11 Test harness entries | full | jest/vitest/mocha/node-test/playwright/js-test-globals harness nodes over `handler_at_*` test callbacks |
| 12 Dead-code analysis | partial | capped at medium (degraded: no visibility/exports signal); exports not roots; unreachable regions consumed |
| 13 Builtins & stdlib tables | full | 569-name stdlib list including Node core modules; no cast/construct tables (none needed) |
| 14 Confidence & certainty | partial | high for intra-file, `this`, and import-anchored calls; typed-owner high only within the caller's file; much medium fan-out |
| 15 Dynamic use & reflection | minimal | only `require`/`importScripts` module-load screens; no reflection screen for `obj[k]` |
| 16 Known gaps & limitations | n/a | see list above |
