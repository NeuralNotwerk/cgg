# 15. Dynamic use & reflection

> **After 0.21.0 (2026-12-22).** Only the **Parity gaps** items that changed since 0.21.0 were re-run on fixtures; closed gaps keep their number. The cells and the notes under the matrix are the snapshots dated below.
>
> **Re-checked against 0.17.0 on 2026-12-08.** QL (0.17.0) gained a row: it has no runtime reflection, and `ql.rs` does not call `dynuse::extract`. The callers of `dynuse::extract` are still the same eight plugins (`grep -rln dynuse::extract crates/cgg-lang/src`), and `BLIND_SPOTS` still names five languages (`caps.rs:50-74`). Counts below are over 49 languages. Every other cell is the 0.15.1 reading.
>
> **Earlier: re-checked against 0.15.1 on 2026-12-04.** New `--dead-code` fixtures under `target/scratch/matrix-audit/fx-15/<dir>/` re-ran Erlang (`rpc:call`, `erlang:apply`), Elixir, Kotlin (`@MethodSource`, `getMethod`), Ruby (`instance_method`, `__send__`, `require`, `const_get`, `method_missing`), Perl (`AUTOLOAD`, `can`), Python (`__getattr__`, `__import__`), PHP, Groovy, C, Clojure, ObjC (KVC, macro arg), TS, Swift and OpenAPI `operationId`; the allowlist (`dynuse.rs:26-85`, byte-for-byte the 0.13.3 list) and the root tables were re-read. Apex and SQL (0.15.0) gained rows from code reading. Still unverified: ObjC `NSClassFromString`, Erlang `code:load_file`, F# and Groovy `getClass().getMethod`, the Rust/C/C++ macro-arg screens, the Verilog UVM factory, and the Lean, Nix, CMake and R rows (no relevant change found in CHANGELOG since 0.13.3). Most `file:line` citations are 0.11.0 locations (`deadcode/mod.rs:617-637` is now ~741-771, `facts.rs:165` ~203, `caps.rs:44-67` ~50-74, `rules.rs` ~27705-27995, `is_identifier_shaped` `dynuse.rs:87-96`; callers now java.rs:83, javascript.rs:77, ruby.rs:59, php.rs:55, go.rs:116, csharp.rs:86, typescript.rs:90, python.rs:125); every cited symbol still exists.
>
> **Earlier: re-checked against 0.13.3 (2026-11-25).** Written against 0.11.0 (2026-10-17); line numbers refer to that snapshot. At 0.13.3 the allowlist was re-read from `dynuse.rs`, and new `--dead-code` fixtures (`<scratch>/matrix-docs/m15/`) re-ran Java, C#, Python, Ruby, PHP, Erlang, Objective-C, Swift and Clojure. Rows whose cells changed say so in their notes; every other cell is unverified since 0.11.0. Several forms the 0.11.0 matrix graded ⬜ are now **value references** (0.11.1, WS26/WS30; CLAUDE.md), which root the named target outright instead of screening it: Ruby `method(:m)`, Swift `#selector(m)`, Objective-C `@selector`/`NSSelectorFromString(@"…")`, Erlang `apply`/`spawn` M-F-A, Clojure `#'f`, PHP array callables at `PHP_CALLABLE_ARG_FUNCS` positions.

This category covers code that reaches a callable through a **name held as data** rather than through a call cgg can resolve. Examples are a reflective member lookup by literal name (`getattr(o, "m")`, `send(:m)`, `getMethod("m")`, `MethodByName("m")`), a type looked up by string (`Class.forName`, `Type.GetType`, `const_get`, `NSClassFromString`), a function invoked by name (`call_user_func('f')`, `apply(M, F, A)`, `do.call("f")`, `dlsym(h, "f")`), a module loaded by name (`require("x")`, `import_module("x")`), names written inside attribute strings or unexpanded macro arguments, string `eval`, and "magic" dispatch hooks (`method_missing`, `__getattr__`, `AUTOLOAD`, `__call`, `noSuchMethod`). By design cgg never turns such a name into an edge (`crates/cgg-lang/src/plugins/dynuse.rs:7-12`, `crates/cgg-core/src/facts.rs:150-160`). What it does instead is give the dead-code report **doubt**. A literal in an allowlisted reflective position becomes a `DynUse`. Any same-named callable *of the same language* then gets `name-collides-with-screened-site` evidence: screen `reflection` caps the finding at medium, and screen `module-load` is reported without a cap (`crates/cgg-resolve/src/deadcode/mod.rs:617-637, 898-905`; cap rule `crates/cgg-core/src/deadcode.rs:343-350`). Two neighbouring mechanisms feed the same evidence kind. `FileFacts::name_mentions` produces screens `attribute-string` and `value-position` (`deadcode/mod.rs:189-221`). Framework member-source and signature tables *root* members that are named by an attribute string or invoked by a runtime signature. The capture runs only under `--dead-code` (`ExtractCtx::deadcode_signals`, e.g. `python.rs:122-124`, `go.rs:114-116`, `javascript.rs:79-81`), so it never changes the default graph.

## How the machinery works (shared by every row)

- **Allowlist** (`dynuse.rs:26-56`):

  | key | callees |
  | --- | --- |
  | `python` | `getattr`, `setattr`, `hasattr`, `delattr`, `import_module` |
  | `ruby` | `send`, `public_send`, `method`, `respond_to?`, `instance_variable_get` |
  | `java` | `forName`, `getMethod`, `getDeclaredMethod`, `getField`; since 0.11.1 also `getDeclaredField`, `loadClass` and the `MethodHandles.Lookup` `findVirtual`/`findStatic`/`findSpecial`/`findGetter`/`findSetter`/`findStaticGetter`/`findStaticSetter`/`findVarHandle`/`findStaticVarHandle` |
  | `csharp` | `GetMethod`, `GetType`, `CreateInstance`, `GetProperty`; since 0.11.1 also `GetField`, `GetMember`, `GetEvent`, `InvokeMember`, `CreateDelegate` |
  | `javascript` | `require`, `importScripts` |
  | `typescript` | `require` |
  | `php` | `call_user_func`, `call_user_func_array`, `method_exists` |
  | `go` | `MethodByName`, `FieldByName` |

