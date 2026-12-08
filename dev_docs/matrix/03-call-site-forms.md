# 03. Call-site forms

> **Re-checked against 0.17.0 on 2026-12-08.** The QL (CodeQL) row is new, checked against `crates/cgg-lang/src/plugins/ql.rs`, the `ql_*` tests in `crates/cgg/tests/resolve.rs`, and fixtures under `target/scratch/docs-fx2/m0105/{ql,ql02,ql03,ql05}` run through the 0.17.0 binary (cited as **fx17:…**). The column totals were recomputed over 49 languages. No other row changed in 0.16.0–0.17.0 in this category. Earlier notes follow.
>
> **Earlier: re-checked against 0.15.1 on 2026-12-04.** Changes in 0.14.0–0.15.1 were checked against the code and with fixtures under `target/scratch/matrix-audit/fx-m0104-mx/{m03,asm2,apexsql}` run through the 0.15.1 binary with `--reference-edges` (cited as **fx15:m03/…**): JSX component calls, Rust value references beyond arguments, Dart arrow-closure calls, Groovy explicit type arguments, the 0.14.0 assembly branch and operand recording, Julia value references and registrar capture, Lua/Fortran/Kotlin/Swift registrar capture; the Apex and SQL rows are new. Re-confirmed open at 0.15.1: Haskell `Q.foo`, OCaml `B.foo`, Julia `A.fa` (one dotted name), Perl `P::f()`, Fortran `s%m()`, R `lapply(x, f)`, Solidity modifier invocations, Dart cascades, Java generic construction. The **Columns** table's greps still describe the 0.11.0 code. Cells marked ❔ (including most Apex cells) remain unverified, and the column totals below are recomputed over 48 languages from the cells as they now stand.
>
> **Earlier: re-checked against 0.13.3 (2026-11-25).** Written against 0.11.0. Re-verified at 0.13.3 with one fixture per language under `scratchpad/matrix-docs/m03/` (29 languages, run with `--reference-edges`): the **ValRef**, **Ctor** and **Arity** columns, ObjC **Bare**, Groovy **ParenLess**, Ruby **Super**, F# **Ops**, and parity gaps 1–4, 6, 11 and 18. Each changed cell's note starts with the release that changed it; the remaining text is the 0.11.0 note and may describe a part since fixed. The **Columns** table's "how it was checked" greps describe the 0.11.0 code. Other cells (Qual, Chain, Peel, Gen, CallOp, Accessor, Kwargs, ImplRecv, Embedded) were not re-run, except that Julia `Mod.f()`, Haskell `B.foo` and OCaml `B.foo` were confirmed still unbound.

**Definition.** A *call-site form* is a syntactic shape in source that a language plugin turns into a `RefRecord` (a reference from the enclosing callable to a name), together with the flags it attaches to that record. Those flags are `receiver_hint`, `typed_receiver`, `path_receiver`, `arity`, `kwargs`, `paren_less`, `value_ref`, `implicit_receiver`, `invocant`, `arrow` and `arg_type`. This category covers which shapes are *recorded* and *what the record carries*: bare, member, qualified/path, chained, constructor, explicit generics, operators and call operators, paren-less calls, accessors, value references and callbacks, registrar arguments, arity and keyword arguments, implicit receivers, and calls embedded in strings or macros. How a recorded site is later *bound* belongs to sections 04–07. This matrix still marks a form ⬜ or 🟡 when it is recorded in a shape that can never bind, for example Julia's `Mod.f` recorded as one dotted name, or Java's `new Box<String>` recorded under the name `Box<String>`. For the interface languages (Smithy, Protobuf, GraphQL, OpenAPI, AsyncAPI), the "call" is a type or `$ref` reference. Their **Bare** column means "a plain reference is recorded" and **Qual** means "a qualified/pointer reference keeps enough of its path to bind correctly".

Sources: section 03 and scorecard row 03 of every `dev_docs/languages/<lang>.md`, then spot-checks against the code and the fixtures listed at the end. Where a language doc and the code or a fixture disagreed, the matrix follows the code or fixture (see **Doc corrections**).

## Legend

| mark | meaning |
| --- | --- |
| ✅ | full: the form is recorded and carries what the resolver needs |
| 🟡 | partial: recorded in some shapes only, recorded in a shape that rarely binds, or wired but inert |
| ⬜ | none: the language has the concept, but cgg records nothing usable for it |
| — | n/a: the concept does not exist in the language, or is not a separate syntactic form there |
| ❔ | unverified: no language doc covers it and no fixture was run, so it is left ungraded |

## Columns

