# 17. External dependencies (`--externals`)

> 0.17.1 (`integrate/0171`, 2026-12-08), from the commit messages and
> the `crates/cgg/tests/externals.rs` rows they added: a site is
> attributed only through the imports visible at it (a function-local
> import no longer binds its name in every function; one context per set
> of scoped imports, a scoped binding shadowing a module-level one), and
> the audit's stdlib/external buckets and `unresolved_by_module` read
> scoped imports the same way; Scala import selectors
> (`a.b.{x, y => z}`, wildcard selectors, backquoted segments) bind as the
> resolver reads them; a C++ `namespace x = a::b;` binds `x` and is
> named by its top namespace (`std` aliases stay the standard library,
> and an alias is the tree's only when its definitions open that
> namespace); `<experimental/…>`/`<tr1/…>` are ISO C++ headers; QL
> primitive-type members are the library `ql-builtins` and a QL import
> binds its module name. Rows were not re-run.
>
> Re-checked against 0.17.0 on 2026-12-08: the QL row against the
> `ql` row of `crates/cgg/tests/externals.rs` (expects `third-party`
> `semmle`, forbids the in-tree `Local`) and fixture
> `target/scratch/docs-fx2/m12-17/ql13` (`--externals=all`); the Go row
> against the 0.16.1 vendor fix (fixture `docs-fx2/m12-17/govend`).
> `EXTERNALS_NA` is still graphql, apex and sql. Other rows are the
> 0.15.1 reading.
>
> Earlier: re-checked against 0.15.1 on 2026-12-04: the rung table against
> `ExternalEvidence::confidence`, the Process / Native / System columns
> against `PROCESS_SPAWN_APIS`, `LIBRARY_LOAD_APIS` and
> `OS_BINDING_MODULES`, the report keys against a 0.15.1 fixture run,
> and the row set against `crates/cgg/tests/externals.rs`. The QL row was
> added with its plugin (49 rows plus `graphql`, `apex` and `sql` in
> `EXTERNALS_NA`). QL pack imports are checked at `include` granularity:
> a module with no in-tree file is `third-party`, an in-tree one is not. Apex, SQL,
> PowerShell, R and Haskell were re-run on fixtures
> (`target/scratch/matrix-audit/fx-17/`). Still unverified: the Imports
> column beyond what those tests assert, whether the PowerShell `& "x"`
> site is missing from the resolver buckets or dropped by this pass,
> whether Apex was meant to screen any built-in namespace, Rust
> `<dynamic>` for `env!(…)`, and Nix `fetchFromGitHub` beyond its test
> row. Earlier check: 0.13.3 (2026-11-25).

This category covers what `--externals` can attribute in each language:
which import forms classify a library as internal, stdlib, system or
external; how a call leaving the tree is tied to one; and which process,
native and system forms are recognised. Resolution itself is out of scope
(section 04); this pass only reads what the resolvers left in the
`stdlib_calls` / `external_calls` buckets.

Sources: `crates/cgg-resolve/src/externals.rs` (attribution),
`crates/cgg-core/src/externals.rs` (kinds, evidence rungs and their
confidence), `crates/cgg/src/externals_report.rs` (the `cgg.externals.v1`
report), `crates/cgg-lang/src/externals.rs` (side-channel extraction),
`crates/cgg-core/src/stdlib.rs` (`STDLIB_ROOTS`, `PROCESS_SPAWN_APIS`,
`LIBRARY_LOAD_APIS`, `OS_BINDING_MODULES`, `SYSTEM_HEADERS`,
`SYSTEM_APIS`, `SYSCALL_MNEMONICS`, `SHELL_BUILTINS`) and the per-language
fixtures in `crates/cgg/tests/externals.rs`, which every row below has
except the three `EXTERNALS_NA` languages (graphql, apex, sql).

## How a call is attributed

Strongest evidence first; the first rung that applies wins.