- **Member enumeration (0.11.1).** A reflective enumeration of a type the code names (`MEMBER_ENUMERATION_APIS`: C# `typeof(T).GetMethods()`/`.GetTypeInfo().DeclaredMethods`, Java `T.class.getDeclaredMethods()`, PHP `get_class_methods(T::class)`/`ReflectionClass(T::class)->getMethods()`, Ruby `T.instance_methods`, Python `inspect.getmembers(T)`) is a `DynUse` with `via` `DYN_MEMBERS_OF` that puts every method `T` declares under the `reflection` screen. Fixtures `m15/java` (`B.class.getDeclaredMethods()` → `B.enumeratedB` medium) and `m15/py` (`inspect.getmembers(K)` → `K.m` medium).
- **Callers of `dynuse::extract`**: java.rs:57, javascript.rs:80, ruby.rs:54, php.rs:54, go.rs:115, csharp.rs:83, typescript.rs:86, python.rs:123. No other plugin calls it (grep `dynuse::extract` over `crates/cgg-lang/src`).
- **Matching** (`dynuse.rs:85-137`):
  - The node kind must contain `call`, or be `method_invocation` / `invocation_expression`.
  - The callee is read from field `function`, `name` or `method`, and its last `.`/`:` segment must be in the list.
  - Each argument is unwrapped from `argument` if needed. Its kind must contain `string`, or be `symbol` / `simple_symbol`.
  - Quotes and a leading `:` are stripped. The literal must be identifier-shaped: a letter or `_` first, then only alphanumerics, `_` and `.`, at most 128 bytes (`dynuse.rs:59-67`).
  - The recorded name is the last `.` segment (`dynuse.rs:132`).
  - Consequences:
    - non-literal names are never captured;
    - PHP `\` namespaces fail the shape gate;
    - atom-kinded arguments (Erlang/Elixir `:atom`) would not pass the kind gate;
    - grammars whose call node has none of the three fields (e.g. Kotlin, Swift, Groovy) cannot use the shared walker unchanged.
- **Screens** (`deadcode/mod.rs:622-637`):
  - A `via` in `DYN_MODULE_LOADERS = ["require", "importScripts", "import_module"]` (`facts.rs:165`) is `module-load`. Everything else is `reflection`. `reflection` wins when both hit one name.
  - The key is **(language, simple name)** (`mod.rs:899`). So:
    - the screen is receiver-insensitive (any same-named callable of the language is capped, CHANGELOG.md:755-757);
    - it is **language-scoped**: Java reflection does not screen a Kotlin target (fixture `mixed/`, below).
- **Name mentions** (not dynuse, same evidence kind):
  - Rust records `macro-arg` names (rust.rs:1522, 1843) and serde attribute paths `attr:<key>` (rust.rs:2243).
  - The C and C++ plugins record identifier arguments of unexpanded macros (`c_macro.rs:973`; C++ via `cpp.rs:69`).
  - Screens `attribute-string` / `value-position` cap at medium (`deadcode.rs:343-350`).
- **Rooting by name**:
  - `member_sources_for` roots a member named in an attribute string: Java and Kotlin `junit-sources` `@MethodSource`/`@ArgumentsSource` (Kotlin since 0.11.1) and `fault-tolerance` (Resilience4j `fallbackMethod`, Hystrix, MicroProfile `@Fallback`, Sentinel `blockHandler`/`fallback`, Spring Retry `recover`, since 0.14.0); C# `nunit-runner` `TestCaseSource`/`ValueSource`, `xunit-data` `MemberData`/`ClassData` (at 0.15.1).
  - `signature_methods_for` roots Java serialization hooks (`java-serialization`: `readObject`, `writeObject`, `readObjectNoData`, `readResolve`, `writeReplace`).
  - Both tables are keyed by `(rule id, language)`: member sources apply to Java, Kotlin and C#, signature methods to Java only (`java-serialization`).
- **Blind-spot disclosure** (`deadcode/caps.rs:44-67`):
  - Rust: macro args and attribute strings.
  - Python: "getattr/setattr and other string-dispatched calls".
  - JavaScript and TypeScript: "obj[expr] dynamic property access".
  - Kivy: `ids.foo` lookups and others.
  - No other language names a blind spot.
- **The `dyn_uses` plugin signal is dead metadata.**
  - `PluginSignals::dyn_uses` is copied into `LanguageSignals` (`crates/cgg/src/lib.rs:1934`), but `caps::measure` reads only the other bits (`caps.rs:155-191`).
  - Declaring it or not has no observable effect. JavaScript (javascript.rs:35-43) and Go (go.rs:40-49) capture dyn uses without declaring it.

### Fixtures run for this matrix

All fixtures are under `<scratch>/parity/matrix-15/`, run with `target/release/cgg <dir> --dead-code --no-graph --dead-code-format json`.

| dir | construct | result |
| --- | --- | --- |
| `py/` | `getattr(self,"_by_getattr")`, `importlib.import_module("_by_import")`, `__import__("_by_dunder")` | `_by_getattr` medium `reflection`; `_by_import` high `module-load`; `_by_dunder` high, no screen |
| `js/` | `require("byRequire")`, `importScripts(...)`, `o["byBracket"]()` | first two `module-load`; `byBracket` no screen |
| `ts/` | `require(...)`, `importScripts(...)` | `require` → `module-load`; `importScripts` **no screen** |
| `go/` | `reflect.ValueOf(S{}).MethodByName("byMethodName")` | `byMethodName` `reflection`; sibling `byMethod` none |
| `rb/` | `send(:by_send)`, `__send__(:…)`, `Object.const_get("…")`, `require "…"` | only `by_send` `reflection` |
| `php/` | `call_user_func('by_cuf')`, `call_user_func('App\by_ns')`, `is_callable('…')` | only `by_cuf` `reflection` |
| `java/` | `getMethod("…")`, `getDeclaredField("…")`, `MethodHandles.lookup().findVirtual(…,"…",…)` | only `byGetMethod` medium `reflection`; the other two **high** |
| `cs/` | `GetMethod("…")`, `InvokeMember("…")`, `GetField("…")` | only `ByGetMethod` medium; `ByInvokeMember`/`ByGetField` **high** |
| `kt/` | private members via `Class.forName(...)`, `A::class.java.getMethod("…")` | no screen (medium only from other evidence) |
| `mixed/` | Java `Class.forName("p.K").getMethod("ktReflected")` naming a private Kotlin fun | Kotlin target gets **no** screen (language-scoped key) |
| `groovy/` | `invokeMethod("byInvoke")`, `getClass().getMethod("byGetMethod")` | no screen |
| `rs/` | `#[serde(default = "default_hops")]`, `map(by_macro_arg)` inside `println!` | `attribute-string` and `value-position` screens |
| `c/` | `dlsym(h, "by_dlsym")`, unexpanded `REG(by_macro)` | `by_macro` `value-position`; `by_dlsym` no screen |
| `cpp/` | unexpanded `REG(by_macro)`, `QMetaObject::invokeMethod(nullptr, "by_invoke")` | `by_macro` `value-position`; `by_invoke` no screen |
| `star/` | Starlark `getattr(ctx, "_by_getattr")` | no screen (all Starlark findings already `low`) |
| `junit/` | Java `@MethodSource("cases")` | `cases` rooted (not reported); `notCases` high |
| `kotest/` | the same `@MethodSource("cases")` in Kotlin | `cases` **reported** (medium) at 0.11.0; rooted since 0.11.1 (WS24; fixture `fx-15/kt`) |

## Legend

- ✅ full: the language's common idioms for this capability are captured.
- 🟡 partial: some idioms are captured, and a common one named in the notes is missing.
- ⬜ none: the concept exists in the language and cgg does nothing with it.
- — n/a: the concept does not exist, or is not meaningful, in the language.

## Columns

| column | meaning |
| --- | --- |
| **member** | reflective member lookup by literal name gives a `reflection` screen (`getattr`, `send`, `getMethod`, `MethodByName`, `method_exists`, `value(forKey:)`, `can`) |
| **type** | type/class lookup by literal string gives a screen (`Class.forName`, `Type.GetType`, `Activator.CreateInstance`, `const_get`, `NSClassFromString`, UVM factory `create("x")`) |
| **call** | invocation of a function by literal name, outside a member lookup (`call_user_func`, `send` without receiver, `apply/3`, `do.call`, `dlsym`, `cmake_language(CALL)`, `abi.encodeWithSignature`) |
| **modload** | a literal module load gives a `module-load` screen (`require("x")`, `import_module`, `importScripts`). Languages whose literal `require`/`import` is a *resolved static import* are graded on dynamic/computed loaders only |
| **attr-str** | a member named inside an attribute/annotation string is rooted or screened (`@MethodSource("x")`, `[MemberData("x")]`, `#[serde(default="x")]`), plus runtime-signature hooks |
| **macro-arg** | an identifier inside an unexpanded macro's arguments gives a `value-position` screen |
| **eval** | string code (`eval`, `exec`, `Invoke-Expression`, `Code.eval_string`) is modelled or at least disclosed |
| **magic** | magic dispatch hooks are modelled (`method_missing`, `__getattr__`, `AUTOLOAD`, `__call`, `methodMissing`, `noSuchMethod`, `@dynamicMemberLookup`, `opDispatch`-style) |
| **disclosed** | the dead-code report names a reflection/dynamic blind spot for the language (`caps.rs:44-67`) |

## The matrix

| language | member | type | call | modload | attr-str | macro-arg | eval | magic | disclosed | notes (most important gap) |
| --- | --- | --- | --- | --- | --- | --- | --- | --- | --- | --- |
| rust | — | — | ⬜ | — | ✅ | ✅ | — | — | ✅ | No reflection, by language design. `libloading::Symbol`/`dlsym` by string is unseen (rust.md §15). Serde attribute paths (rust.rs:2243) and macro-arg names (rust.rs:1522, 1843) are screened (fixture `rs/`) |
| python | ✅ | ⬜ | ⬜ | 🟡 | ⬜ | — | ⬜ | 🟡 | ✅ | *0.15.1 (fixture `fx-15/py`): `__getattr__`/`__getattribute__` are rooted as dunders (roots.rs `is_dunder`); what they forward to is not modelled; `__import__("x")` is still `high`, no screen.* *0.13.3 (fixture `m15/py`): `__import__("x")` is still unscreened (`high`); `inspect.getmembers(T)` screens `T`'s methods since 0.11.1.* `__import__("x")` is not a module-load (fixture `py/`). `globals()[n]()`, `operator.attrgetter/methodcaller`, `pydoc.locate` and `__getattr__` forwarding are absent (dynuse.rs:29). Covers `.ipynb` too (the notebook feeds the Python plugin) |
| kivy | ⬜ | ⬜ | ⬜ | — | — | — | — | — | 🟡 | `dispatch('on_x')`, `Factory.<Name>` and `getattr` in KV expressions are not read (kivy.md §15). The disclosed blind spots cover `ids.foo` but not string dispatch (caps.rs:58-66) |
| javascript | ⬜ | ⬜ | ⬜ | 🟡 | — | — | ⬜ | ⬜ | ✅ | No reflection screen at all. `o["x"]()`, `Reflect.get/apply`, `globalThis["f"]` give nothing (fixture `js/`). Only `require`/`importScripts` literals (module-load, uncapped). Dynamic `import("x")` is absent |
| typescript | ⬜ | ⬜ | ⬜ | 🟡 | — | — | ⬜ | ⬜ | ✅ | As JS, and it also lacks `importScripts`, which JS has (dynuse.rs:49-50, fixture `ts/`). `Reflect`, bracket access and `import()` are not screened |
| go | ✅ | — | ⬜ | ⬜ | — | — | — | — | ⬜ | `plugin.Open`/`Lookup("Sym")` is not screened. `MethodByName`/`FieldByName` work (fixture `go/`). `Method(i)` is index-based and unscreenable |
| java | ✅ | ✅ | ⬜ | ⬜ | ✅ | — | ⬜ | ⬜ | ⬜ | *0.13.3 (fixture `m15/java`): `getDeclaredField`, `findVirtual` and `loadClass` targets are now `medium` (`reflection`), fixed in 0.11.1 (WS25).* Only `getConstructor`/`getDeclaredConstructor` are missing from the list (dynuse.rs:41-62); `getDeclaredField`, `loadClass` and the `MethodHandles.Lookup` `find…` methods screen since 0.11.1 (WS25). `@MethodSource`/`@ArgumentsSource`, the `fault-tolerance` fallbacks (0.14.0) and serialization hooks are rooted |
| kotlin | ⬜ | ⬜ | ⬜ | ⬜ | ✅ | — | — | — | ⬜ | No dynuse at all, even for Java APIs written in Kotlin (fixtures `kt/`; re-run 0.15.1 `fx-15/kt`, `fx-15/kt2`). Java-side reflection never screens Kotlin targets (fixture `mixed/`). `@MethodSource`/`@ArgumentsSource` and the `fault-tolerance` fallbacks are rooted in Kotlin as in Java (0.11.1, 0.14.0) |
| c | — | — | ⬜ | ⬜ | — | ✅ | — | — | ⬜ | `dlsym`/`GetProcAddress("f")` is unseen (fixture `c/`). `dlopen` is not a module load. Unexpanded macro args are screened (c_macro.rs:973) |
| cpp | ⬜ | ⬜ | ⬜ | ⬜ | — | ✅ | — | — | ⬜ | Qt `QMetaObject::invokeMethod(o,"slot")`, `SLOT("x()")` strings, `dlsym`/`GetProcAddress` and plugin factories are unseen (fixture `cpp/`). Macro args are screened (cpp.rs:69) |
| csharp | ✅ | ✅ | ⬜ | ⬜ | ✅ | — | — | ⬜ | ⬜ | *0.13.3 (fixture `m15/cs`): `GetField` and `InvokeMember` targets are now `medium` (`reflection`), fixed in 0.11.1; `GetMember`, `GetEvent`, `CreateDelegate` joined the list too. `Assembly.Load` is still absent (dynuse.rs).* Only `Assembly.Load` is missing (dynuse.rs:63-77). `typeof(T).GetMethods()`/`GetMembers()`/`GetRuntimeMethods()`/`DeclaredMethods`/`DeclaredMembers` screen every method `T` declares. `TestCaseSource`/`ValueSource`/`MemberData`/`ClassData` roots exist. `nameof` is a value ref (csharp.md §15). `dynamic`/`DynamicObject` is not modelled |
| bash | — | — | ⬜ | ⬜ | — | — | ⬜ | ⬜ | ⬜ | `"$fn" args` and `${!var}` become literal externals. `eval` is dropped by the skip list (bash.rs:184). `source "$f"` with a computed path and `command_not_found_handle` are not modelled |
| ruby | ✅ | ⬜ | 🟡 | ⬜ | — | — | ⬜ | ⬜ | ⬜ | *0.13.3 (fixture `m15/rb`): `method(:m)` is a value reference since 0.11.1 and roots `m`; `send(:m)` still screens. `T.instance_methods` screens `T`'s methods. `require` and `const_get` were not re-run.* *0.15.1 (fixture `fx-15/rb`): `instance_method(:m)` is a value reference too and roots `m`; `__send__`, `require "x"` and `const_get` give no screen; `method_missing` is reported medium.* `require "x"` gives no module-load screen, although `require` is in `DYN_MODULE_LOADERS` (it is missing from Ruby's list, dynuse.rs:31-40). `__send__`, `const_get`/`constantize`, `define_method` and `method_missing` are absent; `method_missing` is reported dead |
| swift | 🟡 | ⬜ | ⬜ | ⬜ | — | — | — | ⬜ | ⬜ | *0.13.3 (fixture `m15/swift`): `#selector(m)` is a value reference since 0.11.1 and roots `m`; the other forms were not re-run.* `#selector(m)`/`#selector(T.m)` roots `m` (0.11.1; fixture `fx-15/swift`). `NSSelectorFromString("x")` (unlike ObjC's), `value(forKey:)`, `NSClassFromString`, `@dynamicMemberLookup`/`@dynamicCallable` are unscreened (fixture `fx-15/swift`) |
| lua | ⬜ | — | ⬜ | ⬜ | — | — | ⬜ | ⬜ | ⬜ | `_G["f"]()`, `rawget(_G,"f")` and `M[name]()` give nothing (lua.md §15 p1). A literal `require` is a resolved import, but `dofile`/`loadfile`/`load` are not modelled. `__index`/`__call` are not modelled |
| php | 🟡 | ⬜ | 🟡 | ⬜ | ⬜ | — | ⬜ | ⬜ | ⬜ | *0.13.3 (fixtures `m15/php`, `m15/php2`): an array callable at a `PHP_CALLABLE_ARG_FUNCS` position (`array_map([$this, 'm'], …)`) roots `m` since 0.11.1; `call_user_func([$this, 'm'])` and `call_user_func('App\\f')` still leave the target unscreened (`call_user_func` is not in `PHP_CALLABLE_ARG_FUNCS`, and an array is not a dynuse literal).* `call_user_func('App\\f')` fails the identifier gate on `\` (dynuse.rs:59-67, fixture `php/`). Array callables, `is_callable`, `new $class`, `$o->$m()`, `ReflectionMethod`, `__call`/`__callStatic` are absent. `__call`/`__callStatic` are reported dead: the dunder root rule needs `__x__` (fixture `fx-15/php`). PHPUnit `@dataProvider` naming is not handled: only TestNG mentions `dataProvider` in rules.rs, and this is unverified by fixture |
| dart | ⬜ | ⬜ | ⬜ | ⬜ | — | — | — | ⬜ | ⬜ | `dart:mirrors` `invoke(#name)`, `Function.apply`, `noSuchMethod` and deferred `loadLibrary()` are not modelled (dart.md §15) |
| scala | ⬜ | ⬜ | ⬜ | ⬜ | ⬜ | — | — | ⬜ | ⬜ | `classOf[X].getMethod("m")`/`Class.forName` are plain external calls (scala.md §15 f6). The `Dynamic` trait (`selectDynamic`/`applyDynamic`) is not modelled |
| hcl | — | — | — | — | — | — | — | — | ⬜ | Not a reflective language. `lookup()`/`try()` are map/stdlib calls (hcl.md §15) |
| zig | ⬜ | — | ⬜ | — | — | — | — | — | ⬜ | `@field(obj,"name")` and `@hasDecl(T,"name")` comptime reflection are unrecognised. `@field(...)` as a callee becomes a bogus external (zig.md §15 p1) |
| objc | 🟡 | ⬜ | ⬜ | ⬜ | — | ⬜ | — | ⬜ | ⬜ | *0.13.3 (fixture `m15/objc`): `NSSelectorFromString(@"tap:")` with a literal roots `tap:` (value reference, 0.11.1); `@selector` likewise per CLAUDE.md. KVC and `NSClassFromString` were not re-run.* `@selector(m)` and `NSSelectorFromString(@"m")` with a literal are value references that root `m` (0.11.1). KVC (`valueForKey:@"m"`, fixture `fx-15/objc`), `NSClassFromString` (code read only), `respondsToSelector:` with a variable, `forwardInvocation:`/`resolveInstanceMethod:` are not modelled. objc.rs never calls `c_macro` and records no `name_mentions`, so an unexpanded macro argument gets no `value-position` screen (fixture `fx-15/objc`: `by_macro` medium) |
| r | ⬜ | — | ⬜ | ⬜ | — | — | ⬜ | — | ⬜ | `do.call("f")`, `match.fun("f")`, `get("f")` and `eval(parse(text=…))` are plain calls (r.md §15 f1). `requireNamespace`/`loadNamespace` are not screened |
| groovy | ⬜ | ⬜ | ⬜ | ⬜ | ⬜ | — | ⬜ | ⬜ | ⬜ | `invokeMethod("m")`, `getClass().getMethod("m")` (fixture `groovy/`), `obj."$name"()`, `methodMissing`/`propertyMissing`, `Eval.me` are absent. Groovy lacks even the Java list it shares an API with |
| julia | ⬜ | ⬜ | ⬜ | ⬜ | — | — | ⬜ | ⬜ | ⬜ | `getfield(M, :f)`, `getproperty`, `invokelatest`, `eval`/`@eval` are plain calls (julia.md §15 p1). Overloaded `getproperty` dispatch is not modelled |
| perl | ⬜ | ⬜ | ⬜ | ⬜ | — | — | ⬜ | 🟡 | ⬜ | `AUTOLOAD` (and `DESTROY`, `import`, `CLONE`, tie methods) are lifecycle roots since 0.14.0 (roots.rs `LIFECYCLE`; fixture `fx-15/pl`); a missing-method call is not routed to it. `$obj->can('m')` (fixture `fx-15/pl`: reported low), `$obj->$m()`, `&{"Pkg::$n"}`, `require $mod` and string `eval` are not screened |
| elixir | ⬜ | ⬜ | ⬜ | ⬜ | — | — | ⬜ | — | ⬜ | `apply(__MODULE__, :f, [])` gives no screen (elixir.md §15 f1). `function_exported?`, `Code.ensure_loaded`, `Module.concat` and `Code.eval_string` are absent. Atom literals would also fail the dynuse kind gate (dynuse.rs:124) |
| erlang | ⬜ | — | ✅ | ⬜ | — | — | ⬜ | — | ⬜ | *0.15.1 (fixture `fx-15/erl`): `apply`/`erlang:apply`, `spawn*`, `proc_lib:*`, `timer:apply_*`, `rpc:call/cast` and `erpc:call/cast` with literal atoms root `f` (`ERLANG_MFA_CALLS`, stdlib.rs ~581-611). Variable M/F, `code:load_file` (unverified) and `erlang:function_exported/3` are unmodelled.* *0.13.3 (fixture `m15/erl`): `apply(m, f, [])` and `spawn(m, f, [])` root `f` since 0.11.1 (`ERLANG_MFA_CALLS` value references, which also cover `spawn_link`/`proc_lib:*`/`timer:apply_after`); `rpc:call` and `code:load_file` were not re-run.* `apply(M,F,A)`, `erlang:apply/3`, `spawn(M,F,A)`, `rpc:call` and `code:load_file` are unscreened (erlang.md §15 f1/f6). Variable-module calls are mis-bound rather than treated as dynamic |
| fortran | — | — | — | — | — | — | — | — | ⬜ | No reflection in the language. Procedure pointers belong to section 06; `c_funloc`/`dlsym` interop is rare and unmodelled |
| clojure | ⬜ | — | ⬜ | ⬜ | — | — | ⬜ | — | ⬜ | *0.13.3 (fixture `m15/clj`): `#'f` is a value reference since 0.11.1 and roots `f`; `resolve`/`requiring-resolve` were not re-run.* `#'f`/`#'ns/f` root `f` (fixture `fx-15/clj`: `(#'by-var)`). `(resolve 'ns/f)`, `requiring-resolve`, `ns-resolve` and `find-var` do not mark the target (fixture `fx-15/clj`). `load-file`/`load-string`/`eval` are absent |
| haskell | — | — | — | ⬜ | — | — | ⬜ | — | ⬜ | Little runtime reflection (`Typeable`/`cast` is type-based). `hint`/`plugins` dynamic loading and interpretation are unmodelled (haskell.md §15) |
| ocaml | — | — | ⬜ | ⬜ | — | — | — | — | ⬜ | `Callback.register "name" f`/`Callback.lookup "name"` and `Dynlink.loadfile` are unscreened (ocaml.md §15) |
| powershell | ⬜ | ⬜ | ⬜ | ⬜ | — | — | ⬜ | — | ⬜ | `& $fn` with `$fn="Name"`, `Get-Command Name`, `$o.$m()` (a literal external `$m`), `Import-Module $path` and `Invoke-Expression` are absent (powershell.md §15 f1/f9) |
| solidity | — | — | ⬜ | — | — | — | — | ⬜ | ⬜ | `abi.encodeWithSignature("f(uint256)")` and `address(x).call/delegatecall` give no screen for `f` (solidity.md §15 f2). `fallback` forwarding is not modelled |
| fsharp | ⬜ | ⬜ | ⬜ | ⬜ | ⬜ | — | — | ⬜ | ⬜ | The same .NET APIs C# screens (`GetMethod`, `Type.GetType`, `Activator.CreateInstance`) give nothing in F#. `CreateInstance` through a multi-segment receiver is dropped entirely (fsharp.md §15 f8). The NUnit/xUnit member-source tables are C#-only. The `?` operator is not modelled |
| starlark | ⬜ | — | ⬜ | — | — | — | — | — | ⬜ | `getattr(obj,"name")` is not screened although Python's identical builtin is (fixture `star/`). Impact is small: Starlark findings are already `low`. `native.existing_rule` is not modelled |
| cmake | — | — | ⬜ | ⬜ | — | — | ⬜ | ⬜ | ⬜ | `cmake_language(CALL name)`/`DEFER CALL`, `cmake_language(EVAL CODE …)`, `include(${var})` and `variable_watch(var cmd)` give only the outer builtin call (cmake.md §15 t1) |
| nix | ⬜ | — | — | ⬜ | — | — | — | — | ⬜ | `builtins.getAttr "x" self`, `self.${name}` and a computed `import (./. + "/${x}.nix")`/`scopedImport` are unscreened (nix.md §15 f3) |
| verilog | — | ⬜ | — | — | — | — | — | — | ⬜ | SystemVerilog UVM factory `type_id::create("name")`/`+UVM_TESTNAME` string lookup is not modelled. The language doc calls this n/a, see Doc corrections |
| vhdl | — | — | — | — | — | — | — | — | ⬜ | No reflection beyond attributes. Configuration-driven architecture selection belongs to section 06 |
| asm | — | — | — | — | — | — | — | — | ⬜ | No named reflection. Register-indirect calls and jump tables (`call *%rax`) are section 03/06 gaps, not reflection |
| smithy | — | — | — | — | — | — | — | — | — | Interface language, no runtime |
| proto | — | — | — | — | — | — | — | — | — | Interface language. `google.protobuf.Any` packing is runtime-only |
| graphql | — | — | — | — | — | — | — | — | — | SDL has no reflection. Introspection queries are executable documents, which are not extracted |
| openapi | — | — | ✅ | — | — | — | — | — | — | A dotted `operationId` (Connexion; `x-openapi-router-controller` qualifies a bare one) links to the Python handler of that name (0.14.0, `descriptor.rs`), and operations are dead-code roots (fixture `fx-15/oa`). Other host languages are not linked |
| asyncapi | — | — | — | — | — | — | — | — | — | No runtime. `$ref` is handled statically (section 03) |
| lean | ⬜ | — | ⬜ | — | — | — | ⬜ | — | ⬜ | `evalConst`, `Environment.find?`, quoted names `` `foo `` and `#eval`/`run_cmd` are unrecorded. `macro_rules` quoted bodies do not reach `foo` (lean.md §15 p2) |
| apex | ⬜ | ⬜ | ❔ | — | — | — | ⬜ | — | ⬜ | Added 0.15.0. No `apex` row in `dynuse.rs`, so `Type.forName('X')` and `Callable.call('m', …)` give no screen (code read; no fixture). Database queries (`Database.query`) are not modelled |
| sql | — | — | 🟡 | — | — | — | 🟡 | — | ⬜ | Added 0.15.0. `EXECUTE IMMEDIATE`, `PREPARE … FROM`, `EXEC(@sql)`, `sp_executesql` and PL/pgSQL `EXECUTE` put `dynamic-sql` (`dynamic-sql:parameter`) on the body as an attribute; the statement is never resolved and the dead-code pass does not read the attribute (CLAUDE.md, code read) |
| ql | — | — | — | — | — | — | — | — | ⬜ | Added 0.17.0. A declarative query language with no reflection, string dispatch or dynamic loading; `import` is static and resolved (matrix 04). Predicate references passed as module arguments (`M<q/1>`) and predicate aliases (`predicate p = q/1;`) are static, not reflection, and make no edge (fixture `docs-fx2/m12-17/qlv` with `--reference-edges`: only `select -> p`). No blind spot is disclosed |

Counts across the 49 languages at 0.17.0 (unchanged from 0.15.1, since the QL row adds no mark; the 0.11.0 block disagreed with the table even then):

- **member**: ✅ 5 (python, go, java, csharp, ruby), 🟡 3 (swift, php, objc).
- **type**: ✅ 2 (java, csharp).
- **call**: ✅ 2 (erlang, openapi), 🟡 3 (ruby, php, sql).
- **modload**: 🟡 3 (python, javascript, typescript).
- **attr-str**: ✅ 4 (rust, java, kotlin, csharp).
- **macro-arg**: ✅ 3 (rust, c, cpp).
- **eval**: 🟡 1 (sql, flagged only).
- **magic**: 🟡 2 (python, perl).
- **disclosed**: ✅ 4 (rust, python, javascript, typescript), 🟡 kivy.

Only 8 of 49 plugins run `dynuse::extract` at all.

## Parity gaps

Ranked by how directly a comparable language already has the capability, and by how often the construct appears. S is under a day, M is a plugin-specific walker or grammar adaptation, L is a new mechanism.

1. **JVM siblings have no reflection or attribute-string support that Java has: Kotlin, Scala, Groovy.**
   - Evidence: dynuse.rs:41-44 is keyed `"java"` only, and no Kotlin/Scala/Groovy plugin calls `dynuse::extract` (grep). Fixtures `kt/` and `groovy/`: `Class.forName`/`getMethod` written in these languages give no screen.
   - **Cross-language blindness**: the screen key is `(language, simple_name)` (`deadcode/mod.rs:899`). So a Java `getMethod("ktReflected")` does not screen the Kotlin target (fixture `mixed/`).
   - `member_sources_for` covers Java and Kotlin (`junit-sources` since 0.11.1, `fault-tolerance` since 0.14.0) but not Scala or Groovy; `java-serialization` hooks are Java only.
   - Effort **M**:
     - Kotlin/Groovy call nodes do not expose `function`/`name`/`method` fields, so the shared walker (dynuse.rs:99-104) needs a per-grammar callee reader.
     - The member-source table needs `scala`/`groovy` arms, the signature table `kotlin`/`scala`/`groovy` arms (S each).
     - Keying the screen by JVM family instead of language is S.
2. **F# lacks the .NET reflection list C# has.**
   - Evidence: dynuse.rs:45-48 is `"csharp"` only. fsharp.md §15 f8: `GetMethod` is a plain external call and `Activator.CreateInstance` through a multi-segment receiver is dropped.
   - NUnit/xUnit member-source rooting is C#-only.
   - C# reflection does not screen F# targets (same language-scoped key, mod.rs:899; inferred from code, no F# fixture run).
   - Effort **M**.
3. **JavaScript/TypeScript have no `reflection` screen, unlike Python, which screens `getattr`.**
   - `o["name"]()`, `Reflect.get(o,"name")`, `globalThis["f"]` and `this[k]` with a literal `k` give nothing (fixture `js/`, typescript.md §15 f11), although caps.rs:57-58 discloses the blind spot.
   - TS also lacks `importScripts`, which JS has (dynuse.rs:49-50; fixture `ts/`: `byImportScripts` unscreened).
   - Neither has dynamic `import("x")`.
   - Effort:
     - **S** for `importScripts`/`import` in TS.
     - **M** for literal bracket calls: `subscript_expression` with a string index must be recognised in the callee position rather than as an argument, which the shared walker does not do.
4. **Java and C# API breadth leaves common reflective calls at `high`.** *Fixed in 0.11.1 (WS25) for the Java and C# calls named below except `getConstructor` and `Assembly.Load`, which are still absent from `dynuse.rs`; re-run in `m15/{java,cs}`.*
   - Java: `getDeclaredField`, `getConstructor`/`getDeclaredConstructor`, `ClassLoader.loadClass` and `MethodHandles.lookup().findVirtual/findStatic/findSpecial` are missing (fixture `java/`: `byGetDeclaredField` and `byFindVirtual` stayed **high**).
   - C#: `GetField`, `InvokeMember`, `GetMember`, `GetEvent` and `Delegate.CreateDelegate` are missing (fixture `cs/`: `ByInvokeMember` and `ByGetField` stayed **high**).
   - These are false-confidence findings in the top band.
   - Effort **S**: add names to dynuse.rs:41-48. `findVirtual`'s name is the second argument, which the walker already handles because it scans every argument (dynuse.rs:113).
5. **C/C++/ObjC symbol lookup by string.**
   - `dlsym(h,"f")` and `GetProcAddress(h,"f")` in C/C++, Qt `QMetaObject::invokeMethod(o,"slot")`, and ObjC `performSelector:`/`NSSelectorFromString`/`respondsToSelector:`/`NSClassFromString` are not screened (fixtures `c/`, `cpp/`; objc.md §15 f5).
   - Python, Go, Java, C# and PHP all have a lookup-by-literal screen.
   - Effort:
     - **S** for C/C++: `call_expression` has `function`/`arguments` fields and `string_literal` passes the kind gate, so it needs only a REFLECTIVE row plus a call in c.rs/cpp.rs.
     - **M** for ObjC `message_expression` selectors and `@selector`.
6. **Ruby misses `require` as a module load, plus common reflection.**
   - Ruby `require` is in `DYN_MODULE_LOADERS` (facts.rs:165), but it is absent from Ruby's list (dynuse.rs:31-39).
   - `__send__`, `const_get`/`constantize`, `instance_method`, `public_method` and `define_method` are absent (fixture `rb/`).
   - Python's `import_module` is screened; Ruby's equivalents are not.
   - Effort **S**.
7. **Python misses its own module and lookup forms.**
   - `__import__("x")` is not a module-load (fixture `py/`: `_by_dunder` high).
   - `operator.attrgetter("m")`/`methodcaller("m")`, `pydoc.locate`/`importlib.util.find_spec`, and `globals()["f"]()`/`vars(o)["m"]` (the subscript form, M) are missing.
   - Effort **S** for the named callees.
8. **PHP: namespaced strings, array callables and class lookups.** *Partly fixed in 0.11.1: array callables at the callback positions in `PHP_CALLABLE_ARG_FUNCS` are value references (`m15/php2`); `call_user_func` with an array or a namespaced string is still unhandled (`m15/php`).*
   - `call_user_func('App\\f')` fails `is_identifier_shaped` because `\` is rejected (dynuse.rs:59-67; fixture `php/`: `by_ns` unscreened).
   - The `[Cls::class,'m']` array-callable form is ignored, because only string-kinded arguments are read (dynuse.rs:124).
   - `is_callable`, `function_exists`, `class_exists`, `property_exists` and `ReflectionMethod`/`ReflectionClass` are absent.
   - Effort **S** (allow `\` and take the last segment, as `.` is handled at dynuse.rs:132) to **M** (array callables).
9. **Erlang/Elixir MFA dispatch: `apply(M,F,A)`, `spawn(M,F,A)`, `erlang:apply/3`, `rpc:call`, `function_exported?`.** *Erlang literal M-F-A forms are closed (`ERLANG_MFA_CALLS`: `apply`, `spawn*`, `proc_lib`, `timer`, `rpc`, `erpc`; fixture `fx-15/erl`). Elixir is still open at 0.15.1 (fixture `fx-15/ex`: `apply(__MODULE__, :f, [])` and `Kernel.apply(M, :f, [])` give no edge, root or screen).*
   - These are the dominant dynamic form in BEAM code (erlang.md §15 f1/f6, elixir.md §15 f1). They are comparable to PHP `call_user_func`.
   - Atom arguments fail the kind gate (`k.contains("string") || symbol || simple_symbol`, dynuse.rs:124). The callee is a qualified `m:f` / `Mod.f` form, and the target is MF-scoped.
   - Effort **M**.
10. **Starlark lacks Python's `getattr` screen.** It has the same builtin with the same semantics (fixture `star/`). Effort **S**: a REFLECTIVE row `("starlark", ["getattr","hasattr"])` plus a call in starlark.rs. The practical cap effect is nil, because Starlark findings are already `low`, but it would add evidence.
11. **Go `plugin.Open`/`Lookup("Sym")`.** These are the Go analogue of `dlsym`/`import_module` (go.md §15). Effort **S**: `Lookup` is a `call_expression` with a string argument. `Open` should be a module-load, which needs `DYN_MODULE_LOADERS` to grow (facts.rs:165).
12. **Dynamic-language "call by name" idioms with no screen at all.**
    - R `do.call("f")`/`match.fun("f")`/`get("f")` (S: plain calls with string args).
    - Lua `_G["f"]`/`rawget(_G,"f")` (M: subscript).
    - Perl `->can('m')` (S), `$obj->$m` (M).
    - Clojure `resolve`/`requiring-resolve`/`ns-resolve` with a quoted symbol (M: the symbol kind).
    - PowerShell `& "Name"`/`Get-Command Name` (M).
    - Julia `getfield(M,:f)`/`invokelatest` (M).
    - CMake `cmake_language(CALL f)` (S).
    - Nix `builtins.getAttr "x"` (S).
    - Solidity `abi.encodeWithSignature("f(...)")` (S, with a parse of the name before `(`).
    - Dart mirrors / `Function.apply` (M).
    - Swift `NSSelectorFromString`/`value(forKey:)` (M).
    - Lean `evalConst` (M).
    - Each is the language's equivalent of PHP `call_user_func` or Python `getattr`. Evidence: the corresponding language doc's §15 fixtures.
13. **Blind-spot disclosure exists for 5 languages only** (caps.rs:44-67).
    - The Ruby, PHP, Java, C#, Go, Perl, Lua, Groovy, Kotlin, Elixir/Erlang, PowerShell and R reports never tell the reader that `send`-with-variable, `$o->$m()`, `apply/3` and similar are invisible. Python's and JS's do.
    - Effort **S** (table entries only). This is the cheapest honesty win.
14. **No language models string `eval` or magic dispatch hooks.**
    - Hooks: `method_missing`, `__getattr__`/`__getattribute__`, `AUTOLOAD`, `__call`/`__callStatic`, `methodMissing`/`propertyMissing`, `noSuchMethod`, `@dynamicMemberLookup`, `selectDynamic`, `forwardInvocation:`.
    - Groovy's `methodMissing`/`propertyMissing`, Ruby's `method_missing` and PHP's `__call`/`__callStatic` are extracted as ordinary callables and reported dead (fixtures `fx-15/{groovy,rb,php}`). Python's `__getattr__` family is rooted by the dunder rule, and Perl's `AUTOLOAD` is a lifecycle root since 0.14.0.
    - Effort:
      - **S** to add the remaining hook names to `deadcode/roots.rs` `LIFECYCLE` (as Perl's `AUTOLOAD` was in 0.14.0).
      - **L** to model what they dispatch to.
15. **The screen is receiver-insensitive and non-literal names are uncaptured, in every covered language.**
    - Receiver-insensitive: a single `getattr(x,"save")` caps every `save` in the language (CHANGELOG.md:755-757; `deadcode/mod.rs:899`).
    - Non-literal: `getattr(o, name)`, `send(m)`, `"#{x}_handler"` and f-strings (dynuse.rs:59-67, 124-130).
    - This is a design limit rather than a parity gap, but it is uniform. Effort **L**: it needs receiver typing at the dyn-use site.
16. **The `dyn_uses` plugin signal is never consumed.**
    - JS and Go under-declare it (javascript.rs:35-43, go.rs:40-49), and `caps::measure` ignores it for everyone (caps.rs:155-191). So the capability table cannot tell "the language has no reflection capture" from "nothing was found".
    - Effort **S**: either surface it as a `reflection` column in the capability table or remove the field.

## Doc corrections

- **The covered-language list is wrong in many docs and in CLAUDE.md.**
  - CLAUDE.md is fixed (it now reads "`dynuse` covers Python, Java, C#, Ruby, PHP and Go …, plus JS/TS module loads"). At 0.15.1 these language docs still quote the old list (no Go, no TS): asm, cmake, fsharp, graphql, hcl, kivy, lean, nix, objc, ocaml, openapi, r, starlark, swift, verilog, vhdl.
  - Both are in REFLECTIVE (dynuse.rs:50, 55) and call `extract` (typescript.rs:86, go.rs:115). Fixtures `ts/` and `go/` confirm it.
  - cpp.md §15 ("lists python, ruby, java, csharp, javascript, typescript and php") still omits Go. The groovy.md and erlang.md lists are fixed.
- **kotlin.md §15** marks "`Class.forName("…")` and `::class.java.getMethod("…")` written in Kotlin are not screened" as *unverified by fixture*. It is now **verified** by fixture `kt/`. In addition, Java-side reflection does not screen Kotlin targets (fixture `mixed/`), and Kotlin `@MethodSource` is not rooted (fixture `kotest/`). The doc does not mention either.
- **go.md §15 / §12 and javascript.md §15** say the `signals()` manifest under-declares `dyn_uses`. That is literally true, but it has **no effect**: `LanguageSignals::dyn_uses` is not read by `caps::measure` (caps.rs:155-191), and Python/Java/etc. declaring it changes nothing either. The docs should not present it as a functional defect.
- **python.md §15** cites `is_identifier_shaped` at `dynuse.rs:47-57`. It is at **dynuse.rs:59-67** at 0.11.0, `dynuse.rs:87-96` at 0.15.1. (The `REFLECTIVE` row at `:26-29` and the `python.rs:122-124` gate are correct.)
- **javascript.md §15** cites `dynuse.rs:117-125` for "`require(name)` with a non-literal argument is ignored". The literal-kind filter is at **dynuse.rs:123-126**, and the identifier gate is at 127-130.
- **verilog.md §15 / scorecard** grades the category "n/a". SystemVerilog/UVM does have reflection by string: factory `create("name")`, `+UVM_TESTNAME`, `uvm_config_db` string keys. So the grade should be **none** (⬜), not n/a. VHDL's "n/a" stands.
- **ruby.md §15** is accurate. One addition: ruby.md's "No `BLIND_SPOTS` entry for Ruby" applies equally to Java, C#, PHP and Go (caps.rs:44-67). Their docs do not say so.
- **csharp.md §15** is accurate. One detail it omits: because the recorded name is the literal's last `.` segment (dynuse.rs:132), `Type.GetType("Ns.Foo")` and `Activator.CreateInstance("asm","Ns.Foo")` screen callables named `Foo` (the class/constructor), not a member.
- *Fixed in code by 0.15.1 (`crates/cgg-lang/src/lib.rs:642-646` gives `value_refs` and `dyn_uses` separate doc comments).* **Code comment, not a language doc**: in `crates/cgg-lang/src/lib.rs:278-283` the doc comment for `dyn_uses` ("Captures identifier-shaped literals…") sits above `value_refs` and is merged with its comment, so `dyn_uses` itself has none.