| column | what full support means | reference implementation | how it was checked across plugins |
| --- | --- | --- | --- |
| **Bare** | `f(x)` (or the language's plain application or command) is recorded as a name with an empty receiver | every plugin | §03 of each doc |
| **Member** | `recv.m()` / `recv->m()` / `[recv m]` / `$o->m` / `obj:m()` is recorded as name `m` plus the receiver text | rust.rs:2263-2287 `receiver_text` | §03 of each doc |
| **Qual** | `ns::f()`, `pkg.F()`, `Mod.f`, `m:f` and `Type::m()` are split into a scope receiver and a name, and can bind; `path_receiver` is set where the resolver needs it | Rust `path_receiver` (rust.rs:2041-2086); C++ `split_qualified` (cpp.rs:970-993); Elixir `remote_target` (elixir.rs:98-128) | grep: only cpp, rust and elixir set `path_receiver` to a computed value |
| **Chain** | `a.b().c()`: both calls are recorded, and the outer receiver is typed from the inner callee's declared return type. 🟡 means both calls are recorded but the outer one only fans out by name | Go `go_result_type` for package functions; Zig `zig_generic_call` (libscope.rs:1690-1768) | §03 / §05 of each doc |
| **Peel** | `(x).m()`, casts `(T)x`/`x as T`, constructions `new T().m()`/`T().m()` and `x!`/`await x`/`try x` are peeled, and a cast or construction sets `typed_receiver` | `cgg_lang::receiver::peel` (receiver.rs) | grep: `typed_receiver` is assigned a computed value in cpp, dart, go, groovy, javascript (also used by typescript), php, python, swift, java, csharp, kotlin, ruby and scala |
| **Ctor** | a construction (`new T()`, `T()`, `T.new`, `[T alloc]`, `T::new`) reaches the constructor callable, and constructor delegation (`this(…)`, `super(…)`, `: base(…)`) is a call | `constructor_names` (cross_file.rs:383-391): python, javascript/typescript, php, ruby only; C++ `record_new` (cpp.rs:720-738); Kotlin binds to the class's `Constructor` node | cross_file.rs:383-391 read directly; fixtures `jv`, `cs`, `sw`, `rb`, `sup` |
| **Gen** | explicit type arguments (`f::<T>()`, `f<T>()`, `f[T]()`, `Foo{T}()`) are stripped so the call is recorded under its bare name | cpp.rs:950-968 `callee_name`; csharp.rs:633-646 | §03 of each doc |
| **Super** | `super.m()`, `base.M()`, `parent::m()`, `SUPER::m` and `this->Base::m()` are recorded with a receiver the base-chain walk understands | csharp.rs:573-578 (rewrites `base` to `super`); Perl `SUPER` (perl.rs:422-433) | §03 / §06 of each doc; CLAUDE.md (Java/Scala `super.m()` through the base chain) |
| **?.** | null-safe or optional member calls (`x?.m()`, `x&.m`, `$x?->m()`, `x*.m()`) are recorded as member calls on `x` | csharp.rs:591-599 | §03 of each doc |
| **Ops** | operator, infix and pipe uses that invoke user code (`a + b` to `operator+`/`__add__`/`plus`, `` a `f` b ``, `x \|> f`, `a \| b` in shells) are recorded as calls | Elixir pipes record the right-hand call with arity + 1 (elixir.rs:790-806); Bash and PowerShell pipelines record every command | §03 of each doc; fixture `sup/b.py` (Python `a + b` gives no edge to `__add__`), fixture `kt` (no `Op.plus`) |
| **CallOp** | calling an object or a function-valued variable (`obj()` to `__call__`/`invoke`/`apply`/`operator()`, `$f()`, `f.()`, `(*fp)()`) reaches something | `call_operator_names` (cross_file.rs:394-401): python, php, ruby only; php and ruby never record `local_types`, so only Python works | cross_file.rs:394-401 read directly |
| **Accessor** | property getter and setter syntax (`a.p` for `@property`/`get p()`/C# `P { get; }`/Swift computed properties/Kotlin `get()`) is recorded as a call | Scala paren-less sites (scala.rs:297-324) | fixture `acc` (python, csharp, js, swift, scala, php) |
| **ParenLess** | a call written without parentheses (`helper`, `add 1, 2`, `local_amp;`, `transform 3`) is recorded, with `paren_less` set where pruning is needed | ruby.rs:146-158 and scala.rs:297-324, pruned by `value_refs::prune_paren_less` (value_refs.rs:125-154) | grep: only ruby and scala set `paren_less` |
| **ValRef** | a function passed or stored as a value, *outside* registrar verbs (arguments, assignment right-hand sides, `return`, method references, method groups, captures), becomes a `Via::Reference` site | Python `capture_value_refs` + `capture_value_position` (python.rs:316, 486); Java method references (java.rs:385-441); C# method groups (csharp.rs:456-562); Elixir `&f/n` (elixir.rs:183-207) | grep: `capture_value_refs`/`capture_value_position` are called only from python.rs; `value_ref` is set only in csharp, elixir, java and python; Rust uses the `VALUE_REF_HINT` sentinel (rust.rs:2289-2360) |
| **Registrar** | arguments of a call whose last segment is a registrar verb (`app.get('/x', h)`) are captured as value or string refs. ✅ captured; 🟡 wired but partial or inert; ⬜ a rule for the language declares verbs, or names the missing capture as its gap, but the plugin does not capture; — no registrar-shaped rule exists | `registrar::capture` (registrar.rs:424-505); own implementations in perl.rs:518-611, elixir.rs:413-669 and clojure.rs | grep: `registrar::capture` is called from c, cpp, csharp, elixir, go, java, javascript, php, python and ruby. Registrar verbs are declared for c, clojure, cpp, csharp, elixir, go, javascript, perl, php, python, ruby, rust, swift and typescript (awk over rules.rs `registrars:`). Plugins that ignore `ExtractCtx` (`_ctx`): asm, asyncapi, bash, cmake, dart, erlang, fortran, fsharp, graphql, groovy, haskell, hcl, julia, kivy, kotlin, lean, lua, nix, objc, ocaml, openapi, powershell, proto, r, scala, smithy, solidity, starlark, swift, verilog, vhdl, zig |
| **Arity** | `RefRecord::arity` is set, so overload or clause sets can be narrowed. — for languages with neither overloading nor clause sets of different arity | java.rs:182-184, 367; cpp.rs:820-823; scala.rs:451-457; erlang.rs:255-257; elixir.rs:790-806 | grep: `arity` is assigned a computed value only in cpp, elixir, erlang, java and scala; `OVERLOAD_ARITY_LANGS = ["java","scala","cpp"]` (type_hints.rs:1583) |
| **Kwargs** | named or keyword arguments are recorded in `RefRecord::kwargs`, so `signature_accepts` can narrow fan-out | python.rs:829-839, used by cross_file.rs:755 | grep: only python.rs fills `kwargs` with a non-empty value |
| **ImplRecv** | a receiver supplied by syntax rather than written at the site: Kotlin scope-function lambdas, Perl invocant, Kivy rule context, Groovy closure delegate, Dart cascades, Swift implicit member `.foo()`, Lean leading-dot `.red` | kotlin.rs:110-142, 250-276, 512-522 (`implicit_receiver`); perl.rs:416-421 (`invocant`) | grep: `implicit_receiver` is set only by kotlin; `invocant` only by perl |
| **Embedded** | calls inside string interpolation, macro arguments or token trees, tagged templates, heredocs and quotations are recorded | rust.rs:1491-1660 `refs_from_token_tree` | fixture `emb` (11 languages), plus §03 of each doc |

## The matrix

| language | Bare | Member | Qual | Chain | Peel | Ctor | Gen | Super | ?. | Ops | CallOp | Accessor | ParenLess | ValRef | Registrar | Arity | Kwargs | ImplRecv | Embedded | notes |
| --- | :-: | :-: | :-: | :-: | :-: | :-: | :-: | :-: | :-: | :-: | :-: | :-: | :-: | :-: | :-: | :-: | :-: | :-: | :-: | --- |
| rust | ✅ | ✅ | ✅ | 🟡 | ✅ | — | ✅ | — | — | ⬜ | ⬜ | — | — | ✅ | ✅ | — | — | — | ✅ | *(0.14.0: function values in tuples, arrays, struct fields, `let`/`const`/`static` initialisers, `return`, `vec![…]` and method receivers are value references, fx15:m03 `a.rs`: `run -> conv`, `run -> other` `reference` high.)* Operator-trait uses (`a + b`, `x[i]`) and closure-field calls `(w.cb)()` record no site |
| python | ✅ | ✅ | ✅ | 🟡 | ✅ | ✅ | — | ✅ | — | ⬜ | ✅ | ⬜ | — | ✅ | ✅ | — | ✅ | — | ✅ | Operator dunders, `with` (`__enter__`/`__exit__`), subscript-dispatched `h['a']()` and `@property` reads create no edges |
| kivy | ✅ | 🟡 | 🟡 | 🟡 | — | — | — | — | — | — | — | — | — | ⬜ | — | — | — | 🟡 | — | `ids.<id>.m()` and `self.parent.m()` lose their owner; paren-less handler refs `on_press: root.by_ref` are not recorded |
| javascript | ✅ | ✅ | ✅ | 🟡 | ✅ | 🟡 | — | ✅ | ✅ | — | ⬜ | ⬜ | — | ✅ | ✅ | — | — | — | ✅ | *(0.15.0: JSX elements naming a component, `<Panel/>`, `<UI.Button>`, are calls, fx15:m03 `a.jsx`: `App -> Panel` high; 0.14.0: options-object handlers and registrar slots are captured.)* *(0.11.1: `xs.map(mapper)`, `setTimeout(mapper)` are references, and `super(…)` reaches the base constructor; fx m03/js.)* 0.11.0 note: Functions passed as values are captured only under a registrar verb: `[1].map(mapper)`, `setTimeout(cb)` give nothing even with `--reference-edges` |
| typescript | ✅ | ✅ | ✅ | 🟡 | ✅ | 🟡 | ✅ | ✅ | ✅ | — | ⬜ | ⬜ | — | ✅ | ✅ | ✅ | — | — | ✅ | *(0.15.0: JSX components are calls; 0.14.0: options-object handlers and registrar slots.)* *(0.11.1: value references as JS; every call records its argument count, TS joins `OVERLOAD_ARITY_LANGS`.)* 0.11.0 note: Same walker as JS: value refs only under registrar verbs; `super(...)`, `obj['m']()` and `import()` unrecorded |
| go | ✅ | ✅ | ✅ | 🟡 | ✅ | — | ✅ | — | — | — | ⬜ | — | — | ✅ | ✅ | — | — | — | — | *(0.11.1: functions used as values are `value_ref` references, fx m03/go.)* 0.11.0 note: Funcs passed to ordinary calls (`sortSlice(xs, less)`) and func values called through a variable produce no edge |
| java | ✅ | ✅ | ✅ | 🟡 | ✅ | 🟡 | 🟡 | ✅ | — | — | — | — | — | ✅ | 🟡 | ✅ | — | — | — | *(0.11.1: `this(…)`/`super(…)` delegation is recorded and binds, fx m03/java; `new Box<String>()` still made no edge at 0.15.1; the `socket-io` Java rule declares registrars since 0.15.1.)* 0.11.0 note: `new Box<String>()` / `new Box<>()` never reach the constructor, and `this(...)`/`super(...)` delegation is not recorded |
| kotlin | ✅ | ✅ | ✅ | 🟡 | ✅ | ✅ | ✅ | ✅ | ✅ | ⬜ | ⬜ | ⬜ | — | ✅ | 🟡 | ✅ | ⬜ | ✅ | ✅ | *(0.15.1: a call naming a registrar verb mints each trailing lambda as a `handler_at_<line>` handler; other registrar arguments are not recorded.)* *(0.11.1: `::f` callable references are references and every call records its argument count; fx m03/kt.)* 0.11.0 note: No arity and no `::name` reference capture, although Java (same JVM model) has both; operator/infix calls invisible |
| c | ✅ | ✅ | — | 🟡 | — | — | — | — | — | — | ⬜ | — | — | ✅ | ✅ | — | — | — | 🟡 | *(0.11.1: functions used as values are `value_ref` references, fx m03/c.)* 0.11.0 note: Calls through `(*fp)()`, `f()()`, `table[i]()` dropped; functions named in initializers/assignments are not references |
| cpp | ✅ | ✅ | 🟡 | 🟡 | ✅ | ✅ | ✅ | ✅ | — | ⬜ | ⬜ | — | — | ✅ | ✅ | ✅ | — | — | ✅ | *(0.11.1: function values are references and member initializers `D() : B(1)` reach `B::B`; fx m03/cpp.)* 0.11.0 note: Operator expressions and `operator()` are never call sites; function values outside registrar verbs and declaration-construction make no edge |
| csharp | ✅ | ✅ | ✅ | 🟡 | ✅ | ✅ | ✅ | ✅ | ✅ | ⬜ | ⬜ | ⬜ | — | ✅ | 🟡 | ✅ | ⬜ | — | ✅ | *(0.11.1: `new T(…)` and `: this()`/`: base()` bind the constructor; every call records its argument count; fx m03/cs; 0.14.0: a method group through a field, parameter or local passed as an argument, `Create(_svc.GetTime)`, is a reference.)* 0.11.0 note: `new T(...)` and `: this()/: base()` produce no constructor edge; no arity although C# overloads like Java |
| bash | 🟡 | — | ⬜ | — | — | — | — | — | — | ✅ | ⬜ | — | — | ⬜ | — | — | — | — | 🟡 | Calls inside a command's arguments (`echo "$(f)"`) and inside `local`/`export` values are never walked (bash.rs:60-69) |
| ruby | ✅ | ✅ | ✅ | 🟡 | ✅ | ✅ | — | ✅ | ✅ | ⬜ | ⬜ | 🟡 | ✅ | ✅ | ✅ | — | ⬜ | — | ✅ | *(0.11.1: `Foo.new` reaches `initialize`, bare `super` binds, `method(:x)` is a reference; fx m03/rb.)* 0.11.0 note: `Foo.new(...)` never reaches `initialize`; bare `super` draws no edge; setters, operators, `&method(:x)` unrecorded |
| swift | ✅ | ✅ | ✅ | 🟡 | 🟡 | 🟡 | ✅ | ✅ | 🟡 | ⬜ | ⬜ | ⬜ | — | ✅ | 🟡 | ✅ | ⬜ | ⬜ | ✅ | *(0.11.1: `W(n:)` reaches `init` at `medium`, functions as values are references, calls record arity and labels; fx m03/swift.)* 0.11.0 note: Constructor calls never bind `init` (swift missing from `constructor_names`); `ExtractCtx` ignored, so no registrar or value-ref capture (stale since 0.11.1: `registrar::capture` and `record_inline_handlers` run for receiver-qualified rules such as `Lambda.run`; Vapor route closures still get no handler) |
| lua | ✅ | ✅ | ✅ | 🟡 | — | — | — | — | — | ⬜ | ⬜ | — | — | ✅ | ✅ | — | — | — | — | *(0.11.1: functions used as values are `value_ref` references, fx m03/lua; 0.14.0: `registrar::capture` is called, busted blocks minted.)* 0.11.0 note: Callbacks (`pcall(run2)`, `table.sort(t, cmp)`) and local aliases are not references; `require('m').g()` not resolved through the module |
| php | ✅ | ✅ | 🟡 | 🟡 | ✅ | ✅ | — | ✅ | ✅ | — | ⬜ | ⬜ | — | ✅ | ✅ | — | ⬜ | — | ✅ | *(0.11.1: `new Foo()` reaches `__construct`; callable strings/arrays at the callback position of `PHP_CALLABLE_ARG_FUNCS` are references; fx m03/php.)* 0.11.0 note: `new Foo()` is not a call site; `$fn()`/`$inv()` never reach `__invoke` (no `local_types`); callable strings/arrays only under registrar verbs |
| dart | ✅ | ✅ | ✅ | 🟡 | ✅ | 🟡 | ✅ | ✅ | ✅ | ⬜ | ⬜ | ⬜ | — | ✅ | ⬜ | — | ⬜ | ⬜ | ✅ | *(0.11.1: tear-offs are references, fx m03/dart; cascades still record nothing at 0.15.1; 0.14.0: a call inside an arrow closure, `() => save()`, is recorded, fx15:m03 `W::b -> save` high.)* 0.11.0 note: Cascades `..m()`/`?..m()` record nothing; tear-offs and handlers passed as values unrecorded; unnamed ctor binds same-file only |
| scala | ✅ | ✅ | ✅ | 🟡 | ✅ | ✅ | ✅ | ✅ | — | ⬜ | ⬜ | ✅ | ✅ | ✅ | — | ✅ | ⬜ | — | ✅ | *(0.11.1: method values and names in argument position are references; `new K(…)` and `this(…)` reach the constructor; fx m03/scala.)* 0.11.0 note: Infix method calls, `apply` sugar (`Ops(3)`) and functions passed as values are unrecorded; curried calls get a garbage outer name |
| hcl | ✅ | — | 🟡 | — | — | — | — | — | — | — | — | — | — | ⬜ | — | — | — | — | ✅ | Traversals (`var.x`, `aws_s3_bucket.b.id`, `depends_on`, `module.source`) — Terraform's real dependency form — are not references |
| zig | ✅ | ✅ | ✅ | 🟡 | 🟡 | — | ✅ | — | — | — | ⬜ | — | — | ✅ | — | — | — | — | — | *(0.11.1: functions used as values are `value_ref` references, fx m03/zig.)* 0.11.0 note: Field-chain receivers untyped; function values, `@call`, `@export` and function-pointer params not references |
| objc | ✅ | 🟡 | ✅ | 🟡 | ⬜ | ⬜ | — | 🟡 | — | — | ⬜ | ⬜ | — | 🟡 | — | — | — | — | — | *(0.11.1: plain C calls are recorded, fx m03/objc `A::m -> helper`; `@selector(…)` and C function values are references.)* 0.11.0 note: C `call_expression`s are never recorded (no arm in objc.rs:59-160): `NSLog`, `dispatch_async`, every C helper and block call are invisible |
| r | ✅ | ✅ | 🟡 | ⬜ | — | — | — | — | — | 🟡 | ⬜ | — | — | ⬜ | ⬜ | — | ⬜ | — | — | Functions passed as values (`lapply(x, f)`, `do.call(f, ...)`) and string-named calls are not captured (re-confirmed at 0.15.1, fx15:m03 `a.R`); `%op%` infix invisible |
| groovy | ✅ | ✅ | ✅ | 🟡 | ✅ | ✅ | ✅ | ❔ | ✅ | ⬜ | ⬜ | ❔ | ✅ | ✅ | — | ✅ | ⬜ | ⬜ | ⬜ | *(0.11.1: method pointers are references, constructors are callables, calls record arity; 0.13.1: command expressions (`helper 1`) are calls; fx m03/groovy; 0.14.1: explicit type arguments `this.<String>id("a")` are recorded under the bare name, fx15:m03 `U.m -> U.id` high.)* 0.11.0 note: Paren-less command calls (`println "y"`, the whole Gradle DSL) are silently dropped; no method pointers `this.&m` |
| julia | ✅ | ⬜ | ⬜ | ⬜ | — | 🟡 | ✅ | — | — | ⬜ | ⬜ | — | — | ✅ | 🟡 | ⬜ | ⬜ | — | ✅ | *(0.14.0: call and macro arguments, keyword values, `=` right sides, returns, vector/tuple elements and `=>` values are value references, and registrar arguments (route closures, `do` blocks) are captured; fx15:m03 `jl/main.jl`.)* Qualified `Mod.f()` and `obj.f()` are still recorded as one dotted name and never bind (re-confirmed at 0.15.1); broadcast `f.(x)`, pipes and infix unrecorded |
| perl | ✅ | ✅ | 🟡 | 🟡 | — | — | — | ✅ | — | ❔ | ⬜ | — | ✅ | 🟡 | ✅ | — | — | ✅ | ⬜ | `Pkg::f()` never binds, even same-file (intra_file.rs:336 skips `::` names), and records a spurious `Pkg` ref; `\&f` is read as a direct call, and sub names are value references only inside registrar arguments (fixture `target/scratch/matrix-apply/vr/pl`) |
| elixir | ✅ | ⬜ | ✅ | — | — | — | — | ⬜ | — | ✅ | ⬜ | — | 🟡 | ✅ | ✅ | ✅ | — | — | ✅ | Variable-receiver calls `x.f()` and anonymous `f.()` never bind; special forms and `@attr` lines are emitted as external call noise |
| erlang | ✅ | — | 🟡 | — | — | — | — | — | — | — | ⬜ | — | — | ✅ | — | ✅ | — | — | ❔ | *(0.11.1: `fun f/N` and MFA tuples are references, fx m03/erl; 0.14.0: `fun ?MODULE:f/N`, `{?MODULE, f, Args}`, any-arity `{M,F,A}` and map-value `{M,F}` are references too.)* 0.11.0 note: `fun f/1` references, `?MACRO(...)` invocations and MFA `apply`/`spawn` unrecorded; `Mod:f()` mis-bound to the local `f` at high |
| fortran | 🟡 | ⬜ | — | — | — | — | — | — | — | ⬜ | ⬜ | — | — | ⬜ | 🟡 | ⬜ | — | — | — | *(0.14.0: registrar arguments are captured for the one rule declaring Fortran registrars, `esmf-nuopc`; a procedure passed to any other call is not a value reference.)* Type-bound calls `s%m()` are silently dropped (re-confirmed at 0.15.1); array element reads `arr(i)` are recorded as calls |
| clojure | ✅ | ⬜ | ✅ | — | — | ⬜ | — | — | — | ⬜ | ❔ | — | — | ✅ | ✅ | ⬜ | — | — | 🟡 | *(0.11.1: `(map inner xs)` is a reference, `#(…)` bodies are read and `#_` forms skipped; fx m03/clj.)* 0.11.0 note: Functions passed as values (`(map inner xs)`, `partial`, `comp`) unrecorded; `#(...)` bodies skipped; `#_`/`comment` forms produce false high edges |
| haskell | 🟡 | — | ⬜ | — | — | — | ❔ | — | — | ⬜ | ⬜ | — | — | ✅ | ⬜ | — | — | — | — | *(0.11.1: `map g xs` and operator operands are references, fx m03/hs; qualified `B.foo` still made no edge at 0.13.3.)* 0.11.0 note: Qualified calls `M.lookup` are never emitted — idiomatic `import qualified` code produces no edges; operators, composition, nullary refs dropped |
| ocaml | ✅ | ⬜ | ⬜ | — | — | ⬜ | — | — | — | ⬜ | ❔ | — | — | ✅ | ⬜ | — | ⬜ | — | — | *(0.11.1: `xs \|> List.map f` makes `f` a reference, fx m03/ml; qualified `B.foo` still made no edge at 0.13.3.)* 0.11.0 note: `\|>`/`@@` pipelines (infix) record nothing for the applied function, and qualified `B.foo` never resolves |
| powershell | 🟡 | ✅ | 🟡 | 🟡 | ⬜ | ✅ | — | ⬜ | — | ✅ | ⬜ | — | — | ⬜ | — | ⬜ | ⬜ | — | ✅ | *(0.11.1: `[T]::new()` reaches the constructor, fx m03/ps.)* 0.11.0 note: Command matching is case-sensitive and aliases are never expanded; `[T]::new()` misses the constructor; cast receivers bind false high |
| solidity | ✅ | ✅ | ✅ | ❔ | ⬜ | 🟡 | — | 🟡 | — | ⬜ | ⬜ | — | — | ⬜ | — | ⬜ | ⬜ | — | — | *(0.11.1: `new O()` reaches its constructor and base-constructor invocations are recorded; modifier invocations still made no edge at 0.13.3, fx m03/sol.)* 0.11.0 note: Modifier invocations, base-constructor calls, `emit`/`revert` and `new C(...)` (garbled name `new Other`) make no edge |
| fsharp | ✅ | 🟡 | 🟡 | ⬜ | ⬜ | ⬜ | ✅ | ❔ | — | 🟡 | ❔ | ❔ | — | ✅ | ⬜ | ⬜ | ⬜ | — | ✅ | *(0.11.1: a pipeline operand (`1 \|> f`, `List.map f`) is a reference, and an application folded into an operator expression is a call of its right operand; fx m03/fs.)* 0.11.0 note: Pipelines `x \|> f` (the dominant style) record nothing; receivers of two or more segments are silently dropped |
| starlark | ✅ | ✅ | 🟡 | 🟡 | — | — | — | — | — | — | ⬜ | — | — | ⬜ | — | — | ⬜ | — | — | Top-level calls (every BUILD-file macro invocation) have no enclosing callable, so BUILD files contribute no edges; `rule(implementation=_impl)` not a ref |
| cmake | 🟡 | — | — | — | — | — | — | — | — | — | ⬜ | — | — | ⬜ | — | — | — | — | — | Command names are case-insensitive in CMake but matched case-sensitively; `cmake_language(CALL fn)`/`variable_watch` invisible |
| nix | ✅ | ✅ | ❔ | — | — | — | — | — | — | ⬜ | ⬜ | — | — | ⬜ | — | — | — | — | ✅ | Curried applications are recorded twice at the same byte; parenthesised callees, pipes and functions passed as values dropped |
| verilog | 🟡 | ⬜ | ⬜ | — | — | — | — | ⬜ | — | — | — | — | ⬜ | — | — | — | — | — | ⬜ | Task enables and function calls (`twice(3)`, `show;`) are not recorded — only module/interface instantiation and `$system` calls |
| vhdl | ⬜ | — | ⬜ | — | — | — | — | — | — | ⬜ | — | — | ⬜ | — | — | ⬜ | — | — | — | Only `architecture ... of <entity>` is a reference; function/procedure calls and entity/component instantiation are not (UVVM: 0 edges) |
| asm | ✅ | — | — | — | — | — | — | — | — | — | ⬜ | — | — | ✅ | — | — | — | — | ⬜ | *(0.14.0: RISC-V `j`/`tail`/`b*`, ARM `cbz`/`tbz`/`b.<cond>` and x86 `jcc` branches are recorded; local labels are no longer callables; `call *%rax` no longer records `rax`; `la`/`adr`/`lea`/`ldr =`/`$sym` operands and `.word`/`.quad`/`.set` values are value references; fx15:m03 `a.S`, fx15:asm2.)* Macro invocations (`ENTRY`, `.macro` bodies) are not expanded |
| smithy | ✅ | — | 🟡 | — | — | — | — | — | — | — | — | — | — | — | — | — | — | — | — | Shape ids inside trait bodies (`@references([{resource: City}])`) and elided `$member`s are not references |
| proto | ✅ | — | 🟡 | — | — | — | — | — | — | — | — | — | — | — | — | — | — | — | — | Package qualifier stripped (`.a.Meta` -> `Meta`); types in `extend` blocks and `option` values not recorded |
| graphql | ✅ | — | — | — | — | — | — | — | — | — | — | — | — | — | — | — | — | — | — | Directive applications, root operation types in `schema {}`, `extend` blocks and executable documents are not references |
| openapi | ✅ | — | 🟡 | — | — | — | — | — | — | — | — | — | — | — | — | — | — | — | — | Pointer path ignored (responses vs schemas collide); `$ref` under `example:` counted; discriminator `mapping`/`operationRef` not read |
| asyncapi | ✅ | — | ⬜ | — | — | — | — | — | — | — | — | — | — | — | — | — | — | — | — | File part of a pointer discarded and binds the local same-named shape at high; deep pointers and `~1` escapes resolve wrongly |
| lean | ✅ | ✅ | ✅ | 🟡 | — | — | ⬜ | — | — | ⬜ | ❔ | — | — | ⬜ | — | — | ⬜ | ⬜ | ✅ | `<\|`/`\|>`/`$` pipes and `@f`explicit calls dropped silently; type annotations (`(xs : List Nat)`) recorded as calls |
| apex | ✅ | ✅ | ✅ | ❔ | ❔ | 🟡 | ❔ | ✅ | ❔ | — | — | ⬜ | — | ❔ | ❔ | ⬜ | — | ❔ | — | *(new, 0.15.0; fx15:apexsql.)* Extracted by the Java walker (`java::extract_java_like`); `this(…)`/`super()` bind; `new Acct()` over two constructors is `ambiguous-in-file` (no arity narrowing); calls inside property accessors have no enclosing callable |
| sql | ✅ | — | 🟡 | — | — | — | — | — | — | — | — | — | — | — | — | — | — | — | 🟡 | *(new, 0.15.0; fx15:apexsql.)* `CALL`, `EXEC[UTE]`, `PERFORM` and `f(…)` are calls; a schema qualifier is the receiver hint; names bind ignoring case when exactly one definition spelling matches (`settle_case`: `EXEC dbo.Log_It2` → `dbo.log_it2` high); dynamic SQL is only flagged (`dynamic-sql`), never resolved; `EXECUTE PROCEDURE add1()` in a trigger made no edge |
| ql | ✅ | ✅ | 🟡 | 🟡 | 🟡 | — | ✅ | ✅ | — | — | — | — | — | ⬜ | — | ✅ | — | — | — | *(new, 0.17.0; `ql.rs:395-536`.)* `p(x)`, `M::p(x)`, `x.p()`, `this.p()`, `super.p()`, `X.super.p()` and casts `x.(T)`/`((T)x)` are recorded with their argument count (fx17:ql: `Flow::step(1, 2)` and `step(3)` bind their own overloads `high`). A module qualifier or a type that names no `.ql`/`.qll` file stem in the tree is filed `external-module` (`heads.rs:864-880`), so `Inner::deep()`, `Cfg::src()` and `Make<Cfg>::inst()` through `import Flow`, and a cast `i.(Sink)` to a class declared in `Flow.qll`, bind nothing (fx17:ql03 `R.ql`, `Q.ql`; the same casts bind `high` in fx17:ql03b, which only adds an unrelated `Sink.qll`). A chained receiver is untyped (fx17:ql05 `s.next().describe()` fans out at medium); predicate references `p/1` (alias bodies, module arguments) are not recorded |

### Column totals

Recomputed at 0.17.0 over 49 languages (Apex, SQL and QL included) from the cells above.

| column | ✅ | 🟡 | ⬜ | — | ❔ |
| --- | --: | --: | --: | --: | --: |
| Bare | 42 | 6 | 1 | 0 | 0 |
| Member | 27 | 3 | 6 | 13 | 0 |
| Qual | 21 | 15 | 7 | 5 | 1 |
| Chain | 0 | 25 | 3 | 19 | 2 |
| Peel | 14 | 3 | 4 | 27 | 1 |
| Ctor | 9 | 8 | 4 | 28 | 0 |
| Gen | 14 | 1 | 1 | 31 | 2 |
| Super | 15 | 2 | 3 | 27 | 2 |
| ?. | 8 | 1 | 0 | 39 | 1 |
| Ops | 3 | 2 | 20 | 23 | 1 |
| CallOp | 1 | 0 | 31 | 13 | 4 |
| Accessor | 1 | 1 | 10 | 35 | 2 |
| ParenLess | 4 | 1 | 2 | 42 | 0 |
| ValRef | 26 | 2 | 12 | 8 | 1 |
| Registrar | 13 | 6 | 5 | 24 | 1 |
| Arity | 11 | 0 | 8 | 30 | 0 |
| Kwargs | 1 | 0 | 16 | 32 | 0 |
| ImplRecv | 2 | 1 | 4 | 41 | 1 |
| Embedded | 19 | 4 | 4 | 21 | 1 |

## Parity gaps

Ranked by how many edges or dead-code verdicts the gap costs, weighted by how close a comparable language's implementation is. Effort: **S** = one plugin arm or table entry; **M** = a new pass in one plugin, or the same small change in several plugins; **L** = new resolver or grammar work.

1. **Functions passed as values outside registrar verbs (ValRef).** *Largely fixed in 0.11.1 (WS26/WS26b): JS/TS, Go, Kotlin, C, C++, Ruby, PHP, Swift, Dart, Scala, Lua, Erlang, ObjC, Groovy, Zig, Clojure, OCaml, Haskell and F# now record value references (0.13.3 fixtures `scratchpad/matrix-docs/m03/*`, run with `--reference-edges`). Julia records them since 0.14.0, and Rust beyond argument position. R (`lapply(x, f)`) still records nothing at 0.15.1 (fx15:m03 `a.R`); Solidity, Fortran, CMake, Starlark, Bash, PowerShell and Nix record no value references either, and Perl only inside registrar arguments (fixture `target/scratch/matrix-apply/vr/`, 0.15.1). The 0.11.0 finding follows.* Python, Java, C# and Elixir capture them, and Rust captures any bare argument. JavaScript, TypeScript, Go, Kotlin, C, C++, Ruby, PHP, Swift, Dart, Scala, Lua, Zig, Groovy, Julia, R, Haskell, OCaml, F#, Clojure, Erlang, Solidity, Starlark, Nix and Lean do not. This is the largest dead-code false-positive class across the corpus.
   - Evidence: `capture_value_refs`/`capture_value_position` are called only from python.rs (python.rs:316, 486). Fixture `js/a.js`: `[1].map(mapper)` and `setTimeout(cb, 1)` give 0 edges with `--reference-edges`. Fixture `go/a.go`: `sortSlice(nil, less)` gives no `less` reference. Fixture `kt/a.kt`: `listOf(1).map(::topHelper)` gives no edge. Rule gap texts name it: rules.rs:5192 (Swift Vapor), 5472/5494 (Dart), 5952 (Haskell scotty), 6042/6059 (OCaml), 6127 (F# Giraffe), 6279 (R Shiny), 6416 (Julia Genie), 7542/7559 (Kotlin), 7965 (C).
   - Effort: **M** per plugin. The shared helpers exist (registrar.rs:517, 563), and Python's scoping filter `retain_scoped_value_refs` (python.rs:861-897) is the model for keeping precision.
2. **Objective-C records no C function calls (Bare).** *Fixed in 0.11.1 (fx m03/objc).* C records them; ObjC records only message sends.
   - Evidence: objc.rs:59-160 has no `call_expression` arm; objc §03 fixtures f1 and f4. Every C helper, `NSLog`, `dispatch_async` and block invocation in a `.m` file is invisible, and C functions in `.m` files read as dead.
   - Effort: **S**. Reuse the C plugin's `record_call` shape (c.rs:354-383).
3. **Constructions do not reach constructors (Ctor).** *Fixed in 0.11.1 (WS21) for C#, Swift (`medium`), Ruby, PHP, Solidity, PowerShell, ObjC, Scala, Groovy and F#; fixtures m03/{cs,swift,rb,php,sol,ps,scala}.* This works in Python, JS/TS, Kotlin and C++, and in Java for non-generic types. C#, Swift, Ruby, PHP, Scala, Groovy, Solidity, F#, PowerShell, Objective-C, OCaml and Clojure produce no constructor edge, and Dart binds only within the same file.
   - Evidence: `constructor_names` covers only python, javascript/typescript, php and ruby (cross_file.rs:383-391). PHP and Ruby never emit the bare `Foo(…)` form that table maps: PHP has no `object_creation_expression` arm (php §03), and Ruby's `Foo.new` is a method named `new`. C# `object_creation_expression` is not recorded (fixture `cs/a.cs`: no `Configure -> P.P`). Swift `Engine()` does not bind `Engine.init` (fixture `sw/a.swift`). Ruby `Coll.new(1)` gives no edge to `initialize` (fixture `rb/a.rb`).
   - Effort: **S–M** per language: emit the construction as a call, then add a `constructor_names` entry (Swift `init`, C# the type name, Ruby `new` → `initialize`).
4. **Constructor delegation and `super()` (Ctor/Super).** *Fixed in 0.11.1 (WS21): Java, JS/TS, C#, C++, Solidity and Ruby delegation binds (fixtures m03/{java,js,cs,cpp,rb}).* Java `this(…)`/`super(…)`, JS/TS `super(…)`, C# `: this()`/`: base()`, C++ base and member initializers, Solidity base-constructor calls and Ruby bare `super` are not recorded. Python's `super().__init__()` and Kotlin's base-chain calls do work.
   - Evidence: fixture `jv/Box.java` (no `Box() -> Box(T)` edge); fixture `sup/a.js` (`super()` gives no edge even though `P.constructor` exists); csharp §03 fixture f9; cpp §03 fixture f13; solidity §03 fixture f8; ruby §03 fixture p3.
   - Effort: **S** each: one walker arm per node kind.
5. **Qualified calls that never bind (Qual).** Rust, Go, Elixir, Clojure, Zig and Lean split qualified calls and bind them. These do not:
   - Haskell drops `qualified`-headed applications entirely (haskell §03).
   - OCaml (`B.foo`) and Julia (`Mod.f`) record the dotted text with no split (ocaml §03, julia §03).
   - Perl `Pkg::f()` is skipped by intra_file.rs:336, and no other step splits it.
   - F# drops receivers of two or more segments with no audit record (fsharp §03).
   - C++ leaves `::ns::f()` unresolved (cpp §03 fixture f2 L27).
   - R `pkg:::f` keeps a stray colon (r.rs:186).
   - Effort: **M**. Split into receiver + name with `path_receiver`, as `remote_target` (elixir.rs:98-128) does, then route through a module index.
6. **Arity in overloading languages (Arity).** *Partly fixed in 0.11.1 (WS28): C#, Kotlin, TypeScript, Swift and Groovy now record argument counts.* Java, Scala and C++ (and the clause languages Erlang and Elixir) record arity. Kotlin, C#, Swift, Groovy, Solidity, F#, Clojure (multi-arity `defn`), Julia, PowerShell and Fortran overload but do not.
   - Evidence: grep, where `arity` is assigned only in cpp, elixir, erlang, java and scala; `OVERLOAD_ARITY_LANGS` (type_hints.rs:1583); kotlin §03 ("no overload narrowing"); csharp §03.
   - Effort: **S** per plugin (the `arg_count` helper is in plugins.rs:67), plus adding the language to `OVERLOAD_ARITY_LANGS` after a corpus check.
7. **Pipes and operators (Ops).** Elixir pipes are recorded with arity + 1. F#, OCaml, Haskell, Julia, Lean, Nix and Clojure (threading macros) drop pipe and composition operands. Their docs call this the dominant call style (fsharp §03, ocaml §03 and rules.rs:6042/6059). No language records operator overloads (`operator+`, `__add__`, `plus`, `def +`).
   - Effort: **M** for pipes, mirroring elixir.rs:790-806 for each grammar's infix node; **L** for operator overloads, which need operand types.
8. **Registrar capture not wired, or partly wired (Registrar).** *Swift `Lambda.run` and C# method-group capture fixed in 0.11.1 (CHANGELOG WS24); Lua, Julia and Fortran capture since 0.14.0; Kotlin trailing lambdas only since 0.15.1; registrar slots (`verb:slot`) recorded for Python, JS/TS, Swift and C# since 0.14.0. Java's capture runs for the rules that declare registrars (`socket-io` Java, 0.15.1). Still no capture at 0.15.1: Dart, R, Haskell, OCaml, F#, Kotlin non-lambda arguments.* Swift's `aws-lambda` rule declares the verb `run`, but swift.rs:24 ignores `ExtractCtx`, so it can never match. C#'s `registrar.rs` `IDENT_KINDS` (registrar.rs:38-63) lacks `member_access_expression`. Fixture `cs/a.cs`: `app.MapGet("/b", Local)` mints an `aspnet-minimal` entry, while `app.MapGet("/a", Handlers.List)` mints none (only the method-group `ref` edge). Java's capture runs but is inert, because no Java rule declares `registrars`. Kotlin, Dart, Julia, R, Haskell, OCaml and F# have rules whose gap text names the missing capture.
   - Effort: **S** for C# (one `IDENT_KINDS` entry) and for Swift (thread `ctx` through and call `registrar::capture`); **M** for each of the others.
9. **Call operator and function-valued variables (CallOp).** Only Python maps `obj()` to `__call__`. The PHP (`__invoke`) and Ruby (`call`) entries in cross_file.rs:394-401 are unreachable, because neither plugin records `local_types` (php §03, ruby §03). Kotlin `invoke`, Scala `apply`, Dart `call`, C++ `operator()`, C `(*fp)()` and Elixir `f.()` have no handling. C# delegate invocation can bind a **false high** to a same-named method (csharp §03 fixture f11b).
   - Effort: **M**. Add per-language `call_operator_names` entries and record `local_types` for PHP and Ruby.
10. **Verilog and VHDL subprogram calls (Bare).** Verilog records only instantiations and `$system` calls. VHDL records only `architecture … of`, which gives UVVM 1,036 callables and 0 edges (README.md:1350). Task enables, function and procedure calls, and VHDL entity/component instantiation are absent, although the grammars have the nodes (vhdl §03, verilog.rs:6-8).
    - Effort: **M**.
11. **Groovy paren-less command calls (ParenLess).** *Fixed in 0.13.1 by the dekobon grammar (fx m03/groovy: `helper 1` binds).* Ruby, Scala and Perl record paren-less calls. Groovy drops `println "y"` and the whole Gradle and Spock DSL silently: there is no `juxt_function_call` arm, and the `function_call` arm is dead (groovy.rs:124-128).
    - Effort: **M**, because the grammar misparses some statements.
12. **Receiver peeling missing (Peel).** These languages have casts and parenthesised receivers that are not peeled:
    - Objective-C: `[(A *)o ping]` (objc §03 fixture f2).
    - Solidity: `IVault(addr).f()`; the plugin never calls `receiver::peel` (solidity §03).
    - F#: `(a :> Animal).Speak()` records nothing (fsharp §03).
    - PowerShell: `([Base]$this).Hello()` binds itself at **high** (powershell §03 bis2).
    - Effort: **S**. Add `receiver.rs` table entries.
13. **Fortran type-bound calls `s%m()` (Member).** They are silently dropped, with no audit record (fortran.rs:176-202 takes only an `identifier` child).
    - Effort: **S**.
14. **Case-insensitive command names (Bare).** PHP lowercases names in `PhpIndex` (libscope.rs:1916-1923). CMake (cmake.rs:134) and PowerShell (powershell §03 f12) match case-sensitively, although both languages are case-insensitive.
    - Effort: **S**.
15. **Bash command arguments and declarations not walked (Bare/Embedded).** `echo "$(f)"`, `local y=$(f)` and `export Z=$(f)` lose `f` (bash.rs:60-69). Wrapped targets (`sudo f`, `xargs f`, `trap h EXIT`) are lost too.
    - Effort: **S**.
16. **Keyword or named arguments (Kwargs).** Only Python records them. Kotlin, C#, Swift (argument labels decide the overload), Scala, Dart, Ruby, PHP 8, Groovy, Julia, OCaml, F#, Starlark, R, PowerShell, Solidity and Lean do not.
    - Evidence: grep, where only python.rs fills `kwargs`; swift §03 ("argument labels not recorded").
    - Effort: **M**.
17. **Accessor calls (Accessor).** Scala paren-less sites bind `a.p` to `def p`. Python `@property`, JS/TS getters, C# properties, Swift computed properties, Kotlin `get()`, Dart getters and setters, Ruby setters (`self.x = 1` is recorded as `x`, not `x=`), PHP `__get` and Objective-C dot syntax produce no call.
    - Evidence: fixture `acc` (python, csharp, js, swift and php give no edge; scala gives `U::u --> A::p`).
    - Effort: **M**.
18. **Java generic construction (Ctor/Gen).** *Still open at 0.15.1: fx15:m03 `Box.java` `new Box<String>("a")` and `new Box<>("b")` make no edge; only `this(null)` binds.* C#, Scala and Kotlin strip type arguments at construction; Java keeps `Box<String>` as the callee name (java.rs:172-188).
    - Evidence: fixture `jv/Box.java` (raw `new Box()` binds; both generic forms bind nothing).
    - Effort: **S**.
19. **Implicit receivers beyond Kotlin (ImplRecv).** Kotlin types bare calls inside `run`/`apply`/`with`. These do not:
    - Groovy `with {}` and closure delegates (cross_file.rs:4084 comment).
    - Dart cascades `p..run()..shout()`, which record nothing (fixture `dt/a.dart`).
    - Swift implicit members `.shared()`, which are dropped (swift.rs:269-273).
    - Lean `.red`, which is never bound (lean §03).
    - Effort: **M**.
20. **Duplicate sites for curried applications.** Nix (nix.rs:155-163), F# (fsharp.rs:115-118) and Perl (perl.rs:177-178) record the same callee twice at one byte. Edges dedupe, but the audit buckets double-count. Haskell and OCaml record only the innermost application, so they do not duplicate.
    - Effort: **S**.
21. **Calls embedded in strings (Embedded).** They are recorded in most languages that have such syntax (Embedded column). Groovy GStrings (`"${h()}"`, fixture `emb/a.groovy`) and the Perl `@{[ h() ]}` idiom (fixture `emb/a.pl`) give 0 edges. Verilog and asm macro invocations are not expanded.
    - Effort: **S–M**.
22. *Fixed in 0.14.0 (fx15:m03 `a.S`: `f -> g` via `j` and `tail`, `g -> h` via `cbz` and `b.eq`; fx15:asm2: no `rax` site).* **Assembly branch coverage.** `.L` targets, ARM `b.cond`/`bl.w` (the `b.eq` entries in asm.rs:71-86 can never match the grammar's `word`), RISC-V `beq`/`tail`, and AArch64 `cbz`/`tbz`/`blr` are not recorded. `call *%rax` records a bogus `rax` (asm.rs:175).
    - Effort: **S**.

## Doc corrections

1. **README.md:1514-1517 overstates function-as-value capture.** It lists "python, javascript, typescript, go, java, csharp, php, ruby, rust, elixir and perl" as covered. For JavaScript, TypeScript, Go, PHP, Ruby and Perl, values are captured **only** as arguments of a registrar verb. Python, Java, C#, Elixir and Rust capture them outside registrar verbs.
   - Evidence: grep (only python.rs calls `capture_value_refs`/`capture_value_position`); fixtures `js/a.js` and `go/a.go`.
   - The JavaScript and Go docs already say so (javascript §03; go §03). This is a README error, not a language-doc error, and the language docs should not be changed for it.
2. **csharp.md §03, "Partial: registrar IDENT_KINDS … (unverified by fixture)": this is now verified.** In fixture `cs/a.cs`, `app.MapGet("/a", Handlers.List)` minted no `aspnet-minimal` entry, while `app.MapGet("/b", Local)` did. `Handlers.List` still produced a `ref` edge under `--reference-edges`, through the C# method-group pass (csharp.rs:456-562), so the only loss is the framework entry.
3. **javascript.md §03: "A bare `super()` in a constructor produced no edge in fixture f5 (the base had no constructor)" is misleading.** *Superseded in 0.11.1: `super(…)` is recorded and binds the base constructor (fx m03/js).* `super(…)` is never recorded, even when the base declares `constructor()`. In fixture `sup/a.js`, `K.constructor` has no edge to `P.constructor`. typescript.md §03 gives the correct cause (the callee kind is `super`; javascript.rs:1236 returns for any non-identifier, non-member callee).
4. **Scorecard grades are on inconsistent scales.**
   - rust.md rates 03 `full` while listing no operators, no closure-field calls and no arity. java.md rates `partial` with method references and arity.
   - objc, fortran, haskell, verilog and vhdl use `minimal`, which is not one of the `full/partial/none` values the other docs use.
   - About half the docs write the scorecard key as `03 Call-site forms` without the dot, which breaks a `grep '| 03\.'`. The affected docs are python, javascript, typescript, go, java, cpp, ruby, php, dart, scala, hcl, groovy, julia, perl, elixir, fortran, solidity, cmake, nix, verilog, asm, smithy and openapi.
   - These are not factual errors, but the matrix above regrades them on one scale.

## Side findings (outside section 03, recorded for the owning section)

- **Stale rule gap text.** rules.rs:7559 (Kotlin) says "cgg's Kotlin plugin records no class supertypes". kotlin.rs:174-198 does record class bases (`kotlin_bases`, `record_class`), as CLAUDE.md also states. The value-reference half of the gap text is still accurate (fixture `kt/a.kt`).
- **C# property getter callable name.** In fixture `acc/a.cs`, `public int P { get { … } }` was extracted as the callable `A.get`, not `A.P` or `A.P.get`. Two properties in one class would therefore share a qualified name. This belongs to section 02 and was not investigated further.
- **Swift computed property not extracted.** In fixture `acc/a.swift`, `var p: Int { return 1 }` produced no callable at all; only `u` appeared. This belongs to section 02.
- **CLAUDE.md wording.** CLAUDE.md says "the Java, Scala and C++ plugins set `RefRecord::arity`". The Erlang (erlang.rs:255-257) and Elixir (elixir.rs:790-806) plugins set it too, for clause narrowing. The CLAUDE.md sentence is about overload sets, so it is not wrong, only narrower than what the plugins do.
- **NiceGUI keyword handlers.** Python's registrar matcher does not read keyword arguments (`on_click=save`), per the gap text at rules.rs:8213. This is the one known hole in Python's otherwise ✅ registrar column.

## Fixtures run for this matrix

All fixtures are under `<scratch>/parity/matrix-03/` and were run with `target/release/cgg <dir> [--reference-edges]` (mermaid output).

| fixture | claim checked | result |
| --- | --- | --- |
| `cs/a.cs` | C# registrar capture of `Handlers.List`; `new P(2)` | `ref` edges to `Handlers.List` and `Startup.Local`; `aspnet-minimal` entry only for `/b`; no edge to `P.P` |
| `kt/a.kt` | Kotlin `::topHelper`; `a + a` | only `main --> Op` (constructor); no edge to `topHelper` or `Op.plus` |
| `js/a.js` | JS `[1].map(mapper)`, `setTimeout(cb, 1)` | 0 edges, even with `--reference-edges` |
| `sw/a.swift` | Swift `Engine()` | `use -->\|?\| Engine.go` only; no edge to `Engine.init` |
| `go/a.go` | Go `sortSlice(nil, less)` | `main --> sortSlice` only; no reference to `less` |
| `jv/Box.java` | Java `new Box<String>()`, `new Box<>()`, `new Box()`, `this(null)` | one edge, from the raw `new Box()`; generic forms and `this(...)` bind nothing |
| `dt/a.dart` | Dart cascades | 0 edges |
| `rb/a.rb` | Ruby `Coll.new(1)` → `initialize` | 0 edges |
| `sup/a.js` | JS `super()` with an explicit base constructor | 0 edges |
| `sup/b.py` | Python `a + b` → `__add__` | 0 edges |
| `rs/a.rs` | Rust `(w.cb)()`; `map(conv)` | `run -->\|?ref\| conv` only; no site for `(w.cb)()` |
| `emb/*` | a call inside string interpolation, one file per language | 1 edge each for cs, dart, ex, jl, kt, php, py, rb, swift; 0 for groovy and pl |
| `acc/*` | property or getter access as a call | only scala links (`U::u --> A::p`); python, csharp, js, swift and php give no edge |

Code greps used for the cross-plugin columns are cited in the **Columns** table. Each language row's remaining cells come from that language's §03, where every claim cites a file:line, a test or a fixture; ❔ marks the cells that neither a doc nor this pass confirmed.