| Rung | Evidence | Confidence |
| --- | --- | --- |
| 1 | `resolver-refusal`: cross-file filed the call `external-module` | high |
| 2 | `qualified-import`: the receiver head / qualifier is bound by an import, or the language names the module outright (Erlang `m:f`, Elixir `Mod.f`, OCaml `M.f`, Perl `Pkg::f`, R `pkg::f`, Rust `crate::path`) | high |
| 3 | `selective-import`: a bare name the file imports by name | high |
| 4 | `foreign-declaration` / `literal-argument` / `system-interface`: FFI declarations, literal programs or libraries, syscall instructions and OS API tables | high |
| 5 | `typed-receiver`: a receiver type bound by an import (low when propagation guessed it); a receiver type propagation wrote in place of the one the source wrote is this rung, never `qualified-import`, and so is a parameter or field declared with an imported type (`app: web.Application`, then `app.router.add_get`) | medium |
| 6 | `chain-head`: a chain headed by an imported module or type, up to the first call that returns plain data (`RECEIVER_PLAIN_DATA_METHODS`: `digest`, `toString`, `decode`, `to_dict`; a module's own first call by `RECEIVER_DATA_FUNCTIONS`: `json.loads(s).get(k)`) or a method the language gives every value (`RECEIVER_UNIVERSAL_METHODS`, per language); never at an element accessor, which a fluent API uses as its own verb (`request(app).get(u).expect(200)` stays supertest's, `crypto.createHash(…).digest("hex").padStart(8)` is no library's: 0.18.2) | medium |
| 6b | `constructed-receiver`: the receiver is a local or field constructed through an import (`hub = fancyfw.Hub()`, then `hub.expose`; `self._c = httpx.AsyncClient()`, then `self._c.post`), read from the receiver module type propagation records or followed back through the file's bindings | medium |
| 6c | `call-result-receiver`: the receiver holds what a call through an imported module, type or default export returned (`conn = psycopg2.connect(…)`, `cur = conn.cursor()`, then `cur.execute`: symbol `connect(…).cursor(…).execute`) | medium |
| 6c′ | `operator-result-receiver`: the receiver holds a binary operator's result that its library type defines to return that type (`cgg_core::stdlib::RECEIVER_TYPE_PRESERVING_OPERATORS`: pathlib `/` on a `Path`, Rust std `Instant + d`, `SystemTime ± d`, `Duration ± d`, Kotlin `Path / s` only in a file importing `kotlin.io.path.div`), its left operand a value of that type followed like the other receivers (a construction, a declaration, a call through the row's `same_type_members`: `Path.cwd()`, `Path(p).parent`) and every top-level operator one the row lists; a parenthesized receiver (`(d / "a").write_text()`) too, and a binding to one of those members (`TOP = Path(__file__).resolve().parent`, which the payload rule stops elsewhere) holds that type, its evidence the operand's own. Symbol `Path.mkdir`. `a + b` on values of unknown type, a conditional, `//` or `Instant - Instant` is never read | medium |
| 6e | `imported-receiver`: the receiver is a module-level value another in-tree file binds to a library value (`core.py: hub = fancyfw.Hub()`, then `from core import hub; hub.on(…)`: symbol `Hub.on`). The importing file's own binding of the name is followed first; the value is read off the one module-level binding of that name in the file the import names, through the resolver's own module lookups (`ModuleIndex`/`FileModules`): Python from-imports, packages and `import a.b as m`; JS/TS named, namespace and `require` imports with `export`, `module.exports.x`/`exports.x` and one re-export hop; Go package `var`s (exported through a qualified import, any through a sibling file of the package); Lua `require` of a module returning a table (`M.x = …`); Rust `use crate::m::X` of a `static`, a `Lazy`/`LazyLock`/`LazyCell` read as what its closure makes (`cgg_core::rust_types::LAZY_DEREF_WRAPPERS`); Java/Groovy/Scala/Kotlin/C#/Swift/Dart `Type.member` of a static or object member (one file declaring that member), Kotlin top-level properties by `import pkg.x` or the same package. Refused when the name is bound twice there, inside a function there (`global`), shadowed by a local or parameter at the site, or reached through a proxy (`stdlib::PROXY_CONSTRUCTORS`); re-exports followed at most 4 hops with a cycle guard. Composes with local chains (`h = hub; h.on()`). Code: `crates/cgg-resolve/src/externals/imported.rs` | medium |
| 6f | `inherited-member` (Python, JS/TS, Java): the method is called on `this`/`self`/`super`, on an object of an in-tree class, or bare in a Java class body, and the class inherits it from a library (`class Note(models.Model)`, then `self.save()`: symbol `Model.save`). Every base on the way must be known, every outside base one library's, and no in-tree class on the way, nor any subclass, may declare the method or assign a field of its name. Java's `Object` methods stay `java.lang`. Code: `crates/cgg-resolve/src/externals/classes.rs` | medium |
| 6d | `loaded-library-receiver`: kind `native`, ahead of every other rung. The call goes through a handle on a library loaded at run time from a literal name (`lib = ctypes.CDLL("libfoo.so")`, then `lib.foo_init()`: `<native>::libfoo.so::foo_init`), looks a symbol up by a literal name (`dlsym(h, "cos")`, `GetProcAddress`, `lib.get(b"f")`, `dll.NewProc("f")`, `lib.lookupFunction("f")`), or calls the function pointer such a lookup returned (`cosine(2.0)`, `proc.Call()`, `syscall.SyscallN(proc.Addr())`). `<self>` names the running process's own symbols (`ffi.C`, `RTLD_DEFAULT`, `DynamicLibrary.process()`, `ctypes.CDLL(None)`); a handle whose load names no literal is `<dynamic>` at `low` (evidence `none`), and a lookup naming both library and symbol literally (`package.loadlib("lib", "f")`, JNA `Function.getFunction("c", "puts")`) is `literal-argument`. Code: `crates/cgg-lang/src/externals/library_handles.rs`, tables `LIBRARY_HANDLE_MEMBER_SYMBOLS`, `LIBRARY_SYMBOL_LOOKUPS`, `LIBRARY_SYMBOL_INVOKERS`, `LIBRARY_SYMBOL_ADAPTERS`, `LIBRARY_SYMBOL_CALLERS`, `PROCESS_SYMBOL_HANDLES` in `cgg_core::stdlib` | medium |
| 7 | `name-prefix`, `undefined-instance`, `stdlib-screen`, `harness-global` (JS/TS: a test harness's global object heads the receiver, `cy`/`Cypress` → `cypress`, `jest`, `vi` → `vitest`, `chai`, `sinon`, `jasmine`; `cgg_core::stdlib::JS_HARNESS_GLOBALS`, never where the file declares the name or a local binds it) | medium |
| 8 | `sole-wildcard`: the only external wildcard / open import | low |
| 9 | none → `unattributed` | low |

### Following a receiver back

Rungs 5, 6b and 6c read the receiver as the source wrote it (type
propagation may have replaced it: `FileFacts::written_receivers`) and
follow its head through `FileFacts::receiver_bindings`, recorded only
under `--externals` by `cgg_lang::receiver_bindings` for Python, JS/TS,
Go, Java, Groovy, Kotlin, Scala, PHP, Rust and Lua (`BINDING_LANGS`; C#,
Swift, Dart and Ruby record bindings too, but a wildcard import or a
`require` binds no type to a library). Code:
`crates/cgg-resolve/src/externals/receivers.rs`. A name is followed only
through the one binding its innermost scope makes: two bindings (a
reassignment, an `if`/`else`), a parameter with no declared type, a loop
or pattern variable, or a binding written after the use stops it. A
Python `with E as x:` (`async with`) is a binding whose value is written
`E.__enter__(…)` (`__aenter__`): `x` holds `E`'s library value only when
`E`'s last call or construction is one of `RECEIVER_CONTEXT_MANAGERS`
(`connect`, `cursor`, `begin`, `begin_nested`, `connection`, `acquire`,
`Session`, `AsyncSession`: objects that enter as an object of their own
library), never another context manager (`tempfile.TemporaryDirectory()`
enters as a `str`). Where parameters are written name first (Python,
JS/TS, Kotlin, Scala, Swift, Rust) only the name binds: a module or type
named in an annotation or default (`def f(e: asyncio.Event)`) no longer
reads as a parameter shadowing its import. A field
(`self.x`, `this.x`, `@x`, `$this->x`, a Go or Rust struct field, an
implicit-`this` field in Java, Groovy, Kotlin, Scala, Swift, Dart and C#)
is followed through its declared type, else the one value every
assignment of it agrees on. Each call on the way must have left the tree
(be in the file's external or stdlib bucket); a call through a function
taken out of a module (`from m import f; f().x()`) is never followed
unless it is one of the library's `RECEIVER_FACTORY_FUNCTIONS` (PEP 249
`connect`, SQLAlchemy's `create_engine`/`create_async_engine`, asyncpg's
`create_pool`), nor
one whose result is data: `RECEIVER_ELEMENT_ACCESSORS` (`get`, `next`,
`first`, `json`…), getters of `RECEIVER_PAYLOAD_MEMBERS` (`getBody`), and
a module's own `RECEIVER_DATA_FUNCTIONS` (`json.loads`); a payload member
read (`resp.data`) or an index stops it too, and a method every value has
(`RECEIVER_UNIVERSAL_METHODS`, per language, because the same name is a
library's own method elsewhere: a JavaScript promise's `then` and a
string's or number's `toUpperCase`, `padStart`, `toFixed`; Kotlin's
scope functions; Java's final `getClass`; never a method a library class
overrides, such as `toString`) is never named after the receiver's
library. Rust's `Option`/`Result` methods (`unwrap`, `expect`, `map_err`,
`is_ok`, …) are std's. Of these, Kotlin's `also`/`apply`/`takeIf`/
`takeUnless`, Groovy's `tap` and Rust's `unwrap`/`expect`/`map_err`/
`ok_or`/`unwrap_or…` hand back their receiver or the value it wrapped
(`RECEIVER_PASSTHROUGH_METHODS`), so a chain through one stays on it
(`reqwest::get(u).unwrap().text()` is reqwest's `text`). Scala's
`asScala`/`asJava` converters stop a member chain like a payload member. A JVM `equals`, `hashCode`,
`toString` or `compareTo` (`RECEIVER_OBJECT_METHODS`) is named after the
library only on a declared or constructed value or its own field, never
on what a member or a call handed back (`xmlr.getLocalName().equals(x)`
is a `String`'s). A module's data function stops a chain only through a
lowercase head: `json.loads(s)` returns data, `Instant.parse(s)` and
`ET.parse(p)` return objects of their library. A file or directory named
like the receiver's head counts as a name in scope only where files are
modules (OCaml, F#, Erlang, Elixir, Haskell, Lean, Rust) or autoload
classes (Ruby, PHP, Perl): `TreeNames::names_in_scope`.

In Python, JS/TS and Java the tree's own classes are read too
(`externals/classes.rs`): a field, and a call of a method or function that
declares its return type, holds the library value declared (`make() ->
Hub`, then `self.make().ping()`: `Hub.ping`; an `async` result only once
awaited). Element accessors a library names (`List.getFirst`,
`Optional.orElseThrow`, `Match.group`: `RECEIVER_LIBRARY_ELEMENT_ACCESSORS`)
hand back the program's own value, and `RECEIVER_TYPED_METHODS`
(`requests.Session.get`) an object of the library although `get` is an
accessor elsewhere. No library is named for an annotation that says nothing
of the class (`Any`, `Final`, `Self`, `Mapped[str]`), an array type
(`Hub[]`), or a class attribute that only declares a field
(`models.JSONField()`). Bluebird's and Q's `then`, `catch` and `finally`
are their own on their own promises. A Java type that no import names comes
from the one package imported whole that declares it, for 18 JDK packages
(`import java.sql.*`).

## Kinds and the report

`ExternalKind` (`crates/cgg-core/src/externals.rs`) has seven kinds:
`third-party`, `stdlib`, `system`, `native`, `process`, `sql` (0.20.0:
calls that send SQL to a database, `dev_docs/sql-host-languages.md`) and
`unattributed`. Bare `--externals` shows
`third-party,system,native,process,sql`; `stdlib` and `unattributed` are
counted as withheld, never dropped (`cgg --help`). Evidence confidence is
`ExternalEvidence::confidence`: rungs 1–4 high, 5–7 medium, 8–9 low, and a
`typed-receiver` attribution drops to low when the receiver type was a
propagation guess (`weak_receiver_type`). The JSON report's top-level keys
are `schema`, `cgg_version`, `disclaimer`, `kinds`, `totals`, `coverage`,
`libraries` and `unattributed` (0.13.3 and 0.15.1 fixture runs).

## The matrix

Cells name representative entries; the tables in `stdlib.rs` are
authoritative and list more (for example C# `Assembly.Load*` and
`LoadLibrary(Ex)`, Go `exec.CommandContext`/`os.StartProcess`/`purego.Dlopen`,
Julia `pipeline`/`Libdl.dlopen`, Lua `package.loadlib`, Swift `WinSDK`).

| # | Language | Imports read | Process | Native / FFI | System | Notes |
| --- | --- | --- | --- | --- | --- | --- |
| 1 | rust | `use`, path-written crates | `Command::new` | `#[link]` extern blocks, `libloading` | `libc`, `nix`, `windows_sys`, `windows`, `winapi`, `rustix`, `syscalls` | An unimported capitalized head is a type of the module, never a crate |
| 2 | python | `import`, `from … import` (heads.rs judges) | `subprocess.*`, `os.system`, `os.exec*` | `ctypes`, `cffi` | `posix`, `fcntl`, `mmap`, … | |
| 3 | kivy | `#:import`, `#:include` (side channel) | as python | as python | as python | |
| 4 | javascript | `import`, `require` (heads.rs judges) | `child_process.*`, `execa`, `Bun.spawn`, `Deno.Command` | `ffi-napi`, `koffi`, `process.dlopen` | `node:os` | Library = npm package root |
| 5 | typescript | as javascript | as javascript | as javascript | as javascript | `this.<field>` calls attribute through the field's declared type (typed fields, parameter properties, `new T()`, `inject(T)`; `Partial<T>`/`Readonly<T>`/… read as `T`; 0.15.0) |
| 6 | go | `import` (heads.rs judges; stdlib = no dot in first element, unless a `go.mod` of the tree declares the module: `module mayfly-go`, 0.18.2) | `exec.Command` | cgo `C.f`, `syscall.LoadDLL`, `plugin.Open` | `syscall`, `golang.org/x/sys` | Library = module root by host heuristic. Since 0.16.1 an import binds a walked `vendor/<import path>` package: with `--allow-dir vendor` a call into a vendored dependency is an in-tree edge and leaves the report; without it (the default, `vendor/` is not walked) it is `third-party` (fixture `govend`: `github.com/google/uuid` 1 site by default, 0 sites and a `cross-file` edge with `--allow-dir vendor`; test `go_call_into_a_walked_vendored_module_binds`) |
| 7 | java | `import` | `Runtime.exec`, `ProcessBuilder` | `native` methods, `System.loadLibrary`, JNA | — | Library = namespace root |
| 8 | kotlin | `import` | as java | `external`, `System.loadLibrary` | — | |
| 9 | c | `#include` (ISO vs POSIX/Win32 vs third-party headers) | `system`, `popen`, `exec*`, `posix_spawn`, `CreateProcess` | `dlopen`, `LoadLibrary` | `SYSTEM_APIS` (POSIX, Win32) | A third-party call is tied to an included header by name prefix |
| 10 | cpp | as c, plus `ns::f` paths | as c, `QProcess` | as c, `QLibrary` | as c | |
| 11 | csharp | `using` (wildcard), `global using` (per project directory, 0.15.0) | `Process.Start` | `DllImport`, `LibraryImport`, `NativeLibrary.Load` | `Microsoft.Win32` | `Microsoft.*` outside the stdlib module list is a package; a typed receiver goes to the file's one third-party library (low, `sole-wildcard`); keyword types (`string.X`, `int.Parse`) are `System` (0.15.0) |
| 12 | bash | `source` | every non-builtin command | — | — | Builtins (`SHELL_BUILTINS`) are stdlib |
| 13 | ruby | `require` | `system`, `spawn`, `Open3`, backticks | `ffi_lib`, `Fiddle` | `Etc`, `Fcntl` | |
| 14 | swift | `import` | `Process`, `posix_spawn` | `dlopen` | `Darwin`, `Glibc` | Unimported type heads go to the only external import |
| 15 | lua | `require` | `os.execute`, `io.popen` | LuaJIT `ffi.load` | `os` | |
| 16 | php | `use`, `require` | `exec`, `shell_exec`, `proc_open`, backticks | `FFI::cdef`, `FFI::load` | — | Library = `Vendor\\Package`; a declared namespace, or a class or function the tree declares (compared as written) directly in a namespace a file of the tree declares (`namespace App\\Repository;`, ignoring case; never an ancestor namespace), is internal; a package function called from a file that declares the package's own namespace (Symfony's `…\\Loader\\Configurator` config files) stays the package's (0.18.2) |
| 17 | dart | `import` (`package:`, `dart:`) | `Process.run`/`start` | `DynamicLibrary.open` | `dart:io` | |
| 18 | scala | `import` | as java | `System.loadLibrary` | — | |
| 19 | hcl | `module` `source`, `provider`, `required_providers` (side channel) | — | — | — | Providers and remote modules are third-party |
| 20 | zig | `@import` | `std.process.Child` | `extern "lib" fn`, `@cInclude` | `std.os`, `std.posix` | |
| 21 | objc | `#import`, `#include` | `NSTask`, `system` | `dlopen` | as c | |
| 22 | r | `library`, `require`, `pkg::f` | `system`, `system2`, `shell`, `processx::run` | `dyn.load`, `library.dynam`, `useDynLib` | — | `.Call("sym", …)` / `.C(…)` are not attributed (0.13.3 and 0.15.1 fixtures: `unattributed`) |
| 23 | groovy | `import` | as java, `"cmd".execute()` | as java | — | |
| 24 | julia | `using`, `import` | `run` | `ccall`, `dlopen` | `Base.Libc` | |
| 25 | perl | `use`, `require` | `system`, `exec`, `qx`, backticks | `XSLoader`, `DynaLoader` | `POSIX` | |
| 26 | elixir | `alias`, `import`, `use`, `Mod.f` | `System.cmd`, `Port.open` | `:erlang.load_nif` | — | |
| 27 | erlang | `m:f`, `-import`, `-include_lib` | `os:cmd`, `open_port` | `erlang:load_nif` | `os` | OTP applications are stdlib |
| 28 | fortran | `use` | `execute_command_line` | `bind(c)` | — | Intrinsic modules are stdlib |
| 29 | clojure | `:require`, `:import` | `clojure.java.shell/sh` | `System/loadLibrary` | — | |
| 30 | haskell | `import` (+ qualified aliases) | `System.Process` | `foreign import` | `System.Posix`, `System.Win32` | `base` modules listed one by one |
| 31 | ocaml | `open`, `M.f` | `Unix.system`, `Sys.command` | `external` | `Unix` | |
| 32 | powershell | `Import-Module`, dot-source | native commands | `Add-Type`, `[…NativeLibrary]::Load` | — | Verb-Noun cmdlets are stdlib. `Start-Process`, `Invoke-Expression`, `& "x"` and a bare `x.exe` are `process` exits (0.19.3) |
| 33 | solidity | `import` (`@scope/pkg`) | — | — | — | Calls through an imported interface |
| 34 | fsharp | `open` (wildcard) | `Process.Start` | `DllImport` | — | |
| 35 | starlark | `load("@repo//…")` | `genrule`, `ctx.actions.run` | — | — | `//…` labels are internal |
| 36 | cmake | `find_package`, `include` | `execute_process`, `add_custom_command` | — | — | |
| 37 | nix | `import <…>`, fetchers (side channel) | `runCommand` | — | — | `fetchFromGitHub` → `github:owner/repo` |
| 38 | verilog | `` `include ``, `import pkg::*`, DPI-C (side channel) | — | DPI-C | — | Instances of undefined modules are third-party IP |
| 39 | vhdl | `library`, `use` | — | — | — | `ieee`/`std` stdlib, `work` internal |
| 40 | asm | `.extern`, `.include` (side channel) | — | — | `syscall`, `int 0x80`, `svc`, `ecall` | `call` into libc via the C tables |
| 41 | smithy | `use a#X` (side channel) | — | — | — | `smithy.api` is stdlib |
| 42 | proto | `import "x.proto"` (side channel) | — | — | — | `google/protobuf/*` is stdlib |
| 43 | graphql | — | — | — | — | `EXTERNALS_NA`: SDL has no import mechanism |
| 44 | openapi | external `$ref` (side channel) | — | — | — | |
| 45 | asyncapi | external `$ref` (side channel) | — | — | — | |
| 46 | lean | `import` | `IO.Process` | `@[extern]`, `Lean.loadDynlib` | — | `Init`/`Lean`/`Std` are stdlib |
| 47 | apex | — | — | — | — | `EXTERNALS_NA`: no import mechanism. Platform namespaces (`System`, `Database`, `Schema`) are built in and not screened, so every call leaving the tree is `unattributed` (0.15.1 fixture: 7 of 7 sites) |
| 48 | sql | — | — | — | — | `EXTERNALS_NA`: no import mechanism. Builtins and `sys.`/`SYSPROC.` system procedures (`stdlib/sql.txt`) are `stdlib` (library `sql`, `stdlib-screen`); `xp_cmdshell` is a `process` exit named by its command's first word (0.19.3), `ADMIN_CMD` stdlib; an unknown schema-qualified procedure is `unattributed` (0.15.1 fixture) |
| 49 | ql | `import a.b.C` / `as D` / `::Inner` → `a/b/C.qll` (side channel) | — | — | — | In-tree file/alias is internal; a module no in-tree file provides is `third-party` (library = module head: `import java` → `java`). `qlpack.yml` is not read. Member predicates of built-in types (`s.length()`, `n.abs()`) and of pack types (`e.getLocation()` with `import java`) are `unattributed`; `s.toString()` on a `string` was refused `external-module` by the resolver and so reported as a third-party library named `string` (fixture `ql13`, 0.17.0). Since 0.17.1 a primitive's member is a stdlib call of library `ql-builtins` (`STDLIB_LIBRARY_NAMES`), and `import semmle.M` … `M::f()` is attributed to semmle's `M` (a QL import binds its module name) |

## Known gaps

- A call through a value whose type cgg never sees is `unattributed`.
  `--externals=all` lists those calls by name. The share is large for
  method-heavy code in languages without receiver typing.
- A process or library literal built at run time is reported as
  `<dynamic>`: a variable, a concatenation or a macro (`env!(…)`).
- Process exits (0.19.3). The library is the program, the symbol the
  API as written, qualified by the module a bare name is bound to
  (`os.system`, `child_process.exec`). `stdlib::PROCESS_PROGRAM_ARGS`
  names the argument holding the program where it is not the first
  (`CreateProcessAsUser`, `posix_spawn`, `os.spawnlp`, Go
  `exec.CommandContext`, Nix `runCommand`); keyed arguments (`cmd:`,
  `executable =`, `Path:`) too. A shell handed a string (`sh -c`,
  `bash -c`, `cmd /c`, `pwsh -Command`) is named by the program inside
  that string when it is literal, else by the shell; a wrapper
  (`stdlib::COMMAND_WRAPPERS`: `sudo`, `env`, `nohup`, `exec`, `eval`,
  `xargs`, `command`, …) by the program after it. A fork that runs no new
  program (`stdlib::PROCESS_FORK_APIS`: `fork`, `vfork`, `daemon`,
  `forkpty`, `clone`, `os.fork`, Ruby `fork`, `pcntl_fork`,
  `forkProcess`, `Unix.fork`, `std.posix.fork`, …) is library `<fork>`
  (`stdlib::FORK_LIBRARY`), evidence `system-interface`. Constructs the
  extractor reads whole are exits whatever the call is named: Ruby/Perl/
  PHP backticks and `%x`/`qx`, a Perl pipe `open`, Groovy
  `"cmd".execute()`, Scala `"cmd".!`, Bash commands (a command that is
  not a tree function or builtin is a program), PowerShell `& "x.exe"`
  and `x.exe`, T-SQL `xp_cmdshell`, and Objective-C `NSTask`/
  `NSWorkspace` messages. A program assigned to a process object
  (`psi.FileName = "dotnet"`, `p.executableURL = …`, `t.launchPath =
  @"…"`) names a later `Process.Start(psi)`/`p.run()`/`[t launch]` in the
  same callable. Calls inside closures and lambdas attach to the
  enclosing function. JavaScript bindings the import table does not
  record are read for process modules only (`require-member` records,
  `spawn::js_spawn_bindings`): `const x = require('child_process').m`,
  a destructured `await import('node:child_process')` inside a function,
  and `util.promisify(cp.execFile)`; a bare name (`exec`, `spawn`) is a
  process API only through such a binding. Python `from os import system
  as run` is read the same way. Shell scripts handed whole (`runCommand`,
  heredocs) are named by their first program, setup builtins (`set`,
  `export`, `cd`) skipped; `exec 2>&1` and `eval x=$y` run nothing.
  Backticks in a cram transcript (indented `$ cmd` prompt lines, no `use`/`sub`) or
  inside a parse error are markup, not commands. HCL `provisioner
  "local-exec"` `command` and `data "external"` `program`, and
  SystemVerilog `$system("…")`, are line-scanned
  (`spawn::scan_process_lines`).
- Haskell qualified calls (`T.pack`) are not call sites in the plugin,
  so the externals walk records them in the side channel
  (`qualified-apply`). They count here but are still not edges.
- C#: fluent chains (`b.Property(…).HasMaxLength(…)`) and untyped lambda
  parameters are `unattributed`. The resolver applies `global using`s
  run-wide, this pass per project directory, so the two can disagree
  (CHANGELOG 0.15.0).
- A library load (`LIBRARY_LOAD_APIS`: `ctypes.CDLL(p)`, `ffi.load("z")`)
  returns a handle on the loaded library: calls through it name no
  library (the loaded one is already reported by its literal), neither
  through a followed receiver nor the constructed-receiver rung (0.18.2).
- No dependency manifest is read, by design.
- Open at 0.17.1: an OCaml module nested in a file and reached through
  `open` is attributed as third-party; Scala `io.*` packages are counted
  internal when the tree has a directory of that name (tree-name
  matching); and the sole-wildcard / sole-header guesses grow more
  confident as fewer imports are visible at a site, which scoped
  visibility makes more common (BACKLOG.md).
