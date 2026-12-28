# Changelog

All notable changes to `cgg` are documented here. Format loosely follows
[Keep a Changelog](https://keepachangelog.com/); this project is
pre-1.0. A minor release (0.x.0) adds a wholly new feature or parsing
method (a language, a grammar, a parse mechanism). A patch release (0.x.y)
fixes bugs or tunes existing resolution. Either may change the default
graph, including removing edges a better resolver shows were wrong, and
says what changed under *Compatibility*.

## [0.23.1] - 2026-12-28

Bug fixes for Assembly, Kivy, QL and the interface languages, and for C, C++ and
Objective-C++. Assembly files are read in full, with the functions their macros
define; QL, Protobuf, Smithy, OpenAPI and AsyncAPI names are looked up as each
language does, no longer by name alone; and a function in a namespace of a `.mm`
file keeps its namespace. **Default graphs change in these languages**, and some
Objective-C++ node ids do (see Compatibility).

### Fixed

- **An inherited C++ member that only a header declares hides a free
  function.** With `struct B { void hook(); };` in a header, no body in the
  tree and a free `hook` in the source file, `hook()` in a method of `A : B`
  was bound to the free function at `high`. It now goes to the declared
  member, and `this->hook()` never runs a free function. The free function
  keeps the call when no such member takes the arguments, when it is
  written `::hook()`, and when the base is a template of the class's own
  parameter (`struct A : Box<T>`) with no `using Box<T>::hook;`.
- **A C++ base class is the class its name means.** A class that only shares a
  base's bare name (`x::Base` beside `y::Base`) is no longer searched for the
  members a bare call inherits.
- **A function in a namespace of an Objective-C++ file keeps its namespace.**
  In a `.mm` file `n::f` was read as `f`, so callers in other files stopped at
  the header's prototype and `--dead-code` listed what only `f` uses. The
  function also keeps its declared result, and `@available(…)`,
  `@synchronized(x)`, `@catch (…)` and `for (T x in xs)` no longer end the
  namespace early.
- **The head of a C++ constructor or destructor in a `.mm` file is no call.**
  `X::~X() = default;` had a `high` edge to `X`'s constructor, and `X::X()`
  one to itself.
- **A macro for `static` is read (C, C++).** After `#define LOCAL static`,
  `LOCAL int f(int a) {…}` is private to its file. A macro that some `#if`
  branch leaves empty is not taken for `static`.
- **C++: what a method called on `this` returns is typed.**
  `this->make()->f()` and `auto x = this->make(); x->f()` reach the class the
  member declares, its own or a base's. In a class, a bare `make()->f()` is no
  longer typed by a member of a class it does not derive from.
- **C++: `T x = 3;` calls the constructor**, and a constant argument
  (`T x(3)`, `T x("a")`) no longer has the copy and move constructors among
  its candidates, so such an edge is `high` when one constructor is left.
- **Assembly functions defined by a macro are callables.** `SYM_FUNC_START(f)`,
  `ENTRY(f)`, `WEAK(f)`, `LEAF(f)`, `FUNCTION(f)`, x86inc `cglobal f`,
  `f PROC` and ca65 `.proc f` define `f`, and the calls in its body are its
  own. They defined nothing before, and their calls were lost or given to the
  function above. A `.macro`, `%macro`, `MACRO` or `#define` of the same file
  is expanded where it is used, so `SYSCALL(fork)` defines `fork`.
- **Assembly calls reach other assembly files.** A `call`, `bl` or `jal` to a
  label another assembly file exports is an edge, at `medium`.
- **Assembly lines the grammar cannot read.** `f: call g`, `call g; call h`,
  `ENTRY(CNAME(f))` and a call to a label named like a register (`f1`) are
  read; so are ARM conditional calls (`bleq f`), `b.w f`, `ldr pc, =f`,
  PowerPC `beq+ f` and `call *f@GOTPCREL(%rip)`.
- **Assembly and C are joined only where a linker could.** An assembly call no
  longer reaches a `static` C function or a C++ member, `obj.start()` no
  longer reaches a label `start`, and code under directories of two instruction
  sets (`x86/`, `arm64/`) is not joined. Of several C functions with the name,
  those in the caller's directory are taken.
- **Assembly labels that are no function.** `END(f)`, `IF :DEF:X`, `SECTION`,
  a register pair and the labels of a Go assembly file are not callables.
- **Kivy `<A,B>:` rules after another rule.** Their handlers reach the methods
  of `A` and of `B`; they reached none. `<-A>:` is read too.
- **Kivy names.** `root.f()` reaches a method the class inherits, also through
  `<Dyn@Base>:`. A widget id (`lst.f()`, `root.ids.lst.f()`) has the class of
  its widget. A name from `#:import` reaches the function or method it
  imports. `app.f()` reaches an app class with no `build` and one derived from
  `MDApp`.
- **Kivy guesses removed.** `open(x)`, `args[1].index(x)` and
  `'{}'.format(x)` no longer reach a method that happens to have the name. Of
  several classes with one name, only those nearest the `.kv` file are linked,
  and test copies are left out.
- **QL names are read through its modules.** A call names what the modules it
  is written in, their imports and their aliases say it names:
  `DataFlow::Node` handed on by a chain of imports, `module Flow = Make<Cfg>;`
  at any depth and in another file, `import M as N`, `private` declarations,
  class aliases, and members of the class's own bases. Two modules of one file
  that alias one name (`module Flow = …;`) no longer share it, which used to
  give a wrong `high` edge.
- **A QL predicate parameter shadows only its own arity.** In
  `module M<pick/1 q>`, `q(x, y)` reaches the tree's two-argument `q`.
- **Protobuf types are looked up as protoc does**: from the message outwards
  through the package, among the file's imports and their `import public`s.
  Two packages that declare one name no longer get each other's edges.
- **Smithy reads `use`, the namespace and absolute ids** (`ns#Shape`, in
  `errors` and `operations` lists too), so a shape of another namespace with
  the same name is not linked.
- **OpenAPI and AsyncAPI follow a `$ref` to its file and JSON pointer.** A
  schema `Error` and a response `Error` are told apart, a pointer to another
  file does not reach this one's component of that name, and a `$ref` outside
  the tree links to nothing. JSON that escapes `/` as `\/` is read, in paths
  too.

### Added

- **Nested Protobuf messages and enums** are definitions of their own
  (`pkg.Outer.Inner`), with edges from the fields that use them.
- **GraphQL `extend`** (type, interface, input, enum, union) has edges to the
  type it extends and to the types its fields name.
- **More OpenAPI and AsyncAPI parts**: callbacks, path items, webhooks,
  Swagger 2 `parameters` and `responses`, discriminator mappings; AsyncAPI
  component channels, operations, replies and traits, and the message behind
  `#/channels/c/messages/m`.
- **smithy-rs operations link to their Rust handlers** (`medium`), by the
  registration on the service's builder: `Pokemon::builder(cfg)
  .get_species(handler)`.

### Performance

500 corpus repositories, 0.23.0 against 0.23.1, take 968.3 s and 937.6 s
(-3.2%). For most of them the two builds were timed at different moments, so
that difference is no more than the machine's load: instruction counts of 13
repositories move by -2.6% to +0.5%, and those of a very small one (0.25
billion) by +4.9%. The four repositories whose wall time grew most, timed again
with both builds side by side, are at -2.5% to +2.5% of CPU time.

| Over 500 repositories | 0.23.0 | 0.23.1 |
| --- | --- | --- |
| Callables | 5,969,489 | 5,970,944 |
| Edges | 14,996,409 | 15,023,559 |
| Unresolved call sites | 6,466,314 | 6,422,616 |
| Dead-code findings | 1,470,444 | 1,465,540 |

61 repositories change: 35 have more edges and 24 fewer. CodeQL's own library
gains 32,513. The largest losses are references by name alone that now go to
one target: `$ref`s in Kapua's OpenAPI files (-2,400) and one-argument
constructor calls in PowerDNS (-1,751). In both, no call site lost all its
edges.

The first 479 repositories and the last 21 were compared in two runs, the last
21 from fresh checkouts of the same commits with both builds timed then.

- Files with very many definitions link faster: the call sites of a file are
  matched to its definitions by lookup, no longer by a scan of all of them. A
  generated assembly file of 20,000 labels takes 0.7 s, was 3.9 s.

### Compatibility

- Free functions in a namespace of a `.mm` file have new names (`f` is `n::f`,
  `(anonymous)::f` in an unnamed namespace) and so new node ids. A `--filter`
  or a saved graph that names them by the bare name needs the new one.
- The default graph changes for C++ and Objective-C++ trees, and for C trees
  that write `static` through a macro.
- Graphs of trees with `.s`, `.S`, `.asm` or `.kv` files change: assembly gains
  callables and edges, and loses edges to C functions of other programs and
  architectures. Trees with several same-named Kivy classes lose edges between
  the copies. Other languages are unchanged.
- `--dead-code` lists more assembly labels, because more labels are known. In a
  tree where a quarter of the labels are now reachable, it also lists labels
  called only from unreached ones.
- The default graph changes for trees holding QL, `.proto`, `.graphql`,
  `.smithy`, OpenAPI or AsyncAPI files. There are more definitions (nested
  messages, extensions, components), more `high` edges, and fewer edges that
  matched by name alone. A reference to something the tree does not declare is
  now unresolved instead of linked to a namesake.

## [0.23.0] - 2026-12-27

Verilog, SystemVerilog, HCL and Lean, which had few or no edges between
definitions, now have them. cgg reads Verilog and Lean files itself: their
grammars failed on everyday code and lost what followed. In C++ and Scala a
member that holds a function is what a bare call runs, and a C prototype is no
longer tied to another file's `static` function. **Default graphs change in
these languages**, and some Verilog, HCL and Lean node ids do (see
Compatibility).

### Fixed

- **Verilog and SystemVerilog calls have edges.** A function called in an
  expression, a port connection, a parameter default or an `assign`, and a task
  run in an `initial` or `always` block, in another task or without
  parentheses (`do_it;`) were not recorded, or went to the wrong caller when
  the grammar failed on the file. They now leave the module, task or function
  that holds them. On picorv32, edges in Verilog files go from 84 to 255.
- **A Verilog instance reaches a module in another file.** Named, positional,
  parameterised, arrayed and `bind` instances, instances in generate blocks
  and ones with an `` `ifdef `` in their port list have an edge. Of several
  modules of one name, the caller's own file and what it includes come first,
  then the nearest copy at `medium`. A design's instance of a module only a
  test file declares is `medium`.
- **SystemVerilog packages, classes and interfaces are read.** `p::f()`,
  `import p::*` and `import p::f` reach the package's function, through
  `export` and `` `include `` too. A method call is read from the declared
  type (variables, fields, `typedef`, queue elements, `virtual` interfaces,
  modports, results), with `super`, `this`, `C::f()`, `new` and bodies written
  outside the class. Past a base class or package that is not in the tree, a
  routine found further out is `medium`.
- **Hierarchical Verilog calls** (`u1.do_it();`, `u[0].run;`, `g.s.run();`)
  reach the task of the instance's module.
- **Verilog tasks are no longer dead-code roots.** Every `task` counted as an
  entry point, so an unused one was never reported and what it called was
  live. Roots are modules and programs without ports, interfaces,
  `export "DPI-C"` routines, `pre_randomize`/`post_randomize`, and every
  method of a class whose base is outside the tree, such as a UVM component's
  `build_phase`.
- **A VHDL component with no entity of its name reaches the Verilog module of
  that name**, and a Verilog instance with no module of its name reaches the
  VHDL entity. Names are compared without case.
- **Lean files that define notations are read in full.** Most were cut short
  where the grammar failed. Files are now read without it: Batteries goes from
  2,542 to 3,904 Lean declarations and from 4,984 to 10,537 edges, and takes
  about half the instructions.
- **Lean names are looked up as Lean does.** The enclosing namespaces come
  first, then the root and what is opened (`open … (x)`, `hiding`, `renaming`,
  `export`), among the files the imports reach and the declarations above the
  use. `where` and `let rec` functions, `mutual` blocks, structure fields,
  constructors, aliases and names bound in a proof are known. `x.f` and
  `x |>.f` are looked up in the written type of `x`.
- **A Lean member of a value of unknown type needs evidence.** `x.f` is a
  `medium` guess when one `f` belongs to a type or predicate the declaration's
  signature names or is a member of, or when the tree has one `f` in sight and
  `f` is not a name library types commonly have (`map`, `comp`, `fst`).
  Otherwise there is no edge: the audit lists the site as
  `candidates-in-other-files`, and the dead-code report does not list the
  members it may be, up to `--fanout-cap` of them.
- **Every type of the tree that a Lean signature names is an edge** from that
  declaration, whether it is applied (`MLList m α`) or not (`Find.Index`). The
  types of fields and of constructor arguments are edges from the type they
  belong to. A type has no edge to itself.
- **Lean `private` and `protected` count.** A `private` declaration is reached
  from its own file only, a `protected` one not by its bare name, and the
  dead-code report knows their visibility.
- **Lean `macro`, `elab`, `syntax` and `notation` words are nodes**, reached by
  the declarations that use them.
- **Lean declarations found by attribute are not dead.** `@[simp]`, `@[ext]`,
  `@[norm_cast]`, `@[grind]` and the like, and every `instance`, are used by a
  tactic or by instance search with no name written.
- **The dead-code report no longer lists Terraform blocks that are used or
  applied.** Only a variable, local, data source or other block without an
  effect of its own can be unreferenced, and only when nothing reads it. On
  terraform-aws-vpc, 1,779 findings (at `--dead-code-confidence low`) are gone.
- **C and C++: a prototype no longer binds another file's `static` function.**
  With `int f(int);` in `a.c`, or in a header it includes, and
  `static int f(int)` in `b.c` as the only definition, a call in `a.c` had a
  `high` edge to it, which the linker never makes. The call now ends at the
  prototype. A `static inline` function of a header, a `static` prototype of
  the same file and a source file that another includes keep their edges, as
  does a `static` body whose own file includes the prototype (it is `static`
  in some builds only).
- **C and C++: a function named at the top level of its file is not dead when
  the file defines it once per `#if` branch.** `ERL_NIF_INIT(m, f, on_load, …)`
  below two bodies of `on_load` left both, and what they call, reported as
  unused.
- **C++ members that hold a function hide a free function of the name.**
  `struct A { std::function<void()> hook; void run() { hook(); } };` had a
  `high` edge to a free `hook`. So did a function pointer, a member of a base,
  `this->hook()` and a body written outside the class.
- **Scala values hide a method further out.** A bare name that is a `val`, a
  `var`, a constructor parameter or an inherited value of the class no longer
  reaches an outer object's or an imported `def` at `high`. A value that
  implements a trait's `def` with no body leaves the call at that `def`, and a
  method of the class or a base with a parameter list is an overload that a
  call with fitting parentheses still reaches.
- **Dart and Swift: a call on a receiver reaches no top-level function.**
  `widget.onTap()` was a `medium` guess at a top-level `onTap`. A Dart import
  prefix (`p.onTap()`) still reaches the library's function.
- **Kotlin: `this.hook()` on a property reaches no top-level function.** An
  extension function is reached as before.
- **Objective-C++: a class before an unnamed namespace** no longer loses the
  namespace's functions; a call to one was read as a call of the caller
  itself, at `high`.

### Added

- **Verilog interfaces, programs, primitives and class constructors are
  callables**, as is a `pure virtual` prototype.
- **Terraform and other HCL references are edges.** `var.x`, `local.x`,
  `aws_vpc.main.id`, `data.aws_ami.x`, `module.vpc.id`, a `provider` alias and
  `depends_on` reach the block they name, also inside `for_each`, `dynamic`
  blocks, templates and heredocs. A name belongs to its own directory, so two
  root modules with the same names stay apart. When a module's `source` is a
  path in the tree, `module.m.id` also reaches its `output "id"`, and each
  argument reaches the `variable` it sets. Terragrunt, Packer, Docker Bake and
  `.tftest.hcl` references are read too. On terraform-aws-vpc the graph goes
  from 0 to 4,687 edges.
- **`.tofu` files are read**, and `.tofutest.hcl` files are test files.
- **Terraform `locals` entries are nodes** (`local::name`).

### Performance

Release comparison against v0.22.13 (`scripts/compare-release.py`, all 500
corpus repos, one at a time, cgg on its default threads; 0.22.13's timings read
from the cache, only 0.23.0 timed): **941.4 s → 987.6 s (+4.9%), median
per-repo delta +6.3%**. That is a busier machine more than a slower cgg: the 448
repos whose edge counts do not change read 673.2 s → 699.2 s (+3.9%, median
+6.4%). Measured without that effect:

- 21 repos with unchanged edge counts, both release builds started together at
  `--jobs 1`: 118.1 s → 118.8 s of CPU time (+0.6%), median +0.1%.
- Instructions executed by development builds of both versions, counted with
  valgrind at `--jobs 1`: Batteries (Lean) −46.6%, picorv32 (Verilog) −3.7%,
  terraform-aws-vpc +8.2%, C, C++, Scala and other repos −0.4% to +0.6%.
- terraform-provider-aws, whose edges grow by 6.3%, takes 5% more CPU time.

52 repos change. Edges go from 14,954,374 to 14,996,409 (22 repos have fewer,
30 more), callables from 5,967,080 to 5,969,489, unresolved calls from
6,464,732 to 6,466,314 and dead-code findings from 1,480,430 to 1,470,444.
Ten repos have more findings, most of them in squeezelite-esp32 (+870): more
C++ entry points are known there, which takes root coverage from 24% to 28%,
and from 25% on cgg reports what no entry point reaches.

### Compatibility

- **Default graphs change in Verilog and SystemVerilog**, and in VHDL trees
  with components written in Verilog. Package functions and class methods are
  named with their container (`p.f`, `p.c.m`, formerly `f` and `m`), and
  functions in a named generate block with the block (`top.g.f`), so their
  node ids change. `--dead-code` reports unused Verilog tasks it hid before.
- Default graphs of HCL and Lean change: many new edges and nodes. A nested
  Terraform block (`dynamic`, `provisioner`, `backend`) is no longer a node;
  what it reads or runs belongs to the resource around it.
- A Lean declaration written `_root_.A.f`, or with subscripts (`f₁`), now has
  that name (`A.f`, `f₁`) and so another id.
- Some C and C++ prototypes that were merged into another file's `static`
  function are callables of their own now, and some repeated prototypes of one
  function are one callable, so callable and edge counts move in repositories
  with neither a lost nor a new call.
- Lean and Verilog files are now read without the grammar's syntax tree, and
  cgg skips one as `too-deep` when its blocks, brackets, `` `ifdef ``s or local
  names nest past 4,000 levels, or a Lean file has more than 256 namespaces and
  `open`s in force. The corpus has no such file; the most any holds is under
  200 local names and 30 `open`s.
- Dart and Swift files with syntax errors keep the old receiver guess: a
  function there may be a method whose type the parser lost.

## [0.22.13] - 2026-12-27

Bug fixes for code that spans libraries and languages, several of them reported
on a Rust host that loads C++ backends by name. A C or C++ call reaches the
definition its file can see and not another library's of the same name;
functions declared or looked up in one language and defined in C or C++ are
tied to their definitions; and a field that holds a function is no longer
taken for a function of its name in C#, Dart, Swift and Groovy. **Default
graphs change in these languages**, and in Rust, Go and Python trees that call
C (see Compatibility).

### Fixed

- **A C, C++, CUDA or HIP call no longer reaches a definition only another
  source file can use.** A `static` function, a member of an unnamed namespace
  and a member of a class written in a `.c`, `.cpp`, `.cu`, `.hip`, `.m` or
  `.mm` file that no file includes are no longer guessed at by name from other
  files. Still reached: a member that a base of its class declares, or whose
  base is outside the tree; anything, from a template in a header; and a
  `static` function through a struct field of its name (`ops->close(f)`), in
  C++ only one that its own file stores (`{ .close = close }`); and, as before,
  a `static` function whose prototype the caller's file declares or includes.
- **Of several copies of a C++ class or function, a call reaches the one its
  file includes.** One `struct dev` per backend, or a header kept in several
  directories, gave a `medium` edge to every copy; the edge is now one, and
  `high` where the includes are certain and no other class has the name. A file
  that includes no copy keeps the guess at all of them.
- **A C or C++ source file that another file includes sees that file's
  functions.** In an `impl.c` that `one.c` includes, or a file of a unity
  build, a call to a function defined around the `#include`, `static` or not,
  now has its edge: `high` with one including file, `medium` to each with
  several.
- **A C++ template parameter is no longer the class of its name.** With
  `struct T` in the tree, `template <class T> void call(T& t) { t.run(); }`
  bound `T::run` at `high`; it is now a guess by name.
- **C++ classes named in lower case are typed in two more places**:
  through an alias (`using Dev = dev;`) and in `buf<int> b(q, n);`, which reads
  as a function declaration.
- **`extern "C++" template <…>` no longer loses the function or class.**
- **A C++ member with bodies in two directories** (`loop.cc`,
  `darwin/loop.cc`) binds both at `medium` when called by its path from
  elsewhere; it had no edge.
- **A `static` C function no longer makes a header's prototype of its name
  ambiguous**: the call binds the one external body, now at `high`.
- **A symbol Rust looks up by name in a loaded library reaches its C or C++
  definition.** `lib.get(b"f")` on a `libloading` or `dlopen` `Library`,
  `dlsym(h, c"f".as_ptr())` and `GetProcAddress` give a `medium` edge (`ffi`,
  `dynamic-symbol`) from the function holding the literal to every definition
  of `f` with C linkage, so to one per library: C functions that are not
  `static`, C++ ones under `extern "C"` (written there, through a macro that
  stands for it, or on a prototype of the name), and Rust `#[no_mangle]` and
  `#[export_name]` ones. A prototype takes no edge. The name is followed
  through a function, closure or `macro_rules!` without repetition of the same
  file. A `.get(…)` on a value not known to be such a library gives no edge.
  A name reaches 16 definitions, or `--fanout-cap` when that is larger; past it
  no edge is drawn and the site is listed as unresolved. `--fanout-cap 0` draws
  none.
- **A function declared in Rust or .NET and defined in C or C++ is tied to its
  definition.** An item of a Rust `extern "C"` block (`unsafe extern`,
  `extern "system"` and `#[link_name]` included) and a C# `[DllImport]` or
  `[LibraryImport]` stub (its `EntryPoint`, if given) now have an edge to the
  C-linkage definition, or to the Rust `#[no_mangle]` one. Before, the call
  stopped at the declaration, though the README said otherwise. The Rust edge
  is `high` when the run holds one definition, the parameter counts agree, and
  the library of a `#[link(name)]`, if any, is on the definition's path;
  otherwise, for .NET, and where production code finds only a test file's mock,
  it is `medium`. Blocks under `#[wasm_bindgen]` or
  another attribute macro are not read.
- **cgo, `ctypes`, cffi, `dlsym` and `GetProcAddress` calls reach C.** `C.f()`
  in a Go file that imports `"C"` (`high` under the rule above, unless the
  comment above the import defines `f`); `lib.f()` and `getattr(lib, "f")` on a
  Python value a `ctypes` or `ffi.dlopen` call of the same file made; `dlsym`
  and `GetProcAddress` with a literal in C, C++, Objective-C and Swift, and the
  calls through the pointer they return; .NET `NativeLibrary.GetExport`; Go
  `purego`; koffi's `lib.func("int f(int)")`. All but cgo are `medium`.
- **A C library name binds nothing by accident.** `malloc`, `open` or any other
  name glibc exports reaches a function of the tree only when the library named
  is on that function's path. A system library (`kernel32`, `libc`) reaches
  none. Applies to Rust lookups too.
- **`--dead-code` no longer reports a C function used only this way**, its
  prototype included, unless its only users are themselves dead.
- **A variable read at module level is no longer an unresolved call.** A name
  read outside every function that no callable of the run has (Python
  `n = len(argv)`) was listed as `value-ref-no-enclosing` and
  counted. Dead-code findings are unchanged.
- **A field that holds a function is what a bare call runs (C#, Dart, Swift,
  Groovy).** `hook()` in a class whose own field or property `hook` holds a
  function was bound, mostly at `high`, to an unrelated function or method
  `hook` declared further out or imported. It now has no edge, and the audit
  says `shadowed-by-local`. `this.hook()` and `self.hook()` are read the same
  way. What counts as nearer is each language's own rule:
  - C#: delegate fields, properties, events and primary constructor
    parameters, inherited ones and those of an enclosing class included. A
    member whose type is no delegate is passed over, as the compiler does. A
    type cgg cannot place leaves the call as it was.
  - Dart: the fields the class, mixin, enum or extension itself declares. A
    function of the library or of an import still comes before a field the
    class only inherits.
  - Swift: any property of the type, its supertypes or their extensions,
    unless a method of the name is there too.
  - Groovy: a property, after the methods of the class and its bases and after
    a static import. A call inside a closure keeps its `medium` guesses.
- **A Kotlin built-in type is no class of another package.** `Result<Int>`,
  `Pair`, `List`, `Regex` and the other default imports, written in a file
  that neither imports the tree's class of that name nor is in its package,
  bound that class's members at `high`. An import, a star import, the file's
  own package and an enclosing class still give the tree's class.

### Added

- **A note when a Rust crate's `Cargo.toml` is not read.** `cgg src` in a tree
  that is no git repository names functions `crate::…`; stderr now names the
  directory to scan for the crate's name. Not printed under `-q`.
- **A note when `--filter` or the `--exclude-*` flags leave no callable**, also
  with `--from-graph` and under `-q`. The exit status stays 0.

### Performance

Release comparison against v0.22.12 (`scripts/compare-release.py`, all 500
corpus repos, one at a time, cgg on its default threads; 0.22.12's timings read
from the cache, only 0.22.13 timed): **747.4 s → 941.4 s (+25.9%), median
per-repo delta +16.9%**. That is a busier machine, not a slower cgg: the 458
repos whose edge counts do not change read 596.3 s → 755.4 s (+26.7%). Two
measurements that do not depend on when each version ran:

- 39 repos with unchanged edge counts, both release builds started together at
  `--jobs 1`: 238.0 s → 234.1 s of CPU time (−1.6%), median −1.4%.
- Instructions executed by development builds of both versions, counted with
  valgrind at `--jobs 1`:

| Repositories | Change per repository |
| --- | --- |
| C, C++, CUDA: FujiNet, cuda-samples, Redis, squeezelite-esp32, spdlog | +8.5%, +4.7%, +4.1%, +3.9%, +3.4% |
| 10 of other languages or that looked slower in the timings above | −0.6% to +2.4% |

FujiNet holds SQLite in one 9 MB file that mentions `dlsym`, which is now read
for the names it looks up. That reading was quadratic in the length of a
function, and under `--externals` it was so in earlier releases too; the file
now takes 1.2 s of it, where it took 14 s.

42 repos change. Edges go from 14,966,053 to 14,954,374 (26 repos have fewer,
16 more), unresolved calls from 6,566,061 to 6,464,732 and dead-code findings
from 1,481,809 to 1,480,430; the 5,967,080 callables are the same.

### Compatibility

- C-family graphs lose guessed edges, and some `medium` edges become `high`.
  Of 26 C-family repositories, most change by under 1%; one that holds two
  copies of a header-only library loses 16%. No node id changes.
- The default graph gains `ffi` edges of the families `c-abi`, `pinvoke`, `cgo`
  and `dynamic-symbol`, only in runs that hold both the use and a definition.
  `unresolved` and `metrics.unresolved_calls` get smaller in most languages with
  module-level code, Python most (`py-dash` 5,085 to 4,665).
  Under `--externals` a cgo call of a function of the tree is no longer a
  `native` exit. No node id changes.
- The default graph loses the wrong edges above and gains none. Over 69 corpus
  repositories of the five languages, 5 lost edges: 50 in all, 34 of them
  `high`, 33 of those in one Orchard file.

## [0.22.12] - 2026-12-26

Bug fixes for Fortran, VHDL and Apex, the twelfth of the patch releases that
take one group of languages at a time. Calls in these languages are now
settled by what the language can see and by declared types: Fortran names go
through scopes, `use` lists and generic interfaces, and VHDL and Apex
overloads are told apart by the types of their arguments. **Default graphs
change in these languages, and so do some node ids** (see Compatibility).

### Fixed

- **Fortran names are looked up by scope.** A call goes to what its own
  scope, the scopes around it and their `use`d modules declare, with `only:`
  lists, renames (`a => b`), re-exports and private names read. A renamed
  import that another module passes on had no edge, a name private to one
  module could bind it, and a call of an internal procedure could reach
  another procedure's at `high`. A subroutine's call of an external procedure
  in another file (`call work()`, `external`) had no edge.
- **Fortran type-bound calls have edges.** `call x%m()` and `x%f(1)` go
  through the declared type of `x`, `extends`, overriding bindings,
  `pass`/`nopass` and `select type`. A `deferred` binding reaches the types
  that implement it, at `medium`.
- **Fortran generic names, constructors and defined operators have edges.**
  The specific procedure is chosen by the number, keywords, types and ranks
  of the arguments: `high` when one is left, `medium` for each when several
  are. Kinds (`real(4)`, `real(8)`) are not compared. The type of an
  expression (`n * 1.0`, `(n)`, `c(1:2)`) and of common intrinsics
  (`real(k)`, `sum(z)`, `trim(c)`) is read too.
- **A Fortran array of a module is not a call**, whether imported with `use`
  or declared in the module itself, nor is a substring `s(1:3)` or an element
  of a function's own array result.
- **A Fortran interface body yields to the procedure it describes**, in the
  file, in another file or in a submodule. The two were two candidates.
- **Fortran `module procedure` bodies and `entry` names.** The first were no
  callables; a call of the second reaches the procedure that holds it, in a
  module or an external one.
- **`--dead-code` for Fortran** no longer reports `final` procedures, those
  bound to a type or named in a generic interface, those used as values
  (`call apply(f)`, `p => f`), and interface bodies.
- **VHDL overloads are chosen by argument type.** Literals, signals,
  variables, constants, parameters, record fields, array elements and slices,
  attributes, conversions, qualified expressions and function results have
  the types they are declared with, and an overload no argument of that type
  fits is ruled out. An argument whose type is not known rules out nothing:
  the set stays at `medium`. A name the standard packages declare too
  (`to_string`, `write`) binds no overload of the tree when none fits.
- **A VHDL context clause belongs to the design unit below it**, and to that
  unit's architectures or body in other files, not to the whole file: two
  entities in one file that use different packages each reach their own.
  Contexts that refer to other contexts are followed.
- **A VHDL function named like something of a standard package** (`width`,
  `left` and `side` of `std.textio`) is called where that package is not
  used. Where both packages are used the call is `medium`.
- **More VHDL names are followed**: an alias of a subprogram or of a package,
  an instance of a generic subprogram, and a method of an array element, a
  record field or an access value (`a(2).push(x)`, `r.q.push(x)`).
- **VHDL functions of one name in two blocks** are told apart, and a function
  only a package body declares is not seen outside it, also when the package
  declares no subprogram.
- **Apex calls are settled by declared types.** Overloads with one argument
  count are told apart by the types of the arguments; where an argument's
  type is not known, those it leaves are all `medium`. Classes, methods and
  variables are compared ignoring case, also where two declarations spell a
  name differently (`getId`, `getID`) or a parameter's type is not written as
  its class is (`void m(util u)`). A receiver is typed through fields, call
  results, casts, list and map elements and SOQL.
- **An Apex call on a platform value no longer reaches a method of the
  tree.** `Contact.SObjectType.getDescribe()`, `names.size()` or
  `System.assertEquals(…)` bound every in-tree method of the name at
  `medium`. A call through a platform interface that the tree implements
  (`Callable c; c.call(…)`), or through an interface of the tree that extends
  one (`interface Cb extends Callable`), reaches the implementers' methods, at
  `medium`.
- **Apex `testMethod` marks a test**, as `@IsTest` does.
- **An Aura `helper.load()` reaches its own bundle's helper**, or the helper
  of the component the bundle extends. So does `this.load()` in the helper
  itself, and a call on a local that is only ever given that `this`
  (`var self = this;`). They bound any `load` of the tree, a Lightning Web
  Component's included; one that neither helper has now gives no edge.
- **`--dead-code` for Apex** follows interfaces and base classes named in
  lower case (`lib_ISend`), and does not report the methods that platform
  interfaces call (`Comparable.compareTo`, `HttpCalloutMock.respond`, …).

### Added

- **VHDL functions called without parentheses.** `s <= zero;`, `q.pop` and
  `work.pk.zero` are calls when the name is a function that needs no argument
  and no nearer declaration (port, signal, variable, parameter, loop
  parameter, enumeration literal, type) has the name. The function named in a
  subtype (`subtype r is resolved t`, `signal s : resolved t`) is called too.
- **VHDL `attribute foreign`.** A subprogram or architecture marked
  `"VHPIDIRECT symbol"`, `"VHPIDIRECT library symbol"` or `"symbol lib.so"`
  reaches the C function of that name at `medium` (`via` `vhdl-foreign`), so
  C code only a VHDL simulation calls no longer reads as dead.
- **Apex accessors and initializers are callables.** A property accessor with
  a body is `A.size.get` or `A.size.set`; the calls of field initializers
  belong to `A.<clinit>` (static) and `A.<instance-init>`. They had no caller
  before. A Visualforce `{!size}` enters the property's `get`, and its `set`
  where an input writes it. Reading a property in Apex gives no edge.

### Performance

Release comparison against v0.22.11 (`scripts/compare-release.py`, all 500
corpus repos, one at a time, cgg on its default threads; 0.22.11's timings read
from the cache, only 0.22.12 timed): **804.6 s → 747.5 s (−7.1%), median
per-repo delta −5.1%**. That is a less busy machine, not a faster cgg: the 489
repos whose results do not change read 784.5 s → 727.3 s (−7.3%). Two
measurements that do not depend on when each version ran:

- 53 repos with unchanged edge counts, both release builds started together at
  `--jobs 1`: 267.8 s → 269.2 s of CPU time (+0.5%), median +0.6%.
- Instructions executed by development builds of both versions, counted with
  `valgrind --tool=cachegrind` at `--jobs 1`:

| Repositories | Change per repository |
| --- | --- |
| Fortran: MOM6, fpm, stdlib, ABAQUS_PDALAC | +18.1%, +16.0%, +12.2%, +9.6% |
| VHDL: dvb_fpga, UVVM, NEORV32, Microwatt | +9.8%, +8.9%, +8.2%, +1.6% |
| Apex: apex-recipes, NPSP | +7.7%, +5.4% |
| 6 of other languages: gson, scrapy, scala-play, kong, geany, bat | −1.0% to +0.6% |
| 2 that looked slower in the timings above: KOReader, bewCloud | +0.6%, +0.2% |

MOM6 and fpm do more work because they get 2.0 and 1.6 times the edges.

11 repos change. Edges go from 14,965,292 to 14,966,053, callables from
5,966,000 to 5,967,080 and unresolved calls from 6,603,586 to 6,566,061. Four
repos have fewer edges: UVVM and dvb_fpga, where one edge to the overload
meant replaces one to each, and NPSP and apex-recipes, where calls on platform
values no longer reach the project's methods by name. Dead-code findings go
from 1,485,363 to 1,481,809.

### Compatibility

- The default graph changes for Fortran. app-mom6-esmf goes from 13,232 to
  26,866 edges, app-fpm-fortran from 3,191 to 5,244 and fortran-stdlib from
  1,229 to 1,965. The `high` edges lost are elements and substrings of a
  function's own result, and one call bound to another example project's
  subroutine.
- A submodule's procedures are named after the module also when the module is
  in another file (`stdlib_ansi::add`, before `add`), so their ids change.
- The default graph of VHDL trees changes. On UVVM, 41,138 edges become
  35,219, and `high` ones go from 12,637 to 32,309: one edge to the overload
  meant replaces edges to each of them, and calls whose overload set was over
  the fan-out cap now have one. No callable or node id changes. Overloads
  that were live only as one of several candidates may now be reported dead
  (108 on UVVM, where 580 others no longer are).
- The default graph changes for Apex, and for the JavaScript of Aura bundles.
  app-npsp-apex goes from 62,099 to 52,676 edges and from 20,421 to 21,459
  callables; apex-recipes from 1,702 to 1,472 edges. The edges lost are
  almost all by-name guesses on platform values. The id of an Apex
  `<clinit>` changes when a static field with an initializer stands before
  the class's first `static { … }` block; other ids are unchanged.

## [0.22.11] - 2026-12-26

Bug fixes for CMake, Nix and Starlark, the eleventh of the patch releases that
take one group of languages at a time. Nix files that are functions are
callables and `import`, `callPackage` and `imports` reach them, Starlark calls
follow loaded names and structs, and CMake calls follow nested includes and
commands named as arguments. **Default graphs change in these languages, and
so do some node ids** (see Compatibility).

### Fixed

- **CMake commands named as arguments are read.** `cmake_language(CALL f …)`,
  the same after `DEFER` options (`DIRECTORY`, `ID`, `ID_VAR`), and the
  commands in the literal text of `cmake_language(EVAL CODE …)` are calls.
  `variable_watch(V f)` and `cmake_language(SET_DEPENDENCY_PROVIDER f …)` name
  `f` as a value, so it is no longer reported dead. A name built from a
  variable (`CALL ${f}`) is still not followed.
- **A CMake file's includes are followed through the files they include.** A
  nested `include(Module)`, `include(${CMAKE_CURRENT_LIST_DIR}/x.cmake)`,
  `find_package()` or `add_subdirectory()` was not. Where several files of the
  tree could be the one included, the one in or above the including directory
  is taken, else the nearest copies, at `medium`; before, every copy was bound,
  or, past the fan-out cap, an arbitrary one. In CMake's own tree 881 calls go
  from `medium` to `high`.
- **A CMake command that several projects of a tree define** is bound, from a
  file that includes neither, to the one loaded together with that file. Four
  or more definitions gave no edge before, and two or three gave one to each.
- **A CMake command defined again in one file** is the later definition; the
  arms of an `if()` stay alternatives at `medium`. A call inside a function had
  an edge to every definition, also where the function defines its own. Inside
  a command that replaces `f`, `_f()` is the `f` it replaced.
- **A built-in CMake command that another project of the tree replaces**
  (`function(message)`) is counted as the built-in in files that do not include
  the replacement, not as unresolved: 11,926 sites in CMake's own tree.
- **`find_package()`, `include()` and `add_subdirectory()` reach a command that
  replaces them**, and `function("name")` defines `name`, without the quotes.
- **A Nix name is what its scope binds.** A plain set's attributes are not in
  scope of one another, only a `rec` set's and a `let`'s are; a parameter hides
  a set of its name (`my: my.f 1`); a `with` gives only names that nothing else
  binds. Each gave a wrong `high` edge before.
- **Nix calls are followed through attribute sets**: `x.f` where `x` is an
  imported file, `(import ./x.nix).f`, `a // b`, `inherit (x) f`,
  `(s.f or null) v`, `s."f"`, dotted attributes, partial applications
  (`inc = add 1`), `__functor` and the pipes `|>` and `<|`. `x.f` used to reach
  an `f` of every imported file.
- **More Nix functions are found**: those written in parentheses or after
  `let … in`, `with …;`, `assert …;` or `if`.
- **`lib.f`, `pkgs.x.f`, `config.lib.f` no longer match any function `f` of the
  tree**, only one in the set or file the path names last
  (`lib.hm.strings.quote`: `strings.nix`), at `medium`. `builtins.f` and an
  overlay's `prev.f` never reach the file's own `f`.
- **A Nix function used as a value** (`map f xs`, `inherit f;`,
  `apply = f;`) is no longer reported dead.
- **Starlark: a `load` brings only the names it lists.** Every function of
  the loaded file was visible, and an alias (`load("//p:f.bzl", h2 = "f")`)
  was lost. Each listed name is now known by its local name, and followed
  through a file that loads it and binds it again (`f = _f`).
- **Starlark: labels of the tree's own repository.** `@name//pkg:f.bzl` is a
  file of the tree when the `module(name = …, repo_name = …)` or
  `workspace(name = …)` above the loading file gives that name, and
  `--externals` no longer lists it as a library. When another repository of
  the tree has the name (an `examples/` workspace loading the rules around
  it), the edge is `medium`.
- **Starlark: a function nested in another function is called only from
  inside it.** A loaded or file-level function of the same name is the callee
  elsewhere.
- **Starlark: calls through structs, tables and results.** `paths.join()`
  reaches the function in `paths = struct(join = _join)`, from another file
  too; so do a function's result (`sets.make().insert()`), an entry of a dict
  or list (`HANDLERS[kind]()`, `medium`), a local holding a function,
  `Info(…)` with `provider(init = _init)`, and a member of a Kurtosis
  `import_module` file. These calls had no edge, or one to a function that
  shared the member's name.
- **Starlark: calls of built-in objects are not the tree's functions.**
  `native.register_toolchains()`, `ctx.actions.run()` and `items.append()`
  were matched by name to any function of the tree. A member of a value of
  unknown type now reaches only functions that a struct, a provider or a
  dict made with `dict(…)` or `.update(…)` holds under that name, at
  `medium`.

### Added

- **A Nix file that is a function is a callable.** A module
  (`{ config, lib, … }: { … }`), a package or an overlay had none, so its calls
  had no caller. It is named after the file (`vim.nix`), a `default.nix` with
  its directory (`git/default.nix`). `import ./m.nix` (applied or not, with any
  arguments, also through a directory's `default.nix`),
  `callPackage ./p.nix { }` and the paths in an `imports = [ … ]` or
  `modules = [ … ]` list are edges to it, at `high`. A path put together at run
  time (`./. + "/x.nix"`, `"${self}/x.nix"`) gives none. Dead-code reports
  never list these files, since a flake or a configuration outside the tree may
  load them.
- **The paths of a Nix `imports` or `modules` list are import records.**

### Performance

Release comparison against v0.22.10 (`scripts/compare-release.py`, all 500
corpus repos, one at a time, cgg on its default threads; 0.22.10's timings read
from the cache, only 0.22.11 timed): **912.1 s → 804.6 s (−11.8%), median
per-repo delta −10.0%**. That is the machine, not a faster cgg: other jobs
slowed it more during the 0.22.10 run, and the 469 repos whose results do not
change read 799.6 s → 699.9 s (−12.5%). Two measurements that do not depend on
when each version ran:

- 35 repos with unchanged edge counts, both release builds started together at
  `--jobs 1`: 231.6 s → 234.0 s of CPU time (+1.0%), median −0.1%.
- Instructions executed by development builds of both versions, counted with
  `valgrind --tool=cachegrind` at `--jobs 1`:

| Repositories | Change per repository |
| --- | --- |
| Nix: home-manager, lanzaboote | +19.7%, +1.3% |
| Starlark: bazel-skylib | +13.8% |
| CMake: CMake's own tree | −0.8% |
| 4 of other languages: gson, scrapy, kong, scala-play | +0.2% to +0.7% |
| 4 that looked slower in the timings above | −0.6% to +0.1% |

home-manager and bazel-skylib do more work because they get 2.9 and 5.3 times
the edges.

31 repos change. Edges go from 14,961,735 to 14,965,292, callables from
5,963,823 to 5,966,000 and unresolved calls from 6,615,206 to 6,603,586. One
repo loses edges: kythe, 3 fewer, where calls to Bazel's own
`native.register_toolchains` were bound to a function of the same name.
Dead-code findings go from 1,485,632 to 1,485,363.

### Compatibility

- The default graph of trees with CMake code changes as above. The audit now
  counts `include()`, `find_package()` and `add_subdirectory()` among the
  built-in calls. The id of a CMake command defined with a quoted name changes.
- Nix graphs gain the file callables and their edges: in 13 repositories
  with Nix files 1 to 28 callables each, and 2,062 in home-manager's tree, whose
  graph goes from 1,046 to 3,064 edges and takes about 20% more work to build.
- A Nix function with a quoted name is named without the quotes, so its id
  changes.
- In JSON a file callable has the attribute `nix-file`, and a function only a
  `let` holds has `nested-fn`.
- The default graph changes for trees with Starlark files. bazel-skylib goes
  from 279 to 1,480 edges, nearly all of them calls through its structs
  (`asserts.equals`, `paths.join`). Edges matched by name alone are gone.

## [0.22.10] - 2026-12-26

Bug fixes for Clojure, Zig and Solidity, the tenth of the patch releases that
take one group of languages at a time. Clojure calls written through threading
macros, `apply` and vars have edges and each test is a callable, Zig method
calls follow the type of what they are called on, and Solidity calls are
settled by declared types, overloads and inheritance. **Default graphs change
in these languages, and so do some node ids** (see Compatibility).

### Fixed

- **Clojure calls that do not head a list.** A bare step of a threading macro
  (`(-> x f)`; `->>`, `some->`, `some->>`, `cond->`, `cond->>`, `doto`), the
  function given to `apply`, `trampoline` or `condp`, and an operator that is
  itself an expression (`(#'f x)`, `((partial f 1) x)`, `((comp f g) x)`,
  `((requiring-resolve 'a.b/f) x)`) had no edge. They are calls now. A
  function only passed on (`(map f xs)`, `(-> f (apply xs))`) is still a use.
- **Clojure vars that hold a function.** `(def g (partial f 1))`,
  `(def g (comp f h))`, `(def g f)` where `f` is a function, and
  `(defmulti m f)` have an edge to `f`.
- **Clojure tests are callables.** `deftest` and `defspec` bodies belonged to
  no callable. Each test is now a node marked `test` that owns its calls, and
  the dead-code report counts it as a test root.
- **`:gen-class` functions reported dead.** The functions a generated class
  calls (`-main`, declared `:methods`, `:init` and the like, with the
  `:prefix` in use) are roots, from the `ns` form or a top-level
  `(gen-class …)`. A prefixed function the class does not declare is not.
- **What a Clojure name means in its namespace.** `:only`, `:exclude`,
  `:rename`, prefix lists (`[lib [core :as c]]`), `:require-macros`, and a
  quoted `(require '[…])`, `(use …)` or `(alias …)` outside `ns` are read.
  `:exclude`d names no longer get a `high` edge. A namespace split over files
  with `in-ns` is one namespace, and a file with several `ns` forms keeps
  their names apart.
- **Clojure and ClojureScript copies of one namespace.** A `.cljs` caller was
  bound to the `.clj` definition at `high`. The caller's file type now
  decides, and a definition under `#?(:clj …)` counts for that platform only;
  a `.cljc` caller reaches both copies at `medium`. Of a namespace that two
  projects declare, the nearest copy is linked at `medium`.
- **Clojure data read as calls.** Quoted lists, `case` constants and the
  member lists of `..` and `.` gave `high` edges, and a quoted `'(defn f …)`
  a callable. Code unquoted inside them is still read.
- **Clojure constructors.** `(Foo. x)`, `(new Foo x)`, `->Foo` and `map->Foo`
  reach the `defrecord` or `deftype`, in its namespace or through `:import`.
- **Clojure locals.** The name bound by `as->`, keywords in `{:keys [:a ::b]}`
  and Reagent's `with-let` bind; an `if-let` name does not reach the `else`.
- **Clojure `letfn` and `with-…` bodies.** A function used there only as a
  value is no longer reported dead.
- **Zig method calls follow fields, captures and results.** The receiver is
  read with the names in scope at the call: `self.inner.go()`, `s.opt.?.go()`,
  `s.items[0].go()`, `if (s.opt) |x| x.go()`, `for (s.items) |*x| x.go()`, a
  `switch` prong's `|x|`, `const x = s.opt orelse return;`,
  `(try make()).go()` and `var a: *A, const b: B = two();` reach the type's
  own function at `high`. They were a guess by name (`medium`), or had no
  edge.
- **Zig decl literals are calls of the expected type.** `const x: T = .init();`,
  `return .init();`, `.{ .field = .init() }` and `[_]T{ .init() }` reach
  `T.init`. **They were `high` calls of the file's own `init` when it had only
  one, whatever the type**, `std` types included. With no type written the
  file's `init` is `medium` now.
- **A Zig local of one block no longer types another's.** After
  `{ var x = A{}; … }`, a later block's `x` of unknown type was an `A`, at
  `high`.
- **A Zig function handed a type returns it.** After
  `const x = try gpa.create(App);`, or a function declared
  `fn make(comptime T: type) *T`, calls on the result reach `App`'s functions
  at `high`.
- **Zig modules are followed under the names `build.zig` gives them.** A
  constant holding `b.createModule(…)` or `b.addModule(…)` is read under each
  name `addImport("name", m)` or `.{ .name = "name", .module = m }` gives it,
  and a type reached through a module types fields, parameters and locals. A
  name one script gives to two files is no certain edge.
- **Calls inside Zig builtins are recorded.** `@intCast(size())` lost the call
  of `size`. `@call(.auto, f, .{})` is a call of `f`, and `@export(&f, …)`
  reads `f`. The operand of `@TypeOf` is still no call.
- **Zig calls on standard library values are external.** `self.mutex.lock()`
  of a `std.Thread.Mutex` bound the tree's own `lock` at `medium`.
- **A struct written inside a Zig function no longer hides the file's
  functions.** With `const S = struct { fn size() … };` in one function, every
  call of the file's own `size()` lost its edge, and `size()` of an imported
  name reached the struct's, at `high`.
- A bare Zig alias (`pub const run = start;`) reaches the function it names.
- **Zig's inline callbacks are not dead**: `struct { fn less(…) … }.less`
  reads the function that `struct` holds, also with `--reference-edges`, and
  never a same-named one of the file.
- **Zig functions the toolchain or `std` calls are not dead**: `build` of a
  `build.zig`, `export fn`, `panic` in the file that declares `main`, and a
  container's `pub` `format`, `formatNumber`, `jsonStringify`, `jsonParse` and
  `jsonParseFromValue` with the parameters `std` passes. No entry node is
  added for them. A `build`, `panic` or `format` anywhere else is reported as
  before.
- **Solidity: calls are settled by declared types.** The receiver of a call is
  typed from a parameter, local, state variable, struct field, array or mapping
  element, cast (`IERC20(x).transfer(…)`), `new`, or the result of another
  call. A local or parameter hides a state variable of its name, so `v.f()` on
  an `address v` no longer reaches a contract's `f`. A call through an
  interface reaches the interface's function.
- **Solidity: overloads.** Picked by argument count, by the names in
  `f({a: 1, b: 2})`, then by argument type. When the types leave several, each
  is `medium`.
- **Solidity: inheritance.** `super.f()` reaches the next contract in
  linearized order (`D is B, C` reaches `C.f`), and a bare or `this.` call the
  most derived function the contract has.
- **Solidity: `using … for` holds in its own contract** (before 0.7 in the
  contracts derived from it too), not in every contract of the file.
  `using {f, L.g} for T` and `global` are read.
- **Solidity: imports.** `{A as B}`, `* as M` and `"f" as M` are followed, and
  a remapped or root-relative path finds the file whose path ends alike.
- **Solidity: call options.** `x.f{value: v}(a)`, `new C{salt: s}(a)` and the
  older `x.f.value(v)(a)` are calls of `f` and of the constructor.
- **Solidity: a call after an operator.** `a == b.f()` and `n * L.g()` were
  read as calls on the whole operation and gave no edge, or a guess.
- **Solidity before 0.5.** A function named after its contract is its
  constructor, and a function with no visibility is public.
- **Solidity: base constructors run from the header** (`contract C is B(5)`)
  are called from the contract's constructor, when it writes one.
- **Solidity: calls that reached a same-named function by name.**
  `abi.decode`, `string.concat`, `bytes.concat` and an array's `push` and
  `pop` give no edge, nor does a call of a public state variable's getter,
  which has no function in the source.
- **Solidity: Foundry and Chainlink are recognised through a relative import**
  into `lib/` or `node_modules/` (`../lib/forge-std/src/Test.sol`), by the
  path after that directory.

### Added

- **Solidity: Yul functions.** A function defined in an `assembly` block is a
  callable (`C.f.dbl`), and calls of it in that block are edges.
- **Solidity: functions as values.** `apply(square)`, `cb = square` and
  `X.f.selector` are references, so `--dead-code` no longer lists those
  functions and `--reference-edges` draws them.

### Performance

Release comparison against v0.22.9 (`scripts/compare-release.py`, all 500
corpus repos, one at a time, cgg on its default threads; 0.22.9's timings read
from the cache, only 0.22.10 timed): **771.9 s → 912.1 s (+18.2%), median
per-repo delta +16.3%**. That is the machine, which ran several other heavy
jobs during this run: the 474 repos whose results do not change read 712.8 s →
837.9 s (+17.5%). Two measurements that do not depend on when each version ran:

- 47 repos with unchanged edge counts, both release builds started together at
  `--jobs 1`: 252.2 s → 253.9 s of CPU time (+0.7%), median +1.4%.
- Instructions executed by development builds of both versions, counted with
  `valgrind --tool=cachegrind` at `--jobs 1`:

| Repositories | Change per repository |
| --- | --- |
| Clojure: ring, lipas, riemann | +1.2%, +0.1%, −2.1% |
| Solidity: OpenZeppelin | +3.2% |
| Zig: zls, http.zig, TigerBeetle | +8.1%, +7.5%, +6.4% |
| 7 of other languages, 5 of them among the slowest-looking | −0.3% to +0.3% |

The two largest repositories of these languages, metabase and the Zig
compiler, take 3% to 4% less and 1% less to 3% more CPU time when both versions
run side by side.

Edges go from 14,839,053 to 14,961,735, callables from 5,942,423 to 5,963,823
and unresolved calls from 6,679,454 to 6,615,206. metabase alone gains 110,464
edges. The repos that lose edges (OpenZeppelin 2,329, TigerBeetle 170,
libxev 9, one httpz app 6) lose overloads that were not meant and guesses by
name. Dead-code findings go from 1,488,694 to 1,485,632.

### Compatibility

- Clojure graphs grow: 1.1 to 2.7 times the edges on the Clojure
  applications measured, and a node for each test. Calls inside a test start
  at the test, not at the function they were attributed to before, and a
  `letfn` function inside a test is named under it (`ns/test.f`), so its id
  changes.
- Calls from `.cljc` files to a function with a Clojure and a ClojureScript
  definition are `medium` with two targets, where they were `high` with one.
- **The default graph changes for Zig.** Many edges go from `medium` to
  `high`, guesses fanned out over same-named functions become one edge, and
  guesses for calls on `std` values are gone. Node ids do not change; a few
  functions written inside a builtin's arguments are new nodes. Other
  languages are not affected.
- The default Solidity graph changes. On three repositories: OpenZeppelin
  18,752 → 16,423 edges (mostly overload sets narrowed to the overload meant),
  with calls that have an edge up from 4,027 to 4,471 and `high` ones from
  2,413 to 4,352; a Chainlink-based app 3,917 → 4,003 edges, `high` calls 903
  → 1,505. Some calls in a file whose import path is wrong move from `high` to
  `medium`.
- The constructor of a pre-0.5 contract is named `C.constructor`, not `C.C`,
  so its node id changes. Yul functions are new nodes. Pre-0.5 functions with
  no visibility gain a `solidity-public` entry.

## [0.22.9] - 2026-12-26

Bug fixes for Perl, R and Julia, the ninth of the patch releases that take one
group of languages at a time. Perl files are read past the forms that made the
grammar drop the rest of them, R functions are found however they are defined,
Julia calls reach only the methods that can take them, and calls written
through pipes, operators and qualified names have edges in the languages that
have them. **Default graphs change in these languages, and so do some node
ids** (see Compatibility).

### Fixed

- **Perl subs after a parse error are no longer lost.** The grammar dropped
  the rest of a file after many ordinary forms: prototypes and attributes on
  a `sub`, signatures on an anonymous one, `try`/`catch ($e)`, hash keys like
  `{s}` or `y =>`, many regexes, heredocs, POD, `tr/\\/\//`,
  `use lib 'a', 'b'`, `$h->{cb}(1)`, `$x->@*`. On eight Perl repositories 65 of
  13,618 subs are now missing, where 1,734 were.
- **Perl qualified calls bind.** `&Foo::bar(1)` bound nothing, and
  `Foo::bar;`, `\&Foo::bar` and `goto &Foo::bar` were calls of `Foo`; all
  reach `Foo::bar`. `::f(1)` is `main::f`.
- **A Perl `package` ends with the block it is written in.** After
  `{ package Foo; … }` the file's own subs were named `Foo::…`, and calls
  among them reached `Foo`'s.
- **A Perl built-in is never a sub of the same name.** `open(…)`, `log 2` or
  `join …` in a package that defines such a sub bound it at `high`. Only
  `&open(1)`, `$self->open`, `K::open(1)` or an imported `open` reach it.
- **Perl method calls follow the object.** `$x->m` after `my $x = Pkg->new`,
  `Pkg->new->m`, `new Pkg(1)`, `'Pkg'->m`, `__PACKAGE__->m` and `$self->m`
  after `my $self = bless {}, $class` or `$class->SUPER::new` reach the
  package's method or the one it inherits; so does `$self->{f}->m` after
  `$self->{f} = Pkg->new`, at `medium`. `$self->next::method(…)`,
  `$self->Pkg::m(…)`, `push @ISA, 'Base'` and a sub written
  `sub Pkg::name` are read too.
- **A Perl call on another object is no longer a certain call of the own
  package.** `$self->m` in an anonymous sub that takes its own `$self`, and
  `$node->m` after `my $node = shift`, were `high`; they are `medium`.
- A Perl method the package only calls (a role's `requires`, an abstract
  method) reaches what its subclasses define, and one that only `AUTOLOAD`
  can answer reaches that, both at `medium`. A method of a class the tree
  does not declare (`Mojo::File->new`) no longer binds a same-named one.
- Perl calls inside `"@{[ f() ]}"`, `${\ f() }` and an `s///e` replacement
  have edges.
- A Perl `@EXPORT` list holding a variable (`qw(f $VERSION)`), a comment or an
  expression no longer makes calls of its functions unresolved.
- `--externals` no longer lists a Perl script's own `main::f` as a library
  called `main`.
- **R functions are found however they are defined.** Only `name <- function`
  was read. Now `"name" <-`, `` `name` <- `` (the name loses its quotes),
  `(function(x) …) -> name`, `assign("name", …)`, a function under an `if`, a
  function in a file-level list or environment (`handlers.on`), and the methods
  of R6, reference and `ggproto` classes (`Queue.push`), of `setGeneric`,
  `setMethod` and S7 `method()` (`area,Circle`) are callables too. An
  anonymous plumber or `server.R` function is `handler_at_<line>`.
- **R calls written without `f(…)` have edges**: `x %>% f`, `%<>%`, `%T>%`, a
  tree's own `%op%`, `f(x) <- v` (a call of `f<-`), `do.call(f, …)`,
  `do.call("f", …)` and `Recall()`. `x %$% f` names a column, and gives none.
- **An R call through `$` reaches a method, never a free function.**
  `x$is_discrete()` bound any function called `is_discrete`. `self`,
  `private`, `super`, `.self`, `callSuper()`, `ggproto_parent()`, `C$new()`, a
  local or field assigned `C$new()` once, and an object of the file lead to
  the member the class has or inherits. Any other receiver reaches the
  members of that name, at `medium`.
- **A bare R name is what the calling code sees.** A function inside another,
  or inside one `test_that()` block, is not called from outside it; of two
  definitions in one file the later one is; `g <- f` at the file's level makes
  `g()` a call of `f`.
- **An R generic reaches its methods.** `UseMethod("area")` and
  `standardGeneric("area")` have an edge to each method of the generic,
  in its own package or written for it in another, at `medium`, none over
  `--fanout-cap`; `NextMethod()` has one to the default method.
- **Far fewer live R functions are reported dead.** `--dead-code` counts as a
  use: a function passed as a value (`lapply(x, f)`, `partial(f)`, `tool(f)`),
  a method of a generic from outside the tree (`print.foo`), `.onLoad` and the
  other package hooks whatever the package imports, a member the class system
  calls, a roxygen `@export` and a plumber `#*`. `.First.lib`, which R no
  longer runs, is no longer a hook. ggplot2 goes from 208 findings to 24 and
  Spark's R package from 82 to 21.
- **Julia functions of an `include`d file carry their module's name.** With
  `include("x.jl")` in `module M`, `g` of `x.jl` is `M.g`, and a module of
  that file is `M.Y`. A file that different modules include keeps bare names.
- **Julia pipes, composition and broadcast are calls.** `x |> f`,
  `xs .|> f`, `f.(xs)`, `(f ∘ g)(x)`, `invoke(f, …)` and
  `Base.invokelatest(f, x)` have an edge to `f`. `map(f, xs)` still hands
  `f` on as a value.
- **Julia calls reach only the methods that can take them.** Methods are told
  apart by the number of positional arguments (defaults, varargs, splats and
  `do` blocks counted; keyword arguments choose no method) and by argument
  types that are certain: literals, `Val(401)`, `MIME"text/html"`, `T(…)`,
  and variables declared `x::T` or set once to `T(…)`. One method left is
  `high`; several stay `medium`.
- **Julia callable structs.** `(m::Model)(x) = …` is a callable named
  `(::Model)`, and `m(x)` reaches it where `m` is known to be a `Model`.
- **Julia constructors.** `T{X}(…)` and `T(…)` are told apart, `new(…)` is no
  call, and the constructor Julia writes for a type is taken into account only
  for a call that passes one argument per field.
- **Julia operators, macros and named closures are callables.**
  `Base.:(==)(a, b)` is `Base.==`, `a ⊗ b = …` is `⊗`, `macro m(x)` is `@m`
  with an edge from each use (`path"…"` for `@path_str`), and `h = x -> …`
  outside a function is `h`. Calls in a short-form method's default values
  are recorded too.
- **Julia `__init__` is an entry in every module**, not only in a file that
  imports a standard library; methods added to `Base` or another outside
  module by a bare name (`import Base: show`), operators and callable-struct
  methods are no longer reported dead.
- **Julia functions declared without a method** (`function f end`) are linked
  to the methods other modules add.
- A Julia script's `using Other: f` no longer binds `f()` to a same-named
  function of an unrelated file, and a call of `Base.f(x)` is `medium`, not
  `high`, when the tree only adds methods to it.

### Changed

- `--reference-edges` covers R.

### Performance

Release comparison against v0.22.8 (`scripts/compare-release.py`, all 500
corpus repos, one at a time, cgg on its default threads; 0.22.8's timings
read from the cache, only 0.22.9 timed): **843.3 s → 771.9 s (−8.5%), median
per-repo delta −5.6%**. Most of that is the machine, which ran other jobs
during both runs: the 474 repos whose counts do not change take 778.5 s →
715.5 s (−8.1%), and the 26 others 64.8 s → 56.4 s (−12.9%).

Instructions executed do not depend on the load, so development builds of both
versions were counted with `valgrind --tool=cachegrind` at `--jobs 1`:

| Repositories | Change per repository |
| --- | --- |
| Perl: irssi scripts, openQA, mojolicious, Ravada, db2samples | −18.7%, −5.5%, −3.5%, −1.5%, −0.8% |
| Julia: Flux, Genie, Pluto, Franklin | +9.2%, +6.9%, +4.1%, +0.2% |
| R: ggplot2, for 2.4 times the edges | +15.9% |
| 3 whose counts do not change | −1.0% to +0.0% |

Four repos read more than 10% and a second slower in the timed run. Three
(app-julialang-franklin, app-kapua-camel, app-lichess-riverpod) execute between
0.7% fewer and 0.2% more instructions; app-metabase-compojure takes 2.9%
more CPU time when both versions run side by side.

The timed run came before one fix in this release (`tr/\\/\//` in Perl), which
changes four of the repos; the counts here include it, but not the timings and
the dead-code total. Edges go from 14,831,253 to 14,839,053, callables from
5,938,499 to 5,942,423 and unresolved calls from 6,682,260 to 6,679,454. The
repos that lose edges (Genie 283, Ravada 228, AlphaPEM 144, Pluto 114) lose
wrong guesses by name. Dead-code findings go from 1,489,248 to 1,488,694.

### Compatibility

- Perl graphs change: more callables and edges (scripts.irssi.org: 6,632 to
  8,767 edges; openQA: 2,970 to 3,841), and wrong by-name `medium` edges go
  (Ravada: 4,666 to 3,026). A sub written `sub Pkg::name` in another package
  is named `Pkg::name`.
- Default graphs of R trees change. A function whose name was quoted or in
  backticks has a new name and node id; the other ids stay. Methods are new
  nodes, and calls in a method start at it. An anonymous function in an
  argument (`fun %||% function(df) …`) is no longer a node of the name beside
  it; its calls start at the function around it. ggplot2 goes from 1,093
  callables and 1,898 edges to 1,776 and 4,554, and Spark's R package gains
  1,864 edges.
- Julia graphs change: node ids and names of functions in `include`d files,
  inner constructors (`Q{T}` is now `Q`) and operators. On six Julia
  repositories `high` edges rise and wrong `medium` ones go (Genie.jl: 605 to
  821 `high`, 1,285 to 786 `medium`).

## [0.22.8] - 2026-12-25

Bug fixes for Haskell, F# and OCaml, the eighth of the patch releases that
take one group of languages at a time. A name in these languages now means what
the module has in scope, calls written with pipes and other operators have
edges, a Haskell function's equations are one callable, and OCaml calls through
a functor's parameter reach the modules handed in. **Default graphs change in
these languages, and so do some node ids** (see Compatibility).

### Fixed

- **The equations of a Haskell function are one callable.** `f 0 = a 0` and
  `f n = b n` were two nodes and a caller was linked to the first only, so
  what the second called looked unreached. They are now one callable that
  spans them and makes the calls of each; comments, pragmas and CPP lines may
  stand between. The methods of two instances stay apart, as do two
  equations' own `where go`. A function defined infix (``x `op` y = …``) is a
  callable too.
- **Haskell calls written without an argument beside the name have edges.**
  `f $ x`, `f . g`, `x & f`, `act >>= f`, `a >> b`, ``x `f` y``, a `do`
  statement (`setup`), `x <- readIt`, `main = run` and the branches of an
  `if` or `case` in those places are calls. A name passed as an argument
  stays a value.
- **A Haskell name is what its module has in scope.** Import lists, `hiding`,
  `qualified`, `as`, export lists and re-exported modules are followed, so a
  call through a re-export is `high`, and a call of an outside library's
  `lookup`, `show` or `strong` no longer binds an in-tree function that
  happens to share the name. Where several files declare one module, the
  nearest is read, at `medium` if another copy has its own function of that
  name.
- **A Haskell class method call reaches every instance.** It binds the body
  of each instance and the default at `medium`, and none over `--fanout-cap`;
  before, it bound one of them.
- **Calls inside Haskell template quasi-quotes have edges**: the `{f x}` of
  IHP's `[hsx|…|]`, the `${x}` of `typedSql`, and the `#{…}`, `^{…}` and
  `@{…}` of Yesod's `hamlet`, `whamlet`, `cassius`, `lucius` and `julius`.
- **Far fewer live Haskell functions are reported dead.** `--dead-code` counts
  as a use: reading an argument-less binding (`limit`, `routes`), filling a
  record from the bindings around it (`C {..}`, `C { run }`), a Template
  Haskell name (`'getX`), a `foreign export`, and a call of a class method
  with more instances than the fan-out cap. An instance of a class declared
  outside the tree (`Show`, `ToJSON`) is a root. Over ten repositories the
  Haskell findings went from 27,238 to 2,659.
- **F# pipes are calls.** `x |> f`, `(a, b) ||> f`, `|||>`, `f <| x`, `<||` and
  `<|||` had no edge to `f`.
- **An F# `open` brings in its module and no other.** A bare call binds the
  function of the module opened last before it, `[<AutoOpen>]` modules opened
  with what holds them; an `open` in a nested module ends with it. When every
  function of the name is in a module not opened there, the call has no edge
  instead of a guess. A value of the same name (`let f = List.head []`) hides
  the opened function, and `let f = M.f` leads to `M.f`.
- **An F# module two projects each declare is the caller's own.** `open Common`
  then `go 1` was linked to every project's `Common.go`; it is now the copy
  nearest the caller, at `medium`. With no nearer copy all stay candidates.
- **F# module abbreviations with a dotted target** (`module U = A.B.C`, then
  `U.f`) are followed.
- **An F# file that does not parse keeps its modules.** Its `module X.Y` header
  and nested modules hold the declarations after the error, and a `let` ends
  where the next declaration starts, so calls below it are no longer credited
  to it.
- **An F# `let` without `rec` does not call itself.** `let f x = f x` calls the
  `f` before it, or an opened one; it was a self-call at `high`.
- **F# members carry their type for every kind of type**: records, unions,
  enums, interfaces, generic types and `type T with …`. A member an extension
  adds to a type of another file is linked at `medium` when called through the
  type.
- **`let f = fun …` and `let f = function …` are F# functions**, and an
  `abstract M : a -> b` slot is a declaration that `--dynamic-dispatch` and
  `--dead-code` link to its implementations.
- **`x.f()` through an F# value never reaches a `let` function `f`.**
- **F# type attributes belong to the type**, not to its primary constructor.
- **F# `[<EntryPoint>]` functions of any name have an entry**, and so do xUnit,
  FsCheck (`[<Property>]`) and MSTest tests written in F#; FsCheck properties
  were reported dead.
- **An F# function passed as a named argument (`run(onMatch = f)`) or assigned
  (`x.OnClick <- f`) is no longer reported dead.**
- **OCaml calls written with `|>` and `@@` have edges.** `x |> f`,
  `x |> M.f`, `x |> f 1` and `f @@ x` are calls of `f`. They were recorded as
  function values, which the default graph leaves out.
- **OCaml calls through a functor's parameter have edges.** In the body of
  `Make (X : S)`, `X.g ()` reaches the `g` of the modules `Make` is applied
  to, and so does a bare `g` after `open X` or `include X`. The edge is
  `high` when the tree shows that nothing else can be handed in: one
  application, of a functor that is local, in a `dune` executable or left
  out of its `.mli`. Otherwise it is `medium`, one edge per module, and none
  over `--fanout-cap`. What an application gives (`module M = Make (A)`)
  reads its own argument, not those of other applications.
- **OCaml calls through a first-class module have edges** when the module is
  written out: `(val (module A) : S)`, an `if` or `match` between such
  modules, and a parameter `(module M : S)` that a call in the tree fills
  with `(module A)`. A module that comes from a variable, a record field or a
  function's result still gives none.
- **Calls inside `let%test`, `let%test_unit` and `let%expect_test` belong to
  a test.** Each is now a callable named by its line (`test_at_12`,
  `test_unit_at_20`, `expect_test_at_30`). A test with a name string was not
  in the graph at all, and one written `let%test _` was a node called `_`, so
  the functions they call were reported dead.
- **A bare OCaml name past `open X` of a parameter no longer binds a function
  that is out of scope.** In `module Make (X : S) = struct open X … helper n
  end`, `helper` was linked at `high` to the `helper` of another module of the
  file that was never opened.
- **Far fewer live OCaml bindings are reported dead.** `--dead-code` counts
  reading a value (`let routes = […]`, `let limit = 3`, a punned `~label` or
  `{ field }`) as a use, treats what a module runs when it is loaded
  (`let _ = start ()`, `let server = make ()`) as live, and does the same for
  the functions of a module handed to an outside functor
  (`Map.Make (Key)`). In six repositories the findings fell from 14,613 to
  3,300. A value nothing reads is still reported.

### Performance

Release comparison against v0.22.7 (`scripts/compare-release.py`, all 500
corpus repos, one at a time, cgg on its default threads; 0.22.7's timings
read from the cache, only 0.22.8 timed): **795.7 s → 843.3 s (+6.0%), median
per-repo delta +4.8%**. The machine ran other jobs during both runs. The 27
repos whose counts change take 33.7 s → 35.5 s (+5.1%), and the 473 others
762.0 s → 807.8 s (+6.0%) for the same counts.

Instructions executed do not depend on the load, so development builds of both
versions were counted with `valgrind --tool=cachegrind` at `--jobs 1`:

| Repositories | 0.22.7 | 0.22.8 | Change |
| --- | ---: | ---: | ---: |
| 5 with Haskell | 147.3 G | 139.7 G | −5.1% |
| 4 with OCaml | 116.2 G | 118.7 G | +2.2% |
| 4 with F# | 148.0 G | 161.6 G | +9.2% |
| 8 whose counts do not change | 1771.9 G | 1774.3 G | +0.1% |

The most any of them pays is 14.3% (fsautocomplete). The 8 are among the 11
repos that read more than 10% and a second slower in the timed run
(app-openmeter-watermill, app-pygpt-llamaindex, app-rn-expensify,
app-snlquest-kivy, app-superset-fab, dart-flutter, erlang-otp and
groovy-gradle): none executes more than 2.0% more instructions. The
other three, ql-codeql, scala-spark and zig-zig, take 1.0–1.3% more CPU time
when both versions run side by side.

Edges go from 14,813,561 to 14,831,253: most F# and OCaml trees gain them, and
three repos lose more than 900 each (app-swate-saturn, haskell-pandoc and
app-hackage-hedgehog), nearly all guesses by name. Unresolved calls go from
6,670,790 to 6,682,260, since such calls are now listed there. Merged Haskell
equations take callables from 5,943,921 to 5,938,499, and dead-code findings
go from 1,526,286 to 1,489,248.

### Compatibility

- Default graphs of Haskell trees change. A function of several equations is
  one node instead of several and keeps the id its first equation had; the ids
  of the others are gone. Haskell trees have more `high` edges and fewer
  `medium` ones, and more entries in the unresolved list, since a name from an
  outside library is no longer guessed. A Haskell call no longer binds another
  file's function by its name alone.
- Default graphs of F# trees change. Members and declarations below a syntax
  error have longer qualified names, so their node ids change; `let f = fun …`
  functions and abstract slots are new nodes, and calls in the body of such a
  function now start at it instead of at the function around it. Over nine
  repositories F# `high` edges went from 47,861 to 61,173 and `medium` ones
  from 19,631 to 12,962.
- The default graph of OCaml code gains edges, most of them from `|>` and
  `@@`: in dune 43,268 became 49,328. The nodes named `_` for `let%test _`
  are replaced by `test_at_<line>` and the like, with new ids. Adding a line
  above such a test renames it. No other OCaml node changes its name or id.

## [0.22.7] - 2026-12-25

Bug fixes for Elixir, Lua and Erlang, the seventh of the patch releases that
take one group of languages at a time. Elixir names follow `import`, `alias`,
`use` and arity, Lua calls are followed through the modules, classes and
tables they are made on, and an Elixir or Erlang function is one callable
instead of one per clause. **Default graphs change in these languages, and so
do the node ids of functions with several clauses** (see Compatibility).

### Fixed

- **Elixir: names follow Elixir's scoping.** An `import` brings in only the
  functions its `only:`/`except:` allow, for the arity the call writes, and
  only from where it stands; `import A.{B, C}` is read. A private function
  binds only inside its module. `Enum.map` no longer binds an in-tree
  `App.Enum.map`, nor `String.downcase` a module's own `downcase`. Aliases of
  aliases, `require M, as: N`, `Elixir.M` and `@attr.f()` resolve.
- **Elixir: `use MyAppWeb, :live_view` is read through.** The `import`s,
  `alias`es, `use`s and `@behaviour`s that the named function quotes
  (`unquote(helpers())` and `use M, live: opts` included) apply to the using
  module, as does `ExUnit.CaseTemplate`'s `using do`. Functions a `use` writes
  into a module are reached through it, and by `super(…)`.
- **Elixir: `~H` and `~L` templates in `.ex` files** are read: `<.button>`,
  `<Layouts.app>` and `{expr}` link to what they call.
- **Elixir: more calls and references.** `defdelegate` calls its target,
  `x |> f` calls `f/1`, `apply(M, :f, [a])` calls `M.f/1`, and
  `default_opts()` is no longer taken for a definition. `{M, :f}`,
  `M, :f, [args]`, `plug :name` and `setup :name` are value references.
- **Elixir: `defimpl` functions** are named `<Protocol>.<For>` instead of
  mixing with the enclosing module's, and those of a protocol the tree does
  not declare are dead-code roots, as are an exception's `message/1`,
  `exception/1` and `blame/2`.
- **Elixir: the later clauses of a live function are no longer reported
  dead.** Clauses of one name and arity are one finding.
- **Elixir and Erlang: `f([])` and `f({})` take one argument.** They were read
  as `f/0`.
- **Elixir: Phoenix channel, socket and LiveView rows** need the module's own
  contract. A telemetry `handle_event/4` or a `join/2` elsewhere is no entry;
  a raw `Phoenix.Socket.Transport` enters by `connect` and `handle_in`.
- **`--externals`, Elixir:** a call through an alias a `use` brings in
  (`Repo.get`) is no longer listed as a library.
- **Lua: a bare name no longer binds a required module's member.** `print(x)`,
  `pcall(f)`, `error(e)` or `setup(f)` in a file that `require`s a module with
  a function of that name had a `high` edge to it. A name no scope and no
  global of the tree has now has no edge (164 such calls in lua-neovim,
  lua-kong, koreader and oil.nvim).
- **Lua: calls are followed through the tables they are made on.** A local, a
  global, a field and `self` are read as the table or function they hold:
  `require("m").f()`, `m.sub.f()` through a module that hands others on,
  `local f = M.f; f()`, `M.f = impl`, `return build`, `self:other()` where two
  tables of the file have the method, `Class.new():run()`, and methods
  inherited through `setmetatable(T, { __index = Base })`. These calls had no
  edge, or `medium` ones to every function of the name. Over eleven
  repositories 12,208 `high` edges are new, 4,235 go from `medium` to `high`,
  and 8,661 `medium` ones, mostly to namesakes, go.
- **Lua: `pcall(require, "m")`** and `xpcall(require, handler, "m")` load the
  module, in `local ok, m = …` too.
- **Lua: functions of other blocks and tables.** A `local function` inside a
  `do` block or another function is no longer called from outside it, and
  `M.setup()` on a local `M = {}` with no `setup` no longer binds another
  file's `M.setup`.
- **Lua: a member another file replaces** (`T.f = function … end` over an
  existing `T.f`) binds both functions at `medium`, not one at `high`, and
  `local old = T.f` in the replacement calls the original.
- **Lua: a member written onto a module from outside the tree**
  (`local s = require("socket"); s.connect = function … end`) is that function
  in the file that writes it, and for a caller that `require`s that file to
  get the module; from any other file it is a `medium` guess. The module's
  own members no longer bind namesakes in the tree.
- **Erlang: a function is one callable.** Each clause of a function was a
  callable of its own; only the first was linked to its callers, so the
  calls of the others hung off nodes nothing reached, and those clauses
  were reported dead. Adjacent clauses of one name and arity are now one
  callable whose calls are those of every clause.
- **Erlang: wrong arities.** A comment between two arguments counted as an
  argument, so a call could bind a function of another arity, or nothing.
- **Erlang: a bare call binds only what the file can see.** In a file with
  an `-import`, `round(X)` or `map_get(K, M)` could bind a function of that
  name in the imported module or anywhere in the tree. A bare call is now a
  function of the file, one its `-import` lists name at the call's arity
  (`high`, and the nearest copy when the module exists twice), a function of
  an included header, or a built-in. Only an `-import` whose list holds a
  macro can still lend a name it does not list, at `medium`.
- **Erlang: header functions by arity.** `h(X)` could bind `h/2` of an
  included `.hrl` at `high`; the call's arity now picks the function, and a
  header the file does not include is no candidate.
- **Erlang: quoted names.** `'f'(X)` and `f(X)` are one function, and a call
  into a quoted module (`'my.mod':f(X)`) binds.
- **Erlang: calls by module, function and arguments.** `apply(m, f, [X])`,
  `spawn(m, f, [X])`, `spawn_link`, `rpc:call(Node, m, f, [X])` and the like
  are calls of `m:f` of that arity. They had no edge.
- **Erlang: calls made by a macro.** A use of a macro the same file defines
  makes the calls its `-define` holds (`medium` when a definition in another
  `-ifdef` branch does not make them). Macros of included headers are not
  read.
- **Erlang dead code: functions a behaviour calls.** The callbacks of a
  behaviour declared in the tree (`-callback`, `behaviour_info/1`), the
  optional callbacks of the OTP behaviours (`stop/1` of an `application`,
  `callback_mode/0`, `format_status`), the state functions named by
  `{next_state, State, …}`, the test cases in the literal lists of a Common
  Test suite's `all/0` and `groups/0`, a suite's `group/1`, and an exported
  function handed over as `?MODULE, f` are no longer reported unused.

### Changed

- **Elixir: the adjacent clauses of a function are one node** spanning them
  all. A clause whose first parameter is a literal string
  (`handle_event("save", …)`) keeps its own, since a template's event names
  it.

### Added

- **Lua: functions under string keys, in nested tables and in returned table
  literals are callables**: `["/x"] = function`, `M["get"] = function`,
  `return { run = function … end }` (`<file>.run`), at file level. Only a call
  through their table reaches them, and dead code reports them at `low`.

### Performance

Release comparison against v0.22.6 (`scripts/compare-release.py`, all 500
corpus repos, one at a time, cgg on its default threads; 0.22.6's timings
read from the cache, only 0.22.7 timed): **776.4 s → 795.7 s (+2.5%), median
per-repo delta +0.6%**. Other builds shared the machine during both runs. The
20 repos whose graph changes take 28.2 s → 28.3 s; the rest of the difference
is in repos whose graph does not change.

Instructions executed do not depend on the load, so development builds of both
versions were counted with `valgrind --tool=cachegrind` at `--jobs 1`:

| Repositories | 0.22.6 | 0.22.7 | Change |
| --- | ---: | ---: | ---: |
| 4 Lua projects | 76.0 G | 88.0 G | +15.8% |
| 3 Elixir projects | 66.7 G | 73.6 G | +10.3% |
| 2 Erlang projects | 13.2 G | 12.9 G | −2.2% |
| 8 whose graph does not change | 1332.6 G | 1310.4 G | −1.7% |

The most any of them pays is 19.6% (koreader, 4.0 s → 4.8 s of CPU time). The
8 include the five repos that read more than 10% and a second slower
(app-keepassxc-qttest, app-kori-ktorclient, app-metabase-compojure,
app-ocamlorg-dream and dart-flutter): each executes fewer instructions than
before.

Edges go from 14,774,322 to 14,813,561 and unresolved calls from 6,698,402 to
6,670,790. 11 repos gain edges, erlang-otp 29,797 of them, and five lose some,
213 between them. Merged clauses take callables from 6,043,729 to 5,943,921,
and dead-code findings go from 1,581,474 to 1,526,286.

### Compatibility

- Default Elixir graphs change: 5–23% fewer nodes on five Phoenix codebases,
  up to a third more edges, and different node ids for functions with several
  clauses. `defimpl` functions have new qualified names.
- The default Lua graph changes as above. No callable is renamed or removed.
  Lua files take about 10–20% more instructions at one thread, under 1 s on
  each repository measured.
- Erlang graphs change: one node per function in place of one per clause, so
  fewer nodes, more edges, and new node ids for functions whose signature
  held a comment. A node's signature is the head of its first clause.
- With clauses merged, more of an Erlang tree is reached from its entry
  points, so the dead-code report can now include the findings reachable
  only from dead code, which it withheld on many Erlang trees before. The
  total is much lower.

## [0.22.6] - 2026-12-25

Bug fixes for Bash, SQL and Groovy, the sixth of the patch releases that take
one group of languages at a time, and for wrong `high` edges in Kotlin. Bash
follows what a script loads, SQL functions used as tables are calls, a Groovy
bare call is read in its class, and Kotlin superclass constructor calls are
recorded. **Default graphs change in these languages** (see Compatibility).

### Fixed

- **Bats: `load helper` is read as an include.** A test's calls into
  `helper.bash` beside it bind, at `high` where the file is found, with
  `load 'dir/helper'`, `load helper.bash`, `$BATS_TEST_DIRNAME` paths and
  `bats_load_library name`. In pyenv 1,293 calls that had no edge gain one.
- **Bash: a `source` in a loop reads every file.** `for f in lib/*.sh; do
  source "$f"; done` and `for f in a b; do . "lib/$f.sh"; done` had no
  include at all. What a sourced file sources is followed too.
- **Bash: a function defined twice in a file.** A call of one had no edge
  from its own file, and a `high` one to the last definition from a file that
  sources it, though an `if`/`else` defines either. The last definition now
  takes the call unless a condition decides, in which case each arm is bound
  at `medium`. A function defined after a `source` replaces the sourced one,
  and one written inside another function counts only there.
- **Bash: functions named like a builtin** (`cd() { … }`) take the file's own
  calls, and `"work"`, `\work` and `coproc work` call `work`.
- **Bash: a command handed to a function that runs it.** `retry 3 work`,
  where `retry` ends in `shift; "$@"`, calls `work`, as do `eval "work x"`
  and, for an `export -f`ed function, `bash -c 'work {}'`. Functions of the
  same file only.
- **Bash dead code: names built at run time.** `"${root}_add"` puts every
  `*_add` function under the new `built-name` screen, so those findings rank
  below functions nothing could name.
- **SQL: table functions are calls.** `SELECT * FROM f(x)`, `JOIN f(x)` and a
  function in a join condition (`JOIN t ON f(t.a) = 1`) had no edge, in `.sql`
  files and in SQL text that host code runs. A table with a hint
  (`FROM t (NOLOCK)`) is still a table. One T-SQL corpus repository gains 193
  true edges (+6%).
- **SQL: names in parentheses that call nothing.** A common table expression
  with columns (`WITH total (x) AS (SELECT …)`), an alias with columns
  (`unnest(a) t(x, y)`), `COPY t (a, b)`, `CREATE TABLE IF NOT EXISTS t (…)`
  and `DROP FUNCTION IF EXISTS f(int), g(int)` were `high` calls to a function
  of the same name.
- **SQL: a builtin's bare name is not a named schema's function.** `count(*)`
  beside `CREATE FUNCTION app.count(…)` was a `high` call to `app.count`.
- **SQL: `ALTER FUNCTION f(int) OWNER TO x`** (also `RENAME TO`, `SET …`)
  defined a second `f`, which turned `high` calls into `medium` overloads.
- **T-SQL: a routine runs to the end of its batch.** Its calls after the first
  `IF … BEGIN … END`, after `BEGIN TRY … END TRY`, or after a
  `CREATE TABLE #t` were lost.
- **SQL: triggers with `REFERENCING NEW AS n`**, and functions whose
  `RETURN SELECT … AS x` names a column, no longer take in the statements that
  follow them.
- **SQL: a schema makes a type's name a function's**: `app.date(x)` is a call.
- **SQL migration histories past the fan-out cap.** A function that more than
  `--fanout-cap` migrations redefine bound nothing. When numbers in the file or
  directory names give the order, a call now binds the version of the last
  migration, at `medium` (`candidates`). `down` migrations do not count, and a
  script statement sees no later migration than its own.
- **SQL: `CALL SYSPROC.ADMIN_CMD(…)`** sets the `admin-command` attribute.
- **SQL called from host code without a schema** (`callproc("two")`) that only
  finds `sales.two` is `medium` (`name-only`), no longer `high`.
- **Groovy: a bare call is read in the scope of its class.** `file("x")` in a
  class that inherits `file` was a `medium` guess among every class with a
  `file`; it is now the inherited method at `high`, or `medium` inside a
  closure, whose delegate may answer instead. A call of the class's own method
  no longer goes missing when a class beside it has one of the same name, and
  a method of an unrelated class is no candidate. In Gradle's
  own source, 28,000 edges went from `medium` to `high` and 34,000 by-name
  guesses are gone.
- **Groovy: `import static b.B.dup` brings in `dup` alone**, not every member
  of `B`'s file. `import static Util.f` names a class of the file's package.
- **Groovy: an extension method binds only a receiver of its type.**
  `static shout(String self)` still takes `s.shout()` on a `String`, at
  `medium`; a method on another type no longer does. `Map.Entry` is no longer
  read as an in-tree class named `Entry`.
- **Groovy: more variables have the type they are written with**: closure and
  lambda parameters (`{ Svc s -> s.run() }`), `for (Svc s in list)`, `catch`,
  `try` resources, `def (Svc a, Other b) = …`, and `def c = o as Svc`.
- **Groovy: a Jenkins shared-library step is linked.** `notify()` reaches the
  `call` of `vars/notify.groovy` of the same library, and `echo`, `readYaml`
  and the like no longer reach methods of test classes.
- **Groovy: members of a `@Delegate` field and of a trait's `@SelfType`** are
  reached as the class's own, at `medium`.
- **Groovy: `super.m()` is `high`** in a class. It stays `medium` in a trait,
  a closure and an anonymous class.
- **Kotlin: a bare call no longer binds a member of a nested class.** With
  `class Join : Plan() { fun exec() = metrics(); class Manager { fun metrics()
  } }`, `metrics()` bound `Join.Manager.metrics` at `high`; it is now the
  `metrics` `Plan` declares, in this file or another, or no edge.
- **Kotlin: a property of a function type hides the functions of its name.**
  In `class A(val hook: () -> Unit) { fun run() { hook() } }`, `hook()` no
  longer reaches a `hook` function declared elsewhere. The type may be written
  with `->`, named by a `typealias`, or come from a lambda. Inherited
  properties, those an `inner` class sees and, in the class's own body,
  constructor parameters count too.
- **Kotlin: a value of a built-in type is no nested class of that name.**
  `fun f(x: Iterator<Int>) { x.raw() }` reached `raw` of an `Iterator` some
  other class nests, at `high`. `Result`, `Sequence` and `Map.Entry` are now
  known as Kotlin's own as well. A class of the name that is in scope keeps
  its calls, and is told apart from others of its name: 219 calls in 15
  repositories went from `medium` to `high`.
- **Kotlin: `class Mid : Base()` and `object : Base() { … }` call the
  constructor of `Base`.** A base class built only that way was reported as
  dead. Over 15 repositories this adds about 4,000 edges and, with the fixes
  above, removes some 830 dead-code findings.

### Performance

Release comparison against v0.22.5 (`scripts/compare-release.py`, all 500
corpus repos, one at a time, cgg on its default threads; 0.22.5's timings
read from the cache, only 0.22.6 timed): **818.0 s → 776.4 s (−5.1%), median
per-repo delta +1.7%**. That is not a speedup: 0.22.5 was timed while other
builds shared the machine (see its entry), which inflated its last 200 repos,
and this run shared it too.

Instructions executed do not depend on the load, so both builds were counted
with `valgrind --tool=cachegrind` at `--jobs 1`:

| Repositories | 0.22.5 | 0.22.6 | Change |
| --- | ---: | ---: | ---: |
| 3 Bash projects | 18.5 G | 18.9 G | +1.9% |
| 2 projects with SQL | 19.3 G | 19.3 G | −0.2% |
| 3 Groovy projects | 381.9 G | 377.2 G | −1.2% |
| 2 Kotlin projects | 108.7 G | 109.0 G | +0.2% |
| 11 whose graph does not change | 1176.5 G | 1176.0 G | −0.0% |

The most any of them pays is 3.1% (acme.sh). The 11 include the three repos
that read more than 10% and a second slower: app-bamboobsc-struts (+0.2%),
app-druid-jaxrs (−0.9%) and app-equibles-mcp (+0.5%).

Edges go from 14,783,012 to 14,774,322 and unresolved calls from 6,710,712 to
6,698,402. 37 repos gain edges and four lose some: Gradle 11,460 and
app-openboxes-grails 2,778, by-name guesses for bare calls, and two others 33
between them.

### Compatibility

- The default Bash graph changes: more edges and many `medium` edges
  now `high`. A call that was bound by name to a function outside the files its
  own file loads may lose that wrong edge.
- Default graphs with SQL files change: more edges into table functions, and
  fewer duplicate callables from `ALTER FUNCTION`. A T-SQL routine's
  `end_line` can be later and a trigger's earlier. Some host-to-SQL edges move
  from `high` to `medium`. A function that is only dropped, or that a later
  migration replaces, can now be a dead-code finding below `high`: six corpus
  repositories gain 12 between them.
- The default Groovy graph changes. By-name guesses are fewer and `high`
  edges more: over five repositories with Groovy, about 37,500 edges are
  dropped, nearly all `medium`, and 23,000 added. Framework calls such as Grails
  `render(…)` and `redirect(…)`, which used to be guessed onto a method of
  that name in another controller, now have no edge. No callable is added or
  removed, and the dead-code findings at `high` are the same.
- The default Kotlin graph changes: each subclass that writes its superclass
  with arguments has an edge to that class, and by-name guesses for calls of
  function-typed properties are gone. No callable is added or removed. An
  `--externals` report counts a superclass from a library as a call of it.

## [0.22.5] - 2026-12-25

Bug fixes for Ruby, Objective-C and PowerShell, the fifth of the patch
releases that take one group of languages at a time. Ruby and Objective-C
calls go by the class the receiver has and the order each language looks
methods up in, Rails entries follow the routes, and PowerShell reads calls
after `param(...)` and names in any case. **Default graphs change in these
languages**, and the audit of every language counts bound top-level calls
apart (see Compatibility).

### Added

- **Objective-C: `@import UIKit;` is an import**, so framework rules that ask
  for one see it.
- **Objective-C++: the members of C++ classes in `.mm` files are callables**
  of the language `cpp`, under their class (`Engine::run`). Headers and `.cc`
  files that declare or call them reach the body.
- **Objective-C protocols declared in a header** have a callable for each
  requirement (`Drawable::draw`), with edges to their implementations.
- **`metrics.module_level_calls`** (JSON audit, `cgg-py`, `cgg-node`) counts
  the calls written outside every function that bind. They have no caller to
  draw an edge from without `--module-scope-calls`.

### Changed

- **Ruby: `X = Struct.new(…) do … end` is a class.** So are `Class.new`,
  `Module.new` and `Data.define` with a block. Their methods are named
  `X::m`; they were named after the class or module around them.
- **A header with an unguarded `@interface` or `@protocol` and no C++ is read
  as Objective-C**, not C. Its methods that no file implements (a binary
  framework's) are callables, and `--dead-code` lists the uncalled ones at
  `medium`, as it does C and C++ prototypes.
- **A module-level call that binds is no longer listed as unresolved**, in
  any language. It is counted in `metrics.module_level_calls` instead. A
  top-level call that binds nothing, or more than one candidate, stays in the
  list. One Elixir application goes from 28,750 to 21,745 unresolved records.
- `tree-sitter-powershell` 0.26.4 to 0.26.6 in `Cargo.lock`. It reads unquoted
  lists (`-Function A, B`), which used to lose the statements after them.

### Fixed

- **Ruby: a member of a nested class no longer passes for its owner's.**
  `Sel.new.look` and `Sel.make` bound `Sel::Null`'s methods at `high`.
  Blocks that add methods to another class are read as that class's first:
  `included do`, `class_methods do`, a concern's `ClassMethods`,
  `base.extend(X)` in `self.included`, `extension do`, `concerning`,
  `class_eval do`.
- **Ruby: a call through an empty subclass is certain.** With
  `class Mid < Base; end`, `Mid.new.run` and `Mid.build` bind `Base`'s
  methods at `high` (was `medium`), and `Mid.new` the inherited
  `initialize`, also from a base in another namespace.
- **Ruby: `include` inside a `module` counts.** A helper reached only
  through `module A; include B; end` gets its edge.
- **Ruby: receivers are typed by what they are built with.** Locals,
  instance variables, constants, attribute readers and method results that
  hold a `Foo.new` lead to `Foo`'s methods (`@store.log.put`,
  `Lib::DEFAULT.check`, `make&.run`). A value that two assignments, returns
  or a subclass's override give different classes stays unknown.
- **Ruby: methods are looked up in Ruby's order.** Prepended modules come
  before the class, included modules before the superclass, `super` goes on
  from the caller's class, and a class method is not taken for an instance
  method of the same name. `delegate … to:` and `alias_method` lead to the
  method meant, and a bare `new(…)` or `self.class.new(…)` to `initialize`.
- **Ruby: Grape endpoints without a path are entered.** `get do` and
  `post do` inside a `resource` block made no handler and no entry, which
  was 51 of the 115 endpoints of one application. Routes also carry the
  path of the `resource`, `namespace`, `group`, `segment` and
  `route_param` blocks around them: `post("/users/role")`, not
  `post("/role")`.
- **Rails: route paths follow Rails' order.** A `namespace` inside a
  `resources` block (or its `member` and `collection`) comes after the
  resource's path (`/profile/oidc/id_tokens`, not `/oidc/profile/id_tokens`),
  and the `path:` of an `api_version` block is joined in front. Requests
  matched against the old paths no longer link to the wrong action.
- **Rails: `to:` on a `scope` or `with_options` block** names the action of
  the routes in it.
- **Rails: actions nothing serves are not entered.** A private or protected
  method, or a class method, is no action, even where a route names it;
  one that a subclass or concern makes public (`public :edit`) still is.
  `resources :posts, only: :index` in a file that `draw` loads, and
  `module:`, no longer enter the actions they leave out. An action with a
  REST name that no route reaches has no entry either, where cgg reads all
  of the application's routes; one computed route keeps every entry.
- **Ruby: routes and callbacks written in a module count where it is mixed
  in.** A module's `get "/x" do` or `before_save :x` is an entry with the
  evidence of the file that includes, extends or prepends it, and a class
  deriving an in-tree `Sinatra::Base` or `Grape::API` subclass is one too.
- **Rails: `UserMailer.with(…).welcome` calls the mailer's action.** It had
  no edge.
- **Rails dead code:** a method named by the `if:`, `unless:`, `after_add:`,
  `before_add:`, `after_remove:` or `before_remove:` of a class macro
  (`validates :a, if: :b?`), or by `layout :name`, is used. The `:create` of
  `after_commit :ping, on: :create` is no callback.
- **Objective-C: a message binds by its receiver's class and its whole
  selector, across files.** `[self m]` and `[super m]` reach the superclass's
  method, or a category's, wherever it is declared. Typed locals, parameters,
  instance variables, properties, `[Foo shared]`, `[[Foo alloc] init]` and
  `[x.store log]` reach their class at `high`. `id<P>` reaches the requirement
  at `high` and its adopters at `medium`. `setObject:` no longer binds
  `setObject:forKey:`, nor a class method an instance method.
- **Objective-C: `[self init]` in a class that declares no `init`** no longer
  binds another class's `init` in the same file. Messages to AppKit, UIKit and
  Foundation classes no longer bind tree methods of the same name.
- **Objective-C: classes below a macro line are read.**
  `NS_ASSUME_NONNULL_BEGIN` or `API_AVAILABLE(...)` above an `@interface` lost
  the types it declares, and a class with a parse error in its body lost its
  methods' owner.
- **Objective-C: function-defining macros** (`MKFN(one)`) define their function
  as in C, and a file with `RCT_EXPORT_METHOD` or `RCT_REMAP_METHOD` no longer
  records a parse error for it.
- **Dead code compares Objective-C overrides by the whole selector.**
- **PowerShell: a call on the line of a `param(…)` block is read**
  (`function A { param($x) Get-B $x }`). It was lost, so its target read as
  dead. A backtick before a closing bracket and a generic method call
  (`$n.GetValue[string]()`) no longer lose the code after them either.
- **PowerShell: names ignore case**, for functions, methods and classes. A
  call spelled in another case than its function had no edge.
- **PowerShell imports.** `Import-Module` records every module of a list,
  quoted or not, in any case, and `#Requires -Modules` the ones it names.
  A manifest's `RootModule` and `NestedModules` lead to their file, and
  `Export-ModuleMember -Function A, B` exports both.
- **PowerShell: `& 'Get-X'`, `Mod\Get-X` of a module in the tree, and the
  names of a script-level `Set-Alias` or `New-Alias`** call their function.
- **PowerShell: receivers have the type the script writes** (`[Foo]$x`,
  `[Foo]::new()`, `New-Object Foo`, class properties, casts), and overloaded
  methods narrow by argument count.
- **PowerShell: a method call never reaches a function.** `(Get-P).Save()` had
  a `high` edge to a function `Save`.
- **PowerShell: a nested function belongs to the function around it.** Two
  functions with an inner function of one name made its calls ambiguous.

### Performance

Release comparison against v0.22.4 (`scripts/compare-release.py`, all 500
corpus repos, one at a time, cgg on its default threads; 0.22.4's timings
read from the cache, only 0.22.5 timed): **729.2 s → 818.0 s (+12.2%), median
per-repo delta +2.8%**. That is the machine, not cgg: other builds started on
it during the run. The first 300 repos read 2.2% slower and the last 200
23.7%, and the slow ones are mostly in languages this release does not touch.

Instructions executed do not depend on the load, so both builds were counted
with `valgrind --tool=cachegrind` at `--jobs 1`:

| Repositories | 0.22.4 | 0.22.5 | Change |
| --- | ---: | ---: | ---: |
| 7 Ruby projects | 125.4 G | 129.7 G | +3.4% |
| 3 Objective-C projects | 39.4 G | 41.9 G | +6.4% |
| 2 PowerShell projects | 4.5 G | 4.8 G | +6.2% |
| 14 in languages this release does not target | 1184.6 G | 1182.1 G | −0.2% |

The 14 include seven of the repos that read slowest, among them
app-trailblaze-koog, cmake-kitware and app-storm-starter (−0.3% to +0.0%). The
most any repo pays is 8.2% (objc-afnetworking). dart-flutter, the other large
repo with Objective-C, was not counted; it took 25.3 → 25.4 s side by side
before the merge.

Edges go from 14,779,916 to 14,783,012 and unresolved calls from 7,475,836 to
6,710,712, nearly all of them top-level calls now counted apart. Five repos end
with fewer edges; the only large loss is app-sequelace-appkit's 1,424, guesses
by selector on AppKit objects.

### Compatibility

- The default graph changes for Ruby. Over 15 Ruby repositories 866 edges
  were dropped or renamed, 2,879 added, and 2,454 rose from `medium`
  to `high`. Methods in a `Struct.new … do` block have new names and ids. A
  method of such a struct nested in a Thor class is no longer a command
  entry.
- Entry nodes of Grape endpoints, and of Rails routes under an
  `api_version` path or a `namespace` in a resource, change names. Over 17
  repositories with Ruby, three Rails entries that no route reaches are
  gone and 64 endpoints gain an entry; 32 `medium` dead-code findings are
  gone and none are new.
- The default graph changes for trees with Objective-C. In seven
  of eight repositories `high` edges rise and `medium` guesses fall; one AppKit
  application goes from 14,458 `high` and 11,181 `medium` edges to 19,017 and
  5,157. Methods that had lost their class have new names and ids.
- C++ files in such trees change too. A call that bound a header's prototype
  binds the body in the `.mm` file. A member with one body in a `.cc` file and
  another in an `.mm` file binds both at `medium`; it was `high` to the `.cc`
  one. Four C and C++ repositories without Objective-C are unchanged.
- `unresolved` and `metrics.unresolved_calls` shrink in every language with
  top-level code; that alone changes no edge.
- The default graph changes for PowerShell: calls that were lost gain edges,
  and method calls lose the ones to functions of their name.

## [0.22.4] - 2026-12-24

Bug fixes for Swift, Dart and Scala, the fourth of the patch releases that
take one group of languages at a time. Swift calls reach the functions of
their module's other files, Dart and Scala receivers have the types the names
in scope give them, and Java, Kotlin and Groovy code reaches the Scala classes
it calls. **Default graphs change in these languages** (see Compatibility).

### Fixed

- **Swift bare calls reach functions of other files.** A call of a function
  declared in another file of the module had no edge without
  `--guess-unique-names`. Modules are read from `Package.swift` (or
  SwiftPM's directories): the module's own functions bind at `high`, those of
  an imported module only when `public`, `open` or `package` (internal ones
  through `@testable import`), and never another file's `private` or
  `fileprivate` function. A file no manifest claims, such as an Xcode
  project's, gets `medium`. Members in another file's extension of the
  calling type rise to `high` when the tree declares the type.
- **Swift bases qualified by a module outside the tree** (`class Base:
  Ext.Widget`) no longer bind an in-tree `Widget` at `high`.
- **Swift member chains are typed from a variable, a field or a call**:
  `a.store.log.put()`, `self.store.log.put()` and `store.mk().put()` reach
  the declared type's method, not every `put` of the tree.
- **Swift extension methods follow the receiver's type.** `s.e1()` on a
  `String` no longer reaches `Int.e1`; a method of `extension Collection`
  (or another protocol of a standard type) and of `extension [Item]` is kept
  at `medium`.
- **Calls in Swift property values have a caller.** `static let x = make()`
  belongs to `T.<clinit>`, `let y = make()` to `T.<instance-init>`, as in Java
  and C#.
- **Swift `G()` for a `typealias G = F`** enters `F.init`.
- **Swift optional calls reach no declared function.** `done?(x)` and
  `self.done?(x)` run the closure an optional holds, but bound a method of the
  same name at `high`, often as a false self-recursion. `o.done?(x)` on
  another receiver, which may call an `@objc optional` requirement, is read
  as before.
- **Attributes of Swift computed properties** are recorded on the getters
  `--property-edges` extracts.
- A member written between two initialized fields is no longer taken for a
  function local to the merged initializer (Java, C#, Swift).
- **Dart named constructors without a body are callables.** `Sub.named();`,
  `Sub.named() : a = 1;`, redirecting and `factory` forms are extracted, so
  `Sub.named()` binds `Sub`'s constructor; before, it bound a base's method of
  the same name at `high`. A call through a receiver of unknown type no longer
  reaches a named constructor.
- **Dart primary constructors.** `class const X(final Db db) extends Y` was
  misread, and its members were given the owner `const`. The class keeps its
  name and bases, its `final` and `var` parameters are fields, and widgets and
  Riverpod notifiers written this way are framework entries.
- **Dart receivers are typed through the names in scope.** `a.store.log.put()`,
  a top-level variable or getter of another file (by its imports, `show`,
  `hide` and exports), a call through an import prefix (`p.make()`,
  `p.Foo.named()`) and an awaited `Future<T>` now give the value they are
  assigned to, or the call made on them, its declared type. Classes named with
  a leading underscore are typed too. Many guesses by name become one certain
  edge, and a call on a type from outside the tree no longer reaches a class
  that only shares the method's name.
- **Dart `@pragma('vm:entry-point')` functions are dead-code roots**, and so is
  what they call.
- **Dart cascades are calls.** `a..put()..close()`, `Foo()..init()`,
  `a?..put()` and `a..log.w()` had no edge and no audit record. Each section's
  call is now made on the cascade's target and takes its type, and
  `final x = Foo()..init()` leaves `x` a `Foo`. A cascaded assignment
  (`a..x = f()`) is no call of `x`.
- **A call on a Dart literal reaches the extensions of its type.** `'key'.t()`
  binds the `t` of an `extension on String` in the tree, at `medium`; so do
  `int`, `double`, `bool`, list, map and set literals. No other type's member
  is reached.
- **A call in a Scala class or object body has a caller.**
  `object O { val x = make() }` calls `make` from `O.<clinit>`, and a class or
  trait body calls from its constructor, so tests written in the body of a
  suite (`test("…") { … }`) now have edges.
- **A Scala type no longer passes for the types nested in it.** `s.look()` on
  a `Sel` bound `Sel.Null.look` at `high`. A bare call in a class no longer
  binds a member of a class nested in it.
- **Scala member chains are typed.** `a.store.log.put()`, `this.s.store.put()`
  and `p.Config.db.get()` read each member's declared type instead of matching
  `put` by name.
- **A Scala value is its class, never the companion object.** `m.run()` with
  `m: Kid` bound the base of `object Kid` at `high`.
- **A Scala extension takes only receivers of its type.** An implicit class,
  `implicit def` conversion or `extension` clause for `Int` is no longer
  reached from a `String`, and one for a base type or a wider number type is.
  A receiver of unknown type still matches by name.
- **Scala nested objects are looked up where they are nested.** In suites that
  each declare `object Optimize extends RuleExecutor`, `Optimize.execute` binds
  that suite's object, at `high`.
- **Scala `super` follows the order of the mixed-in traits**, and reaches a
  base that has the calling class's own name. It is `high` in a class whose
  bases are all in the tree, as is a base's constructor.
- **Scala patterns type their variables.** `case u @ UpCast(_)` and a typed
  pattern inside a tuple or another pattern give the variable its class,
  unless an extractor object has the name.
- **`Foo(…)` reaches the `apply` of an `object Foo` brought in by a wildcard
  import** (`import p._`, `import p.*`).
- **A Scala `Array` or `String` field is no in-tree type's.** `hs.copyTo()` on
  a constructor `val hs: Array[Hub]` bound an unrelated `Foo.copyTo`.
- **Java, Kotlin and Groovy calls reach Scala classes.** `S s; s.run()`,
  `new S(1)`, a companion's `S.make()`, an object's `O.go()` and
  `O$.MODULE$.go()` bind the Scala definition, chosen by package and import,
  inherited members included; before, such calls had no edge. A Java
  `import static p.O.*` brings in the members of a Java or a Scala class, and
  Java's `new C(…)` of a Kotlin or Groovy class reaches its constructor. In
  Scala, a field or base class of a Java type reaches that type's methods.
- **A Scala constructor annotation no longer hides the parameters.** The
  grammar read `class C @Inject() (db: Db)` as an annotation taking `db`, so
  the class had no constructor and no typed fields. Calls through its fields
  now bind, and a constructor annotated `@Inject` is an entry point
  (`jsr330-inject` has a Scala row).
- **Scala members keep their class where the grammar loses it.** An XML
  literal, a `←` or a `$"col"` could break a class apart and leave its methods
  without an owner. The class is now read from the braces of the text, unless
  they do not balance.
- **A Scala pattern calls the extractor it names.** `case UserVar(id)` and
  `val Num(n) = s` reach the `unapply` or `unapplySeq` the tree writes, so
  those are no longer reported dead.
- **Scala backquoted names match unquoted ones.** `` `type` `` in an import, a
  package, a definition or a call is the name `type`. An import from outside
  the tree with a backquoted segment no longer lets its calls fall back to
  definitions of the tree with the same name.
- **Scala service providers and Lambda handlers are entry points.** A Scala
  class named in `META-INF/services` has its no-argument constructor rooted,
  and a SAM template's `p.A::go` or `p.B` finds a Scala class.

### Performance

Release comparison against v0.22.3 (`scripts/compare-release.py`, all 500
corpus repos, one at a time, cgg on its default threads; 0.22.3's timings
read from the cache, only 0.22.4 timed): **724.9 s → 729.2 s (+0.6%), median
per-repo delta −0.1%**. The 49 repos whose graph changed size take 3.9% more,
the 451 others 0.4% less. Edges go from 14,325,430 to 14,779,916 and
unresolved calls from 7,766,396 to 7,475,836.

Two repos were past the max(10%, 1 s) runway. scala-spark (19.6 → 24.1 s) has
twice the edges, 328,713 → 704,918. app-bamboobsc-struts, whose graph is
unchanged, was noise: 16% faster when timed again.

Both builds were timed again side by side, elapsed on default threads
(median of three runs; two for dart-flutter and app-nussknacker-flink, one
for scala-spark):

| Repositories | 0.22.3 | 0.22.4 | Change |
| --- | ---: | ---: | ---: |
| scala-spark | 18.4 s | 22.5 s | +21.9% |
| 3 other Scala projects | 8.2 s | 9.0 s | +10.2% |
| 4 Dart projects | 25.3 s | 26.7 s | +5.8% |
| 2 Swift projects | 0.77 s | 0.84 s | +9.9% |

app-piliplus-getx pays most among the Dart projects (3.9 → 4.7 s) for 63%
more edges.

Only four repos end with fewer edges, by 113 at most. The edges lost there and
in the largest Scala applications were sampled against source: nearly all were
guesses by name, or the same call under its method's full name.

### Compatibility

- The default Swift graph changes: new `<clinit>` and `<instance-init>`
  nodes, more edges between files, about 1,600 edges raised from `medium` to
  `high` over six Swift applications, and by-name edges dropped where the
  receiver is typed. A call through a protocol-typed chain now names the
  protocol's method; `--dynamic-dispatch` carries it on to implementations.
- Dart graphs change. Members of a class with a primary constructor move from
  `const::m` (or a bare `m`) to `X::m`, and named constructors appear as new
  callables, so ids and `--filter` patterns for them change. Some `medium`
  guesses are gone without a replacement, where the receiver is from outside
  the tree. Other languages' graphs do not change.
- Dart graphs gain edges, and unresolved cascade calls now appear in the audit.
  No existing edge changes in the four repositories compared.
- Scala trees gain many edges, most in tests: over nine repositories the edge
  count grows by 8% to 105%. Object initializers (`O::<clinit>`) and
  constructors of classes whose body makes calls are new nodes.
- `--dead-code` reports more Scala callables at `medium` (scala-spark 13,867 to
  15,603). A call without a caller used to keep every callable of its name
  alive; now only the one called is. Methods a framework calls through an
  override are among them. The `high` band does not grow.
- Trees that mix Scala with Java, Kotlin or Groovy gain edges, most of them in
  Java tests and examples that call Scala.
- Scala methods that had no owner get one, so their qualified names change
  (`run` becomes `Page::run`), and names lose needless backquotes
  (``Param::`type` `` becomes `Param::type`). `--filter` patterns that spelled
  the old names need the new ones.
- Scala classes with an annotated constructor gain a constructor node.
- A Groovy or Java `new C(…)` where the tree declares `C` in several JVM
  languages now means the class of the caller's own language. Guessed
  (`medium`) edges to the other languages' constructors are gone.

## [0.22.3] - 2026-12-24

Bug fixes for Kotlin, Rust and PHP, the third of the patch releases that take
one group of languages at a time, and one wrong kind of `high` edge in seven
languages. Kotlin values have the types the expressions that made them give,
Rust route closures are entry points, and a PHP `$this->m()` reaches the
overrides below it. In all three, a value of a class from outside the tree no
longer borrows a method of the tree with the same name.
**Default graphs change in these languages, most of all in Kotlin and PHP**
(see Compatibility).

### Fixed

- **A member of a nested type no longer passes for the receiver's own
  (Python, JavaScript, TypeScript, Rust, Swift, Apex, Perl).** A call on a
  type that does not declare the member bound one of a type or module nested
  in it, at `high`: `s.look()` on a `Sel` reached `Sel.Null.look`, `sel::make()`
  reached `sel::Null::make`, and a module's name was enough too, so
  `json.dumps()` in a file `json.py` reached that file's `Provider.dumps`. Such
  a call now goes to the cross-file resolver, which finds the inherited member
  (`Base.look`), the re-export (`a::f` for `a::b::f`) or nothing. Java, Groovy,
  C# and C++ were fixed in 0.22.1 and 0.22.2.
- **An untyped Rust value named as its type's module is a guess.**
  `info.host()` in `info.rs` binds `ConnectionInfo::host` at `medium`; it was
  `high`.
- **Kotlin receivers are typed by the expression that made them.**
  `val c = connect()`, a property set by a call or by `lazy { … }`, an
  expression body and a chain (`b.gate.open()`) give their value a type
  across files, and the call reaches that class's method at `high`. (A local
  `val l by lazy { Conn() }` is still a guess.) A value
  whose type is outside the tree no longer reaches an in-tree method by name.
- **An inner class constructed through a value is that value's class.**
  `val i = cache.Iterator(0); i.next()` reaches `Cache.Iterator`, also when a
  subclass of `Cache` is the value's type.
- **Importing a Kotlin class no longer opens the classes it nests.** With
  `import p.Cache`, `Iterator` is still Kotlin's own.
- **Kotlin calls in a lambda with a receiver are on that receiver.** In
  `dependencies { project(":x") }`, `with(v) { … }` or any function taking
  `T.() -> R`, a bare call is looked up on `T`, then in the class around.
- **Kotlin overloads are told apart by argument type.** `f(1)` and
  `f(handler)` reach their own overload; so does a Kotlin call to an
  overloaded Java method (`component.inject(this)`).
- **Kotlin operators on an operand with no name draw an edge**
  (`a.b() + c`), and `==`/`!=` is a call to an `equals` the tree writes.
- **Kotlin extensions check their receiver.** An extension on an in-tree
  interface no longer takes a `java.io.File`, and one on an outside type
  (`fun View.x()`) is found from another file of its package.
- **Kotlin import precedence follows the language.** An imported function
  that cannot take the arguments gives way to the package's, and a member of
  the receiver's type comes before an imported extension.
- **`super.f()` to a Kotlin method inherited through an import is `high`.**
- **A member of a Kotlin companion is found by the companion's name**:
  `Outer.Named.m()`, `import a.Outer.Companion.m`.
- **A Kotlin interface, enum or annotation class is no longer reported as a
  dead constructor.**
- **Kotlin members under a header the grammar misreads have their owner.**
  `internal abstract class T {`, `private sealed interface T {`,
  `data object T {`, an annotation above `sealed interface T<A> {`, or
  `internal actual inline fun f() {` at the start of a line was read as an
  expression, so the members of `T` belonged to the package (`okio.close` for
  `okio.Timeout.close`) and a function with such a header was missing. The same
  goes for a parameter of type `@Composable (() -> Unit)?`.
- **What a Kotlin `object` runs has a caller.** A call in an object's property
  or `init` block comes from `Obj.<clinit>`. A Kotest or Spek spec written as
  an `object` is entered through it, so the calls of its tests are reached.
- **A Flutter method-channel handler with its Kotlin `when` on one line links
  each arm** (`when (call.method) { "m" -> … }`).
- **A Ktor module named by `@file:JvmName` in `application.conf` is entered**,
  and a function of the file's replaced `FileKt` name no longer is.
- **`--externals`: a lowercase Kotlin import belongs to its package's
  library.** `import kotlinx.coroutines.launch` gave the library
  `kotlinx.coroutines.launch`; it is `kotlinx.coroutines`. A call through
  `import … as g` is reported under the imported name.
- **`--externals`: values held by a Kotlin `object` or companion are followed
  from other files** when imported by name (`import r.Net.client`), read
  through a nested object or `Companion`, or made in `by lazy { … }`.
- **A Rust route closure is an entry.** `get(|req| async move { users() })`
  (axum, tide, actix-web, ntex and the other route builders) is entered as
  `handler_at_<line>` with its route, and the closure's calls belong to it, as
  for registered callbacks in other languages. Any other closure's calls stay
  on the function around it.
- **A Rust value of another crate's type no longer reaches a method of the
  tree by name.** `n.parent().unwrap().kind()` on a `tree_sitter::Node` had an
  edge to the only `kind` in the tree. What such a value returns, and what a
  loop, pattern or closure takes from it, is followed too.
- **A method on a Rust generic type reaches the impl for that type.**
  `v.write_it()` on a `Vec<u8>` is `<Vec<u8> as Writer>::write_it`, not the
  trait's declaration.
- **A private `use` of a Rust type settles it for the modules below**
  (`use self::field::Field;`, then `use super::Field;` in a child), at `high`.
- **Rust tuple results of functions and unit-struct values are typed**:
  `let (a, b) = pair();`, `let b = B;`.
- **A Rust macro and a function of one name are told apart.** `reply!(…)`
  reaches the macro, `reply(…)` the function. A Rocket `routes![…]` inside
  `fn routes()` is no longer a call of `routes`.
- **A Rust function passed by its path is the one the path names**
  (`for_each(other_crate::objs::settle)`, `Self::settle`), so
  `--reference-edges` links it, `--dead-code` no longer lists it, and an axum
  or actix handler registered so is an entry.
- **`extern crate rocket;` is evidence of the framework**, as a `use` is.
- **A PHP `$this->m()` reaches the overrides below it**, in any file, as the
  other languages' do. The edge to the caller's own class is `medium` when a
  class derived from it replaces `m`, and each override gets a `medium` edge.
  `private` and `final` methods stay `high`; a trait's own method is replaced
  by the class that uses the trait; `static::m()` dispatches and `self::m()`
  does not. A same-named class of another namespace is not a subclass.
- **An inherited PHP method is `high`** when every base before it is in the
  tree: `$m = new Mid(); $m->run()` with `run` on `Mid`'s base or trait. It was
  `medium`.
- **A PHP base written absolutely (`extends \App\Base`) is read.** The class
  had no base at all.
- **A PHP class from outside the tree no longer borrows a namesake.**
  `use Mockery as m; m::mock()`, `use Exception; new Exception(…)`,
  `parent::m()` into a library's class, and `$x = $this->client;
  $x->describe()` with a vendor-typed property matched any method of the name
  in the tree, `new Exception` at `high`.
- **`$x()` on a PHP object calls its `__invoke`**, as do `($this->prop)()` and
  `(new Foo())()`, when the value's class is known and in the tree.
- **`--dead-code`: the constructor of a PHP class that a library finds is not
  dead**: one implementing, extending or using a library's type, or carrying a
  library's attribute on the class or a method, itself or through a class it
  derives from. Exceptions and PHP's own interfaces do not count.
- **`--dead-code`: a finding names an unrecognised PHP framework attribute**
  (`#[Marker]`, `@Marker`), as the JVM languages' and C#'s do.
- **A PHP class's route prefix is joined to its methods' routes**:
  `@Route("/blog")` or `#[Route('/blog')]` on the class gives
  `Route("/blog/new")`, and requests to the whole path reach the method.
- **`--externals`: PHP function names ignore case**: `STRLEN` is reported as
  `strlen`.

### Performance

Release comparison against v0.22.2 (`scripts/compare-release.py`, all 500
corpus repos, one at a time, cgg on its default threads; 0.22.2's timings
read from the cache, only 0.22.3 timed): **769.4 s → 724.9 s (−5.8%), median
per-repo delta −3.3%**. That is the machine, not cgg: the 403 repos whose
graph kept its size read 6.4% faster, the 97 that changed 4.9%. No repo is
past the max(10%, 1 s) runway.

Both builds were timed again side by side, elapsed on default threads
(median of three runs):

| Repositories | 0.22.2 | 0.22.3 | Change |
| --- | ---: | ---: | ---: |
| 6 Kotlin projects | 13.8 s | 15.0 s | +8.6% |
| 3 PHP projects | 16.8 s | 16.5 s | −2.2% |
| 2 Rust projects | 1.07 s | 1.09 s | +2.3% |
| 3 in languages this release does not target | 1.56 s | 1.51 s | −3.5% |

Kotlin pays for reading and typing its values, 0.02 to 0.53 s a repo
(app-trailblaze-koog 5.1 → 5.6 s); in CPU time on one thread the largest two
take about 20% more. php-laravel is 10% slower (2.6 → 2.9 s).

The largest edge losses were read against source in 29 repositories, besides
those read for each fix. Nearly all were guesses by name on a library's type.
The true calls found among them are listed under Compatibility.

### Compatibility

- **Kotlin graphs change.** Over 16 repositories with Kotlin about 20,100
  edges are gone (153 of them `high`), about 12,000 are new (9,961 `high`),
  and unresolved call sites fall in every one. Most of what is gone is fan-out
  by name; 5,709 edges are one overloaded `inject(this)`. Members of a class
  whose header was misread gain its name (`okio.Timeout.close`, was
  `okio.close`), so their ids change, and new `Obj.<clinit>` nodes appear.
- **PHP graphs change.** Many `$this->m()` and inherited calls change
  confidence, both ways; override edges are new (resolver
  `cross-file:override`); by-name edges from a library's class into unrelated
  ones are gone. Entry nodes of Symfony controllers with a class prefix are
  named by the whole path. A static call through a class alias declared only
  at run time (Laravel's `use Queue; Queue::fake()`) has no edge any more.
- **Rust graphs change.** New `handler_at_<line>` nodes and entries appear for
  route closures, and those closures' calls move to them from the registering
  function. Over 19 repositories the only `high` edges gone without another at
  the call are 34 `routes![…]`/`catchers![…]` calls that bound the function
  around them; about 870 guesses (`medium`) to unrelated methods are gone.
- **Python, JavaScript, TypeScript, Rust, Swift, Apex and Perl**: a few `high`
  edges are gone, name another callee or are `medium`: 100 calls over 38
  repositories, 34 of them one bundled library's
  `isPlainObject.isPlainObject(x)`, a right match by name that now has no
  edge. What a Rust module of the same file re-exports by glob is reached at
  `medium`, was `high`.
- **`--dead-code`** lists fewer Kotlin findings, chiefly interfaces, enums and
  annotation classes, and fewer PHP constructors. A few functions that only a
  wrong edge reached are now listed, all at `medium`; PHP overrides of a
  library's method are the commonest.
- **`--externals`** lists fewer Kotlin libraries: okio 84 to 39, others by 3 to
  9.
- **Some true calls lose their edge**, a few dozen in the repositories read,
  most of them guesses before: a Rust extension trait's result when two crates
  of the workspace declare the method (`let db = ctx.get_db().await`), a
  Kotlin property narrowed by `is`, and a Python variable named as its own
  module (`feed.publish()` in `feed.py`), which was `high` by accident.
- **`--dead-code` can list many more findings in a PHP project whose test
  classes are now recognised.** cgg reports what only dead code reaches once a
  quarter of the callables have a known root; app-elasticsuite-magento passes
  that mark (1,971 → 3,103 findings) though its candidates fell from 4,138 to
  3,549.

## [0.22.2] - 2026-12-24

Bug fixes for C#, Go, C and C++, the second of the patch releases that take
one group of languages at a time. Values have the types their declarations
give them, so a call reaches the one method that runs where it used to fan
out by name, and C and C++ macros are read for what they stand for.
**Default graphs change in these languages, most of all in Go and C++**, and
C++ names change inside namespaces a macro opens (see Compatibility).
`cgg-taint-trace` follows JavaScript through `try` and `switch`.

### Fixed

- **C#: a namespace or an enclosing type passed for the receiver.** In
  namespace `p.filter`, `filter.Optimize(m)` on a lambda parameter bound the
  file's own `Lam.Optimize` at `high`, and `sel.LookAt(0)` on a `Sel` bound
  `Sel.NullSel.LookAt`, a member of a class nested in `Sel`. The receiver's
  own type or one it inherits now has to own the member.
- **C++: the member of a nested class passed for the outer class's.**
  `s.look()` on a `Sel` bound `Sel::Null::look` at `high`. It is a `medium`
  guess now when nothing else has the name. A member of an explicit
  specialization (`formatter<Uuid>`) takes only a receiver written with the
  same arguments, unless the plain template declares the member too.
- **C#: an array was read as its element.** `Foo[] xs; xs.CopyTo()` reached
  `Foo.CopyTo`, and `Hub[] hubs; hubs.CopyTo(a, 0)` was `Hub.CopyTo` under
  `--externals`. An array now takes the extension methods written for it
  (`this Foo[] xs`, `this T[] xs`, `this IEnumerable<T> xs`, `this byte[] b`)
  and no other, so `StringBuilder.Append` is no longer an extension of `T[]`.
- **C#: an inherited field was typed by the wrong file.** `this.Repo.Find()`
  read the type `Repo` through the `using`s of the calling file and reached
  another `Repo` at `high`. The file that declares the field decides now, as
  it does for an inherited property.
- **C#: inherited members were looked up by the base's bare name.** With two
  classes `Base` in the tree, a bare `Go()` or `this.Go()` in
  `class Kid : Base` had no edge and `base.Go()` was `medium`. The base the
  class's own scopes name is followed now, a `using` inside the namespace
  body included, and the edge is `high`.
- **C#: a base of an outside namespace was taken for the tree's class of its
  name.** With `using Microsoft.AspNetCore.Mvc;`, `class Kid : Controller` is
  not a `Controller` of a namespace the file does not open. An `override` of
  such a base is the framework's hook even when an unrelated class of the
  tree has the base's name.
- **C#: `new C(1)` in the caller's own namespace was `medium`** when a `using`
  namespace has a `C` too. It is `high` when `C` is declared beside the
  calling file and neither type has type parameters.
- **C# accessors no longer fill the dead-code report.** The default graph
  draws no edge for a property read, so every accessor of an ordinary class
  was a `medium` finding whether the whole tree read it or nothing did
  (17,178 of 22,917 C# findings in one ABP repository). `--dead-code` now
  records the property names C# files and Razor views use, by name alone. An
  accessor one of them may run is withheld, counted in the report as
  `property-used-by-name`, and keeps what it calls alive; `--why-live`
  answers `used-by-name`. A `get` or `set` with a body needs a read or an
  assignment respectively. An accessor whose property nothing names is still
  a `medium` finding (1,008 in the same repository). The graph gains no edge.
- **NUnit `[ValueSource("name")]` and `[ValueSource(typeof(T), "name")]`** on
  a parameter enter the method they name. A private one was dead at `high`.
- **C# attributes under `#if`/`#elif`/`#else`** are recorded, from every
  branch: `[Test]`, `[Theory]` or `[UnmanagedCallersOnly]` written there
  enters its method.
- **C# namespaces a NuGet package opens** are known for MSTest, TUnit and the
  Aspire AppHost, by package or project SDK, beside Orleans. MSTest's and
  TUnit's also reach the projects that get the package through a
  `<ProjectReference>`, so a test class whose only `using` is the package's
  is entered. TUnit's and Aspire's change no output yet: no framework rule
  covers them. The `@using`s of a `_ViewImports.cshtml` reach the
  views beside and below it, up to its project.
- **Go values have the type they were declared with.** A local holding a
  call's result (`x := s.c.Copy(); x.M()`), a chained result, an element
  (`s.items[i].M()`, `for _, it := range s.items`), a channel's value, a type
  assertion or type switch case, a function literal's parameter, and a field
  of an anonymous or function-local struct now bind `x.M()` to the one method
  Go calls, at `high`. They used to fan out by name at `medium`, or to stay
  unresolved. A value of a dependency's type no longer reaches an in-tree
  method of the same name.
- **Go `type A B` over a struct has B's fields**, and the methods those
  promote. It still does not have B's own methods, as in Go; over an
  interface it has them.
- **Go closures and wrapped functions in handler fields are entered.**
  `RunE: func(…) {…}` in a `cobra.Command` (and the other listed Cobra and
  Echo fields, in a literal or by assignment) is an entry point named
  `handler_at_<line>`, and `RunE: wrap(run)` enters `run`.
- **A Go inline handler after a method string is keyed by its path.**
  `r.MethodFunc("GET", "/x", func…)` was keyed `"GET"`.
- **Go route groups prefix only their own routes.** A route registered
  through another variable on the group's line, or through a variable of the
  same name in another function, no longer takes the prefix.
- **robfig/cron enters a custom schedule's `Next`** when the schedule is
  handed to `Schedule`.
- **Two web frameworks in one Go file no longer label each other's routes.**
  A registration belongs to the framework whose type its receiver has.
- **C++: a class named in lower case typed nothing.** `details::backtracer
  tracer_;` left `tracer_.push()` a guess by name. A lower-case name is now
  looked up in the classes and aliases of the tree, from the scope that wrote
  it. Typedefs of scalars, types the tree does not declare and template
  parameters still type nothing.
- **C++: what a function returns had no type.** After `SharedPtr<T> made();`,
  `auto p = made(); p->f()`, `made()->f()` and `make<T>()->f()` reach `T::f`
  at `high`, as `std::make_unique<T>()` and its kin do. The result of a method
  called on an object (`x.make()`) is still not followed.
- **C++: `auto x = this->d` and lambda init-captures had no type.** `auto x =
  this->d;`, `auto& x = d_;`, `[n = Name(n)]` and `[n = std::move(n)]` now
  give `x` and `n` the type of their value.
- **C++: a capitalized variable was taken for a class.** The call in
  `Tok D; D.id()` is typed by the declaration of `D`.
- **C++: namespaces a macro opens were missing from the names.** With
  `#define LIB_BEGIN_NAMESPACE namespace lib {` in the tree, what stands
  between that macro and its closing one is in `lib`. The macros are read from
  the tree's own `#define`s; one it does not define, or that some `#if` branch
  leaves empty, changes nothing.
- **C++: a qualified name was not looked up from the caller's scopes.**
  `detail::f()` inside `lib::io` is `lib::detail::f` at `high`, not a guess
  between every `detail::f`. A name `std` has too (`utils::contains`,
  `details::make_unique`) had no edge at all, and `using namespace a; using
  namespace b;` did not open `a::b`.
- **C++: constructions without an edge.** `T x[3];`, `while (T y{1})`,
  `if (T y{1})`, `T x = {1};` and a constructor inherited with `using
  Base::Base;` call the constructor.
- **C++: a test body bound members of unrelated classes at `high`.** A call in
  `TEST_F(Fixture, Case) {…}` finds the members of `Fixture` (also when that
  is an alias), then functions; another class's member is `medium`.
- **C++: bases matched by bare name.** A base written through a namespace
  alias is the class it names, and one that is a template parameter no longer
  gives `high` edges to a class that happens to have its name.
- **C++: members of a variadic template had no class.** `v.set(1)` on a
  `Tuple<int, long>` finds a `Tuple<Ts...>::set` defined outside the class.
- **C++: `GENERATED_BODY()` was an attribute of the member after it.**
- **C and C++: a macro that stands for another name hid the call.** With
  `#define alias helper`, `alias()` was an external call and `helper` read
  dead. It is a call of `helper` now, at that call's own confidence when the
  tree holds one unconditional `#define` of the name, `medium` when there are
  several or the `#define` is conditional. A function handed over by such a
  name is followed the same way.
- **C and C++: a macro used inside another macro had no edge.** For
  `#define OUTER() INNER()`, the functions `INNER` calls are linked from the
  caller of `OUTER()` at `medium`, and `INNER` from `OUTER`.
- **C and C++: a macro of an `#include` that matches several files** was not
  read. The file under the nearest include root is used when no better match
  defines the macro, at `medium`.
- **C: a function declared as an alias had no edge to its body.**
  `__attribute__((alias("impl")))`, written out or behind a macro such as
  `weak_alias(impl, name)`, now defines `name` with a call of `impl`. Calls
  that ended at the header's declaration reach the definition.
- **C: Clang's `__attribute__((overloadable))` functions** were
  `ambiguous-in-file`, or bound whichever overload came last at `high` from
  another file. They are one overload set, narrowed by argument count.
- **C: PostgreSQL extension functions read dead.**
  `PG_FUNCTION_INFO_V1(f);` was read as a declaration, and nothing called the
  functions taking `PG_FUNCTION_ARGS`. They are entry points now
  (`postgres-ext`), with `_PG_init`, `_PG_fini` and
  `_PG_output_plugin_init`. In pgvector 99 of them read dead before, none
  now.
- **C: `SEC("xdp")` before a definition** is recorded as an attribute of the
  function.
- **C: header copies next to a self-test.** A library file named as a test,
  or with a `main` under `#ifdef SELF_TEST`, no longer makes its directory a
  program whose own headers lose to a copy elsewhere.
- **Assembly: a linker stub list is not an implementation.** A `.S` file of
  labels and symbol directives with no instruction or data defined a
  function per label, and C calls were linked to it. It defines none now.
- **cgg-taint-trace: JavaScript and TypeScript `try` and `switch` are
  executed.** The body of a `try`, its `catch` and `finally`, and the cases of
  a `switch` were skipped and only disclosed as `unsupported_construct`. They
  run now: a `catch` receives what the body throws, every exit passes through
  `finally`, and a case falls through where no `break` stops it. Files whose
  only unsupported syntax was one of these can now report `complete: true`.
- **cgg-taint-trace: an awaited answer is not the options it was asked with.**
  `await api.get({ timeout })`, where `api.get` is outside the tree, no longer
  carries `timeout` into everything read from the response. Values passed
  directly, or in an array, still do.
- **cgg-taint-trace: clean fields no longer taint a large object.** An object
  with more than 48 fields put the taint of the fields past the limit on the
  whole object, even when the others were clean.
- **cgg-taint-trace: a Python `match` with a catch-all case** (`case _:`,
  `case name:`) has no path past it, so a value every case replaces is clean.

### Changed

- **WCF services are entered** (`wcf`, C#): the methods implementing an
  `[OperationContract]` member, or carrying the attribute themselves.
  `ClientBase<T>` and ASMX proxies of the same interface, which send the
  request, are not.
- **cgg-taint-trace: a JavaScript branch without braces is disclosed** as
  `unsupported_construct` (`if (x) return y`, `else if`). Its `return`, and
  the body of an `else if`, are still not followed.

### Performance

Release comparison against v0.22.1 (`scripts/compare-release.py`, all 500
corpus repos, one at a time, cgg on its default threads; 0.22.1's timings
read from the cache, only 0.22.2 timed): **748.5 s → 769.4 s (+2.8%), median
per-repo delta +1.5%**. The 398 repos whose graph kept its size read 2.9%
slower and the 102 that changed 2.7%, so most of that is the machine.

Both builds were timed again side by side, in CPU seconds with one thread
(best of three runs, two for `--dead-code`):

| Repositories | 0.22.1 | 0.22.2 | Change |
| --- | ---: | ---: | ---: |
| 8 in languages this release does not target | 51.0 s | 51.5 s | +1.0% |
| 5 Go and C# projects | 26.0 s | 26.3 s | +1.1% |
| 5 C++ projects | 25.4 s | 29.2 s | +15.0% |
| 2 C# projects, `--dead-code` | 31.2 s | 31.8 s | +1.9% |

C++ pays for its new types. The cost shows most in small, template-heavy
trees: cpp-spdlog takes 1.6 s of CPU for 0.9 s (0.30 → 0.45 s elapsed) and
cpp-nlohmann-json 5.3 s for 3.6 s (0.97 → 1.41 s); app-pdns-boosttest is 6.0%
slower with 3,000 more edges. Two repos of the corpus run are past the
max(10%, 1 s) runway, app-eddi-quarkus and app-equibles-mcp; neither is
slower side by side.

The largest edge losses were read against source in 17 repositories before
the tag, besides those read for each fix. Where a sampled call site is left
with no edge at all, the lost one was a guess by name on a library's type: a
logger's `Warn` bound to a test mock, an HTTP header's `Set` to a cache. Two
Go repositories list fewer entry points because a route is no longer entered
under two frameworks; its handler is still entered.

### Compatibility

- **C++ names, ids and node labels change** for what stands in a namespace a
  macro opens: `logger::log` in spdlog is now `spdlog::logger::log`. A saved
  graph or stored id does not match a new run there, and an anchored
  `--filter` needs the namespace.
- **Go graphs change.** Over 19 repositories 28,387 edges were added (27,802
  `high`) and 27,638 dropped (26,689 `medium`), and unresolved call sites fell
  in each. The calls of a closure in a Cobra or Echo handler field are drawn
  from its `handler_at_<line>` node, not from the function that builds the
  command.
- **C++ graphs change.** Over 17 repositories 11,200 `high` edges are new and
  18,900 go from `medium` to `high`. Edges that go are nearly all guesses by
  name on a library's types, or guesses a certain edge replaces.
- **C graphs change.** A lost `high` edge is replaced at the same call by the
  name the macro stands for or the definition behind an alias, except that
  calls of Clang overload sets above `--fanout-cap`, `high` to an arbitrary
  overload before, are unresolved (620, in one of 22 repositories). A tree
  with a linker stub list loses the edges into it (9,064 there, all
  `medium`).
- **C# graphs change.** Over 18 repositories 322 edges go, 582 come and 711
  change, 701 of them from `medium` to `high`. WCF contracts and attributes
  under `#if` add framework-entry nodes.
- **`--dead-code`**: C# findings on accessors fall sharply, with the new
  `withheld` reason `property-used-by-name` and the `--why-live` status
  `used-by-name`. On Go a method no longer counts as used because some call
  of that name exists, so `medium` findings move both ways. `high` findings
  did not change on the repositories measured.
- **`cgg-taint-trace`** reports change on the same graph: over 42
  repositories 619 findings are new and 42 are gone.

## [0.22.1] - 2026-12-23

Bug fixes for Python, JavaScript, TypeScript and Java, the first of a series
of patch releases that take two or three languages at a time. Fields, dicts,
namespaces, object literals and base classes lead to the right function more
often, and names that only look alike lead to wrong ones less often. Routes
are named by every prefix they are mounted under. **Default graphs change in
these languages**; a few changes reach others (see Compatibility).

### Fixed

- **A call to an inherited member that a class below overrides reaches the
  inherited body too.** With `m` declared by `Base` in another file and
  overridden by `Deep` beside `Sub`, `this.m()` in `Sub` linked to `Deep.m`
  alone, and a bare `m()` did so at `high`. Both bodies are now linked, at
  `medium`: JavaScript, TypeScript, Python, Ruby, PHP, Java, C#, Kotlin,
  Scala, Groovy, Swift and Dart. In C#, a member that `new` hides is no
  longer a callee of the base's call.
- **JavaScript and TypeScript: a field the constructor builds is typed.**
  `constructor() { this.a = new A() }` makes `this.a.run()` the `run` of
  `A`, or of the base it inherits it from, at `high`; it was a by-name
  `medium` fan-out. `A` is looked up through scopes and imports first, and
  the call keeps its old reading when the class or the member is not found,
  or the field is given anything else.
- **JavaScript and TypeScript: a capitalised value is typed.**
  `function g(Q: Other) { Q.f() }`, `const Q = new Other()` and
  `const Q: Other = …` resolve as they do for a lower-case name.
- **JavaScript and TypeScript: a class's static reached through a value that
  hides the class is no longer `high`.** `N.f()` where `N` is a parameter, a
  local or a pattern variable, or where the class `N` is nested out of
  sight, is `medium`.
- **TypeScript: a type written through a namespace is looked up.**
  `const x: A.B`, a parameter of that type and `new A.B()` reach the class
  the namespace holds, imported namespaces included. A type of an outside
  library (`w: nsq.Writer`) no longer matches classes of the tree by name,
  unless one of them implements it.
- **JavaScript and TypeScript: a base class is followed through default,
  renamed and re-exported imports**, `export *` and `module.exports = C`.
  A call to an inherited member through `this`, `super` or a typed receiver
  is `high` when every base on the way is known; it was `medium`.
- **JavaScript and TypeScript: an override that calls `super.m()` in another
  file does not take the call from the base method.**
- **JS/TS: a member reached another way is the member it was read from.**
  `const { list } = nest.users; list()`, `const save = api.save`, a call on
  `require('./m').api` in one expression, and an importer of such a name bind
  to the function the object literal, namespace or module holds, at `high`.
  They were unresolved, or matched by name: `require('util').inspect(x)` was
  linked to any `inspect` in the tree. A name that is reassigned, shadowed by
  a parameter, or destructured with a default is not read this way.
- **JS/TS: a key that only a spread brings is followed** (`{ ...a, ...b }`).
  The last spread that has the key wins. An earlier one counts only when
  every later one is known to lack it; otherwise the edge stays `medium`.
- **JS/TS: shorthand methods nested in `module.exports = { api: { load() {} } }`
  are found by path** at `high` instead of `medium` by name.
- **JS/TS: a namespace or object member used only as a value is no longer
  reported dead** (`export const toMarkdown = Parser.to`,
  `register(api.load)`), and an importer calling `toMarkdown()` reaches
  `Parser.to`.
- **Vuex actions and mutations called by name are linked**:
  `store.dispatch('user/login')`, `commit('SET_NAME')` in an action, and
  `{ root: true }`, through the store's `modules`, imports and
  `require.context`. `this.$store` is `medium`, and only when the tree has one
  store outside tests. A name no module path leads to gets no edge.
- **A handler factory that returns the call of a renamed import is followed.**
  With `const make = require('./guard')`, `app.use('/a', guard())` had no
  entry when `guard` returned `make(…)` and the function's own name was not
  `make`.
- **JS/TS: a call of a reassigned name is no longer certain.** With
  `let f = api.load; f = stub; f()`, or a function declaration that is
  assigned again, the edge to the first value is `medium` instead of `high`.
  A name only cleared (`f = null`) or given the same value twice is unchanged.
- **JS/TS: a call of an imported object's overwritten member is no longer
  certain.** After `api.load = stub`, `api.load()` and
  `const { load } = api; load()` are `medium`, in the file that writes it and
  in every other file. A write in a test file counts for that file only. A
  member written once, with its function in the same file, keeps its
  confidence.
- **JS/TS: a route is entered for the framework that owns its receiver.** In a
  file using several routers (Express, Koa, Hono, Fastify, hapi, Elysia, oak,
  h3, Restify, Polka), each registration got one entry per framework. The
  variable's own constructor or type annotation now decides.
- **A router mounted at several prefixes has a route at each.** Such a route
  kept its local path. It now has one entry per mount, up to eight, in every
  language whose mounts cgg reads. A router mounted inside a mounted router,
  or at its root, is named by the whole path.
- **JS/TS: a mount in another file covers only the router it names** when that
  file builds several, so clients no longer link to both handlers.
- **Fastify and hapi plugins registered under two prefixes** get both, and
  hapi's `{ plugin, routes: { prefix } }` shorthand is read.
- **Koa routes on a router of any name** (`users.get('/list', list)`) are
  entries; before, only `router`, `api` and `app` were.
- **Bare h3 routes** (`router.get('/x', defineEventHandler(f))`) are entries.
- **JS/TS and Python clients whose base URL is a constant of another file**
  (`` fetch(`${API_BASE}/users`) ``, `requests.get(f"{BASE_URL}/users")`)
  link to the route at the whole path.
- **AdonisJS `resource(…)`** enters only the actions that `only`, `except` and
  `apiOnly` leave.
- **Worker modules named by a computed path** (`path.join(__dirname, 'w.js')`,
  `new URL('./w.js', import.meta.url)`, Piscina's `filename`, Bull's
  `process(path)`) are followed, and a `parentPort.on('message', …)` handler is
  an entry. A `worker_threads` `Worker` is no longer entered as BullMQ's.
- **Nuxt and Nitro auto-imports**: calls of a project's own `server/utils`,
  `composables` and `utils` functions link to them.
- **SvelteKit actions given by name** (`actions = { out: logout }`) are
  entries.
- **False dead code in JS/TS**: functions used in a tagged template
  (`` html`<b @click=${this._onClick}>` ``), the `beforeEach`, `play` and
  `render` of a Storybook story, and the `routes` function of `remix.config`.
- **A TypeScript array is no longer typed as its element.** With
  `xs: Foo[]` as a parameter, `xs.get()` linked to `Foo.get` at `high`; so
  did `Foo[] | null` and `Foo[][]`. A field, local or module binding of an
  array or tuple type could reach the class by name, at `medium`. All of
  them now read as `Array`, as `Array<Foo>` already did. A call on an
  element (`for (const x of xs) x.get()`, `xs[0].get()`) keeps its edge.
- **`--externals` no longer names an array's methods after the element's
  library (TypeScript).** `ws: Weekday[]` with `ws.map(f)` was listed as
  `Weekday.map` of the library `Weekday` is imported from; it is now
  `Array.map` of the standard library.
- **Python: a call on an instance reads the binding in scope.** `x()` on an
  untyped `x` no longer binds `Foo.__call__` because another function's `x` is
  a `Foo`. Annotated parameters (`def f(x: Foo): x()`) and `global` names now
  do bind.
- **Python: a bare call of a name the file never binds reaches no other
  file.** With any import in the file, `set(x)` or an undefined `helper()`
  bound at `medium` to whatever method or function of the tree had the name.
  Files with a star import, a parse error, `globals()`, `exec(` or `%run`
  keep the by-name reading.
- **Python: import lists with comments are read whole.** The first name of
  `from m import (  # noqa` was lost, so its calls were matched by name, often
  to another module's function.
- **Python: dicts of objects are read through loops, re-exports and names.**
  `for a in AGENTS.values(): a.run()`, `a = AGENTS[k]; a.run()`, a dict
  re-exported by a package's `__init__`, and a registrar argument with a
  computed key (`add_node("x", AGENTS[pick()].run)`) reach the classes the
  dict holds, at `medium`.
- **Python: calls of a function held as a value have edges**, at `medium`:
  dispatch tables of functions and bound methods (`COMMANDS[name](args)`,
  `HOOKS.get(k)(x)`), `Api.load = load`, `SimpleNamespace(load=load)`, and a
  parameter `__init__` stores in a field (`self.check()`), which reaches the
  functions the tree passes for it. A function only a test passes is no callee
  of the program's.
- **Robyn: routes registered through a tree's own `add_route` are entries
  again.** Since 0.22.0, a function building the tree's own `Route` class was
  read as a wrapper of Starlette's `Route`, and calls to it were dropped.
- **Python task labels name the task.** Every Celery task with
  `retry_kwargs={"max_retries": 5}` shared one entry node called
  `max_retries`; huey's `crontab(minute="0")`, `queue="slow"`, an argument in
  rq's `enqueue(f, "…")` and APScheduler's trigger were labels too, and an rq
  job given a URL had no entry. The label is now the `name=` (or
  `actor_name=`, `task_id=`, `id=`), else the first positional string of the
  decorator, else the function.
- **marimo: only `@app.cell` is an entry.** `@app.function` and
  `@app.class_definition` are called by name.
- **Python: a route listing several methods serves those only**
  (`@expose("/x", methods=["GET", "POST"])`, Flask, FastAPI `api_route`): it
  no longer answers a client's `DELETE`.
- **Python: a router mounted at several prefixes, one of them computed, is
  named by those written** (`/v1/items`, `/v2/items`). It kept its local path.
- **FastAPI: a path such as `:upload` is joined to its prefix as text**
  (`/skills:upload`, not `/skills/:upload`).
- **Python: a helper that mounts the router it is handed** is followed from
  the files that import it.
- **A Java or Groovy type name means the class its scopes give it.** `C.st()`
  in a file that also declares `Outer.C`, unrelated to the caller, bound the
  nested class at `high`; it binds the package's own `C`, and `Outer.C` only
  inside `Outer` or a class that inherits it.
- **A receiver no longer binds a method because a package or an enclosing
  class has its name (Java, Groovy, Kotlin).** In package `query.filter`,
  `filter.optimize(x)` bound the file's own `optimize` at `high`; so did a
  call on an interface-typed value whose one implementation is nested in the
  interface.
- A value declared with a type its own file can place is `high`, whether the
  type is imported, of the same package, or dotted (`E.X x; x.m()`). In Kotlin
  only a dotted type is read this way.
- A type read from another file, or one that only shares its name with a class
  of the tree (`StringBuilder`, `Runnable`, a library's `HttpResponse`), no
  longer binds that class (Java, Groovy).
- `import a.b.*` is an on-demand import whatever the case of its last segment,
  and `Outer<?>.Inner<T> x` is an `Outer.Inner` (Java).
- A Java class that extends a Scala class finds the members its Java, Kotlin
  or Groovy ancestors declare.
- **Constants in Java and Kotlin route annotations.**
  `@GetMapping(Paths.USERS)`, `@RequestMapping(Paths.API + "/v1")` and
  constants built from constants are read, in this file or another, for the
  method and the class prefix. A path with a constant cgg cannot read gives no
  route; it used to give the literal tail alone.
- `ViewModel`, `JavaPlugin` and the IntelliJ Platform's actions, extensions
  and listeners are constructed by their host, so their constructors are no
  dead code (Java, Kotlin).
- `new C()` of a Java or Groovy class with no written constructor, and a
  `provides … with C` naming one, is reported as
  `class-without-explicit-init` instead of a missing candidate.
- **`--externals` names more of what Python, JS/TS and Java call outside.**
  All of it is `medium`, and the graph without the flag does not change:
  - A method an in-tree class inherits from a library is that library's
    (new evidence `inherited-member`: `self.save()` in `class
    Note(models.Model)` is `Model.save`), when every base on the way is
    known, no in-tree class declares or overrides it and the outside bases
    are one library's.
  - A field, and a call of a method or function, holds the library value its
    in-tree class or signature declares (`def make(self) -> Hub`, then
    `self.make().ping()`).
  - `r = s.get(u); r.json()` on a `requests`, `httpx` or `aiohttp` session
    is followed, `with` and `async with` included.
  - Java types that only a wildcard import supplies are named (`import
    java.sql.*; Connection c`) for 18 JDK packages, when one package alone
    declares the type and the tree does not.
  - Java `toString`, `equals` and `hashCode` on a member that returns the
    library's own type (`path.getParent().toString()`), and Spring's
    `UriComponents.encode()`, stay in the library.
  - Bluebird's and Q's `then`, `catch` and `finally` are theirs on their own
    promises, and koffi's `fn.async(…)` is a native exit.
  - A name reassigned through its own operator (`p = p / "x"`, `p /= "x"`)
    keeps its library.
  - More documented members stay in their library: litestar `Request.app`,
    Django `objects` and `session`, SQLAlchemy `c`, Phaser scene managers,
    markdown-it, sinon, matrix-js-sdk, ProseMirror and others.
- **`--externals` lists more callables handed to a library** in Python,
  JS/TS and Java: through a variable, parameter or field of an in-tree class
  (`assertThrows(E.class, reader::read)`, `hub.on(self.svc.handle)`), Java
  `Outer.this::m` and same-package `T::new`, methods of JS/TS classes with
  no name, and Python names one `from m import *` supplies.
- **`--externals` no longer names a wrong library** for a Python receiver
  annotated `Any`, `Final`, `Self` or `Mapped[…]` (it was `typing` or
  SQLAlchemy); for a class attribute that only declares a field
  (`models.JSONField()`); for what a Java collection, `Optional` or `Map`
  hands back (`list.getFirst().run()` was `java.util`), or a Python `re`
  match (`m.group(1).strip()`); or for a JS/TS or Java array of a library
  type. In every language, a field handed over as `this.x` no longer lists a
  free function of the same name.
- **`cgg-taint-trace` follows common JavaScript and TypeScript value flows.**
  A function held by a variable (`const f = run; f(v)`), the callbacks of
  array methods and of a promise's `then`, `new Promise(executor)`, a callback
  an in-tree function calls (`cb(null, v)`), and `new K(v)` of an in-tree
  class with the fields its constructor sets, read by its methods and `get`
  accessors.
- **`cgg-taint-trace` follows state set in one function and read in another
  (Python, JavaScript, TypeScript).** A module's global names, a field one
  method assigns and another method of the class reads, and a Python function
  stored in another module's mapping (`HANDLERS["go"] = deliver`). An object
  made from the value (`self.db = create_engine(url)`) is not followed into
  other methods.
  Nothing is followed this way over a method matched by name alone.
- **A tainted field no longer taints the whole JavaScript object in
  `cgg-taint-trace`.** A value a method or constructor leaves in an object
  taints reads of that field, not everything read from or made of the object.
- `cgg-taint-trace` follows calls on objects an injector supplied (Inversify,
  NestJS, Midway) as ordinary calls; it read them as calls that return
  nothing.
- A SQL sink in a driver callback written inside `new Promise(executor)` is
  found by `cgg-taint-trace`.
- A JavaScript method bound by a `high` edge returns what its body returns; a
  tainted receiver alone no longer taints the result in `cgg-taint-trace`.

### Changed

- A tie between equally near copies of a Java or Groovy class gives a static
  call every copy at `medium`, as it already did a construction. Kotlin
  objects keep their `expect`/`actual` rule.

### Performance

Release comparison against v0.22.0 (`scripts/compare-release.py`, all 500
corpus repos, `--jobs 1`; 0.22.0's timings read from the cache, only 0.22.1
timed): **715.5 s → 748.5 s (+4.6%), median per-repo delta +4.5%**, 139
repos faster.

**Much of that is the machine, not the release.** The host was running
other heavy jobs, and languages this release does not touch read 5–10%
slower too. Both builds were therefore timed again side by side, in CPU
seconds:

| Repositories | 0.22.0 | 0.22.1 | Change |
| --- | ---: | ---: | ---: |
| 14 in languages this release hardly touches | 58.0 s | 57.9 s | −0.2% |
| erlang-otp | 46.2 s | 47.9 s | +3.6% |
| 15 large Python, JS/TS and Java projects | 194.5 s | 200.5 s | +3.1% |

In the last group app-revel-backend-ninja (+6.1%) and app-saleor-celery
(+3.4%) pay for the new Python object lookups, and ts-typeorm (+7.3% there,
+3.6% in a later run) for typed fields. Two repos of the corpus run are past
the max(10%, 1 s) runway: app-deerflow-langchain (7.9 → 9.1 s) and
app-druid-jaxrs (10.6 → 11.7 s).

The largest edge losses were read against source in 19 repositories before
the tag. Where a call site is left with no edge at all, the lost one was
nearly always a false match by name: Python's `set()`, `range()` and
`open()` bound to methods and functions of the tree, and Java's
`StringBuilder` to unrelated classes and test stubs.

### Compatibility

- **JavaScript and TypeScript graphs change.** Over 28 repositories about
  6,200 edges go from `medium` to `high`, 218 are new and 401 `medium` ones
  go, nearly all by-name guesses on objects of a library or on a class the
  receiver is not. Reading object members and `require` calls by path adds
  about 1,650 edges over 46 repositories and removes 1,890 guesses. Calls of a
  reassigned name move from `high` to `medium`, with the cause `candidates`.
  Array methods on a `T[]` value count as standard-library calls, so the
  `unresolved` count falls. Vuex edges carry the new resolver id
  `cross-file:vuex`.
- **Python graphs** lose `medium` edges from builtins and undefined names to
  same-named methods, and gain `medium` edges marked `guessed-type`, with the
  new resolver id `python-objects`.
- **Java graphs change, and slightly Groovy, Kotlin and Scala**: many
  `medium` edges become `high` and false edges to namesakes go. A few true
  edges on untyped lambda parameters go too: they had bound only because a
  package segment, or the method itself, has the parameter's name.
- **Inherited members overridden below** (twelve languages): over 65
  repositories, 13 `medium` edges are new and 20 go from `high` to `medium`.
- **Entry nodes with new names and ids**: routes of routers mounted at several
  prefixes or under a router that is itself mounted (one handler may have
  several entry nodes), Java and Kotlin routes written with constants, and
  Python tasks.
- **`--externals`** gives no library to some sites it named wrongly, and has
  the new evidence `inherited-member`.
- **`cgg-taint-trace`** reports more flows on the same graph and drops some
  false ones, so a stored list of findings changes. State reads are
  `mutation` steps with the `tracer` binding. Tracing took 9% more CPU time
  over 42 repositories; each stayed within the larger of 10% and one second.

## [0.22.0] - 2026-12-23

Calls reach the right one of several same-named functions in many more
languages. Types, imports, namespaces and base classes are now read in the
scope that wrote them, so a call that fanned out by name to every `get` in
the tree becomes one `high` edge, and a call into a library no longer lands
on an unrelated in-tree class. Go struct fields, C++ constructors, Kotlin
operators, TypeScript namespaces, C# top-level statements, VHDL and calls
between JVM languages gain edges they never had. cgg reads new kinds of
file for this: C# project files, `META-INF/services`, Ktor's
`application.conf`, `Gemfile`s. New framework rows cover C and C++ test
macros, CDI, Kotest, Jenkins shared libraries, ASP.NET pipelines, Unity,
Electron, Vue Router, WordPress, Rocket, Rails and Phoenix resource routes,
RSpec, swift-testing, Flutter and others. Three Java issues reported by
@agnello-noronha are fixed (#44, #45, #46). **Default graphs change in most
languages, and some callables and entry nodes have new names** (see
Compatibility).

### Added

- **Call resolution.**
  - **C++: a declared object calls its constructor.** `T x;`, `T x(1);` and
    `T x{1};` link to the constructor of `T` that takes the arguments, when
    the tree declares one (resolver `cross-file:construction`). `T y();`,
    pointers, references, `extern` declarations and class members make no
    edge. `new T` picks its class and overload the same way. Class
    declarations are recorded with their bases, so a base chain holds
    through a class with no methods of its own and through a macro class
    head (`class API Base : …`).
  - **C#: top-level statements are a callable, `Program.<Main>`.** Calls in
    a `Program.cs` written outside any type had no caller; they are now
    edges, and what they reach is live for `--dead-code`.
  - **Kotlin operators and infix calls have edges.** `a + b`, `a[i]`,
    `x in a`, `for`, destructuring, `by` delegates, `a shows b` and
    `value(x)` call the `operator` or `infix fun` of the receiver's type,
    extensions included (resolver `cross-file:operator`). Only a typed
    receiver binds; a use that binds nothing is not reported as unresolved.
    Such functions are never dead-code findings.
  - **Calls between Java, Kotlin, Groovy and Scala classes.** A receiver,
    field, construction or static import typed as an in-tree class of
    another JVM language binds its method, inherited ones included. Calls
    into Scala classes are not covered yet.
  - **PHP and Ruby: a local built by a construction has that class.**
    `$m = new Mid(); $m->go()` and `m = Mid.new; m.go` look the method up
    from `Mid`, through a class with no methods of its own, its bases and
    its traits. In PHP a closure's typed parameter and a `catch` variable
    are typed too, and an untyped receiver reaches the one method of the
    name (`medium`) when the tree has exactly one the caller may call.
  - **Python: attribute chains and dicts of objects.**
    `self.agents.writer.run` is followed through the fields the classes
    declare, and `AGENTS["w"].run()` or `AGENTS[name].run()` through the
    dict the tree builds, in the same file or imported. A key cgg cannot
    read links to each class the dict holds, up to `--fanout-cap`. All of
    these are `medium` at most.
  - **VHDL calls, instantiations and processes.** Each process is a
    callable (`top.rtl.p1`, unlabelled `top.rtl.process_at_<line>`). An
    entity reaches its architectures, and an architecture reaches the
    entity it instantiates as a component, directly (`entity work.x`) or
    through a configuration. Procedure and function calls are looked up
    from the process outward, then in the used packages, and overloads are
    told apart by argument count and formal names. `f(x)` that indexes an
    array makes no edge.
  - **Solidity `fallback()` and `receive()` are functions**, and the unnamed
    `function () payable` of older sources is `fallback`.
  - **Dart: a named local function is a node of its own**, as it already was
    in Scala and Swift. Closures stay part of the function they are written
    in.
  - **Starlark functions named as values are references**:
    `rule(implementation = _impl)`, and functions in lists, dicts and
    registrar arguments. They count as used in the dead-code report and are
    edges under `--reference-edges`.
- **Registrar handlers in more shapes.**
  - Wrappers are followed further (Python, JS/TS, Go): a wrapper of a
    wrapper (three deep), a wrapper method (`srv.addRoute("/x", h)`), and a
    caller that never imports the framework, which is judged by the file the
    registration is written in.
  - A route written as a constant of another file is read: Go
    `r.GET(routes.Users, h)`, JS/TS `app.get(ROUTES.users, h)`, Flask
    `add_url_rule(paths.USERS, …)`, axum `.route(paths::USERS, get(h))`, C#
    `MapGet(Paths.Users, h)`, PHP `Route::get(Paths::USERS, …)`.
  - Handler objects enter their methods under rules that listed none:
    gorilla/mux, chi and httprouter `ServeHTTP`, robfig/cron `Run`, Lambda
    for Go `Invoke`, Temporal's `RegisterActivity(&T{})`, Java Socket.IO
    listeners and Spring AI's `FunctionToolCallback.builder`. C#
    `MapHub<T>("/x")` and `MapGrpcService<T>()` enter the type argument's
    public methods; a hub's entries carry its route.
  - Java lambdas under a user `[[framework]]` registrar are minted as
    `handler_at_<line>` and entered, as in the other languages.
- **HTTP clients reach routes under mount prefixes the source computes.**
  - A prefix built from constants (`app.use(BASE + '/v1', r)`,
    `url_prefix=f"/{v}"`, `r.Group(apiBase + "/v1")`), of the file or of one
    it imports, is joined to the routes under it. New mount forms: koa-mount,
    a router after middleware, a Fastify plugin function of the same file,
    hapi `{ plugin, routes: { prefix } }`, gorilla
    `PathPrefix(…).Subrouter()`, axum `.nest`, actix-web `web::scope`, nested
    Ktor `route("/x") { … }`, and Rails `scope "(:locale)"`, served with and
    without the segment.
  - Prefixes carried by a project's own attribute are read: a C# class
    deriving `RouteAttribute` (`[ApiV1]`), and a Spring annotation carrying
    `@RequestMapping`.
  - The constant a client's URL starts with is read
    (`` fetch(`${BASE}/agent/${id}`) ``, `given().get(ROOT_PATH + "x")`), a
    default after `||` or `??` included. A base that is another host links
    nothing.
  - Rails request specs (`get "/users"`) are HTTP clients, and a Rails route
    also answers with a format on its last segment (`/users/1.json`).
  - A Phoenix `channel.push("event")` on a topic computed at run time,
    through `?.` or a field assigned with a cast, reaches the one channel
    module handling that event; it links nothing when several do.
- **C and C++ framework rows.**
  - Catch2 and doctest cases are entries: `cpp-test-macros` now enters
    `TEST_CASE`, `SCENARIO`, `TEMPLATE_*` and the other case macros, with or
    without the `CATCH_`/`DOCTEST_` prefix and inside
    `TEST_SUITE("…") { }`. `TEMPLATE_TEST_CASE` and
    `TEMPLATE_PRODUCT_TEST_CASE` bodies are callables.
  - `criterion-c` (C) and `unity` (C, C++) enter `Test`, `Theory` and
    `ParameterizedTest`; `RUN_TEST`, `RUN_TEST_CASE`, `setUp`, `tearDown`
    and the fixture macros. The file must include the library's header.
  - `linux-export` roots a symbol a Linux kernel file exports with
    `EXPORT_SYMBOL`, `_GPL`, `_NS` or `_NS_GPL`.
  - gtest: overrides of `testing::Environment` and `TestEventListener` are
    roots, and a fixture base written bare after `using ::testing::Test` is
    recognised.
- **.NET.**
  - C# project files' `using`s are read. `<Using Include="…"/>` items
    (`Static`, `Alias`, `Remove`) of a `*.csproj`, of the nearest
    `Directory.Build.props`/`.targets` and of the files those import count
    in every file of the project, and the namespaces the .NET SDK opens
    under `<ImplicitUsings>` (base, `.Web`, `.Worker`, Windows Forms, WPF),
    those of `<UseMaui>` and those a package adds (Orleans) are framework
    evidence. Conditions count as met and MSBuild properties are not
    evaluated.
  - ASP.NET pipeline members are entries: MVC filters (`IActionFilter`,
    `ActionFilterAttribute` and kin), `IMiddleware`, `IEndpointFilter`, view
    components, middleware named by `UseMiddleware<T>()` or
    `UseMiddleware(typeof(T))`, and minimal-API `MapFallback` and
    `Map("/path", h)`. The `Configure*` methods and the constructor of the
    class `UseStartup<T>()` names are live for `--dead-code`.
    `aspnet-minimal` and `dotnet-hosting` are also detected by the host a
    program builds (`WebApplication.CreateBuilder`,
    `Host.CreateDefaultBuilder`, …), for a scan that holds no project file.
  - Test harnesses: `[SkippableFact]`, `[AvaloniaFact]`, `[WpfFact]` and the
    like, Unity's `[UnityTest]`, `[UnitySetUp]` and `[UnityTearDown]`,
    MSTest's `*TestMethod` attributes, and an in-tree attribute deriving one
    of the framework's, whatever its name. xUnit `IAsyncLifetime` methods
    enter; constructors of test classes and of `IClassFixture<T>` types are
    live, as are the members that NUnit's `[TestFixtureSource]` and
    `[DatapointSource]` and MSTest's `[DynamicData]` name.
  - Unity: `AssetPostprocessor` and `EditorWindow` callbacks,
    `[SettingsProvider]`, `[Shortcut]` and `[InitializeOnEnterPlayMode]`;
    methods named in a string by `Invoke`, `InvokeRepeating`,
    `StartCoroutine` and `SendMessage` get a `low` edge (`unity-message`)
    from the caller.
  - `--dead-code`: callbacks of `IHostedLifecycleService`, EF Core
    `ModelSnapshot.BuildModel`, Avalonia's `ReactiveWindow<T>` and
    `ReactiveUserControl<T>`, WPF, WinForms and MAUI classes,
    `IValueConverter`, Godot's underscore overrides on any node type, and
    C# finalizers are live.
  - A `.razor.cs` file beside its `.razor` is a Blazor component even when
    it does not write `ComponentBase`.
- **Go.**
  - Cobra and Echo handlers written into struct fields are entries:
    `cobra.Command{RunE: run}` (also `Run`, `PreRun*`, `PostRun*`,
    `Persistent*`, `Args`, `ValidArgsFunction`), `cmd.RunE = run`, and
    `e.HTTPErrorHandler = f` (`IPExtractor`, `OnAddRouteHandler`). Function
    literals written there stay part of the function that builds the
    command.
  - Routers and jobs: gin `NoRoute`, `NoMethod`, `Match`; echo
    `RouteNotFound`, `Match`, `Pre`, `CONNECT`, `TRACE`; chi `NotFound`,
    `MethodNotAllowed`, `With`, `Connect`, `Trace`; fiber `Connect`,
    `Trace`; handlers given to `Group`; Temporal's `...WithOptions`
    registrations, local activities, child workflows, query and update
    handlers; Functions Framework `funcframework.Register*Function*`; and
    robfig/cron `Schedule`.
  - `[[framework]]` rules for Go types: `base_types` match the types a
    method's receiver embeds, at any depth (`Unimplemented*Server`,
    `Controller`); `interfaces = ["Update/0 Draw/1 Layout/2"]` enters the
    methods of every type that has them all; `fields = ["Command.RunE"]`
    enters functions written into a struct field.
  - `--dead-code`: `AppendText`/`AppendBinary`, TOML and BSON marshalling
    methods are live.
- **JVM.**
  - CDI observers, producers and disposers (Java, Kotlin): a method with an
    `@Observes`, `@ObservesAsync` or `@Disposes` parameter, or annotated
    with CDI's `@Produces`, is rooted by `cdi-observers` and
    `cdi-producers`. JAX-RS's `@Produces` is told apart by its import. A
    wildcard import (`jakarta.enterprise.inject.*`) is not read.
  - Kotest and Spek 2 (Kotlin): a spec is entered through its constructor,
    which holds its tests, and through its lifecycle hooks (`kotest`). A
    spec written as an `object` is not.
  - Jenkins shared libraries (Groovy): `def call(…)` of `vars/<name>.groovy`
    is the entry `/<name>` (`jenkins-shared-library`).
  - `META-INF/services` files are read: the no-argument constructor of each
    in-tree Java, Kotlin or Groovy class one names is a root.
  - Ktor modules named in `application.conf` or `application.yaml` are
    `lifecycle` entries (`ktor.application.modules`).
- **JavaScript and TypeScript.**
  - Vue Router guards (`beforeEach`, `beforeResolve`, `afterEach`,
    `onError`, `beforeEnter`) are entries.
  - React Router: the modules a framework-mode `routes.ts` names are
    entries; `loader`/`action`/`lazy` methods of route objects are dead-code
    roots.
  - Electron: app, window, `webContents`, `autoUpdater` and `powerMonitor`
    events, `app.whenReady().then(fn)`, `protocol.handle`,
    `globalShortcut.register`, tray events and menu `click` handlers.
  - Nuxt plugins and route middleware, Remix root files, SvelteKit form
    actions, `fallback` and parameter matchers are entries, as are AdonisJS
    dotted strings (`'UsersController.index'`) and `router.resource`.
- **PHP.**
  - Docblock annotations (`@Route(…)`, `@ORM\PrePersist`, `@test`,
    `@before`, `@Given` and the like) written directly above a method count
    as its attributes. Class annotations are resolved through the file's
    `use`.
  - New rows: `behat`, `laravel-queue`, `laravel-queue-hooks`,
    `laravel-model`, `laravel-factory`, `laravel-resource`, `symfony-form`,
    `symfony-security`, `symfony-kernel`, `wordpress-widget`; Bref's
    websocket and Kafka handlers; `FunctionsFramework::typed`; and
    `phpunit-vendor`, for test classes on Codeception, Drupal and vendor
    `*TestCase` bases.
  - WordPress callbacks in a fixed argument (`add_menu_page`,
    `register_setting`, `add_meta_box`, `register_block_type`, … 27
    functions) are entered under the slug or id beside them.
- **Rust.** New rows `rocket-launch`, `rocket-fairing`, `rocket-guards`,
  `rustler`, `mlua`, `ctor` and `embedded-interrupt`; tide routes
  (`app.at("/x").get(list).post(add)`); `ffi-export` covers `#[pymodule]`,
  `#[pymodule_init]`, neon and `proc_macro*`. test-strategy `#[proptest]`
  and iai-callgrind `#[library_benchmark]`/`#[binary_benchmark]` are
  entered; rstest `#[fixture]` is a test root, no longer a production one.
- **Python.** Sphinx extensions (`setup`, `app.connect`, `app.add_role`) are
  framework entries.
- **Ruby and Elixir.**
  - Rails routes are expanded. `config/routes.rb` and `config/routes/*` are
    read scope by scope: `resources`/`resource` with `only:`, `except:`,
    nesting, `concerns`, `member` and `collection`, `namespace`, `scope`,
    `to:` and `=>`. An entry is made only for an action the controller, or an
    in-tree base of it, defines. `update` is entered as both `patch(…)` and
    `put(…)`.
  - Phoenix and Plug routers are expanded: `resources`, `scope` aliases,
    `forward` and `to: Mod`. A plug is entered at `init/1` and `call/2`. A
    `forward` carries its scope: `forward("/api/f")`.
  - Hanami, Roda, Padrino, Rake, RSpec and Minitest blocks are entries:
    action `handle` methods, route blocks with their full path,
    `task("db:seed")`, and the examples, hooks and `let`/`subject` blocks of
    spec files.
  - A `Gemfile`, `gems.rb` or gemspec is evidence of a framework, so Grape,
    Padrino, Sidekiq or Rake counts where no file requires it.
  - `project`, `application` and `cli` of a Mix project are roots.
- **Swift.** Attributes are recorded, with rows for `@Test` and suite `init`s
  (`swift-testing`), `@IBAction`/`@IBSegueAction` (`interface-builder`),
  `@main` (`swift-main`) and `@_cdecl` (`swift-ffi-export`). `aws-lambda`
  knows runtime 2.x: closures given to `LambdaRuntime` and
  `LambdaManagedRuntime`.
- **Dart.** Flutter, Flame and Bonfire callbacks are roots in classes whose
  bases reach one of the library's types, and so is a parameterless
  `toJson()` where `dart:convert` is imported.

### Changed

- **Dead code: a function of an object its file also uses as a value**
  (`register(options)`, `api[key]`, `export default {…}`) is reported at `low`,
  with the evidence `held-by-passed-object`. What such functions, and object
  members written as arrows or `function`s, call is not reported dead because of
  them.
- **A bare call in C++ follows unqualified lookup.** The members of the
  caller's class come first, then those of its in-tree bases, then the
  functions of the innermost enclosing namespace; what those hide is no
  longer a candidate, and the choice is made before the fan-out cap. A
  member of an unrelated class is no longer a target when the tree declares
  every class and base around the caller (`time(nullptr)` bound a
  `DTime::time`). Moving a declaration into a header does not change the
  edge. `using A::f;`, `using namespace B;` and `inline namespace` apply in
  their own namespace, class or block; two directives that bring one name
  leave the call `medium`.
- **A C++ receiver of a type the tree never names calls nothing in it.**
  `QString s; s.append(…)` bound any in-tree class's `append` by name
  (`medium`, `guessed-type`). It now makes no edge, unless a class of the
  tree derives from that type. Template type parameters, receivers of no
  known type, and `->` on a smart pointer whose pointee was not read keep
  their guess.
- **C and C++ macros and functions defined in several `#if` branches link to
  each definition**, `medium` with cause `preprocessor`. The last one was
  bound at `high`. Calls in the bodies of such macros are linked too, up to
  eight definitions. A prototype that several files define is not `high`
  either, unless exactly one of the bodies is in the same directory.
- **PHP copies of a class are told apart by namespace.** A same-named class
  in a namespace the caller does not see is no longer a target. Such a call
  used to bind the nearest or the last copy, some of them at `high`.
- **PHP magic methods are roots of the dead-code report.** `__toString`,
  `__call`, `__get` and the rest are called by the engine. `__construct` is
  a root only where a container or `new $class` builds the class (rule
  `php:container-constructor`).
- **Ruby: a local holding a library's object no longer matches by name.**
  `page = Nokogiri::HTML::Document.new; page.title` used to link to any
  in-tree `title`.
- **Calls inside spec blocks belong to the block (Ruby).** A call that only
  its name ties to a method of the app (`status.mentions`) draws no edge and
  is recorded as `candidates-in-other-files`. The dead-code report still
  counts it as a use.
- **JSON metrics describe the document.** After `--filter`, `-n`, a path
  query or an exclusion, `metrics` counts the callables and edges emitted
  (also by language and by confidence); the whole run's are under
  `metrics.before_query`. The file, unresolved, stdlib and external counters
  and the timings are the whole run's in both places.
- **cgg-taint-trace** states in its README and `limitations` how deep a
  `global:` selector sees: three segments after the root, then `.*`
  (`cfg.a.b.c.d` is matched as `cfg.a.b.c.*`). The behaviour is unchanged;
  the texts disagreed.
- **Framework gap texts and notes match what cgg does.** 42 `gap:` strings
  in the framework coverage table no longer send you to grep for entry
  points that a rule finds or that dead-code analysis already keeps, and the
  README limitations, language notes, parity matrix and skills were
  re-checked.

### Fixed

- **Calls through a JavaScript or TypeScript object namespace resolve.** With
  `const api = { load() {…}, save: () => {…}, del: function () {…}, dep }` at
  module level, `api.save()` and `api.del()` were filed as external calls and
  what their bodies call had no caller; `api.load()` and `api.dep()` were
  by-name guesses. Every function the object holds is now a callable, and a call
  through the object is `high`: in the same file, through `import { api }`,
  `import * as ns`, a default export, and `module.exports`/`exports`, nested
  objects and names held under a key (`fixtures: utils.fixtures`) included. It
  is `medium` when something may have replaced the function: the binding or the
  key is assigned again, a spread or a computed key comes after it, or the
  object goes to `Object.assign`.
- **`const { save: store } = require('./a')` keeps the name it imports.** Calls
  through the renamed local had no edge.
- **`const { load } = this; load()` binds the method** in JS and TS; it was
  refused as `shadowed-by-local`.
- **A JavaScript class field `a = new A()` is typed**, as it is in TypeScript.
- **`__mocks__/<package>` no longer answers for the package outside tests.**
  A production `import { Freeze } from 'react-freeze'` was bound at `high` to
  the Jest mock of that name.
- **SvelteKit form `actions` written as arrow functions are entry points.**
- **Types and scopes, several languages.**
  - A local is no longer typed by another function's local of the same name
    (#44). In Java, Python, Groovy, C# and Kotlin the file's last
    declaration of a name typed every use of it, so `context.setTopic()` on
    a `JobContext context` was read as a call on the
    `StandardEvaluationContext context` of another method: a false library
    call and a lost in-tree edge. A receiver now takes the type of the
    binding in scope at the call, in the graph, `--include-external` and
    `--externals` (whose file-wide reading was wrong in JS/TS too). Reported
    by @agnello-noronha.
  - A base class from outside the tree no longer binds an unrelated in-tree
    class of its name at `high`. `interface Lazy<T> extends Supplier<T>` with
    `import java.util.function.Supplier` sent `lazy.get()` to any in-tree
    `Supplier`. Every base is now read in the scope that wrote it: its
    import, its package or namespace, then wildcard imports. An edge through
    a base of unknown origin is at most `medium`. Java, Kotlin, Groovy,
    Scala, C#, C++, PHP, Ruby, Python, JavaScript, TypeScript and Dart;
    Swift still reads a module-qualified base by its bare name.
  - A call on a field of a library's type no longer binds to an unrelated
    method of the tree. With one `send` in the tree,
    `this.kafkaTemplate.send()` got a `medium` edge to it, while
    `kafkaTemplate.send()` was refused. Java, Groovy, Scala, C#, Dart,
    Swift, TypeScript, JavaScript and Python; Kotlin and PHP were already
    right.
  - Nested and package-qualified local types name one class: `A.B x = …`,
    `Map.Entry<K, V> e` and `com.x.Foo f` type Java locals, fields and
    parameters, and the variables of an enhanced `for`, a `catch`, a `try`
    resource, a pattern and a typed lambda parameter. The same for Kotlin,
    Groovy, Python (`x: A.B = make()`), Go (`var x *a.B`) and C# `foreach`,
    `catch`, `is`, `out` and `using` variables.
  - A local copied from a field has the field's type: `var x = this.d;`,
    Kotlin `val d = d ?: return`, Swift `if let d = self.d`, PHP
    `$x = $this->d` (when written once), and the like in Groovy, C#,
    JavaScript (`const`), TypeScript, Python, Rust and Go (a copied
    parameter), inherited fields and copies under the field's own name
    included. `load = self.load; load()` calls the method, also in JS/TS; it
    bound a function `load` of the file at `high`.
  - A function declared inside another is called only from its own block
    (Kotlin, Rust, Scala, Swift, Dart). It used to answer calls elsewhere in
    the file and, in some of them, in other files.
- **C and C++.**
  - `::f()` starts at the global scope. It bound the caller's own member or
    another namespace's function at `high`; `::close(fd)` in `File::close`
    was a call to itself. An external one now makes no edge.
  - Lambda parameters are typed, and so are range-`for` variables, `catch`
    parameters and `T x(a, b);`, each in its own scope. A call could bind
    the class of the outer variable they hide at `high`. Smart-pointer
    parameters are read through `->`.
  - A type alias is read in the scope that declares it, and is `medium`
    where the arms of an `#if` disagree. A typed receiver whose class name
    belongs to two classes of the tree is `medium`, not `high`.
  - A `.h` of plain structs with inline methods is read as C++: member
    functions, constructors, reference and defaulted parameters, `operator`
    functions and `class X;` now decide, over the first 256 KiB instead
    of 8. An inline-assembly `::`, or a `#include <cstdint>` or `using`
    under `#ifdef __cplusplus`, no longer makes a C header C++.
  - Macro bodies reached through an include root (`<lib/x.h>`) are read when
    one file of the tree matches the path, and a call that a macro's body
    wraps in another macro (`unlikely(f(x))`) is linked when that macro
    evaluates its arguments.
  - Function values (`--reference-edges`, `--dead-code`; Objective-C too):
    `(DL_FUNC) &f`, Objective-C message arguments and the arguments of
    ALL-CAPS macros (`RUN_TEST(f)`, `medium`) are recorded. Enumerators,
    object-like macros, constructors, non-static members named bare,
    parameters and locals handed to a registrar, and a `@selector` naming a
    `@property` no longer are.
  - Code under `#if 0` is entered by no framework rule (C, C++,
    Objective-C). Line numbers after a rewritten C++ macro no longer drift
    by a line or two, a call under a comment ending in a full stop is no
    longer read as a member call, and `doctest::skip()` in a case's
    arguments no longer links to in-tree functions named `skip`.
- **C#.**
  - A type name is read in the scopes it is written in: the enclosing types
    and their bases, then each enclosing namespace with the `using`s in its
    body, then the file's. A `using` inside a `namespace` body no longer
    opens its types to the rest of the file, where it could bind another
    namespace's class at `high`, and a call on a type that only a package
    declares no longer binds an in-tree class of the same name. A type told
    apart from its namesakes by those scopes binds at `high`.
  - `global using` works in every form (`global using static N.T;` was
    recorded as a namespace of that name), counts as evidence for
    frameworks, MediatR and test harnesses in the project's other files, and
    stops at its project: the nearest directory at or above the file with a
    `*.csproj`. It used to apply to every C# file of the run.
  - `using static N.T;` reaches a type of a file-scoped `namespace N;`, and
    a source file that projects compile through a `<Compile Include>` link,
    and that lies under no project, has those projects' `using`s.
  - Framework base types and attributes count only in files that can see the
    framework, and not when the tree declares a type of that name: an
    in-tree class named `Hub` is no longer a SignalR entry point.
  - XAML `Click="{x:Bind Go}"` enters `Go` whatever its parameters are.
  - `--dead-code`: accessors of controllers, ABP services, hubs, gRPC
    services and grains, and `override`s of members that only a framework's
    base class declares, are live; ABP's `DbContext`, repository,
    interceptor and definition-provider bases are recognised. A bare
    attribute caps the finding at `medium` when a framework is among the
    file's several outside `using`s.
- **Go.**
  - A call through a struct field reaches the field's type. `s.db.Get()`,
    `x := s.db; x.Get()`, `s.a.b.Get()` and `pkg.Var.field.Get()` used to
    fan out by name to every `Get`, or stay unresolved. They now bind at
    `high` to the one method Go selects, across packages and through
    pointers, embedded structs, generic structs and aliases of the tree; a
    field of interface type binds the interface's method.
  - A promoted method binds at `high` to its shallowest declaration
    (`medium` when an embedded type outside the tree sits nearer).
  - A receiver of a dependency's type binds nothing in the tree:
    `s.client.Do(req)` on an `*http.Client` field no longer reaches an
    unrelated `Do`. Neither does a call of a function held in a field
    (`s.hook()`), which the audit records as `shadowed-by-local`.
  - A job wrapped in `cron.FuncJob(f)` is entered in a call with no route
    string.
- **Java, Kotlin and Groovy.**
  - Java `new C(1)` for a class of the same package was silently dropped
    when the calling file held no import line, and was only `medium` when it
    held one. This bug is in 0.21.0 and earlier. The class is now found the
    way Java finds it (a member type of an enclosing class or one it
    inherits, a single import, the same package, a star import) and the edge
    is `high`.
  - `new Outer.C()`, `new p.C()` and constructions of an inherited member
    class or one brought by `import static p.Outer.C` reach that class's
    constructor (Java, Groovy). `C.make()` reads the class in the same order
    in Java, Kotlin and Groovy. A class nested in another class of the same
    file is no longer constructed, at `high`, from outside it, and Java
    `new Tuple(a)` beside a static method `Tuple(a)` reaches the
    constructor.
  - `import a.b.*` binds like a named import. A class two packages declare
    gave a `medium` edge to each. `new J()` binds the class in scope across
    JVM languages, where a same-named class of the caller's own language in
    another package took the edge at `high`.
  - A renamed import binds what it imports: Kotlin `import a.b.f as g` gave
    no edge, and `import a.B as C` could bind another package's `C` at
    `high`. Groovy `import a.F as G`, `import static a.F.s as t` and
    `import static a.B.*` resolve too.
  - Kotlin names of the same package bind by scope: a bare call or an
    extension on a typed receiver reaches the package's other files without
    an import, at `high` when one visible candidate is left and nothing
    could hide it. An import of one name (`import b.dup`) no longer opens
    the rest of its file, and `import b.*` comes after the package.
  - A Kotlin extension binds only a receiver it can take: `s.ext()` on a
    `String` no longer reaches `fun Int.ext()`.
  - Kotlin top-level values type their uses in other files, `typealias`
    return types are read as the aliased type, overloads are told apart by
    named arguments and trailing lambdas, declarations sharing a line are no
    longer lost or given the wrong owner, and getters on the line after
    their property, members of an enclosing class, `X.Companion.m()` and
    `Foo()::m` resolve to their declarations.
  - Groovy fields typed as Java classes bind the class's method (`j.only()`
    on a field `J j`), and a call on a type from outside the tree is
    external instead of a guess by name.
  - A Java accessor read as a property from Groovy or Kotlin was dead code
    at `high`. `d.size` now caps `getSize()`, `isSize()` and `setSize(x)` at
    `medium`.
  - Constructors of classes the host builds are no longer dead code: an
    Android component, JAX-RS provider, Spring callback bean, servlet,
    Quartz job, Lambda handler or Cloud Function.
  - Spock features named by an identifier are entered when the method holds
    a `given:`, `when:`, `expect:`, … block in a class deriving
    `Specification`, and specs deriving an in-tree Spock base are entered,
    features and `setup`/`cleanup` alike. Geb's `GebSpec` and
    `GebReportingSpec` count as Spock bases.
- **JavaScript and TypeScript.**
  - Calls through a TypeScript `namespace` bind. `A.B.f()`, `P.f()` through
    `import P = A.B`, `new A.B.C()` and the static call `A.B.C.m()` bind the
    namespace's own callable at `high`: in the same file, through an ES
    import or re-export, and between script files of one package that reopen
    a global namespace. A bare `f()` inside a namespace binds the innermost
    namespace's `f`; one outside no longer does. A member that is not
    exported does not bind from outside, and a value named like the
    namespace hides it. A variable typed by a class a namespace holds
    reaches that namespace's class.
  - Constructors only a DI container calls are no longer dead code in
    NestJS, nest-commander, InversifyJS, TypeDI, tsyringe, Ts.ED and Midway.
    Only the constructor is rooted; an unused method of the class still
    reads as dead.
  - Vue component members are no longer dead code. `methods`, `computed` and
    `watch` functions of a component object in a `.js`/`.ts` file are
    rooted, unused ones included, because the `.vue` templates that call
    them are still not parsed.
  - hapi and Fastify `route({ method: 'GET', … })` objects carry their
    method, so a GET and a POST of one path are two nodes.
  - Angular templates: `store.save()` reaches `Store.save` when the
    component declares `store` as a `Store` (a field, a constructor property
    or `inject(Store)`); calls after a pipe or with a `$event` path are
    read.
  - Module-CDN specifiers name their package: `https://esm.sh/hono@4`,
    `https://deno.land/x/oak@v12/mod.ts`, `npm:` and `jsr:` specifiers count
    as an import of it, as does `require('fastify')()`.
  - Test harnesses are detected on better evidence: zod's `.describe()` is
    no `js-test-globals`, `bun:test` no `bun-serve`; `.mocharc.json` and
    `jest.config.json` count; `Deno.serve` is read; a TypeScript file sees
    the test harness or router its JavaScript twin proves.
- **Rust.**
  - A `use` inside an inline `mod` no longer leaks to the whole file. With
    `mod tests { use super::other::helper; … }` in a file that defines its
    own `helper`, every `helper()` of the file bound `other::helper` at
    `high` and the real one read as dead. An inline module now sees its own
    items, its own `use`s and what its globs bring, nearest first.
  - `super::f()`, `self::f()` and `crate::x::f()` are read from the module
    the call is written in and bind at `high`. A type the file `use`s beats
    a same-named one its own crate re-exports.
  - An imported function with `#[cfg]` twins binds all of them at `medium`,
    not one picked by indexing order at `high`.
  - A bare name of another module needs a `use`, a bare call to a name
    imported from a crate outside the tree is external, and a call on a
    variable declared with a builtin type no longer reaches another type's
    method of the name. `use a::f as g` no longer binds a `g` of another
    inline module at `high`.
  - A dependency renamed in `Cargo.toml` (`foo = { package = "bar" }`) is
    followed to its crate. Tuple `let` bindings are typed, as are
    `let Some(x): Option<T>` and patterns over method chains.
  - tonic services under a bare `#[async_trait]` are entered, not only those
    under `#[tonic::async_trait]`, and frameworks used only through paths
    (`#[tauri::command]`, `rocket::build()`) are detected without a `use`.
- **Python, PHP and Ruby.**
  - Python: `request.GET.get(…)` with an unannotated `request` is the
    framework's in a file importing Django, Django REST framework,
    Starlette, aiohttp, Sanic or Pyramid, and `opts.get(…)` with `opts={}`
    is the container's. Neither casts dead-code doubt on an in-tree `get`
    any more.
  - Python: a class written in a package's `__init__.py` is found by the
    import that names it when bases are read. A dead-code hook of an outside
    base is `medium`, not `high`, when the tree has a namesake of the base.
  - Ruby: a hash key typed a local. In a `def` without parentheses,
    `k = K.new(k: 1)` read `k:` as a typed parameter, and calls on `k` were
    lost.
  - A Sphinx `app.connect("event", f)` was labelled `django-hooks`.
  - PHP: several `namespace` blocks in one file each resolve their own names
    and `use` imports, `namespace { … }` is the global one, and
    `use function` and `use const` inside a group are read by name. A
    trait's method comes before the inherited one, also for `parent::m()`.
    Import case is ignored when a framework is detected.
  - WordPress handler strings and page titles are no longer taken as routes.
- **Scala, Swift and Dart.**
  - A variable has the type of what it is declared with. A local, field or
    file-level variable built in place (`new Db()`, `Db()`, `Db.named()`),
    from a call (`make()`, `try await make()`) or from a member of a type
    (`Db.shared()`, `Db.inst`) types the calls made through it at `high`;
    they fanned out by name.
  - A call on a chain of members of a type is typed: `Db.shared.get()`,
    `App.shared.store.save()` and `Config.db.get()` made no edge or fanned
    out by name. A chain that starts at, or passes through, a type from
    outside the tree (`URLSession.shared.resume()`) reaches nothing in it.
  - Scala: imports are read one name at a time, so `import a.F.{s => t}`
    makes `t()` a call of `s`, and `--externals` no longer names a library
    `akka.actor.{ActorRef,ActorSystem}`. `Foo(args)` calls the `apply` the
    companion declares when it takes those arguments, instead of the class's
    constructor. A class with no members passes on what it inherits.
  - Swift: a file-level `let` or `var` types its readers in the module's
    other files unless it is `private`, `if let d` and `guard let d` keep the
    type of what they unwrap, and a value of `typealias G = F` is an `F`.
  - Dart: a value of a type from outside the tree calls nothing in it. With
    `import 'package:http/http.dart'`, `Client().get()` no longer reaches an
    unrelated `Client.get`. `show`, `hide`, `export` and `part` are
    followed; where a file that may declare the type is missing, the earlier
    reading stays.
- **Shells, R and PowerShell.**
  - Bash calls inside `$(...)` in arguments, `local`/`declare`/`export`
    values and redirections are calls. Functions handed to `trap`,
    `complete -F`, `bind -x` and `compdef` are no longer dead code.
  - Includes written through a variable resolve: `source "$DIR/x.sh"`,
    `$(dirname "${BASH_SOURCE[0]}")/x.sh`, R `source(file.path(…))`,
    PowerShell `. "$PSScriptRoot\x.ps1"`, `. (Join-Path …)` and
    `Import-Module "$PSScriptRoot\M.psm1"`. A directory only known at run
    time gives a `medium` guess at the nearest match. A Bash or PowerShell
    file with no resolved include reaches the tree's one function of an
    unmistakable name at `medium`.
  - PowerShell scope prefixes are no part of a name: `function
    script:Get-X` defines `Get-X`. `FunctionsToExport` in a `.psd1` and
    `Export-ModuleMember -Function`, patterns included, root the functions
    under the module's directory. A bare `*` names none.
  - R: the files of a package bind each other. The files beside a
    `DESCRIPTION` are one namespace, in `Collate` order, and `pkg::f` and
    `pkg:::f` bind an in-tree package's function or nothing, not any `f`.
- **Functional languages.**
  - OCaml names resolve by scope, module path and `dune` library. `Mod.f`,
    `include M`, `module X = M`, local opens and submodules reach the
    function they name; they bound nothing before. A name an `.mli` or a
    signature leaves out is not visible through its module.
  - Julia: `Mod.f()` binds the module's function, `include("file.jl")` is
    followed, `export` lists are read, and nested, relative, aliased and
    re-exported module paths resolve, as do packages under `src/`. Bare
    calls follow the module's scope: `using ..Foo` brings only what `Foo`
    exports, a submodule no longer sees its parent's functions, and `using`
    and `import` bind only the module they are written in.
  - F#: a name defined in several modules of one file binds the one its
    `open` brings into scope, not the last one written (a wrong `high`).
  - Elixir: `use M` calls `M.__using__/1`, and `use M, :controller` also
    `M.controller/0`, when the tree declares them. A remote call `MyWeb.f()`
    inside `MyWeb.Page` no longer reaches `MyWeb.Page.f`, and a module's own
    function wins over one a `use` brings; both were wrong at `high`.
- **SQL.**
  - Calls bind by schema, across files, and by overload. A bare call to the
    only procedure of that name in another file makes an edge (`medium`). A
    written schema is respected: `EXEC other.Shared` no longer binds
    `one.Shared`, also from embedded `EXEC SQL CALL` and from SQL text in
    host code, while a schema-qualified call to the one definition of that
    name is `high`. A bare call prefers the caller's own schema, then
    `dbo`/`public`. Overloads narrow by argument count; what stays ambiguous
    is `medium`.
  - Triggers call their function: `EXECUTE FUNCTION|PROCEDURE f()` makes the
    edge and no longer invents an external named `PROCEDURE` or `FUNCTION`.
    `CONSTRAINT`, `EVENT` and `TEMP` triggers are callables too, and
    triggers are roots for `--dead-code`.
- **Objective-C, Apex, Perl, Solidity, Fortran, CMake and Zig.**
  - Objective-C `[self m]` was `high` when a subclass overrides `m`. The
    site is now `medium`, with a `medium` edge to each override. Delegate
    methods named after a short keyword need the argument Cocoa passes, and
    `testX` methods need an `XCTestCase` base.
  - Apex calls ignore case (`UTIL.FMT()` reaches `Util.fmt`) and reach
    inherited members, the constructors of other classes and the declared
    type of `this.field`, of a call's result and of a loop variable;
    `--dynamic-dispatch` links an interface's methods to their
    implementations. `global` and `webservice` members are public and a
    member with no modifier is private; both read as `internal`.
  - Perl subs carry the bases of their package (`use parent`, `use base`,
    `@ISA`, `extends`, `with`), so the callbacks of a `Plack::Middleware`, a
    `Mojolicious::Plugin` and a `Catalyst::Controller` are not reported
    dead.
  - Solidity modifiers are called: `function f() onlyOwner` reaches
    `onlyOwner`. A bare call reaches a contract's function or modifier only
    when the two contracts are related by inheritance.
  - Fortran, VHDL and CMake command names ignore case: `CALL FOO()` binds
    `subroutine foo`. Displayed names keep the spelling of the definition. A
    Fortran program after a module no longer carries the module's name.
  - Zig members are called through their container, so two containers with a
    same-named `init` in one file are told apart. `self`, `@This()`, nested
    containers and structs returned by type functions resolve, and values of
    a generic's instance are typed: `var l = List(u8){}` binds `l.append()`
    to `List.append` at `high`. A call chain is typed by its last call, and
    a call on a value from outside the tree no longer binds a same-named
    function in it.
- **Entry points of programs are no longer reported dead**: a Fortran
  `program`, F# `[<EntryPoint>]`, Clojure `-main`, Julia `julia_main`, Zig
  `WinMain`/`wWinMain`/`EfiMain`, a Solidity `constructor`, a Verilog module
  without ports (a testbench), and VHDL processes, architectures and
  testbenches. An unused VHDL entity gives one finding, without its
  architecture.
- **Routes and channels.**
  - A data helper over an HTTP client is no route registration.
    `function save(d) { return axios.post(url, d) }` made its callers'
    arguments handlers of Express, Fastify, Hono or Gin.
  - A Laravel `Route::group([...])` whose options hold a nested array before
    `'prefix'` lost its prefix, and an apostrophe in a comment inside a
    group lost the group.
  - `from app import users, items` followed neither router to its file.
  - A router's own prefix is kept under its mount. FastAPI
    `APIRouter(prefix="/users")` mounted with `prefix="/api/v1"` was named by
    neither prefix (`get("/me")`); it is now `get("/api/v1/users/me")`, in
    one file, across files and through a router in between, and a client call
    to the bare `/me` no longer links to it. The same holds for koa-router's
    `prefix` option and `.prefix()` and for Hono's `basePath`, neither of
    which was read before. In Flask the prefix given to `register_blueprint`
    replaces the blueprint's own.
  - Python mounts: one that names one of several routers in a file no longer
    prefixes the others, a helper that mounts its parameter
    (`def scoped(app, router): …`) mounts what each call in the file hands
    it, and `from x import router as admin_router` is no longer taken for the
    source of a parameter called `router`.
  - Two JAX-RS methods of one class on one path no longer count as two
    routes, which dropped every client reaching them through a base address.
    A JAX-RS client proxy interface is no longer taken for a server.
  - A route mounted only under a prefix the tree does not state is no longer
    linked by the path its file writes.
  - Phoenix routes to an action name several controllers share enter the
    controller the route names, and a REST-named Rails action that `only:` or
    `except:` leaves out no longer gets an entry, unless another route
    reaches it.
  - Swift `aws-lambda` entered the `handle` of any type in the file; the type
    must now conform to one of the runtime's handler protocols.
- **`--externals`.**
  - A leaf keeps its name when the tree has an unrelated method of the same
    name (#45). With any `isEmpty` in the tree, `CollectionUtils.isEmpty`
    became `isEmpty`, and calls into different classes of one library shared
    a leaf. The site is now read from its import or receiver first, in every
    language; `resolver-refusal` is the evidence only when nothing else
    names the site. Reported by @agnello-noronha.
  - A call through `this.field` is attributed like the same call through
    `field` (#46), also when the tree has a method of the called name. New
    here too: C# fields whose type one outside namespace supplies, JS/TS
    fields built from a destructured `require`, and PHP fields built in a
    constructor that promotes a parameter of that type. Reported by
    @agnello-noronha.
  - A chain stops at a member of another type.
    `Path("a").stem.casefold()` is no longer pathlib's: such a site is
    `unattributed` unless the member is known to hold the library's own type
    (`p.parent.mkdir()`).
  - `const { a: b } = require('m')` names `m`'s `a`, not `m.b` (JS/TS).
    External leaves, under `--include-external` too, hold no receiver
    expression, literal or argument.
  - One call is one external site. A curried application (Nix, F#, Scala)
    and a Perl call (`POSIX::floor(1)`, `system "ls"`, `&log(1)`) were
    recorded two or three times.
  - `global::X` and `X` are no longer two C# libraries, and a file's only
    written `using` is no longer taken for the library behind every call
    when its project opens others (Moq's `It.IsAny` was reported as EF
    Core's).
  - The receiver decides a SQL call's library when a file imports several
    that share a method (`execute` of sqlite3 and psycopg2). Driver calls
    behind an error-only import are labelled when the receiver is a driver's
    own object (`cursor.execute(q)`); SQLAlchemy sessions are still not. An
    in-tree edge guessed from the called name alone no longer hides a SQL
    site, `QueryRow("")` is no SQL site, and two Ruby heredocs opened on one
    line each keep their own text.
- **Files outside the tree.**
  - Extraction reads only files the walk admitted. XAML, Razor and Godot
    markup beside a C# file, package manifests (`package.json`, `go.mod`,
    `Cargo.toml`, tsconfig, Deno, pubspec), the C++ sibling of a plain `.h`
    and the files of a Salesforce LWC or Aura bundle were found by asking
    the file system, so an ignored file, or a symlink to a file outside the
    tree, was read. Manifests and markup have a 2 MiB cap.
  - Lookups above the scan root are bounded. A scan of a subdirectory still
    takes its package name and import aliases from the manifests above it,
    but only up to the directory holding `.git`, and only from regular
    files. A tsconfig's relative `extends` stays inside the same repository,
    and its cycles and fan-out are bounded.
  - A discovered `cgg-deadcode.toml` that is a symlink out of its
    repository, or larger than 4 MiB, is refused with a message naming
    `--roots`. A parse error could print a line of the file it pointed at.
  - `--rollup-by package` no longer reads the project name from a symlinked
    manifest.
- **Node: `analyze()` rejects on a wrongly typed argument** instead of
  throwing before it returns a promise.
- **cgg-taint-trace.**
  - It no longer analyses most of a tree around one source. It took every
    function connected to a source and a sink in either direction of the
    call graph. It now analyses the functions holding a source, what they
    call, and the callers the source's data really reaches while a sink can
    still be met. Nothing is dropped for size.
  - A flow of its own is reported for each file when two files hold
    same-named callbacks at the same line; only one was.
  - A source and a sink inside a JavaScript or TypeScript callback that has
    no node in the graph are found, and closures written in module code are
    followed. The report still says `complete: false` for the missing node.
  - A TypeScript method declared without a body inside a function is no
    longer analysed as a second name of that function, and the calls of a
    chain that start at the same byte (`a.b().c()`) no longer take each
    other's response and boundary edges.

### Compatibility

- **Callables with new names.** Ids hash the qualified name, so a saved
  graph or stored id does not match a new run for these, and an anchored
  `--filter` needs the new name.
  - **TypeScript namespaces**: callables inside a `namespace` are named by
    their path, `A.B.f`, `A.B.C.m` and `A.B.C.constructor`, where they were
    `f`, `C.m` and `C.constructor`. `--filter 'f$'` still matches; `'^f$'`
    needs `'^A\.B\.f$'`.
    `declare module 'lib'` adds nothing.
  - **Callbacks that start on one line**: two or more minted closures on a
    line are `handler_at_<line>_<col>` (1-based byte column); they shared
    one name before. A closure alone on its line keeps `handler_at_<line>`.
    Rust `async_at_` and `closure_at_` follow the same rule.
  - **C#**: top-level statements are `Program.<Main>` (the compiler's
    `<Main>$` without the `$`, which `--filter` reads as an anchor). With
    `--module-scope-calls` these calls no longer come from
    `<module>:Program.cs`.
  - **PowerShell**: a function declared with a scope prefix loses it in
    every output, so `global:X` is `X`.
  - **OCaml**: a function in a submodule is `Inner::f`, was `f`.
  - **Rust**: integration-test modules under `tests/<dir>/` are named by
    their directory.
  - **C and C++ tests**: a case with only a description is
    `<MACRO>_at_<line>`, as `TEST_CASE_at_42` already was, now for the
    prefixed and `TEMPLATE_*` macros and inside `TEST_SUITE` too. Criterion
    cases are `suite::case`, its parameters `suite::case_param`. Unity
    fixture macros use Unity's own names: `TEST_SETUP(Led)` is
    `TEST_Led_SETUP`, and a group runner once named `Led` is
    `TEST_Led_GROUP_RUNNER`. gMock `ACTION*` and `MATCHER*` bodies are named
    by their first argument. Names of C++ callables after a rewritten macro
    can change with the corrected lines.
  - **Zig**: members carry their container's path. `free` is
    `Tree.Node.free`, `append` of `fn List(T) type` is `List.append`, and a
    function in a struct local to `run` is `run.S.cb`.
  - **VHDL**: `rtl` is `top.rtl`, `rtl.inc` is `top.rtl.inc`, and `tick` of
    a package body is `my_pkg.tick`. The edge between them now runs from the
    entity to the architecture.
  - **Fortran**: units after an `end module` lose the wrong module prefix.
  - **JavaScript and TypeScript objects**: functions of a module-level object
    are named by their path, `api.load`, where a shorthand method was `load`
    and a GraphQL resolver written as an arrow was `handler_at_<line>` (now
    `resolvers.Query.books`). Functions of the object that is itself the
    module's export (`module.exports = {…}`, `export default {…}`) and
    functions with a name of their own keep the bare name. Object literals
    written in a function, passed to a call or returned are read as before.
    Each arrow function or `function` in such an object is a new node: the
    largest case measured went from 69,129 to 80,930 callables.
- **Entry nodes with new names or rules.**
  - A route under one of the prefixes now read, a router's own included, is
    named by its full mount path: `get("/api/v1/users")` where it was
    `get("/users")`.
  - Rails and Phoenix entries carry the full route:
    `rails::get("/photos/:id")`, `phoenix::get("/api/items")`.
  - hapi and Fastify object routes are `route("GET /x")`, were
    `route("/x")`.
  - Electron `app.on(…)` entries are under `lifecycle::electron-lifecycle`,
    were under `queue::electron` (with a duplicate under
    `lifecycle::node-event-emitter`).
  - Mislabelled JS/TS tests move from `js-test-globals` to `jest` or
    `vitest`, and Rust `#[interrupt]`, `#[exception]` and `#[pre_init]` from
    `embedded-rt` to `embedded-interrupt`. Importing something from
    `https://deno.land` no longer detects `deno-http` by itself.
  - Public property accessors of C# classes whose members a host calls are
    no longer `<framework-entry>` targets; they are only marked live.
- **JSON and `--externals` consumers.**
  - `metrics` in a narrowed `-t json` document used to be the whole run's.
    Read `metrics.before_query` for those numbers (present only when the
    document was narrowed). `metrics` on the Python, Node and C results is
    still the whole run's, as is the sidecar audit's. Documents saved by an
    older cgg replay as before.
  - A JVM static import's library is its package: `org.junit` with symbol
    `Assert.fail`, where it was `org.junit.Assert` with `fail`. A Kotlin
    top-level import with a capital in its name follows
    (`androidx.lifecycle`, `viewModelScope.launch`). PHP names keep their
    case. A saved `--filter '^<external>::…$'` on such a leaf needs the new
    name.
  - Sites reported as `resolver-refusal` at `high` now carry the evidence of
    the same call without a namesake, often `typed-receiver` or
    `call-result-receiver` at `medium`, and a fuller symbol. Many `low`
    sole-namespace attributions go in C# projects that declare several
    `<Using>` items. More `sql` sites are reported, and some move to another
    library.
  - An `http` link that is one of several possible handlers carries
    `uncertain: "candidates"`. New `http` links are all `low`.
  - `attributes` can hold a Swift attribute as written, a PHP docblock
    annotation (`@…`), `#if 0` or Groovy's `block-labelled`. The audit log
    lists fewer duplicate unresolved records for Perl, and a top-level SQL
    script call that binds leaves a `no-enclosing-callable` record.
  - cgg-taint-trace: `stats.sliced_callables` and `stats.iterations` are
    smaller for the same input, and which of several origins a finding names
    can differ from 0.21.0.
  - Library users: `RefRecord` has a new field, `constructs`.
- **Default graph.** Most of what goes is `medium` by-name guesses, replaced
  by one `high` edge or none, and `--path` and `-n` queries that went
  through such an edge end earlier. A call through a base class or a value
  that leaves the tree is unresolved now. The counts below were taken as
  each change was made, on named repositories the change reaches.
  - C#: `global using` and `<Using>` add 9,099 edges over 20 repositories,
    7,694 of them `medium`. Reading type names by scope removes 4,227 edges
    over 29 repositories (43 `high`), adds 1,729 (547 `high`) and raises
    3,048 to `high`.
  - Kotlin: over 13 repositories, 13,971 edges rise from `medium` to `high`,
    4,319 are added and 4,366 removed; 580 of those were `high`, 562 of them
    one function now bound to its `expect` declaration instead of an
    `actual`.
  - Rust: reading `use` by module raises 2,124 edges to `high` over 13
    repositories, lowers 96 to `medium`, adds 518 and removes 139, 19 of
    them `high` and wrong. An edge certified only by another module's import
    (a type reached through a crate's `prelude::*`) is `medium`.
  - Java: many edges rise to `high`, and edges to a same-named class of
    another package or another class's nested type go. A class with no
    written constructor still gives no edge. Repositories mixing JVM
    languages gain the most edges.
  - Java, Groovy, Scala, C#, Dart, Swift, JS/TS and Python: refusing a
    library-typed field's by-name match removes 390 `medium` edges over 39
    repositories, and no `high` one.
  - PHP graphs grow, in some projects by a third: most new edges are method
    calls on constructed locals (`high`) and on untyped receivers
    (`medium`). Ruby and Python projects lose some `medium` edges matched by
    name alone.
  - C, C++, Objective-C, CUDA/HIP and GLSL: constructor edges and `high`
    member calls appear, wrong `medium` fan-out goes, and macros defined in
    several branches have one `medium` edge per definition in place of one
    `high` edge.
  - Go: many `medium` by-name edges become one `high` edge or none, and
    calls that had no edge gain one.
  - Scala, Swift and Dart: some `high` edges go too: calls on types from
    outside the tree, constructors replaced by a companion's `apply`, and
    calls that another function's local function answered. Some inherited
    Scala calls drop from `high` to `medium`.
  - Ruby trees with specs grow, because each spec block is now a callable:
    Mastodon goes from 13,529 to 30,308 callables and from 23,280 to 42,058
    edges.
  - VHDL graphs grow too, from 896 to 41,138 edges on UVVM, where most calls
    are of overloaded procedures and so are `medium`.
  - Julia: a call whose definition is settled by module reaches all its
    methods at `medium`, also when there are more than `--fanout-cap`
    (`--fanout-cap 0` still draws none), and a call of a type's name, or of a
    function with several methods, is `medium` where some were `high`.
  - OCaml: a call past an `open` of a module outside the tree is `medium`,
    since that module may define the name. Some Zig calls that were `high`
    are `medium` or absent, because the receiver's container cannot be
    shown.
  - Objective-C, Bash, R, PowerShell, Groovy, Elixir, Apex, SQL, Solidity,
    Fortran and CMake graphs change as described above, and Perl's where a
    package has bases.
- **New entry edges and minted closures.** Every new framework row adds
  `low` framework-entry edges, many of them tests; `--no-test-entries` drops
  the test ones. Inline handlers of the new registrars (JS/TS, Go routers,
  WordPress, Java user rules) are `handler_at_<line>` nodes, and the calls
  written in them move from the enclosing function to the closure. Ruby test,
  Rake, Roda and Padrino blocks are such nodes too. The calls in a Dart local
  function move to its node.
- **`--dead-code`** reports fewer false findings, PHP, C# and VHDL
  especially. More roots can lift a project (seen in C# and Dart)
  over the coverage gate that withholds "reachable only from dead code"
  findings, which then appear. The `phpunit-vendor` and Behat tests are live
  but do not count toward that gate. The framework coverage table counts the
  newly rooted JVM constructors as entries of their rule, and shows a rule's
  own explanation,
  where it has one, when the rule matched nothing.
- **Scans outside a git repository.** A subdirectory or single file scanned
  outside any git repository no longer takes names from manifests or
  `__init__.py` files above it, so its qualified names and ids can change.
  Markup and `__init__.py` files that are ignored or symlinks count as
  absent, and so do manifests, except those only a `.gitignore` names: they
  may be committed all the same. A plain `.h` scanned on its own is read as C
  even with a C++ sibling.

### Performance

Release comparison against v0.21.0 (`scripts/compare-release.py`, all 500
corpus repos, `--jobs 1`; 0.21.0's timings read from the cache its release
left, only 0.22.0 timed, on a host also serving a local model):
**635.9 s → 715.5 s (+12.5%), median per-repo delta +12.2%**, 48 repos
faster. Graphs hold 1.3% more callables, 3.6% more edges and 3.8% fewer
unresolved calls, and `--dead-code` lists 3.9% fewer findings.

**This release is slower almost everywhere, not only where it finds
more.** The 90 repos whose edges grew by over 5% take 19.1% longer; the 389
whose edges moved by 5% or less still take 11.5% longer. No single cause is
left: the scope lookups, base classes, value copies and object namespaces
each cost 1–6% of the languages they read. By language, TypeScript, Python,
Java, Go and Groovy pay most (+24% to +28% on their reference repos); Rust,
C, SQL and Haskell pay little (−1% to +4%).

18 repos are past the max(10%, 1 s) runway. Largest: app-trailblaze-koog
(4.0 → 5.9 s) and app-wordpress-android (3.7 → 5.3 s), both Kotlin, where
operators and infix calls are now recorded and typed; groovy-gradle (14.1 →
17.5 s, 11% more edges); dart-flutter (13.1 → 15.6 s); app-rn-expensify
(10.6 → 12.4 s, 17% more callables); ql-codeql (25.9 → 30.4 s); and
scala-spark (16.3 → 19.0 s).

The comparison caught costs that bought nothing and three graph regressions
of this release's own work. All are fixed, and none was in a published
version:

- **Time.** Removing duplicate base classes was quadratic (app-saleor-celery
  14.1 s, now 4.2 s; 0.21.0: 3.4 s), router mounts scanned the whole tree
  per file, an HTTP check compiled two regular expressions per call, and
  Dart exports were walked once per type name.
- **Edges.** A committed `package.json` that a `.gitignore` also matches was
  not read (4,300 calls in zod); `[Test]` was taken for an unrelated class
  `Test<T>` and a base `Controller` for the project's own `Controller<T>`
  (1,862 NUnit entries in Newtonsoft.Json); and `use utils::x;` in a Rust
  integration test lost its module (43 calls in bat).

The corpus total was timed before those three edge fixes. Paired runs over
11 repos put their cost at +0.2%. Every corpus repo they can reach was
compared with and without them: 80 of 85 comparisons are identical, and the
other five gain the edges named here or bind them more exactly.

## [0.21.0] - 2026-12-22

The P0/P1 backlog round: fourteen stages of core-resolution and framework
work in the most-used languages. Inheritance lookups respect arity, see
bases wherever a type declares them and reach through member-less
subclasses; Java gains a locals table; TypeScript types locals from
declared return types; Python stops reading keyword labels as handler
values. Framework rules are gated per file in seven more languages. Entry
nodes are named by their full route. New rows cover React, Vue, Svelte,
Angular, Nitro, Next.js, NestJS, Fastify, hapi, AdonisJS, the JS test
runners, the Python web and task frameworks, Spring, JAX-RS, Jakarta, EJB,
Quarkus, Micronaut and Android. **Entry node names change in most routed
web apps** (see Compatibility).

### Added

- **Registrar handlers in more shapes.**
  - A handler written in an options object is a callable named by its key
    path: `methods.tasks.insert`, `serve.fetch`, `ui.reducers.reset`,
    `tool.execute`. The path is rooted at the call's name argument, route
    or assigned variable, else the verb. Like `handler_at_<line>`, it is
    reached through its registration, never by a bare-name guess.
  - Registrar wrappers in Python, JavaScript/TypeScript and Go: a
    module-level function that forwards one of its parameters to a
    registrar (`function addRoute(p, h) { app.get(p, h) }`, a Python
    decorator factory calling `app.add_url_rule`, Go `func addGet(p
    string, h gin.HandlerFunc)`) registers what its callers hand it,
    across files.
  - Curried registrars: `app.get("/x")(handler)`, `app.route("/x")(view)`
    and `mcp.tool()(search)` register the outer call's arguments under the
    inner call's verb and route.
  - An object constructed in place and handed to a registrar
    (`app.use("/m", new MessageService())`, Go `mux.Handle("/api",
    &Api{})`, PHP `Route::get('/p', ShowProfile::class)`) enters the
    methods its rule names. Laravel invokable controllers (`__invoke`) are
    entries.
  - `ctl.list.bind(ctl)` handed to a registrar enters `list`; Java method
    references (`this::onMsg`, `App::onStatic`) are registrar handlers;
    PHP `['uses' => 'C@m']`, `[$this, 'm']` and `[self::class, 'm']` name
    their method; `call_user_func` and `call_user_func_array` reference
    their callable.
- **JavaScript/TypeScript framework rows.**
  - `react-class` roots `render` and `getChildContext` of a class deriving
    `Component` or `PureComponent` (root mark, no node).
  - `vue-lifecycle` enters Options-API hooks (`setup`, `data`, `render`,
    `created`, `mounted`, `beforeUnmount`, `beforeRouteEnter`, …) by name,
    only in a file importing Vue, and the callbacks handed bare to
    `onMounted` and its kin, `onBeforeRouteLeave`, `onBeforeRouteUpdate`,
    `watch` and `watchEffect`.
  - `svelte-lifecycle` enters the callbacks of `onMount`, `onDestroy`,
    `beforeUpdate`, `afterUpdate` and `$effect` in Svelte-importing files
    and in Svelte 5 rune modules (`*.svelte.js`, `*.svelte.ts`), which now
    count as Svelte detection evidence.
  - `angular-hooks` roots `ngOnInit`, `ngOnDestroy`, `ngOnChanges`,
    `ngDoCheck`, `ngAfterView*` and `ngAfterContent*`. The constructor of
    an `@Component`, `@Directive`, `@Injectable`, `@Pipe` or `@NgModule`
    class is rooted as injector-built, in files importing `@angular/core`.
  - `angular-template` enters the component members a template names, as
    `ui` entries: the inline `template`, `host` and the `templateUrl` file.
    An event binding `(click)="save()"` is keyed by its event; an
    expression change detection evaluates (`{{ label() }}`, `[disabled]`,
    `*ngFor`, `@if (…)`) is keyed `render`. A `templateUrl` is read only
    when it names a file the walk admitted under the scan root: an
    absolute URL, a path leaving the tree or a symlink out of it reads
    nothing, and a single-file run or a direct `extract` call reads no
    template.
  - `nitro` (`network`) enters `defineEventHandler`, `eventHandler`,
    `defineCachedEventHandler`, `defineWebSocketHandler`,
    `defineNitroPlugin` and `defineTask` under Nitro's server directories,
    routed by file (`server/api/auth/login.post.ts` is `POST
    /api/auth/login`), and HTTP clients link to them.
  - Next.js app-router entries add `layout`, `template`, `loading`,
    `error`, `global-error`, `not-found`, `forbidden`, `unauthorized` and
    `default`; `generateMetadata`, `generateViewport` and
    `generateStaticParams`; the `sitemap`, `robots`, `manifest`, `icon`,
    `apple-icon`, `opengraph-image` and `twitter-image` metadata files;
    and the root `instrumentation`, `instrumentation-client` and `proxy`
    files.
  - File routers for SvelteKit (`+server` method exports, `+page`/
    `+layout` `load`, `prerender` and `entries`, `hooks`), Astro (endpoint
    method exports, `ALL` and `getStaticPaths`, routed by the whole file
    name so `robots.txt.ts` serves `/robots.txt`; `middleware`
    `onRequest`) and Remix flat routes (`users.$id_.edit.tsx` serves
    `/users/$id/edit`; `loader`, `action`, the default export, `meta`,
    `links`, `headers`, `ErrorBoundary`, `clientLoader`, `clientAction`).
    These had a gap notice before.
  - NestJS: `@Search` and the WebDAV verbs, `@GrpcMethod`/
    `@GrpcStreamMethod`/`@GrpcStreamCall` and `@ResolveReference` are
    entries; new rows cover lifecycle hooks (`onModuleInit` and kin),
    `@nestjs/event-emitter` `@OnEvent`, `@nestjs/bull`/`bullmq` queue
    listeners (`@OnQueue*`, `@OnWorkerEvent`) and `@nestjs/cqrs` handlers
    and sagas.
  - Fastify routes (`get`/`post`/…, `route({ url, handler })`, `addHook`,
    `register`, `setErrorHandler`, `setNotFoundHandler`), hapi
    `server.route({ path, handler })` (arrays too) and `server.ext`,
    AdonisJS `router.get('/x', [Controller, 'index'])` tuples (`[Action]`
    names `handle`), and Cloudflare Agents `this.schedule(…, "method")`/
    `scheduleEvery` naming a member of the agent class. The verbs only
    these rules use (`register`, `addHook`, `ext`, `schedule`, …) register
    and mint a closure only in a file quoting the framework's package or
    on a receiver it names (`fastify.register`).
  - Meteor (`Meteor.methods`, `Meteor.publish`), Feathers services
    (`app.use(path, service)`: `find`/`get`/`create`/`update`/`patch`/
    `remove`/`setup`), `Bun.serve` (`fetch`, `error`, `websocket.*`) and
    Redux Toolkit `createSlice` reducers (rooted, no entry node).
  - Socket.IO `io.use(fn)`/`socket.use(fn)` middleware is an entry.
- **JavaScript/TypeScript test runners.** AVA, `bun:test`, node-tap,
  QUnit and `Deno.test` rows. A harness receiver may lead a test call
  (`t.test`, `tap.test`, `QUnit.test`, `hooks.beforeEach`, `Deno.test`),
  and a file calling `QUnit.test` or `Deno.test` uses that harness without
  importing it. Curried modifiers (`test.each(t)(…)`, `describe.each`,
  `it.for`, `test.skipIf(c)(…)`, `test.runIf`, bun's `test.if`),
  Playwright and Vitest `test.extend`, config-named `globalSetup`/
  `globalTeardown` modules and Mocha root hooks (`mochaHooks`,
  `mochaGlobalSetup`, `mochaGlobalTeardown`) are read; a modifier's table
  is data, never a handler. `*.e2e-spec.ts`/`*.e2e-test.ts` and Deno's
  `*_test.ts` are test files.
- **Python framework rows.**
  - FastAPI `@app.on_event` and `add_event_handler`; Flask and Quart app
    hooks (`teardown_appcontext`, `context_processor`,
    `shell_context_processor`, `template_*`, `url_*`), Blueprint `app_*`/
    `*_app_request` hooks and `register_error_handler`; Falcon suffixed
    responders (`on_get_collection`); Robyn `@app.websocket` with its
    `on_connect`/`on_close` handlers; DRF `@action` (`drf-actions`, routed
    by `url_path` or the method name); Django `require_GET`/
    `require_POST`/`require_safe`, the generic and DRF API view bases and
    `handler404 =` error views, dotted strings included.
  - New rules: `flask-cli` (`@app.cli.command`; `click` takes it where the
    file imports click), `django-views` (class-based view and DRF hooks
    such as `get_queryset`, `get_context_data`, `form_valid`,
    `perform_create`), `django-modeladmin` (`ModelAdmin` hooks,
    `@admin.display`, `@admin.action`), `celery-signals`
    (`@worker_ready.connect`, `signals.task_failure.connect(f)`),
    `celery-task-hooks` (`on_failure`, `on_success`, `on_retry`,
    `after_return`, `before_start` on a `Task` base), `lightning`
    (LightningModule, DataModule and Callback hooks, named one by one so a
    module's own `shared_step` is not rooted) and `py-unittest-module`
    (`setUpModule`, `tearDownModule`, `load_tests`).
  - pytest enters `pytest_*` hooks, and a `conftest.py` is pytest's
    whatever it imports; `py-unittest` takes Django's and DRF's test cases
    and `setUpTestData`.
  - Library rows: `@atexit.register`, `Thread`/`Process` subclasses'
    `run`, SQLAlchemy `@validates` and `event.listen`, APScheduler
    `add_listener`, `typer.run`, scrapy `parse_*` callbacks and dramatiq
    `GenericActor.perform`.
- **JVM and Android framework rows** (Java and Kotlin).
  - New rules: `quarkus-scheduler` and `micronaut-scheduling`
    (`@Scheduled`), `micronaut-events` (`@EventListener`,
    `ApplicationEventListener`), `ejb` (`@Schedule`, `@Timeout`,
    `TimedObject`), `microprofile-messaging` (`@Incoming`/`@Outgoing`),
    `jakarta-websocket` (`@OnOpen`/`@OnMessage`/`@OnClose`/`@OnError`,
    programmatic `Endpoint`), and the root-only Android rows
    `android-adapter` (RecyclerView/List/Pager adapters, `DiffUtil`,
    `ItemTouchHelper` callbacks), `android-listener` (view, text, sensor,
    animation and gesture listeners), `androidx-lifecycle`
    (`ViewModel.onCleared`, lifecycle observers, ViewModel factories) and
    `firebase-messaging` (`FirebaseMessagingService`).
  - Spring container callbacks: `spring-context` roots the methods the
    context calls on beans implementing `ApplicationListener`,
    `CommandLineRunner`/`ApplicationRunner`, `InitializingBean`/
    `DisposableBean`, `SmartLifecycle`, `BeanPostProcessor` and the
    factory post-processors, `FactoryBean`, every `*Aware` setter,
    `HandlerInterceptor`, `WebMvcConfigurer`, `WebApplicationInitializer`
    and `HealthIndicator`; `spring-jobs` roots
    `SchedulingConfigurer.configureTasks`.
  - Spring implicit constructor injection: a stereotype class
    (`@Component`, `@Service`, `@Repository`, `@Controller`,
    `@RestController`, `@Configuration`, …) in a file importing Spring has
    its sole constructor rooted, else its no-argument one; in Kotlin, its
    primary constructor. Thanks to @agnello-noronha (#47).
  - More container, executor, test and messaging callbacks: Servlet
    `init`/`destroy`, `ServletContainerInitializer.onStartup`, attribute,
    binding, session-id and async listeners; JAX-RS `ExceptionMapper`,
    request and response filters, reader/writer interceptors, message body
    readers and writers, `ContextResolver`, `ParamConverterProvider`,
    `Feature`; `RecursiveTask`/`RecursiveAction`/
    `CountedCompleter.compute`, `ThreadFactory.newThread`,
    `UncaughtExceptionHandler`, `RejectedExecutionHandler`; JUnit 5
    extensions, JUnit 4 rules (`TestRule`, `ExternalResource`,
    `TestWatcher`) and `RunListener`, `@DataPoints`/`@DataPoint`/
    `@Theory`, JUnit 5.13 parameterized-class hooks, JUnit 3 `suite()`;
    TestNG listeners and hooks; cucumber `@Default*Transformer`; Spring
    `@ConnectMapping`, `@MessageExceptionHandler`,
    `@GraphQlExceptionHandler`, `@SqsListener`, `@PulsarListener`,
    `@DltHandler`, and Spring Cloud Stream's `@StreamListener` (its
    package is now detected).
  - Android callbacks: Activity menus, `onSupportNavigateUp`, key and
    window hooks, React Native's `ReactActivity`; fragment menus,
    `onCreatePreferences`, `onActivityResult`; Quick Settings and Wear
    tiles, `AccessibilityService.onInterrupt`, notification listener,
    input method and wearable listener service hooks.
  - `Externalizable.readExternal`/`writeExternal` (by signature) and
    `@java.io.Serial` members are rooted; `AttributeConverter` moves from
    `hibernate-listeners` to `jpa-lifecycle`. A `module-info.java`
    `provides X with A, B;` clause constructs each provider
    (`META-INF/services` files are still not read).
- A `symfony-serializer` row (PHP): normalizers, denormalizers, encoders
  and decoders are roots, called by the Symfony Serializer.
- `cgg_core::stdlib::OUTSIDE_CONTRACTS`: members of well-known standard-
  and test-library contracts the tree does not declare (Dart `Matcher`,
  Java `Comparable`/`Iterator`, C# `IComparable`/`IEnumerable`, Swift
  `Hashable`/`Codable`, PHP `ArrayAccess`, Ruby `Comparable`, Python
  `logging.Handler`, `ast.NodeVisitor.visit_*` and others) are rooted as
  `builtin:outside-contract` instead of reading `medium` dead.

### Changed

- **Entry nodes are named by the full path the tree states.** The name
  joins the class prefix (`@RequestMapping`, JAX-RS `@Path`, ASP.NET
  `[Route]` with `[controller]` filled in, NestJS `@Controller`), the
  enclosing groups and scopes, and the single mount that loads the file:
  `Get("/favicon")` becomes `Get("/api/app/favicon")`,
  `RequestMapping("/clear")` becomes
  `RequestMapping("/member/productCollection/clear")`. JVM prefixes keep
  their `{param}` names (`GET("/{scopeId}/jobs/{jobId}")`). An entry under
  a computed group keeps its own path, and so does one whose file is
  mounted at more than one prefix.
- **Client-to-server matching joins more prefixes**: Rails `scope`/
  `namespace` blocks, Phoenix `scope`, Django `include()` (string module,
  list, or `router.urls` variable, composed across files), Flask nested
  blueprints whose prefix is set only at `register_blueprint`, Express
  `app.use('/p', require('./r'))` and Fastify `register(fn, { prefix })`.
  Mounts compose transitively, up to 4 hops. Next.js, SvelteKit, Astro
  and Remix file routes take part in HTTP channel matching.
- **An in-tree instance imported from another module resolves through its
  type**: TS/JS `import { store } from "./db"`, Python `from db import
  store` and Go package variables (`T`, `F()`, `pkg.T`, `pkg.F()`). The
  edge is `high` for a single immutable binding (`const`, Go var),
  `medium` `guessed-type` otherwise (Python always). A base-class fallback
  is never taken when the type declares the member.
- **Java has a locals table.** Parameters (lambdas too, typed or not),
  locals, enhanced-`for`, `catch`, try-with-resources and pattern
  variables are recorded with their scope, as in the other languages. A
  bare Java call always names a method, so a local of the same name never
  takes the call.
- Express: route-less `use` also enters middleware on receivers whose
  name holds `app`, `router` or `api` as a word (`membersApp.use`,
  `adminRouter.use`), and in files that import Express through an in-tree
  module (`require('../shared/express')`). `use(makeAuth())` enters the
  factory, as a routed registration already did.
- Vercel AI tools are named by their object key (`getWeather`), not by
  the `tool(…)` call, and a handler inside a route object is routed by
  that object's `path`/`url`.
- A bare JS/TS value naming a renamed import (`import { a as b }`; `[b]`)
  is credited to the import's original definition.

### Fixed

- **Inheritance.**
  - A bare call to an overload the class inherits bound the class's own
    overload: in a class declaring only `log(a, b)`, `log("x")` bound that
    `log`, not the inherited `log(s)`. The own-class lookup now skips a
    level whose overloads cannot take the call's argument count (Java,
    C#, Kotlin, Groovy, Scala, Swift, Apex, QL). Constructors, attribute
    arguments, Scala `using`/`implicit` clauses and curried lists, and
    Kotlin/Scala `override`s (they inherit their base's defaults) are
    never read as rejecting a call.
  - A class that declares no member (`class Mid extends Base {}`) now
    counts as a site of its name, so `Mid m; m.run()` reaches `Base.run`
    at `high` when the chain is unique (Java, C#, Kotlin, Python,
    JavaScript, TypeScript, Dart, Swift). A member-less base
    (`class EmptyBase: XCTestCase {}`) no longer ends the base chain in
    Swift, Dart, Objective-C and JS/TS.
  - A subclass inherits the typed `this.`/`self.` fields its in-tree base
    classes declare, nearest base first and never over its own (Java, C#,
    Kotlin, Groovy, Scala, Swift, Dart, PHP, Python, JavaScript,
    TypeScript). An ambiguous class name contributes nothing.
  - Framework base-type rules see a type's bases wherever they are
    declared: a member in one part of a split type (a Swift `extension`, a
    C# `partial` part such as an EF `*.Designer.cs` or a Blazor
    code-behind, an Objective-C category, a reopened Ruby class)
    implements the bases every part names. C# parts are matched within one
    namespace. XCTest cases in Swift `extension`s and EF
    `BuildTargetModel` are now entered.
  - Kotlin `object : Base() { … }` members carry the object expression's
    bases, not the enclosing class's, and `super.m()` inside them resolves
    to the expression's base; Kotlin class records are authoritative for a
    class's bases, as Java's and C#'s are. Kotlin `typealias Base =
    PagingSource<…>` is recorded: a class deriving from the alias matches
    rules naming the aliased type, and a local declared with the alias
    types its receiver.
  - A dispatched own-member call (`cross-file:override`) and the own-class
    lookup no longer link a production caller to an override declared in
    a test file; test callers keep them.
- **Typed receivers.**
  - Java: a bare `repo.save()`, where `repo` is a field of the calling
    class (own or inherited), reads the field's declared type at `high`
    unless a parameter or local of the name is in scope. It used to read
    whatever local of that name the file declared last (often another
    method's, a wrong `medium`), and a local declared in an inner block
    kept shadowing the field after its block ended (a wrong `high`).
  - Kotlin and C#: a lambda parameter or loop variable shadows a field. A
    Kotlin property no longer types a name a lambda parameter or `for`
    variable binds; in C#, an untyped lambda parameter or `foreach (var x
    …)` hiding a field leaves the field's type as a guess (`medium`).
  - TypeScript: a local assigned from a bare call (`const c =
    getChannel()`, `await load()`) is typed from the function's declared
    return type, so its method calls bind the class instead of fanning out
    by name. `Promise<T>` is `T` only when awaited. Only a return type the
    tree declares members on types the local.
  - TypeScript: computed types on function locals and `this.` fields
    (`ReturnType<typeof f>`, `InstanceType<typeof C>`, `Awaited<…>`) are
    read as what they name. `import P = A.B;` at file or namespace level is
    an alias of `A.B` for calls written through it.
  - JS/TS: `new ns.T()` through a namespace import binds the module's
    class and its constructor, and types a function local built that way.
    A workspace package whose `exports`, `main`, `module`, `types` or
    `source` entry points into a build directory (`dist/`, `build/`,
    `lib/`, `out/`, `esm/`, `cjs/`, `types/`, up to two deep) names its
    source file.
  - Python: a bound method handed to a registrar through a string-keyed
    subscript (`add_node("plan", steps["plan"].run)`) is the method of the
    one class the file constructs under that key (`{"plan": Planner()}`,
    `dict(plan=Planner())`). LangGraph apps that build their agents in a
    dict get an entry for every node.
  - Python: `*args` and `**kwargs` are a tuple and a dict, so
    `kwargs.get(…)` no longer matches in-tree `get` methods by name. A
    call on one member of a dependency-typed parameter
    (`request.args.get(…)` with `request: Request` from Flask) is
    `external-module`, as a call on the parameter itself already was;
    types from `typing`, `collections.abc`, `abc`, `types`, `argparse` and
    mock modules are not treated as a dependency's object.
  - Python: a class whose base is computed by a call (`class
    A(make_base())`, `six.with_metaclass(Meta, Base)`,
    `Manager.from_queryset(QS)`) records the call as its base, and its
    `self` chain is open, so a `self.m()` only another class declares is a
    `medium` guess, not dropped.
  - Perl `Pkg::f()` written qualified binds the package's sub everywhere,
    `high` when one candidate.
  - Facade/delegatee narrowing no longer drops a delegatee the receiver
    names, outside Rust too. When one fan-out candidate calls another, the
    callee keeps its edge when the facade's class holds the callee's type
    in a field and the receiver names that field or the callee's class,
    but not the facade's (`dataSource.manager.save()` keeps
    `EntityManager.save` beside `Repository.save`, while `gesture.up()`
    stays on `TestGesture.up`), or when the callee is reached through
    `super`, another class inherits it unchanged, and the receiver names
    the callee's class or that heir. Python, JS/TS, Dart, Groovy, Swift,
    C++ and PHP; restored edges are `medium`.
  - Cypress: a command overwritten in a spec file holds for that spec
    only; other files bind the registration nearest them, not every
    wrapper.
- **Top-level code and value credit.**
  - A call or bare function value at module top level that a resolver
    binds roots exactly its targets in `--dead-code` (rule
    `toplevel:invocation`). Module-level calls in C# top-level statements,
    Python scripts, F# Expecto, OCaml, Perl `.t`, Lua specs, R and Bash
    `source()` and ScalaTest no longer leave their callees reported dead.
  - A keyword label is no longer read as a registrar value: in
    `on_handoff=on_handoff` only the bound function is credited, never a
    same-named method such as `MyAgentHooks.on_handoff`. A bound top-level
    bare value (`hooks = on_handoff`) no longer credits same-named
    callables by name; a bound call keeps its by-name credit.
  - A JavaScript/TypeScript named function expression passed as an
    argument (`new CronJob(spec, function hourly() {})`,
    `forwardRef(function Row() {})`) is referenced by the call, so
    `--dead-code` no longer reports it.
  - Dead code (JS/TS): top-level code in vendored directories (`vendors/`,
    `third_party/`, `bower_components/`, …) no longer roots project
    callables by name, and other languages' lifecycle names (`equals`,
    `hashCode`, `Dispose`, `to_s`, `__dunder__` names) no longer root
    JS/TS methods; only `toString` and `initialize` do.
- **Framework rule scope.**
  - Rules in Ruby, PHP, Dart, Elixir, Perl, Erlang and Haskell are gated
    per file, as Python, JS/TS, Java, Kotlin, Go, Rust and Swift already
    were: a rule's bare registrars and base types count only in a file
    carrying its evidence, so one import no longer enables a rule
    tree-wide. A Laravel `Command` base no longer takes a Symfony console
    command, API Platform no longer claims Symfony Serializer normalizers
    or an app's own `FilterInterface`, laravel-lifecycle no longer takes
    Livewire components, and Sinatra no longer takes a `get` in a file
    that does not use it. The unit follows each language: Ruby convention
    directories (`app/models`, `app/controllers`, `app/jobs`, … of a tree
    requiring Rails), route files under `config/routes/`, bases written
    qualified (`ActiveRecord::Migration[8.0]`, `< Sinatra::Base`); Elixir
    modules a file `use`s; Dart `part` files, which share their library's
    imports. C#, Scala and C stay tree-scoped.
  - Where rules of one kind enter one target from one site, the rule whose
    evidence the site's file carries wins, in every language: xUnit keeps
    a `[Theory]` NUnit also names, Hedgehog keeps a `prop_*` QuickCheck
    also takes, py-unittest keeps tests in files importing only
    `unittest`, and Plug.Router keeps a route in its own module over a
    Phoenix helper the module `use`s.
  - A route-less decorator no longer evicts the route of the same handler
    (`@login_required` over a view a `path()` names left only a route-less
    Django entry). A route-less entry, decorator or base-type, merges into
    a routed entry of its own framework on the same handler and evicts no
    other framework's routed entry: a Falcon resource, a DRF viewset
    method or a Laravel invokable controller has one entry node, its
    route, and Lambda functions named in SAM and CDK templates stay beside
    a powertools decorator.
  - A JS/TS bare-only registrar verb (Vue and Svelte lifecycle hooks,
    Nitro handlers) no longer mints a closure when written through a
    receiver (`fs.watch(p, cb)`), and, written bare, mints none in a file
    without the rule's import, `detect_paths` or registration directory (a
    gulpfile's `watch('src', …)`).
  - `aws-lambda` is no longer listed under "seen, no rules" when another
    rule entered its `lambda_handler`; a celery signal connected with
    `signals.<name>.connect(f)` was labelled `django-hooks`;
    `java-concurrent` drops its never-imported `java.lang.Thread` detect
    prefix.
- **Routes.**
  - JAX-RS `@GET @Path("/{id}")` mints one entry, `GET("/prefix/{id}")`,
    instead of one per annotation; a `@Path` with no verb (a sub-resource
    locator) keeps its own entry. A verb marker with no path (`@POST`,
    `@PostMapping`) in a class with a route prefix is named by the prefix
    (`POST("/users")`), not by the method.
  - A Kotlin class's route-prefix annotation (`@RequestMapping("/api")`,
    `@Path`, `@Controller("/x")`) sat on its class-node constructor and
    minted a false network entry; it no longer does.
  - Routes registered with an empty path (`r.GET("", h)`, Laravel
    `Route::get('', …)`) serve their group's path; Laravel took the route
    `->name(...)` before. A route whose path is a same-file constant
    (`const UsersPath = "/users"`) reads the constant's value.
  - Actix `web::resource("/x").route(web::post().to(h))` and chained
    `.route("/x")` builders give the resource path, and `.to(h)` takes its
    method from `web::post()`/`web::get()`, so a GET-only handler no
    longer links to a DELETE client.
  - Laravel verbs count as routes only on `Route::`/`$router`:
    `Storage::disk('x')->get('f')`, `Cache::get('k')`, `$this->get(...)`
    and `$items->put(...)` no longer mint `laravel::get(...)` entries.
  - chi `Method`/`MethodFunc`/`Handle` routes are read, and a
    `http.HandlerFunc(f)` wrapped inside a registration is `f`, not a
    separate route.
- Rule `gap` texts that said cgg could not do what it does: pytest,
  xUnit, XCTest (Swift and Objective-C), EUnit, Common Test, F# NUnit,
  Expecto, `go test`, Gradle tasks, Grails, Dart tests, shelf, scotty,
  RSpec, Catch2/doctest, `kotlin-runtime` and `kotlinx-coroutines`; the Go
  plugin's header; a Rust dead-code blind spot (calls inside macro
  arguments are read).

### Compatibility

- **Entry nodes are renamed.** Scripts that match entry names
  (`<framework-entry>::network::...`) need updating.
  - Routes under a class prefix, a group, a scope or a mount carry their
    full path (`Get("/favicon")` → `Get("/api/app/favicon")`).
  - JAX-RS handlers have one node instead of two (the `Path(...)` node is
    gone), verb-only Spring and JAX-RS handlers are renamed to their class
    route, and JVM prefix templates keep their parameter names (were
    `{}`). Kotlin controller classes lose their false class-level entries.
  - Options-object handlers that were `handler_at_<line>` nodes, and
    Meteor method keys that were quoted (`'tasks.insert'`), carry
    key-path names (`methods.tasks.insert`); JSON consumers see new names
    for the same nodes. Vercel AI tool entries change from
    `X.tool.execute_at_N` to the tool's key.
- **Entries that used to merge are split.** Entries that shared a node
  because they had the same local path get one node each (on the stage's
  named repos: spring-mall +132 callables, tracecat +218, certd +256).
  The reverse also happens: a route-less entry beside a routed entry of
  the same framework on the same handler is merged into it (aiohttp
  `add_view` classes, Starlette endpoints, Falcon resources, DRF router
  viewsets, Laravel invokable controllers, NestJS middleware; every
  handler keeps its routed entry).
- **Minted closures.** New `handler_at_<line>` closures for Vue and Svelte
  lifecycle callbacks, with in-tree edges moving under them. Key-path
  callables replace options-object `handler_at_<line>` closures; Redux
  Toolkit reducers minted under their key path are no longer the by-name
  target of a component's `dispatch(slice.action())`. A `register`,
  `addHook`, `ext` or `schedule` call with no Fastify, hapi or Cloudflare
  Agents evidence mints nothing.
- **Python unresolved counts roughly halve**: keyword labels are no longer
  registrar values (netbox 78,018 → 36,756 unresolved sites). A few repos
  show dead findings that the removed accidental keyword-label credit used
  to hide.
- **Confidence moves.**
  - Java: on 13 named Java, Kotlin and Android repos, 8,522 edges move
    from `medium` to `high` (same target, the field's declared type), 305
    `medium` by-name or wrong-type edges are dropped and 474 `high` and 57
    `medium` edges added (most replace the dropped guesses at the same
    site).
  - Kotlin, C# and Java: edges where an untyped local, lambda parameter
    or loop variable shadows a field move from `high` to `medium` (Kotlin
    54 and Java 17 on the same repos).
  - Inheritance: empty-subclass lookups rise from `medium` to `high`. A
    class name now shared with a member-less class (often a nested test
    class) can lower a by-name `high` to `medium`.
  - TypeScript: over 16 named JS/TS repos, 300 edges added (85 `high`),
    205 `medium` by-name fan-out edges dropped and 149 raised from
    `medium` to `high`. Receivers typed by an interface bind the
    interface's member, not each implementation.
  - Facade: restored delegatee edges are `medium` and none is removed
    (ts-typeorm +2,227, dart-flutter +737, groovy-gradle +101 on 29 named
    repos).
- **Default graph, other changes.** Every inheritance language loses
  wrong-overload and test-override edges and gains inherited overloads and
  field-typed receivers. Per-file gating removes entry edges a rule took
  outside its own files (scala-spark −1,162 pytest edges on 54 named
  repos; none gains a wrong edge). Python drops 157 `medium` by-name edges
  on calls through a member of a dependency-typed parameter, one of them
  right. Test entries move between runners: JS/TS from `js-test-globals`
  or `jest` to the runner the file imports (`bun-test`, `ava`,
  `deno-test`, `qunit`); Django test files from `pytest` to
  `py-unittest`. HTTP channel edges are only gained (none lost on 72
  repos A/B tested). New `<framework-entry>` nodes come with every new row
  above; root-only rows (`node: false`) change dead-code results only.
- **`--dead-code`** reports far fewer false findings (ghostfolio 875 →
  372, thingsboard 13,107 → 8,442). Where the new roots lift a language's
  root coverage past 25%, the root-reachability pass turns on and reports
  `reachable-only-from-dead-code` findings it withheld before. Removing
  false roots surfaces `low` and `medium` findings where a false root kept
  a method live (PHP apps especially). Calls in Deno `*_test.ts` files are
  test code now, so code reached only from them can become a finding.
- `APPS` claims: `remix` on app-wishlist-remix (was `~remix`), `sveltekit`
  on app-axum-cratesio, `astro` on app-domainwatchdog-symfony.

### Performance

Measured per stage on the repos each change reaches, paired runs at
`--jobs 4` unless noted, on a shared host: every result is within the
max(10%, 1 s) runway. Where time grew, the output grew with it: deno-std
0.61 → 0.80 s (4.6k more callables), lodash 0.77 → 1.06 s, dart-flutter
about +0.9 s (4%) from the facade field index. Same-file route constants
are not looked up in minified files and only for HTTP verbs; without that
guard two minified bundles made coolify 36% slower. Registrar wrapper
discovery adds about 39 ms on app-ghost-express.

Release comparison against v0.20.2 (`scripts/compare-release.py`, all 500
corpus repos, `--jobs 1`; 0.20.2's timings read from the cache its release
left, only 0.21.0 timed, on a host also serving a local model):
605.9 s → 635.9 s (+5.0%), median per-repo delta −1.2%. Five repos were
past the max(10%, 1 s) runway, and two of them were costs that bought
nothing, both fixed before the tag (graph identical on 23 repos across
Go, Python, Rust, Kotlin, Swift, Elixir and JS/TS):

- **app-yapi-koa (+30%)**: the evidence check for Fastify/hapi verbs
  rescanned the whole source on every `.register(…)`-style call, which in
  a 5 MB bundle doubled extraction. The file's quoted specifiers are now
  worked out once per file (one bundle's extract time: 2.15 s → 1.05 s;
  0.20.2: 0.83 s).
- **app-openmeter-watermill (+30%)**: a route named by a constant
  (`r.GET(usersPath, h)`) was looked up by scanning the file on every
  HTTP-verb-named call, so each `client.X.Get(ctx, id)` in generated Go
  code scanned for a constant `ctx`. Lookups are now memoised per file
  (ent/db extract time: 6.9 s → 4.3 s; 0.20.2: 3.9 s).

The other three grew their output: groovy-gradle (+10%, 2,086 more
edges), app-rn-expensify (+13%, 323 more edges, 313 more entries) and
ql-codeql (+12%, 42 more entries, 2,344 fewer unresolved calls). The
corpus total above was timed before the two fixes.

## [0.20.2] - 2026-12-21

A documentation and front-end release. Thirteen reviewers checked every
user-facing document and every in-code help text against the code and
fixed what had drifted; the Python, Node and C bindings now carry hover
docs for every public item; the Node module gains the options it was
missing; Objective-C gets dispatch fan-out; and SQL calls written without
parentheses are labelled.

### Changed

- **`cgg --help` and `cgg-taint-trace --help` match the code.** `--rollup`
  described the 0.20.0 token estimate; `--include-external` and
  `--include-stdlib` did not say `--dead-code` ignores them or that
  `--externals` refuses them; `--reference-edges` did not say
  `--dead-code` turns it on; `-q`, `--no-graph`, `--skip-minified`,
  `--no-entry-nodes`, `--framework-coverage`, `--ignore-attributes`,
  `--dead-code-report`, `--metrics` and the `--stack-graphs` values said
  more or less than they do. cgg-taint-trace's report limitation now
  says access paths are bounded to four segments after the root (it said
  three), and its exit codes are described in full.
- **IDE help for the bindings.** The Python stub (`_cgg.pyi`) had
  docstrings on 9 of 72 items, so Pylance and PyCharm showed nothing on
  hover; every public item now carries the Rust doc comment it mirrors,
  and `crates/cgg-py/tests/test_stub_docs.py` fails if the two differ.
  The Node typings gained JSDoc for 45 undocumented members (most
  `analyze()` options, with their defaults), and every declaration in
  `cgg.h` has a doc comment clangd shows. `Edge.via` documents
  `property` and `dispatch` in both modules; Python `Callable.rollup`
  and `RollupInfo` are in the stub.
- **Documentation.** README, the bundled skills, the crate READMEs,
  CLAUDE.md and the new `dev_docs/architecture.md` (the pipeline
  reference, moved out of CLAUDE.md) were reviewed claim by claim against
  the code: about 90 corrections, including the rollup ladder order, the
  `--from-graph` refusals, the `--externals` report destination, limits
  the code has since lifted (C macro-body calls, `impl` block bounds) and
  figures re-measured on cgg's own source.
- `scripts/graph-ab.py` and `scripts/compare-release.py` key their caches
  by build identity (`cgg --version`), not binary bytes, so no copy or
  rebuild of a build is run twice; `release.sh` files the release build's
  timings under its version for the next release's baseline.

### Fixed

- **The Node module had no `fanoutCap` or `reportUnreferenced` option**, so
  a caller passing either got the default with no error (napi ignores an
  unknown key). Both are `AnalyzeOptions` keys now. `ignoreAttributes`
  takes an array of patterns, as the CLI's repeatable `--ignore-attributes`
  and Python's `ignore_attributes=` do; a single string still works.
- **`report_unreferenced` had no visible result outside the CLI.** Python
  accepted the keyword and returned nothing to read. The findings are now
  exposed the way the externals inventory is: Python `Graph.unreferenced`
  (a `cgg.unreferenced.v1` dict) and `Graph.unreferenced_text()` (the
  CLI's report), Node `unreferencedJson()` and `unreferencedText()`, and
  the C ABI's `unreferenced-json` and `unreferenced-text` render formats
  (no new function). The graph itself is unchanged.
- **Node integer options were silently wrapped or truncated**: `fanoutCap:
  -1` became 4294967295 and `1.5` became `1`. `hops`, `maxPaths`,
  `fanoutCap` and `jobs` are range-checked now and refused otherwise.
- `scripts/docs-check.py` check 15 holds Node's `AnalyzeOptions` to
  `RunOptions` as check 8 holds Python's keywords, with its own
  `NODE_DEFERRED_OPTIONS`, and fails on a key `build_options` never reads.
- SQL calls written without parentheses are labelled like the same call
  with them: a Groovy command expression (`sql.execute "INSERT …"`,
  `stmt.executeQuery "SELECT 1"`) and a Scala infix call
  (`st execute "…"`, `spark sql "…"`) now carry `sql-call:<library>`
  and their statement groups, under the same import, statement-keyword
  and static-receiver gates. Ruby, Elixir, Lua, Haskell, OCaml, F#,
  PowerShell, Bash and Clojure already did; Perl and Kotlin have no such
  form for a SQL API. Under `--externals`, a Groovy SQL call (with
  parentheses too) was counted twice, once as a `sql` site and once as
  the `groovy.sql`/`java.sql` site it is; it is now one `sql` site.
- **Objective-C dispatch fan-out.** `--dynamic-dispatch` and `--dead-code`
  added no Objective-C edges, so a subclass override called only through
  its superclass (`[self area]` in `Shape` reaching `Circle`'s `area`)
  and a protocol implementation were never linked. Objective-C now joins
  the inheritance fan-out: a superclass method links to each override of
  the same selector and kind, a protocol requirement to each adopter's
  implementation, categories and class extensions add their protocols to
  the class, and `@interface` relations written in `.h` headers (read as
  C or C++) are read too. Edges are `dyn`, `low`; the default graph is
  unchanged.

### Compatibility

- **Default graph:** unchanged by the Objective-C, front-end and SQL
  changes on their changed-path A/Bs (26 Objective-C repos, 9 Groovy and
  Scala SQL repos); a Groovy or Scala function calling a SQL API without
  parentheses now carries its `sql-*` labels.
- **`--dynamic-dispatch` / `--dead-code`:** Objective-C gains `dyn`
  edges, so Objective-C dead findings drop (39 over the corpus's
  Objective-C repos) and 16 move from `medium` to `low`.
- **`--externals`:** a Groovy SQL call is one `sql` site instead of two.
- **Node:** an out-of-range or fractional integer option now throws; a
  single-string `ignoreAttributes` still works.

### Performance

On the changed paths, before release: the front-end and Node changes do
not touch analysis (cgg's own source gives byte-identical `-t json`
before and after); the paren-less SQL and Objective-C changes were run
with `scripts/graph-ab.py` over the repos that reach them (9 Groovy and
Scala SQL repos, 26 Objective-C repos).

Release comparison against v0.20.1 (`scripts/compare-release.py`, all
500 corpus repos, `--jobs 1`; 0.20.1's timings read from the cache its
release left, only 0.20.2 timed): 604.3 s → 605.9 s (+0.3%), 105 repos
faster, none past the max(10%, 1 s) runway. The median per-repo delta is
+4.8% (+16 ms), a fixed offset that is largest on the smallest repos and
does not grow with repo size, so it reads as the two runs' machine state,
not added work; the largest absolute change is zig-zig, 20.5 s → 21.5 s
(+4.8%).

### Corpus

- Default graph: nodes, edges and entry points identical in all 500
  repos.
- `--dead-code`: findings changed only in the three Objective-C repos
  with superclass or protocol overrides: app-sequelace-appkit 2,064 →
  2,033, objc-afnetworking 103 → 96, app-simplenote-coredata 1,131 →
  1,130.
- `--externals=all`: app-openboxes-grails 73,029 → 72,967 sites and
  app-streama-grails 18,071 → 18,070, the Groovy SQL double count
  removed. One correct `jpa` site in app-openboxes-grails is now hidden
  by a pre-existing by-name guessed edge on the same line (in BACKLOG).

## [0.20.1] - 2026-12-20

Every call cgg labels as sending SQL now says what kind of statement it
sends: the calling function carries `sql-read`, `sql-write`, `sql-schema`,
`sql-proc` or `sql-transaction` in the default graph, read off the SQL
text, or `sql-<group>:api` from the database function's name when the text
is built at run time. `--externals` reports and filters SQL calls by those
groups, and cgg-taint-trace gains SQL sinks that select by them. **`--sink
sql` in cgg-taint-trace changes meaning** (see Compatibility). `--rollup`
estimates tokens close to a real tokenizer, so a JSON document no longer
folds several levels further than the same graph's mermaid. Repeated
mermaid labels name their file, JSON metrics agree with the document's own
edges, and Swift and F# members inside `#if` keep their owner.

### Added

- **SQL statement groups (default graph).** Each labelled SQL call is put
  in one or more statement groups, read off its text by the SQL reader
  (`cgg_core::stdlib::SqlGroup`, verb table `SQL_VERB_GROUPS`):

  | Group | Verbs |
  | --- | --- |
  | `read` | `SELECT`, `VALUES`, `TABLE`, `SHOW`, `DESCRIBE`; `COPY … TO` |
  | `write` | `INSERT`, `UPDATE`, `DELETE`, `MERGE`, `REPLACE`, `UPSERT`, `TRUNCATE`; `COPY … FROM`, `LOAD DATA` |
  | `schema` | `CREATE`, `ALTER`, `DROP`, `COMMENT`, `GRANT`, `REVOKE` |
  | `proc` | `CALL`; `EXEC p`, `EXECUTE p` |
  | `transaction` | `COMMIT`, `ROLLBACK`, `SAVEPOINT`, `RELEASE`; `BEGIN [TRANSACTION]`, `START TRANSACTION`, `SET TRANSACTION` |

  A `WITH` statement takes its main statement's group, plus `write` for a
  data-modifying CTE (`WITH d AS (DELETE …) SELECT …`). Text holding
  several statements gets every group it holds. A verb whose meaning is
  not fixed gets no group rather than a guess: `PRAGMA`, `SET`, `EXPLAIN`,
  `VACUUM`, `USE`, `DO`, `DECLARE`, `LOCK`, `COPY INTO`, a `BEGIN … END`
  block, `EXEC (…)`. The innermost function holding the call carries
  `sql-read`, `sql-write`, `sql-schema`, `sql-proc` or `sql-transaction`
  beside its `sql-call:<library>`. Attributes only: no SQL change adds or
  drops an edge.
- **Groups from the API's name (`sql-<group>:api`).** When the text is
  built at run time and has no statement to read, the database function
  supplies the group where its own documentation fixes the statement
  kind (`SqlCall::group`, set with `.with_group`), and the label is marked
  inferred: `sql-read:api`, `sql-write:api`, `sql-proc:api` (dropped when
  the same function also carries the plain label). Kept: Python
  `executemany` (write), asyncpg `fetch*` and pandas `read_sql*` (read),
  Prisma `$queryRaw*`, Spring `JdbcTemplate.query*`, JDBC `prepareCall`
  (proc), Android `rawQuery`, MyBatis `@Select`/`@Insert`/`@Update`/
  `@Delete`, ADO.NET `ExecuteReader`, Dapper `Query*`, EF Core
  `FromSql*`/`SqlQuery*`, Go `database/sql` `Query`, xorm `Query*`,
  Laravel `DB::select`/`selectOne`, Doctrine `fetch*`, ActiveRecord
  `find_by_sql`/`select_*`, Caqti `->*`, R DBI `dbGetQuery`, Perl DBI
  `select*` and others listed per row in the `cgg_core::stdlib::sql_text`
  tables. An API name keeps its group only where the corpus agrees: over
  the 218 corpus repos that use a SQL library, at most 5% and at most 2 of
  its literal-text sites name a statement outside the group (fewer than 5
  sites: only when its documentation names the statement kind, not merely
  that it returns rows). "Returns rows" is not "read": Go `QueryRow` ran
  `INSERT/UPDATE … RETURNING` at 36 of 306 sites, JDBI `createQuery` at 9
  of 50, sqlx `query_as` at 8 of 56, and Doctrine `executeQuery` ran DDL
  at 4 of 37, so those, JDBC `executeQuery` (5 of 572) and Spring `update`
  (4 of 98, `CREATE`) have no API group; 121 of the 298 API groups first
  written were removed this way. A function that runs any statement, or
  one documented for statements that return no rows, DDL included (JDBC
  `executeUpdate`, ADO.NET `ExecuteNonQuery`/`ExecuteScalar`, Dapper
  `Execute`, EF Core `ExecuteSql*`, Go `Exec`, PDO `query`/`exec`,
  `Invoke-Sqlcmd`, the shell clients), has none. When the text names a
  grouped statement and the API name's group is not among its groups, the
  text wins.
- **`--externals`: statement groups and a group filter.** A `sql` site
  carries `groups`, `groups_inferred` (the groups came from the API name)
  and `conflicting_api_group` (the API name's group the text overrode;
  only when the text yields a group), each omitted when empty. The text
  report adds a `groups` line per SQL library
  (`groups   read ×12 · write ×3 (1 inferred) · none ×2`).
  `--externals=sql:write,sql:schema` shows only the `sql` sites of those
  groups, inferred groups included, and counts the rest as withheld; `sql`
  alone shows every group and the ungrouped sites. The same spelling works
  in the Python (`externals="sql:write"`) and Node
  (`externals: ["sql:write"]`) modules and the C ABI's `"externals"`
  option. Leaves stay `<sql>::<library>::<VERB>`.
- **cgg-taint-trace: SQL sinks.** `--sink sql` sinks the SQL text argument
  of every call cgg labels `sql-call:<library>` in Python, JavaScript and
  TypeScript, read from cgg's own table of SQL APIs and per-file import
  gate rather than a hand-written regex. Only the argument the API takes
  its statement from is a sink (`execute(sql, params)` checks `sql`,
  `pool.query({ text, values })` checks `text`); bound parameters never
  are, and a tagged template whose holes the library binds
  (`` prisma.$queryRaw`…` ``, `` sql`…` ``) has no sink, while
  `$queryRawUnsafe(text)` does. `--sink sql:write,schema` keeps the calls
  of those statement groups (inferred groups count), `sql:none` the calls
  with no group. The same selectors work in a rules file
  (`"sinks": ["sql:write"]`), in cgg-py (`sinks=`) and in cgg-node
  (`sinks`). A finding at such a sink carries
  `sql: {library, callee, groups, groups_inferred}` (`TaintSqlSink`), and
  the text report adds a `SQL call:` line.
- **JSON `notices`.** A `-t json` document carries a top-level `notices`
  array holding what mermaid writes as `%%` comments: the ROLLED UP
  notice, the SYNTHESIZED/BEST EFFORT entry-node caveat and the
  unreferenced caveat (`cgg_format::notices`, one list for both formats).
  Absent when there is nothing to say.

### Changed

- **`cgg -h`/`--help` tells agents to read mermaid.** The help header now
  says to use the default mermaid output unless a program parses the
  result, and addresses AI agents and agent harnesses (Claude, OpenAI,
  Gemini, any LLM) directly: the same graph as `-t json` costs 11–26× the
  tokens (`o200k_base`, eight repositories in seven languages: 18.7× in
  all), so `-t json` is for code that parses it and for `--from-graph`.
  The `-t` help, its value list, the README flag table and the skill say
  the same.
- **`--rollup` token estimate.** The estimate
  (`max(words × 2.5, bytes ÷ 1.8)`) read JSON at 1.55–1.96× its real
  `o200k_base` size and mermaid at 1.00–2.05×, so under one budget a JSON
  document folded several levels further than mermaid. The budget still
  measures each format's own rendered size; the estimate (`tokens.rs`)
  now splits the text the way `o200k_base`'s pre-tokenizer does and
  charges each piece from a table fitted offline over 516 cgg outputs,
  plus 6%. Estimate ÷ real tokens, documents of 200 tokens or more (min /
  median / max): JSON 1.06 / 1.09 / 1.15 (was 1.55 / 1.63 / 1.96),
  mermaid 0.97 / 1.08 / 1.20 (was 1.00 / 1.30 / 2.05), dot 1.00 / 1.11 /
  1.19 (was 1.08 / 1.30 / 1.72). On a TypeScript tree a downstream
  consumer reported, `--rollup 100k -t json` now lands on `file` (66k
  real tokens) instead of `package` (12 nodes, 7k). No `--rollup 100k`
  output over the benchmark rows and four reviewed trees exceeds 100k
  real tokens.
- **Repeated mermaid labels say which node they are.** A qualified name
  several nodes share (every Go `main`, a method name in sibling
  packages, overloads) is followed by ` @ ` and the shortest path tail no
  other node of that name ends with, plus `:line` within one file and
  `#k` when even the line is shared: `main @ gen/main.go`. Unique names
  are unchanged (`cgg_format::labels`). cgg-taint-trace reads the location
  back when it maps a diagram onto a reanalysis. Over the benchmark rows
  and four reviewed trees, repeated labels went to none (Go: 7,986 of
  71,359; erlang-otp: 14,493 of 17,271). Un-rolled mermaid grows 0–10% in
  `o200k_base` tokens (TypeScript +10%, Go +3.9%, Swift +2%, Python
  +0.5%).
- **`--rollup-by package`.** 33 manifest names count (was 14), adding
  `Package.swift`, `deno.json[c]`, `setup.cfg`, `build.sbt`, `*.gemspec`,
  `rebar.config`, `*.fsproj`/`*.vbproj`, `*.cabal`, `dune-project`,
  `Project.toml`, `*.nimble`, `*.rockspec`, `project.clj`, `deps.edn`,
  `build.zig.zon`, `Makefile.PL` and an R `DESCRIPTION`
  (`package_manifest.rs`, `PACKAGE_MANIFESTS`). The root package is named
  after the name its manifest declares (Swift package, npm name, Go module
  path), else `.`, never the checkout directory's name. Files no manifest
  covers are still grouped by top-level directory, and the run says so (a
  stderr note, and `package_fallback_files` on the audit's `rolled_up`
  event).
- **A lone framework entry folds like the others.** A framework with one
  entry node passed through a rollup unfolded and read as
  `⟨framework entry callback⟩`; every entry group is now a group, keeping
  its route as its name, and a test harness is tagged by the cases it
  runs (`⟨test harness, 2334 cases — INFERRED⟩`).
- **The mermaid header no longer points at stderr.** It said "see the
  coverage table", which is printed to stderr and never travels with the
  file; it now says that a framework cgg has no rules for gets no entry
  node. `%%` comments are written unescaped (`<framework-entry>`); labels
  stay escaped.

### Fixed

- **Clojure: a bare call is a SQL library's only when the file refers
  it.** 0.20.0 labelled a file's own `query`/`execute!` functions and
  function-valued parameters as next.jdbc or clojure.java.jdbc calls. A
  bare call now counts only when the file `:refer`s the name from the
  library (`:refer [f]`, `:refer :all`, `:use`), and calls inside
  `(comment …)` and `#_` forms are not labelled. Corpus: 6 functions lose
  a wrong `sql-call:` and 29 wrong `--externals` sites are gone; every one
  was read at the source.
- **The SQL import gate admits only client imports.** A file importing
  only a driver's error module or error types (`asyncpg.exceptions`,
  `psycopg.errors`, `from pymysql.err import OperationalError`,
  `java.sql.SQLException`; `stdlib::SQL_ERROR_MODULES`,
  `SQL_ERROR_NAME_SUFFIXES`) no longer labels its calls as that driver's,
  in every language. Of the 67 corpus functions that lost a label, 62 were
  SQLAlchemy sessions or in-tree wrappers mislabelled as asyncpg, psycopg,
  pymysql or sqlite3; 5 lose a real driver call reached through an ORM or
  wrapper in a file that imports only the driver's errors.
- **Statement objects are not SQL text.** A variable holding a statement
  object a SQL library built (`stmt = select(T).where(…)`,
  `q = text("…")`, `q = q.returning(…)`) is not a `dynamic-sql` site, in
  the default labels and cgg-taint-trace's `sql` sinks alike (Python,
  JS/TS).
- **Line breaks in PHP heredocs and escaped text.** A heredoc's lines, and
  `\n`/`\r` escapes in any host language (PowerShell `` `n ``), are read
  as line breaks, so a `--` comment no longer hides the statement after
  it. Before, 19 languages missed `sql-read` on an escaped
  `-- comment\n SELECT …`, and a PHP heredoc
  `WITH RECURSIVE … SELECT` with `{$x}` holes got no group.
- **No conflict for ungrouped statements.** Text naming only `PRAGMA`,
  `SET`, `EXPLAIN` or other ungrouped statements records no conflicting
  API group and never falls back to the API's group (86 `--externals`
  sites in 22 corpus repos).
- **node-sqlite3 loaded as `require('sqlite3').verbose()`** is gated, so
  `db.get`/`all`/`each`/`run` with literal SQL are labelled.
- **Swift and F# members inside `#if` keep their owner.** Both grammars
  lose the enclosing type at a conditional-compilation directive, so
  `init`s and methods under `#if` came out as top-level `init`. Both
  plugins now re-parse a file that fails with its directive lines blanked
  (offsets unchanged; first branch only if that still fails), as the C#
  plugin already did (`plugins/conditionals.rs`, shared by the three).
  Swift owners are restored on every Swift corpus repo checked
  (swift-alamofire +675 edges, kaset +947); F# (fsharp-paket) +8
  callables and +103 edges, module paths restored.
- **JSON `metrics` agree with the document's own edges.** The confidence
  histogram, `edges` and per-language `edges` were summed as each
  resolver returned, so they counted reference edges the
  `--reference-edges` gate later dropped and never counted framework-entry
  and dispatch edges (a TypeScript tree reported 3,503 `high` beside
  2,528 in the graph, and no `low` beside 1,050). They are now read off
  the final graph after edge dedup (`edge_metrics`), and per-language
  `edges` is counted under the caller's language, so the buckets sum to
  the total.
- **A rolled-up JSON document describes itself.** Its `metrics` counts the
  rolled-up graph; `metrics.before_rollup` keeps the analysis's counts
  (unresolved, external and stdlib counts and timings describe the
  analysis in both).
- **`unresolved_calls` counts the records listed.** A call recorded by two
  passes (the generic `no-candidate-in-file` and a specific reason) was
  listed once in `-t json` but counted twice (TypeScript: 1,575 listed,
  1,902 counted). Run counters, per-language counts and per-file audit
  records now keep one record per call, the specific reason preferred, and
  FFI-pass records reach the per-file audit records.

### Compatibility

- **cgg-taint-trace `--sink sql` changes meaning.** Through 0.20.0
  `--sink sql` was the regex `sql` over call names (any callee containing
  "sql"); it now selects the labelled SQL calls' text arguments. Write
  `--sink '(?:sql)'` for the old meaning. The same applies to `sql` and
  `sql:…` in rules files and in cgg-py/cgg-node `sinks`. Reports that
  request no `sql` sink are byte-identical to 0.20.0's.
- **The default graph gains attributes**: `sql-<group>` and
  `sql-<group>:api` on functions labelled `sql-call:`. It loses wrong
  `sql-call:`/`dynamic-sql` labels (Clojure bare calls, error-only
  imports, statement objects). Swift and F# graphs change where members
  under `#if` regain their owner (new callables and edges).
- **Mermaid output changes** where labels repeat (an `@ path` suffix) and in
  the header's third and fourth lines; `--rollup` may settle on a
  different level than 0.20.0 for the same budget, since the estimate
  changed.
- **`-t json`**: `metrics` is read off the final graph (different numbers
  from 0.20.0 for the same tree), `unresolved_calls` counts change where
  records were double-counted, a rolled-up document gains
  `metrics.before_rollup`, and a document with a caveat gains `notices`
  (one with framework-entry nodes, on by default, always has one).
- **The stderr summary line** (`N callables, E edges (X cross-file), U
  unresolved`) counts the final graph too: edges after the reference-edge
  gate and dedup, unresolved calls once each. Scripts comparing it with a
  0.20.0 run see drops in nearly every repo with the graph unchanged.
- **`cgg.externals.v1`** gains `groups`, `groups_inferred` and
  `conflicting_api_group` on `sql` objects, and the `sql:<group>` kind
  tokens; reports without them are unchanged.

### Performance

On the changed paths, before release (development measurements). Each
branch was paired against the build without it, `--jobs 1`, median of 3
runs, over the corpus repos that use the libraries it touches:

| Change | Repos | Before | After | Change |
| --- | ---: | ---: | ---: | --- |
| Statement groups (core) | 218 SQL | 1,608.8 s | 1,586.8 s | −1.4% (noise), median 0% |
| API groups: JVM, .NET, Go, PHP | 98 | 880.8 s | 880.1 s | −0.07%, median −0.01% |
| API groups: native, scripting | 77 | 768.9 s | 769.7 s | +0.1%, median 0% |
| Group precision follow-ups | 218 SQL | 1,577.9 s | 1,579.1 s | +0.08%, median 0% |

No repo exceeded the max(10%, 1 s) runway in any of them (largest core
change erlang-otp +2.06 s, +4.6%). cgg-taint-trace without a `sql` sink
is unchanged; with `--sink sql`, over 82 Python/JS/TS repos, 1,131.8 s →
1,197.4 s (+5.8%, median per repo +0.06 s), the reparse and extraction
of files that name a SQL library. The rollup and format changes were not
timed separately; un-rolled mermaid output grows 0–10% in tokens.

Release comparison against v0.20.0 (`scripts/compare-release.py`, all
500 corpus repos, `--jobs 1`, minimum of two runs): 586.7 s → 604.3 s
(+3.0%), median per repo +1.8%, 172 repos faster. One repo is past the
max(10%, 1 s) runway, ql-codeql (22.1 s → 24.8 s, +12%; it holds Swift
test files the `#if` re-parse now reads). From this release on,
`compare-release.py` caches each binary's timings, so a release no longer
re-times the previous one.

### Corpus

On the changed paths, before release (`scripts/graph-ab.py` per branch
over the repos above):

- SQL: edges identical in all 218 SQL repos at every step. Measured over
  those repos with the final group table (before the import-gate and
  statement-object fixes below), 11,634 of the 14,163 functions labelled
  `sql-call:` carry a statement group: `sql-read` 5,835, `sql-write`
  4,162, `sql-schema` 3,197, `sql-transaction` 500, `sql-proc` 172, and
  inferred `sql-read:api` 255, `sql-write:api` 3, `sql-proc:api` 1.
  Requiring corpus agreement for API groups removed `sql-read:api` 117
  and `sql-write:api` 23 labels in 20 repos; the line-break fix added
  `sql-read` 3 and `sql-write` 1, all correct. The import-gate,
  statement-object and node-sqlite3 fixes then changed 70 functions'
  labels (62 of 67 removals read correct, 5 lost real calls as above).
- Precision, read at the source line: 30-site samples per text group
  (read, write, schema, transaction) and every `proc` site, 134 of 134;
  inferred labels of the native and scripting waves 27 of 29 (the other
  2 were the Clojure mislabels fixed above).
- cgg-taint-trace `--sink sql` over 82 Python/JS/TS repos with
  parameter-name sources: 3,479 findings at SQL sinks; 83 of the 87
  distinct sink calls judged in the first measurement were the statement
  text, and the follow-ups removed the 4 wrong ones (SQLAlchemy
  statements labelled asyncpg/psycopg) and one real test sink, and added
  one CodeQL `$ Alert` line. Every call flagged in CodeQL's JavaScript
  CWE-089 query tests is one of their `$ Alert` lines.
- Rollup and formats: over the benchmark rows and four reviewed trees, no
  repeated mermaid label remains and no `--rollup 100k` output exceeds
  100k real tokens.

Release comparison against v0.20.0 over all 500 repos: the default graph
changes only in Swift and F# repos holding `#if` (graph-ab over all 25:
15 change, +1,806 edges and +24 callables, mostly members renamed when
their owner returns; swift-alamofire +675, app-kaset-foundationmodels
+947, fsharp-paket +116, ql-codeql +33), framework entries +112 in two
of them, and dead findings in nine of them (1,849,735 → 1,849,655).
Nothing else changes. The stderr summary line's edge and unresolved counts
now come from the final graph (see Compatibility), so they fall in nearly
every repo against 0.20.0 (edges −80,551, unresolved −2,940,012 in all)
with the graph itself unchanged: app-grace-orleans reports 43,702 edges
where 0.20.0 reported 69,612, and both write the same 43,702.

## [0.20.0] - 2026-12-20

Every call that sends SQL to a database is now labelled in the default
graph, in the 30 host languages that have SQL clients: the function making
the call carries `sql-call:<library>`, and a stored procedure the SQL
calls that the tree defines in a `.sql` file is an edge from it. What the
SQL says (its verbs and procedures) is under `--externals`, as a new
`sql` kind. cgg-taint-trace gains an opt-in second pass over certain edges
only, and `--externals` symbols keep the name an import takes out of a
module, which renames symbols in existing reports.

### Added

- **SQL labelling (default graph).** The innermost function holding a
  database API call that is handed SQL text gets `sql-call:<library>`
  (`sql-call:sqlite3`, `sql-call:jdbc`, `sql-call:Dapper`, …), plus
  `dynamic-sql` when the text is built at run time and
  `dynamic-sql:parameter` when the built part names one of the function's
  parameters: the attributes SQL procedures already carried. A call counts
  only when the file imports or includes the library (or, where a library
  has no import, names one of its distinctive markers: `new PDO(`,
  `$wpdb`, `sqlite3_exec`, ActiveRecord's `find_by_sql`) and the text
  reads as SQL: a literal, a concatenation of literals and constants, a
  template, f-string, heredoc or format call, starting with a statement
  keyword; a stored procedure's name (`callproc("p")`,
  `CommandType.StoredProcedure`, `SimpleJdbcCall`); or, for an API whose
  argument is always SQL, computed text. ORM builders with no SQL text
  (`session.query(User)`, `Model.objects.filter(…)`,
  `db.Where(&User{…})`), `execute("x")` on an unrelated object and prose
  (`"Select a file."`) are not labelled. The tables are
  `cgg_core::stdlib::SQL_TEXT_APIS` and one module per language group
  under `cgg_core::stdlib::sql_text`, read by `cgg_lang::sql_text`.
  - **Where the text sits.** An annotation labels the method it sits on
    (Spring Data `@Query(…, nativeQuery = true)`, `@Procedure`, MyBatis
    `@Select`, JDBI `@SqlQuery`, Room `@Query`, Hibernate `@SQLInsert`,
    `@NamedNativeQuery`; JPQL and HQL are not SQL and stay unlabelled). A
    C#/PowerShell command object is read at the `Execute…` call that runs
    it (`new SqlCommand("…", c)`, an initializer's `CommandText = …`, the
    last `cmd.CommandText = …` before the call). Shell database clients
    are labelled: `psql`, `mysql`, `mariadb`, `sqlite3`, `sqlcmd`,
    `bq query`, `clickhouse-client` and `duckdb`, directly or behind
    `sudo`/`docker exec`/`kubectl exec`/`gosu`, with the statement from a
    flag, a here-document, a here-string or an `echo … |` pipe (`-f file`
    and `< file.sql` read as `SCRIPT`), and PowerShell `Invoke-Sqlcmd`,
    `Invoke-DbaQuery` and `Invoke-SqliteQuery`. A shell command at a
    script's top level has no function to label and shows only under
    `--externals`, at `<toplevel>`.
  - **Prepared statements.** The prepare call (`prepareStatement("…")`,
    `Prepare("…")`, `$pdo->prepare("…")`, `conn.prep("…")`) carries the
    text; a run call through the statement it returned
    (`ps.executeQuery()`, `stmt.Query(x)`, `$stmt->execute([…])`,
    `conn.exec_drop(&stmt, …)`) is no second site and never
    `dynamic-sql`. C text built in a buffer (`strcpy`, `strcat`,
    `sprintf`) is read as that text.
  - **Fragments.** A query-builder fragment (jOOQ `DSL.field/table/
    condition/sql`, knex `*Raw`, Sequelize `literal`, Ecto `fragment`,
    ActiveRecord `where("…")`, Laravel `…Raw`, GORM/bun/xorm `Where`,
    a fragment-capable tagged template or interpolator) counts only when
    its text holds white space, an operator or punctuation, a hole, or a
    SQL keyword: `DSL.table("locks")`, `fragment("step")` and
    `orderByRaw('created_at')` name a table or column and are not SQL.
  - **Bound versus spliced.** Interpolation the library binds as
    parameters is not `dynamic-sql`: Scala `sql"…"` interpolators (doobie,
    Slick, ScalikeJDBC, Skunk, Anorm, Quill), EF Core
    `FromSqlInterpolated`/`ExecuteSqlInterpolated`, a Groovy GString
    literal handed to `groovy.sql.Sql`, Swift PostgresNIO `query`, SQLKit
    `raw` and GRDB `literal:`. Slick `#$x` and Swift `\(unsafeRaw: x)`
    splice text and are. A JVM argument declared with a type that holds no
    text (`PreparedStatementCreator psc`, a `Boolean`) is not SQL text, and
    a JVM member call through a class name (GORM's
    `Book.executeQuery("…")`, which is HQL) is not labelled.

  | Languages | Libraries | Functions labelled |
  | --- | --- | ---: |
  | Python, JavaScript, TypeScript | sqlite3, psycopg2/psycopg, PyMySQL, MySQLdb, mysql-connector, oracledb, pyodbc, DuckDB, asyncpg, aiosqlite, aiomysql, aiopg, SQLAlchemy, Django, pandas, PySpark, Peewee, records, databases; pg, pg-promise, mysql/mysql2, better-sqlite3, sqlite3, `node:sqlite`, `bun:sqlite`, libSQL, Knex, Sequelize, TypeORM, Prisma, postgres.js, Drizzle, Kysely, Slonik, Vercel/Neon Postgres, mssql, DuckDB | 4,550 |
  | C, C++ (`EXEC SQL`) | embedded SQL, `sql-call:embedded-sql` | 663 |
  | Java, Kotlin, Scala, Groovy | JDBC, Spring JDBC and Spring Data, JPA/Hibernate native queries, MyBatis, JDBI, jOOQ, Android SQLite, Room, R2DBC, Vert.x, Spark, Exposed, doobie, Slick, ScalikeJDBC, Skunk, Anorm, Quill, `groovy.sql.Sql` | 3,027 |
  | C#, F# | ADO.NET providers, Dapper, EF Core and EF6, NHibernate, PetaPoco, SqlKata, Npgsql.FSharp, Donald, FSharp.Data.SqlClient | 613 |
  | Go | database/sql, sqlx, pgx, GORM, bun, xorm, beego ORM, squirrel, goqu | 1,343 |
  | PHP | PDO, mysqli, pgsql, SQLite3, Laravel, Doctrine DBAL/ORM/Migrations, WordPress `$wpdb`, Yii, Drupal, CodeIgniter | 1,219 |
  | Rust | sqlx, diesel, rusqlite, duckdb, tokio-postgres, sea-orm, mysql, mysql_async, tiberius | 616 |
  | Ruby | ActiveRecord, pg, mysql2, sqlite3, Sequel | 424 |
  | C, C++, Objective-C | SQLite, libpq, MySQL and ODBC C APIs; Qt SQL, libpqxx, SOCI, SQLiteCpp; FMDB | 402 (C 387, C++ 15) |
  | Swift, Dart | SQLite, GRDB, SQLite.swift, FMDB, PostgresNIO, SQLKit; sqflite, drift, sqlite3, postgres, mysql1 | 187 (Swift 157, Dart 30) |
  | Elixir, Erlang, Haskell, OCaml, Clojure, R, Julia, Lua, Perl, PowerShell, Bash, Zig | Ecto, Postgrex, MyXQL, Exqlite; epgsql, mysql-otp, `odbc`, esqlite; the `*-simple` libraries, persistent, IHP, hasql; Caqti, ppx_rapper, ocaml-sqlite3, postgresql-ocaml; next.jdbc, clojure.java.jdbc, Korma; DBI, RODBC, sqldf, `glue_sql`, dbplyr; DBInterface.jl, LibPQ.jl; LuaSQL, lsqlite3, lua-resty-mysql, pgmoon, Lapis; Perl DBI, Mojo::Pg/SQLite/mysql; `Invoke-Sqlcmd` and kin, ADO.NET; the shell clients; zig-sqlite | 1,075 |

  Counts are corpus functions that gained `sql-call:<library>`, each
  wave measured over the corpus repos that use its libraries (C and C++
  embedded SQL: sql-db2samples). The libraries with the most labelled
  functions: jdbc 1,425, SQLAlchemy 1,382, sqlite3 735, embedded-sql 663,
  database/sql 654, laravel 561, sqlx (Rust) 542, PySpark 476, TypeORM
  442, activerecord 422, jdbi 335, gorm 310. No Objective-C, Qt SQL,
  libpqxx, SOCI, SQLiteCpp, R, Julia or Zig code in the corpus calls these
  libraries; those rows are checked by fixtures only. Apex (SOQL is not
  SQL) and the languages with no SQL client are listed, with the reason,
  in `cgg_core::stdlib::SQL_NA`.

  **Precision**, read site by site against the source line: Python/JS/TS
  100 of a random 100; Java, Kotlin, Scala, Ruby, Rust, C (outside
  `EXEC SQL`), Swift and Dart 60 of 60 each; C# 60 of 60; F# 20 of 20;
  Bash, Clojure, Elixir, OCaml (Caqti) and Perl 50 of 50 each; every site
  for C++ (11), Groovy (68), Haskell (23), Lua (18), OCaml sqlite3 and
  ppx_rapper (13) and PowerShell (7); Go 58 of 60 and PHP 60 of 60 after
  fixes (two Go `QueryRow("")` CodeQL test fixtures are read as computed
  text). Every false positive found in sampling was fixed before release:
  GORM HQL statics in Groovy (20 sites), a diesel chain read as
  tokio-postgres and drift's `select(table)` read as Dart sqlite3 (4), a
  Clojure call through another namespace, Mojo::SQLite labelled
  Mojo::Pg, ent's generated `driver.Query`, a WordPress `prepare`
  fragment, a bare `->createCommand(` that labelled Laravel/Symfony
  console code as Yii, and zod's `z.literal(X)` read as Sequelize.
- **Host code reaches in-tree SQL procedures (default graph).** A
  procedure or function the SQL text calls (`CALL p`, `EXEC p`,
  `{call p(?)}`, `callproc("p")`, `SELECT f(x)`, a stored-procedure
  command) that the tree defines in a `.sql` file is an edge from the
  host function, `Via::Ffi("host-sql")`, resolver `ffi-linker` (names
  compared ignoring case; copies narrow to the nearest at `medium`).
  Builtins, system schemas and the PostgreSQL, MySQL, SQL Server, SQLite
  and Oracle builtins of `stdlib/sql_dialects.txt`
  (`pg_advisory_xact_lock`, `JSON_EXTRACT`, `GETUTCDATE`) bind nothing.
  Corpus: 126 edges (Java 45 in 4 repos; C 26 and Perl 17 in
  sql-db2samples, from ODBC and DBI `CALL` statements to the DB2
  procedures; C# 24 in 3 repos; Rust sqlx/diesel calls of PL/pgSQL
  functions 14 in app-dickgrowerbot-teloxide, app-axum-cratesio and
  app-lemmy-actix).
- **`--externals` kind `sql`.** Each labelled call is a `sql` site of the
  API's library named by the statement's first verb
  (`<sql>::sqlite3::SELECT`, `<sql>::jdbc::CALL`, `<sql>::pg::<dynamic>`
  for text with no literal head), carrying `sql: {verbs, procedures,
  dynamic, parameter}` (`ExternalKind::Sql`, `ExternalSite::sql`,
  `SqlStatement`). The call's library site becomes this site (its
  evidence kept, else `sql-api`), so every call that leaves the tree is
  still counted once; an `EXEC SQL` statement or shell client command no
  bucket holds is a site of its own.
- **cgg-taint-trace `--certain-pass` (opt-in).** The tracer's bounded
  abstractions (`types`, `inline_depth`, `inline_budget`, `loop_passes`,
  …) are shared by every flow of a run, so a run following many uncertain
  edges could spend them on guessed paths and drop a flow over certain
  edges: a library caller saw SQL sinks and SSRF sources appear only
  under `--skip-uncertain`. With `--certain-pass`
  (`TraceOptions::certain_pass`, cgg-py `certain_pass=`, cgg-node
  `certainPass`), when the first pass hits a lossy cap the graph's edges
  can cause (any but the parse-time `unsupported_construct` and
  `missing_graph_callable`) or does not converge, the engine runs again
  over the edges cgg marks with no uncertainty cause and with no by-name
  method fan-out (registry inference kept), and the findings join. A flow
  both passes found is reported once, with the certain pass's trace; a
  flow only the certain pass found is added. The report is a superset of
  a `--skip-uncertain all --no-name-fanout` run's. `stats.certain_pass`
  (`TaintCertainPass`) says whether it ran and why (`first-pass-incomplete`,
  `first-pass-complete`, `first-pass-certain`) and, when it ran, its
  findings, added findings, certain traces, convergence and truncations;
  the text report adds a `Certain-edges pass` line. Over 120 Python,
  JavaScript and TypeScript corpus repos it ran in 90 and added 640
  findings in 22 (189 at sink sites never reported before, in 12) for
  +51% total time, which is why it is off by default.
- **cgg-taint-trace: `certain_path` on every finding.** True when every
  call hop of the flow is a graph edge with no uncertainty cause or a
  `registry`/`tracer` binding, never a by-name hop, judged over the whole
  witness (`TaintFinding::certain_path`).

### Changed

- **`--externals` symbols keep the name an import takes out of a
  module. Symbol names in existing `--externals` reports change.**
  0.19.5 wrote a call through a from-style import under the module
  alone, so two names out of one module were one symbol:
  `from Crypto.Cipher import AES, DES` made both `DES.new(…)` and
  `AES.new(…)` `Cipher.new`. Now they are `Cipher.DES.new` and
  `Cipher.AES.new`, and the chained `DES.new(…).encrypt` is
  `Cipher.DES(…).encrypt`. A renamed import is written under the name the
  module exports it as (`from os.path import join as pj; pj(…)` is
  `path.join`; `import { Class as SchemaClass }` is `Class`). The same
  holds for JS/TS named imports and destructured `require`s and for
  receivers followed back to such a name; a JS/TS default import keeps its
  local name and is never written `default`. Over 321 corpus repos that
  use these forms: Python 86,610 sites gained the imported name and 2,501
  were renamed to the exported name; TypeScript 110,979 and 3,113;
  JavaScript 4,124 and 348. Site counts and libraries are unchanged in
  these languages, and Java, Kotlin, Scala, Groovy, Clojure and Zig
  reports are unchanged (their imports already name the member, or the
  calls are bare).
- **`--externals`: name lists in Dart, Haskell, Erlang, Perl and Fortran
  imports attribute bare calls.** Dart `show A, B` without a prefix,
  Haskell `import M (f)`, Erlang `-import(m, [f/1])`, Perl
  `use M qw(f)` and Fortran `use m, only: f` now attribute a bare call
  through a listed name to that module (`selective-import`). Before it
  was `unattributed`, or matched by name to the standard-library screen
  (Perl `min`/`uniq` as `CORE`, Haskell `encode` as `Prelude`). A Haskell
  qualified-only import still binds no bare name, and a hiding list or a
  Perl `:tag` binds nothing. Sites moved from `unattributed` to a
  library: Fortran 6,419, Perl 2,611, Haskell 1,293, Dart 570, Erlang 62;
  the import replaced a name-screen guess at 3,216 Perl, 2,113 Haskell,
  389 Fortran, 213 Dart and 4 Erlang sites. 4 Dart chain sites through a
  `show`n function (`pow(…).toInt`) are now `unattributed`, as every
  other from-import already was.
- **`--externals`: a database call is a `sql` site.** A call that was a
  `third-party` or `stdlib` site named by its method chain
  (`connect(…).cursor(…).execute`) is now a `sql` site named by its verb
  (`SELECT`) or `<dynamic>`. Bare `--externals` now shows
  `third-party,system,native,process,sql`, so a standard-library database
  call (Python `sqlite3`) that bare `--externals` withheld as `stdlib` is
  shown.

### Fixed

- **Shell scripts named as tests are test code.** A Bash script named
  `*_tests.sh`, `test_*.sh`, `*_test.bash`, `*_tests.bash` or
  `test_*.bash` gets a file-name test role, as `*_test.sh`, `*.bats` and
  `setup_suite.bash` already did (a root-level `cluster_tests.sh` had
  none). In the 23 corpus repos holding such files, 125 Bash files changed
  role (109 from none, 16 from `directory` to `file-name`) and 16
  low-confidence dead-code findings moved to test scope. No edge changed
  (46 repos).

### Performance

On the changed paths, before release; each wave was measured on the
corpus repos that use its libraries plus a control of the same languages'
repos without one, paired against the build without it, `--jobs 1`,
median of 3 runs (5 for re-timed outliers):

| Wave | Repos | Before | After | Change |
| --- | ---: | ---: | ---: | --- |
| Python, JS/TS (default graph) | 12 SQL-heavy | 259.3 s | 263.4 s | +1.6%; largest app-superset-fab +0.81 s (+2.0%) |
| Python, JS/TS (`--externals=all`) | 6 | 77.8 s | 78.6 s | +1.0% |
| Python, JS/TS control | 9 | 8.09 s | 8.19 s | median +0.0% |
| Java, Kotlin, Scala, Groovy | 36 + 5 control | 425.7 s | 425.0 s | −0.2%, median −0.03%; largest +4.2 s (+5.1%) on the largest Scala repo (4,303 files) |
| C#, F#, Go, PHP | 61 incl. 6 control | 477.0 s | 484.6 s | +1.6%, median +0.0%; largest an EF Core C# app +3.5 s (+8.7%) |
| Ruby, Rust, C, C++, ObjC, Swift, Dart | 45 + 8 control | 398.8 s | 393.6 s | −1.3%, median +0.01%; largest repeatable app-sqlitevec-sqlite +0.15 s on 0.62 s |
| Functional and scripting | 47 | 345.7 s | 347.6 s | +0.5%, median +0.0%; largest app-coolify-livewire +2.4 s (+8.3%) |
| Functional and scripting control | 11 | 26.3 s | 25.1 s | noise |

No repo exceeds the max(10%, 1 s) runway; the cost sits where the labels
are. cgg-taint-trace without `--certain-pass` is unchanged (10 of the 120
Python/JS/TS repos, each run twice per binary in alternating order:
55.1 s → 54.8 s). With `--certain-pass`, paired against 0.19.5 over all
120: 1,501.7 s → 2,262.5 s (+50.7%, median per repo +36.6%); +53% in the
90 repos where the pass ran, none in the 30 where it did not.

Release comparison against v0.19.5 (`scripts/release.sh`, all 500 corpus
repos, paired, `--jobs 1`): 676.8 s → 684.9 s (+1.2%), median per repo
+0.1%. One repo exceeded the runway in that run, app-ocamlorg-dream
(9.4 s → 12.5 s), and re-timed in three alternating pairs it was noise
(0.19.5 16.9–18.1 s, 0.20.0 16.9–17.1 s on a busier machine).

### Corpus

On the changed paths, before release (`scripts/graph-ab.py` per wave over
the repos above, plus sql-db2samples and sql-tsqlt):

- Edges: only `host-sql` edges were added (126, listed above). No edge
  was dropped or changed; callables, unresolved sites and dead-code
  findings are identical apart from the Bash test-role change.
- Attributes, measured once with the final build against 0.19.5 over
  all 218 corpus repos that use a SQL library (`scripts/graph-ab.py`, 0
  repos excluded): 14,169 functions gained `sql-call:<library>`,
  `dynamic-sql` 3,857 and `dynamic-sql:parameter` 1,320; no attribute
  was removed. By language: Python 3,107, Java 2,419, Go 1,348,
  TypeScript 1,343, PHP 1,217, C 793, Rust 616, C# 533, Ruby 378,
  Clojure 330, Scala 298, OCaml 282, C++ 277, Kotlin 276, Elixir 251,
  Perl 161, Swift 132, Erlang 102, JavaScript 91, F# 71, Groovy 52,
  Dart 30, Lua 24, Haskell 23, Bash 13, PowerShell 2. The same run: 126
  `host-sql` edges in 10 repos (52 `high`, 74 `medium`), no edge
  dropped or changed, and 32 Bash helper functions given a test role.
  `.sql` graphs of sql-db2samples and sql-tsqlt are unchanged apart from
  the `host-sql` edges into them.
- `--certain-pass` over 120 repos: findings 58,962 → 59,602. Every
  0.19.5 finding and every `--skip-uncertain all --no-name-fanout`
  finding is in the report; forced on the 30 runs whose first pass did
  not call for it, the pass added nothing.

Release comparison against v0.19.5 (all 500 corpus repos): the default
graph changed in the same 10 repos and by the same 126 `host-sql` edges
as above, and nowhere else; callables, unresolved sites and entries are
unchanged in every repo. Dead-code findings changed in 13 repos, all
fewer: 7 of the 10 with new `host-sql` edges (−1 to −33, sql-db2samples
the most), and 6 (app-alarik-vapor, app-apisix-openresty,
app-tigerbeetle-zig, app-trailblaze-koog, erlang-otp, hcl-terraform-aws;
−1 to −7) where the findings were in Bash files now named as tests
(`*_tests.sh`, `test_*.sh`), which are withheld without `--include-tests`.

### Compatibility

- **The default graph gains attributes and edges, and loses none.**
  Callables that send SQL carry `sql-call:<library>`, `dynamic-sql` and
  `dynamic-sql:parameter`; host functions gain `Via::Ffi("host-sql")`
  edges to in-tree SQL procedures. Bash scripts named as tests move to
  test scope, which moves their dead-code findings.
- **`--externals` reports change**: symbols gain the imported name,
  name-list imports attribute bare calls, database calls are `sql` sites
  named by verb, and bare `--externals` shows the new `sql` kind.
  `cgg.externals.v1` gains the kind `sql`, the `sql` object on a site and
  the evidence `sql-api`.
- **cgg-taint-trace**: every finding gains `certain_path`; otherwise a
  report without `--certain-pass` equals 0.19.5's (checked byte for byte
  on 10 corpus repos). `TraceOptions` gains `certain_pass` (off by
  default) and `TaintStats` the optional `certain_pass`.

## [0.19.5] - 2026-12-19

Requests from a library caller: a taint trace now says how sure cgg was
of each graph edge it followed, and a SQLAlchemy query chain stays
SQLAlchemy's under `--externals`. Both are opt-in or report-only; the
default graph does not change.

### Added

- **cgg-taint-trace: a `graph` hop carries the edge's grade.** A step
  through a cgg edge said `binding: "graph"` whether cgg was certain of
  the edge or bound it by name alone. It now also carries the edge's
  `confidence` and, below `high`, `uncertain` (`name-only`, `candidates`,
  `guessed-type`, `overloads`, … as `-t json` writes it on the edge). A
  hop through `db.query(…).first(x)` that reached an in-tree `first` by
  name now reads `confidence: "medium", uncertain: "name-only"`.
- **cgg-taint-trace `--skip-uncertain CAUSES`** (comma-separated causes,
  or `all`): follow no graph edge cgg marks with them, to measure what
  such edges contribute; `stats.skipped_uncertain_edges` counts the edges
  left out. An unknown cause is an error. Python `skip_uncertain=`, Node
  `skipUncertain`; `cgg_taint_trace::UNCERTAINTY_CAUSES` lists the names.

### Fixed

- **`--externals`: a SQLAlchemy session's `query(…)` kept its library only
  for that call.** `query` is a payload name (`request.query`), so the
  value it returned was read as data and the chain after it went
  unattributed: `q = db.query(User); q = q.filter(c); q.all()` named only
  `Session.query`, on a typed parameter or a constructed session alike.
  `RECEIVER_LIBRARY_OBJECT_METHODS` lists library methods that return the
  library's own object despite such a name; SQLAlchemy's `query` is its
  one row (Python only: the table is per library). Any other library's
  `query(…)` is still read as data.

### Performance

Release comparison against v0.19.4 (`scripts/compare-release.py`, 500 corpus
repos, paired, `--jobs 1`): total 596.4 s → 598.2 s (+0.3%), median per-repo
delta −0.3%. One repo was over the runway, `app-ocamlorg-dream` (9.6 s → 12.5 s).
This release changes no OCaml path. A paired rerun gave 18.1 s and 16.3 s for
0.19.4 against 16.2 s and 16.2 s for 0.19.5: noise.

On the changed paths, before release:

- cgg-taint-trace over 119 Python, JavaScript and TypeScript repos, paired
  against 0.19.4: 1,161.6 s → 1,110.7 s.
- `--externals=all` over the 24 corpus repos importing SQLAlchemy, paired,
  `--jobs 1`: 275.1 s → 255.4 s.

### Corpus

Release comparison against v0.19.4: callables, edges, cross-file edges,
unresolved sites, entries and dead-code findings are identical in all 500
repos. The default graph did not change.

On the changed paths, before release:

- cgg-taint-trace, 119 repos: every report identical to 0.19.4's once the
  new `confidence` and `uncertain` fields are removed (32,021 findings).
  Of 573,781 `graph` hops in them, 381,257 are `high`, 102,435
  `name-only`, 74,977 `candidates`, 14,630 `guessed-type`, 94 `overloads`
  and 388 `low` with no cause. With `--skip-uncertain all` (1,689,058
  edges left out) 6,403 findings remain: most findings cross at least one
  edge cgg was not sure of.
- `--externals=all`, 24 SQLAlchemy repos: 1,286 more sites attributed in
  4 repos (`app-superset-fab`, `app-loom-agentcore`,
  `app-fastapi-dispatch`, `app-wazuh-autopilot-strands`), all
  `Session.query(…)` chains; no attributed site lost.

### Compatibility

- Default graph unchanged. Taint reports gain two optional step fields
  and one optional stat; their findings do not change.

## [0.19.4] - 2026-12-19

Requests from a library caller, and the issues of the same kind found
while doing them. `--externals` follows a library object into the files
that import it, through operators that keep its type, and through
connections and cursors. `cgg-taint-trace` gains JavaScript/TypeScript
destructuring, selectors that match on a literal argument, typed trace
steps, a report of the flows sanitizers stopped, and a run-to-run
determinism fix. Its by-name method guessing now needs class evidence.
User `[[framework]]` rules get the registrar guards built-in rules have,
and a new `registrar_args` filter. The default graph is unchanged.

### Added

- **`--externals`: a library object another in-tree module binds is
  followed (`imported-receiver`, medium).** `core.py: hub = fancyfw.Hub()`
  then `handlers.py: from core import hub; hub.on(…)` is `Hub.on` of
  `fancyfw`. Before this, cgg attributed that shape only within one file.
  The importing file's import is followed into the file the resolver's own
  module lookups name (`ModuleIndex`/`FileModules`), to that file's single
  module-level binding of the name. It composes with local chains
  (`h = hub; h.on()`, `cur = db.cursor(); cur.execute()`).
  - Python: from-imports, packages, `import a.b as m`.
  - JS/TS: named and namespace imports, `require` with
    `module.exports.x`/`exports.x`, and one re-export hop.
  - Go: package `var`s, through a qualified import or from a sibling file
    of the package.
  - Lua: `require` of a module returning a table (`M.x = …; return M`).
  - Rust: `use crate::m::X` of a `static`, with `Lazy`/`LazyLock`/
    `LazyCell` read as the value its closure makes.
  - Java, Groovy and Scala: static and object members (`Core.CLIENT`).
  - Kotlin: top-level properties.

  A name bound twice in the other file, rebound inside one of its
  functions (`global`), or shadowed by a local or parameter at the site is
  refused. Re-exports are followed at most 4 hops, with a cycle guard. No
  resolver reads anything new. C#, Swift, Dart, PHP and Ruby are N/A
  (wildcard imports, or no binding recorded for the value).
- **`registrar_args` for `[[framework]]` rules**: keep only registrations
  whose first string argument it names, exactly (ignoring ASCII case) or
  as `prefix*`/`*suffix`/`prefix*suffix` patterns (the `methods` syntax).
  With it set, a call with no string argument (`on(EVENT, h)`) never
  matches, and an event it names is taken even from the Node core list.
  Language-generic: verified for JavaScript, TypeScript, Python, Go,
  Kotlin, Ruby, PHP and C#.
- **cgg-taint-trace: selectors constrained by a literal argument.** A call
  selector may end in `?#N=REGEX` (positional argument N, from 0, the
  receiver not counted) or `?NAME=REGEX` (a keyword argument): the call
  matches only when that argument is a string literal the regex matches,
  never for a variable, an f-string with a field, a template with `${}`, a
  position after `*args`/`...spread`, or a missing argument.
  `^os\.getenv$@return?#0=^(QUERY_STRING|HTTP_.*)$` selects
  `os.getenv("QUERY_STRING")` and not `os.getenv("HOME")`. Sources, sinks,
  sanitizers and rules-file models, on the command line and in rules
  files. `global:` already selected JavaScript/TypeScript `process.env.X`
  and `process.env["X"]` reads (it was documented as Python-only); the
  docs now say so.
- **cgg-taint-trace: the languages it traces, machine-readable.**
  `cgg_taint_trace::SUPPORTED_LANGUAGES`, `cgg-taint-trace
  --list-languages` (one per line, or a JSON array with `-t json`),
  `cgg.taint_trace_languages()` (Python), `taintTraceLanguages()` (Node),
  and a `languages` field in every `cgg.taint.v1` report listing the
  languages the run traced.
- **cgg-taint-trace: a typed `kind` on every trace step** (`source`,
  `argument`, `return`, `call-return`, `response`, `mutation`, `model`,
  `template`, `constructor-store`, `sanitizer`, `sink`;
  `cgg_taint_trace::STEP_KINDS`) beside the unchanged English `operation`.
  A call hop (`argument`, `call-return`, `mutation`) also carries
  `binding`: `graph` (an edge of cgg's graph), `name` (the tracer's
  by-name method fan-out), `registry` (its callable-mapping inference) or
  `tracer` (its own resolution of a value or import with no edge), so a
  hop cgg never made is visible in the data.
- **cgg-taint-trace `--report-sanitized`** (`report_sanitized=` in Python,
  `reportSanitized` in Node, `TraceOptions::report_sanitized`): adds
  `sanitized`, the flows a sanitizer stopped, each naming the sanitizer
  selector, its site (`sanitizer_site`) and the source, with the trace. It
  runs the engine a second time; findings and stats come from the first
  run and are unchanged, and without the flag the key is absent.
- **cgg-taint-trace `--no-name-fanout`** (`TraceOptions::no_name_fanout`,
  cgg-py `taint_trace(no_name_fanout=True)`, cgg-node
  `taintTraceJson({ noNameFanout: true })`): bind no Python method call by
  name alone, to measure what the fan-out contributes.

The `cgg.taint.v1` schema change is additive: `languages`, `trace[].kind`,
`trace[].binding` and the opt-in `sanitized` are new; nothing was removed
or renamed.

### Fixed

#### `--externals`

- **A receiver holding an operator result on a library value keeps its
  library.** `d = Path.cwd() / "out"; d.mkdir()` was unattributed (or,
  where a guess was made, attributed to the wrong library); it is now
  pathlib's `Path.mkdir`, evidence `operator-result-receiver` (medium).
  Only operators a library type defines to return that type are read
  (`cgg_core::stdlib::RECEIVER_TYPE_PRESERVING_OPERATORS`): Python pathlib
  `/`, Rust std `Instant + d`, `SystemTime ± d`, `Duration ± d`, Kotlin
  `Path / s` in a file importing `kotlin.io.path.div`. A parenthesized
  receiver (`(root / "a").write_text(…)`) and a binding to a member a row
  says returns its own type (`TOP = Path(__file__).resolve().parent`) are
  read the same way. Other languages have no such operator on a library
  type a binding can name (JS/TS, Go, Java, PHP, Lua cannot overload for a
  library type; C#, Swift, Dart, Groovy only on platform types no import
  binds; Ruby `Pathname` values are not followed, since `require` binds no
  name; Scala os-lib occurs nowhere in the corpus).
- **`with lib.connect(…) as conn` is followed.** A Python `with`/`async
  with` target holds what its context manager enters as when the manager
  is one known to enter as its own library's object
  (`stdlib::RECEIVER_CONTEXT_MANAGERS`: PEP 249 `connect`/`cursor`,
  SQLAlchemy `begin`/`begin_nested`/`connect`/`Session`, pool
  `acquire`/`connection`). Other context managers (`TemporaryDirectory()`
  enters as a `str`) stay unread.
- **A library factory taken out by name is followed.** `from sqlalchemy
  import create_engine; engine = create_engine(url); engine.dispose()` is
  sqlalchemy's; only functions listed in
  `stdlib::RECEIVER_FACTORY_FUNCTIONS` (SQLAlchemy engine factories, PEP
  249 `connect` of sqlite3/psycopg/psycopg2/pymysql/MySQLdb/duckdb/
  aiosqlite, asyncpg `connect`/`create_pool`), never an arbitrary imported
  function.
- **A parameter annotation no longer shadows the import it names.** In
  name-first languages (Python, JS/TS, Kotlin, Scala, Swift, Rust)
  `def f(e: asyncio.Event)` made `asyncio` read as a parameter, which
  stopped following receivers built through that import in the function.
- **`Lazy::new(|| Client::new())` and proxy constructions
  (`LocalProxy(…)`, `stdlib::PROXY_CONSTRUCTORS`) are no longer read as
  the wrapping library's object** when a receiver is followed back to
  them. A call through such a `static` could be attributed to `once_cell`.
- **761 sites move from the generic `stdlib-screen` reading** (`builtins`,
  `builtin`, `kotlin`, `java.lang`) to the library they belong to: a
  module-level `log = logging.getLogger(…)` imported elsewhere is
  `logging`, an embedded `embed.FS` is `embed`.

#### cgg-taint-trace

- **The by-name method fan-out no longer turns an untyped library value
  into an unrelated in-tree class.** A Python method call cgg left
  unresolved for want of the receiver's type (`query.all()` on a
  SQLAlchemy query handed in as a parameter) used to bind to every in-tree
  method of that name (up to five), so a shared pagination helper became
  `self` of a plugin manager whose `all()` reaches `__import__`. Such a
  guessed edge is now followed only when the receiver's value carries a
  class that dispatches to the candidate: constructed from it, annotated
  as it, typed from a return within the traced flow (a call of a function
  holding a guessed site, with an argument of such a class, is inlined so
  the class reaches the site), declared by cgg's own refusal record,
  declared by the caller's class for the `self` field it is read from
  (`self.svc = svc` with `svc: Service`, `self.svc: Service`, `self.svc =
  Service()`; followed even past the five-candidate cap), or registered in
  the mapping the receiver was loaded from. An untyped parameter, an
  external call's result, or a value derived from them reaches no in-tree
  class by name. Python only: JavaScript and TypeScript have no name
  fan-out.
- **A conditional expression took its condition's taint.** `cmd = "true"
  if ok else "false"` (JavaScript/TypeScript `ok ? "true" : "false"`) was
  tainted whenever `ok` was, so a constant page chosen by a tainted flag
  read as reflected input (an implicit flow). The value is now its
  branches' only; the condition is still evaluated, so a sink inside it is
  still checked, and a tainted branch still taints the result. A
  JavaScript/TypeScript ternary is no longer disclosed as an unsupported
  construct. (A library caller's report.)
  The chosen branch also keeps its field structure, as a plain
  assignment does: before, a branch value was flattened, so a clean field
  of it (`(obj if c else None)["ok"]`) read as tainted. Over 119 Python
  and JavaScript/TypeScript repositories on the tracer's path, findings
  went 33,343 → 32,021 (1,404 lost, 82 gained, the gains values reaching
  a sink through a branch now that its structure is kept); every lost
  trace sampled ran through a condition or a clean field of a branch.
  Tracer time over them fell 1,148.7 s → 1,064.9 s.
- **JavaScript/TypeScript object destructuring kept no taint.** `const {
  host } = req.body`, a `{ body }` parameter, and destructuring of a
  tainted call result, local or `process.env` bound nothing, so every flow
  through a destructured name was missed (array destructuring worked).
  Each name an object pattern binds — shorthand, renamed, nested,
  defaulted (the default joins in), `...rest` (without the named fields),
  mixed with array patterns — in a declaration, an assignment `({ a } =
  x)`, a parameter list or a `for … of` head now reads the field `x.a`
  would read; a `global:` source naming the field's path
  (`global:^process\.env\.CMD$`) applies. Array-pattern holes (`const [,
  , t] = xs`) now count positions. Python `match` mapping and class
  patterns already bound their fields; tests now pin them.
- **The report could differ from run to run.** Where several graph
  callables settle on one function body (a bodiless TypeScript interface
  method declared inside a function, a Python function holding a nested
  function of its own name), the tracer kept whichever a randomly seeded
  `HashMap` yielded last, so `stats.sliced_callables` and
  `stats.iterations` varied between runs over one graph, and findings
  could too. The callable whose own span fits the body best, then the
  first in graph order, now stands for it, and the report is
  byte-identical on every run and at any worker count
  (`tests/determinism.rs`).

#### User `[[framework]]` rules

- **A user rule with a generic verb no longer takes every `.on(…)` of
  the tree.** A user rule now gets the registrar guards that hold whatever
  library it names: a JavaScript/TypeScript `network`/`queue` rule takes
  no event only Node's core servers, streams and child processes emit
  (`data`, `end`, `exit`, `request`, `upgrade`, …) and no registration
  through a receiver typed from `http`/`https`/`http2`/`net`/`tls`
  (unless a `detect` prefix names that module), and in a test file a user
  rule's registration counts only where the file carries the rule's
  evidence. With `{detect = [kafkajs, ioredis, bullmq, amqplib, nats,
  mqtt, redis], kind = "queue", registrars = ["on"]}` over 15 JS/TS apps,
  entry edges went 875 → 641; every one of the 234 dropped was a Node core
  event or a test file's client. Adding `registrar_args = ["message",
  "pmessage", "completed", "failed", "producer.*", "consumer.*"]` leaves
  32, the pub/sub and job-queue handlers.

### Known gaps

- `--externals`: `p = p / "x"` (a name reassigned through its own
  operator), untyped parameters, Java wildcard-import types, in-tree
  wrapper connections, and an engine bound twice in one scope are not
  followed; Kotlin `object` members, C#/Swift/Dart values, Rust
  `lazy_static!` and `OnceCell` imported from another file are not either.
- cgg-taint-trace: a guessed call inside a function is inlined one level
  deep; a `self.field` assigned from an annotated `__init__` parameter is
  typed by the tracer, not by cgg.
- A Java user registrar captures no handler (`this::m`, lambdas).

### Performance

Release comparison against v0.19.3, 500 repos, paired, `--jobs 1`: total
612.7 s → 609.8 s (−0.5%), median per-repo −0.3%, 260 repos faster, none
timed out. One repo was over the runway in the comparison (`zig-zig`,
19.2 s → 21.6 s); 0.19.4 changes no Zig code, and paired re-runs of the two
binaries on it took the same time (103.4/103.3 s against 103.7/102.6 s).

On the changed paths, before release:

- `--externals=all` (imported receivers, 100 of 256 repos on the path,
  paired, median of 3): control −1 ms median; flag overhead +5.0 s
  (+0.7% of 702.9 s), +4.7 s of it in the 59 repos whose report grew.
- `--externals=all` (operator, `with` and factory receivers, 132 repos):
  flag overhead 266.2 s → 268.9 s (+2.6 s), no repo slower than its noise
  band; control +0.9% within the 1.0% noise floor.
- cgg-taint-trace over the 78 Python repos where the old fan-out fired:
  972.2 s → 923.8 s; 25 JS/TS repos 89.9 s → 85.5 s. Over 253 repos
  reading environment sources, selectors and step kinds cost nothing
  (659.9 s → 660.1 s); `--report-sanitized` costs a second engine run,
  only when asked.
- User-rule runs over 15 apps: 136.7 s → 137.6 s (noise).

### Corpus

Release comparison against v0.19.3, 500 repos: callables, edges,
cross-file edges, unresolved sites, entries and dead-code findings are
identical in every repo (5,932,015 callables, 13,813,890 edges). Every
change in this release is opt-in (`--externals`, cgg-taint-trace, user
`[[framework]]` rules), so the default graph does not move.

On the changed paths, before release:

- `--externals=all`: 10,458 more attributed sites in 149 of 256 repos from
  imported receivers, and 9,344 more in 134 repos from operator, `with`
  and factory receivers (7,643 pathlib, 1,102 sqlalchemy, 65 psycopg, 58
  sqlite3, 37 duckdb, 30 aiosqlite, 29 Rust std, 110 Kotlin java.io); 368
  attributed sites get a more exact symbol or a corrected library (`out =
  root / "x"; out.mkdir()` was pandas' `DataFrame.mkdir`, now pathlib's
  `Path.mkdir`). No site became unattributed.
- cgg-taint-trace findings over the 78 Python repos where the old fan-out
  fired: 26,761 → 15,830. 11,632 lost (10,089 in one repo, almost all a
  `bytes.decode()` bound by name to an in-tree JWT manager's `decode`),
  including about 18 real flows through a service locator or a
  configuration-chosen backend, where no class is visible; 701 gained.
  JavaScript/TypeScript destructuring: +22 findings over 27 repos.
- cgg-taint-trace conditional expressions, 119 repos: 33,343 → 32,021
  findings (1,404 lost, 82 gained).

### Compatibility

- The default graph is unchanged. Graphs built with user `[[framework]]`
  rules may lose entry edges a Node core event or a test client made.
- `--externals` reports gain sites and the evidence values
  `imported-receiver` and `operator-result-receiver`; some sites change
  library or symbol (corrections).
- `cgg.taint.v1` gains `languages`, `trace[].kind`, `trace[].binding` and,
  with `--report-sanitized`, `sanitized`. Python findings that rested only
  on a by-name guess with no class evidence are gone; `--no-name-fanout`
  removes guesses entirely.

## [0.19.3] - 2026-12-18

Every way a program leaves itself — a foreign-function declaration, a call
through a library loaded at run time, a spawned program, a shell command
or a fork — is now an exit node under `--externals`, hung off the function
that makes it. The default graph is unchanged: all of this runs only under
`--externals`, and no resolver reads what it records.

### Fixed

#### Native exits

- **A foreign-function declaration's native exit hangs off the
  declaration, not the file.** The declared callable is the caller when
  the plugin records one (C#/F# `DllImport`/`LibraryImport`, Rust
  `extern` blocks, Java/Kotlin/Scala/Groovy `native`/`external`, Go
  `//go:linkname`, Dart `@Native`, Zig `extern fn`, Fortran `bind(c)`,
  Lean `@[extern]`, Erlang/Elixir NIF stubs, C/C++ `__declspec(dllimport)`
  prototypes); otherwise the exit hangs off each call that uses the
  declaration (Haskell `foreign import`, OCaml `external`, Swift
  `@_silgen_name`, PowerShell `Add-Type`, Lua `ffi.C`, R `.Call`, Ruby
  `attach_function`, PHP `FFI::cdef`, Perl FFI::Platypus, Python cffi,
  JS/TS koffi, ffi-napi and `Deno.dlopen`). Only a declaration nothing
  uses stays at `<toplevel>::<file>`. The library is the one the source
  names (`#[link]`, `#pragma comment(lib)`, `System.loadLibrary`,
  `nif_library()`, `PACKAGE=`, …), or a placeholder when it names none
  (`<c-abi>`, `<jni>`, `<dllimport>`, …). Readers are multi-line, follow
  `EntryPoint`/`#[link_name]`/`symbol:` renames and are gated by
  `cgg_core::stdlib::FOREIGN_DECL_MARKERS`. On 118 corpus repos that use
  these forms, top-level native exits fell from 817 to 542 (C# 227 → 1,
  Zig 198 → 0) and declaration sites rose from 2,524 to 4,244.
- **Calls through a library loaded at run time are that library's native
  symbols.** A handle bound to a load with a literal name
  (`lib = ctypes.CDLL("libfoo.so")`; `lib.foo_init()`), a lookup by a
  literal name (`dlsym`, `GetProcAddress`, libloading `get`, Go
  `NewProc`/`FindProc`, koffi `func`, Dart `lookup`/`lookupFunction`, Zig
  `lookup`, Julia `dlsym`, `NativeLibrary.GetExport`, Fiddle, DynaLoader,
  R `getNativeSymbolInfo`, JNA `getFunction`), and a call through the
  pointer a lookup returned (`proc.Call()`, `SyscallN(proc.Addr())`, a C
  function pointer) are `native::<library>::<symbol>`, evidence
  `loaded-library-receiver` (`medium`). The library is `<self>` for the
  process's own symbols (`RTLD_DEFAULT`, `ffi.C`, `CDLL(None)`,
  `DynamicLibrary.process()`) and `<dynamic>` when the load names no
  literal. C/C++ wide-string library names (`L"ntdll.dll"`) and Kotlin and
  Swift load calls now read their literal; koffi's leading calling
  convention (`lib.func('__stdcall', 'f', …)`) is not read as the symbol.
  A Rust handle bound inside `unsafe { Library::new(…) }` (the usual
  form since libloading 0.7) is followed too.
  On 115 corpus repos, native sites rose from 1,610 to 2,314.

#### Process exits

- **Every spawn, fork and shell form is a `process` exit**, in the 38
  languages that have one (each with a row in
  `crates/cgg/tests/externals_process.rs`; the other 12 have a reason in
  `PROCESS_NA`). The library is the program, read from the literal's
  first word after paths and environment assignments are stripped and
  shell `-c`/`/c`/`-Command` bodies and wrappers (`sudo`, `env`, `nohup`,
  `xargs`, `exec`, `eval`, `time`) unwrapped; `<dynamic>` when the program
  is computed, `<fork>` for a fork that runs no new program. The symbol is
  the API with its module (`child_process.exec`, `os.system`,
  `subprocess.run`), also for a dynamic spawn. A per-API table,
  `cgg_core::stdlib::PROCESS_PROGRAM_ARGS`, names the argument holding the
  program. New forms include backticks, `qx`/`%x`, Perl open-pipes,
  Groovy `.execute()`, Scala `.!`/`!!`, `ProcessStartInfo.FileName`,
  `NSTask.launchPath` and `Process.executableURL` read through to the
  call that starts them, Go `exec.Cmd{Path:…}`, Nix `runCommand`/
  `writeShell*`, HCL `local-exec` and `data "external"`, SystemVerilog
  `$system` and T-SQL `xp_cmdshell`. JavaScript `require('child_process').m`,
  a destructured `await import('node:child_process')`,
  `util.promisify(cp.execFile)` and default imports of execa and
  cross-spawn bind the API; Python `from os import system as run` is read
  through the rename. On the 328 corpus repos that use these forms,
  process sites rose from 74,696 to 78,418 (134 of them forks).
- **No longer process exits:** JavaScript `RegExp.exec` and handlebars
  `exec`, Julia `read`/`open` on files, PowerShell `%`/`?`, and bash
  `exec 2>&1`, `eval set --`, `eval x=$y` and `command -v x`.

### Known gaps

- A Haskell or OCaml foreign declaration used from another file, and a
  Kotlin JVM `external` in a file with no `loadLibrary` call, keep the
  placeholder reading.
- OCaml `Dl.dlsym` and a JNA `INSTANCE` used from another file are not
  read.
- A Groovy `c.execute()` on a variable holding the command is not counted.

### Performance

Paired corpus comparison against v0.19.2 (`scripts/compare-release.py`,
`--jobs 1`, all 500 repositories measured): total 584.3 s → 587.2 s
(+0.5%), median per repository −0.1%, 254 faster. One repository was over
the per-repository runway (max(10%, 1 s)), `app-ocamlorg-dream`
(9.5 s → 12.3 s); three paired reruns put 0.19.3 faster there (base
18.2/17.0/17.1 s, new 16.9/16.5/16.7 s with JSON output), so it was noise.
The changed code runs only under `--externals`.

### Corpus

Against 0.19.2 over all 500 repositories (`scripts/compare-release.py`):
the default graph is identical in every repository — callables 5,932,015,
edges 13,813,890, cross-file edges 9,535,577, unresolved sites
11,551,002, entries 960,800 on both sides, and no dead-code finding
changed.

### Compatibility

- The default graph is unchanged (identical in all 500 corpus repositories).
  `--externals` reports change: sites that were `<toplevel>` or
  unattributed move to the declaring or calling function, `<dynamic>`
  spawns gain a program or a module, and a symbol now carries its module.
- New evidence `loaded-library-receiver` and placeholder libraries
  `<self>` and `<fork>` appear in `cgg.externals.v1`.

## [0.19.2] - 2026-12-18

### Fixed

#### Certainty

- **A bare call to the caller's own member is not `high` when a subclass
  overrides it.** Java, Apex, C#, Kotlin, Groovy, Scala, Swift, Dart, Ruby
  and C++ bare (implicit-`this`) calls, and Scala, C++ and Apex
  `this.m()`, join the `self`/`this` rule of 0.19.1: a call to a
  dispatched member that a class derived from the caller's overrides is
  `medium` (`guessed-type`). Only dispatched members count: never
  `private` or `static`; in C# only `virtual`/`abstract`/`override` (a
  member hidden with `new` stays certain); in C++ only
  `virtual`/`override`. A Kotlin class's constructor callable no longer
  hides its methods from this test.
- **A doubted `self`/`this` or bare call reaches the overrides.** Each
  such site also gets a `medium` edge (resolver `cross-file:override`,
  uncertainty `candidates`) to every override below the caller, up to
  `--fanout-cap`. C++ is excluded; its override edges stay behind
  `--dynamic-dispatch`.
- **A definition found by name alone is not `high` through an import
  that names something else.** TypeScript, JavaScript, Rust, Kotlin,
  Groovy, Java, Scala, Dart, Swift, C#, Go and PHP join Python: when the
  file imports the name and the import does not name the callee's path
  (in Rust: a `crate`/`self`/`super` path, a workspace crate, a module in
  scope, or the callee's module or module file; in JS/TS: the callee's
  file), the edge is `medium` (`name-only`). A Rust name imported only
  from `std`/`core`/`alloc` or a declared dependency is never `high` to
  an in-tree function of that name (`pin!`, `block_on`,
  `spawn_blocking`).
- **Haskell type-class and instance methods are never a `high` callee**:
  the instance is chosen by type (`typeclass-member`).
- **Haskell aliases.** Several modules imported under one `as` alias are
  all searched; a name one of them declares is `high`, several bind each
  at `medium`. An import without `as` is no alias.

#### Resolution

- **Go.** A parameter named like an imported package takes its declared
  type (`suite *KnowledgeTestSuite` beside testify's `suite`). A local or
  parameter named like a standard-library package is not classified as
  that package (Python too).
- **Python.** `self.x = {}`/`[]`/`set()` types the field as that
  container unless the class rebinds it. A class attribute holding a
  class or function (`response_class = TextResponse`) makes
  `self.response_class(…)` reach what it holds, at `medium`. A local
  alias of a `self` field types through it. `self.x()` never reaches a
  module-level function.
- **Kotlin.** A bare call in a file with no imports binds its own
  package's top-level functions, at `medium`. Lambda parameters shadow
  imports. The by-name fallback no longer reaches top-level functions
  the file cannot see (mockito `verify` bound to an in-tree `verify`).
- **Rust.** `let x = T::new(..).await?` types `x`; `if let Some(y)`/`Ok(y)`
  over a method-chain or annotated `Option<T>` `let` types `y`. A typed or
  path call reaches every `#[cfg]` twin as an overload set, so a live
  twin is no longer reported dead at `high`.
- **Java.** Calls in interface constant initializers belong to the
  interface's `<clinit>`.
- **C and C++.** A redefined function-like macro binds the definition in
  effect at the call, at `high`; macros in `#if` branches are unchanged.
  A C++ `ns::f()` in a macro body is recorded and bound in scope `ns`.
  A field read (`obj->cb`, `menu.f`) handed to a registrar is no longer a
  function value (C, C++, Objective-C).
- **Zig.** A bare call through a file-level member alias
  (`const f = mod.x.f;`) binds that declaration at `high`.
- **Erlang.** `-import(m, [f/N])` binds a bare `f()` to `m:f`.
- **Scala.** Self-types declared in another file are walked. A companion
  object's members are not in its class's bare scope, nor the reverse,
  unless an import in scope names the companion or one extends the other
  (`object R extends R`); a case class's synthesized `apply`/`unapply`
  belong to the companion.
- **Elixir.** Calls inside `quote` keep a `medium` guess instead of being
  refused by the defining module's scope. Typespecs (`@spec`,
  `@callback`, …) and module attributes are not calls; `@impl` marks a
  callback.
- **CMake** functions are callable from any file of the tree (`medium`).
- **Nix** path imports name exactly the file, or `dir/default.nix`.
- **A certain recursive call found across files** (`parent.m()` inside
  `m`) is kept, unless the caller's own parameters cannot take the
  arguments.
- **JS/TS packages.** A workspace package's sub-path the package does not
  hold (`@pkg/dist/x`) is no longer resolved into another package's file
  of the same suffix.

#### Framework entries and channels

- **HTTP links need a written path.** The one-segment guesses are gone
  (a router's `/X` answering `/api/X`, and the base-only match). A route
  is joined to the mounts and groups the tree writes: Go groups (closures
  and groups held in variables; Macaron, chi, gin, iris), Express-style
  `use`/`route` mounts (same file and through imports), FastAPI/Flask/
  Quart router prefixes, `include_router`/`register_blueprint`, module
  string constants as prefixes, Laravel prefix groups, ASP.NET Core
  `MapGroup` and NestJS `setGlobalPrefix`. Routes under a computed group
  link nothing. A suffix match counts registrations, not the targets one
  registration enters, and a class-based view's verb-named member
  (`get`, `post`, Falcon `on_get`) answers only its own method. A test's
  client prefers the routes its own test registers.
- **A registered handler name binds the definition visible at the
  registration**, never a function sharing the name of a parameter or
  local that holds the value. A typed local names its type's handler
  (`mux.Handle("/x", listener)` → `Listener.ServeHTTP`), narrowed to the
  caller's package or the package path written; a local holding
  `View.as_view()` names the view class.
- **Handler factories returning their own method** (`return this.handle`,
  `return s.serve`, `return self.handle`, Java `this::m`, PHP
  `[$this, 'm']`, Ruby `method(:m)`, Elixir `&m/N`, …) are decided; the
  route enters that method.
- **Cypress.** `cy.x()` reaches the command registered with
  `Cypress.Commands.add`/`addQuery`/`overwrite` (`dispatch`, `medium`),
  never a same-named method found by name.
- **Route-less middleware and group routes** (`r.Use(mw)`,
  `group.GET("", h)`, Vapor `get(use:)`, Bull `queue.process(fn)`,
  polka/Hono `app.use(fn)`) count in files importing the router; JS
  needs a router-named receiver.
- **Worker runtimes** (Cloudflare) enter only the default export; Lambda
  never does. Go package registrars (robfig cron) count only through
  their own import. PHP and Rust registrars through another library's
  `use` are refused; a Rust re-export of a framework
  (`shuttle_axum::axum`) still counts.
- **One entry per handler.** Symfony console commands are their own
  `symfony-console` cli row and message handlers belong to
  `symfony-messenger`; CodeIgniter enters only public controller actions
  (`codeigniter-lifecycle`, `codeigniter-cli` rows).
- **Rails** `controller:`/`action:` and `resources` symbols name
  `<X>Controller` only; new `devise-omniauth` row. **Phoenix** route
  options and atoms name no handler. **Compojure** verbs count only
  through compojure's namespace. **Perl** scalar handlers name only their
  assigned sub; callbacks on foreign objects are not minted.
- **New rows.** Dash `@app.server.route` (`dash`); NestJS
  `@Processor("q")` consumers (`@nestjs/bullmq`, `@nestjs/bull`) are
  `bullmq` queue entries routed by their queue; Neo `[ContractMethod]`
  native contract methods (`neo-native-contract`). A C# file's own
  namespace counts as framework evidence, as a Java/Kotlin package does.

#### `--externals`

- A Jinja/Django template read as Python names no package of the tree.
- `x = x.m()` follows the receiver through the reassignment (Python,
  TypeScript, JavaScript, Go, Java, Kotlin, Groovy, Scala, PHP, Rust,
  Lua).
- A local or parameter named like an import or standard-library module
  is the value; a binding's own initializer, or another function's
  local, does not shadow the import.
- Rust prelude types, PowerShell `Start-Process`, JVM package roots,
  Java/Groovy wildcard imports, OCaml module aliases and qualified module
  uses, C# `global::`, namespaced PHP callable strings and PHP name case
  are attributed correctly.

#### cgg-taint-trace

- An untyped method call fans out by name to no more than 5 candidates,
  cgg's default `--fanout-cap` (it was 64). Over the Python corpus,
  findings go from 506 to 224, none added; every removed finding ran
  through untyped same-name hops across unrelated classes.

### Performance

Paired corpus comparison against v0.19.1 (`scripts/compare-release.py`,
`--jobs 1`, all 500 repositories measured): total 588.3 s → 583.0 s
(−0.9%), median per repository +0.3%, 234 faster; no repository over the
per-repository runway (max(10%, 1 s)).

### Corpus

Against 0.19.1 over all 500 repositories (`scripts/compare-release.py`
and `scripts/graph-ab.py`): edges 13,754,274 → 13,813,890 (+0.4%),
unresolved sites 11,593,468 → 11,551,002 (−0.4%), entries 959,710 →
960,800, callables +1,347; 323 repositories' graphs changed.

Edge by edge (`graph-ab.py`, before the Scala companion fix, which adds
two edges in one repository): 69,033 edges added (15,115 `high`, 50,319
`medium`, 3,599 `low`; 28,746 of the `medium` ones are the new
`cross-file:override` edges) and 9,442 dropped (193 `high`). 24,280
edges went from `high` to `medium` (Java 9,158, Haskell 4,760, Scala
3,672, Groovy 1,641, C++ 1,516, Dart 1,351, C# 811, Kotlin 549, the rest
under 500 each) and 8,380 from `medium` to `high`. The dropped `high`
edges that were spot-checked rebind to a minted closure or an inherited
member, or named a constructor parameter. 81 `high` dead-code findings
changed, most of them cleared (64 in one Neo smart-contract repository,
10 in PySpark, Rust `#[cfg]` twins in three).

## [0.19.1] - 2026-12-17

### Fixed

#### Resolution

- **A `self.m()`/`this.m()` call is `high` only when it is certain.** No
  class derived from the caller's may override `m`, and an inherited `m`
  must be declared by exactly one ancestor; `private` and `static`
  members are exempt, and a function nested in a method is judged by that
  method's class. 0.19.0 already marked such calls `high` when a subclass
  overrode the member; they are now `medium` (`guessed-type`).
- **`self`/`this` calls reach the calling class and its bases.** Python,
  Java, JavaScript, TypeScript, Swift, C#, Ruby, Kotlin, Dart and Groovy;
  a member only a derived class or a mixin value declares stays `medium`.
- **Bare calls stay in scope.** A bare call binds only what the calling
  scope can reach: lexically in Java, Apex, C#, Scala (self-types and
  `with` mixins), Swift, Dart, Solidity, QL and Fortran; the caller's own
  type in Ruby, Elixir and F#; Kotlin, Groovy and C++ bind the delegating
  scope and keep anything else `medium`; a Zig call binds its own
  container; PowerShell and Objective-C bare calls never bind a method.
  Ruby blocks and classes reopened as `class A::B` with no superclass
  written keep a `medium` guess (`self` there may be another object).
- **A parameter or local shadows an import of its name**, except in
  languages whose calls have their own namespace (Kotlin, Groovy, Ruby,
  Elixir, Erlang, PHP, Perl, Java), where only a function-typed Kotlin or
  Groovy parameter does. Python `import a, b`, `for` targets and
  comprehension variables are read; a Nix `inherit` stays the import.
- **Go and Python constructors type their locals.** Go `x := NewServer()`
  reads `NewServer`'s declared result, and `&T{}`/`T{}` type their local;
  Python builtin containers (`x = {}`, `list()`) are typed as such and no
  longer reach in-tree methods by name.
- **TypeScript `declare module` augmentations** bind the module they
  augment.
- **Java and C# fields and initializers.** `this.<field>` calls type
  through the field (C# properties too, and a bare C# field or property
  name); Java `new Box<>()` is `Box`; calls in field initializers and
  Java `static {}`/instance `{}` blocks belong to one `<clinit>` and one
  `<instance-init>` callable per type and kind. A C# capitalized property
  typed by an interface binds the interface member.
- **C# 14 extension blocks** (`extension(T x) { … }`) declare extension
  methods.
- **`super` through an out-of-tree base** in TypeScript, JavaScript, Dart,
  Swift and Objective-C walks the in-tree part of the chain (depth 8) to
  the nearest declaring ancestor, and is refused when the chain leaves
  the tree before one declares the member.
- **Objective-C parameters and locals shadow C functions.**
- **Rust.** A `let` bound to a method chain is typed from the declared
  returns; `impl<B: Bound>` bounds type `B`; a bare type name prefers the
  caller's own file; zbus `#[proxy]`/`#[dbus_proxy]` traits declare their
  generated `{Trait}Proxy`/`{Trait}ProxyBlocking` methods (attribute
  `generated-owner:<Name>`); async-default-only traits are declared;
  functions named in attributes (`value_parser = f`, `default_value_t =
  f()`) are value references. A facade keeps a delegatee its type holds
  as a field (Rust only).
- **Scripting languages.** Lua host globals (`vim`, `love`, …) bind only
  the tree's exact member, at `medium`, else are external, and a `local
  function` is private to its file and positional; a Lua `local f =
  require("m")` binds the function the module returns. Nix bare names
  cross files only through `with import …` or `inherit (import …)`.
  Haskell `hiding` and import lists are read, and qualified-only imports
  never bind a bare name. Erlang `Var:f()`/`?MACRO:f()` are module calls,
  and Erlang and Elixir clauses filter by arity (Elixir counts `do`
  blocks, pipes and defaults). Elixir bare calls reach the caller's module
  and its imports and uses. R nested functions are lexical; Clojure
  `(comment …)` forms are ignored; OCaml `let … in` data bindings are not
  callables (their calls belong to the enclosing function). Perl `package
  P { }` blocks and `@EXPORT`/`@EXPORT_OK`/`use M qw(…)`/`:tags` are
  read; Fortran `only:` lists and `=>` renames; Julia names need `using`
  or `import M: f`; Lean reads its import closure; PowerShell
  `Export-ModuleMember`; HCL blocks are named by their label path; CMake
  `add_subdirectory`/`find_package`/`include` reach only their own files.
- **C/C++ macro bodies.** Calls written in a function-like macro's
  replacement list are linked from each invocation's caller (`medium`,
  resolver `c-macro-body`, uncertainty `preprocessor`), in C and C++.
  Thanks to @cybersharkvin (#42).
- **C# `using global::N;`** (and `global using global::N;`) makes `N`'s
  types visible; the alias qualifier no longer makes them look external.
- **C include certainty.** A prototype with two or more external-linkage
  bodies in the tree is not `high` to either.

#### Frameworks

- **Entries on abstract declarations move to their implementations**,
  matched by parameter types for overloads; the declaration stays a root,
  and an HTTP route keeps the interface's class prefix and method.
- **Builtin roots follow the rules.** `describe` is no longer a
  conventional root; JVM `run`/`call`/Android lifecycle names root only on
  classes with the contract; Erlang/Elixir OTP callbacks only in behaviour
  modules or modules that start themselves (`gen_server:start_link(…,
  ?MODULE, …)`).
- **Base-type rows no longer enter private helpers** (gRPC, Netty, Storm,
  ABP, Orleans/SignalR, Slick, graphql-ruby, Thor with `no_commands`,
  ActionCable); Ruby `private`/`protected` is read; a host's public
  constructor is a root mark; Unity's private messages stay roots.
- **JVM.** Declarative HTTP clients (Feign, MicroProfile, Micronaut
  `@Client`, `@HttpExchange`) are not routes; `@Async` is not a job;
  Compose enters only `@Preview`s; Swing enters listeners, models,
  renderers and `SwingWorker`; Spock string-named methods need a spec or
  test file. Kotlin Multiplatform calls bind the `expect` declaration once,
  and its `actual`s are live through it.
- **Fewer false entries.** The JS/TS routers (Express, Koa, restify,
  polka, Hono, Elysia) yield to each other; a class's own `add_route`-style
  method is not the framework's; servers in test files need the
  framework's own evidence across about thirty server rules; URLs with a
  scheme, signal names and `process`/`window`/`document`/jQuery events are
  never routes; Hono's `on` needs a path and bullmq's `process` an import.
  Rails route verbs count only in route files, read `"path" => "c#a"`,
  `root "c#a"` and lone action strings, and no longer bind models,
  serializers, rake tasks, container blocks or `only:`/`except:` symbols;
  Hanami is no longer Rails; Grape is detected from `< Grape::API`;
  Laravel `view`/`redirect` and lone strings are not handlers.
- Go test functions count only in `_test.go`; C/C++ `signal`/`atexit`-
  style registrars only bare or through `std::`; XCTest `test*` methods
  must take no arguments; Foundry tests are test entries and
  `solidity-public` skips test files; Azure Functions PowerShell needs
  `Push-OutputBinding`; ActiveJob is its own rule; RTIC attributes count
  only inside an `rtic::app` module, actix-web no longer enters `main`,
  and `#[graphql(skip)]` members are skipped; Blazor lambda handlers
  (`@onclick="() => M(x)"`) bind `M`.
- A JAXB `@XmlRegistry` class's members and `@XmlType(factoryMethod = …)`
  are roots (`jaxb`).

#### Dead code

- Ambient declarations (`.d.ts`, `.pyi`, TypeScript `declare module`/
  `declare global`) are withheld ("ambient declaration, no body").
- A member carrying an unrecognised framework annotation (Java, Kotlin,
  Scala, Groovy, C#) is reported at no more than `medium`; Kotlin findings
  cap at `medium`.
- C# collection-expression elements are value references; C++ template
  type parameters are not; `wmain`/`wWinMain` are roots.
- The test-only suppression reads "test-only; pass --include-tests", and
  the summary line "N call(s) outside the graph (U unresolved, E external)
  across M module(s)".

### Performance

Paired corpus comparison against v0.19.0 (`scripts/compare-release.py`,
`--jobs 1`, all 500 repositories measured): total 696.5 s → 723.6 s
(+3.9%), median per repository +3.0%, 142 faster.

The first measurement put seven repositories over the per-repository
runway (max(10%, 1 s)). Two had causes that bought nothing and are fixed
before the tag, with identical graphs:

- `ql-codeql` (+61%): an entry on an abstract declaration made the
  framework pass compute the whole run's override fan-out to read a few
  declarations' overrides. It now walks only definitions named like those
  declarations (`inheritance_fanout_named`).
- `app-coolify-livewire` (+26%): the open-chain test of a `self`/`this`
  call scanned every local and definition of the file per call site. The
  names are indexed once per file, and member-scope answers are memoized.

`app-storm-starter` (+1 s) is the new bare-call member scope judging the
same-named candidates of a 2.2 MB generated Thrift file; the graph grew
there (+955 edges, −408 unresolved). `groovy-gradle`, `app-calcom-nextjs`,
`app-ksql-kafkastreams` and `app-bamboobsc-struts` were within the runway
when re-measured paired. On the final binary, the three repositories
over the runway in the corpus run re-measured paired (three runs each,
median) at `app-ocamlorg-dream` +4.8%, `ql-codeql` +6.7%
and `zig-zig` +3.7%, all within the runway.

The handler-factory pass no longer re-parses minified files and reads the
rest in parallel: over the corpus at `--jobs 1` it goes from 13.6 s to
3.6 s (kori 7.7 s → 4.1 s at default jobs).

### Compatibility

The default graph changes. Against 0.19.0 over the 500-repository corpus
(`scripts/graph-ab.py`, every repository finished), 408 repositories
change. 50,316 edges are dropped (29,642 `medium`, 13,563 `high`, 7,111
`low`): OCaml 11,054, Java 6,400, Go 4,124, Lean 3,657, TypeScript 3,575,
JavaScript 3,081, Erlang 2,934, Lua 2,861, C# 2,292, Ruby 2,207, Kotlin
1,551, Solidity 1,086, Haskell 1,044, Rust 994. About 135,000 are added
(about 76,000 `high`): Java 50,414, Python 18,369, C# 14,800, Go 11,922,
OCaml 10,420, C++ 6,965, C 6,474, Haskell 5,338, JavaScript 2,184, Rust
1,954, TypeScript 1,093. 48,152 keep their endpoints and change
confidence or resolver: 29,290 `high` → `medium`, 14,414 `medium` →
`high`, 4,448 change resolver only.

- **Edges re-attributed, not lost.** OCaml `let … in` data bindings are no
  longer callables (31,350 fewer), so their calls move to the enclosing
  function; Java and C# gain about 25,000 and 5,300 initializer callables
  (`<clinit>`/`<instance-init>`) that now own field-initializer calls.
- **Fewer guesses.** Bare calls no longer reach other types' members,
  locals shadow imports, Lua host globals and Haskell/Erlang/Elixir/Nix
  imports are scoped, and framework entries that were not routes are gone.
- **Confidence moves both ways.** Calls the scope now proves (Java/C#
  fields, Go constructors, Python and Rust locals, `self`/`this` to the
  calling class) go up; `self`/`this` calls a subclass overrides
  (1,455 corpus edges, many already `high` in 0.19.0) and C prototypes
  with several external bodies (3,638) go down to `medium`.
- **Dead code.** Among `high` findings, 58 are no longer reported, 13 go
  to `medium`, 7 are new and 1 goes from `medium` to `high`: Java −34,
  C# −20, Rust −9, Python +1. The new ones are uncalled helpers, except
  a private C# method a smart-contract framework calls by reflection,
  whose siblings 0.19.0 already reported (BACKLOG). Many `medium`/`low`
  findings appear where builtin roots no longer bypass the rules (Compose
  without `@Preview`, Java lifecycle names without the contract, OTP
  callbacks outside behaviour modules).
- **New in the JSON output.** Resolver `c-macro-body`; dispatch
  `dispatch:expect-actual` (under `--dynamic-dispatch`/`--dead-code`);
  attribute `generated-owner:<Name>`; callables `<clinit>` and
  `<instance-init>` for Java and C#; rule ids `foundry`, `activejob`,
  `jaxb`.

## [0.19.0] - 2026-12-16

### Added

- **Handler factories are entries.** A route handed the call of an in-tree
  function (`app.get("/x", makeHandler(db))`, a Koa middleware factory,
  `HandleX()` returning another factory's call) enters that function, as
  `EntryShape::HandlerFactory` with resolver
  `framework-entry:handler-factory`, when the call binds at `high` to one
  in-tree callable and every value the function returns is a function
  written in it (a literal, a name bound to one, a ternary, a call handed
  a function, a cast, Ruby `lambda`/`proc`) or the bound call of another
  such factory (3 deep). A nested function it returns by name is entered
  beside it; no node is minted for the returned closure. The factory's
  file is re-parsed for this (`cgg_lang::factories`, only when its blake3
  still matches). A call to a function returning a library's handler, a
  string, a list or a struct is no longer an entry by name (netbox's
  `get_model_urls`, nsq's path builder); an undecided call (a
  construction, a `medium` or ambiguous binding) keeps the old reading.
  JS/TS, Python, Go, Ruby, PHP, Java, C#, Swift, Lua, Elixir, C++ (user
  rules), Rust, Perl and Julia; C and Fortran have no closures, and
  Kotlin, Scala and Dart record no registrar arguments. Replaces Macaron's
  `registrar_calls_are_factories`.
- **Server rules for standard-library and small HTTP servers.** New rules
  `py-http-server`, `py-socketserver`, `py-wsgiref`, `node-http`,
  `jdk-httpserver`, `webrick`, `http-server-simple`, `aiohttp` and
  `aiohttp-signals`; Go `http.HandlerFunc(h)` is a `net-http` entry;
  `koa-route`'s `route.get('/p', h)` is a Koa route.
- **cgg-taint-trace receiver sources.** `--source receiver:NAME`
  (`http.server`, `socketserver`, `tornado`, `aiohttp`, Python 2 module
  names included) and rules-file `receiver` sets (`bases`, `methods`,
  `members`, `calls`, `*` globs) make `self.<member>` reads and
  `self.<call>()` results of a handler class's methods sources, the class
  base read through imports and in-tree re-exports (4 hops). Opt-in, and
  can be costly on repos with many socketserver or nested-callback
  handlers (see *Performance*).
- **JS/TS test-support paths.** `__mocks__/`, `__fixtures__/`, `cypress/`,
  the Jest/Vitest/Playwright/Cypress/Karma/Mocha/AVA/WDIO/Nightwatch/
  Protractor configs and setup files, and `.cy.`/`.bench.`/`.test-d.`
  files are test code; so are Django `tests.py`, Surefire
  `*TestCase.java`, JVM `src/<x>Test/` and `src/testFixtures/`, .NET
  `*.Tests`/`*.UnitTests`/`*.IntegrationTests` projects, Flutter
  `integration_test/` and Perl `t/` (`.storybook/` and stories are not).

### Fixed

#### Resolution

- **A module-level instance of a library class is the library's.** A
  call through a module-, namespace- or package-level binding
  (`const redis = new Redis()` used inside a function, Go
  `var c = redis.NewClient()` or `var c *T`, Python `hub = Hub()`
  imported by another file) is typed as a function's own binding is: an
  external type is `external-module`, never a by-name edge onto an
  unrelated in-tree method; an in-tree type is a typed lookup. JS/TS, Go
  and Python (~5,700 wrong edges removed over 405 repos; ~1,900 in-tree
  `const` constructions raised to `high`, by the function-local rules). A
  module-level binding no longer types a same-named parameter or local of
  a function, which gave false `high` edges. Go `var` declarations inside
  functions are typed like `:=`.
- **A receiver spelled like a module alias is `high` only when the alias
  is bound there.** A Ruby `require "x"` or bare Lua `require "x"` binds
  no name, and a local or parameter of the alias's name (Python
  `import copy` then `copy = self.copy()`, Go `io := &IOStreams{}`)
  shadows the import; such calls keep their by-name reading at `medium`
  (633 corpus edges were wrongly `high`).
- **JS/TS test-harness globals are external.** `cy`, `Cypress`, `jest`,
  `vi`, `chai`, `sinon` and `jasmine`, where the file does not bind them,
  are library receivers, never matched by name onto in-tree methods
  (`cy.intercept()` no longer reaches a NestJS `*Interceptor.intercept`;
  ~17.5k by-name edges removed across Cypress and Vitest repos);
  `--externals` attributes them (evidence `harness-global`). A
  `cy.x()` naming a custom command some file registers with
  `Cypress.Commands.add`/`addQuery("x", …)` keeps its by-name reading.
- **Rust: calls stay inside the crate's dependency closure.** A call no
  longer binds a function in a crate the caller's `Cargo.toml` cannot
  reach (normal dependencies; dev dependencies for tests, benches,
  examples and test code; build dependencies for `build.rs`; target
  tables and workspace `[patch]`/`[replace]`). The narrowed set is
  `medium`; an impl dropped that way leaves its trait's declaration, so
  dispatch still reaches it (6,423 edges over 51 Rust repos).
- **Rust: `x.m()` never binds a function without `self`**, and the
  facade/delegatee narrowing CLAUDE.md documented for Rust now runs.
- **Rust: payload types.** `if let Some(x) = self.f`, `match self.f`,
  `.take()`, `.as_ref()` and `.unwrap()` type `x` from an `Option<T>`
  field; an enum variant's pattern binding (`Kind::Chunked(state, _)`,
  `Cmd::Run { opts }`, `Self::X(v)`) takes the payload type the variant
  declares; `Some(mut x)` binds; pattern bindings type only their own
  scope.
- **Rust: a module path call follows the module's `pub use`**
  (`views::build` → `views::model::build`, `high`).
- **Rust: a receiver whose type is a type parameter with one trait bound**
  (`<B: Backend>`, `where B: Backend`) binds the trait's declaration.
- **A bare call no longer binds an unrelated type's member at `high`.**
  C# and Swift bind a bare call only to what the calling scope reaches
  (its own type, enclosing types, bases, overrides below them,
  constructors, and types a `using`/`import` brings in); another member of
  the same file gives no edge, and Swift joins the Java/C#/Scala check
  across files. In C++ a member of the calling class hides the rest, and
  any other member stays at `medium` (namespace functions and
  argument-dependent lookup make it a guess, not a miss); a friend defined
  in a class is a free function.
- **Python: a module imported by name is not a function.** `from pkg
  import config` followed by `config()`, `config` a module, no longer
  binds another file's `config`; and a definition found by name alone is
  `high` only when an import of the name names its path, otherwise
  `medium` `name-only` (`flask.redirect` no longer reaches a test file's
  `redirect` at `high`).
- **Groovy constructors.** A member is a constructor only when it has no
  return type, a body and its class's name: `public m() {…}`, which the
  grammar reads as a constructor declaration (upstream #91), is a method
  (549 corpus members), and `def Foo() {…}` in class `Foo` is a
  constructor (24). `this(…)`/`super(…)` in a method no longer records
  delegation (it was a wrong `high` edge).
- **C family: a call through a header declaration reaches the body that
  declaration was merged into**, not any same-named body in another file
  (tfserving's `RunPredict`); a prototype in one `#if` branch and a
  same-named macro in another both bind, at `medium` (`preprocessor`; 28
  nanopb `pb_release` sites, ~526 over the corpus).
- **C++ default arguments** written on a header declaration, or on an
  in-tree base's declaration of an override, count for arity
  (`at_cmd_println("OK")` no longer reaches the 0-argument overload;
  `SaveLayer` now includes `flutter::DisplayListBuilder`).
- **A bare C++ call to a member of an unrelated class is never `high`.**
  When the target's class neither encloses the caller nor is reachable
  through its in-tree bases, the edge is `medium` `out-of-scope` (1,150
  corpus edges were wrongly `high`: Arduino `millis()` bound to a HAL
  class, libc `close()`/`write()` to class members, Qt `connect`).
  Constructions, constructors hidden behind a macro included, are exempt.
- **A base type whose name starts with a keyword is read whole**
  (`public virtualDevice` was base `Device`, `public_api.Base` was
  `_api.Base`; every language reading bases through `attrs.rs`).

#### Frameworks

- **`atexit.register(f)` is not a Django URL.** Django's `register` verb
  now takes only a DRF `router.register`, and a registrar whose receiver
  is a foreign module (`atexit`, Node's `EventEmitter`, Django's
  `objects`) is not a framework entry (`ImportHeads::foreign`).
- **A framework sharing a route verb no longer claims another's routes**
  in files importing it: aiohttp, Falcon, FastAPI/Starlette and Robyn
  (`add_route`); `net/http` `Handle`/`HandleFunc` yield to httprouter,
  chi, gorilla/mux, gin, hertz and asynq unless called through `http.`;
  restify and polka yield to Koa, and Express, restify and polka to
  `koa-route`. jupyterhub's proxy-table `self.add_route` is no longer a
  FastAPI route.
- **A leading HTTP method is not the route** (`add_route("GET", "/x", h)`
  routes `/x`), and wsgiref's `make_server(host, port, app)` no longer
  routes the app by its host.
- **Perl `@ISA` bases** count for base-type rules, and a Python
  `from X import Y` counts as evidence for a rule detecting `X.Y`.

#### Paths and discovery

- **A file's role no longer depends on how the root is spelled.** `cgg
  test/proj` classed every file as test code; templates, helpers, EEx,
  file-system routes, `detect_paths`/`method_paths_for` and view lookups
  read the path below the root too (`FileFacts::root_path`). Module and
  package names from `go.mod`, `Cargo.toml`, `package.json`, tsconfig,
  pubspec and Python packages above the root are the same under every
  spelling (0.18.1 named one module three ways), and a top-level `.h`
  under a `.` root reads its siblings.
- **File discovery.** The built-in deny list matched directories above the
  root, so an absolute root under any `target/` directory analyzed
  nothing; it now matches only the path below the root. `--ignore-file`
  patterns anchor at the file's directory when it holds the root, else at
  the root, and an explicit ignore file wins over an in-tree `!whitelist`.

#### `--externals`

- **Hand-offs name only callables.** A parameter, local, field, property,
  getter, Scala parameterless method, module, type name, C# `nameof(M)`
  or PHP data string is never listed under `handed` (a Java parameter
  `name` passed to `Assert.hasText` was listed as the method `name`;
  ~14,700 such entries over 500 repos). A callable handed over from
  another file is listed when the resolver binds it to exactly one
  in-tree callable with certainty: Python and JS/TS imports, Go `pkg.F`,
  Rust paths, Java `T::m`/`T::new`, Kotlin `::f`/`::T`, C# `T.M`, Dart
  `T.new`, Groovy `this.&m`/`T::m`, field initializers, and `self.m`
  inherited from a base (~12,300 added). A reference through an untyped
  variable or a type outside the tree (`x::m`, `Map.Entry::getKey`) is no
  longer listed: it had been matched by name to an unrelated in-tree
  method.
- **Receivers are followed back to the library value they hold.** New
  evidence `call-result-receiver` (`conn = psycopg2.connect(…); cur =
  conn.cursor(); cur.execute()`); constructed and declared receivers,
  parameters typed with a library class (`app: web.Application`, then
  `app.router.add_get`) and fields (`self._c`, `this.x`, `@c`,
  `$this->c`, Go and Rust struct fields) are followed too, all `medium`.
  A receiver type propagation rewrote is read as the source wrote it and
  is never `qualified-import` `high` (~369k Java sites move to
  `medium`). Unattributed external sites fall by ~246k over 471 repos.
- **Classification fixes.** Go imports bind their package name (`jwt`
  from `github.com/golang-jwt/jwt/v5`); a dotless `go.mod` module of the
  tree and a PHP namespace the tree declares are internal; library-load
  handles (ctypes, LuaJIT `ffi`) are not named after the loader; a file
  named like a local is a name in scope only where files are modules;
  methods every value has (JS promise and string methods, Kotlin scope
  functions, Rust `Option`/`Result` methods, JVM `equals`/`toString` on a
  getter's result) are not named after the receiver's library; chains
  stop at plain data and pass through scope functions and `unwrap`.

#### cgg-taint-trace

- Python tuple and list targets bind element by element, so a lambda
  bound in `A, F = 1, lambda u: …` is followed.
- An in-tree `__init__` that hands its arguments to an out-of-tree base
  (`super().__init__(…)`, `Base.__init__(self, …)`) keeps their taint on
  the object.
- A method call fans out by name only where cgg recorded the receiver's
  type as unknown; a typed in-tree receiver no longer reaches same-named
  methods of other classes (`subprocess.run` no longer reaches an in-tree
  `run`).
- Calls of one chain (`View(1).run()`, `make().clean()`), which cgg
  records at one site, no longer share edges; a constructor's value no
  longer holds what the chained method returns (Python and JS).

### Changed

- `--report-unreferenced` counts interface/trait dispatch as a reference,
  and a path query that finds no path says when one runs through dispatch
  (rerun with `--dynamic-dispatch`); the emitted graph is unchanged.
- Dead code: a Rust impl of an outside trait named like a type of the tree
  is `implements-external-contract` (`medium`).

### Compatibility

The default graph changes. Against 0.18.1 over the 500-repository corpus
(`scripts/graph-ab.py`, every repository finished): 256
repositories change. 42,116 edges are dropped (41,102 of them `medium`,
688 `low`, 326 `high`): TypeScript 12,558, Rust 9,582, JavaScript 8,209,
C++ 5,311, Go 3,936, Python 1,098, C 649, Swift 584, C# 133, PHP 32,
Elixir 18, Ruby 6. 14,758 are added (2,590 `high`): C++ 7,262, Go 2,762,
JavaScript 1,291, TypeScript 1,246, Rust 874, C 570, Swift 448, Python 182,
C# 103, and a few in Lua, Julia, Java, Objective-C, PHP and Ruby. 14,452
keep their endpoints and change confidence or resolver: 4,785 `medium` →
`high`, 5,357 `high` → `medium`, 2,430 change resolver at `medium`, 1,425
change resolver at `high` (C# and Swift calls to the calling type's own
members, now bound intra-file), 455 at `low`.

- **Fewer edges, by design.** Most of the drops are edges 0.18.1 should not
  have made: calls through a receiver bound to an outside library no
  longer reach an in-tree method by name (TypeScript, JavaScript, Go,
  Python); Rust calls no longer bind into crates the caller does not depend
  on, or to `self` methods from a value with no `self`; JS/TS test-harness
  globals (`cy`, `jest`, `vi`, …) are external; C# and Swift bare calls no
  longer reach unrelated types' members; registrar factories no longer
  stand in for the handlers they return.
- **Confidence moves both ways.** Calls the scope now proves go up to
  `high` (C-family prototypes merged into their bodies, module-level
  bindings, Rust `Option` payloads and generic bounds); guesses that were
  `high` go to `medium` (C++ members outside the calling scope, Python
  names found only by name, Rust candidates narrowed by crate scope).
- **Dead code.** Reported findings over the corpus go from 1,857,263 to
  1,848,085, in 162 repositories (`--dead-code`, default options).
  10,059 are no longer reported (8,311 `medium`, 1,741 `low`, 7 `high`).
  About two thirds of these (6,625) are in test-named paths, which the new
  test-support paths (under *Added*) class as test code, withheld unless
  `--include-tests`. 881 are newly reported (808 `medium`, 73 `low`; Rust
  405, TypeScript 170, C++ 146, Go 72, Swift 65, …), and 437 change
  confidence. Among `high` findings, sixteen change, in Rust, C# and
  Java. Eight Rust findings go from `high` to `medium`, most of them
  impls of traits declared outside the tree. Six C# and Java findings in
  test fixtures are now withheld as test code. One Rust method is no
  longer reported dead. One Rust method goes from `medium` to `high`.
  That one is a known false positive: `let x = self.m()` takes another
  function's file-wide `let x` type, and the case is listed in
  BACKLOG.md.
- **New in the JSON output.** Entry shape `handler-factory` and resolver
  `framework-entry:handler-factory`; uncertainty `out-of-scope` on C++
  edges. `--externals` reports carry the evidence kinds `harness-global`,
  `typed-receiver`, `constructed-receiver` and `call-result-receiver`;
  about 369k Java sites that 0.18.1 attributed at `high` by receiver name
  are now `medium`, and about 246k sites that were `unattributed` are
  attributed.
- **cgg-taint-trace** gains `--source receiver:NAME`. Existing invocations
  can report new flows (tuple targets, `__init__` forwarding) and drop
  false ones (typed receivers, chained calls): over the corpus, findings
  go from 283 to 279, four added and eight removed (see *Performance*).

### Performance

Paired corpus comparison against v0.18.1 (`scripts/compare-release.py`,
`--jobs 1`, all 500 repositories, none excluded by the time budget):

| | v0.18.1 | 0.19.0 | Delta |
| --- | --- | --- | --- |
| Total wall time | 549.9 s | 572.7 s | +4.1% |
| Median per-repo delta | | | +2.3% |
| Repos faster | | | 145 of 500 |
| Callables | 5,933,973 | 5,935,365 | +1,392 |
| Edges | 13,696,110 | 13,668,673 | −27,437 |
| Entries | 962,476 | 964,309 | +1,833 |
| Unresolved call sites | 11,739,843 | 11,724,082 | −15,761 |

**Five repositories measured slower than max(10%, 1 s).** Re-timed
paired, best of three with the order alternated:

| Repository | v0.18.1 | 0.19.0 | Delta |
| --- | --- | --- | --- |
| app-kori-ktorclient | 3.9 s | 7.3 s | +89% |
| app-salvo-examples | 2.5 s | 3.8 s | +52% |
| app-aiproxy-hangfire | 3.4 s | 4.5 s | +33% |
| app-gochoria-nats | 8.2 s | 10.6 s | +29% |
| app-ocamlorg-dream | 10.5 s | 10.4 s | −1% |

app-ocamlorg-dream's +36% in the release run was noise. In the other
four, the cost is the new handler-factory pass (`--profile` span
`resolve::handler-factories`, 1.1–3.4 s). The pass parses again, one file
at a time, each file that defines a function called as a registrar
argument. In these repositories those files include minified library
bundles of 0.3–2.7 MB (mermaid, swagger-ui). app-kori-ktorclient's graph
is identical to 0.18.1's. app-powertools-lambda pays the same cost
(2.3 → 3.0 s), within the 1 s floor. Skipping minified files in that
pass, and reading the rest in parallel, is listed in BACKLOG.md.

**cgg-taint-trace, default path** (no receiver sources), measured on the
taint branch before integration. Over the 208 corpus repositories with
Python that both builds finished (CPU time, 150 s per repository), total
CPU went from 653.0 s to 548.1 s (−16%). No repository is slower than
max(10%, 1 s), and app-django-netbox, which timed out before, finishes in
34.8 s. Findings go from 283 to 279.

**Receiver sources are opt-in and can be costly.** These numbers were
measured with `--source receiver:…` on against off, before the chain fix
under *Fixed*, and were not re-measured after it. Most repositories were
faster. Repositories with `http.server` or `socketserver` handlers were
slower: a Kivy application 0.5 → 5.7 s, pdns 3.5 → 5.3 s, dagster
2.6 → 4.5 s. pygpt-llamaindex went from 43 s to 520 s CPU with no
findings, and scala-spark from 72.7 s to a timeout. In both, seeds in
nested callback or socketserver handlers activate a very large slice.

## [0.18.1] - 2026-12-14

### Added

- **Calls through a receiver constructed from a library are attributed to
  it.** After `hub = fancyfw.Hub()`, `hub.expose(…)` and `hub.register(…)`
  are `fancyfw` (`Hub.expose`, `Hub.register`) with the new evidence
  `constructed-receiver`, `medium` (never `high`), instead of
  `unattributed`. It reads the receiver module type propagation already
  records, or, where propagation left the receiver as written (a
  module-level `const hub = new Hub()` in TypeScript), the file's local
  types when every record of the variable agrees; no edge changes, and
  each site is still counted once.
- **Callables handed to a library call** (`--externals` only). A callable
  the file defines, passed as a plain argument (or keyword value) to a call
  the pass attributes to a library (`hub.register(on_tick)`), is listed
  under that library as `handoffs` (`callable`, `qualified_name`,
  `symbol`, `path`, `line`) in `cgg.externals.v1`, and as `handed` lines
  in the text report. Read: a bare or keyword-valued name, `self.m` /
  `this.m` (C# `this.M`, Swift `self.m`, Scala `this.m` too), Java and
  Kotlin method references (`this::m`, `T::m`, `::f`), C/C++ `&f` /
  `&T::m`, JS/TS `f.bind(x)`, a Go method value through the enclosing
  method's receiver (`s.m`), Scala `m _`, Ruby `method(:m)` /
  `&method(:m)`, and PHP `'f'`, `[$this, 'm']`, `[self::class, 'm']`,
  `f(...)` and `$this->m(...)`. A member through another object is not
  read, a name several definitions of the file share is not listed, and a
  minified file (a line over 2,000 bytes) lists none.
- **A library whose decorators sit on unentered callables is "seen, no
  rules"** (`--externals` only). A decorator or annotation whose head the
  file's imports, or a type propagated from a construction written through
  one, bind to a third-party library, on a callable no framework rule
  entered, adds a `framework_coverage.seen_no_rules` row for the library
  (`@hub.expose("/run") on run_job`). The language's own markers do not
  count.
- **Test-only libraries** (`--externals` only): `test_only: true` on a
  library every import and call site of which is in test code (the file's
  or the caller's `test_role`); `· test code only` in the text report.
- **`decl_start` on decorated callables** (`-t json`
  `"decl_start": {"line", "byte"}`; Rust `CallableNode::decl_start_line()`
  / `decl_start_byte()`; Python and Node `decl_start_line`): where the
  declaration starts counting the decorators, attributes and annotations
  written before `start_*`. Python and TS/JS decorators, Rust outer
  attributes and C++ member macros (`UFUNCTION()`) sit there; Java, C#,
  Kotlin, PHP and Apex spans already hold them. Written only when it
  differs from `start_*`, so an undecorated callable's JSON is unchanged.
  `start_*` does not move. `CallableNode` grows from 216 to 224 bytes (one
  boxed optional).
- **Language markers are classified** (`cgg_core::stdlib::is_language_marker`;
  Python `Callable.language_markers`; Node exposes no attributes): the
  attributes that are the language's own built-in markers (`@Override`,
  `@Deprecated`, `@staticmethod`, `@property`, `@dataclass`, `#[derive]`,
  `#[cfg]`, `#[\Override]`, `[[nodiscard]]`, `override`, …), never a
  framework's. Not written to `-t json`.

### Fixed

- **The FFI linker no longer scans every callable per reference.**
  Finding the callable around an asm, C, Kivy, LWC or embedded-SQL site
  walked the whole graph for each site; it now walks only that file's
  callables, in the same order, so the graph is unchanged. On Zig's
  compiler (361k callables) the FFI pass fell from 16.3 s to 0.7 s and
  the run from 43.6 s to 28.8 s, clear of the 60 s per-repo cap it
  tripped in the 0.18.1 framework-coverage gate.

- **`--externals` no longer files JVM packages under `io.` (and other
  heads the call vocabulary lists) as the standard library.** `io.netty`,
  `io.ktor`, `io.grpc` and the like were reported as `stdlib` in Java,
  Kotlin, Scala, Groovy and Clojure, because a dotted module's first
  segment was checked against the language's call names (`io` from
  `java.io`). A dotted package is now stdlib only under the language's
  `STDLIB_ROOTS` (`java`, `javax`, `kotlin`, …) or its module list.
  Reproduced on 0.18.0.

### Changed

- **`--externals` keeps the full call graph.** It used to replace the
  graph with only the branches that end in external calls, so a caller
  wanting the call graph and its libraries ran cgg twice. The graph now
  holds every callable and edge of the run plus one leaf per library
  symbol (`<external>::requests::post`, and the `<toplevel>::<path>`
  callers of script-level sites); the report, its example branches
  included, is unchanged. `--filter '^<external>::lib::' -n 0` still
  gives every path into one library.
- **`Graph::file_audits` is documented as deprecated.** It has always been
  empty: the per-file records are the audit log's `file_analyzed` events.
  The field stays (and stays `[]`) so documents still parse.

- **Groovy grammar is a crates.io dependency again.**
  `crates/cgg-lang/vendor/groovy` (upstream main at `b5ddef0`) is
  removed; the plugin uses `dekobon-tree-sitter-groovy` 0.8.0, the first
  release containing upstream PR #132, and so every fix cgg had vendored
  ahead of a release. 0.8.0 also carries three later upstream fixes
  (#145 the declaration after `final` in a typed local, #146 a closure
  cast's fork ending at its `)` and first `.`, #148 `record`, `trait` and
  `sealed` as a declaration's type). Over the 36 corpus repositories with
  Groovy or Gradle files (`groovy-gradle`, the Grails apps and the Hubitat
  drivers among them) the graph, unresolved sites and dead-code findings
  are identical to 0.18.0's; `groovy_next.rs` still pins the shapes the
  vendored grammar fixed.

### Compatibility

The default graph, output and run are unchanged. `-t json` gains a
`decl_start` key on decorated callables only; every other addition
appears only under `--externals`, whose graph is now the full graph with
library leaves added instead of the branches alone: an `--externals`
diagram is larger, and a consumer that read every node of it as a path
to a library should filter on the leaves (`^<external>::`, `^<stdlib>::`,
…) or read the report's branches.

### Performance

Paired corpus comparison against v0.18.0 (`scripts/compare-release.py`,
`--jobs 1`, all 500 repositories, none excluded by the time budget):

| | v0.18.0 | 0.18.1 | Delta |
| --- | --- | --- | --- |
| Total wall time | 638.3 s | 632.8 s | −0.9% |
| Median per-repo delta | | | −0.2% |
| Repos faster | | | 258 of 500 |
| Callables, edges, unresolved, entries | | | identical in every repo |
| Dead-code findings | | | identical in every repo |

`zig-zig` fell from 36.4 s to 23.5 s (the FFI linker fix under Fixed).
`scala-spark` measured +17% in that run; re-timed paired with the order
alternated it is about +5% (108.7–112.6 s against 114.3–116.8 s), within
the 10% runway.

What `--externals=all` costs, paired, order alternated per run (`--jobs
1`, 478 repositories; 10 timed out in both binaries, 12 not reached
within the 9,000 s budget):

| | before (branches only) | 0.18.1 (full graph) | Delta |
| --- | --- | --- | --- |
| Total wall time | 2,191.7 s | 1,994.7 s | −9.0% |
| Median per-repo delta | | | −8.0% |
| Repos faster | | | 464 of 478 |
| Graph bytes written | 554.1 MB | 680.1 MB | ×1.23 |

Keeping the graph drops the reverse-reachability prune and the copy it
made, which costs more than writing the larger graph. No repository is
slower by more than max(10%, 1 s). Against 0.18.0, the library-consumer
signals add 40.7 s to the flag's corpus total (208.5 s → 249.2 s), 40.3 s
of it in the 458 repositories whose report grew.

## [0.18.0] - 2026-12-12

### Added

- **GLSL is a language** (the 50th; `.glsl`, `.comp`, `.vert`, `.frag`,
  `.geom`, `.tesc`, `.tese` and the ray-tracing stages). It is parsed with
  `tree-sitter-glsl` and read by the C plugin's walker, and its `#include`
  (`GL_GOOGLE_include_directive`) is followed like C's. Built-in functions
  and type constructors (`texture`, `barrier`, `vec4`, `mat3`, …) count as
  the standard library. Each shader's `main` is an entry (rule
  `glsl-shader`).
- **Host code loading a shader links to it** (protocol `shader-load`,
  `Via::Dispatch`, `low`, resolver `channel`). Any language counts: a
  quoted path naming a shader file, compiled or not. Examples are Vulkan's
  `loadShader(dir + "compute/particle.comp.spv")`, OpenGL's
  `"shaders/blur.frag"`, Rust's `include_bytes!("x.comp.spv")` and
  Flutter's `FragmentProgram.fromAsset('shaders/ripple.frag')`. The link
  goes to the shader whose path ends with the one written; a bare
  `x.spv` matches the stem. Copies narrow to the one nearest the loader.
  Shaders embedded by generated arrays that keep no file name, as
  llama.cpp's `vulkan-shaders-gen` writes them, link nothing.
- **SYCL kernels are entries** (rule `sycl`, C++). A kernel is the lambda
  handed to `parallel_for`, `single_task` or `parallel_for_work_group`,
  minted as `handler_at_<line>` the way Go and JavaScript mint registered
  closures. A function object handed over (`cgh.single_task(K{acc})`) is
  `K::operator()`. `parallel_for` is TBB's, Kokkos' and PPL's verb too,
  so it counts only in a file with SYCL evidence: an include of `sycl/…`
  or `CL/sycl.hpp`, a work-item query (`get_local_id`, …), or a
  `#include "…"` that reaches a SYCL include. A TBB lambda is not minted
  and its calls stay its function's. llama.cpp's SYCL backend has 333
  kernel lambdas, and 326 are entries; the other 7 sit in files with no
  SYCL evidence of their own. app-sycl-bench joins the corpus with 83
  entries for its 85 kernel launches. One of the misses is an `#ifdef`
  between a call and its lambda; the other is a functor sharing its
  type with an entered one.
- **C++ lambdas handed to a registrar are minted** as `handler_at_<line>`
  callables, as other languages' plugins already do. This applies to the
  verbs of rules that make entry nodes. A verb only root-marking rules use
  (`cpp-callbacks`' `call_once`, `qsort`) mints nothing, so its lambda's
  calls stay with the function that writes it. A verb used only by rules
  that need file evidence is minted only where the file names that
  evidence.

  Measured with `scripts/graph-ab.py` over the whole corpus (500
  repositories, none timed out):
  - 18 graphs changed and no dead-code finding did.
  - 1,015 GLSL files are newly read, 659 of them in app-vulkan-samples,
    274 in dart-flutter and 9 in app-piliplus-getx.
  - 477 shader-load links appear. The ones sampled were right: Vulkan
    `.spv` loads, Kivy's `os.path.join(shader_dir, "toolpath.glsl")`,
    Zig's `@embedFile("shaders/x.glsl")`, the CUDA samples' OpenGL
    shaders and Flutter's shader-compiler tests.
  - All 31 dropped edges are calls that moved, at the same site and
    target, onto a minted lambda that an entry names: 29 `sycl` in
    app-sycl-bench, one `freertos` and one `glib-signals`.
- **CUDA and HIP sources are parsed** (`.cu`, `.cuh`, `.hip`, by the C++
  plugin). They used to be skipped as unknown extensions: 239 files in
  app-cuda-samples, 193 in app-rocm-examples. A `.h` is C++ when it holds a
  `__global__`/`__device__` word or includes `hip/hip_runtime.h`, or sits
  beside a same-stem `.cu`/`.cuh`/`.hip`. `__launch_bounds__(…)`,
  `__cluster_dims__(…)` and `__maxnreg__(…)` are blanked for the grammar,
  which otherwise split a kernel from its `__global__`.
- **Kernel launches link host to kernel** (protocol `gpu-launch`,
  `Via::Dispatch`, `low`, resolver `channel`). The new collector
  `cgg_lang::bridges::gpu` reads these launches:
  - `k<<<grid, block>>>(…)`, which the grammar parses as comparisons.
  - `hipLaunchKernelGGL`, `cudaLaunchKernel`,
    `cudaLaunchCooperativeKernel`, `…KernelEx` and their HIP twins. Casts,
    `HIP_KERNEL_NAME`, template arguments and qualifiers are stripped, and
    a `c ? a : b` choice launches both kernels.
  - A same-file `#define` that launches: at each invocation, the kernel
    it names or the argument in the parameter it launches, through macros
    that invoke it or are handed to another macro by name
    (`DISPATCH_BY_DTYPE(t, CALL_KERNEL)`).
  - A kernel held in a local (`auto kernel = k<T>;`,
    `void (*f)(int) = &k;`): every kernel assigned to it.
  - A launcher function: one that launches its own parameter (a
    `template <typename K> launch(K kernel, …)` helper, a lambda
    `[&](auto kernel, …)`, one that hands the parameter on to another
    launcher) launches what its callers pass there, in any file.
  - Loads by name (`cuModuleGetFunction`, `hipModuleGetFunction`,
    `cuLibraryGetKernel`; mangled names are read back). These reach only
    kernels in the loader's directory or below.

  The kernel is the `__global__` (or CUDA Tile `__tile_global__`) entry of
  that name. Copies narrow to the nearest. A launch of a function the
  launching file defines itself reaches no kernel elsewhere.
- **HIP is its own framework.** Kernels are `hip` entries in a file that
  includes a `hip/` header, calls the HIP runtime or is a `.hip` source,
  and `cuda` entries elsewhere. The `cuda` rule yields to `hip` there, so
  one kernel is one entry. New rules: `cuda-host-callback` and
  `hip-host-callback` (C and C++) enter the host functions handed to
  `cudaLaunchHostFunc`, `cudaStreamAddCallback`, `cuLaunchHostFunc`,
  `cuStreamAddCallback`, `hipLaunchHostFunc` and `hipStreamAddCallback`.
  The unused C `cuda` row is gone. app-rocm-examples joins the corpus.

  Measured with `scripts/graph-ab.py` over the 98 corpus repositories
  holding C-family sources. Five graphs changed and no dead-code finding
  did; `zig-zig` timed out under both binaries. app-cuda-samples went from
  13,245 to 23,514 edges, with 523 launch links. app-rocm-examples went
  from 12,394 to 16,250, with 264 launch links. Every one of the 244
  dropped edges was read:
  - 174 calls now reach the `.cu`/`.cuh`/`.hip` body instead of a header
    prototype.
  - 49 kernel entries are `hip` instead of `cuda`.
  - 10 entries moved from a header prototype to the kernel body.
  - 3 are the same edge in a header that is now read as C++.
  - 8 calls are now refused as `candidates-in-other-files`. They used to
    land on a local `extern "C"` prototype; their bodies sit in 4 to 9
    sample directories that are linked separately.

  Stress-tested outside the corpus on llama.cpp and vLLM. A kernel counts
  as reached when some launch edge lands on it:
  - llama.cpp: 160 of its 168 kernels. Most launches go through one
    template helper, `ggml_cuda_kernel_launch(kernel, …)`.
  - vLLM: 189 of its 211 kernels. Most of the rest are picked by a
    function returning a kernel pointer, or are Marlin templates written
    by macros.
  - Where the host function itself is lost (an `#ifdef` splitting an
    `if (` condition defeats the grammar), its launch is lost with it.

  Wall time (`--jobs 1`) grows with the files now read: app-cuda-samples
  went from 3.1 s to 4.0 s, app-rocm-examples from 3.0 s to 3.6 s.
  Repositories with unchanged graphs were not timed; the release's paired
  comparison will measure them.

### Fixed

- **Groovy: the vendored grammar is the head of upstream PR #132 after
  its first review round** (`25df746`, from `50bfd10`), merged upstream
  as `b5ddef0` with an identical grammar. The fixes:
  - `@Field static def x = 1`, `@Field private def String s` and
    `@Field static var v` parse as script fields.
  - `foo { }.a?.<T>bar 1` (and `??.`) is one call instead of two
    statements.
  - Type arguments after a dot no longer break a lambda parameter's
    default (`(a = Collections.<K, V>emptyMap()) -> a`) or the
    next-line-parenthesis lookahead.
  - A top-level wildcard as a member access's type argument
    (`x.<?>m()`) is an error, as in Groovy.

  Over the 39 corpus repositories with Groovy files, the graph and the
  dead-code findings are unchanged: these forms appear only inside
  string literals there. `groovy_next.rs` pins each fix; every new test
  fails on the previous grammar.
- **C and C++: a call declared through a header reaches the body
  compiled beside it.** A header prototype whose body sits in another
  directory's file as well (redis' `src/dict.c` and the vendored
  `deps/hiredis/dict.c`; each CUDA sample's own `initTexture`) left the
  call on the prototype, which has no outgoing edges, or refused it as
  `candidates-in-other-files`. The body in the caller's own directory
  now wins when all of its copies there are in one file; elsewhere the
  call stays refused. It binds at `medium`, since another program
  defines the name too. Two files beside the caller each defining the
  name still refuse (BACKLOG). A function-like macro whose replacement
  ends in `;` (`#define CAPTURE(x) DOCTEST_CAPTURE(x);`) is no longer
  mistaken for a prototype. When the macro shares an `#if` with a
  prototype, the call reaches both the body and the macro. Tests:
  `a_declared_wrapper_reaches_the_body_compiled_beside_it`,
  `a_macro_ending_in_a_semicolon_is_not_a_prototype`.

### Compatibility

- **The default graph changes in 37 of 500 corpus repositories**
  (`scripts/graph-ab.py` against 0.17.1; none timed out, and no
  `--dead-code` finding changed):
  - Over those 37, edges went from 3,597,198 to 3,614,954, with 14,750
    dropped and 32,506 added. Callables went from 1,697,895 to
    1,703,521, and analyzed files from 141,200 to 143,460 (`.cu`,
    `.cuh`, `.hip` and GLSL).
  - 14,508 of the dropped edges are the same call reaching the body
    instead of its header prototype. This is mostly app-fujinet-cmake,
    app-pdns-boosttest, c-redis, sql-db2samples, asm-xv6 and
    cmake-kitware. 2,653 of these go from `high` to `medium`, because the
    body is one of several programs' copies of the name; 1,732 go from
    `medium` to `high`.
  - 31 are calls moving onto a kernel lambda that a `sycl`, `freertos`
    or `glib-signals` entry now names.
  - 17 disappear. Nine are `cuda` entries in app-rocm-examples that are
    now `hip` entries. The rest were guesses across programs: pdns'
    recursor bound to the authoritative server's `doSecPoll`, and zig's
    Linux sanitizer bound to the macOS `ReExec`.
  - Added edges also include CUDA/HIP launch links (523 in
    app-cuda-samples, 264 in app-rocm-examples), 477 shader loads, and
    the new `cuda`, `hip`, `sycl` and `glsl-shader` entries.

### Performance

Paired corpus comparison against v0.17.1 (`scripts/compare-release.py`,
`--jobs 1`, all 500 repositories, none excluded by the time budget, rerun
with a 9,000 s budget after the default hour ran out at 399; load average
5 to 15 from other jobs on the machine, which a paired run cancels).

| | v0.17.1 | 0.18.0 | Delta |
| --- | --- | --- | --- |
| Total wall time | 574.4 s | 579.1 s | +0.8% |
| Median per-repo delta | | | +1.3% |
| Repos faster | | | 193 of 500 |
| Repos with unchanged counts (474) | | | +0.5% |
| Callables | 5,928,347 | 5,933,973 | +5,626 |
| Edges | 13,678,354 | 13,696,110 | +17,756 |

Not like-for-like where a repository holds CUDA, HIP or GLSL sources:
0.18.0 reads files 0.17.1 skipped, so those repositories pay for more
work (app-cuda-samples 873 to 1,011 ms, 6,762 to 8,644 callables;
app-rocm-examples 575 to 647 ms; app-vulkan-samples and glsl-vulkan
about 0.88 to 1.0–1.1 s, 653 new shader entries each). The other moves
over 5% (app-koreader-busted +23%, app-casa-pundit +15% in the sweep)
are on repositories whose output did not change, and re-timed paired
five times they are +2% and +3%: jitter, not a regression. The change
is not one repository's: the median is +1.3%. No repository is outside
the runway of max(10%, 1 s); the largest absolute slowdowns are
dart-flutter (10.8 s to 11.4 s) and app-fujinet-cmake (5.7 s to 6.2 s).

## [0.17.1] - 2026-12-09

### Security

- **serde_json 1.0.157** (from 1.0.149) for RUSTSEC-2026-0649,
  RUSTSEC-2026-0650 and RUSTSEC-2026-0659. The second is a stack
  overflow while parsing untrusted JSON; cgg parses `.ipynb` notebooks
  and `--from-graph` input with it. `release.sh` now finds `cargo-deny`
  through `cargo`, so its advisory gate no longer skips on machines
  where `~/.cargo/bin` is not on `PATH`.

### Fixed

- **The graph no longer depends on where the tree sits on disk.** Step
  1c matched an import's path fragments as substrings of each file's
  whole path, directories above the analysis root included, so `import
  os` matched every file under a directory named `…/repos/…` and a
  builtin such as `hash(…)`, `list(…)` or `set(…)` bound a project
  method of that name. Fragments are now matched against the path inside
  the tree (`FileFacts::tree_path`). This removes most of the Python
  edges this release drops.
- **The graph no longer depends on how the root is written.** `cgg ./x`,
  `cgg x/`, `cgg ../x`, `cgg .` and an absolute path give the same
  graph and ids. File paths kept the root as typed (`./x/…`), while
  every consumer that joins a relative import onto a file's directory
  normalised the result, so relative imports (TS/JS, Python, Solidity
  bases, C `#include`, Ruby `require_relative`) failed to match under
  some spellings. The walk now normalises the root once (never through a
  symlink). AngularJS template entries and the `--externals`
  `<toplevel>` node hash a root-relative path.
- **A call through an import alias is no longer also reported as
  external.** `from m import f as g; g()` (and TS `{ f as g }`, Rust
  `use m::f as g`, Julia `using A: f as g`) bound `f` and also stayed in
  the audit's `external_calls`, so `--include-external` drew a phantom
  `<external>::g` node beside the real edge. Present since before
  0.17.0.
- **C family: the by-name fallback stays inside the caller's library.**
  A bare call that no header of the include closure declares fell to a
  global by-name match. On zig's bundled libcs, musl's sources bound
  mingw's and glibc's `pthread_setcancelstate` and kin, and neovim's
  `xfree` also bound a Coverity model stub. A directory holding a
  LICENSE/COPYING/COPYRIGHT file is now its own component: the fallback
  refuses a sibling component unless the caller's includes reach one of
  its headers, keeps the copies nearest the caller, and is never `high`.
- **Copies of one qualified name bind the nearest.** A path, an
  import-anchored name or a module alias that several files carry bound
  whichever copy was indexed last. It now binds the copy in a package
  the caller sees, then the nearest, and refuses a tie or an over-cap
  group. When exactly one copy is a bodiless declaration (a Kotlin
  `expect` beside its `actual`s), that declaration is the callee.
- **Imports written inside a block or module are scoped in more
  languages.** JS/TS `x = require('m')` assigned to a function's local,
  F# `open` in a nested module or one of several namespaces, Lean `open`
  in a `section`/`namespace`, Zig function-local `@import`s, a Python
  import in a class body, C# `using` in one of several namespaces, PHP
  `use` under one of several namespaces, QL `import` in a `module`, Perl
  `use` per `package`, and Clojure imports per `ns` form now bind only
  where they are in force. `--externals` and the audit's
  stdlib/external buckets read them the same way, and an OCaml `let open
  M` is no longer also recorded as a file-wide module use.
- **Starlark `load` labels are read as Bazel labels**: `//pkg:f.bzl`
  under the workspace root, `//:f.bzl` and `:f.bzl` relative to the root
  and the loading file's package. `//:x` and `:x` labels bound nothing.
- **Julia `using` and `import`.** `using M` brings M's names into scope;
  `import M: f`, `using M: f as g` and `import M.f as g` bind the names
  listed. `using` used to bind nothing, and relative, selected and
  aliased imports were not recorded.
- **Scala calls through an imported type** (`import p.Util; Util.f()`)
  bind that package's type, with certainty counted per kind (an object
  and its companion class are one callee). Import selectors
  (`{A => B, _}`) and backquoted segments are read under `--externals`.
- **Typed locals in Swift and Solidity; overload sets in Apex and
  Solidity.** Swift `let x: T`, `let x = T(…)` and `T.init(…)` and
  Solidity `T x` locals and state variables type their receiver, so
  `m.start()` binds `Motor.start` instead of fanning out by name. Apex
  and Solidity overload sets are narrowed by argument count.
- **Kotlin members after a `}` on the same line** (`class A { fun f() {}
  fun g() {} }`) are no longer lost.
- **Python: a receiver constructed through an import alias**
  (`import p.m as mm; mm.Tool().work()`) narrows to that module.
- **QL.** Types and modules named apart from their files resolve;
  signature members are abstract, and signature predicates and classes
  are types, not callables; module aliases of instantiations and class
  aliases are followed; per-predicate local types are read; a call on a
  primitive (`s.length()`) is the language's own (`ql-builtins` under
  `--externals`, which also binds `import semmle.M` … `M::f()` to
  `semmle`); a signature-typed receiver is never `high`.
- **C++ namespace aliases under `--externals`** are named by their top
  namespace (`namespace fs = std::filesystem` is `std`), and are the
  tree's only when its own definitions open that namespace.

### Changed

- **Output paths for a relative root are written without `./`.** `cgg
  ./x` prints `x/a.ts` and `cgg .` prints `a.ts`, where 0.17.0 printed
  `./x/a.ts` and `./a.ts`. Ids were already independent of the spelling
  and do not change; an absolute root's paths do not change.

### Compatibility

- **The default graph changes, because each fix removes wrong edges or
  adds missing ones.** An A/B against 0.17.0 over all 496 corpus
  repositories changed 208 of the 495 it compared (zig-zig's 0.17.0 run
  hit the A/B's 60 s cap under load; in the paired timing run, which
  finishes both in about 37 s, its edges go from 278,359 to 277,692).
  Over the 495 compared:
  34,936 edges dropped and 69,887 added (of 13.2M), 10,041 edges went
  from `medium` to `high` and 424 from `high` to `medium`, and callables
  went from 5,550,203 to 5,550,101 (-103 QL signature members, which are
  types, +1 Kotlin member). `--dead-code` `high` findings are unchanged
  (1,787). By language:
  - **QL**: 46,387 added, 1,037 dropped (types, modules and aliases now
    resolve).
  - **C**: 6,695 dropped, none added (second bindings in other libraries
    and stubs: neovim's Coverity model, zig's sibling libcs, picorv32's
    two firmwares). **C++**: 345 edges `high` to `medium`.
  - **Scala**: 4,025 dropped, 3,618 added, 5,152 `medium` to `high`.
  - **Swift**: 4,412 dropped, 2,373 added, 3,325 `medium` to `high`.
  - **Kotlin**: 4,260 dropped, 4,154 added (calls moving to an `expect`
    declaration from one platform's `actual`).
  - **Apex**: 3,994 dropped, 5,800 added, 1,260 `medium` to `high`.
  - **Java** 3,464 dropped and 1,726 added, **C#** 1,580 and 1,306
    (nearest copy), **Python** 3,392 and 1,003 (path substrings),
    **Julia** 936 added, **Solidity** 436 and 814, **Lua** 454 and 781.
- `--externals` attribution changes wherever a scoped import used to be
  read file-wide; on codeql, QL types of the tree are no longer reported
  as third-party libraries.

### Performance

Paired corpus comparison against v0.17.0 (`scripts/compare-release.py`,
`--jobs 1`, 496 repositories, none excluded by the time budget; load
average 4 to 9 from other jobs on the machine, which a paired run
cancels).

| | v0.17.0 | 0.17.1 | Delta |
| --- | --- | --- | --- |
| Total wall time | 561.2 s | 572.5 s | +2.0% |
| Median per-repo delta | | | +1.7% |
| Repos faster | | | 187 of 496 |
| Repos with an unchanged graph (262) | | | +2.0% |
| Callables | 5,911,553 | 5,911,451 | -102 |
| Edges | 13,556,217 | 13,590,444 | +34,227 |

No repository is outside the runway of max(10%, 1 s); the largest
absolute slowdowns are zig-zig (36.7 s to 37.5 s) and ql-codeql (19.0 s
to 19.7 s).

## [0.17.0] - 2026-12-08

### Added

- **QL, CodeQL's query language (49th language).** `.ql` queries and
  `.qll` libraries: classless, member and characteristic predicates,
  `newtype` branches, predicate aliases and each query's `select` are
  callables, named by file and enclosing `module`; `import a.b.C [as D]`
  is followed transitively, `M::p()`, `x.p()`, `this.p()`, casts
  (`x.(T).p()`, `((T)x).p()`), `result`'s declared type, arity
  overloads, `super.p()` and `X.super.p()` resolve, an unqualified call
  binds the innermost enclosing module's declaration, and every
  candidate must be in the caller's import closure. Thanks to
  @cybersharkvin (#31). The grammar is tree-sitter-ql at d9d6c85,
  vendored (`crates/cgg-lang/vendor/ql`), because the crates.io 0.23.1
  predates current QL syntax. On the 13,479 `.ql`/`.qll` files of
  github/codeql: 105,667 callables, 134,443 edges (59% `high`),
  12.1 s at `--jobs 1`, scaling linearly (2.5 s / 5.7 s / 12.1 s at
  25 / 50 / 100% of the files). No other language's graph changes.
- **`--path-from` / `--path-to`: one directed call path between two
  callables** (#37, thanks @cybersharkvin). `--filter … -n` answers with
  a two-way neighbourhood; this answers "does A reach B, and how?" with
  one shortest chain of real call sites, nodes and edges printed in path
  order. Each selector must name one qualified name: a pattern matching
  several different names is an error listing them with `file:line`,
  while copies sharing one name (overloads, `#[cfg]` twins) are one
  endpoint. Only invocation edges are walked (reference and
  descriptor-only edges are not calls); among the shortest routes the
  one whose weakest hop is strongest wins, and stderr reports that
  weakest confidence. Chords, back edges and competing parallel sites
  are not output; a zero-hop answer is the node alone. `--exclude-*`
  applies before the walk, so the path routes around excluded
  callables; `--filter`, `-n`, `--max-paths`, `--since` and
  `--report-unreferenced` are refused alongside it, in the CLI and in
  the Python, Node and C front ends. It works the same on
  `--from-graph`; no path means an empty graph and a stderr note saying
  so. Exposed as `path_from`/`path_to` (Python, `RunOptions` JSON) and
  `pathFrom`/`pathTo` (Node). Opt-in: the default graph is unchanged.

- **`uncertain` on edges below `high`** (`-t json`, the C ABI's JSON,
  `Edge.uncertain` in the Python and Node modules): why an edge is not
  certain — `guessed-type` (the receiver's type was inferred),
  `candidates` (one of several callables of the name), `overloads` (one
  of an overload set the arguments do not narrow), `preprocessor` (one
  `#if` alternative), `name-only` (bound by name alone), `shared-include`
  (through an include several files could satisfy), `out-of-scope` (a
  nested function called from outside it) or `unreachable` (the site
  never runs). Every `medium`/`low` edge the cross-file, intra-file, FFI,
  Lombok-delegate, property and Rails-helper resolvers make carries one,
  in every language; edges whose `via` already says how they were
  inferred (framework entries, dispatch, descriptors, references,
  dynamic fan-out, externals) carry none. `--why-live` prints each hop's
  cause, and `--rollup` keeps a cause only when every folded edge agrees.
  Mermaid, dot and GraphML output is unchanged. Contributed by
  @cybersharkvin (#30).

- **JavaScript and TypeScript taint tracing** (#33). The tracer lowers
  JS/TS bodies into the same flow operations as Python, over a bounded
  syntax set. Constructs outside that set are disclosed per file as
  `unsupported_construct`, so a report is never silently clean.
  Registrar and test-block callbacks (`handler_at_<line>`) are traced.
  On js-express, `res.*(… req.query|body|params …)` lines are found 17
  times out of 23; on js-restify 19 out of 30, and the misses there are
  in Markdown. `--language LANG` limits a run to the named languages.
  Minified or bundled files (`name.min.js`, or any line over 2,000
  bytes) are skipped unless `--include-minified` is given, and the
  counts go in `stats.skipped_minified_files` and
  `stats.skipped_language_files`. Both options are also in
  `cgg.taint_trace(languages=, include_minified=)` and
  `taintTraceJson({languages, includeMinified})`.
- **Library mode** (#32). `public:REGEX@PORT` sources select the
  parameters of a library's public functions, outside test code, and a
  source `@*` selects every parameter except a method's receiver.
- **A language-scoped model catalog with provenance** (#32). A `models`
  section in the rules file holds the catalog. Each row is copied to the
  JSON report's `models`, and a modeled flow step names the provenance
  it came from.
- **Representative sites for bounded losses** (#39). Each truncation row
  names up to three callables and sites where the cap gave way.

### Changed

- **Bounded abstractions widen instead of dropping facts** (#32). A
  full label set merges into "anywhere in that parameter", a summary's
  mutations and hits merge onto their root, and a path past the depth
  bound keeps only its first field. Widening is sound and much faster.
  With no widening at all, netbox takes 994 s instead of 426 s. Without
  label widening alone, scrapy takes 81 s instead of 31 s and the report
  is lossy. The cost is spurious findings, chiefly through
  "mutated receiver" steps. Widened rows say "findings may be spurious"
  in the report. The contributed version widened an over-deep path to
  the whole value; that added 133 findings on a 15-repository Python
  corpus that sampling showed to be spurious, so it now keeps the first
  field. That costs time: netbox goes from 191 s to 426 s.
- **Faster matching** (#32, #40). Summaries, overrides and projections
  are reused, inlining is budgeted per exact call site, and anchored
  literal selectors are compared without a regex.

### Fixed

- **Rust: a std enum variant's binding has its std type.**
  `Component::Prefix(p)`, `IpAddr::V4(a)`, `Entry::Occupied(mut e)` and
  the other std variants whose payload is one fixed std type bind their
  identifier in `let`, `if let` and `match` patterns, so `p.kind()` is a
  std call instead of a by-name guess among the project's `kind`
  methods. The binding types only where its pattern is in scope. Over
  every Rust repository in the corpus this removes 9 wrong `medium`
  edges (codeql's `prefix.kind()` bound to its `AstNode::kind` impls)
  and changes nothing else. Contributed by @cybersharkvin (#30).

- **A linked HTTP call carries the route's reply back.** Since 0.16.1 a
  client call linked to a route (`http`, `grpc`, `mcp`, `trpc`,
  `graphql`, …) did not bind its arguments to the handler. That was the
  intended fix. But it also dropped the handler's return value and the
  call's own source and sink selectors. `r = requests.get(url)` now
  carries what the route returns, and `requests.get` as a source and
  `requests.post` as a sink still apply at a linked site. Queue and
  event hand-offs return nothing, as before.
- **The Node module loads with the tracer's representative sites.** The
  cap recorder's thread-local is boxed, because an inline record
  overflowed glibc's static TLS for a dlopen'd module ("cannot allocate
  memory in static TLS block").

### Compatibility

- **Graph JSON edges may carry `uncertain`.** The schema stays
  `cgg.graph.v2`; the field is absent when there is no cause, so a graph
  without one serializes as before, and readers that ignore unknown keys
  are unaffected. Over the corpus, JSON output grows 1.8% in total
  (median 1.0% per repository, at most 8.0%). The absence of `uncertain`
  does not mean an edge is certain: filter on `confidence`. A cause
  value this version does not know, written by a newer cgg, reads back
  as `unknown` (`--from-graph`, `cgg::Graph`, `cgg-taint-trace`, the
  Python and Node modules) rather than failing the document.

- **The default graph changes only where QL files exist, plus one Rust
  fix.** An A/B against 0.16.1 over all 496 corpus repositories (none
  excluded) changed two: `ql-codeql` (+134,443 edges, 13,479 QL files
  now analyzed) and `app-ghcli-cobra` (+25 edges from its
  `.github/codeql/` queries). The only other change is 9 `medium` Rust
  edges removed: `.kind()` on a `std::path::Component::Prefix` binding
  was guessed onto in-tree `AstNode` impls and now resolves as std.
  A tree holding `.ql`/`.qll` files takes longer to analyze, because
  they are parsed now (`ql-codeql`: 44 s to 60 s at `--jobs 1`).

### Performance

Paired corpus comparison against v0.16.1 (`scripts/compare-release.py`,
`--jobs 1`, 496 repositories, none excluded by the time budget).

| | v0.16.1 | 0.17.0 | Delta |
| --- | --- | --- | --- |
| Total wall time | 550.4 s | 554.5 s | +0.7% |
| Median per-repo delta | | | +0.0% |
| Repos faster | | | 247 of 496 |
| Repos with an unchanged graph (494) | | | +0.0% |
| Callables | 5,805,860 | 5,911,553 | +105,693 |
| Edges | 13,421,758 | 13,556,217 | +134,459 |

One repository is outside the runway of max(10%, 1 s): `ql-codeql`
(15.2 s to 19.1 s), whose 13,479 `.ql`/`.qll` files are analyzed for
the first time. Every other new callable and edge is in its QL files or
`app-ghcli-cobra`'s three queries. The tracer's changes (JavaScript
frontend, library mode, widening) are in the separate
`cgg-taint-trace` binary and add nothing to a cgg run.

### Contributors

Thanks to @cybersharkvin for the JS/TS frontend (#33), library mode,
the model catalog, provenance, widening and the performance work (#32),
representative truncation sites (#39) and literal selector matching
(#40).

## [0.16.1] - 2026-12-08

### Fixed

- **An import written inside a function or block applies only there.**
  A Python `from m import f` inside one function used to bind every bare
  `f()` in the file, at `high`; two functions importing different `f`s
  both bound the last. Imports now carry the span they are visible in,
  and a call sees the file's top-level imports plus the scoped ones
  enclosing it. Fixed for Python (function-level imports), Rust (block
  `use`), Scala (block and template imports), Elixir (`import`/`alias`
  in a definition or `fn`), JavaScript and TypeScript (`require` in a
  block or function), Lua (`local x = require` in a function), OCaml
  (`let open` and `M.(…)`), C++ (block-scope namespace aliases),
  Fortran (`use` in a procedure or `block`), Zig (`@import` in a
  function), PowerShell (dot-source in a function) and Lean (`open … in`,
  whose definitions were also being dropped). Every other plugin carries
  a reason in `crates/cgg/tests/scoped_imports.rs`.
- **C-family `#include` picks the right copy of a header.** When several
  files match an include path, the copy under an include root that is an
  ancestor of the including file wins over nearer roots beside or below
  it, and test or mock copies and another program's private copy rank
  last. Only a sole match or a single best ancestor root is `high`; any
  other pick among copies, and anything reached only through one, is
  `medium`. waybar's libc `open()` bound to `sway::Ipc::open` at `high`;
  zig's musl and wasi sources each bound the other's `internal/`
  headers.
- **`--rollup` nests a group inside its parent** instead of minting a
  phantom group named for both (`pkg.top::outer`).
- **Inheritance fan-out (`--dynamic-dispatch`, `--dead-code`) resolves a
  base by its package, namespace or module**, not by its simple name, in
  Java, Kotlin, Groovy, C#, Scala, PHP, Ruby, TypeScript, JavaScript,
  Python, Dart and Solidity: through the enclosing type and the member
  types it inherits (`Outer.Inner`), imports, the file's own package or
  namespace (C# file-scoped namespaces included), wildcards and fully
  qualified names, falling back to the name when nothing resolves.
  Overrides are pruned by parameter count in Kotlin, C#, Scala, Groovy,
  Swift and Solidity when both members write a parameter list, and in
  Java by proved parameter erasure (a primitive array may stand for a
  type variable). Same-named classes in other namespaces no longer
  receive each other's overrides.
- **Go: an import binds to a walked `vendor/<import path>` package.**
  With `--allow-dir vendor`, a call into a vendored dependency was filed
  as external because no `go.mod` covers `vendor/`; runs that do not walk
  `vendor/` are unchanged.
- **`cgg-taint-trace` evaluates an edge by what it is, not by its byte
  offset.** Every `Via` now has an explicit role: only a `Direct` edge (or
  an ambiguous `Dynamic` edge matched at the callee expression) is an
  invocation, and only there are the call's arguments bound and its return
  propagated. A `Reference` is a registration with neither, a `Property`
  read binds only the getter's receiver and returns to that read, an `Ffi`
  mapping and a `Descriptor`/`Dispatch`/`FrameworkEntry` hand-off are
  reachability only, and `External`/`Stdlib` keep the unknown-call
  boundary policy. All edges are retained for analysis reachability, so a
  hand-off handler is still sliced (and reports from its own seeded
  parameters); only invented client arguments and queued returns are gone.
  A real byte `0` is a valid site and is matched by span, not treated as
  absent. A hand-off or boundary edge at a callee also claims that call:
  a same-named imported value is not invoked a second time, and method-name
  inference does not re-add it. A claimed call returns clean: the handler's
  return is not the client's. `Ffi` families are explicit models
  (`kv-python`); an unmodeled or future family is reachability only even at
  a call site, and a foreign-source mapping never infers Python arguments.
  A registration inside another call's arguments claims only the registrar,
  not the enclosing call, and a chained attribute read matches only its own
  attribute, not an enclosing field. `requests.post(url, body)` used to
  reach a Flask route's second
  path variable; a poisoned registrar argument used to enter the callback;
  a dynamic declaration fan-out used to run as a call.

### Changed

- Lexical owners are found through a span index instead of a scan, with
  the same smallest-span and tie rules.
- Debug builds check graph invariants on every graph they make (both
  ends of an edge are callables, a call site lies inside its caller,
  spans are ordered, entry and exit edges have the right ends), so every
  test fixture is also a consistency test; release builds skip it.
- The workspace passes clippy on Rust 1.100.

### Compatibility

- **The default graph changes, because each fix removes wrong edges or
  wrong certainty.** An A/B against 0.16.0 over all 495 corpus
  repositories (none excluded) changed 80: 26,396 edges dropped and
  22,146 added (of 13.0M), 13,453 edges went from `high` to `medium` and
  952 from `medium` to `high`. By language:
  - **C/C++** (include roots): 19,087 dropped, 20,193 added, mostly calls
    moving to the program's own copy of a vendored library (fujinet's
    libssh/libnfs/libsmb2, zig's musl and wasi, squeezelite's opus);
    13,233 of
    the `high` to `medium` moves are here, where several header copies
    match and none sits under an ancestor include root of the caller.
  - **JavaScript** (scoped `require`): 6,304 dropped, 5,952 of them in
    three bundled files (two `.min.js` and a vendored `ace.js`), whose
    conflicting file-wide aliases used to
    switch off the `not-in-imported-module` refusal.
  - **OCaml** (`let open`, `M.(…)`): 581 dropped (another function's open
    leaking in), 1,365 added.
  - **Python** 289 dropped and 228 added, **Scala** 121 and 7, **Lua** 4
    and 8, **Elixir** 8 and 2, **Rust** 2 and 2 (421 Rust edges become
    `high` where a block `use` names one target), **Lean** 38 added
    (definitions under `open … in`).
- **`--dead-code`**: three new `high` findings (each a never-called
  overload or private method that a cross-namespace inheritance edge had
  kept alive) and two fewer (`high` findings whose base now resolves).
  Under `--dynamic-dispatch`, about 199k cross-namespace inheritance edges
  are removed and 6k added.
- The Go vendor fix changes nothing unless `vendor/` is walked
  (`--allow-dir vendor`).

### Performance

Paired corpus comparison against v0.16.0 (`scripts/compare-release.py`,
`--jobs 1`, 495 repositories, none excluded by the time budget; load
average about 2).

| | v0.16.0 | 0.16.1 | Delta |
| --- | --- | --- | --- |
| Total wall time | 535.3 s | 528.3 s | -1.3% |
| Median per-repo delta | | | +0.3% |
| Repos faster | | | 230 of 495 |
| Repos with an unchanged graph (441) | | | -1.2% |
| Callables | 5,499,045 | 5,499,058 | +13 |
| Edges | 13,085,580 | 13,081,330 | -4,250 |

No repository is outside the runway of max(10%, 1 s); the largest
slowdowns are app-deerflow-langchain (5.11 s to 5.38 s) and
app-iotsharp-cap (2.67 s to 2.93 s). The 13 new callables are Lean
definitions under `open … in` that were dropped before.

### Contributors

Thanks to @robertelee78 (Go vendored packages, #41) and @cybersharkvin
(the span index in #38, taint roles in #32, C include roots and rollup
nesting in #30, the package-qualified Java hierarchy in #36).

## [0.16.0] - 2026-12-04

A new tool beside cgg: `cgg-taint-trace` traces Python values from
sources to sinks over a graph cgg wrote, as JSON or mermaid. It is a
library with a binary, like cgg, and it is also in the Python and Node
modules. The release also marks what each synthetic node is
(`synthetic_kind`) and adds NestJS request-pipeline entries. Both came
from a downstream consumer's report. It is a minor release because the
new crate, binary and binding functions are new surface.

### Added

- **`cgg-taint-trace`, Python taint tracing over a saved graph.** A new
  workspace crate: a library (`cgg_taint_trace::trace`) and a binary of
  the same name that read a graph cgg wrote, as `-t json` or as a mermaid
  diagram, and follow Python values from the calls named as sources to
  the arguments named as sinks (`--source`, `--sink`, `--sanitizer`,
  `--rules FILE`; text or `cgg.taint.v1` JSON; exit 3 on findings). A
  mermaid diagram carries no call sites, so `--root` is reanalyzed and
  only the call sites of the diagram's arrows are kept. The Python module
  has `cgg.taint_trace(...)` and `Graph.taint_trace(...)`, the Node module
  `taintTraceJson(...)` and `Graph.taintTraceJson(...)`. The binary ships
  in every release archive and the crate on crates.io; the C ABI does not
  expose it. The engine is Vince Ovando's (@cybersharkvin) PR #29, kept
  out of `cgg` itself so the call-graph CLI stays one tool and the
  analysis can be Python-only without a parity exception; its
  limitations are listed in every report.

The two changes below come from a downstream consumer's report against
0.15.1.

- **`synthetic_kind` on every synthetic node** (`-t json`, and
  `synthetic_kind` / `syntheticKind` in the Python and Node modules).
  `synthetic: true` marks every node cgg minted, which covers two unlike
  things: code in the tree with a real file and span (`closure`, the
  `handler_at_<line>` callbacks handed to registrars and test blocks;
  `generated`, derive, record and Lombok members; `module`; `toplevel`)
  and stand-ins for something outside it (`entry`, `exit`, `rollup`,
  `start_line` 0). A consumer filtering on `synthetic` to drop sentinels
  also dropped every test and route closure. The field is additive and
  absent on ordinary nodes.
- **NestJS request pipeline entries** (rule `nestjs-middleware`,
  TypeScript). Middleware (`NestMiddleware.use`), guards (`canActivate`),
  interceptors (`intercept`), pipes (`transform`) and exception filters
  (`catch`) are `network` entries, and so is a function handed to
  `consumer.apply(…)` in a module's `configure`. They are registered by
  `forRoutes`, `@UseGuards` and `APP_*` providers, none of which is a
  call cgg can follow, so every one had no caller, and the coverage
  table showed no gap because the routes were recognised.

### Changed

- `cgg_format::mermaid::mermaid_escape` is public, so a reader of cgg's
  mermaid can match labels exactly.
- `scripts/unmerged-inventory.sh` reads `#<pr>` acknowledgements. It
  skipped every line starting with `#` as a comment, so a pull request
  could never be acknowledged; a comment line now starts with `#` and a
  space.

### Compatibility

- **The default graph gains edges.** On NestJS applications, each
  middleware, guard, interceptor, pipe and exception filter now has a
  `network` entry. An A/B over the 144 corpus repositories holding
  TypeScript changed 5, dropped no edge and added 74, every one a real
  request-pipeline member.
- `-t json` nodes with `synthetic: true` gain a `synthetic_kind` field.
  It is additive, and no other field changes.

### Performance

Paired corpus comparison against v0.15.1 (`scripts/compare-release.py`,
`--jobs 1`, 495 repositories, none excluded by the time budget). The
machine was loaded (load average about 59), and both binaries ran paired
under the same load.

| | v0.15.1 | 0.16.0 | Delta |
| --- | --- | --- | --- |
| Total wall time | 536.9 s | 537.1 s | +0.0% |
| Median per-repo delta | | | +0.0% |
| Repos faster | | | 237 of 495 |
| Repos with an unchanged graph (490) | | | +0.0% |
| Callables | 5,498,973 | 5,499,045 | +72 |
| Edges | 13,085,506 | 13,085,580 | +74 |

No repository is outside the runway of max(10%, 1 s). The like-for-like
comparison is the 490 repositories whose graph did not change. The five
that changed are the NestJS applications whose middleware, guards,
interceptors, pipes and filters became entries (`app-calcom-nextjs`,
`app-cromwell-typegraphql`, `app-ghostfolio-nestjs`, `app-immich-nestjs`,
`app-refly-langchain`); their timings are within noise. `cgg-taint-trace`
is a separate binary and adds nothing to a cgg run.

## [0.15.1] - 2026-12-04

Client and server code now link across libraries and languages. A call that
reaches a handler through a protocol rather than a call expression becomes a
`dispatch` edge (`low`, resolver `channel`) from the calling function to the
handler, whenever the tree holds both sides. This covers HTTP, gRPC, tRPC,
GraphQL, message queues, MCP, Socket.IO, SignalR, Electron and Tauri IPC,
STOMP, ActionCable, Phoenix channels and LiveView, in-process event buses,
React Native and Flutter bridges, GWT RPC, Durable Functions, Cloudflare
Workers RPC, Godot RPC, Lambda `Invoke` and Wails. The release also adds the
framework rules requested in issues #16 to #26, and calls through a typed
class field now bind that field's class. **The default graph changes** (see
*Compatibility*). It is a patch release by the maintainer's choice: the new
edges come from existing parsers and rule tables.

The framework requests in issues #16 to #26 were reported, with pinned and
measured evidence and verified rules, by Vince Ovando (@cybersharkvin).

### Added

- **Client-server links** (`dev_docs/frameworks/adding-detections.md`,
  `frameworks::channels`). Each protocol keys a client call and a server
  handler the same way, and a key matching more than five handlers links
  nothing.
  - **HTTP** (`cgg_lang::http`, `frameworks::http`): method plus normalized
    path, from fetch, axios, requests, httpx, RestTemplate, WebClient, OkHttp,
    MockMvc, Go `net/http`, Faraday, Guzzle, `HttpClient`, dio, URLSession,
    reqwest, Req and more, plus declarative clients (Feign, Retrofit, Refit,
    Micronaut, `@HttpExchange`), to every `network` route that states a path.
    Class-level prefixes are joined. A route in a test file serves only that
    file.
  - **gRPC**: a call through a stub variable reaches the tree's `.proto` rpc,
    or the service implementation when no `.proto` declares the service.
  - **tRPC** procedures by path and **GraphQL** resolvers by field coordinate
    (`Query.users`). New rules: `trpc`, `graphql-resolvers`, `nestjs-graphql`,
    `gqlgen`, `spring-graphql`, `hotchocolate`.
  - **Message queues** (`cgg_lang::queues`): Kafka, RabbitMQ/AMQP, JMS, SQS,
    BullMQ, NATS (with `*`/`>` wildcards), Temporal, RQ, Celery and
    Sidekiq/ActiveJob, by topic, queue, subject or task.
  - **STOMP** (`spring-message-mapping`), **ActionCable** actions, **Phoenix
    channel** events and **LiveView** events from `phx-click` bindings and
    hooks.
  - **In-process events**: Node `EventEmitter` (only for events some in-tree
    code emits, through a shared emitter), Django signals, Spring
    `publishEvent`, Guava/greenrobot `post` and MediatR.
  - **Bridges** (`cgg_lang::bridges`): React Native native modules, Flutter
    method channels, GWT RPC, Durable Functions, Cloudflare Workers service
    bindings (from `wrangler` config), Godot `Rpc`, Lambda `Invoke` (by
    logical or deployed name), Wails v2, Socket.IO clients in Java, Kotlin,
    Swift and Dart, and SignalR typed `Hub<T>` calls and .NET `On` handlers.
- **Framework rules from issues #16 to #26**: Macaron (#16), Flask-AppBuilder
  and Flask-Admin (#17), Spring `@Autowired` roots (#18), Serverless CLI
  plugins and their hook maps (#19), Log4j2 plugins (#21), SwiftNIO handlers
  (#22), Koa and koa-router (#23), Express route-less middleware (#24),
  Hocuspocus (#25) and Ktor trailing-lambda handlers (#26). Kotlin
  annotations written on `constructor(…)` now apply to the class's
  constructor.
- **Typed field receivers**: a call through a class field whose declared type
  is an in-tree class declaring the method binds that method, in Java, Dart,
  Groovy, Scala, Swift, C++ and PHP.
- `dev_docs/frameworks/rules-part-6.md` (rule rows since 0.14.0) and
  `dev_docs/frameworks/verified-versions.md`, generated by
  `scripts/framework-versions.py`, which records the framework version each
  rule was verified against where a corpus lockfile states one.

### Fixed

- **Node `http.Server` events were read as Socket.IO handlers** (#20), and in a
  file importing Socket.IO so were stream and child-process events
  (`child.stdout.on("data")`, `child.on("exit")`).
- **HTTP clients were read as Express routes** outside Express files: Outline's
  237 Express entries were all API and test clients. Express, restify and polka
  verbs now need a router-like receiver name outside files carrying the
  framework's evidence, never take an option-key value, and need evidence in
  test files.
- **A registrar verb written only receiver-qualified** (`app.entity`) no longer
  matches through another receiver (`schema.Entity(…)`).

### Compatibility

- New `dispatch` edges with resolver `channel`, all at `low`: 14,819 across
  the 495-repository corpus.
- Framework entries for GraphQL resolvers are routed by field coordinate, so
  resolvers serving one coordinate share one entry node.
- Typed field receivers replace name fan-out with the field type's method in
  the languages above. Over the corpus, Java drops 154,565 edges and adds
  138,879: name fan-out narrowed to the typed class, and calls on outside
  types (collections, library classes) no longer bound to unrelated in-tree
  methods. The dead-code report gains 36 high findings that those edges had
  kept live. One known
  class is a false finding: JAXB `@XmlType(factoryMethod = "…")` and
  `@XmlRegistry` factories, which only reflection calls (BACKLOG.md).
- Outline's Express entries move to Koa (Outline imports Express only for
  types).

### Performance

Paired corpus comparison against v0.15.0 (`scripts/compare-release.py`, `--jobs
1`, all 495 repositories, none timed out; 70 measured in a second pass after
the first hit its one-hour budget). Machine load average was 55–60 throughout
(other services on the host); both binaries ran paired per repository.

| | 0.15.0 | 0.15.1 | Δ |
| --- | --- | --- | --- |
| Total wall, 495 repos | 412.3 s | 445.2 s | **+8.0%** |
| Median per-repo delta | | | +5.0% (p25 +0.8%, p75 +11.4%) |
| Repos faster | | | 105 of 495 |
| Repos whose graph did not change (263) | | | median +2.7% |

**This is the cost of new default work:** every file is now read by the
client/server collectors (HTTP, channels, GraphQL, queues, gRPC, tRPC,
bridges), whether or not it holds a client. A callgrind profile of
`app-superset-fab/superset-frontend/src/explore` puts `http::collect`,
`channels::collect`, `channels::clients_for` and `graphql_ops` at ~28% of
instructions. Three repositories fall outside their noise band (under 5 s:
50%; under 30 s: 20%; under 1 min: 10%):

| Repository | ms (0.15.0 → 0.15.1) | Cause |
| --- | --- | --- |
| app-superset-fab | 5,586 → 6,716 (full repo 30.8 s → 41.8 s) | extract +11.5 s, the collectors above, over 2,263 new edges |
| app-ocamlorg-dream | 10,180 → 13,420 | noise: graph unchanged, a paired rerun gave 17.2 s → 17.3 s |
| app-newscrawl-storm | 32 → 52 | 20 ms on a 32 ms run |

Cheap, output-preserving speedups for the collectors (a fast substring search
in `clients_for`, precompiled gate regexes, allocation-free tree walks) are in
`BACKLOG.md`. Test suite (`cargo test --workspace`, warm): 39.5 s.

## [0.15.0] - 2026-12-03

A coverage release that covers every item of the 2026-12-01 coverage work list
(test repos in `dev_docs/frameworks/regression-repos.md`). It adds two languages,
**Salesforce Apex** and **procedural SQL**. It also reads view templates as code
in their host language: JSP, Razor, HAML, ERB, EEx/HEEx/LEEx and Jinja/Django.
It reads deployment and container configuration as entry points: SAM,
CloudFormation, `serverless.yml`, AWS SSM documents, `web.xml` and Spring XML.
Framework hand-offs that have no call expression become a new edge kind,
**`dispatch`**. TypeScript `this.<field>` calls are now typed by the field's
declared type. **The default graph changes** (see *Compatibility*). It is a
minor release because it adds languages and new ways of parsing files.

### Fixed

> **These defects shipped in 0.14.1 and earlier releases.** Re-run the analysis
> if they apply to you.
>
> - **A class with more than eight constructors (or same-named definitions)
>   bound no import-anchored construction at all.** Step 1c of the cross-file
>   resolver capped its scoped lookup at eight *definitions*, so an overloaded
>   class went past the cap and the call bound nothing. The cap now counts
>   *callees*, one per (file, qualified name). This applies only to languages
>   that overload; clause languages (Erlang, Elixir, Haskell) count every
>   definition as before. Every language that goes through step 1c was affected.
> - **Java and Groovy initializer blocks were not extracted.** Everything a
>   `static { … }` or instance `{ … }` block called had no caller, so
>   `--dead-code` reported it. They are now callables (`<clinit>`,
>   `<instance-init>`) and lifecycle roots. A double-brace initializer (`new T()
>   {{ … }}`) stays in the method that creates it. C# static constructors are
>   roots too. Kotlin `init { }` was never affected. The `java-runtime` rule's
>   gap text used to document this gap. It now says these blocks are read.
> - **The names that make a call "known" (in-tree, not external) were collected
>   across the whole tree, whatever the language.** A TypeScript `@Input()`
>   imported from `@angular/core` was treated as unresolved because some Java
>   class in the same tree was called `Input`. These names are now collected per
>   language family: JS/TS; the C family with assembly; the JVM; .NET; and
>   Python with Kivy.

### Added

- **Salesforce Apex** (`.cls` when the file is not LaTeX, `.trigger`), through
  the `tree-sitter-sfapex` 3.0.2 grammar. Apex has no imports, so its rules
  detect by their own markers:
  - `apex-aura`, `apex-rest` and `apex-webservice` (network);
  - `apex-invocable`, `apex-trigger`, `apex-async` and `apex-schedulable`;
  - `apex-test`.

  Salesforce markup is read in the same run:

  - **Visualforce:** a page's controller and extension constructors and the
    methods its `{!name}` expressions call are entries routed `/apex/<page>`.
  - **Aura:** a bundle's `{!c.handler}` is a `ui` entry. `component.get("c.m")`
    is an `aura-apex` FFI edge to the Apex method.
  - **Lightning Web Components:** template `on…={handler}` handlers are entries
    (`lwc`). A `@wire(m)` member fed by an `@salesforce/apex/…` import is an
    entry (`lwc-wire`). A call of such an import is an FFI edge (`lwc-apex`).
    Lifecycle callbacks and `@api` members are root marks.
- **Procedural SQL** (`.sql`, `.db2`, `.sqlsp`), read by a token grammar written
  for cgg (`vendor/sqlproc`) that works across dialects: Db2 SQL PL, PL/pgSQL,
  T-SQL and MySQL.
  - `CREATE PROCEDURE`/`FUNCTION`/`TRIGGER` bodies are callables. `CALL`,
    `EXEC`, `PERFORM` and function calls are calls.
  - Builtins and system procedures resolve as stdlib (`stdlib/sql.txt`). A call
    that differs from a definition only in case binds it.
  - A body is marked `dynamic-sql` when it runs dynamic SQL, and
    `dynamic-sql:parameter` when that SQL is built from a parameter.
    `admin-command`, `shell-command` and `trigger` are marked as well.
  - Embedded SQL in C/C++ hosts (`.sqc`, `.pgc`, `.sqC`, `.sqx`): `EXEC SQL CALL
    p` is an `embedded-sql` FFI edge to the SQL procedure.
- **View templates read as their host language.** Each template becomes a class
  or function whose body holds the template's code, and every one of those
  bodies is a dead-code root:

  | Template | Read as | Body | Links |
  | --- | --- | --- | --- |
  | JSP `.jsp` `.jspf` `.jspx`, tag files `.tag` `.tagx` | Java | `Jsp_<stem>._jspService` / `Tag_<stem>.doTag` | includes and `tagdir` tags by name; `uri` taglib tags to the `.tld` `<tag-class>` handler (`jsp-tag`, medium) |
  | Razor `.cshtml` | C# | `Razor_<stem>.Execute` | partials; `View()`/`PartialView()` in a `…Controller` to `Views/…` (`aspnet-view`, low) |
  | HAML `.haml`, ERB `.erb` `.rhtml` | Ruby | `Haml_<stem>` / `Erb_<stem>._render_template` | `app/helpers` modules (`rails-view-helper`, low); `render 'x'` partials (`rails-partial`, low) |
  | EEx/HEEx/LEEx `.eex` `.heex` `.leex` | Elixir | `Eex_<stem>._render_template(assigns)` | scoped by its Phoenix view module; `<.component>` tags as calls; `render "x.html"` (`phoenix-render`, low) |
  | Jinja/Django (`.j2` `.jinja` `.jinja2`, or tagged files under `templates/`, only in runs with Python) | Python | `Jinja_<file>` | `render_template`/`render`/… (`jinja-render`, low); `extends`/`include` (`jinja-include`, low); imported macros (`jinja-macro`, medium) |

  Template lines that write output without encoding it are marked on the body
  (`@UnencodedOutput` / `unencoded-output:<lines>`). Template members are
  reached through their class or by dispatch, never by name alone.
- **New edge kind `Via::Dispatch`.** It covers a hand-off a framework makes with
  no call in the source. Mermaid and GraphML label it `dispatch`; dot draws it
  dashed and purple. Producers:
  - `spring-view`: a controller's view name to the JSP page;
  - `spring-error`: a `throw` to the most specific `@ExceptionHandler` tier,
    then the error view or page;
  - `angularjs-di`;
  - `inversify-di`;
  - `csharp-di`, for MS.DI, Autofac, Unity and Ninject registrations;
  - the template links in the table above.
- **Deployment and container configuration as entry points:**
  - **Lambda:** handlers named in SAM or CloudFormation templates and in
    `serverless.yml` become `aws-sam`, `aws-cloudformation` and `serverless`
    entries. The entry kind follows the function's event source.
  - **Web apps wrapped for Lambda:** a handler in a file that imports an adapter
    (`serverless-http`, `Mangum`, …) is served by the web framework's own
    routes, and the adapter appears as a coverage row.
  - **AWS SSM documents:** these are detected by content and read as Python,
    PowerShell or Bash. Each step handler is an `aws-ssm` entry.
  - **Servlet containers and Spring XML:** `web.xml` servlets, filters and
    listeners, and Spring XML beans and interceptors, are entries or lifecycle
    roots (`web-xml`, `spring-xml`).
- **Generated members as synthetic call targets.** They carry a `derive:` tag,
  so they are never dead findings. Covered sources:
  - Lombok, with defaults from the `lombok.config` chain;
  - `@Delegate`, expanded into the delegate type's public methods;
  - Java records;
  - Kotlin data classes;
  - Scala case classes;
  - C# positional records;
  - Groovy properties and `groovy.transform` members.
- **New framework rules:**
  - JavaScript/TypeScript: `angularjs` (registrations, DI,
    `$routeProvider`/`$stateProvider` routes, and `ng-click`-style template
    bindings in HTML and Pug templates); `nextjs` file-system routes; `lwc`.
  - Java: `gwt`, `gwt-uibinder` and `gwt-rpc`.
  - C#: classic ASP.NET MVC 5 and Web API 2, through `System.Web.Mvc` and
    `System.Web.Http`.
  - Python: `starlette`, `tornado` and `jupyter-server` now enumerate entries
    (they were detect-only); `jupyter-server-extension` is new.
- **React:** a JSX element naming a component (`<Panel/>`, `<UI.Button>`) is a
  call of that component. JS/TS functions get `unencoded-output:<sink>` when
  they use `dangerouslySetInnerHTML`, `innerHTML`/`outerHTML` assignment,
  `insertAdjacentHTML` or `document.write`.
- **`--shared-state-edges`** (opt-in; Python keyword `shared_state_edges`, Node
  `sharedStateEdges`) adds writer → reader edges through a store, for JS/TS
  only:
  - react-query query keys;
  - Redux action types and `createSlice` reducers;
  - redux-saga `take*`.

  These edges are `ref`, `low`, with resolver `shared-state`. A key read in more
  than five functions links nothing.
- **Externals attribution for TypeScript and C#:**
  - TypeScript: `this.<field>` calls are typed. See *Changed*.
  - C#: project `global using`s apply to every file below the declaring file.
    `Microsoft.*` namespaces outside the standard-library list are packages (EF
    Core, ASP.NET Core). A typed receiver is attributed (low) when the file's
    namespace imports come from a single third-party library. `string.X` and
    other keyword types are `System`.

### Changed

- **TypeScript `this.<field>.m()` is typed by the field.** The type comes from
  typed fields, constructor parameter properties, `new T()` initializers and
  Angular `inject(T)`. `Partial<T>`, `Readonly<T>`, `Pick<T,…>` and similar are
  read as `T`. Calls that used to fan out by name now bind the declared type's
  method, or are refused when that type is external. There is one exception: a
  class whose base chain leaves the tree and that declares no `m` keeps the
  untyped reading.
- **`aspnet-mvc` (C#): every public instance method of a matched controller is
  an entry,** except `[NonAction]` methods and `Dispose`. This follows
  convention routing and also applies to ASP.NET Core controllers.
- The `aws-lambda` rule gap texts (Python, JS, TS, C#, F#) no longer say
  deployment templates are unread. The `react-function-components` gap text no
  longer says JSX is unread.
- New `FileFacts::view_refs`, a side channel that no call resolver reads. It
  holds framework hand-offs such as view names, throws, DI registrations and
  routes, and appears in serialized facts.

### Known gaps

- **Regression, TypeScript module augmentation:** consider a `this.<field>`
  typed with an external `T` that the tree augments (`declare module 'x' {
  interface T { m() } }`). The call no longer reaches the in-tree augmentation's
  declaration of `m`. Only declarations are lost there; the implementation is a
  macro closure.
- With more `high` TS edges, the facade/delegatee narrowing removes some edges.
  For example, in typeorm `dataSource.manager.save(x)` keeps `Repository.save`
  and drops `EntityManager.save`.
- C#: EF fluent chains (`b.Property(…).HasMaxLength(…)`) and untyped lambda
  parameters stay `unattributed`. The resolver applies `global using`s run-wide,
  while the externals pass applies them per project directory.
- Java: CDI `@Observes`/`@ObservesAsync` observer methods are not entered,
  because parameter annotations are not captured. A `protected` field a subclass
  inherits is not typed there. After `@Delegate` expansion added same-named
  members, such calls are refused as `fanout-cap-exceeded` (seen on
  app-marquez-dropwizard).
- HEEx `~H` sigils in `.ex` files are not read; only `.heex` files are.
- Not read:
  - Lambda handlers named only in the console or in
    `aws-lambda-tools-defaults.json`.
  - Jinja: render-context names, context processors, Python-registered globals
    and filters, and Django `{% load %}`/`{% url %}`.
  - InversifyJS: `toSelf`, `toDynamicValue`, named and tagged bindings,
    `@multiInject`.
  - .NET DI: factory and instance registrations, open generics, assembly
    scanning.
  - Spring XML: `<context:component-scan>`, `parent=` beans, `autowire`.
  - JSP: tag-library descriptors inside jars.
  - LWC: wires fed by Lightning UI API adapters.
  - AngularJS: controller methods defined outside the controller body.

### Compatibility

A minor release under the project's versioning policy: two new languages and
several new parsing mechanisms (template rewrites, deployment and XML
configuration reads). **The default graph changes:**

- **New file types are read** and add callables and edges wherever they appear:
  `.jsp`/`.jspf`/`.jspx`/`.tag`/`.tagx`, `.cshtml`, `.haml`, `.erb`/`.rhtml`,
  `.eex`/`.heex`/`.leex`, `.sql`/`.db2`/`.sqlsp`, `.cls`/`.trigger`,
  `.sqc`/`.pgc`/`.sqC`/`.sqx`, and `.html`/`.htm`/`.xml`/`.txt` under a
  `templates/` directory when the run holds Python and the file has a Jinja tag.
  SSM documents and Aura/LWC bundles are read too. In the release comparison,
  `sql-tsqlt` went from 139 → 1,629 nodes and 78 → 3,209 edges.
- **New `dispatch` edge label** in mermaid, dot, GraphML and JSON
  (`Via::Dispatch`). Consumers that switch on the edge kind must handle it.
- **TypeScript edges change** with `this.<field>` typing. In the release
  comparison, `ts-typeorm` went from 56,674 → 51,427 edges with nodes unchanged
  (11,179). `ts-zod` went from 3,844 → 3,850 nodes, 14,555 → 14,582 edges and
  1,900 → 1,910 entries.
- New entries come from the rules and readers above. ASP.NET controllers gain an
  entry for every public action.
- Synthetic `derive:` nodes appear for generated members. A modifier-less Groovy
  field read now binds its generated getter.
- `--write-roots` baselines and dead-code reports will differ wherever
  initializer blocks, templates, generated members or new rules apply.

Whole-corpus totals against 0.14.1 (491 repositories,
`scripts/compare-release.py`): callables 5,088,481 → 5,410,205 (+6.3%), edges
12,405,020 → 12,813,835 (+3.3%), cross-file edges +4.3%, unresolved sites
11,879,812 → 11,404,876 (−4.0%), entries 893,699 → 900,965 (+0.8%), dead
findings 1,875,880 → 1,850,707. The graph changed in 384 repositories; edges
fell in 22, led by TypeScript repositories where `this.<field>` typing replaced
by-name fan-out (`ts-typeorm` −5,247, `app-refly-langchain` −2,588,
`app-homeassistant-lit` −975). Every dropped edge was checked during
development, per work item, against corpus repositories of the touched language
families.

### Performance

Paired corpus comparison against v0.14.1 (`scripts/compare-release.py`, `--jobs
1`, 491 repositories, none timed out). Machine load was not recorded for the
window; the host was running other niced jobs on separate cores, and both
binaries ran paired per repository under the same conditions.

| | 0.14.1 | 0.15.0 | Δ |
| --- | --- | --- | --- |
| Total wall, 491 repos | 475.7 s | 510.0 s | **+7.2%** |
| Median per-repo delta | | | +5.0% (p25 +0.6%, p75 +9.5%) |
| Repos faster | | | 112 of 491 |
| Repos whose graph did not change (107) | | | median +1.6% |

**This is mostly the cost of new default work, not overhead:** the graph changed
in 384 of 491 repositories and the corpus has 6.3% more callables. Five
repositories are outside the max(10%, 1 s) runway, and each is explained by
content 0.15.0 reads that 0.14.1 did not:

| Repository | ms (0.14.1 → 0.15.0) | Cause |
| --- | --- | --- |
| app-ruoyivuepro-flowable | 3,183 → 7,710 | 77,923 Lombok-generated members (+77% Java callables; extract time +76%) and 61 `.sql` files |
| app-dascommitments-nservicebus | 655 → 2,248 | one 10.7 MB data-backfill `.sql` script, parsed in ~1 s (procedural SQL is new) |
| app-npsp-apex | 1,526 → 2,771 | 1,070 Apex files (new language) |
| scala-spark | 10,651 → 11,971 | 20,002 case-class members, 549 `.sql` files |
| groovy-gradle | 9,248 → 10,410 | 17,786 Groovy property accessors, 3,769 Kotlin data-class members |

Time grows with the added nodes in each; no repository showed a slowdown without
new graph content. Repositories whose graph is unchanged move +1.6% at the
median, within noise on a shared box.

`--skip-minified` (opt-in, unchanged), new build against its own default: 88 of
491 repositories affected; callables 5,410,205 → 5,153,911 (−4.7%), edges
12,813,835 → 12,276,865 (−4.2%).

Test suite: the `cargo test --workspace` test binaries run in 22.8 s summed
(compile excluded).

### Not verified

- **No fuzzing or sanitizer run** of the new vendored `sqlproc` parser or of the
  `tree-sitter-sfapex` grammar.
- The `.cls` extension is shared with LaTeX; telling them apart relies on
  content detection, which has not been measured over a LaTeX corpus.
- A single very large `.sql` data script is parsed in full (about 1 s per 10
  MB); there is no size cap specific to SQL.

## [0.14.1] - 2026-12-01

A Groovy parsing release. The vendored Groovy grammar moves to upstream
`dekobon/tree-sitter-groovy` release v0.7.0 plus the head of upstream
PR #132 (open upstream). **No other language's parser, plugin or resolver
changes.** The Groovy graph changes in two corpus repositories (see
*Compatibility*).

### Fixed

> **These defects shipped in 0.14.0 and earlier releases.** Each affected
> Groovy files. Some put the file into `parse_status: error`. Others
> produced a wrong tree with no `ERROR` node, so nothing in the audit
> showed the problem. If you analyze Groovy or Gradle code, re-run it.
>
> - **A call with explicit type arguments broke the parse and created
>   callables that do not exist.** Examples: `this.<String>id("a")`,
>   `T.<String>make()`, `Collections.<String>emptyList()`. Error recovery
>   read each such statement as a bodiless method declaration, created a
>   bogus callable tagged `abstract` (`U.id`, `U.emptyList`), and recorded
>   no call. The call now parses and is recorded under its bare name. The
>   form is also accepted in a parenthesis-free call's receiver.
> - **A script field with a modifier other than `final` failed to parse.**
>   Examples: `@Field static String FOO`, `@Field private static final int
>   Z = 4`, `static def x = 1`. It is now a `field_declaration`.
>   `final String s = 'a'` alone is still a local.
> - **A method with no `def`, no return type and no body ended in an
>   `ERROR` that ran into the next member.** Examples: `protected abstract
>   search()`, an interface's `@Option flag4()`. It is now a
>   `method_declaration` in class and record bodies. In an `enum` body
>   `@A f()` can also be a constant, so that case is unchanged.
> - **`def` followed by a return type was misread** (`def static String
>   m()`, `def final String toString()`, `def @A <T> T first(xs)`). These
>   methods now parse as such, so calls cgg used to guess by name bind
>   through a type or within the same file.
> - **A name alone on its line took the literal on the next line as its
>   argument.** `foo`, then `1` on the next line, parsed as `foo(1)`. They
>   are now two statements, as Groovy reads them (upstream PR #129).

Other trees the new grammar corrects:

| Form | Before | Now |
| --- | --- | --- |
| Type annotations on a supertype (`extends @Marked Object`, `implements @A I`) | parse error | annotation on the supertype |
| Modifiers and annotations after `def`/`var` (`def @A x = 1`, `def f(def @A x)`, `for (def @A x in xs)`, `def static (a, b) = l`) | parse error or a different tree | declaration with its modifiers |
| A string or number key in a parenthesis-free call (`foo 1: 'a'`) | number key not accepted | named argument |
| An assignment whose value is a parenthesis-free call, inside a list or argument (`[x = foo 'a': 1]`) | map entry keyed by `x = foo 'a'` | assignment; `foo` gets `'a': 1`, as Groovy does |
| A `/` after the `)` of a condition or parameter list, or after a block's `}` | could open a slashy string | division |
| `try (def final r = open())`, `catch (def final e)` | parse error | resource or catch parameter |
| A reparse after editing near `_def_modifier`/`_var_modifier` (upstream #128) | could differ from a parse from scratch | identical |

cgg never reparses incrementally, so the last row did not affect cgg
output; it is listed because the vendored grammar is the one upstream
PR #132 proposes.

### Changed

- **Vendored Groovy grammar source.** The grammar now comes from branch
  `fix/script-field-modifiers` of the `NeuralNotwerk/tree-sitter-groovy`
  fork, commit `50bfd10`: upstream v0.7.0 (`fc6c8f5`) plus the two commits
  of upstream PR #132. 0.14.0 vendored `59095a0` (`cgg/vendor-0.14.0`).
  The `tree_sitter_groovy_dekobon*` symbol rename is applied as before;
  `vendor/groovy/PROVENANCE.md` records the source, the per-change commits
  and the refresh steps.
- **Why not v0.7.0 as released.** Its error recovery on a script-level
  `@Field static …` is much worse than the grammar 0.14.0 vendored:
  unresolved call sites in one corpus Hubitat app went from 1,200 to
  2,309. PR #132 fixes that construct.
- `dev_docs/languages/groovy.md` no longer lists explicit type arguments
  as a parse failure or known gap.

### Compatibility

A patch release under the project's versioning policy: a bugfix to an
existing parser. **The default graph changes for Groovy only.**

- Over 23,237 real Groovy files (the cgg corpus plus apache/groovy,
  grails-core and spock):
  - against v0.7.0, 122 more files parse without an `ERROR` and none
    newly errors; `ERROR` bytes fall from 54,640 to 24,208 and `MISSING`
    nodes from 426 to 404;
  - against the grammar 0.14.0 vendored, 238 more files parse without an
    `ERROR`; 29 trees without an `ERROR` change, 26 by upstream PR #128
    and 3 by upstream PR #129.
- Over the 486-repository release comparison, the graph changes in two
  repositories, both Groovy:
  - `groovy-gradle`: 142,406 → 142,408 callables, 385,821 → 385,807 edges
    (45 out, 31 in), unresolved sites 339,302 → 339,268. Typed or
    same-file bindings replace by-name guesses, through `def Type m()`
    methods and `Type.<T>m()` calls.
  - `app-saplib-jenkins`: 8,978 → 8,982 callables, 28,420 → 28,425 edges
    (5 in), unresolved sites 6,528 → 6,526.
- Dead-code findings move with the callables: `groovy-gradle` 40,205 →
  40,203, `app-saplib-jenkins` 1,173 → 1,177. Groovy files that used to
  contain the bogus `abstract` callables described above lose them, so
  `--write-roots` baselines and dead-code reports that listed them will
  differ.
- The code diff touches only `crates/cgg-lang/vendor/groovy/`, version
  numbers and the regenerated `crates/cgg-node/index.js`.

### Performance

Paired comparison (`scripts/compare-release.py`, `--jobs 1`) against
0.14.0 over all 486 corpus repositories (total budget 7,200 s; all 486
measured): total wall 467.3 s → 469.2 s (+0.4%), median per-repo delta
+0.1%, 238 of 486 faster. No repository is outside the max(10%, 1 s)
runway. The Groovy repositories: groovy-gradle 9,082 → 9,182 ms (+1.1%),
app-openboxes-grails 1,088 → 1,085 ms, app-libchecker-gradle 486 →
490 ms, app-streama-grails 415 → 436 ms, app-saplib-jenkins 680 →
675 ms, app-inovelli-hubitat 145 → 136 ms.

### Not verified

- **Upstream PR #132 is still open.** cgg vendors a branch head, not an
  upstream release. If upstream changes the PR before merging it, a later
  cgg will re-vendor or move to the published crate.
- **Upstream issue #133 is not fixed.** After `var x = 1`, typing `{ }` or
  `<` at the start of the next line can produce a reparse that differs
  from a parse from scratch. cgg never reparses incrementally, so it is
  not affected.
- **No fuzzing or sanitizer run of the new `parser.c`/`scanner.c`** is
  recorded for this release.

## [0.14.0] - 2026-11-25

A framework-coverage release: every P1 item of the 2026-11-25 framework
audit and AI agent/tool-calling study. It adds a new entry kind,
**`tool`**, for callables an LLM host invokes with model-chosen arguments
(agent, MCP and tool-calling SDKs for Python, JS/TS, the JVM, .NET, Go,
Rust, Ruby, PHP and Swift), about 345 new rule
rows (653 rule ids in 38 languages), new rule syntax, and new file types
(Bash `.bats`/`PKGBUILD`, R `.qmd`/`.Rmd` chunks, Fortran `.f77`/`.ftn`).
Framework evidence is now **per file**, which removes many false entries.
**The default graph changes** in most languages (see *Compatibility*),
and some existing entry qnames and kinds change (marked in bold below).

### Added

- **New entry kind `tool`** for a callable an LLM host invokes with
  arguments the model chose (agent and MCP tools, resources, prompts).
  It counts as untrusted input; `--filter '<framework-entry>::tool::'`
  lists every tool, and the coverage table adds a prompt-injection caveat
  when tools are found. A tool entry is named by the tool: its
  `name`/`id`/`uri` argument, else a name-shaped first string, else the
  function's (or, for a base-type tool, the type's) name.
- Agent and tool-calling SDKs (37 `tool` rule ids, plus their lifecycle
  hook rows):
  - Python: MCP Python SDK/FastMCP (`mcp-python`), DSPy (`dspy`,
    `dspy-tools`), LangChain (`langchain-python`,
    `langchain-python-middleware`), LangGraph (`langgraph-python`,
    `langgraph-python-tools`), LlamaIndex (`llamaindex-workflows`,
    `llamaindex-tools`), CrewAI (`crewai-tools`, `crewai-project`,
    `crewai-flow`), Strands (`strands-python`, `strands-python-hooks`),
    Pydantic AI (`pydantic-ai`, `pydantic-ai-hooks`), OpenAI Agents SDK
    (`openai-agents-python`, `openai-agents-python-hooks`), Claude Agent
    SDK (`claude-agent-sdk-python`, `claude-agent-sdk-python-hooks`),
    Bedrock AgentCore runtime (`bedrock-agentcore-python`, network) and
    the A2A SDK (`a2a-python`, network).
  - JavaScript/TypeScript and Swift: MCP TypeScript SDK (`mcp-sdk`,
    `mcp-handler`), Cloudflare Agents (`cloudflare-agents`,
    `cloudflare-agents-lifecycle`) and Workers RPC
    (`cloudflare-workers-rpc`, every public method of a `WorkerEntrypoint`,
    `DurableObject` or `WorkflowEntrypoint`), Vercel AI SDK (`vercel-ai`,
    `vercel-ai-hooks`), Mastra (`mastra`, `mastra-workflows`,
    `mastra-agent`), LangChain.js (`langchain-js`,
    `langchain-js-callbacks`), OpenAI Agents JS (`openai-agents`,
    `openai-agents-handoffs`, `openai-agents-hooks`), Claude Agent SDK
    (`claude-agent-sdk`), VS Code extensions and language-model tools
    (`vscode-extension`, `vscode-lm-tools`), Apple Foundation Models
    (`foundation-models`, Swift).
  - JVM: Spring AI (`spring-ai`, `spring-ai-hooks`), LangChain4j and
    Quarkus LangChain4j (`langchain4j`, `langchain4j-agentic`,
    `langchain4j-hooks`; Java, Kotlin, Scala), Koog (`koog`, Kotlin).
  - .NET: MCP C# SDK (`mcp-csharp-sdk`, also F#), Semantic Kernel
    (`semantic-kernel`, `semantic-kernel-hooks`), Microsoft.Extensions.AI
    (`microsoft-extensions-ai`), Microsoft Agent Framework
    (`microsoft-agent-framework`, `microsoft-agent-framework-workflows`).
  - Go: official MCP Go SDK (`mcp-go-sdk`, `mcp-go-sdk-middleware`),
    mark3labs mcp-go (`mcp-go`, `mcp-go-hooks`), Eino (`eino`,
    `eino-graph`, `eino-hooks`).
  - Rust: Rig (`rig`, `rig-hooks`); hand-written rmcp
    `impl ServerHandler`/`ClientHandler` (request methods as `rmcp` tool
    entries, the rest as `rmcp-handlers` lifecycle roots).
  - Ruby and PHP: RubyLLM (`ruby-llm`), MCP Ruby SDK (`mcp-ruby`),
    Laravel MCP (`laravel-mcp`), Laravel AI SDK (`laravel-ai`,
    `laravel-ai-agent`), Symfony AI (`symfony-ai`), MCP PHP SDK
    (`mcp-php`), Prism (`prism-php`).
- Application framework rules:
  - Python: Blender add-ons (`blender-addon`, `blender-addon-register`),
    Qt for Python (`qt`), Textual (`textual`), Home Assistant
    (`home-assistant`, `home-assistant-entity`), Django signal receivers
    and template tags (`django-hooks`), forms and app configs
    (`django-lifecycle`), DRF serializers (`drf-serializers`), Odoo
    (`odoo`, `odoo-model`), behave and pytest-bdd steps, cocotb, Temporal
    (`temporal-python`), gRPC servicers (`grpc-python`), Graphene,
    Strawberry, discord.py/nextcord/disnake (`discord-py`,
    `discord-py-extension`), Slack Bolt, Django Ninja.
  - JavaScript/TypeScript: oclif, Elysia, tsoa, routing-controllers,
    inversify-express-utils, Ts.ED, Midway, TypeGraphQL,
    sequelize-typescript hooks, TypeORM listeners and subscribers,
    Phaser, Obsidian, Lit.
  - Swift: swift-argument-parser, Fluent, Vapor commands and queues,
    WidgetKit, App Intents, app extensions, AppKit, Core Data.
    Objective-C: React Native native modules (`react-native`), AppKit,
    Core Data. Dart: Equatable, GetX, Riverpod, dart_frog (one entry per
    route file, named by its path under `routes/`), package:args.
  - Java/Kotlin: Bukkit/Spigot/Paper, SpongePowered Mixin, NeoForge/Forge
    events, libGDX, JDA, Netty, Quartz, BPMN delegates, RocketMQ,
    XXL-JOB, Spring WebSocket, Netflix DGS, Temporal, IntelliJ Platform,
    AndroidX Paging, Room, kotlinx.serialization, Kotlin/JS `@JsExport`,
    fault-tolerance fallbacks (Resilience4j, Hystrix, MicroProfile,
    Sentinel, Spring Retry `recover=`). gRPC Kotlin (`grpc-kotlin`).
    Scala: `@main`, ZIO Test, Slick, Flink, Scala.js exports. Groovy:
    Grails Quartz, Hubitat/SmartThings. Clojure: re-frame, ClojureScript
    `^:export`, shadow-cljs hooks.
  - C#/F#: Harmony, Reqnroll/SpecFlow, McMaster CommandLineUtils,
    Spectre.Console.Cli, Roslyn (C#), FluentValidation, FluentMigrator,
    Rebus, NServiceBus, DotNetCore.CAP, FastEndpoints, ABP, Akka.NET; F#
    rows for `orleans`, `aws-lambda` and `grpc-dotnet`.
  - Go: terraform-plugin-framework, controller-runtime, Prometheus
    collectors, GORM, ent, testify suites, Bubble Tea, Watermill, NATS,
    Sarama, discordgo, httprouter, go-restful.
  - Rust: godot-rust (`gdext`), Bevy, Leptos/Dioxus/Yew/Sycamore
    components (`rust-ui-components`), `#[server]` functions, Kani,
    eframe, zbus, serenity, poise, teloxide, hyper `service_fn`.
  - C/C++: Qt Widgets, QtTest, Boost.Test, ROS 2, BehaviorTree.CPP, JUCE,
    gRPC C++, Arduino/PlatformIO, GLib/GTK signals, Zephyr and ztest,
    Redis modules, SQLite extensions, ESP-IDF, FreeRTOS, CMSIS vector
    handlers (also assembly), STM32 HAL callbacks; `Reset_Handler` is a
    program entry in C, C++ and assembly.
  - Ruby: ActiveRecord migrations, Pundit/Action Policy, graphql-ruby,
    Thor, ActiveModel validators, ViewComponent/Phlex,
    active_model_serializers. PHP: Livewire, Filament, Nextcloud apps,
    Hyperf, Pest, Doctrine lifecycle callbacks, API Platform. Perl: Moose
    `BUILD`/`DEMOLISH`, irssi, Minion; Perl's own `DESTROY`, `AUTOLOAD`,
    `import`, `CLONE` and tie methods are lifecycle roots. Lua: Neovim
    plugins, Luanti, APISIX plugins, busted, LÖVE. Bash: shUnit2, bats,
    makepkg, mkinitcpio. PowerShell: Chocolatey AU. R: `targets`
    (disclosed). Julia: Genie, Oxygen, HTTP.jl route handlers, Franklin;
    methods extending an imported module's generic are roots.
  - Elixir: Oban, Ecto migrations and types, Broadway, GenStage; `plug`
    roots `handle_errors`. Erlang: rebar3 providers. Haskell:
    QuickCheck, Hedgehog, IHP. OCaml: MirageOS; Jane Street `Command`
    (disclosed only). Solidity: Chainlink. Zig: httpz and websocket.zig
    hooks. CMake: CPM, vendored `CodeCoverage.cmake`, package config
    helpers. Nix: flake-parts, NixOS VM tests. Fortran: Abaqus, ANSYS
    and LS-DYNA user subroutines, ESMF/NUOPC. VHDL: VUnit. Lean: `@[export]`/
    `@[extern]` (`lean-ffi`) and compiler attributes (`lean-attributes`).
- New file types: Bash `.bats` (and the `bats` shebang) and `PKGBUILD`;
  R `.qmd` (Quarto) and the R chunks of `.Rmd`; Fortran `.f77` and
  `.ftn`.
- Rule syntax (built-in and `[[framework]]`):
  - infix name patterns `prefix*suffix` (`sqlite3_*_init`, `get*R`);
  - name patterns in `base_types` (`*Servicer`, `*ImplBase`, `I*`,
    `*::Service`) and the nested form `$.$Base` (`Greeter.GreeterBase`);
  - a registrar slot: `registrars = ["create_react_agent:tools"]` takes
    only what is passed as `tools=` (Python, JS/TS, Swift and C# record
    slots; Kotlin and Dart record them but do not capture registrar
    arguments yet);
  - `methods = ["<init>"]` roots the matched class's constructor;
  - a `methods` entry written `owner.name` matches by owner
    (`love.update`);
  - a `detect` entry holding `*` is an import-name pattern (`*Grpc`).
- A proto `rpc` and an OpenAPI operation are dead-code roots
  (`descriptor:operation`); connexion's `operationId` links to the Python
  function it names.
- Elixir `child_spec/1` is a builtin dead-code root.

### Changed

- Groovy: the vendored grammar is refreshed to upstream
  `dekobon/tree-sitter-groovy` main (`724a7a6`, which includes upstream
  #122) plus the revised heads of upstream PRs #115, #116, #117, #120 and
  #121. Review fixes correct trees that were wrong without an `ERROR`:
  `y = c ? x = foo 'a' : 'b'` is a ternary again, not a string key;
  `enum F { A, private @Foo F() {} }` declares a constructor; a `/`
  reached during error recovery no longer opens a slashy string that
  swallows the following lines. Across 21,667 real Groovy files, 147 more
  parse without an `ERROR` than on upstream main and none newly errors;
  the call graph of every corpus repository with Groovy or Gradle files
  is unchanged.
- **rmcp entries change kind and qname**:
  `<framework-entry>::network::rmcp::tool("<description>")` is now
  `<framework-entry>::tool::rmcp::<tool name>`; its `#[tool_handler]`
  container entries are `tool` kind too.
- **Framework evidence is per file.** Python/JS/TS decorators and, in
  Python, JS/TS, Java, Kotlin, Go, Rust and Swift, bare registrar calls
  and base types match a framework only in a file that imports it, writes
  it qualified, or imports the name from a project module that does;
  implicitly imported names (`java.lang`, Kotlin default imports, Rust
  prelude, Swift standard library, Go `error`, Python builtins, JS
  globals) need no import. This removes false entries: `mock.patch` read
  as FastAPI `PATCH` routes, Slack Bolt `@app.options`, axum routes
  claimed by salvo, Ember/Playwright `use(`/`on(` calls read as Express,
  bullmq `Worker` read as worker_threads, photoprism `Schedule()` read as
  robfig-cron, and others.
- A Python import of a module the tree declares detects no framework (a
  project's own `agents/` package is not the OpenAI Agents SDK); a
  framework's own repository still detects itself. **Powertools for AWS
  Lambda's own repository no longer detects `aws-lambda`** (its examples'
  `lambda_handler`s lose their entries).
- A class whose base is written namespace-qualified (`< RubyLLM::Tool`,
  `extends \Foo\Bar`) is detection evidence by itself.
- **JS/TS: an object method written in shorthand inside a registrar call
  (`tool({ async execute() {} })`) is now named `handler_at_<line>`**,
  like the arrow form, instead of its key.
- **Nix: a lambda nested in an attribute set is named by its attribute
  path** (`nodes.machine`).
- **C/C++ function-defining macros name the function they define**
  (`PHP_METHOD(C, m)` → `C::m`, `BPF_KPROBE(name, …)` → `name`,
  `ZTEST(s, t)` → `s::t`, Criterion `Test` and Unity `TEST` likewise,
  `TEST_CASE("…")` → `TEST_CASE_at_<line>`); **C++ `Class::MACRO`
  callables from class-body macros (`Q_OBJECT`, `GENERATED_BODY()`)
  disappear**.
- **Assembly local labels (`1:`, `.L*`) and data labels are no longer
  callables**; `.globl`/`.weak`/`global`/`PUBLIC` set visibility.
- **OpenAPI: a bare `operationId` under `x-openapi-router-controller` is
  named `<controller>.<operationId>`.**
- Elixir: `use Mod, opts`/`import Mod, only: …` record `Mod`; **`@behaviour
  Mod` is an import (it was a call named `behaviour`)**; the `otp`,
  `otp-application`, `mix-task`, `oban`, `ecto-migration`, `ecto-type`,
  `broadway` and `genstage` rules match only modules that `use` the
  contract or declare its `@behaviour` (Plausible: 21 `mix-task` nodes →
  13 real tasks).
- Rules that now enumerate (were detect-only): `grpc-java`, `grpc-dotnet`,
  `flink` (Java), `vapor`, `yesod`, `kong`, `genie`. `genie` no longer
  detects Oxygen (own `oxygen` row).
- Go framework rules compare method names with their case (also user Go
  rules): a lowercase `serveHTTP`, `init` or `read` is no longer an entry.
- gRPC descriptor linking: only an implementation whose class or declared
  base names the service links; generated files, client/stub/mock/
  `Unimplemented*` classes and message types are never targets (memos:
  584 descriptor edges → 73).
- Solidity: contract bases are recorded and Solidity joins inheritance
  dispatch, so a base's call to a `virtual` function reaches in-tree
  overrides.
- A rule detected by the names it defines detects on its exact names even
  when it also carries patterns.
- C-family registrar capture reads `&f`, casts and ALL-CAPS cast macros
  (`G_CALLBACK(f)`); the Fortran, Lua and Julia plugins capture registrar
  arguments; PHP `new C()` and `[new C(), 'm']` handed to a registrar
  name `C::__invoke` and `C::m`.
- A base-type chain through a class with no methods of its own now
  reaches the framework base: class records seed the index (Ruby, PHP,
  Python, …). A namespace-qualified base no longer walks into an
  unrelated in-tree class of the same last name; a bare Ruby base
  resolves through the enclosing modules. PHP bases are read through the
  file's `use` imports and namespace.
- PHP: a class-level attribute applies to the method it names
  (`method:`) or to `__invoke`.
- Rust function values in tuples, arrays, struct fields, initialisers,
  `return`, `vec![…]` and method receivers are value references; values
  inside a registrar call reach registrar rules.
- C#: a field's declared type types calls through the field
  (`_repo.Find()`), so interface members called only through injected
  fields are no longer reported dead (Ombi −244, NexusForever −389,
  Reaparr −280 findings).

### Fixed

- An attribute over 512 bytes was dropped whole (`@Tool(description =
  "…")` entered nothing); its text is now cut short.
- `@patch`/`@mock.patch`/`@patch.object` from `unittest.mock`/`mock` are
  never HTTP PATCH routes (dispatch 318 → 294, tracecat 898 → 888 fastapi
  entries).
- A registration with five or six arguments (MCP `server.tool(name,
  description, schema, annotations, handler)`) hands off its inline
  handler; a registrar called through a file-level alias (`const f =
  useCopilotAction as any`) is recognised; a user registrar written with
  its receiver (`server.tool`) captures.
- JS/TS options-object handlers (method shorthand, `execute: wrap(…)`,
  nested objects and arrays, shorthand properties) are handlers of the
  registration call.
- An inline handler no rule claims no longer leaves its callees dead: the
  enclosing function, or the top level, reaches it, and calls in it see
  the enclosing function's parameter and local types (JS/TS, Go, Ruby,
  Swift, Clojure, Elixir, Perl).
- Lost base types: TypeScript bases with object or function type
  arguments, C# bases after a primary constructor, Dart `with`-only,
  `mixin … on` and multi-line `with` clauses, F# generic `inherit` and
  `interface I with`, JS/TS bases imported by default or renamed, and C++
  `class X_API Name : Base`.
- C/C++: `T* CALLCONV name()` is extracted; the member after a `;`-less
  `Q_OBJECT`/`GENERATED_BODY()` is not lost; `UFUNCTION`/`UPROPERTY`/
  `Q_INVOKABLE` are attributes.
- Objective-C: React Native's `RCT_EXPORT_METHOD` (and kin) define
  methods.
- Fixed-form Fortran column-1 comments no longer hide every routine.
- Lean attributes could never match a rule.
- Assembly branches (RISC-V `j`/`tail`/`b*`, ARM `cbz`/`tbz`/`b.<cond>`,
  x86 `jcc`) reach their target; addresses and table entries keep
  targets live.
- Rust destructured struct-pattern fields are locals.
- Dart: a call in an arrow closure (`onPressed: () => _save()`) is a call.
- JS/TS dead code: a function imported from a project module and named
  at module top level is credited.
- C#: a method group passed through a field, parameter or local
  (`AIFunctionFactory.Create(_svc.GetTime)`) is a reference to that
  method; a property read through an untyped variable is not bound by
  name.
- Erlang: `fun ?MODULE:f/N`, `{?MODULE, f, Args}` and `{?MODULE, f}`
  credit the handler; `{M, F, Args}` names `F` at any arity; `{M, F}` as
  a map value is a value.
- Julia: `M.f(x) = …` is a definition; functions passed as values are
  reference sites.
- Perl: an inline sub registered under a bareword (`add_task(resize =>
  sub {…})`) is an entry; `$app->plugin(Minion => …)` is an import.
- PHP: attributes written qualified (`#[ORM\PrePersist]`) match by their
  last segment.
- Path conventions match at every position (`lua/` in
  `x/lua/oil/init.lua`) and on segment boundaries.
- `.Rmd` files were parsed whole and failed; their R chunks are parsed.
- C++: doctest `TEST_CASE_TEMPLATE` and `TEST_CASE_FIXTURE` bodies are
  callables (`TEST_CASE_TEMPLATE_at_<line>`); a class-body macro with a
  literal argument (`JSONCPP_DEPRECATED("…")`) no longer breaks the class
  open, so the members after it keep their class.
- Per-file evidence (fixup): `implements Runnable` needs no import; a
  service importing only its generated gRPC stub (`…Grpc`, `…GrpcKt`,
  `*_pb2_grpc`, `*.grpc.pb.h`) is recognised; JPA `AttributeConverter`s
  are recognised from a `jakarta.persistence`/`javax.persistence` import.

### Known gaps (partial items)

- Kotlin and Dart do not capture registrar arguments, so registrar rows
  (slotted or not) are inert there.
- Elixir `use MyAppWeb, :live_view` does not expand `__using__`, so the
  Phoenix rows stay name-matched tree-wide.
- Cloudflare Agents `schedule(…, "method")` (a target in the second
  string), nested options-object slots (Claude Agent SDK
  `query({ options: { canUseTool, hooks } })`, a Vercel AI tool's name
  from its object key), typed literals (OpenAI Agents `const g:
  InputGuardrail = {…}`), and a renamed import used only as a module-
  level value.
- Prism and MCP PHP tool names in an earlier chained call
  (`Tool::as('weather')->…->using(fn)`) route by the function name;
  mcp-ruby methods inside `class << self`; `Create(_svc.M)` and
  `MapGrpcService<T>` mint no entry node.
- Base-type rows with no method list root private helpers too (netty,
  grpc-java/kotlin/dotnet, slick, abp-appservice, graphql-ruby, thor).
- Detect-only or partial rows: `jane-street-command`, `targets` (a
  top-level call into a sourced script does not bind), `zig-httpz`
  route nodes, Spring AI `FunctionToolCallback`, Room migrations as
  anonymous objects, Hubitat `subscribe`/`runIn` handlers, Temporal Java
  interface-only methods, Forge `addListener(this::m)`, Vapor route
  closures, React Native's Swift `RCT_EXTERN_METHOD`, Boost.Test cases
  still named after the macro, `.ino` sketches, fixed-form Fortran
  continuation lines, assembly include closures.
- A Dash app's `@app.server.route`/`errorhandler` (Flask decorators in a
  file importing only `dash`) are no longer entries; C# calls inside a
  lambda in a field initializer are not recorded (both predate per-file
  evidence and field typing, which made them visible as false `high`
  findings).

### Compatibility

Measured with `scripts/graph-ab.py` over all 485 corpus repositories
against 0.13.4; 354 change. Every bucket of lost edges was traced at
sample call sites:

- About 12,000 dropped edges are the same call site and callee with a new
  caller: inline closures are now `handler_at_<line>` callables (busted,
  pest, bats, Julia, Lua, PHP) and own their calls.
- About 15,000 are the same site and caller with a better-qualified
  callee, mostly C++ classes declared through an export macro
  (`class JSON_API Value`) that now keep their name, so `a.emit()` binds
  one typed method at `high` instead of several by-name `medium`s.
- About 15,700 are lost outright: low-confidence descriptor edges to
  generated gRPC/HTTP stubs and client SDKs (moon-kratos, memos,
  smithy), medium by-name C# fan-out that field typing now binds or
  leaves external (Files, Paket, NexusForever, Orleans, neo), Dart mixin
  delegatees behind a facade (dart-flutter, reachability kept), and false
  framework entries removed by per-file evidence (py-quart's double
  `flask` claims, mock.patch "routes").
- Dead code: 1,178 `high` findings are gone, rooted by the new rules
  (harmony 641, gdext 126, kani 110, mixin 87, eframe 52, leptos 48).
  Two new `high` findings are false and listed under *Known gaps*
  (a Dash app's `@app.server.errorhandler`; a C# call inside a
  field-initializer lambda).
- Renamed or re-kinded entries and callables: rmcp tools, JS/TS shorthand
  handlers, Nix attribute-path lambdas, C/C++ macro-defined functions,
  assembly labels, OpenAPI controller operations and Elixir
  contract-scoped rules (each in bold above). `--write-roots` baselines
  keyed on the old qnames need regenerating for those.

### Performance

Paired comparison (`scripts/compare-release.py`, `--jobs 1`) against
0.13.4 over all 486 corpus repositories (total budget raised to 7,200 s
from the default 3,600 s: at 486 repos the default left 44 unmeasured;
machine load average 15–24 from other work, so single draws are noisy):
total wall 455.0 s → 479.2 s (+5.3%), median per-repo delta +4.7%, 102
of 486 faster. The cost is the new framework rows and per-file evidence
checks.

Three regressions the new base-type and registrar matching caused were
found by this comparison and fixed before release, each with output
byte-identical to the unfixed build (timing fields aside):

- app-saleor-celery 11 s → 31 s: 1,406 Django
  `class Migration(migrations.Migration)` classes made each base-chain
  walk expand every other one. A base name is now expanded once per walk.
- app-pygpt-llamaindex +35%: the owner near-miss lookup scanned the whole
  owner/method table per call; it is indexed by method now.
- smithy-protocol-tests 4.3 s → 12.3 s: every member of a class repeated
  its class's walk once per rule, and bases differing only in generic
  arguments (`AbstractTraitBuilder<FooTrait, Builder>`) each expanded the
  same types again. The walk is cached per class and a base expanded once
  per lookup key: 4.8 s at `--jobs 1` alone.

After the fixes, one repository fell outside the max(10%, 1 s) runway in
the corpus pass, app-ocamlorg-dream (10.4 s → 13.1 s); three alternating
re-runs put it at 17.6–17.8 s (0.13.4) vs 17.2–17.8 s (0.14.0) under the
same load, so the move is noise (as it was for 0.13.2). groovy-gradle,
over the runway in the first pass, is +4% here and +7–9% re-timed.

## [0.13.4] - 2026-11-25

A bugfix and documentation release. **The default graph does not change
on any platform** except Lean 4 on Windows builds, which no longer crash
(below). Every shipped document was re-checked against the code.

### Fixed

- **Windows: Lean 4 files crashed cgg or lost tokens.** MSVC compiles
  string literals in the system code page unless told otherwise, so the
  vendored grammars' non-ASCII token names were mangled in every Windows
  build: `·` became the lone byte 0xB7 and `Node::kind()` panicked on
  any Lean file using it, while `λ`, `→` and others silently became `?`.
  The vendored grammars are now compiled with `-utf-8` on MSVC, as the
  published grammar crates already are. A new test fails on an MSVC
  build without the flag (verified on Windows 11) and passes with it.
- **A misspelled key in a `[[framework]]` rule was silently ignored.**
  `atributes = [...]` parsed, the rule matched nothing, and the run
  looked healthy. It is now an `unknown field` error naming the valid
  keys, as top-level and `[[allow]]` keys already were.
- **`--from-graph` silently ignored four options.** `--property-edges`,
  `--module-scope-calls`, a non-default `--fanout-cap` and `--allow-dir`
  change analysis, which a replay does not run; they are now refused
  with a reason, like the other analysis-time options.
- **The README's `walk` and `lang` graphs were empty.** The generator
  only recognised node ids starting with `C`, and mermaid ids have been
  `N0`, `N1`, … since 0.8.2. Its self-test now covers numbered ids.
- Help text: `--externals-format json` named the dead-code schema
  instead of `cgg.externals.v1`; `--dynamic-dispatch` described Python
  overrides only (it covers 12 languages plus Go interfaces and Clojure
  protocols); the `--rollup` bytes-per-token range is re-measured.
- Package descriptions (npm, PyPI) said 44 or 45 languages; it is 46.

### Release process

- **Windows parity gate.** `scripts/windows-parity.sh` builds one commit
  on Linux and on a Windows VM, runs both over corpus repositories that
  cover every language, and requires identical graph, audit, dead-code
  and externals documents apart from timings. `scripts/release.sh` runs
  it in every mode (`--skip-windows` opts out).

### Documentation

- README, INSTALL, the crate READMEs, the three shipped skills
  (`skills/`), the maintainer notes (`CLAUDE.md`, the push and
  docs-sync skills, `PUBLISHING.md`), all 46 per-language docs and the
  17 parity matrices and framework-rule references were re-checked
  against 0.13.3 by running cgg on its own tree and on fixtures. Stale
  claims were fixed: the CLI table gains `-v`/`-q`; replay, dead-code,
  audit-sidecar and `--jobs` behaviour are described as built; install
  instructions point at current releases; the language docs and
  matrices record what 0.11.1–0.13.3 fixed. Bugs found along the way
  that change the graph are listed in `BACKLOG.md` for a later patch.

## [0.13.3] - 2026-11-24

A Windows release (issue #14). **Nothing changes on Linux or macOS.** On
Windows, cgg now reports `/`-separated paths, so its output — and its
node ids — match the other platforms byte for byte (see
*Compatibility*). The analyzer itself is unchanged.

### Fixed

- **Windows output depended on the platform.** The walker reported native
  `\` paths, so every output format and binding on Windows carried
  different paths than Linux and macOS for the same tree — and, because
  stable ids hash the relative path, a different id for every file and
  callable. Paths are now normalized once, where the walker hands them
  out: `\` becomes `/`, and a `\\?\C:\` verbatim prefix is dropped first
  (verbatim paths are the one form that rejects `/`). `\\?\UNC\…` and
  device paths are left as they are. On Unix this is the identity — `\`
  is an ordinary file-name byte there. Checked on eight byte-identical
  corpus repositories (11 languages, 18,293 callables) analyzed on
  Windows 11 and Linux: the `-t json` documents are identical apart
  from timings, where 0.13.2 on Windows disagreed on every file path
  and on the ids of 7 of the 8.
- **The test suite now passes on Windows.** `cargo test --workspace`
  failed 7 of 1,769 tests on Windows 11 (MSVC); it now passes all 1,770.
  The issue reported two; cargo stops at the first failing test binary,
  which hid the rest. The path-separator failures (`confidence`,
  `rollup`, `skip_minified`) are fixed by the change above; `determinism`,
  `externals` and the Node suite wrote `--externals-report /dev/null`,
  which does not exist on Windows, and now discard the report into a
  tempdir (`os.devNull` in Node).

### Compatibility

- **Windows only:** paths in every output (`-t json` `files[].path`,
  mermaid/dot/graphml labels, `--locations`, the audit log, the
  externals report, and the Python, Node and C bindings) use `/`, and
  file and callable ids change to the ones Linux and macOS already
  produce for the same tree. A graph saved on Windows by an earlier
  release will not match ids from this one; re-run it. Qualified names
  and edges do not change (same eight repositories: 0 names, 0 edges),
  so `--write-roots` baselines, which key on qualified names, still
  apply.
- Linux and macOS: no change to any output.

## [0.13.2] - 2026-11-24

A resolver fix: calls through a module alias. **The default graph changes
for Rust, C++ and F#** (see *Compatibility*); every change narrows a
fan-out or raises an edge to `high`.

### Fixed

- **A call through a module alias bound unrelated same-named functions.**
  In Rust, `use llm_v2 as llm;` in a crate root, then `use crate::llm;`
  and `llm::classify(…)` in a submodule (or `crate::llm::f`,
  `super::llm::f`), bound `llm_v2::classify` *and* every other
  `classify` in the crate, all at `medium`; C++ `namespace llm =
  bot::llm_v2;` then `llm::classify(…)` did the same. Both now bind only
  the aliased module's function, at `high`. A path headed by a
  `pub use`-re-exported type (`grep_regex::RegexMatcher::new`, written
  `RegexMatcher::new` after `use grep_regex::RegexMatcher;`) also resolves
  through the re-export now, instead of fanning out to every type of that
  name. F# `module L = Llm_v2` then `L.classify x` bound nothing and now
  binds `Llm_v2.classify`. Test:
  `crates/cgg/tests/confidence.rs::a_module_alias_binds_only_the_module_it_names`.

### Compatibility

Measured with `scripts/graph-ab.py` over all 282 corpus repositories
against 0.13.1. Ten change; no dead-code finding changes in any.

| Repository | Edges | Changed confidence |
| --- | --- | --- |
| rust-ripgrep | 8,678 → 8,371 | 122 |
| rust-ntex | 19,661 → 19,598 | 273 |
| app-salvo-examples | 35,295 → 35,241 | 198 |
| app-cloudflare-workers | 3,820 → 3,810 | 1 |
| cmake-kitware | 132,064 → 132,065 | 2 |
| cpp-nlohmann-json | 14,042 → 14,044 | 0 |

app-axum-cratesio, app-clashverge-tauri, app-pydantic-core and
app-tigerbeetle-zig change only in confidence (`medium` → `high`). All
439 removed edges are fan-outs narrowed to the module or type the call
names: every one of their call sites keeps an edge to a same-named
function, almost all now `high` (`oneshot::channel()` had reached five
`channel` functions, `RegexMatcher::new` three types). 674 edges rise
from `medium` to `high`; none falls.

### Performance

`scripts/release.sh` paired comparison against 0.13.1 over all 282
corpus repositories (`--jobs 1`, machine load average 22–32 from other
work, so single draws are noisy): total wall 269.7 s → 272.0 s (+0.8%),
median per-repo delta +0.5%, 128 of 282 faster. One repository fell
outside the max(10%, 1 s) runway in that pass, app-ocamlorg-dream
(10.5 s → 12.6 s); the change does not touch OCaml, and five alternating
re-runs put it at a median 17.7 s (0.13.1) vs 17.1 s (0.13.2) under the
same load, so the move is noise. The rest of the gates (tests, clippy,
packaging, Python and Node modules, determinism) passed unchanged.

## [0.13.1] - 2026-11-24

A Groovy parsing release. **The default graph changes for Groovy** (see
*Compatibility*): the Groovy plugin parses with a new grammar. No other
language's graph changes.

### Changed

- Groovy and Gradle files are parsed with the dekobon/tree-sitter-groovy
  grammar (issue #11), vendored in `crates/cgg-lang/vendor/groovy` from a
  fork branch that carries five fixes filed upstream (dekobon issues
  #112–#114, #119 and #92; PRs #115–#117, #120, #121). It replaces the
  unmaintained `tree-sitter-groovy` 0.1 crate and the same-length source
  rewrites cgg ran in front of it (`groovy_rewrite.rs`, deleted). The
  grammar reads command expressions (`println x`, `foo 'a', b: 1`,
  `obj.m arg`, `def r = sh script: 'x'`), closures, `?.`/`*.`, method
  pointers, slashy strings, `def (a, b) = …` and string-named methods as
  nodes of their own, so the plugin and the Groovy locals walker
  (`locals::collect_groovy`) read the tree instead of recovering from
  error nodes and parameter text. Over 21,667 real Groovy files the
  grammar leaves 21,156 without an `ERROR`.
- A Groovy member call's site is its method name, so each link of a
  chain written over several lines (`rule.reset()` then `.with(a)` then
  `.with(b)`) is its own site on its own line.
- A command chain the grammar splits into statements
  (`module('a') tries('1')`, Groovy's `module('a').tries('1')`) records the
  later calls as method calls (`dot_call`), not bare ones.
- `import a.b.C as D` records the alias `D`; `import static a.b.U.*` the
  alias `*`, as Java's does.

### Compatibility

Measured with `scripts/graph-ab.py` over every corpus repository holding
a `.groovy` or `.gradle` file (19), against 0.13.0:

| Repository | Edges | Callables | Unresolved sites |
| --- | --- | --- | --- |
| groovy-gradle | 343,003 → 385,262 (−45,139 +87,398) | 139,593 → 141,940 | 231,966 → 240,445 |
| app-saplib-jenkins | 27,727 → 28,420 (−712 +1,405) | 8,828 → 8,942 | 5,635 → 6,418 |
| app-streama-grails | 6,985 → 7,036 (−57 +108) | 3,881 → 3,955 | 8,543 → 8,790 |

Eight other repositories change only in unresolved sites, from their
`.gradle` files' calls the old grammar lost; their edges are unchanged.
No high-confidence dead-code finding changes in any of the 19.

- Most removed edges are the same call with a new target name: methods
  of a class whose header the old grammar lost were named after the
  package (`org.gradle.integtests.fixtures.run`), and are now named after
  their class. Spock feature methods are the bulk of these.
- 4,323 edges bound Spock's `Mock(…)` to one unrelated test class's
  `Mock` method by name; `Mock` is now an external call, as Spock's
  `Specification` is outside the tree.
- Duck-typed calls that reach more same-named methods than
  `--fanout-cap` now that more classes are extracted
  (`module.assertPublished()`, 6 candidates) are refused instead of
  bound to the few the old grammar kept.
- `task updateDependencies() { … }` in a Gradle script is a call of
  `task`, not a function definition.
- The added edges are mostly calls the old grammar dropped: command
  expressions in Spock specifications and Gradle scripts
  (`succeeds 'checkDeps'`, `fails ':a:build'`, `run 'sync'`) and calls in
  members of the classes it lost.

### Performance

Groovy only (`--lang groovy -t json --jobs 1`), three alternating runs
each, load average 7–8: groovy-gradle 14.6 s → 11.8 s (−20%),
app-saplib-jenkins 0.75 s → 0.52 s (−30%). The rewrite pass is gone and
error recovery runs far less often.
No code outside the Groovy plugin, the Groovy locals walker and two
Groovy arms of shared helpers changed, so the other languages were not
re-timed; the corpus perf comparison was skipped for this release.

## [0.13.0] - 2026-11-23

Contributed work from TheWolfAround (PR #13 and the
`fix/module-scope-calls` fork branch), integrated with original
authorship and extended from Python to every language with the same
constructs. **The default graph changes** (see *Compatibility*): duck-typed
method calls no longer bind module-level functions in eleven languages.

### Added

- `--allow-dir <NAME>` (repeatable): remove one name from the walker's
  built-in deny list for this run (exact component match; `.git` stays
  denied), so a tree whose `vendor/`-style directory holds real, tracked
  source can be analyzed on demand. Off by default: a run without the
  flag walks exactly what cgg has always walked, byte for byte.
- `--module-scope-calls`: calls and values written outside every
  definition (script bodies, `if __name__ == "__main__"`, top-level
  initializers) get a synthetic per-file caller, `<module>:<path>`, so
  they become edges instead of `no-enclosing-callable` sites. Every
  language with top-level code; `crates/cgg/tests/module_scope.rs` has a
  row per language (or an N/A reason) and checks the flag keeps every
  default edge. The module scope is a dead-code root
  (`toplevel:module-scope`) and never a candidate. Off by default.
- `--property-edges`: an edge (`prop`) for a member read that runs a
  getter, when the receiver's type comes from a declaration — Python
  `@property`/`@cached_property`, JS/TS `get`, C# property getters,
  Kotlin `get()`, Swift computed properties, Dart `get`, Groovy
  `getX()`/`isX()` and Objective-C dot syntax. `high` only when the
  receiver's class and the getter's owner are each one class in the tree.
  `crates/cgg/tests/property_edges.rs` has a row per language. Off by
  default. Under the flag, C# accessors are named by their property
  (`A.Size.get`) and Kotlin getters and Swift computed properties become
  callables, so calls inside them move to those sources.
- Node bindings: `allowDirs`, `moduleScopeCalls`, `propertyEdges`;
  Python `.pyi` stubs for the same keywords.

### Fixed

- **Receiver calls reach methods, not module functions** (Python,
  JS/TS, Go, Rust, C++, Swift, Dart, Groovy, PHP, Lua): a duck-typed
  `x.m()` whose candidates mix methods and free functions keeps the
  methods. Not Ruby (top-level `def`s are labelled methods), Scala
  (members labelled functions), Perl, Kotlin (its own extension filter)
  or Java/C# (every candidate is a method).
- **Facade/delegatee narrowing** (same languages): when one candidate
  of a site calls another through a `high` edge, the call goes to that
  facade and the delegatee's edge for the site comes off. The calling
  function is never the facade, and only targets the site actually
  bound are considered.
- Python: member-read aliases (`f = self.loader.load; f()`), field-chain
  typing, PEP 420 namespace-package imports, and same-named classes told
  apart by the module a constructor was written through.
- Member-read aliases in JS/TS, Go, Swift and Dart (`const f = obj.load;
  f()` is `obj.load()`), matched to the binding in scope and typed like
  any receiver (Go `f := y.Load; f()` binds `A.Load` at `high`).

### Compatibility

- **The default graph changes.** Full corpus (282 repositories, 0
  excluded), 0.12.0 vs this release: 121 repositories change; 38,169
  edges dropped (38,111 `medium`), 8,391 added (312 `high`), 1,508
  changed. Drops by language: TypeScript 11,391, Python 8,986,
  JavaScript 8,251, C++ 2,928, Go 2,043, Dart 1,610, Lua 1,601, Groovy
  1,212, Swift 84, PHP 63. Most are narrowings — the site keeps another
  edge — of guessed bindings to free functions or forwarded-to
  candidates. Sites that lose every edge are mostly free functions that
  had been matched to method calls on outside objects, and minified
  bundles; 7 Gradle sites lose real targets because the Groovy plugin
  labels some class methods as functions. The dead-code report changes
  by one finding (py-dash `_get_traceback`, now `high`).
- With `--module-scope-calls --property-edges` on, the flags add only
  their own edges, except where `--property-edges` renames C# accessors
  or turns Kotlin/Swift getters into callables (713 edges move to those
  sources).

### Performance

Default path, `scripts/perf-compare.sh v0.12.0 5` (median of 5 paired
runs per repo, `--jobs 1`, all 282 corpus directories, none timed out;
host load 13–18 during the run):

| | 0.12.0 | this | delta |
| --- | --- | --- | --- |
| corpus total | 272.2 s | 278.7 s | +2.4% |
| largest absolute | zig-zig 36.5 s | 38.6 s | +5.8% (+2.1 s) |
| groovy-gradle | 9.5 s | 10.3 s | +8.6% |
| scala-spark | 11.4 s | 11.3 s | -0.7% |

Every repo is inside the default runway, max(10%, 1 s). The repos over
10% are all under 1 s of absolute change (largest: app-basedosdados-prefect
+136 ms, +16.1%); the rest of the double-digit deltas are repos under
150 ms, where a few ms of jitter reads as several percent. The cost is
the member-alias pass and the facade narrowing, which run on every
receiver-method language. `--module-scope-calls` and `--property-edges`
are off by default and were not timed here.

## [0.12.0] - 2026-11-23

A feature release: `--externals`, an inventory of everything the tree
reaches outside itself, shaped as the branches that end in those calls.
It is off by default, and the default graph and dead-code report are
byte-identical to 0.11.2 across the whole corpus.

**Not included:** open PR #13 (`--allow-dir`) and the fork branch
`TheWolfAround/cgg fix/module-scope-calls` (`--module-scope-calls`,
`--property-edges`, Python binding fixes). Both are still under review
and are left for a later release.

### Added

- **`--externals[=KINDS]`: every library the tree reaches outside itself,
  and the branches that end in calls to it.** Off by default.
  - **Graph:** the graph becomes every callable with a path to an
    external call, ending in one leaf per library symbol
    (`<external>::requests::post`). `--filter '^<external>::requests::'
    -n 0` gives every path into one library; `--rollup-by module` gives a
    module → library map.
  - **Report:** the inventory goes to a sidecar, `cgg.externals.v1`
    (`--externals-format text|json`, `--externals-report FILE`), following
    the dead-code rules. Per library it lists the import sites, symbols,
    boundary callers and example branches from an entry point.
  - **Kinds:** `third-party`, `stdlib`, `system` (syscalls, POSIX/Win32,
    OS-binding modules), `native` (FFI and dynamic loading: `DllImport`,
    `#[link]`, `foreign import`, OCaml `external`, cgo, `dlopen`,
    `ctypes`, `System.loadLibrary`) and `process` (programs the code runs:
    shell commands, `subprocess`, `exec.Command`, `Runtime.exec`,
    `system()`, backticks, `execute_process`), plus `unattributed`.
  - **Defaults:** bare `--externals` shows `third-party`, `system`,
    `native` and `process`. A kind not selected is counted as withheld;
    every call site that leaves the tree is accounted for exactly once.
  - **Evidence:** every attribution names what it rests on and its
    confidence. That is the import the call goes through, a receiver
    type, an FFI declaration, or a literal program or library name. A
    call through a value of unknown type is `unattributed`, never
    guessed. Dependency manifests are not read.
  - **All 46 languages:** each has a fixture in
    `crates/cgg/tests/externals.rs`, and a test fails if a new plugin
    lands without one. GraphQL is recorded as having no import
    mechanism. Status per language: `dev_docs/matrix/17-external-dependencies.md`.
  - **Front ends:** Python `analyze(…, externals=…)` → `Graph.externals`
    / `externals_text()`; Node `externals` → `externalsJson()` /
    `externalsText()`; C ABI `"externals"` option and the
    `externals-json` / `externals-text` render formats (no new symbol).
- `scripts/flag-cost.py`: what one flag costs. It times the same binary
  with and without the flag, paired, per language (the `REPOS` rows) and
  over the full corpus, bounded like every corpus script. It is the first
  flag A/B timer; `perf-compare.sh` compares two binaries.
- `scripts/externals-coverage.py`: `--externals` attribution coverage
  per language over the full corpus.

### Fixed

- `scripts/benchmark.sh` / `update-readme-stats.sh`: `ts-zod` and
  `openapi-spec` pointed at source directories that moved upstream
  (`packages/zod/src`, `_archive_/schemas`).
- `scripts/docs-check.py` read a flag with an optional value
  (`--externals[=<KINDS>]`) as missing from `--help`.

### Compatibility

- **The default output is unchanged.** On the full corpus (282
  repositories) the default graph and the dead-code report are identical
  to 0.11.2: `scripts/graph-ab.py` reports 0 added, 0 dropped and
  0 changed edges, and 0 changed findings. The new extraction runs only
  under `--externals`, into a side channel (`FileFacts::external_uses`)
  that no resolver reads.
- `--externals` refuses `--include-external` / `--include-stdlib` (it
  mints the same leaves, attributed) and `--from-graph` (a saved graph
  has no buckets to attribute).

### Performance

Machine: the usual 64-thread host, otherwise idle except for cgg; times
are wall clock at `--jobs 1`, same binary for both columns.

- **Default path (flag off), 0.11.2 vs 0.12.0.** Paired and
  alternating, median of 3, default `--jobs`, over twelve repositories
  that take 1–13 s, one or more per major language:

  | Repository | 0.11.2 | 0.12.0 | Δ |
  | --- | ---: | ---: | ---: |
  | app-druid-jaxrs (Java) | 6.07 s | 5.97 s | −1.7% |
  | app-metabase-compojure (Clojure) | 7.73 s | 7.80 s | +1.0% |
  | app-ocamlorg-dream (OCaml) | 13.20 s | 13.19 s | −0.1% |
  | app-rn-expensify (TypeScript) | 7.77 s | 7.61 s | −2.0% |
  | app-ghost-express (JavaScript) | 2.54 s | 2.60 s | +2.3% |
  | erlang-otp (Erlang) | 9.01 s | 8.85 s | −1.7% |
  | app-humhub-yii (PHP) | 0.94 s | 0.91 s | −2.9% |
  | app-ghostty-zig (Zig) | 5.25 s | 5.31 s | +1.2% |
  | app-gin-photoprism (Go) | 1.22 s | 1.26 s | +3.1% |
  | app-django-netbox (Python) | 3.52 s | 3.53 s | +0.1% |
  | app-rails-mastodon (Ruby) | 1.74 s | 1.82 s | +4.3% |
  | app-orleans-samples (C#) | 1.38 s | 1.40 s | +1.2% |
  | **total** | **60.4 s** | **60.2 s** | **−0.2%** |

  - The comparison is like-for-like: no new work runs by default. The
    default run executes one `Option` check per seam and an empty
    side-channel vector per file.
  - Every move is under 5% and goes both ways. The largest is +80 ms on
    a 1.7 s repository, which is noise.
  - This is a sample, not the whole corpus. `perf-compare.sh` was not run
    for this release; the A/B above proves the output is unchanged on all
    282 repositories.
- **`--externals=all`, per language** (`scripts/flag-cost.py --corpus
  repos --runs 3`, one benchmark repo per language, median of 3 paired
  runs):
  - median cost +11.5%; every language under +35%;
  - worst absolute +329 ms (php-laravel, 1,854 → 2,183 ms);
  - largest RSS increase +35 MiB (ocaml-dune).

  Every repo is inside the opt-in runway of max(20%, 5 s).
- **`--externals=all`, full corpus** (`--corpus full --runs 1`, 279 of
  282 repositories at `--jobs 1`):
  - total 716.2 s → 803.2 s (+12.1%);
  - median cost per dominant language between −2.1% (proto) and +26.5%
    (powershell, sub-second repos);
  - none outside the runway.

  Three repositories are larger than the 60 s per-repo cap at `--jobs 1`
  *without* the flag (zig-zig 116 s, scala-spark 64 s, dart-flutter
  55 s). At the default `--jobs` they cost:

  | Repository | Without | With `--externals=all` | Δ |
  | --- | ---: | ---: | ---: |
  | zig-zig | 34.4 s | 37.8 s | +9.8% |
  | scala-spark | 11.0 s | 13.4 s | +2.4 s |
  | dart-flutter | 10.1 s | 11.7 s | +1.6 s |

- **Cost by stage**, ocaml-dune, the slowest row before tuning (`--profile`):

  | Stage | ms |
  | --- | ---: |
  | extraction walk | 116 |
  | attribution | 80 |
  | branches | 35 |

  Tuning cut the walk from 283 ms and attribution from 374 ms. Changes:
  - a last-identifier reject before any string is built;
  - a source prefilter;
  - a cursor walk;
  - tree paths indexed by last segment;
  - memoized module classification.
- **Test suite:** `cargo test --workspace` takes 11.2 s with everything
  already built (load average 4.2). The pre-commit hook additionally
  builds the release binary and regenerates one more README block (the
  externals example), a run of under a second.
- **Benchmark table:** not re-measured. The default graph is
  byte-identical to 0.11.2 on the corpus, so the per-language numbers
  cannot have moved.

## [0.11.2] - 2026-10-23

A correctness release: the fixes (WS32–WS38) for the major issues a
triage of 0.11.1 found. Every change fixes a wrong or missing result in
an existing plugin or resolver step, so it ships as a patch; nothing here
is a new flag, output format, language or parser. Groovy shapes that only
a fuller grammar can parse are deferred to a minor release
([`BACKLOG.md`](BACKLOG.md), issue #11).

> **0.11.1 still reported some wrong edges as `high`.** A Haskell `do`
> bind (`x <- e`) was extracted as a definition named `x`, and calls of
> any `x` bound to it (WS32); a local named like another function's
> nested helper, or a bare call in another file, bound that helper
> (WS33); a C call inside `#ifdef A` could bind the `#else` stub (WS36);
> and a Groovy `x?.stop()` whose receiver the parse dropped bound the
> enclosing `stop` itself (WS38). A consumer filtering on `high` in 0.11.1
> and earlier kept these. Across the corpus 0.11.2 drops 14,741 `high`
> edges: 13,708 are the same call re-bound to the same file's callable
> under a corrected name (F# module paths, Clojure `letfn` callers,
> Groovy classes), 125 move to the right callable in another file, and
> 908 were wrong bindings with no replacement (727 Haskell).

Full corpus (282 repositories) against 0.11.1, default graph:

| | 0.11.1 | 0.11.2 |
| --- | ---: | ---: |
| callables | 2,936,972 | 2,930,506 |
| edges | 6,942,369 | 6,980,038 |
| cross-file edges | 4,940,921 | 4,965,235 |
| unresolved sites | 7,683,491 | 7,693,761 |
| entry nodes | 426,549 | 429,685 |
| `--dead-code` findings | 1,134,963 | 1,122,367 |

62,119 edges are removed (14,741 `high`) and 98,795 added (29,628
`high`); 5,316 more keep their call but change target set or confidence.
Callables fall because 12,850 phantom Haskell definitions go (WS32) while
Groovy (WS38) and Clojure (WS37) recover 6,384. No `high` dead-code
finding enters or leaves the report (657 before and after). The
per-workstream *Compatibility* blocks below give each change's own
numbers.

### Fixed

- **Haskell `do` binds and type-signature arrows were extracted as
  functions (WS32).** The Haskell plugin took the first variable under
  every `bind` and `function` node as a definition's name, so a `do`
  statement's `x <- e` became a callable named `x`, and a type-level
  arrow (`a -> m a`, which the grammar also calls `function`) became one
  named after its first type variable. A quarter of the corpus's Haskell
  callables were these phantoms. Calls through such a variable (a record
  field accessor of the same name, often) bound to the phantom, at
  `high` when the name was unique, and every phantom with no caller was
  reported dead. A definition's name is now read from the node's `name`
  field only: `f x = …`, `x = …` and a `let` or `where` binding define;
  a pattern bind (`x <- e`, `(a, b) <- e`, `(a, b) = …`) and a type
  never do. Its variables were already locals (`collect_haskell`).
  Under `--dead-code`, a value naming a function the file defines
  (`M.insertWith f k v m` with `let f a b = …` in a `do`) is no longer
  dropped because some other module binds the same name as data, so
  local helpers the phantoms used to hide stay credited.
- **A local named like another function's nested definition bound that
  definition (WS33).** A bare call through a non-parameter local
  (`close()` after `const { close } = props`, `f(self)` through a Zig
  capture `|f|`, `scale()` after `var scale = d3.scale.linear()`) bound a
  same-named function nested in some other function of the file, at
  `high` where the name was unique. The rule exists for a local holding
  a closure a factory returns (`teardown := setupDB(t)`, `is_valid =
  is_valid_factory(x)`, `const { a } = await make()`); it now applies
  only when the local's initializer calls the function the nested
  definition sits in, and otherwise the local shadows
  (`shadowed-by-local`). A type's members (a Kotlin primary
  constructor's span) and a `let rec f … and g …` chain's own bindings
  are unaffected, and Haskell, whose actions run without parentheses
  (`(rec, r) <- mkAppend`), keeps the old reading.
- **Another module's nested helpers were cross-file candidates
  (WS33).** A function nested in another function — a Haskell `where`
  or `let` helper, a Python nested `def`, a JavaScript inner function,
  an OCaml or F# local `let` — is visible by name only inside it, yet a
  bare call in another file could bind it: a Haskell record accessor
  (`parties com`) reached another module's local `parties = …` at
  `high`. In Python, Go, JavaScript, TypeScript, Lua, OCaml, F#,
  Haskell, Julia, Nix and Starlark such a definition is no longer a
  bare-name candidate from another file. A call through a receiver may
  still reach one (a factory's returned object, a class declared in a
  function), and the fan-out cap applies before the drop, so a set it
  refused stays refused. Not Scala, Kotlin, Swift, Dart or Rust, where a
  member's name carries its type and a span a parse recovered past
  would make a type's members look nested.
- **F# module-qualified calls reached no module (WS34).** `Mod.f x`,
  `A.B.Mod.f x` and `CodeFix.check` were looked up by the name `f` alone,
  so a call reached another module's same-named function (the ~45
  code-fix modules each declare a `fix`), or nothing, and about 640 live
  functions were reported dead. A module-level F# function is now named
  by its module path (`App.CodeFixes.AddA.fix`: the file's `namespace`
  or `module A.B.Mod`, then each nested `module Inner =`), and a call
  through a capitalized path binds the `f` of the module that path
  names — written whole, or relative to the file's own namespaces and
  modules or its `open`s, nearest first (`LibIndex::resolve_fsharp`).
  One such function is `high`; copies in several files bind at
  `medium`. A path no in-tree module declares (`List.map`, `Seq.filter`)
  is left to the ordinary steps and stays external. A call the grammar
  splits as `A.B` dot `f` inside an operator expression is recorded as
  the dotted call it is.
- **Kotlin call results were untyped (WS35).** Kotlin writes a return
  type after the parameter list (`fun make(): Tool`), and the signature
  cgg kept stopped at that colon, so `make().work()` and `val t =
  make(); t.work()` fanned `work` out by name across unrelated classes.
  The signature now runs to the body. A bare call's declared type
  types its receiver, as in the type-first languages: the calling
  class's own member first (also through `this.`), and only when it is
  the one member, extension or local function of that name in the tree;
  otherwise a top-level function, the calling file's own first and then
  every top-level function of the name, when all of them agree. Nothing
  is typed for a name the file imports, a name some member, extension
  or local function also carries, a call inside an extension body or a
  scope-function lambda (`x.run { make() }`), an expression body with
  no written type, a container or function type (`List<Tool>`), a type
  parameter of the function or its class, or `Any`, `Unit` and
  `Nothing`. `Tool?` reads as `Tool`, and a `val` with a written type
  keeps it.
- **A C function defined once per preprocessor branch had no caller in
  its own file (WS36).** `#ifdef _WIN32 … static int plat(void) {…}
  #else … static int plat(void) {…} #endif` made every call of `plat` in
  that file `ambiguous-in-file`, with no edge (18,296 C sites in the
  corpus), and live functions were reported dead. The C, C++ and
  Objective-C plugins now record which `#if`/`#ifdef`/`#elif`/`#else`
  branches hold each definition (`DefRecord::preproc_branches`). When
  every same-named definition in a C or Objective-C file sits in a
  different branch of one chain (nested chains included), a call in that
  file binds each alternative at `medium`. A call inside one of those
  branches binds only the alternatives its own branch can see. Still
  `ambiguous-in-file`: a body outside any conditional beside one inside
  (`#ifdef X … #endif` then an unconditional definition), two bodies in
  one branch, and two unconditional bodies. C++ already bound such a set
  as an overload set, and is unchanged.
- **Clojure `letfn` functions were not callables (WS37).** `(letfn
  [(even? [n] …) (odd? [n] …)] …)` defines local functions, but cgg read
  each spec as a call. A call of `even?` in the form's body was
  `shadowed-by-local`, or bound by name to an unrelated function of that
  name. Each spec, multi-arity included, is now a callable nested in the
  definition that holds the form (`ns/outer.even?`, simple name `even?`),
  tagged `letfn` (`cgg_core::CLOJURE_LETFN_ATTR`). A bare call or value in
  the form's body or in a sibling spec binds to it in its file. A call of
  the name outside the form never reaches it, and no other file's call,
  framework registration or known-name check sees it. Clojure joins
  `lexically_scoped` for its `letfn` functions only, since a `defn`
  written inside another form is still a namespace var. A list in a
  `letfn`'s body (`(walk (or p []) f)`) is no longer read as a spec, so
  its arguments are values again. The binding table is now built once
  per file and shared by the locals and the value filter (it was built
  twice under `--reference-edges`).
- **Groovy shapes the grammar rejects dropped whole classes into ERROR
  nodes (WS38).** tree-sitter-groovy cannot parse several common shapes.
  Each one cost the methods and calls around it, often the rest of the
  class: the empty string `''` and the empty map `[:]`, a closure that
  opens with a declaration (`{ x ->` then `def y = …`), safe navigation
  and spread-dot (`a?.b()`, `xs*.name`), `as` coercions inside
  expressions (`(x as Foo).m()`, `g([] as Set)`), Spock's `_ * m.call()`,
  spread arguments (`f(*args)`), one-line slashy strings, `for (def x in
  xs)`, map keys it takes for keywords (`module:`, `with:`), `assert
  a.b`, GPath attributes (`x.@name`), one-line method bodies
  (`def f() { g() }`), and command expressions. The command expressions
  fail when one appears in a method body of a type with a literal or
  named first argument (`run "build"`, `exclude module: 'x'`), and
  anywhere with a dotted or call first argument (`compileSdk
  rootProject.ext.v`). The grammar now reads a same-length rewrite of
  each shape (`plugins/groovy_rewrite.rs`, through the plugin's
  `parse_source`), and extraction reads the original bytes, so names,
  offsets and lines are the file's. Bytes inside a string, a GString
  interpolation or a comment are never rewritten. A string's delimiters
  change only for `''` and one-line slashy strings, whose content stays
  as written.

### Performance

- **Release measurement vs 0.11.1** (`scripts/compare-release.py`,
  `--jobs 1`, 282 repositories, paired): total 286.4 s → 289.5 s
  (+1.1%), median per repository (baseline over 150 ms) +1.0%, 74 of 179
  faster. Like-for-like apart from the recovered Groovy and Clojure
  code, which is now analyzed instead of skipped as ERROR spans or
  misread. No repository exceeds the max(10%, 1 s) runway; the largest
  moves are `erlang-otp` 8.9 → 9.8 s, `app-ocamlorg-dream` 12.4 → 13.1 s
  and `app-yapi-koa` 5.4 → 6.1 s. Machine load was not recorded by the
  run; the host also runs standing GPU inference and other batch jobs
  (load averages from 11 to 34 were seen the same day), so per-repository
  deltas of a few percent are within noise. The largest single-run
  regressions (`app-gin-photoprism` +27%, `app-eshop-aspnet` +28%,
  `app-flaskbb-flask` +20%, `fsharp-paket` +15%, `app-yapi-koa` +14%,
  `erlang-otp` +10%, `app-alarik-vapor` +16%) were re-timed paired and
  interleaved, five runs each with JSON output: every one is between
  −3.6% and 0.0%. Several are in languages this release does not touch.
- **`groovy-gradle`**, over the runway in 0.11.1 (+18%), is flat: the
  WS38 rewrites are one linear pass (9.60 → 9.12 s in the release
  measurement).
- **`--dead-code`:** each workstream was timed paired against its own
  baseline (full corpus for WS33, otherwise every repository containing
  the languages it changed); none exceeded the max(20%, 5 s) runway.
  `dart-flutter`, `hcl-terraform-aws`, `scala-spark` and `zig-zig` exceed
  the 60 s per-repository cap under `--dead-code` at `--jobs 1` on both
  versions.
- **Tests:** `cargo test --workspace` (already built) 11.0 s.

### Compatibility

WS32 Haskell definitions (every corpus repository containing Haskell, 7
repositories, none excluded):

- 12,850 Haskell callables are removed: 11,745 `do`-statement pattern
  binds, 1,102 type-level arrows and 3 constraint arrows (pandoc 5,711,
  Concordium 6,016, hspec 470, Stackage 350, RealWorld 209, hadolint
  92). No real definition is lost.
- In the default graph, 3,141 edges into the phantoms are removed (809
  `high`, 2,332 `medium`). 7,432 edges (5,304 `high`) change only their
  caller: a call written in a bind statement belonged to the phantom
  and now belongs to the function containing it. 562 edges are added
  (19 `high`): calls that bound a phantom now bind by name, some to a
  same-named `where`/`let` helper of another module (`cusLeaves
  peerCUS`, a record-field accessor, reaching a local `cusLeaves = …`
  elsewhere) — a residual of Haskell's by-name cross-file resolution,
  which these phantoms had masked.
- Under `--reference-edges`, 1,452 reference edges are added (1,343
  `high`) and 896 removed (791 `high`).
- Under `--dead-code`, 10,419 findings leave the report (10,402
  `medium`, 17 `low`), nearly all of them phantoms, and 26 enter it (24
  `medium`, 2 `low`). None are `high` either way.

WS33 nested definitions (full corpus, 283 repositories, none excluded):

- The default graph loses 8,765 edges (200 `high`), all of them bindings
  to a function nested in another function, and gains 18 (`medium`).
- Locals: 553 intra-file edges are removed (78 `high`): JavaScript 354
  (48 `high`, mostly minified bundles), TypeScript 92, Python 59, Zig 23
  (`high`, captures), OCaml 19, C++ 2 (`high`: a lambda local
  `is_drive_name` bound a class method), F# 2, Go 2. The intended
  factory cases stay: Go `teardown := setupDB(t)`, Python
  `is_valid_index = is_valid_index_factory(LL)`, Lua `check_events =
  setup_eventcheck(…)`, R `dev = validate_device(…)`, TypeScript `const
  { getOptions } = setup({…})`, and hspec's `(rec, retrieve) <-
  mkAppend`.
- Cross-file: 8,212 edges are removed (122 `high`): Haskell 2,367 (108
  `high`, record accessors and local helpers of other modules), JavaScript
  3,687, OCaml 1,534 (HTML combinators `p`, `a` bound to locals of other
  modules), Python 501 (gettext `_(…)` bound to another file's nested
  `_`), F# 67, TypeScript 56 (14 `high`).
- Under `--reference-edges`, the same edges change, and 578 reference
  edges into nested definitions are removed (1 `high`).
- Under `--dead-code`, 213 `medium` findings leave the report and 329
  enter it (266 `medium`, 63 `low`); 101 move `medium` → `low`. None are
  `high` either way.

WS34 F# module-qualified calls (every corpus repository containing F#, 8
repositories, none excluded; edges compared by source site and target
position, since module-level F# qualified names now carry their module):

- Module-level F# functions are renamed with their module path
  (`fix` → `FsAutoComplete.CodeFix.AddMissingSeq.fix`).
- 4,966 call sites gain an edge (most of them module-qualified calls
  that were unresolved), 574 bind a different target (`<| CodeFix.check`
  from another module's `check` to the `CodeFix` module's, `Data.insertSnippet`
  from `insert.fs` to the `Data` module's), 25 narrow to one target and
  1,851 change confidence only. 13 sites lose their edge, each a wrong
  binding: the compiler library's `Range.mkRange` and
  `Range.rangeContainsRange` bound to a same-named test helper at `high`,
  `PackageResolver.Resolve` bound to `ModuleResolver.Resolve` at `high`,
  and by-name method guesses (`git.add`). Unresolved F# sites fall by
  about 3,300.
- Under `--reference-edges`, the same changes.
- Under `--dead-code`, 1,970 F# findings leave the report (1,943
  `medium`, 27 `low`) and 14 enter it; 227 move `medium` → `low` and 4
  `low` → `medium`. None are `high`.

WS35 Kotlin call results (every corpus repository containing Kotlin, 18
repositories, none excluded; 9 change):

- A Kotlin callable's `signature_hint` now includes its declared return
  type (`fun make(): Tool`, was `fun make()`).
- 252 edges move `medium` → `high`: a receiver typed by the declared
  return type, which binds exactly one method (`createEditorMedia(…).refreshBlogMedia()`,
  `val routeSelector = newRouteSelector(address)`). 123 edges are added
  (72 `high`), 222 `medium` edges are removed (by-name fan-out narrowed to the
  typed class), and 60 sites lose every edge they had. Most of those
  were wrong: a data class's `copy` bound to an unrelated `UriWrapper.copy`,
  `date.add(…)` on a `Calendar` bound to an in-tree `add`. Two sites
  typed to a `typealias` lose a correct `medium` edge: Kotlin type
  aliases are not read.
- 12 edges move `high` → `medium` (two survivors instead of one): calls
  of overloads whose last parameter is a defaulted function type
  (`checkCancelled: () -> Unit = {}`). The old signature stopped at the
  `{` of that default and hid the overload from the arity check, so its
  `high` was an accident. The arity check counts arguments and does not
  place a trailing lambda.
- Unresolved Kotlin sites fall by 17 net.
- Under `--reference-edges`, the same changes.
- Under `--dead-code`, 7 findings leave the report (6 `medium`, 1 `low`)
  and 1 enters it (`medium`), and 6 move `low` → `medium`. None are
  `high`.

WS36 C preprocessor alternatives (every corpus repository containing C,
C++ or Objective-C, 47 repositories, none excluded; 15 change):

- 8,681 edges are added, all `medium`. Every C site that loses an edge
  keeps others: 214 `medium` edges to another file's copy now bind the
  file's own alternatives instead (`D(…)` in `quicklist.c` bound
  `debugmacro.h`'s `D`, and now binds the two `D`s that `quicklist.c`
  defines under `#ifndef REDIS_TEST_VERBOSE … #else`). About 4,300
  edges keep their target and change only resolver (`cross-file` →
  `intra-file`).
- 134 edges move `high` → `medium`. About half pointed at an alternative
  the caller's own branch excludes: `activeDefragCycle()`, called inside
  `#ifdef HAVE_DEFRAG`, bound at `high` to the `#else` stub, and now
  binds the definition in its own branch. The rest now share the call
  with sibling alternatives, or are the one alternative the caller's
  branch allows, kept at `medium`.
- C `ambiguous-in-file` sites fall from 18,296 to 14,968 (10,115 →
  6,787 inside a function). Most of what remains is clang
  `__overloadable__` functions in the bundled SIMD headers of one
  repository, macros redefined after `#undef`, and sites outside any
  function. Objective-C (192) and C++ are unchanged.
- Unresolved C sites fall by 3,328.
- Under `--reference-edges`, the same changes, plus 35 `medium`
  reference edges added and 23 removed (15 `high`: function values
  naming an alternative, now `medium` across its alternatives).
- Under `--dead-code`, 637 findings leave the report (543 `low`, 94
  `medium`) and 35 enter it (`medium`), and 165 move `low` → `medium`.
  None are `high`. The entering findings are another file's copy that only
  a by-name binding reached, now taken by the caller's own alternatives:
  a Windows `erl.c` whose `get_parameters` chain hangs off a `wmain`
  that is no recognised entry point, and prototypes in bundled
  Windows and ARM headers.

WS37 Clojure `letfn` (every corpus repository containing Clojure, 8
repositories, none excluded; 5 change):

- Building the binding table once changes nothing: an A/B of that change
  alone shows identical output in all 8 repositories.
- 703 `letfn` functions become callables (688 of them in one repository).
- 1,262 edges are added and 276 removed, all `high`. The 276 are calls
  inside a spec, whose caller is now the spec's function rather than the
  definition around the form; each is among the added edges. The rest are
  calls of `letfn` functions, from the form's body and from each other.
- About 1,100 calls of a `letfn` function written outside any callable
  (a `deftest` body) are now `no-enclosing-callable`, which roots the
  function as a top-level invocation in the dead-code report. Before, they
  counted as external or `shadowed-by-local`.
- Under `--reference-edges`, 351 reference edges are added and 56
  removed, all `high` (the same caller move, and values naming a `letfn`
  function, which the value filter used to drop as locals).
- Under `--dead-code`, 22 findings enter the report (21 `medium`, 1
  `low`) and 9 leave it (`medium`). None are `high`. Those entering are
  `letfn` functions of dead definitions, plus one used only as a map value
  in its form's body, which is not read as a value.

WS38 Groovy ERROR shapes (every corpus repository containing Groovy, 19
repositories, none excluded; 10 change). Only the Groovy plugin changes:

- ERROR nodes in the corpus's 9,520 Groovy files fall from 26,212 (in
  4,722 files, 8.6 MB of source inside them) to 12,411 (in 2,559 files,
  2.2 MB). ERRORs over 2 KB, which swallow classes, fall from 757 to 153.
  29 files end with more ERROR bytes than before (51 KB in all), where a
  remaining shape now recovers differently.
- 5,681 more Groovy callables (net), and 2,891 renamed to their class
  (`gradlebuild.docs.getSourceFile` becomes
  `gradlebuild.docs.UserGuideTransformTask.getSourceFile`). 404 callables
  leave the graph: code inside a triple-quoted string, such as a build
  script or Java source a test writes, which the grammar used to read
  as code.
- The default graph gains 56,768 edges (9,716 `high`) and loses 23,889
  (1,262 `high`). Most removed edges are calls whose caller is now the
  recovered method, or that now bind the method of their own class
  instead of a same-named one elsewhere. 83 `high` edges leave with
  nothing in their place. Their caller was code inside a string, or a
  call such as `proxyServer?.stop()` that bound its own enclosing `stop`
  because the receiver was lost. Spock feature entries: 4,708 added, 1,572
  removed.
- Under `--reference-edges`, the same changes.
- Under `--dead-code`, 589 findings enter the report (536 `medium`, 53
  `low`), 420 of them recovered callables, and 338 leave it (305
  `medium`, 33 `low`). None are `high`.

## [0.11.1] - 2026-10-23

A correctness release: the cross-language remediation (WS19–WS31) of the
parity audit run after 0.11.0. Every change fixes a wrong or missing
result, so it ships as a patch even though the default graph and the
dead-code report move substantially; nothing here is a new flag, output
format, language or parser.

> **0.11.0 reported some guesses as certain.** A receiver typed only
> because the file declares a type spelled like the variable
> (`service = mk(); service.run()` → `Service.run`) bound its same-file
> candidate at `high` in 19 languages, and an include-style import (Bash
> `source`, Ruby `require`, R `source()`, PowerShell dot-source, Solidity
> `import`, Starlark `load`, CMake `include`, Lua `require`) bound
> whichever same-named copy was indexed last — chosen by directory order,
> not by the file the include names — also at `high`. A consumer
> filtering on `high` in 0.11.0 and earlier kept these wrong edges. Fixed
> by WS19 below; 0.11.1 drops 10,875 `high` edges across the corpus, of
> which 9,005 are the same call re-bound to the right (renamed) callable
> and the rest wrong bindings.

Full corpus (282 repositories) against 0.11.0, default graph:

| | 0.11.0 | 0.11.1 |
| --- | ---: | ---: |
| callables | 2,758,848 | 2,936,972 |
| edges | 6,265,430 | 6,942,369 |
| cross-file edges | 4,381,097 | 4,940,921 |
| unresolved sites | 7,430,517 | 7,683,491 |
| entry nodes | 271,065 | 426,549 |
| `--dead-code` findings | 1,259,293 | 1,134,963 |

183,062 edges are removed (10,875 `high`) and 854,729 added (344,287
`high`). Under `--dead-code`, 6 `high` findings leave the report, 6 fall
to `medium`, and 8 enter or rise to `high`: C# overloads that were only
"called" by a call with another argument count (WS28), checked by hand
to be uncalled. The per-workstream *Compatibility* blocks below give each
change's own numbers.

### Fixed

- **Groovy methods named by a string were lost, with most of their class
  (WS30).** A Spock feature method — `def "stops when the build fails"() {
  … }` — is beyond the Groovy grammar, which read it (and usually the rest
  of the class) as an ERROR node: no callable, and its calls attributed to
  nothing or to a bogus `def`. The grammar now reads a copy of each Groovy
  file in which every such name (`def`/`void`/modifiers, a `"…"` or `'…'`
  name without `$` or escapes, then `(`) is an identifier of the same
  length — offsets and lines unchanged, through the new
  `LanguagePlugin::parse_source` hook — while extraction reads the file as
  written. The method is named by its string, marked `string-named`, and
  the `spock` rule enters every string-named method and the fixtures
  `setup`, `cleanup`, `setupSpec`, `cleanupSpec` of a `Specification` as
  test cases.
- **Clojure `#_` discarded forms were extracted.** A `#_(defn …)` or
  `#_(def …)` is commented-out code; it produced callables, calls and
  values. It now produces nothing.
- **Clojure method lists were calls.** In `deftype`, `defrecord`,
  `reify`, `proxy`, `extend-type` and `extend-protocol`, each
  `(m [this …] body)` is a method definition (`ns/Type.m`, or `ns/P.m`
  for `reify`/`proxy`) owning the calls in its body, not a call to `m`;
  each `defprotocol`/`definterface` signature is an abstract declaration
  (`ns/m`, a var of the namespace). Both name their protocol, and
  `--dynamic-dispatch` (forced on by `--dead-code`) links a declaration
  to its implementations.
- **Clojure schema-style `defn`s were not definitions.** `(s/defn f :- T
  [x :- T] …)`, `(mu/defn- …)`, `(mu/defmethod …)` and `(core/defn …)`
  are definitions when the head's namespace (through the file's aliases)
  is a schema library listed in
  `cgg_core::frameworks::rules::CLOJURE_DEFN_MACRO_NAMESPACES`
  (`clojure.core`, `schema.core`, `malli.experimental`) or a namespace of
  the tree that defines — or re-exports through potemkin's
  `import-vars` — a `defn`-style macro; `:-` annotations are not part of
  the name or parameters. Requires inside reader conditionals
  (`#?@(:clj ([a.b :as x]))`) are now read, so their aliases resolve.
- **Clojure calls inside `#(…)` were not calls.** An anonymous function
  literal's body is now read like any list: `(map #(f %) xs)` calls `f`.
- **Clojure multimethods were not linked.** A `defmethod` was a callable
  named like its `defmulti`, so a call to the multimethod bound to an
  arbitrary one of them and the others looked dead. Each `defmethod` is
  now `ns/m[dispatch]`, carrying the multimethod it implements
  (`multimethod:a.b/m`, through the file's aliases); the dispatch
  fan-out links the `defmulti` to every `defmethod`, and a call to `m`
  reaches the `defmulti` only. A type's protocol method is likewise
  named `Type.m`, so a call to the protocol's var `m` never binds an
  implementation directly.
- **Clojure `import-vars` re-exports did not resolve.** `(p/import-vars
  [a.b f])` in `x` makes `x/f` the var `a.b/f`; calls and `#'x/f` values
  through `x` now reach it.
- **Clojure dead code missed outside contracts and top-level qualified
  calls.** A method implementing a protocol or interface the tree does
  not declare (`(reify Runnable (run [_] …))`), and a `defmethod` of a
  multimethod the tree does not declare (`print-method`), are roots
  (`clojure:external-contract`); a top-level `(alias/f)` or `#'alias/f`
  roots exactly `f` of the aliased namespace, through re-exports.
- **A Clojure definition with name metadata was named after its
  metadata.** `(defn ^:private f …)` was the callable `ns/^:private f`
  (likewise `^{…}`, `#^Tag`, stacked metadata, and every def form:
  `defn-`, `defmacro`, `defmulti`, `defmethod`, `defprotocol`,
  `definterface`, `defrecord`, `deftype`, `defstruct`, `def`, `defonce`),
  so no call or reference to `f` ever reached it and it was reported dead:
  4,941 of Metabase's 28,974 Clojure callables, 164 of LIPAS's. Metadata
  on a whole form is skipped too: `^:x (defn k …)` is a definition and a
  hinted call `^String (f x)` is a call. A template's unquoted name
  (`(defmulti ^:private ~n …)`) is not a definition.
- **A bare Clojure call reached any namespace's same-named var.** Only a
  var of the caller's namespace, one it `:refer`s, or one of a namespace
  it refers whole (`:refer :all`, `:use`) is in scope bare; a
  `:require`d namespace is reached through its alias (`sql/helper`). A
  bare call to anything else is `clojure.core`'s or a local's, and was
  bound by name to an unrelated namespace's var: `(for …)`, `(fn …)`,
  `(format …)`, `(isa? …)` and clojure.test's `(is …)` to Metabase's
  same-named macros and clj-kondo hooks, and — once the names above were
  fixed — `(- a b)` to a SQL helper's `-`. A `:refer`'d name now binds
  to its namespace's var at `high` (`refer` / `refer-all` import
  records).
- **`(get table k)` was a Compojure route.** A registrar verb that is
  also a `clojure.core` function, written without a route string, no
  longer captures its symbol arguments as handlers (107 false Metabase
  entry points).
- **`high` no longer reports a guess as certain, nor a certainty as a
  guess (WS19).** Seven ways the `?` marker was wrong:
  - *A guessed receiver type bound its same-file candidate at `high`*
    (19 languages). `service = mk(); service.run()` was typed `Service`
    only because the file declares a `Service`, and intra-file resolution
    ignored the `weak_receiver_type` flag cross-file already honoured. The
    single-candidate, arity-narrowed overload and clause arms now bind at
    `medium` through such a receiver. The same flag now also gates the
    cross-file module-alias arm.
  - *A lone nested function was bound from any function at `high`*
    (Python, JS, TS, Lua, OCaml, F#, Scala, Kotlin, Swift, Rust, Haskell,
    Julia). Lexical narrowing ran only with two or more candidates; a
    single function nested in another that does not enclose the call is
    now kept (a returned closure may be called through a same-named local)
    but at `medium`.
  - *Lambda and closure parameters did not shadow* (`(go) => go()`,
    `lambda go: go()`, `|go| go()`, `fun go -> go ()`, Kotlin
    `{ go: T -> }`). `FileFacts::locals` now marks parameters
    (`LocalBinding::param`); a call through one is never a function nested
    in some other function, and is recorded `shadowed-by-local`.
  - *The return-type map was keyed by bare name, first definition wins.*
    A Swift `make() -> Service` typed a Python `service = make()`, and of
    two Python `make`s the first read decided for both. It is now keyed by
    `(language, name)`, a name is typed only when every definition of it
    in the language declares the same type, and a name the calling file
    defines is read from that definition.
  - *Include-style imports bound an arbitrary same-named copy at `high`*
    (Bash `source`, Ruby `require`, R `source()`, PowerShell dot-source,
    Solidity `import`, Starlark `load`, CMake `include`, Lua `require`): the
    last copy indexed won, whatever the include named. A call now binds the
    copy in the file the include names (as `c_include_copies` does for C).
    An include written as a path suffix several files share (`require
    'helper'` with two `helper.rb`) expands each and binds at `medium`; a
    bare imported name whose qualified name another file also carries
    (vendored copies, `.pyi` stubs) is `medium` unless the copy is in the
    caller's include closure. A Lua `local function` is no longer put in
    a requiring file's scope.

  - *A Kotlin property's declared type read as a guess.* A class is
    recorded as a constructor spanning its body, so `lateinit var vm: Vm`,
    `val x = Vm()` and a constructor's `val`/`var` parameter looked like
    another function's local and the receiver's type like a guess. A
    property's type is now read as a declaration, scoped to the class that
    declares it (two classes of one file declaring `vm` with different
    types each bind their own; a disagreement stays a guess).
  - *Lua file-scope `local`s were not bindings.* `local log = ngx.log` at
    the top of a file did not shadow, so a bare `log(…)` bound a required
    module's `log` at `high`. File-scope `local`s are now recorded; a
    same-named member of a required module (`local feed = t.feed`,
    `local f = require(…).f`) is still that member, and a file-scope
    `local a = m.b` with `m` a `require` is the call `m.b(…)`: it binds
    through the required module, including a field of the table the
    module returns (`return { check = check_phase }`), which `m.check(…)`
    now reaches too.

- **Dead-code false positives (WS20).** Six ways live code was reported
  dead, or reported `high`:
  - *Override markers were recorded for Java, C# and Groovy only.* The
    Kotlin, Swift, Scala and TypeScript `override` modifier, Dart's
    `@override` and C++'s `override`/`final` specifiers are now recorded
    (as the `override` attribute; Dart as `@override`), and PHP 8.3's
    `#[\Override]` now matches. An override of a base outside the tree
    carries `implements-external-contract` and caps at `medium`.
  - *A Python `async def` method skipped that cap*, because it was told
    apart from a function by its kind, and async methods are recorded as
    functions. A definition is now a method when its owner is a class.
  - *Calls after `return`/`throw`/`break` kept their target live.* The
    unreachable regions eight plugins compute under `--dead-code` are now
    read: such a call keeps nothing alive (its callee reports
    `incoming-only-from-unreachable-code`), and its edge is capped at
    `medium` in a `--dead-code` run. Go regions were never found
    (tree-sitter-go nests a block's statements in a `statement_list`); a
    region now ends before a `goto` label nested in a later statement, and
    a Rust block with `#[cfg(…)]` statements is conditional compilation,
    never a region.
  - *Rust items under `#[cfg(test)]`* (a `mod tests`, any nested module,
    `#[cfg(all(test, …))]`, a file-level `#![cfg(test)]`, and attributed
    items) are now test code, not production dead code.
  - *C++ gtest and libFuzzer harnesses were reported dead.* `TEST`,
    `TEST_F`, `TEST_P`, `TYPED_TEST` and `TYPED_TEST_P` bodies in a test
    file or one including gtest enter through the `gtest` harness node;
    `SetUp`/`TearDown` (and the suite hooks) of a class deriving from
    `testing::Test`/`TestWithParam` through the `gtest-fixture` node; and
    C/C++ `LLVMFuzzerTestOneInput` and its optional hooks through
    `libfuzzer`. A base written `::testing::Test` is now read as
    `testing::Test`.
  - *Test-file and test-name conventions were uneven.* New test-file arms:
    Perl `*.t`, Groovy `*Spec`/`*Test(s).groovy`, Lua `_spec`/`_test`,
    PowerShell `*.Tests.ps1`, Solidity `*.t.sol`, Objective-C
    `*Test(s).m(m)`, Haskell `*Spec`/`*Test(s).hs`, R `test-*`/`test_*`,
    Clojure `_test.clj(s/c)`, Terraform `*.tftest.hcl`, Bash `_test.sh`,
    Zig `_test.zig`, Julia `runtests.jl`, and JS/TS `.test.mts`/`.cts`,
    `.spec.mjs`/`.cjs`/`.mts`/`.cts`. A test name now needs a word boundary
    after `Test` (`Testing`, `Tester`, `Testimonials` are not tests), Go
    follows `go test`'s rule for `Test`/`Benchmark`/`Fuzz`/`Example`
    (`FuzzyMatch` is not a fuzz test), and a PowerShell `Test-*` function
    is never a test.

- **Constructions and constructor delegation reached no constructor
  (WS21).** Two kinds of call made no edge:
  - *A construction was no call* in C# (`new T(…)`, `T x = new(…)`),
    Swift (`T(…)`), Ruby (`T.new`), PHP (`new T`), Solidity (`new C(…)`),
    PowerShell (`[T]::new(…)`) and Objective-C (`[[T alloc] initWith…]`).
    Each is now a call of the type's constructor (`T.T`, `init`,
    `initialize`, `__construct`, `constructor`, the `init…` method), looked
    up on the type; a type declared or imported unambiguously binds at
    `high`, Swift's by-name `T(…)` at `medium`. A type outside the tree
    binds nothing in it: C# `new List<int>()` under `using
    System.Collections.Generic`, PHP `new \Exception`, a dotted PowerShell
    .NET type. C# constructions now carry their argument count, which
    narrows constructor overloads as in Java (a `params` parameter takes
    any count).
  - *Constructor delegation recorded no site*: Java `this(…)`/`super(…)`,
    JS/TS `super(…)`, C# `: this(…)`/`: base(…)`, C++ base and delegating
    member initializers (`D() : Base(1)`, `D(int) : D()`), Solidity base
    constructor invocations (`constructor() Base(x)`) and Ruby's bare
    `super`/`super(…)`. Each resolves through the class's base chain (or to
    a sibling constructor, never the one it is written in). A base outside
    the tree is `super-base-out-of-graph`, never a same-named member
    elsewhere; a C++ data-member initializer (`n_(0)`) makes no call and
    no record; a base constructor reached through several same-named class
    copies narrows to the calling file's copy, else the nearest one.
  - Swift initializers now carry their class's bases and `override`
    marker, a typed receiver's own name no longer qualifies a same-file
    method of that name (`new Thing()` inside a method `Thing`), and Ruby
    typed receivers narrow by the namespace path written, as JVM ones do.
    A Ruby `T.new` or `super` that is not structurally certain is refused
    (`candidates-in-other-files`): Ruby bases and receiver types are
    matched by their last segment, so such a guess landed on a same-named
    class of another namespace about half the time.
  - Scala, Groovy and F# constructors were not extracted as callables,
    so their constructions had nothing to reach; fixed by WS22 below.

- **Callables missing from the graph, and declarations counted as call
  targets (WS22).** Four extraction gaps:
  - *Bodiless interface and abstract members were not tagged `abstract`*
    in Java, C#, Kotlin, Groovy, Go (interface method specs), PHP, C++
    (`= 0`), Objective-C (`@protocol`), Solidity, Fortran (`interface`
    bodies) and Rust (trait methods without a default body), so duck-typed
    fan-out kept the declaration beside its implementations. They are now
    tagged as TypeScript, Swift, Scala and Dart members already were. The
    narrowing stays one-sided, and never leaves only the calling method
    itself or only candidates whose parameter list rejects the argument
    count: such a set keeps its declarations. A bare or `this` call to a
    member the caller's own class declares abstract binds to that
    declaration, not to same-named bodies of anonymous classes or enum
    constants; and a declaration whose bodies an enum constant or an
    anonymous class of its file provides is capped at `medium` in the
    dead-code report once one of them is called.
  - *JS/TS class fields holding a function* (`handleClick = () => {…}`,
    `static make = function () {…}`, `private save = (x) => {…}`) were no
    callable, so their calls had no enclosing function and
    `this.handleClick()` bound nothing. They are now methods of the class.
  - *Objective-C recorded no plain C calls*: `helper(x)`, `NSLog(…)` and
    every C function a `.m`/`.mm` file defines read as uncalled. Calls are
    now read as the C plugin reads them (a call through a field, a block
    property, is not a method call). A pointer-returning C function in
    such a file is named by its identifier (`label`, not `label(void)`),
    and a definition error recovery reads out of `if (x) { … }` is no
    function.
  - *Groovy, Scala and F# constructors* are now callables named after
    their type: Groovy `Box(…) { }`, the Scala primary constructor
    (spanning the class header, its parameters and base-constructor
    arguments) and `def this(…)`, and the F# primary constructor and
    `new(…) =`. `new Box(…)` (Groovy, Scala), `Box(…)` (Scala, F#), Groovy
    `this(…)`/`super(…)`, Scala `this(…)` and `extends Base(x)`, and F#
    `inherit Base(x)` reach them, never the constructor they are written
    in. Groovy joins arity narrowing for constructions, and F# records the
    `inherit` base. A Scala class without a parameter list has no
    constructor node.
  - A Java, Kotlin or Groovy variable named like the last segment of an
    imported package (`import a.gui.preferences.Gui;` then
    `preferences.get()`) was read as a call through that package and its
    lone candidate bound at `high`; such a call is now certain only when
    the callable is a member of what the alias names (a class aliased by
    importing its nested type).

- **Receivers whose type the source declares were left untyped (WS23).**
  Four gaps, each made a call fan out by name (or bind nothing) where its
  receiver's type was written down:
  - *Go method receivers and same-package parameters* (`func (s *Server)
    Zap() { s.zip() }`, `func f(q *Server)`, `r client`) were untyped: the
    type-first parser read `q *Server` back to front. Go now has a
    name-first reader for the receiver and every parameter; a predeclared
    type, a type parameter or a composite type types nothing. A bare type
    binds within the caller's package (directory), `high` when one
    callable carries the method. A `:=` in an inner block, an `if`/`for`/
    `switch` header or an anonymous function literal's own parameter hides
    the parameter there. Embedded struct fields and embedded interfaces are
    recorded as bases, so promoted methods resolve; a declared type that
    declares no such method is read as written, as before.
  - *Java, C#, Dart, Groovy, C, C++ and Objective-C declared return types
    were never read* (the comment claiming Java/C# was wrong). The type in
    front of the name (`public static Tool make()`, `const Other& other()`,
    `+ (Tool *)make`) is now read, and types a receiver written as a bare
    call (`make().work()`, `[F make].work`) and a local assigned from one
    (`var t = make()`, `auto t = make()`, `def t = make()`), looked up where
    that declaration is in scope. The type is the one every definition of
    the name declares (the calling file's own first; never a name the file
    imports); `void`, `Object`, an awaitable (`Task<T>`, `Future<T>`) or a
    one-letter type parameter types nothing. Groovy's `def` local is a
    guess (`medium`). The receiver-name heuristic that guesses from return
    types does not run for these languages.
  - *JS/TS locals were no typing source.* `const t = new Svc()`, `const t:
    Svc = …` and `let`/`var` likewise now type `t` where that declaration
    is the binding in scope (`FileFacts::locals`), never another
    function's local of the name; a constructed `let`/`var` assigned
    anywhere in its scope types nothing, and a constructor function
    (`var A = function () {}` with `A.prototype.m`) is read as written.
  - *Swift and Groovy typed overload lookups* bound the overload set's
    last member for every call. Both now record a call's argument count
    (Swift trailing closures count; a Groovy call with named arguments or
    a spread has none) and join arity narrowing; a call with no count
    reads the whole set at `medium`.
  - A typed-owner lookup that lands on more than the fan-out cap of
    same-named classes (a `Builder` nested in forty classes) is refused as
    `fanout-cap-exceeded` in Java, C#, Dart, Groovy, Go, JS and TS, as
    any other over-cap guess is. Copies of one class (declared in
    same-named files, a sample duplicated per directory) first narrow to
    the copy nearest the caller; a tie stays refused.

- **Framework and test-harness entries missing in Kotlin, C#, Swift and
  JS/TS (WS24).** Four gaps:
  - *Kotlin had no copy of 23 Java rules* although its plugin records the
    annotations and supertypes they read: `@Scheduled`/`@Async`,
    `@KafkaListener` and the other Spring listeners, `@Bean`/
    `@EventListener`, `@PostConstruct`/`@PreDestroy`, `@Inject`, JAX-RS,
    Micronaut, Jackson, Moshi, JPA mapping, servlets, Akka, Storm,
    Hibernate listeners, JavaFX, Swing, `Closeable`/`Runnable`, Gradle
    model rules and services, Caliper, TestNG, and `@MethodSource`/
    `@Parameters` data sources. The Kotlin Android activity, fragment,
    service, content-provider and application rules matched nothing (their
    gap text said Kotlin records no supertypes, which stopped being true);
    they now match by supertype as Java's do. Kotlin's Spring rule gained
    `@MessageMapping`, `@ExceptionHandler`, `@InitBinder` and
    `@ModelAttribute`, and its JUnit rule the JUnit 3 `TestCase` base.
  - *A JVM annotation matched by name in every file once any file
    imported the framework*, so `@Test` in a JUnit file was also a TestNG
    entry, `@Before` a Cucumber hook, and a package's own `@Scheduled` a
    Spring job. In Java and Kotlin an annotation now belongs to a rule only
    in a file that imports from the rule's packages, or where it is written
    qualified; a Gradle `.kts` script keeps its host's default imports.
  - *C# and Swift registrar arguments were not captured.* C#
    `app.MapGet("/a", Handlers.List)` (a method group through its type)
    entered nothing; Swift ignored the extraction context, so the
    aws-lambda `Lambda.run { … }` handler was never bound. Both are now
    entries. The Swift rule names `Lambda.run` with its receiver, and a
    handler callable is minted only for a call written through that
    receiver: `MainActor.run { … }` mints none.
  - *JS/TS had no test harness.* `jest`, `vitest` and `playwright` were
    detect-only and `mocha` and `node:test` had no rule. All five now enter
    the callbacks of `describe`/`it`/`test`/hooks (and their `.only`/
    `.skip` chains) in test files: each callback is a `handler_at_<line>`
    callable, the same synthesized closure the route frameworks use, and
    the case's description is the entry's route. A function passed by name
    (`test("x", namedCase)`) is entered too. The block verbs gate only files
    classified as test code, and only called bare or chained off another
    block verb (`re.test(s)` is not a test). A file that imports a harness
    belongs to it; one that imports none uses the tree's globals harness
    (Jest, Mocha or Vitest, detected by import or config file), or a new
    `js-test-globals` rule when no harness is named anywhere. Calls inside
    test callbacks now have a caller, so production code that only tests
    reach is `only-used-by-tests` rather than dead, and nested helpers bind
    their own `describe` block's copy.

- **Detection, the stdlib screen and the reflection screen missed common
  forms (WS25).** Four gaps:
  - *A shebang matched any substring of its line*, so `sh` claimed
    `pwsh`, `powershell`, `fish`, `tclsh` and `nix-shell` scripts for
    Bash, `node` claimed `ts-node` for JavaScript, and the `zsh` keyword
    could never win. The interpreter is now the program's basename, or the
    first operand after `env` (its options and `NAME=value` settings
    skipped, so `env -S deno run` names `deno`), and it must equal a
    plugin's keyword or be that keyword followed by a version
    (`python3.11`, `lua5.4`); `zsh-wrapper` names nothing. Bash also takes
    `dash`, `ksh`, `mksh` and `ash`, Python `vpython3`/`vpython`,
    JavaScript `nodejs`, Ruby `jruby` and Scala `scala-cli`, which the
    substring match used to catch.
  - *Build files without an extension were never analysed.* A plugin can
    now claim exact file names: `CMakeLists.txt` (CMake), `BUILD`,
    `BUILD.bazel`, `WORKSPACE` and `BUCK` (Starlark), and `Gemfile`,
    `Rakefile` and `config.ru` (Ruby). Detection runs after the walk, so
    the deny list, `.gitignore` and `.cggignore` still apply. `Jenkinsfile`
    is not claimed: the Groovy grammar parses too few of them.
  - *`::`, `/` and `\` qualified calls were never screened as stdlib.*
    `std::fs::read_to_string`, `std::this_thread::sleep_for`,
    `POSIX::floor`, `stats::median`, `clojure.string/join` and PHP
    `\strlen` were filed as external. A call's own qualifier is now split
    on every separator (only for a plain path: `std::forward<T>(j).at()`
    is a call on what `forward` returns; an import's module path keeps the
    old `.`-only reading), and a new `STDLIB_MODULES` table
    names the Perl core modules, R base packages and Clojure namespaces
    that are not in the manifests. A `/` or `\` split counts only as
    stdlib evidence; otherwise the call is classified as before. CMake
    gains a manifest of its built-in commands, so a project
    `function(message)` override is bound in its own file but no longer
    matched by name from every other file.
  - *Java and C# reflective lookups were partly unscreened*, so their
    targets stayed `high` dead. Java `getDeclaredField`, `loadClass` and
    the `MethodHandles.Lookup` `find…` methods and C# `GetField`,
    `GetMember`, `GetEvent`, `InvokeMember` and `Delegate.CreateDelegate`
    now cap a same-named finding at `medium`.

- **JavaScript and TypeScript functions passed or stored as values were
  not references (WS26, gap 25).** `xs.map(mapper)`, `setTimeout(tick)`,
  `emitter.on('x', onData)` outside a registrar verb, `this.handleClick`
  passed as an argument, `{ a: f }` and `{ f }` object values,
  `o.cb = f`, `module.exports = f`, `const g = f`, a class field holding
  `f`, `return f`, `() => f`, `export default f`, an array element and a
  JSX attribute (`onClick={f}`) left `f` with no incoming reference, so it
  was reported dead. Under `--dead-code` and `--reference-edges` each is
  now recorded as a value reference (`RefRecord::value_ref`), named the
  way the call would be: bare, through `this`, or through a namespace or
  `require` import (a member read through any other receiver is a
  property far more often than a method and is not recorded). A string
  spelling the name, an object key spelling it, a ternary's condition,
  and a name a parameter or local binds at the site are not references.
  Nothing is recorded in a minified file (a line over 2,000 bytes), which
  has no parameter/local scope evidence. The default graph is unchanged.
  A bound function is the function it binds: `this.m.bind(this)` and
  `f.bind(x)` in any of those positions name `m`/`f` (the adapters are
  listed in `cgg_core::stdlib::JS_FUNCTION_VALUE_ADAPTERS`).

- **Go functions and method values passed or stored as values were not
  references (WS26, gap 25).** `sort.Slice(xs, less)`, `run(onTick)`,
  `wg.Go(s.run)`, `return ctrl.handle`, `schema.Resource{Delete: del}`,
  `map[string]func(){"k": f}`, `[]func(){f}`, `f = g`, `var f = g` and
  `pkg.F` passed as an argument left the function with no incoming
  reference, so it was reported dead. Under `--dead-code` and
  `--reference-edges` each is now a value reference, named the way the
  call would be: bare, through the package, or through the variable (a
  method value). A method value through a variable binds only through
  the variable's declared type, never by name fan-out: through an
  untyped variable it is a field read far more often than a method. A
  name a parameter or local in scope binds (through the Go locals table
  since WS27; until then any binding anywhere in the function counted), a
  string, a struct literal's field key and a registrar verb's arguments
  (already captured) are not recorded. Two fixes ride along, both only
  in `--dead-code`/`--reference-edges` runs: the return-type heuristic no
  longer treats a value reference as a call (a `mapT(mapEntry)` typed
  every `entry` receiver of the file, dropping real calls through a
  package of that name), and the value reference to `f` in `f.bind(x)`
  no longer relabels the `bind` call's own edges as reference edges.

- **Kotlin callable references were not references (WS26, gap 25).**
  `xs.map(::top)`, `xs.forEach(this::handle)`, `Util::twice`,
  `obj::onItem`, `val g = ::stored` and `onClick = ::onSiteClicked` left
  the function with no incoming reference, so it was reported dead. Under
  `--dead-code` and `--reference-edges` every callable reference — a
  `callable_reference`, or a navigation through `::` (`this::m`,
  `a.b::m`) — is now a value reference, resolved as the call through that
  receiver would be: `::f` bare, `T::m` through the type, `x::m` through
  the variable. A class literal (`Foo::class`) is not one. A property
  reference (`Item::name`) is dropped when no callable carries the name,
  and an `x::m` through an untyped variable binds only through its type,
  never by name fan-out. Kotlin now declares the value-reference signal.

- **C and C++ functions used as values were not references (WS26, gap
  25).** A callback table (`static const struct ops t = { .open =
  my_open, my_close }`, `{ "rad", math_rad }`), an assignment (`o->cb =
  f`, `G_OBJECT_CLASS(k)->dispose = f`), an argument outside the
  registrar verbs (`aeCreateFileEvent(…, handler, …)`), a return, `&f`, a
  cast (`(free_func)f`) and C++ `&Class::m` left the function with no
  incoming reference, so it was reported dead. Under `--dead-code` and
  `--reference-edges` each is now a value reference, bare or through the
  scope written behind `&`. C and C++ have no scope table yet, so a name
  any parameter, declarator or assignment of an enclosing function
  binds, a file- or namespace-scope variable of the file, and a name some
  struct or class of the language declares as a data member are not
  recorded or are dropped before resolution. A qualified name without `&`
  (an enumerator far more often), the arguments of a macro-style call
  (`EXPECT_CALL(x, M)`) and a string are not read. A value-position name
  is never a C → asm FFI call.

- **Ruby methods named by symbol were not references (WS26, gap 25).**
  `items.each(&method(:each_one))`, `obj.method(:m)`,
  `Klass.instance_method(:m)`, the old name of `alias_method :new, :old`
  and of `alias new old`, and ActiveModel's `validate :check_dates` left
  the method with no reference, so it was reported dead. Under
  `--dead-code` and `--reference-edges` each is now a value reference,
  through the receiver written (the core methods are listed in
  `cgg_core::stdlib::RUBY_METHOD_NAMING_CALLS`, the DSL verbs in
  `cgg_core::frameworks::rules::RUBY_SYMBOL_CALLBACK_VERBS`; the other
  Rails callbacks were already rooted by the `rails-callbacks` rule). One
  written at class level credits only its own file's method of that name,
  never every same-named method in the tree. `send`/`public_send` stay
  with the reflection screen, and `respond_to?` and `define_method`'s new
  name are not uses.

- **PHP callables handed to core functions were not references (WS26,
  gap 25).** `array_map('fmt', $xs)`, `usort($xs, [$this, 'cmp'])`,
  `spl_autoload_register([self::class, 'load'])`,
  `array_filter($xs, [Helper::class, 'keep'])`,
  `preg_replace_callback($re, 'cb', $s)`, `set_error_handler('Err::h')`
  and `Closure::fromCallable([...])` left the callable with no
  reference, so it was reported dead. Under `--dead-code` and
  `--reference-edges` each is now a value reference, through the target
  written (`$this`, `self`, `static`, a class, a variable); the functions
  and their callback positions are listed in
  `cgg_core::stdlib::PHP_CALLABLE_ARG_FUNCS`. WordPress `add_action` /
  `add_filter` stay with the `wordpress` rule, `call_user_func(_array)`
  with the reflection screen, a first-class callable (`f(...)`) was
  already recorded as its call, and `is_callable` is not a use.

- **Swift functions used as values were not references (WS26, gap 25).**
  `#selector(tap)`, `xs.map(transform)`, `sorted(by: compare)`,
  `routes.get(use: self.listBuckets)`, `let g = self.handle`,
  `.map(ResourceMatcher.init)`, an assignment and a returned value left
  the function with no reference, so it was reported dead. Under
  `--dead-code` and `--reference-edges` each is now a value reference,
  bare or through `self`, a type or a variable. A key path is not one; a
  name a local binds is dropped through the Swift locals, and a name a
  type declares as a property through `FileFacts::data_members`; an
  `x.m` value through an untyped variable binds only through its type,
  never by name fan-out. A function value with no enclosing callable (a
  property initializer) credits only its own file's callables of that
  name, as Ruby's class-level symbols do. `#selector(C.m(_:))` was
  already recorded as the call it is written as.

- **Dart tear-offs were not references (WS26, gap 25).**
  `onPressed: _handleTap`, `xs.map(parse)`, `addListener(_onChanged)`,
  `final f = obj.method`, `final g = Foo.new`, `Foo.named`, an assignment
  and a returned value left the function with no reference, so it was
  reported dead. Under `--dead-code` and `--reference-edges` each is now
  a value reference, bare or through `this`, a type or a variable
  (`Foo.new` as the construction `Foo(…)`). A name a class declares as a
  field or getter (`FileFacts::data_members`) is a read, not a tear-off,
  bare or through a receiver (`tester.view`); locals are dropped through
  the Dart locals; an `x.m` value through an untyped variable binds only
  through its type, never by name fan-out; and a tear-off in a field
  initializer credits only its own file's callables, as Ruby's and
  Swift's do.

- **Scala method values were not references (WS26, gap 25).**
  `xs.map(parse)`, `.sortWith(compareExecutors)`, `handle _`,
  `obj.m _`, `f andThen g`, a `val` initializer and a returned value left
  the method with no reference, so it was reported dead. Under
  `--dead-code` and `--reference-edges` each is now a value reference,
  bare or through its receiver. A name in a value position is recorded
  both ways: when a parameterless `def` of that name exists, the
  paren-less call stands and the value reference at the same site is
  dropped (`value_refs::prune_paren_less`). `val`/`var`/`lazy val`
  members and class parameters are data (`FileFacts::data_members`), bare
  or through a receiver; an `x.m` value through an untyped variable binds
  only through its type; and a method value with no enclosing callable
  credits only its own file's callables, as Ruby's, Swift's and Dart's do.

- **Lua functions used as values were not references (WS26, gap 25).**
  `pcall(f, …)`, `table.sort(t, cmp)`, `ngx.timer.at(d, handler)`,
  `{ handler = f }`, `{ f, g }`, `metric.set = set`, `local g = M.f`
  and a returned value left the function with no reference, so it was
  reported dead. Under `--dead-code` and `--reference-edges` each is now a
  value reference, bare or through the table written (`M.f`, `obj.f`; a
  method `obj:m` cannot be a value). Names a local or parameter binds are
  dropped through the Lua locals; an `x.f` value through an untyped table
  binds only through what resolves it, never by name fan-out; and a value
  with no enclosing function (a module's returned table) credits only its
  own file's functions, as Ruby's, Swift's, Dart's and Scala's do.

- **Erlang function values were not references (WS26, gap 25).**
  `fun f/N`, `fun m:f/N`, an `{M, F, [A…]}` callback tuple, an
  `{M, F, N}` function-by-arity tuple (`erlang:trace_pattern`, `dbg:tp`)
  and the `M, F, A` arguments of `spawn`/`spawn_link`/`apply`/`proc_lib:spawn*`/
  `timer:apply_*`/`rpc:call` (`cgg_core::stdlib::ERLANG_MFA_CALLS`)
  left the function with no reference, so it was reported dead. Under
  `--dead-code` and `--reference-edges` each is now a value reference of
  one arity: `fun f/N` names only a clause of `f/N` in its own module, and
  a value through a module (`fun m:f/N`, a tuple, a callback argument)
  only a clause of `m:f` of that arity in a module the tree declares. A
  value whose arity no clause has names no function, never one of another
  arity, and `{ok, Name}`-style data tuples and tuples in a pattern (a
  clause head, a `case`/`receive` pattern, the left of `=`) name nothing.
  A bare `{M, F}` names a function only as a call argument, the right of
  `=`, a record field's value or a clause's value — never inside a list,
  a map, a binary or another tuple, where it is a group, a label or an
  event — and its binding is never `high`: a pair of atoms is a callback
  as often as it is a key.
  A value outside any function (a `-record` default) credits only its own
  module's functions, as Ruby's, Swift's, Dart's, Scala's and Lua's do.

- **Objective-C selectors and function values were not references (WS26,
  gap 25).** `@selector(tap:)` — `addTarget:action:`,
  `addObserver:selector:`, `performSelector:`, `respondsToSelector:`,
  `NSTimer … selector:` — and `NSSelectorFromString(@"tap:")` with a
  literal left the method with no caller, and a C function passed by name
  in a `.m`/`.mm` file (`CFDictionaryApplyFunction(d, WriteKeyValues, …)`)
  likewise, so they were reported dead. Under `--dead-code` and
  `--reference-edges` a selector now names the method of that selector on
  every class declaring one (the receiver is chosen at run time): `high`
  when one class does, `medium` for several, refused over `--fanout-cap`.
  A C function value is read as the C plugin reads one, and a bare name in
  an Objective-C file is kept only when it names a C function, never a
  method; an Objective-C method's parameters are variables, and a field a
  C or C++ header declares is data there too. A name the source continues
  with `::` or `(` — Objective-C++'s `ShaderFunctionMTL::Cast(x)`, which
  the grammar splits — is never a value.

- **Groovy method pointers were not references (WS26, gap 25).**
  `this.&m`, `Util.&helper`, `obj.&go` (also inside an argument, as a
  command-expression argument `owner.onFailure this.&onFailure`, and
  curried, `this.&f.curry(x)`) and Groovy 3 `this::m` / `Util::m` left the
  method with no reference, so it was reported dead. The grammar has no
  `.&` operator — it reads `a.&m` as a bitwise `&` or a field access with
  an ERROR node — so a pointer is recognized only where the source
  between receiver and name is exactly `.&`. Under `--dead-code` and
  `--reference-edges` each is now a value reference: through `this` the
  caller's class chain, through a type that class, through a variable only
  its declared type, never fanned out by name; a pointer has no arity, so
  every overload is bound. A `this.&m` in a field initializer credits its
  own file's methods.

- **Zig function values were not references (WS26, gap 25).** A
  function passed (`std.sort.block(T, xs, {}, lessThan)`,
  `std.Thread.spawn(.{}, worker, .{})`), stored (`const h = f`,
  `cb = &Self.f`), returned, or named in a struct or anonymous-struct
  initializer — the comptime vtable `.vtable = &.{ .alloc = alloc, … }`
  above all — left the function with no reference, so it was reported
  dead. Under `--dead-code` and `--reference-edges` each is now a value
  reference: a bare name binds only a declaration of its own file or one a
  file-level alias imports, never another file's function by name, and a
  capitalized bare name (`writeInt(WORD, …)`) only a function the file
  defines (a C extern, `LLVMContextCreate`); a member binds only what the
  `@import` or container lookup finds — through `Self`, a type, an import
  or a container-level declaration, every later segment a type (a
  namespace after an import, `std.debug.print`) — and never falls back to
  a same-named function (`constants.verify`, a constant, binds nothing;
  so does `const replica = fixtures.replica;`). Through a local
  (`t.rows`) a member is a field read and is not recorded. Locals are
  pruned through the Zig locals spec. A value at container level credits
  its own file's functions, or, through an imported file
  (`.free = mod.free`), that file's.

- **Clojure function values were not references (WS26, gap 25).**
  `(map f xs)`, `(swap! a f)`, `(partial f …)`, `(comp f g)`, a bare step
  of `->`/`->>`, `#'f` and `#'alias/f`, `(def handler f)`, `{:handler f}`,
  a vector of components (`[misc/icon-text …]`) and a function returning
  one left the function with no reference, so it was reported dead. Under
  `--dead-code` and `--reference-edges` each is now a value reference;
  `alias/f` and `ns/f` resolve through the `require` alias exactly as
  calls do. Clojure has no locals table, so the plugin drops names bound
  by an enclosing `let`/`loop`/`binding`/`doseq`/`for` (`:let` included),
  `fn`/`defn`/`defmethod` parameters (`:-` schema annotations skipped),
  `letfn`, `deftype`/`defrecord` fields and method parameters, a `with-…`
  macro's vector, and destructuring (`{:keys [f]}`, `[f & more]`); quoted
  data, `case` constants and `ns`/`comment`/`declare` arguments are not
  values. A bare name reaches only its own namespace's var or one the
  `ns` form refers (`:refer [f]`, `:refer :all` or `:use` of a namespace
  outside the standard library), and a value outside any definition
  credits only its own file's functions.

- **Go parameters and locals did not shadow function names (WS27, gap
  27).** A bare call through a Go parameter, receiver, named result,
  `:=`, `var`/`const`, `for`/`range` variable, `if`/`switch` initializer,
  type-switch binding or `select` `case v := <-ch` was matched by name
  against the package's functions: `filter(&v)` with a parameter
  `filter` bound the package's `filter` at `high`, and `init(node)` with
  a parameter `init` reached the package's `init`. Go now has a locals
  table (`cgg_lang::locals`): a binding is in scope from the end of its
  own statement to the end of its block, case clause or
  `if`/`for`/`switch` (a type-switch binding from after its value), so
  `x := x()` still calls the function, and the parameters of a
  `func(x T)` type are not bindings. Such a call is now
  `shadowed-by-local`. A `name := func(…) {…}` closure is visible by name
  only inside its function, and a call through the local binds the
  closure its own declaration defines: tests that each declare
  `check := func…` no longer fan out to every test's `check`. The WS26
  Go value-reference filter, which dropped any name bound anywhere in the
  enclosing function, is replaced by the same table, so a closure named
  as a value (`handler := func…; return interceptor(…, handler)`) or a
  function named before a sibling block's local of that name is a
  reference. A receiver headed by a local is no longer read as the import
  of the same name (`http := initFakeHTTP(); http.Register(…)` beside an
  import of `net/http`), except where type propagation rewrote it to the
  local's declared type, headed by that type's package (`pubsub
  pubsub.PublishSubscriber`).

- **Go values made by a call of the calling package were untyped, and a
  receiver typed from the signature could be read as a parameter (WS27
  follow-up).** `cron := getCronMap(…); cron.Start()` and
  `getCronMap(…).Start()` were matched by name against every workspace
  `Start`, though `getCronMap` declares it returns a dependency's
  `*cron.Cron`. A value made by a bare call of a function of the calling
  package (`x := f(…)`, `x, err := f(…)`, `f(…).M()`) now has the type
  that function declares it returns: a method of the package's own type
  (`r, _ := NewClient(); r.Do()` binds `Client.Do`, not a mock's `Do`), a
  type of another workspace package through the function's imports, or
  outside the tree (`external-module`). Only when some Go function of
  that name declares a result; never for a predeclared function
  (`make`, `new`), a parameter or local called as a function value, or a
  `v := NewFoo()` of one name, which keeps its `Foo` reading. And every
  Go receiver type propagation rewrote from a declaration now heads with
  the type's package: `g *common.Generator` in a function with a
  parameter `common` is the package's `Generator` again (a parameter is
  not in scope in the signature its type is written in).

- **C# parameters and locals did not shadow method names (WS27, gap
  27).** A call through a C# parameter (`Action next` then `next()`), a
  `foreach` variable, a pattern variable, an `out var` or a lambda
  parameter bound the calling class's method of that name at `high`,
  and a local or parameter named in a value position was read as a
  method group (`return SchemasCollection;` with a local
  `SchemasCollection`). C# now has a locals table: parameters of
  methods, constructors, operators, indexers, accessors, local
  functions, lambdas (`x => …` too) and anonymous methods, `params`
  arrays included; `var`, typed and `using var` locals and
  deconstructions; `foreach`, `for`, `using (…)`, `fixed` and `catch`
  variables; pattern variables (`is T t`, `case T t`, property and
  positional designations) and `out var`; query range variables
  (`from`, `let`, `join`, `into`). A declaration is in scope after its
  declarator; a pattern or `out` variable in an `if` condition or an
  expression statement is in scope to the end of the enclosing block
  (`if (!(o is Foo f)) return; f.M();`), one in a loop, `using` or
  switch section only there. A local function's name binds in its
  block, so a call or method group through it is that local function
  (two methods each declaring a local `T` no longer fan out to both).
  Locals typed from a call's declared return type keep their types.

- **C parameters and locals did not shadow function names (WS27, gap
  27).** A call through a C function-pointer parameter (`int
  (*compare)(…)` then `compare(a, b)`), a block-scope or `static`
  function-pointer variable or a `for` init declaration bound a
  same-named function of the tree, at `high` where the name was unique.
  C now has a locals table: a function's parameters (a K&R identifier
  when a K&R declaration types it), in scope over the definition, and
  each declarator of a block-scope declaration (arrays, pointers,
  function-pointer variables, `static` locals, `for` init
  declarations), in scope from the end of its declarator to the end of
  its block or `for`. The parameter names inside a function-pointer
  declarator, a block-scope prototype and a parenthesized name with no
  `*` (`int (f)(int);`, `STDMETHOD(Name)(…)`) bind nothing, nor does a
  declaration the parser recovered from an error; file-scope
  declarations are not locals. A function-like macro expands before
  any scope applies, so `pick(x)` beside a parameter `pick` still calls
  the macro. The WS26 value-reference filter in `c_values.rs` no longer
  binds C parameters and declarations over their whole function (the
  table prunes them where they are in scope); names a function assigns
  to and file-scope variables are still skipped there. C++ and
  Objective-C keep the old filter.

- **A C function named as a value was dropped whenever any struct of the
  tree had a field of that name (WS27 follow-up).** The WS26 rule that
  a bare C name declared as a field is data was tree-wide: musl's
  `__clone(…, start, …)` and `.sa_handler = handler` did not count
  because some other struct of the tree has `start` and `handler`
  fields, and GObject-style tables (`iface->shutdown = shutdown;`,
  `allctr->check_block = check_block;`) never counted. In C a bare value
  is now data only when a struct the file can see (the file itself or
  its `#include` closure) declares that field and the file does not
  define the function itself, or when only an unrelated struct declares
  it and no function of that name is visible to the file. C++ and
  Objective-C keep the tree-wide reading until their locals are in the
  table. A local declared after a parse error in its initializer
  (`struct Curl_easy *dep = va_arg(param, struct Curl_easy *);`) binds
  again; only a declarator after the error is distrusted.

- **C++ parameters and locals did not shadow function names, and C/C++
  type names were read as function values (WS27).** A call through a
  C++ parameter (`F write` then `write(…)`, a comparator `cmp`), a
  lambda held in a local (`auto usage = [&] {…}; usage();`), a lambda
  parameter or init-capture, a structured binding, a range-for variable,
  an `if`/`switch` initializer or a `catch` parameter bound a same-named
  function or method of the tree. C++ now has a locals table, read by
  the C walk: parameters (default-valued and parameter packs included),
  lambda parameters and init-captures (a plain capture names the
  enclosing variable), block declarations with structured bindings and
  references, range-for, `if`/`switch` initializers, `while` conditions
  and `catch`; template parameters are not locals. In a function body
  `AXTree tree(state);` (the most vexing parse) is a variable, and an
  ALL-CAPS object-like macro alone on the line before a statement
  (`_LIBCPP_SUPPRESS_DEPRECATED_PUSH` then `install(…);`) does not make
  the statement a declaration. The C++ part of the WS26 whole-function
  filter in `c_values.rs` is replaced by the table for declarations;
  parameters still bind there over their whole function as well, since
  where macros defeat the parse (`ASMJIT_INLINE_*`, `_LIBCPP_*`) a
  constructor's parameter list survives while the declarator chain the
  table follows does not. C++ fields stay the
  language-wide reading: scoping them by the include closure, as C does,
  measured ~200 wrong references where macros defeat the parse of
  fields and parameters. In C, C++ and Objective-C a
  type keyword or standard type (`va_arg(ap, int)`, `size_t`), a name
  followed by another (`DWORD flags` in a misparsed prototype) and a
  `typedef` or struct/union/enum/class tag the file or its `#include`
  closure declares are types, never function values.

- **Groovy parameters and locals did not shadow method names (WS27, gap
  27).** A bare call through a Groovy parameter (`Closure<?> spec` then
  `spec()`, an untyped `handler` then `handler(9)`), a closure parameter,
  a closure's implicit `it`, a `def` local holding a closure (`def
  factory = { … }; factory()`), a `for` variable, a `catch` parameter or
  a multiple assignment (`def (a, b) = …`) bound the calling class's
  method of that name at `high`, or a same-named method of another class
  by name. Groovy now has a locals table: parameters of methods,
  constructors and script functions (untyped ones included), closure
  parameters in every shape the parser gives them (`{ a, b -> }`,
  `{ String s, int n -> }`), Groovy 3 lambda parameters, `def` and typed
  locals (in scope from the end of the statement, past continuation
  lines such as a multi-line ternary, to the end of the block), classic
  `for` initializers, `for (x in xs)` / `for (T x : xs)`, `catch`,
  try-with-resources and `def (a, b) =`. A closure with no parameter
  list binds `it` only where it stands as a value (an argument, a
  trailing closure, an initializer). What the parser reads as a
  declaration but is not one binds nothing: a command expression
  (`succeeds tasks(':app')`), a method header it lost, words of a
  multi-line string it read as code, or a declaration with an ERROR of
  its own. A script's own `def x = …` is in scope in the script body and
  its closures, not in its methods or classes, and only in a file that
  declares no type. Fields are members, not locals: a `def` field
  holding a bare call's result (`def configurationCache =
  newConfigurationCacheFixture()`) now types its name, as a guess, in
  every method where no local or parameter of the name is in scope. A
  chain continued on a new line (`builder\n  .commandLine(x)`), which
  the parser reads as a bare call, is recorded as a method call.

- **R parameters and locals did not shadow function names (WS27, gap
  27).** A call through an R parameter (`function(fun) … fun(x)`, a
  labeller passed in), a local holding a function or an unknown value,
  or a `for` variable bound a same-named function of the tree at `high`.
  R now has a locals table: parameters of `function(…)` and `\(…)`
  lambdas, in scope over the function, and inside a function body a
  variable assigned with `<-`, `=` or `->` or by `assign("x", …)` with a
  literal name and no environment argument, and a `for` variable, each
  in scope from the end of its assignment (a `for` variable from the
  end of its sequence) to the end of the function: R scopes locals by
  function, not block, and a nested function sees them. `<<-` and `->>`
  assign an enclosing or global binding and a top-level assignment is
  the file's, so none is a local. R resolves a call `f()` to a function
  binding only, skipping any other, so a binding known to hold something
  else shadows nothing: a local assigned a literal number or string, a
  parameter whose default is a number, string or logical (`writeType =
  TRUE`; a `NULL` default, how an optional function is written, still
  shadows), and a binding of a call of its own name (`tz_global =
  tz_global()`, `x <- x()`), which holds that function's result. A
  local function (`g <- function…` inside a function) binds its own
  definition.

- **Julia parameters and locals did not shadow function names (WS27,
  gap 27).** A call through a Julia parameter (`template::Function` then
  `template(item)`, `f` handed to a router or renderer), a lambda or
  `do`-block parameter or a local holding a function bound a same-named
  function of the module at `high` or by name. Julia now has a locals
  table: parameters of `function …`, macros, short-form methods (`f(x) =
  …`), lambdas (`x -> …`, `(x, y) -> …`) and `do x … end` blocks
  (positional, optional, keyword after `;`, varargs `xs...`, typed
  `x::T`, destructured `(a, b)`), each from the end of its own
  declaration, so its default still sees the module's function
  (`params::Dict = params()`); `where T` type parameters are not
  values. Inside a function, a variable assigned with `=` (`x`, `x::T`,
  a tuple) or declared `local`, and a local function, are in scope from
  the end of the statement (a local function from its start) to the end
  of the innermost `for`, `while`, `let`, `try`, `catch`, comprehension,
  lambda or function (`if` and `begin` open no scope), unless the
  function declares the name `global`; `for` variables after their
  iterable, comprehension and generator variables, `let` bindings and a
  `catch e` variable are bound anywhere. A module-level assignment is a
  global, not a local. A local holding a literal number or string
  shadows too: Julia has no function-only lookup, so a call through it is
  an error, never the function.

- **Haskell bindings did not shadow function names (WS27, gap 27).** A
  call through a Haskell argument pattern (`maybeUpdate (Just x) f = f
  x`, a `checkSig` or `setter` passed in), a lambda pattern, a `case`
  alternative, a pattern guard or a `do` bind bound a same-named
  top-level function of the tree, at `high` where the name was unique.
  Haskell now has a locals table: a clause's argument patterns over the
  clause (guards, body and its `where`); `where` bindings over the whole
  clause they hang off; an expression `let … in e` over the whole `let`
  (it is recursive); a `do`-`let` from its statement and a `p <- e` bind
  from its end to the end of the `do`; list-comprehension generators and
  `let`s over the head expression and from the qualifier on; lambda and
  `case`/`\case` alternative patterns over their alternative; and a
  pattern guard from the guard to the end of its right-hand side.
  Patterns bind through as-patterns, constructor applications, tuples,
  lists, records (`R{f = x}`, a pun `R{f}`), bang, lazy and infix
  patterns; constructors, field names, types and top-level declarations
  never do. A `where` function with a top-level twin keeps binding the
  `where` one.

- **Clojure parameters and locals did not shadow function names (WS27,
  gap 27).** A call through a Clojure parameter (`(defn test-fold [fold
  op] … (fold es))`), a destructured key, a `let`, `for`, `catch` or
  `letfn` binding bound a same-named function of the namespace at
  `high`. Clojure now has a locals table (`binding_spans` in the Clojure
  plugin), the one record of its bindings: the WS26 value filter now
  reads it instead of keeping its own list. `fn`/`defn`/`defn-`/
  `defmacro`/`defmethod` parameters bind over their arity's body (every
  arity, `&` rest, vector and map destructuring: `:keys`/`:strs`/`:syms`,
  `::keys` and `:ns/keys` too, `:as`; never an `:or` default or a schema
  after `:-`); the `fn` self-name, method parameters of `deftype`/
  `defrecord`/`reify`/`proxy`/`extend-*` and `letfn` specs, and type
  fields bind over their method; `letfn` names over the whole `letfn`;
  `let`/`loop`/`doseq`/`for` (`:let`)/`when-let`/… bindings from the end
  of their init; another `with-…` vector's own symbols over the form; and
  a `catch` binding over its clause. `binding`, `with-redefs` and any
  `…-redefs` macro rebind vars and bind no local, so `(binding [f g]
  (f))` still calls the var `f` and their inits are function values
  (until now a `with-…` vector hid every symbol in it, inits included).
  Inside a syntax-quote the code a macro generates names vars: a macro's
  parameter is in scope there only under `~`. A qualified call (`ns/f`)
  is never shadowed.

- **Nix parameters and `let` bindings did not shadow function names, and
  same-named local functions of one file were ambiguous (WS27, gap
  27).** A call through a Nix lambda parameter (`f: … f x`), a formal
  (`{ renderAttrs, ... }: renderAttrs …`) or a `let` value bound a
  same-named function of the tree, and an `inherit (lib) optionalString;`
  local bound another module's own `optionalString`. Nix now has a
  locals table: a lambda's parameter, formals and `@` name over the whole
  lambda (body and defaults; a file whose top level is a lambda binds
  `pkgs`, `lib` … over the file); a `let`'s bindings, `inherit x;` and
  `inherit (s) x;` included, over the whole `let` (recursive); and a `rec
  { … }` set's attributes over the set. `inherit (import ./f.nix …) x;`
  is another name for that file's `x` and keeps its edge; plain attrset
  keys, top-level bindings and `with e;` (dynamic) bind nothing, and a
  selected call (`lib.f x`, `pkgs.foo`) is never shadowed. Nix also
  joins lexical narrowing: a function defined in a `let` inside another
  is visible by name only there, so two functions each with their own
  `let hasSpace = …` (or `su`, `indentAll`) bind their own instead of
  being refused as `ambiguous-in-file`.

- **Starlark parameters and locals did not shadow function names, and
  same-named nested `def`s of one file were ambiguous (WS27, gap 27).**
  A call through a Starlark parameter (`def _run(ctx,
  write_extra_action): write_extra_action(…)`), a `lambda` parameter, a
  local or a `for` target bound a same-named function of the file at
  `high`. Starlark now has a locals table: a `def`'s or `lambda`'s
  parameters (defaulted, keyword-only, `*args`, `**kwargs`) from the end
  of the parameter list, so a default still sees the module's function;
  inside a `def`, the names its body assigns (unpacking and `+=`
  included), its `for` targets and nested `def`s, over the whole body
  (Starlark makes a name assigned anywhere in a function local to all of
  it); and comprehension variables over their comprehension. Module-level
  names, `load()` names and keyword-argument names bind nothing.
  Starlark also joins lexical narrowing, as Python has it: a nested `def`
  is visible by name only in its function, so a call to it and a call to
  the module's same-named function each bind their own instead of being
  refused as `ambiguous-in-file`.

- **Solidity parameters and locals did not shadow function names (WS27,
  gap 27).** A call through a function-typed Solidity parameter
  (`function() view returns (uint48) clock` then `clock()`) or local bound
  a same-named function of the tree at `high`. Solidity now has a locals
  table: the parameters and named returns of functions, modifiers,
  constructors, `fallback` and `receive` over the definition (a
  constructor's base arguments see them); never a function type's own
  parameters, an event's or error's; a block-scope declaration (tuple
  declarations included) from the end of its statement to the end of its
  block, a `for` initializer over the loop, `try … returns (T x)` names
  over the success block and `catch` parameters over their clause.
  State variables are members, not locals, and a member call (`x.f()`)
  is never shadowed. Inline assembly is not read: its calls are not
  recorded.

- **F# parameters and locals did not shadow function names (WS27, gap
  27).** A call through an F# parameter (a code-fix provider's
  `getParseResultsForFile`, a React setter `setArcFile`, a callback
  `rmv`), a `fun` or `match` pattern, or a local holding a function
  (`let check = check true`, `let interpret = interpretCardProgram (…)`)
  bound a same-named function of the tree, at `high` where the name was
  unique. F# now has a locals table: the parameters of a `let` function
  and of a member (curried and tupled, typed, `?opt`, patterns) and a
  member's self identifier, over the definition; `fun` patterns over the
  lambda; `match`/`function`/`try … with` rule patterns over their rule,
  `when` guard included; inside a function or expression, a `let`
  (`let!`, `use`, `use!` too) from the end of the binding to the end of
  its `in` body, a `let rec` from its own start; and `for` loop
  variables. Module-level `let`s and a class's own `let`s are members,
  not locals; a capitalized pattern head is a union case or active
  pattern; a qualified call (`Module.f x`, `x.M()`) is never shadowed. A
  nested `let` function keeps binding itself, as positional shadowing
  had it.

- **Fortran array elements, dummy procedures and statement functions were
  read as calls of same-named functions (WS27, gap 27).** A Fortran
  array element `a(i)` reads like a function reference, so a local array
  (`logical, allocatable :: finished(:)` then `finished(i) = …`), a
  character substring (`fullpath(1:n)`), a dummy procedure (`call
  collect(testsuite)` with `procedure(collect_interface) :: collect`) or
  a statement function bound a same-named function of the tree, at
  `high` where the name was unique. Fortran now has a locals table, its
  names lowercased since Fortran is case-insensitive (the resolver folds
  a Fortran call's name to match). Over the whole program, function or
  subroutine, its `contains` included: dummy arguments, the result
  variable (`result(r)`, else the function's own name), every variable
  the specification part declares (type declarations, `dimension`/
  `allocatable`/`pointer`/`target` statements, `common` members,
  procedure pointers), and a name assigned through an argument list
  (`a(i) = …`, a statement function `sf(y) = …`); a `block`'s
  declarations over the block, `associate` names and `do concurrent`/
  `forall` indices over their construct. A non-pointer `procedure(iface)
  :: p` or `external :: p` names an external procedure and stays a call;
  interface bodies, derived-type components and module variables are not
  locals.

- **F# functions with a return-type annotation, and every `and` binding
  after the first, were not callables (WS26b).** The F# grammar reads
  `let f (x: T) : R = …` as a value pattern rather than a function
  declaration, and the plugin read only the first binding of `let rec f …
  and g …`, so `g`'s body was attributed to `f` and both shapes left
  their callees unreachable. Each binding of a `let` is now its own
  callable, spanning its `let` or `and` to the end of its body: a
  `function_declaration_left`, and a value pattern that is a lowercase
  name applied to argument patterns (the shape a return-type annotation
  or an attribute on an `and` binding produces). A value (`let x = …`,
  `let f = fun …`, `let (a, b) = …`) is still not a callable, and the
  F# locals table reads every binding's parameters the same way.
- **F# calls inside an operator expression were lost (WS26b).** The F#
  grammar reads `xs |> f a` as `(xs |> f) a` and `x + g y` as
  `(x + g) y`; the call's head was an operator expression, so no call
  was recorded. Application binds tighter than any operator, so the
  callee is now the operator's right operand — unless what it is
  "applied" to is a block the grammar folded in (`while i < s.Length do
  …`), which is no call.
- **OCaml, Haskell and F# functions used as values were not references
  (WS26b, gap 25).** `List.map f xs`, `xs |> f`, `f @@ x`, `map f xs`,
  `f <$> x`, `m >>= f`, `f . g`, a record field's value (`{ handler = f
  }`, OCaml's punned `{ M.encode; decode }`), list, array and tuple
  elements, and the value a binding returns (`let handler = f`, `where
  h = f`) left the function with no reference, so it was reported dead.
  Under `--dead-code` and `--reference-edges` each is now a value
  reference, recorded the way the call would be (OCaml's value path as
  written, Haskell's bare name, F#'s `f` or `M.f`), never the head of an
  application, a constructor, a Haskell type or pattern variable, or an
  F# member read through a variable (`x.Length`). F# operands are read
  only for the operators that take functions (pipelines, composition,
  the monadic and applicative combinators): `=` is also a named argument
  (`Foo(key = v)`). Names a parameter or local binds are dropped through
  each language's locals table, which for OCaml now includes punned
  record fields in patterns (`{ handler; _ } -> handler x`, also a
  call through a local before). A binding these plugins record as a
  callable but that holds data (OCaml `let name = …` and Haskell `limit =
  …` with no parameter and no lambda) is a data member: a value naming it
  reads it and is dropped. A local function — a `let`/`where` definition
  inside another — is the local that names it, so naming it is a
  reference to it. A value outside any callable credits every callable
  of its name, not only its file's: OCaml, F# and Haskell bring
  module-level names in by `open` and `import` (scoping them to the file
  only added 61 `medium` findings and removed none).
- **Go methods that implement an interface were reported dead (WS31).**
  A Go type satisfies an interface by having its methods, with no
  `implements` to read, so a call through an interface value reached at
  most the interface's method declaration, and the concrete methods it
  runs had no caller. cgg now reads Go method sets
  (`cgg_resolve::go_iface`): an interface's declared methods plus those
  of the interfaces it embeds, and a named type's value- and
  pointer-receiver methods plus those promoted through its embedded
  fields, keyed by package directory, with qualified embeds found through
  the file's imports and standard-library ones (`io.Reader`, `error`) in
  `cgg_core::stdlib::GO_STDLIB_INTERFACES`. A type satisfies an interface
  when it has every method by name and, where both signatures show it,
  by parameter count. Under `--dynamic-dispatch` (and so under
  `--dead-code`) each interface method declaration gets a `dyn` edge to
  the same-named method of every satisfying type, as Java's and
  Python's do; the default graph is unchanged. Under `--dead-code` only,
  a method call the resolvers left unresolved (an interface-typed field,
  `s.driver.Get(k)`, is never typed) also reaches the declaration of
  each in-tree interface of that method name in the calling package or
  a package it imports, so a live call keeps the implementations live.
  An interface that only repeats a standard-library one (a local
  `stringer`) fans out to nothing: every type with a `String` method
  satisfies it. A method whose type satisfies a standard-library
  interface (`fmt.Stringer`, `sort.Interface`, `sql.Scanner`, …) carries
  `implements-external-contract` instead.
- **Calls bound the wrong overload in C#, Kotlin, Swift and TypeScript,
  and a C# or Kotlin call through a type bound one arbitrary overload
  (WS28).** C# recorded a call's argument count only for constructions,
  and Kotlin and TypeScript not at all, so a call reached every overload
  of its name whatever it passed; a typed cross-file lookup kept one
  member of an overload set, chosen by indexing order, sometimes at
  `high`. Every C#, Kotlin and TypeScript call now records its argument
  count (C# named arguments one each; a Kotlin trailing lambda one; a
  Kotlin or TypeScript spread leaves it unknown), and the three join
  `OVERLOAD_ARITY_LANGS`. `accepts_arity` reads a C# extension method's
  `this` parameter (the receiver, or the first argument of a static
  call), Kotlin `vararg`, TypeScript optional `x?:`, rest parameters and
  `this:` (which takes no argument), besides the defaults and varargs it
  read before. Swift calls also record their argument labels
  (`RefRecord::arg_labels`), which pick among same-count initializers
  and methods (`init(count:)`, `init(data:)`; defaults skipped, a
  variadic taking the unlabeled arguments after it, a trailing closure
  the next parameter it must fill). A typed C#, Kotlin or TypeScript
  lookup reads the whole overload set even when the count is unknown,
  as Swift and Groovy already did. Narrowing still never empties a set.
- **A cross-file call narrowed to one overload by its argument count
  stayed `medium` (WS28).** The certainty check counted an overload set
  — one qualified name, several callables in one file — as copies of a
  name, the way it counts a vendored module, so a Java, Scala, C++, C#,
  Kotlin, Groovy, Swift or TypeScript call resolved to the one overload
  that takes its arguments was never `high`. With the count known, an
  overload set is one callee: a single survivor is `high` when the
  lookup is otherwise certain. Copies of a qualified name in several
  files still are not.
- **A type whose methods the code enumerates by reflection had them
  reported dead at `high` (WS28b).** The reflection screen read only a
  member looked up by a literal name (`GetMethod("M")`); a type handing
  all its methods to reflection (`typeof(T).GetTypeInfo().DeclaredMethods`,
  how Serilog's key-value settings find their configuration methods)
  left them with no screen, and once WS28 dropped the wrong-overload
  edges that had kept them live, 5 were reported dead at `high`. A
  reflective enumeration of a type the code names — C#
  `typeof(T).GetMethods()`/`GetMembers()`/`GetRuntimeMethods()` and
  `typeof(T).GetTypeInfo().DeclaredMethods`/`DeclaredMembers`, Java
  `T.class.getDeclaredMethods()`/`getMethods()`, PHP
  `get_class_methods(T::class)` and `(new
  ReflectionClass(T::class))->getMethods()`, Ruby `T.instance_methods`
  and its visibility variants, Python `inspect.getmembers(T)`
  (`cgg_core::stdlib::MEMBER_ENUMERATION_APIS`) — now puts every method
  `T` declares under the `reflection` screen, capped at `medium` and
  never an edge. A value's type (`o.GetType()`, `getClass()`) is never
  read, and inherited members are not screened.

### Performance

- **Release measurement vs 0.11.0** (`scripts/compare-release.py`,
  `--jobs 1`, 282 repositories, paired): total 271.6 s → 281.1 s
  (+3.5%), median per repository +3.4%, 85 faster. This is not
  like-for-like: 0.11.1 extracts 6.5% more callables and resolves 10.8%
  more edges (recovered Groovy methods, F# definitions, value references
  in 15 more languages, Go interface links under `--dead-code`), so most
  of the delta is the cost of that work rather than overhead. Machine
  load was not recorded by the run; the host also serves standing GPU
  inference processes (load average 5–8 when this entry was written).
- **One repository is over the max(10%, 1 s) runway:** `groovy-gradle`,
  6.93 s → 8.18 s (+18%). WS30 now parses Gradle's Spock specifications
  instead of discarding them as ERROR nodes: 18,952 → 44,425 Groovy
  callables and 23,836 test entries, i.e. 2.3× the Groovy code analyzed.
  Known cost, kept.
- **`--dead-code`:** each workstream was timed paired against its own
  baseline (full corpus, or every repository containing the languages it
  changed); none exceeded the max(20%, 5 s) runway. The largest moves
  were Metabase 53.3 → 56.1 s and Gradle 42.6 → 44.7 s (WS28 overload
  narrowing) and pandoc 2.9 → 4.7 s, Concordium 3.3 → 4.8 s (WS26b
  reference edges). `dart-flutter`, `hcl-terraform-aws`, `scala-spark`
  and `zig-zig` exceed the 60 s per-repository cap under `--dead-code`
  at `--jobs 1` on both 0.11.0 and 0.11.1.
- **Tests and hook:** `cargo test --workspace` (already built) 12.8 s;
  the pre-commit hook, including the release build, 73 s.

### Compatibility

The default graph changes (full corpus, 283 repositories, none excluded):

- 10,381 edges move `high` → `medium`: 6,417 through a guessed receiver
  type, 1,417 to a nested function not visible at the call, the rest
  through an import whose name another file also carries (`.pyi` stubs,
  vendored copies), an include that names several files (Clojure, CMake)
  or an anonymous subclass's receiver (Java).
- 19,483 move `medium` → `high`: 19,471 Kotlin calls through a property
  whose declared type is now read as declared (46 read across 11
  repositories, all to the declared type's member), 12 Lua calls bound
  through the file a `require` names.
- 8,315 edges are removed (660 `high`): calls through closure parameters
  and Lua file-scope locals (`local fmt = string.format`) now
  `shadowed-by-local`, include bindings to the wrong copy, Kotlin duck
  fan-out decoys and wrong same-file self-calls replaced by the
  property's type, and receivers no longer typed by another language's or
  a disagreeing function's return type.
- 10,458 edges are added (1,235 `high`): 832 Kotlin calls to the declared
  property type's member; 364 Lua calls bound through the required
  module — its returned table's fields, member aliases, and `log(…)` on a
  required logging module reaching its `_M.log`; and the include's own
  copy in Erlang, Dart and Bash.

No dead-code finding changes confidence.

WS20 (dead-code fixes; full corpus, 283 repositories, none excluded):

- The default graph gains 5,546 `low` framework-entry edges and no other
  change: gtest (5,255 cases and 77 fixture hooks), libFuzzer (102
  entry points) and 112 XCTest cases in Objective-C test files now
  classified as such. The JSON `attributes` of overriding members in
  Kotlin, Swift, Scala, TypeScript, Dart and C++ now include `override`
  (`@override` in Dart).
- Under `--dead-code`, 7,001 findings leave the report (6 `high`, 6,675
  `medium`, 320 `low`: gtest/libFuzzer roots and the code they reach,
  Groovy, Objective-C, Perl, Zig, Clojure, Lua and Bash test files, Rust
  `#[cfg(test)]` code) and 3 move `high` → `medium` (Python async
  overrides). 26 are newly reported, none `high`: 8 PowerShell `Test-*`
  functions (`low`), 16 callables named `Tester…`/`Testable…`/
  `Testimonials`/`TestsFor…` and Go `Fuzzy…` functions and their callees,
  previously rooted as tests by name, and 2 Go methods whose only call is
  after a `return`.
- In a `--dead-code` run, an edge from an unreachable call site is
  `medium`.

WS21 (constructions and delegation; full corpus, 283 repositories, none
excluded):

- The default graph gains 108,034 edges (70,619 `high`), every one to a
  constructor or, for Ruby `super`, a base's member: PHP 64,609, C#
  21,591, Java 13,315, Swift 3,361, C++ 1,641, TypeScript 1,333, Ruby 803,
  Objective-C 862, JavaScript 451, Solidity 67, PowerShell 1.
- 244 `medium` edges are removed: 243 Python `super().__init__()` calls
  bound to every same-named base class in the tree, now only the calling
  file's (or the nearest) copy, and one Ruby construction bound to a
  same-named class of another namespace.
- Under `--dead-code`, no `high` finding changes. At
  `--dead-code-confidence low`, 10,545 findings leave the report (8,026
  constructors: PHP 4,015, Java 1,810, C# 1,320, Swift 376, C++ 274,
  Objective-C 122, TypeScript 54, JavaScript 48, Solidity 6, PowerShell 1;
  2,519 callables reached only through them); 279 move `medium` → `low`,
  2 `low` → `medium`, and none are newly reported.

WS22 (callable extraction; full corpus, 283 repositories, none excluded):

- 54,226 edges to bodiless declarations are removed from duck-typed
  fan-out (15 `high`): Java 36,313, Go 11,057, C++ 2,318, Kotlin 2,035,
  C# 1,188, Rust 775, Groovy 303, PHP 238, Solidity 51. Without the
  declarations, 14,551 call sites that were refused as
  `fanout-cap-exceeded` now fan out (about 48,000 `medium` edges, Java
  33,877, Go 8,290, Kotlin 2,673, C++ 2,587). No site in these languages
  is newly refused.
- 22,134 edges reach the new Groovy, Scala and F# constructors (10,464
  `high`); 11,204 callables are added (Scala 8,670, Groovy 2,407, F# 127).
  Constructions of a type with no constructor node in the tree (an
  outside class, a Scala class without a parameter list) are now
  recorded as unresolved sites: Scala 105,293, Groovy 10,765.
- 5,786 JS/TS edges are added from or to class-field methods (3,275
  `high`; 2,555 new callables), and 308 JS/TS call sites that bound by
  name are refused as `fanout-cap-exceeded` because the new methods add
  candidates.
- 1,323 Objective-C edges are added from plain C calls (1,129 `high`, 667
  of them into C++ headers the file imports). 15 Objective-C functions
  are renamed (`f(args)` → `f`), and their edges move with them; 14 C
  header prototypes of such functions are now absorbed by their bodies.
- 2,129 Java, Kotlin and Groovy edges move `high` → `medium` (calls
  through a variable named like an imported package), 202 Scala edges
  `high` → `medium` (a call into an abstract overload of the caller's own
  trait now keeps that declaration), 99 edges `medium` → `high`. 170 Scala
  `high` edges rebind from an implementation to the caller's own trait
  declaration; 51 Scala sites whose every concrete candidate rejects the
  argument count are refused instead of fanned out.
- Under `--dead-code`, 240 Objective-C C functions leave the report (all
  `medium`), no finding becomes `high`, one `high` finding moves to
  `medium`, and one leaves the report through a new `medium` fan-out edge.

WS23 (receiver typing; full corpus, 283 repositories, none excluded):

- 20,957 edges move `medium` → `high`: Go 16,342, Java 2,136, TypeScript
  937, C++ 450, Dart 426, JavaScript 314, Groovy 242, Swift 95, C# 15. 11
  Groovy edges move `high` → `medium` (an overload set of two survivors
  that used to bind one arbitrary member).
- 19,181 edges are added (11,862 `high`: Go 8,007, Java 2,656, TypeScript
  503, Dart 453, C++ 160): calls on a typed Go receiver or parameter, on a
  call's declared result, and on a constructed or annotated JS/TS local.
- 28,007 edges are removed (6 `high`, each a coincidental or wrong-package
  guess replaced by the declared type's member): by-name fan-out decoys
  now bound to the declared type (Go 11,987, Java 6,275, Groovy 3,775,
  TypeScript 2,230, Swift 1,721, Dart 954), overloads the argument count
  rules out, sites whose declared type is a builtin or outside the tree
  (`new FileReader()`, a Go func-typed field) now unresolved, and calls
  over the same-named-class cap (all 438 removed C# edges, mostly class
  copies across samples).
- No dead-code finding changes.

WS24 (framework and harness parity; full corpus, 283 repositories, none
excluded):

- 133,484 JS/TS callables are added (TypeScript 98,782, JavaScript
  34,702): one per test-block callback. 469,799 edges are added: 336,918
  from those callbacks to what they call (186,301 `high`), whose sites
  were `no-enclosing-callable` before (98,341 fewer unresolved sites), and
  132,855 `low` harness entry edges (vitest 56,119, jest 32,762, mocha
  31,992, js-test-globals 8,661, playwright 3,190, node-test 131). Kotlin
  gains 26 entry edges (`@Parameters` data sources, content providers);
  most of its new rules mark roots without an edge.
- 9,731 edges are removed. 7,178 are `low` entries of the wrong JVM
  harness (Java: TestNG 6,135, JUnit 426, Caliper 341, Cucumber 172,
  junit-sources 39; Kotlin JUnit 65). Every target but one keeps its own
  harness's entry; the exception is an AspectJ `@Before` advice that JUnit
  had claimed. 2,553 JS/TS edges from a function enclosing a test
  block move to the block's callback, or rebind to the nested helper of
  the caller's own `describe` block (74 `medium` → `high`).
- Under `--dead-code`, 26,896 findings leave the report (TypeScript
  22,348, Kotlin 2,631, JavaScript 1,917): code reached only from tests,
  now `only-used-by-tests`, and Kotlin Android, Spring and lifecycle
  members now rooted. 457 are newly reported, none `high` (TypeScript 350,
  JavaScript 105, Java 2). 404 are production callables that a call inside
  a test callback rooted by name as a module-level invocation; that call
  now has a caller and stays an unresolved site, so the finding carries
  `name-matches-unresolved-site`. 51 are their callees. The Java two are
  an AspectJ `@Before` advice that a test harness had rooted, and a member
  of Gradle's own annotation package.

WS25 (detection, stdlib and reflection screens; full corpus, 283
repositories, none excluded):

- 2,575 files are newly analysed: 2,182 `CMakeLists.txt` (2,181 parse
  without errors), 337 Starlark `BUILD`/`WORKSPACE`/`BUCK` (all parse)
  and 56 Ruby `Gemfile`/`Rakefile`/`config.ru` (all parse). 12 files
  that only a substring match made Bash (Tcl, fish, Thrift and
  `nix-shell` scripts) are no longer analysed, 3 `pwsh` scripts are
  PowerShell and 2 `nix-shell` `.py` scripts Python.
- The default graph gains 154 edges (124 `high`), all from those files:
  CMake 106, Ruby 42, Python 6. 7 `medium` CMake edges are removed: calls
  of the built-in `add_test` bound by name to a test's `macro(add_test)`.
- About 31,000 call sites move from the audit's external bucket to the
  stdlib bucket (PHP 19,685, Clojure 6,838, Rust 3,300, C++ 711, Perl
  310, R 165, Kotlin 3), and under `--include-external`/`--include-stdlib`
  their exit edges move from `<external>` to `<stdlib>` with them; nothing
  moves the other way. With the new manifest, 35,141 CMake built-in
  command sites are stdlib (most in the newly analysed files). An
  import's module path (`test/utils/x`, `testing/fixtures.zig`) is never
  split on the new separators, and a class literal (`String::class`) is
  not read as a module path.
- Under `--dead-code`, one Java finding named through
  `MethodHandles.Lookup.findVirtual` moves `high` → `medium`; 56 findings
  are new (39 CMake `low`, 16 Ruby `medium` Rakefile helpers, one Bash
  `low`) and 15 leave the report (`low`), all in files whose detection
  changed.

WS26 (JavaScript/TypeScript function values; full corpus, 283
repositories, none excluded):

- The default graph is unchanged in every repository.
- Under `--reference-edges`, 38,813 reference edges are added (31,715
  `high`: TypeScript 25,470, JavaScript 13,343). 26 `medium` reference
  edges are replaced: 20 registrar-captured sites now bind the same
  callee at `high`, 6 move to the line of the name inside a multi-line
  argument.
- Under `--dead-code`, 25,169 findings leave the report (TypeScript
  13,411, JavaScript 11,758; none `high`). 11,279 previously withheld
  findings are now reported (11,261 TypeScript/JavaScript
  `reachable-only-from-dead-code`/`dead-cycle`/`unreachable-from-roots`
  findings withheld for low root coverage, which the new references lift
  over the threshold; 18 more in two repositories whose roots or cycles
  changed), and 274 move `medium` → `low` (an unresolved value reference
  of the same name is now doubt). Net: 13,890 fewer findings. No `high`
  finding changes.

WS26 follow-up (`.bind`; full corpus, 283 repositories; the baseline's
`zig-zig` dead-code run hit the 60 s cap, and Zig has no JS/TS):

- The default graph is unchanged in every repository.
- Under `--reference-edges`, 575 reference edges are added (538 `high`).
  15 `medium` direct edges from `verify.bind(this)` calls to unrelated
  workspace methods named `bind` are now labelled reference edges,
  because the value reference to `verify` starts at the same byte as the
  call.
- Under `--dead-code`, 478 findings leave the report (TypeScript 397,
  JavaScript 81; none `high`): a method bound in a constructor or field
  initializer, a handler bound as a callback, a story `Template.bind({})`.
  None are newly reported, and 12 JavaScript findings move `medium` →
  `low`.

WS26 Go (full corpus, 283 repositories, none excluded):

- The default graph is unchanged in every repository.
- Under `--reference-edges`, 25,042 Go reference edges are added (24,835
  `high`); 2 `medium` registrar-captured ones bind the same callee at
  `high`. The 15 TypeScript `bind` call edges relabelled by the
  `.bind` follow-up are `direct` again.
- Under `--dead-code`, 15,885 Go findings leave the report (none `high`;
  14,131 in the Terraform AWS provider, whose resource CRUD functions are
  named in `schema.Resource{…}` literals, and the helpers they reach).
  233 previously withheld Go findings are now reported, all withheld for
  low root coverage, which the new references lift over the threshold;
  81 move `medium` → `low` (an unresolved value reference of the same
  name is now doubt). No JavaScript or TypeScript finding changes.

WS26 Kotlin (full corpus; `zig-zig`'s dead-code run hit the 60 s cap on
the new side, and Zig has no Kotlin):

- The default graph is unchanged in every repository.
- Under `--reference-edges`, 1,292 Kotlin reference edges are added (1,164
  `high`); none are removed.
- Under `--dead-code`, 1,156 Kotlin findings leave the report (none
  `high`): 391 named only through `::`, the rest reached from them. None
  are newly reported, and 4 move `medium` → `low` (an unresolved
  property reference of the same name is now doubt).

WS26 C/C++ (full corpus, none excluded):

- The default graph is unchanged in every repository.
- Under `--reference-edges`, 8,112 reference edges are added (C 5,420,
  C++ 2,692; 7,244 `high`); none are removed.
- Under `--dead-code`, 13,509 findings leave the report (C 10,627, C++
  2,882; none `high`): 5,926 named only as values, the rest reached from
  them. 4,156 previously withheld findings are now reported, all withheld
  for low root coverage, which the new references lift over the
  threshold; 318 move `medium` → `low` (an unresolved value reference of
  the same name is now doubt).

WS26 Ruby (full corpus, none excluded):

- The default graph is unchanged in every repository.
- Under `--reference-edges`, 13 Ruby reference edges are added (12
  `high`); most sites are at class level, where they root rather than
  draw an edge.
- Under `--dead-code`, 180 Ruby findings leave the report (none `high`;
  99 named only by a symbol — `validate :m`, `alias`, `alias_method`,
  `method(:m)` — the rest reached from them). None are newly reported,
  and one moves `medium` → `low`.

WS26 PHP (full corpus; `zig-zig` timed out once under host load and was
re-run alone: its default graph is unchanged):

- The default graph is unchanged in every repository.
- Under `--reference-edges`, 267 PHP reference edges are added (266
  `high`); none are removed.
- Under `--dead-code`, 63 PHP findings leave the report (none `high`; 51
  in WordPress), none are newly reported, and 2 move `medium` → `low`.

WS26 Swift (full corpus, none excluded):

- The default graph is unchanged in every repository.
- Under `--reference-edges`, 238 Swift reference edges are added (186
  `high`); none are removed.
- Under `--dead-code`, 188 Swift findings leave the report (none `high`;
  126 Vapor route handlers in one repository). 424 previously withheld
  findings in one repository are now reported, all withheld for low root
  coverage, which the new references lift over the threshold; 6 move
  `medium` → `low`.

WS26 Dart (full corpus, none excluded; `zig-zig`, which has no Dart,
timed out once under host load in the `--reference-edges` comparison):

- The default graph is unchanged in every repository.
- Under `--reference-edges`, 3,408 Dart reference edges are added (3,266
  `high`); none are removed.
- Under `--dead-code`, 2,251 Dart findings leave the report (none `high`;
  1,934 in Flutter, mostly widget callbacks and listeners). None are newly
  reported, and 23 move `medium` → `low`.

WS26 Scala (full corpus, none excluded):

- The default graph is unchanged in every repository.
- Under `--reference-edges`, 1,871 Scala reference edges are added (1,504
  `high`); none are removed.
- Under `--dead-code`, 743 Scala findings leave the report (none `high`;
  643 in Spark). 401 previously withheld findings in one repository are
  now reported, all withheld for low root coverage, which the new
  references lift over the threshold; 50 move `medium` → `low`.

WS26 Lua (full corpus, none excluded):

- The default graph is unchanged in every repository.
- Under `--reference-edges`, 1,016 Lua reference edges are added (889
  `high`); none are removed.
- Under `--dead-code`, 1,127 Lua findings leave the report (none `high`;
  Kong 667, APISIX 257, Neovim 190). 2 previously withheld findings are
  now reported (low root coverage lifted over the threshold), and 71 move
  `medium` → `low`.

WS26 Erlang (full corpus, none excluded):

- The default graph is unchanged in every repository.
- Under `--reference-edges`, 12,274 Erlang reference edges are added
  (11,974 `high`); none are removed.
- Under `--dead-code`, 1,257 Erlang findings leave the report (none
  `high`; Erlang/OTP 1,086, VerneMQ 124, rebar3 47). None are added and
  none change confidence.

WS26 Erlang `{M, F}` follow-up (full corpus, none excluded):

- The default graph is unchanged in every repository.
- Under `--reference-edges`, 1,266 Erlang reference edges are removed
  (1,034 `high`): bare `{M, F}` pairs inside lists, maps and other tuples
  (common_test groups and events and report labels among them). 50 bare
  pairs that remain move `high` → `medium`, and 573
  `high` edges are added from `{M, F, N}` tuples.
- Under `--dead-code` (Erlang/OTP only), 12 findings leave the report
  (`{M, F, N}` trace and lint targets) and 9 return (functions named only
  by a bare pair in a list or an event tuple). None are `high`.

WS30 Groovy string-named methods (full corpus, none excluded):

- The default graph changes in three repositories. Gradle: 18,952 →
  44,425 Groovy callables (23,264 string-named methods recovered; 1,513
  bogus `def` callables → 3), 176,664 → 313,837 edges (12,788 removed —
  most the same call now made by the method containing it, or a call of a
  bogus `def`), and 23,836 Spock test entries where there were none.
  Grails Streama: 23 recovered, 27 Spock entries; Jenkins saplib: 10
  recovered.
- Under `--dead-code`, 1,782 findings leave the report (Gradle 1,780) and
  166 Gradle findings enter it: methods credited before only by a name a
  misparsed top-level call carried, now attributed to its method.

WS26 Objective-C (full corpus, none excluded):

- The default graph is unchanged in every repository.
- Under `--reference-edges`, 366 Objective-C reference edges are added
  (110 `high`); none are removed.
- Under `--dead-code`, 77 findings leave the report (Flutter 57,
  AFNetworking 18, Orleans samples 2; none `high`) and 265 Flutter
  findings enter it: candidates fell 75,229 → 75,126, and the extra roots
  lifted Objective-C's reachable-only-from-dead-code findings over the
  root-coverage threshold, so the ones withheld before are now reported.

WS26 Groovy (full corpus, none excluded):

- The default graph is unchanged in every repository.
- Under `--reference-edges`, 11 Groovy reference edges are added, all
  `high`; none are removed.
- Under `--dead-code`, 4 Gradle findings leave the report, none are added,
  and 1 moves `medium` → `low`. Most of Gradle's 66 `.&` and 610 `::`
  sites name methods the Groovy grammar does not extract (parse errors in
  Spock specifications and GStrings), so there is nothing to credit.

WS26 Zig (full corpus, none excluded):

- The default graph is unchanged in every repository.
- Under `--reference-edges`, 1,583 Zig reference edges are added, all
  `high`; none are removed.
- Under `--dead-code`, 3,485 Zig findings leave the report (none `high`;
  Zig 1,548, Ghostty 1,052, TigerBeetle 676, http.zig 147, ZLS 40,
  libxev 22), none are added, and 68 move `medium` → `low`.

WS26 Clojure (full corpus, none excluded):

- The default graph is unchanged in every repository.
- Under `--reference-edges`, 9,121 Clojure reference edges are added
  (8,869 `high`), and 86 `medium` edges from a route verb's capture
  (`(get table k)`) become `high`; none are removed.
- Under `--dead-code`, 3,654 Clojure findings leave the report (none
  `high`; Metabase 2,209, LIPAS 1,100, cljdoc 223, Riemann 103, Ring 17,
  Compojure 2), and 88 move `medium` → `low`: a multimethod named as a
  value has several in-file `defmethod`s, so the site is ambiguous. None
  are added.

Clojure names and bare-call scope (full corpus, none excluded; edges
compared with the old metadata-carrying names normalised):

- The default graph changes in seven Clojure repositories. Metabase:
  4,941 callables lose their metadata (28,974 → 28,864 Clojure callables:
  107 false Compojure entries and two template names gone, one form-level
  definition gained); 15,647 edges removed (wrong by-name bindings of bare
  calls, almost all `medium`), 1,245 added (`high`), 1,720 change
  confidence (almost all `medium` → `high`). LIPAS: 51 removed, 25
  added, 659 `medium` → `high`. Riemann 161 / 21, cljdoc 67 / 9, Ring
  47 / 5, Compojure 0 / 5. No two callables of one file newly share a
  name.
- Under `--dead-code`, 2,725 Clojure findings leave the report (2,230 of
  them the misnamed definitions themselves) and 431 enter it (functions
  live only through a wrong by-name edge), none `high`; 260 move
  `medium` → `low` (a call now names a multimethod whose same-file
  `defmethod`s share its name, an ambiguous site).

Clojure discards, methods, schema `defn`s, multimethods and re-exports
(full corpus, none excluded; both changes together, against the graph
before either):

- The default graph changes in seven Clojure repositories. Clojure
  callables: Metabase 28,864 → 33,121 (2,887 schema-`defn` functions,
  1,290 methods, 96 protocol declarations; 16 discarded definitions
  gone), Riemann 867 → 1,140, Ring 402 → 642, cljdoc 1,062 → 1,192,
  Compojure 124 → 138, storm-starter 14 → 18, LIPAS 4,048 → 4,042 (19
  discarded definitions gone, 13 methods); every `defmethod` is renamed
  `m[dispatch]`. Edges: Metabase 194,450 → 212,149, LIPAS 4,450 →
  4,846, cljdoc 1,309 → 1,443, Riemann 960 → 1,064, Ring 408 → 464,
  Compojure 124 → 135 — calls inside `#(…)`, calls through an
  `import-vars` re-export, and calls made inside method bodies; calls
  bound by name to a `defmethod` or a type's method are gone.
- Under `--dead-code` (findings matched by location, so a renamed
  `defmethod` is the same finding), 9,266 Clojure findings leave the
  report and 568 enter it, none `high`. Metabase reports 16,121 →
  7,788 findings (candidates 33,805 → 23,881). Of the 568, Riemann's 330
  were already candidates, withheld while root coverage was low;
  Metabase's 220 and Ring's 18 are mostly library entry points cgg has
  no root for (ClojureScript `^:export` functions, Leiningen tasks,
  namespaces re-exported by a macro other than `import-vars`).

WS27 Go (full corpus, 283 repositories, none excluded):

- The default graph changes in 17 repositories, all in Go files: 1,436
  edges removed (77 `high`), 203 added (19 `high`), and 446 change
  confidence (432 `medium` → `high`, 14 `high` → `medium`). Of the
  removed, 231 were calls through a parameter or local, now
  `shadowed-by-local`; 1,205 were `medium` fan-outs from a call through
  a `name := func…` local to the same-named closures of other functions
  (fzf 762, PhotoPrism 191, Homebox 122, Terraform AWS 113), which now
  bind the one closure in scope, at `high` (the 432). The added edges
  are calls whose receiver is a local named like an imported package:
  typed from the local's declaration (19 `high`, `log.fields()` with a
  receiver `log *ZapAdapter`), or untyped and fanned out by name (184
  `medium`). Of the 14 `high` → `medium`, 9 are calls through a local
  holding a value made elsewhere (`store, teardown := setupDB(t)` then
  `teardown()`, a range variable), bound to a lone same-named closure of
  another function; 4 are Terraform generator calls on
  `g *common.Generator` in a function with a parameter `common`, whose
  receiver type now misses the package lookup and binds by type name;
  1 is `attachment.Type.String()` through a parameter `attachment`,
  no longer read as the package.
- Under `--reference-edges`, 888 Go reference edges are added, all
  `high`; none are removed.
- Under `--dead-code`, 365 Go findings leave the report (364 `medium`;
  249 of them generated gRPC `handler := func…` closures handed to an
  interceptor), 6 enter it (`medium`: closures inside methods that are
  themselves candidates, until now credited by calls through parameters
  named `f` or `filter`), and 14 move `medium` → `low`. No `high`
  finding changes.

WS27 Go follow-up (full corpus, 283 repositories, none excluded):

- The default graph changes in 22 repositories, all in Go files: 2,380
  edges removed (19 `high`), 1,608 added (1,535 `high`), and 3,054 move
  `medium` → `high`; none move `high` → `medium`, and unresolved sites
  fall by 2,940. Of the removed, 1,444 were extra candidates of a by-name
  fan-out that now binds only the method of the receiver's declared
  type (the 19 `high` among them bound a test mock's `Do`/`Get` where
  `NewClient` returns `*Client`); 934 went to workspace methods from a
  receiver whose type is a dependency's (`*casbin.Enforcer`,
  `image.Image`, `time.Time`, gorm's `*DB`), now `external-module`. The
  4 Terraform generator calls the WS27 change moved to `medium` are
  `high` again.
- Under `--reference-edges`, 1 Go reference edge is removed (`result.Abs`
  reads a field of `fs.FileInfo`, not the `FileInfos.Abs` method); none
  are added.
- Under `--dead-code`, 282 Go findings leave the report (235 `medium`,
  47 `low`), 119 enter it (`medium`) and 74 move `low` → `medium`. No
  `high` finding changes. Those entering were credited only by the
  removed by-name edges. 48 of them share their name with an interface
  method: mostly implementations whose callers now reach the interface's
  declaration (`rpc.CreateInvoker` returns the `Invoker` interface),
  which Go's dead-code pass, having no dispatch model, does not connect
  to an implementation.

WS27 C# (full corpus, 283 repositories, none excluded):

- The default graph changes in one repository (Serilog): 49 calls to two
  same-named local functions `T`, each bound to both at `medium`, now
  bind their own at `high` (49 edges removed, 49 `medium` → `high`).
  C# bare calls never reached another class's method, so the
  calling-class decoys a local hides are rare in the corpus.
- Under `--reference-edges`, 13 C# reference edges are removed and 2
  added (`high`): 9 were values that are locals or parameters (`return
  SchemasCollection;`, `this.SendData = SendData;`) read as a method
  group or constructor; in MediatR, a local function `Handler` passed as
  a method group bound both same-named local functions of its file at
  `medium` (4 edges) and now binds its own at `high` (2).
- Under `--dead-code`, no finding changes.

WS27 C (full corpus, 283 repositories, none excluded):

- The default graph changes in four repositories, all in C files: 71
  edges removed (1 `high`), none added. Every one was a call through a
  function-pointer parameter or local (`compare`, `cmp`, `hash`,
  `write_cb`, `start_routine`, `filter`, zlib's `init`) bound to a
  same-named function: erlang-otp 19, cmake 22, zig 29, Redis 1.
- Under `--reference-edges`, 1 C reference edge is added (`medium`, a
  regression): `struct Curl_easy *dep = va_arg(param, struct Curl_easy
  *);` parses with an error in its initializer, so `dep` is no longer
  bound and the value `dep` binds a test file's function `dep`.
- Under `--dead-code`, 6 findings enter the report (5 `medium`, 1
  `low`), credited until now only by those wrong call edges: four in
  erlang-otp (a NIF `init` that zlib's `init()` parameter call reached,
  and what it calls), and musl's `start` and `handler`, whose value
  uses are dropped because other structs of the tree declare fields of
  those names.

WS27 C follow-up (full corpus, 283 repositories, none excluded):

- The default graph is unchanged in every repository.
- Under `--reference-edges`, 195 C reference edges are added (173
  `high`) and 1 is removed (curl's `dep`, the WS27 C regression). The
  173 that name a function of the value's own file are callbacks and
  operation tables (erts allocators, libuv, libarchive, Redis modules,
  neovim's vterm); the 22 that name another file's function are wrong:
  a type name read as a value (`va_arg(ap, int)`, `DWORD flags` in a
  misparsed prototype) binds a misparsed definition named after the
  type.
- Under `--dead-code`, 527 C findings leave the report (cmake 254,
  erlang-otp 141, zig 93, neovim 31, Redis 6, jq 2), including musl's
  `start` and `handler`; 88 move `medium` → `low`; none enter, and no
  `high` finding changes.

WS27 C++ (full corpus, 283 repositories, none excluded):

- The default graph changes in ten repositories, all in C++ files: 407
  edges removed (56 `high`), none added. They are calls through a
  parameter, a lambda held in a local, or an init-capture, bound to a
  same-named function or method: fmt's `F write` parameter (80),
  libc++'s comparator `__c` (33), Flutter's lambda locals (`offset`,
  `draw`, `send_key_event`), nlohmann's `get_value`, cmake's `usage`.
- Under `--reference-edges`, 290 C reference edges are removed (type
  names: `size_t` 245, `void` 22, `DWORD` 10, `int` 8, a tag 5). In C++,
  89 are removed (locals and parameters read as functions, `#define`
  constants, enumerators) and 7 added, all wrong: libc++'s `__res_` (6)
  and `__tmp` (1), declarations inside regions `_LIBCPP_*` macros turn
  into misparsed function bodies, which the old whole-function filter
  caught by name and the locals table does not reach.
- Under `--dead-code`, 3 findings leave, 66 enter (C++ 55, C 11:
  functions credited until now only by the removed edges or by a
  same-named parameter read as a function, such as spdlog's
  `filename()` methods, and misparsed C "functions" named `void` and
  `int`) and 30 change band; no `high` finding changes.

WS27 Groovy (full corpus, 283 repositories, none excluded):

- The default graph changes in one repository (Gradle), all in Groovy
  files: 215 edges removed and 219 added, all `medium`; none change
  confidence. Unresolved sites fall by 25: `shadowed-by-local` rises
  from 252 to 322 and `fanout-cap-exceeded` falls by 252. Of the
  removed, 33 were calls through a parameter or local (`spec()`,
  `factory()`, `init(rootName)`) matched by name to another class's
  method; 182 were by-name fan-outs from a receiver held in a `def`
  field (`def property = property()`, `def container =
  createContainer()`), which now has the type the field's call is
  declared to return: a Java class outside the Groovy lookup
  (`candidates-in-other-files`, 172) or the one fixture class among the
  old candidates (10). Of the added, 199 are such field receivers
  bound to their declared type (`configurationCache.assertStateStored()`
  to `ConfigurationCacheBuildOperationsFixture`), where the fan-out was
  refused over the cap before. 20 are wrong: in a Spock file whose
  feature methods the parser merges into one, `provider.calculateValue()`
  on a local holding `parent.withSideEffect(…)` was typed from another
  feature's same-named local; it is now untyped and fans out by name
  like any untyped receiver.
- Under `--reference-edges`, no reference edge changes; the direct
  edges change as above.
- Under `--dead-code`, no finding changes.
- A script's own variables change one audit record in the corpus (a
  script-level call through one, now `shadowed-by-local`; 3 before the
  rule that a file declaring a type has none): a call outside any method
  has no caller in the graph, and no dead-code finding moves.

WS27 R (full corpus, 283 repositories, none excluded):

- The default graph changes in two repositories, all in R files: 4
  edges removed and 1 added, all `high`. The removed are calls through a
  parameter or local holding a function, bound to an unrelated function
  of the same name: ggplot2's `fun(x, …)` (twice, `fun <-
  as_function(fun)` and `fun <- getExportedValue(…)`), `labeller(…)`
  after `labeller <- match.fun(labeller)`, and `bins(x)` under
  `is.function(bins)`. The added edge is SparkR's `g(x)`, which now
  binds the local `g <- function…` declared beside it.
- Whether a local holding a literal number or string shadows a call
  changes nothing in the corpus either way; it does not, as R resolves
  `f()` to a function binding only. A first cut that let every
  parameter shadow also removed 2 correct edges (a logical `writeType`
  parameter and a `tz_global = tz_global()` parameter, both passed by in
  R's lookup); the parameter-default rule above keeps them.
- Under `--reference-edges`, the same edges change; R records no
  reference edges.
- Under `--dead-code`, no finding changes.

WS27 Julia (full corpus, 283 repositories, none excluded):

- The default graph changes in two repositories, all in Julia files: 17
  edges removed (2 `high`), none added. Each was a call through a
  parameter or local holding a function, bound to a module function of
  the same name: Genie's `template(item)` with `template::Function` and
  `doctype(doctype)` with `doctype::Symbol` (the 2 `high`), 14 calls
  through an `f` parameter or local (router hooks, renderers, `[f(x) for
  x in v]`), and Flux's `m(x)` in `outputsize`.
- Whether a local holding a literal shadows a call changes nothing in
  the corpus either way. A first cut bound a parameter over its whole
  definition and also removed 4 correct edges, calls in a parameter's
  own default (`params::Dict{Symbol,Any} = params()`, `handlers =
  handlers()`); a parameter is now bound from the end of its own
  declaration.
- Under `--reference-edges`, the same edges change; Julia records no
  reference edges.
- Under `--dead-code`, no finding changes.

WS27 Haskell (full corpus, 283 repositories, none excluded):

- The default graph changes in four repositories, all in Haskell files:
  433 edges removed (90 `high`), none added: Pandoc 180, Concordium 169,
  hspec 82, Yesod 2. Every one is a call through a variable a pattern
  binds (429: argument, lambda, `case` and pattern-guard patterns, mostly
  function parameters such as `f`, `action`, `continue`, `setter`) or a
  `do` tuple bind (4: `(acquire, release) <- …`, `(Endo f, forest) <-
  …`), until now bound by name to an unrelated function. None was a call
  into a `where` or `let` function: those were already bound to the
  local definition and still are.
- Recording operator-named bindings (`(<+>) p q = …` in a `where`)
  changes nothing: no call site carries an operator name. They are not
  recorded.
- Under `--reference-edges`, the same edges change; Haskell records no
  reference edges.
- Under `--dead-code`, no finding changes.

WS27 Clojure (full corpus, 283 repositories, none excluded):

- The default graph changes in four repositories, all in Clojure files:
  45 edges removed, all `high`, none added: Lipas 18 (a `(let [set-field
  (partial set-field …)])` local called from `#(set-field …)`, a
  destructured `zone-colors`), Riemann 17 (`fold` and `top` parameters,
  a `fun` local), Metabase 9 (a `letfn` `extract`), cljdoc 1 (an
  `index-reader-fn` parameter). Each bound a same-named function of the
  namespace.
- Under `--reference-edges`, the same 45 call edges are removed and 132
  reference edges are added (`high`): Metabase 113, Lipas 10, Riemann 7,
  cljdoc 2. They are function values the WS26 filter hid by over-binding:
  `with-redefs` and `…-redefs` inits (`(with-redefs [f stub] …)`
  references `stub`), `binding` inits reading the var (`(binding [*x*
  (inc *x*)] …)`), symbols inside a `with-open` or `with-temp` init, a
  `let` init reading the outer name (`(let [subject ((get opts :subject
  subject) …)])`), a schema var after `:-` in a parameter vector, and
  names in code a syntax-quote generates.
- Under `--dead-code`, no finding changes.

WS27 Nix (full corpus, 283 repositories, none excluded):

- The default graph changes in two repositories, all in Nix files: 20
  edges removed (2 `high`), 12 added (all `high`), and 4 move `medium`
  → `high`. The removed are calls through a parameter or formal (`f`
  3, `renderAttrs`/`renderList` 2), a local from `inherit (lib) …`
  bound to another module's `optionalString` (10), a `let` value bound
  to another file's function (1), and the wrong one of two same-named
  `let` functions (4, home-manager's mbsync module). The 12 added and 4
  raised bind a `let` function in the caller's own enclosing function,
  until now refused as `ambiguous-in-file` or bound to both twins:
  home-manager's `generators.nix` (`indentAll`, `literalValueToString`,
  `mkSection`) and mbsync module, and Ghostty's `nix/tests.nix` (`su` in
  each test script).
- Whether a `rec { … }` set's attributes are recorded changes nothing in
  the corpus; they are recorded. A first cut also removed a correct
  `high` edge through `inherit (import ../lib.nix { … }) x;`, now kept.
- Under `--reference-edges`, the same edges change; Nix records no
  reference edges.
- Under `--dead-code`, no finding changes.

WS27 Starlark (full corpus, 283 repositories, none excluded):

- The default graph is unchanged in every repository: Starlark bare calls
  through a parameter or local rarely meet a same-named function of the
  same file, and a bare call never binds another file's. One audit record
  moves from `candidates-in-other-files` to `shadowed-by-local` (Kythe's
  `write_extra_action`, a callable parameter).
- Whole-body and from-the-assignment scopes for a function's assigned
  names give the same graph; the whole body, the language rule, is used.
- Under `--reference-edges` and `--dead-code`, nothing changes.

WS27 Solidity (full corpus, 283 repositories, none excluded):

- The default graph changes in one repository (OpenZeppelin), in one
  file: 2 edges removed, both `high`, none added. `ERC6372Utils`'s
  `blockNumberClockMode(clock())` and `timestampClockMode(clock())` call
  a function-typed parameter `clock`, and bound the `IERC6372.clock`
  interface declaration.
- Under `--reference-edges`, the same 2 edges are removed; Solidity
  records no reference edges.
- Under `--dead-code`, no finding changes.

WS27 F# (full corpus, 283 repositories, none excluded):

- The default graph changes in four repositories, all in F# files: 494
  edges removed (17 `high`) and 2 added (`medium`): Swate 324 (+2),
  FsAutoComplete 106, Paket 61, the Giraffe card sample 3. Every removed
  edge is a call through a parameter, pattern or local bound by name to
  a same-named function elsewhere (450 through a parameter or pattern,
  44 through a local). The 2 added are wrong: in Swate,
  `CreateColumnModal`'s and `UpdateColumnModal`'s `submit ()` call a
  local `let submit = …`; they bound another component's static
  `submit` and now bind `EditColumnModal`'s nested `submit`, which the
  resolver keeps as a closure a local might hold.
- Recording a class's own `let`s as locals would remove 186 more edges,
  all correct calls from the class's members to its own `let`
  functions; they are not recorded.
- Under `--reference-edges`, the same edges change; F# records no
  reference edges.
- Under `--dead-code`, no finding changes.

WS27 Fortran (full corpus, 283 repositories, none excluded):

- The default graph changes in one repository (fpm), all in Fortran
  files: 11 edges removed (2 `high`), none added. Each was an array
  element, substring or dummy procedure bound to a same-named function:
  `finished(i) = …` (a local array) and `fullpath(1:length-1)` (a local
  string) at `high`, `s(n1:n2)` on a `character(*)` dummy (3), and
  `call collect(testsuite)` through a dummy procedure (6).
- Recording a module's own variables as locals for its procedures
  changes nothing in the corpus; they are not recorded.
- Under `--reference-edges`, the same edges change; Fortran records no
  reference edges.
- Under `--dead-code`, no finding changes.

WS26b F# definitions (full corpus, 283 repositories; `zig-zig` timed out
on both binaries, and has no F#):

- 148 F# callables are added: FsAutoComplete 108, Paket 24, Swate 8, the
  Giraffe card sample 4, the Orleans samples 3, FsSnip 1. 461 edges are
  added (384 `high`): calls in the new callables' bodies, which had no
  caller before. 121 edges change caller only — a call in an `and`
  binding's body, attributed to the first binding before — and 1 wrong
  `medium` edge (`cachedSnapshots.Add` → a calculator's `Add`) is
  removed.
- Under `--dead-code`, 83 findings enter the report and 15 leave it, all
  `medium`. Most new ones are new callables nothing calls by name: a
  function passed as a value (`List.iter walkClause clauses`, which the
  value references below credit) or called module-qualified across many
  same-named functions (`RemoveUnusedBinding.fix`; 44 other code-fix
  `fix` functions were already reported, a resolver gap of their own).

WS26b F# calls in operator expressions, OCaml record puns (full corpus,
283 repositories, none excluded):

- The default graph changes in eight repositories. 2,066 F# edges are
  added (1,063 `high`): FsAutoComplete 1,257, Paket 566, Swate 174, the
  Giraffe card sample 61, FsSnip 5, and 3 in an F# fixture of bat. 11
  change confidence. F# unresolved sites rise by 4,775, mostly library
  calls in pipelines (`|> List.map f`, `|> Option.defaultValue x`; `map`
  alone is 2,497) that were not recorded at all before.
- 18 OCaml edges are removed (5 `high`): dune 12, the Opium pool app 6.
  Each was a call through a field a record pattern puns (`{ on_event;
  equal = _ } -> on_event input event`), bound to a same-named function.

WS26b OCaml, Haskell and F# function values (full corpus, 283
repositories; `zig-zig` timed out on both binaries, and has none of the
three):

- The default graph is otherwise unchanged.
- Under `--reference-edges`, 10,317 reference edges are added (8,352
  `high`): Haskell 5,590 (pandoc 3,323, Concordium 1,432), OCaml 2,894
  (opam 994, the Opium pool app 907, dune 649), F# 1,833 (Paket 693,
  Swate 535, FsAutoComplete 522). None are removed. Treating every
  argument-less OCaml or Haskell binding as a function, and every
  operand of every F# operator as a value, would add about 114,500
  instead, most of them reads of local and module-level data (`name`,
  `path`, `mempty`), Haskell type variables and F# named arguments.
- Under `--dead-code` (all of WS26b together, against the same
  baseline), 4,184 findings leave the report (4,112 `medium`,
  72 `low`; none `high`): Haskell 2,177 (pandoc 1,370, Concordium 525,
  hadolint 197), OCaml 1,272 (opam 447, the Opium pool app 343, dune
  294), F# 735 (Swate 309, Paket 260, FsAutoComplete 92). 693 enter it
  (687 `medium`, 6 `low`): 645 are FsAutoComplete's, where the extra
  roots lift F#'s root coverage over the threshold, so the 910
  `reachable-only-from-dead-code` and `dead-cycle` findings withheld
  before are reported (its candidates fall 2,113 → 1,934). 8 move
  `medium` → `low`.

WS31 Go implicit interfaces (full corpus, 283 repositories; `zig-zig`
timed out on both binaries, and has no Go):

- The default graph is unchanged in every repository.
- Under `--dynamic-dispatch`, 12,027 Go `dyn` edges are added (all
  `low`); none are removed.
- Under `--dead-code`, 15,737 Go findings leave the report (14,644
  `medium`, 1,093 `low`; Go reports nothing `high`): the AWS Terraform
  provider 11,513 (each service package's `servicePackage` methods,
  called through `conns.ServicePackage`, and the resources they list),
  memos 905, Caddy 661 (modules started and provisioned through
  `caddy.App`, `caddy.Provisioner`, `caddyfile.Unmarshaler`), Kratos
  574, Jenkins saplib 451, Kythe 307, the GitHub CLI 304, Hertz 220,
  Casdoor 192, MicroMDM 191. 725 enter it (565 `medium`, 160 `low`):
  Kratos 690 and APISIX 35, where the extra roots lift Go's root
  coverage over the threshold, so the `reachable-only-from-dead-code` and
  `dead-cycle` findings withheld before are reported (Kratos's
  candidates fall 13,955 → 11,302).
- Before, 7,260 Go findings were methods of a type satisfying an
  in-tree interface that declares the method, 3,657 of them through an
  interface method declaration that had a caller; the rest of the
  findings that leave are what those methods call. Matching
  every local interface that repeats a standard-library one (`stringer`)
  credited every `String` method in Hertz's examples through one
  `x.String()`; resolving an import by its last path segment alone
  credited one Kratos application's repository methods from another's
  identically named package. Neither does now.

WS28 overload narrowing (full corpus, 283 repositories, none excluded;
measured per language against the previous step, and as a whole against
the WS31 tree):

- Before, the corpus had 12,213 C#, 10,168 Kotlin, 7,381 TypeScript and
  2,054 Swift call sites bound to two or more overloads of one name in
  one file (6,803, 6,221, 5,240 and 604 of them between overloads with
  different parameter counts). Groovy's 7,827 are overloads of one
  parameter count told apart by type, which no count narrows; Groovy is
  unchanged.
- C#: 20,553 edges removed and 9,033 added, all `medium` (Json.NET
  15,478/8,693, Serilog 1,910, Orleans samples 1,827). 8,653 edges move
  `high` → `medium`: a typed lookup that kept one arbitrary member of an
  overload set now reads the set, and same-count overloads stay a
  `medium` guess. 4,395 move `medium` → `high` (one overload left).
- Kotlin: 21,303 `medium` and 2 `high` edges removed, 8,126 `medium`
  added (Okio 9,334 removed, WordPress Android 4,910, OkHttp 3,752). One
  removed `high` was a call with one argument bound to a zero-parameter
  extension of the same name; 1,000 `high` edges to one of several
  receiver-typed extension overloads (`String.toResponseBody`,
  `ByteString.toResponseBody`) are now `medium` over the set.
- Swift: 778 `medium` edges removed (Alamofire 284, Ghostty 200,
  CodeEdit 182, Alarik 94); 238 edges move to `high`.
- TypeScript: 41,844 `medium` and 14 `high` edges removed, 1,521
  `medium` added (Metabase 18,472 removed, mostly by-name fan-out of
  `.click()`, `.card()` and the like onto same-named functions taking a
  different number of parameters; Immich 2,782; Ghost 1,858). 321 edges
  move to `high`, 24 from it.
- The certainty fix moves 45,043 Java, 3,143 Scala, 1,855 C++, 275
  Groovy and the C#/Kotlin/Swift/TypeScript edges above to `high`; no
  edge is added by it.
- Under `--dead-code`, 428 findings leave the report and 920 enter it
  (822 `medium`, 87 `low`, 11 `high`), and 2 move `medium` → `high`. The
  ones entering were reached only through a wrong overload: the 11
  `high` are Serilog's reflectively invoked `SurrogateConfigurationMethods`
  (5), whose only edges were zero-argument calls bound to their
  one-parameter statics, and 6 C# methods in Orleans, Ombi, MonoGame and
  the Unity boat sample likewise.

WS28b member-enumeration screen (full corpus, 283 repositories, none
excluded):

- The default graph is unchanged in every repository.
- Under `--dead-code`, 5 findings move `high` → `medium` (Serilog's
  `SurrogateConfigurationMethods`) and none enter or leave the report.
  101 findings gain the `reflection` screen without changing confidence
  (they were `medium` or `low` already): Serilog's `ILogger` (59, from
  `typeof(ILogger)` method enumerations in its tests) and the rest of
  `SurrogateConfigurationMethods` (10), Jekyll's `Drop` (19,
  `Jekyll::Drops::Drop.instance_methods`), Dataverse's
  `IngestableDataChecker` (8, which finds its test methods with
  `getDeclaredMethods()`), and 5 in Spark and Spring Batch tests.

## [0.11.0] - 2026-10-16

### Changed

- **Mermaid marks uncertain arrows with `?`.** An arrow with no
  `high`-confidence call site leads its label with `?` (`-->|?|`,
  `-->|?3x|`, `-->|?ref 2x|`, and in front of `--locations` site lists);
  unmarked means `high`. One token, only on non-high arrows; the arrow
  stays `-->`, so parsers keyed on it are unaffected. A collapsed arrow
  takes its best site's confidence. Arrows whose tag already says
  they are not a resolved call are never marked: `dyn` dispatch fan-out
  and framework entries (both always minted `low`) and
  `--include-external`/`--include-stdlib` exit nodes. On neurosymbolic_kb,
  20% of arrows carry the mark after the calibration below (45% before).

- **Edge confidence is calibrated: `high` now means the binding is
  structurally certain (WS17).** A call bound to exactly one definition
  through structure was reported `medium` whenever the step that found it
  was not one of the few that granted `high` — 6,346 of 6,638 cross-file
  bindings in one Rust workspace, including `use crate_x::m; m::f()` and
  `crate_x::f()` through a crate-root `pub use`. A single binding is now
  `high` when the step that made it is structural and nothing about it was
  chosen:
  - an exact qualified path the call writes (`a::b::f()`, `pkg.Cls.m()`)
    or an import, `use`, module alias, `crate::`/`self::`/`super::` or
    opened namespace anchors (one opened module only), with one callable
    carrying that name (no vendored copies, `#[cfg]` twins or stubs);
  - Rust: a relative path resolved from inside the caller's crate, when no
    other enclosing module holds the same path; `self.m()` found in
    another `impl` block of the caller's own type;
  - a typed receiver whose type is known — a declared parameter, field or
    local in scope, a cast or construction — looked up on a type that one
    declaration site owns in the tree (one owner path where qualified
    names carry the module; one crate for Rust; one directory for Go/C#;
    one file elsewhere), and, where the calling file imports that type by
    name, imported from that very path. Python and JS/TS record types
    without the module they came through, so there the type must be
    declared in the calling file or imported by name from the candidate's
    own package (Python); a dotted Python type (`pd.Series(...)`) must
    match the candidate's path;
  - a member of the calling class (Java/C#/Ruby bare calls) declared on
    the class itself with nothing below it overriding it;
  - an inherited member or `super.m()`, when the classes involved are each
    the only type of their name, the calling file anchors the class's
    bases (a dependency's `TestCase` is not the workspace's), and exactly
    one ancestor declares the member (Dart mixins, Scala traits and Python
    multiple bases otherwise leave the linearization to guess). Scala,
    Kotlin and Groovy `super` is never certain (anonymous class bodies are
    recorded on the enclosing class);
  - an overload set the argument count cuts to one member (intra-file and
    cross-file).

  It stays `medium` for name matches without an import link, duck/by-name
  fan-out, several candidates, anything over or near the fan-out cap, a
  typed lookup whose type name several declarations share, calls inside
  minified files, and receivers typed by a guess: type propagation now
  marks a rewrite it inferred (`RefRecord::weak_receiver_type`) — a
  variable typed from the file-wide map with no declaration of that type in
  the calling function or at file level, a return-type name match, the
  constructor heuristic, or (Python) a local built through a module
  (`x = mod.Cls()`, `FileFacts::module_typed_locals`). Such a receiver is
  never `high`, through any step. Low stays low.

  Full corpus (283 repositories): 574,663 edges `medium` → `high`, 1,836
  `high` → `medium` (Python, all receivers typed by a guess — pytest
  fixture parameters typed from another function's local, mostly).
  Medium share of all edges 48.2% → 38.6%; share of collapsed mermaid
  arrows with no `high` site 48.1% → 38.7% (Java 78.8% → 50.2%, Rust
  64.7% → 41.0%, Dart 62.8% → 42.2%, C++ 71.6% → 60.4%, Haskell 50.9% →
  28.4%). On `neurosymbolic_kb` 44.6% → 20.2%. Precision of the
  promotions, judged by reading source at site and target: Java 35/35,
  C++ 30/30, Rust 30/30, Kotlin 30/30, C# 30/30, Ruby 30/30, Scala 30/30,
  Python 30/30, Go 30/30, Dart 30/30, after reverting the classes the
  first samples caught (Dart mixin `super`, Python types read through
  `pd.`/dependency bases, Scala imported `Configurable`, Scala anonymous
  `super`, Go `form.F()` through a local named like the package, TS `Log`
  matched by name). What stays `medium` was judged right about half the
  time (40-edge sample across 12 languages).
- **Rust: `use child::x;` and `pub use child::{x, y as z};` in a module
  that declares `mod child` name the child module** (2018 uniform paths),
  so calls through a crate-root re-export (`nkb_community::run_expansion`,
  `nkb_dream::backpressure_snapshot`) bind exactly instead of falling
  through to a by-name fan-out.
- *Performance (WS17):* paired runs on 11 repositories (median of 5),
  none ≥1 s; total 36.9 s → 37.4 s (+1.4%, load-noisy).

### Added

- **`--no-test-entries`** (Python `test_entries=False`, Node
  `testEntries: false`, C ABI `"no_test_entries": true`). Drops the
  harness nodes and their one-arrow-per-case fan from the graph — on
  neurosymbolic_kb, 603 KB of mermaid becomes 571 KB (−5.3%) — while the
  cases stay test roots, so `--dead-code` reports the same findings with
  or without it. Framework entries are untouched.
- **Test, benchmark and fuzz harnesses, and framework-invoked functions
  without a web route, are entries (WS18).** What a harness or framework
  calls now hangs off a `<framework-entry>` origin node with an `entry`
  edge, like a web route, instead of reading as dead code:
  - **One node per harness**, not per test: `<framework-entry>::test::cargo-test`,
    `…::test::pytest`, `…::test::junit`, `…::test::go-testing`, `xunit`,
    `nunit-runner`, `mstest`, `testng`, `py-unittest`, `phpunit`,
    `minitest`, `xctest`, `eunit`, `common-test`, `hspec`, `tasty`,
    `fsharp-nunit`, and the new `cargo-bench`, `jmh`, `caliper`,
    `benchmarkdotnet`, `cucumber`. Every rule of kind `test` now mints its
    node (they only marked roots before) and the dead-code pass treats the
    node as a *test* root, so code only tests reach stays in the
    `only-used-by-tests` bucket.
  - **Rust test attributes are read by their last path segment** and the
    `*_test` macro convention: `#[ntex::test]`, `#[actix_web::test]`,
    `#[googletest::test]`, `#[crate::rt_test]`, `#[wasm_bindgen_test]` were
    matched only as whole paths (315 of the corpus's 1,292 high dead
    findings). A `::`-qualified attribute in the built-in root tables is
    likewise read by its last segment (`#[tauri::command]`); a
    `.`-qualified decorator (`@cache.get`) is not.
  - **Naming conventions with a harness gate**: `Test*`/`Benchmark*`/
    `Fuzz*`/`Example*` (Go), `test*` + `setUp` family (unittest, PHPUnit,
    XCTest, JUnit 3), `test_*` (Minitest), `*_test`/`*_test_` (EUnit),
    Common Test callbacks. Without a base class the name applies only in
    a test file or a file that imports the harness.
  - **Container attributes**: every method of a `#[pymethods]` /
    `#[uniffi::export]` impl (FFI node), of an async-graphql `#[Object]`
    or juniper `#[graphql_object]` impl (one per field), and an rmcp
    `#[tool_handler]` impl.
  - **New framework rules**: Tauri `#[tauri::command]`, RTIC
    `#[init]`/`#[idle]`/`#[task]`, rmcp `#[tool]`, marimo `@app.cell`,
    SQLAlchemy `@event.listens_for` (keyed by event), Unity editor
    attributes (`[MenuItem]` keyed by menu path, `[ContextMenu]`,
    `[DrawGizmo]`, …), Godot `[Rpc]`, .NET exports (`[JSExport]`,
    `[UnmanagedCallersOnly]`, `[DllExport]`, COM register functions);
    registrars for ntex (`.to(h)`, `.service(h)`), salvo (`.get(h)`, …)
    and `atexit.register`. Root-only (no node, in-process wiring): Kotlin
    Dagger/Guice/EventBus, Kotlin and Groovy Gradle task annotations, JPA
    mapping annotations on getters.
  - **Markup bindings** (new `ui` entry kind): a handler named in a C#
    code-behind's sibling markup — `Click="OnSave"` in `X.xaml`/`X.axaml`
    (handler must have the `(sender, …Args)` shape), `@onclick="Save"` in
    `X.razor`, a Godot scene's `[connection signal=… method=…]` in the
    same-stem `.tscn` — enters through one node per event
    (`<framework-entry>::ui::xaml::Click`).
  - PHP stacked attributes (`#[Group('x')] #[Test]`) are recorded one per
    group; they were read as one attribute keyed by the first.
  - Members of a Python/PHP/Ruby test class other than its cases are test
    roots (they were production roots); root coverage counts only the
    tests the built-in conventions recognise, so harness reach does not
    lift a language past the coverage gate on its own.

  *Compatibility:* call edges between real callables are identical across
  the corpus (283 repositories). Entry edges grow 30,857 → 272,162 and
  entry nodes 21,401 → 22,367; mermaid output grows up to ~9% on
  test-heavy trees (neurosymbolic_kb +5.6%, 571 KB → 603 KB). Dead code:
  7,603 findings leave the report (616 high: Rust 468, C# 84, Python 60,
  Java 4); 2,378 appear, 2,365 of them C# in one repository whose
  production root coverage rose from 24% to 25% through the new XAML/Razor
  entries, so its previously withheld findings are reported; none moves up
  in confidence.

### Fixed

- **Pre-0.11.0 audit fixes (WS16).** Each was found by auditing the
  0.10.2→0.11.0 corpus diff and a consumer review of one Rust workspace:
  - **C/C++: a name the `#include` closure declares is read from the
    closure.** `ASSERT(…)` in `erl_trace.c` bound at `high` to the
    `#define ASSERT` of an unrelated test program, and `cmStrCat(…)` to a
    clang-tidy test stub, because the lookup kept one arbitrary callable
    per qualified name. When several definitions share the name, only
    those in the calling file or a file its include closure reaches
    count; a closure that holds only a prototype (`int f(int);`) reaches
    the one body elsewhere, if there is exactly one. Conditional
    alternatives in one header (`#ifdef DEBUG #define ASSERT … #else …`)
    now bind both at `medium` instead of one at `high`.
  - **Solidity: importing a file does not bring a library's functions
    into bare-name scope.** `contains(map, key)` inside `EnumerableMap`
    bound at `high` to `EnumerableSet.contains`. A bare call inside a
    contract or library that declares the name binds to its own functions
    (all overloads of that one function, never handed to an import), and a
    library function (`library-member` attribute) is
    reachable by bare name only from inside its library.
  - **Java/Kotlin/Scala/Groovy: a typed receiver's owner is narrowed by
    the path written.** `Response.Builder().build()` reached every
    `*.Builder.build` (16 in OkHttp); the owners whose path ends with the
    written qualifier are kept, and a type written bare prefers the one
    nested in the caller's own scopes (`MyActor.props` inside
    `Controller4` is `Controller4.MyActor`).
  - **Java/Scala/C++: the argument count picks among overloads.** The
    Java, Scala and C++ plugins record a call's argument count
    (`RefRecord::arity`); an overload set (intra-file, or every overload
    one file declares under the name a cross-file lookup landed on) keeps
    only the overloads whose parameter list can take it — defaults,
    varargs (`T...`, `T*`, packs) and implicit lists read. One-sided: an
    unreadable list stays, and a filter that would empty the set does
    nothing. `new CalculatedField()` no longer also reaches the copy
    constructor, `to_buffer(a, b, c, d, e)` only the five-parameter
    overload. A cross-file lookup that used to return one arbitrary
    member of an overload set now returns the members the count allows.
  - **Rust: `T::from(x)` across several `From<A>` impls** reads the
    argument's type from a variable (`x`, `x.clone()`, `self.f`) — its
    parameter declaration, visible `let` or closure parameter — and binds
    the impl it selects. A field chain or destructured binding is still
    unknown and keeps every impl at `medium`.
  - **Rust: a receiver typed by a crate path** (`kb_common::ConfigSource`)
    binds in that crate, not in every crate that declares a same-named
    type.
  - **Rust: `if let Some(m) = meter` / `Ok(m)`** (also through a tuple
    pattern and `as_ref()`) types `m` as what `meter`'s declared
    `Option`/`Result` holds; before, another function's `let m: Row`
    typed it file-wide and the call was lost.
  - **Rust: `ok`, `err`, `as_deref` are standard-library names**, so an
    untyped `x.parse().ok()` no longer fans out to workspace `ok`
    methods (314 such edges in one workspace).
  - **Protobuf: a `message` is not an RPC.** A package-level message was
    linked to every host method whose owner contained the package's last
    segment (`message Iterator` → 30 `iterator` methods).
  - **asm → C: `jg __dlsym` is `__dlsym`.** The Mach-O symbol prefix is
    one underscore, tried only when the name as written has no C carrier;
    every leading underscore used to be stripped.
  - **Perl: a bareword before `=>` is never a call**, also when the
    grammar parses it as the last argument of a preceding list operator
    (`scalar @{ $x }, releases => …`).
  - **Scala: a base written with constructor arguments**
    (`extends Log[T](a, b)`) is recorded; the class lost its base and
    every inherited bare call (`getLatest()`).
  - **OCaml: `open A.B` opens a submodule of `a.ml`**, so a bare call
    narrows to that file's definition.
  - **Clojure: `alias/f` binds to `f` in the namespace the alias
    requires** (exact qualified name, `high`); namespace metadata
    (`(ns ^{:added …} a.b)`) is no longer part of the namespace name.

  - **The fan-out cap counts distinct callees, not overloads.** A
    candidate set that is one method's overloads (an overloading
    language, one file, one qualified name — after arity narrowing) is
    one certain callee with an open overload: it binds to every surviving
    overload at `medium` whatever `--fanout-cap` is (except `0`, never
    guess), intra-file and cross-file alike. A set spanning owners,
    names, files, a clause language's arities, or same-named functions
    in a language without overloading is still capped.
  - **C: a declaration merged into one file's alternative bodies**
    (`void f(void);` in a header, three `#if` bodies of `f` in one `.c`)
    is reached through the include closure, bound once.

  *Compatibility* (full corpus, 283 repos, against the 0.11.0 candidate):
  Java −183,677 / +56,461 edges (overloads the argument count rules out;
  a lookup that returned one arbitrary overload now returns those the
  count allows: `high` → `medium` on 8,933 such sites); C++ −52,526 /
  +66,877 (include-closure rebinding, arity, uncapped overload sets);
  C −14,668 `high` rebound into the include closure (+14,359 `high`,
  +4,264 `medium`, 1,764 `high` → `medium` where the closure holds
  alternatives in several headers); Scala −21,466 / +9,572 (arity;
  inherited members via recorded bases add 899 `high`); Clojure −3,932 /
  +15,443 (13,436 `high` alias calls); Kotlin −1,503 / +1,525; Rust −401
  / +71; Solidity −52 / +1,726 (own overloads instead of an imported
  library's function); proto −288 (`low`); asm −76; OCaml −306 / +448.
  Overload sets past the cap now bind in C# (+2,722), TypeScript (+2,891),
  Julia (+308), F# (+242), Swift and Groovy (+132 each). Ten Java
  dead-code findings move into the `high` band: overloads whose only
  same-arity callers are in Kotlin (not linked) or nowhere.

- **A call written through a dependency is no longer name-matched onto a
  workspace callable** (Python, JavaScript, TypeScript, Go, Java, Kotlin,
  C#, C++). 0.10.2 taught the Rust resolver that `serde_json::from_str`
  is not the workspace's `from_str`; every other language with an import
  table still bound such calls by name — through duck-typed fan-out, the
  owner-type index, or the bare-name fallbacks — and often at `high`:
  `import requests; requests.post()` → a local `app.util.post`,
  `uuid.NewString()` → a local `IDs.NewString`, `StringUtils.isBlank()`
  (Apache import) → a local `StringUtils`, a Mockito `verify()`/`when()`
  static import → a workspace `verify`/`when`, `ImmutableList.Builder`
  `.build()` → every workspace `Builder.build`, `boost::split` /
  `spdlog::error` → local functions. Whether an import is the
  workspace's is decided structurally from what the tree declares: Python
  module paths and relative imports; `package.json` / `deno.json` names
  and tsconfig `paths` aliases (and `@/`, `~`, `#`, `$` path aliases);
  `go.mod` module paths (with local `replace`s and vendored directories);
  Java/Kotlin `package` declarations; C# namespaces (a bare type name now
  reaches only namespaces the file can see — its own and enclosing ones,
  its `using`s, every `global using`); C++ scopes in qualified names,
  type and namespace aliases, and the file's include closure (so a
  namespace opened through a macro, `cmsys::`, keeps resolving). A call
  chained off a dependency (`requests.get(u).json()`) is refused only
  when the head is the module itself, never off an imported function
  (`verify(mock).run()`). Plugins now record the package / namespace /
  manifest names (`FileFacts::packages`), C++ marks `ns::f()` as a path
  receiver and records `namespace fs = …` aliases.
- A refused site is recorded, never silent: new unresolved reason
  `external-module` (`{"module": …}`), filed in the per-file *external*
  bucket in place of the intra-file record, so it is counted once.
- C++: a scope-qualified call (`ns::f()`, `ctype<char>::f()`) binds only
  to a definition declared in that scope — exact path suffix, template
  arguments included, unnamed namespaces transparent, or the constructor
  `ns::Klass::Klass` — never to a member of a class inside the scope
  (`ranges::begin` is not `ranges::drop_view::begin`, `ui::IsText(role)`
  is not `ui::AXNode::IsText`). A declaration the grammar mis-split under
  a macro (`MACRO std::string to_string(…)` named `std::string
  to_string`) is matched by the scope it really sits in, read back from
  its signature, so `std::to_string(i)` no longer binds to it.
- **Java and C# visibility is read from the grammar's modifier nodes**,
  not from the signature text cut at the first `(`. An annotation or
  attribute argument (`@SuppressWarnings("x") public void f()`,
  `[Obsolete("x")] public void F()`), or a comment containing `(` between
  the annotations and the modifier, ended that cut early: a public method
  read as package-private (Java) or private (C#), which the dead-code
  report took as corroboration (`private-visibility`) and ranked `high`.
  Interface members without a modifier are now public, as JLS 9.4 and the
  C# spec say; an explicit `private` interface member (Java 9, C# 8)
  stays private, and a class body nested inside an interface keeps class
  rules. A Java enum constructor without a modifier is private (JLS
  8.9.2). A C# property accessor without its own modifier takes its
  property's accessibility instead of reading as private.
- **A `protected` member no longer reaches `high` dead-code confidence**
  (Java, C#, Kotlin, TypeScript). It contributed no visibility evidence,
  and because a never-referenced finding starts at `high`, it sat in the
  top band exactly like private code — although any subtype, including
  one outside the analyzed tree, may call it. It now carries the
  `public-visibility` evidence (token `protected`), which caps it at
  `medium`. The text report's `risk:` line now prints that evidence with
  its token (`public-visibility:protected`, `public-visibility:pub`).
- TypeScript (and JavaScript, which shares the walker) record class-member
  visibility: `private`, `protected`, `public`, and `#name` (private); a
  class member without a modifier is public, while free functions and
  object-literal methods stay undetermined. Neither plugin claims the
  visibility signal — module-level `export` visibility is not modelled,
  and TypeScript's `private` is compile-time only — so their findings
  stay capped at `medium` and the new evidence only orders findings
  within a band.
- **A generic parameter is typed as the generic, never as one of its type
  arguments** (FINDINGS A2; every language that types parameters).
  Parameter lists were split on every comma, so `Map<String, Handler> h`
  read as two parameters and typed `h` as `Handler` (`h.get()` →
  `Handler.get` at `high`), `Repo<String, Integer> r` as `Integer` and
  `std::map<std::string, Handler>` as `Handler>`. A list is now split only
  between parameters — respecting `<>`, `()`, `[]`, `{}`, string literals
  and `->`/`=>` — and a generic parameter is its outer type, named as
  `name: Map<K, V>` and Java/Kotlin generic locals already were (a
  one-argument `Box<String>` is `Box`, not the malformed `Box<String`, so
  it now resolves through the file's imports). The parameter list itself
  is found structurally: the first parenthesised group that is not an
  annotation's (`@SuppressWarnings("x")`), an attribute's (`[HttpGet("x")]`,
  `#[DataProvider('p')]`) or a keyword's (Rust `pub(crate)`, C/C++
  `__attribute__((…))`, `decltype(…)`). It used to run from the first `(`
  to the last `)`, so the parameters of a method behind an annotation
  argument, and the first parameter of every Rust `pub(crate)` function,
  were never typed. Dart's named and optional groups (`{Type a}`,
  `[Type a]`) are opened up.
- C++: a class template is its own type (`QMap<Key, Handler>` → `QMap`,
  `std::vector<Widget>` → `vector`), and a call through `->` on a variable
  declared as one reaches its first argument (`sk_sp<DisplayList> dl;
  dl->Dispatch()` → `DisplayList::Dispatch`, whatever the smart pointer is
  called). Every template, containers included, used to be read as its
  first argument for every call, so `widgets.size()` reached
  `Widget::size` and `dl.reset()` `DisplayList::reset`. The plugin marks
  `->` calls (`RefRecord::arrow`) and records the pointee under a `#deref`
  local / field / parameter entry.
- **Kotlin records a call's receiver whatever its shape** (FINDINGS A3).
  Only a plain identifier was kept: `this.x.m()`, `a.b.m()`, `Foo().m()`,
  `x.a().b()`, `(…).m()`, `x!!.m()`, `super.m()` and package-qualified calls
  got an empty receiver and were resolved as bare names —
  `other.stream.close()` bound to the enclosing class's own `close` at
  `high`, `super.onCreate()` to the override itself. Receivers are now
  rebuilt from the tree the way the other plugins record theirs (`a.b`,
  `this.x`, `x.a()`, `(…)`), without line breaks and with argument lists
  (often whole lambda bodies) elided; `x!!` is `x`; a constructor call
  `Foo(…)` is its type, as `val x = Foo(…)` is typed; `this@Outer` is
  `Outer`. `kotlinx.coroutines.runBlocking { }` and `File(p).readText()`
  now reach the external-module refusal.
- Kotlin extension functions. `expr.ext()` resolves to an extension in
  scope — declared in the calling file or imported by name, also through a
  companion object (`okhttp3.HttpUrl.Companion.toHttpUrl`) — unless the
  receiver's known type declares that member; a single import-bound
  extension is `high`. Duck-typed fan-out no longer offers an extension the
  caller cannot see (another package, not imported) nor a top-level
  function that is not an extension. A superclass written as a constructor
  call (`: Base()`) or a delegation (`I by x`) is recorded as a base, and
  every class and object as a class record, so inherited methods resolve.
- **`super.m()` / `super().m()` resolves through the caller's declared
  base chain** (every language whose plugin records bases). It was
  name-matched onto every same-named method except the caller's own:
  `super.onCreate()` reached every workspace `onCreate`. Where the plugin
  records every class (Python, Kotlin), a chain that leaves the tree is
  refused as `super-base-out-of-graph`; elsewhere a miss keeps the old
  reading.
- Java, Kotlin, C#: a bare call to a member the calling class declares or
  inherits, whose name the file also imports from a dependency, is that
  member — not every same-named callable in the tree.
- Kotlin visibility is read from the `visibility_modifier` token, as Java
  and C# now are: an annotation argument no longer hides `private`.
- Python: a receiver chain wrapped over lines (`(self\n  .repo\n
  .quux())`) is rebuilt as `self.repo`, keeping the self-field type the
  one-line form has (FINDINGS A7).
- **A call written through an import of a workspace module binds inside
  that module** (FINDINGS A4, A5; JavaScript, TypeScript, Python, Go).
  JavaScript/TypeScript qualified names carry no module, so `svc.spawnJob()`
  after `import * as svc from './svc'`, `legacy.run()` after `const legacy =
  require('./legacy')` and a named import's `spawnJob()` were looked up by
  bare name and bound to whichever same-named function was indexed last —
  a decoy in `src/zzz/` won. Python and Go module-qualified calls
  (`pkg.sub.jobs.Runner().m()`, `from . import helpers; helpers.f()`, `r :=
  jobs.NewRunner(); r.M()`) bound the right target plus every same-named
  method duck typing found. The import is now followed to the file it
  names — for a relative JS/TS specifier the file Node/TypeScript would
  load (extension and `index` probing, `.js` written for a `.ts` source),
  for a workspace package its own directory (`index` or Deno `mod` entry),
  for a path alias or a Deno root-relative `/x.ts` every file whose path
  ends like it, ranked by the importer's own package and then by
  proximity; a Python module by its dotted name, relative imports made
  absolute; a Go package by its import path below `go.mod` — and the call
  is looked up there, through the module's re-exports (`export *`, `export
  { a as b } from`, `export * as ns`, `module.exports = { … }` /
  `require(…)` / `new X()`, a package `__init__.py`'s `from .x import y`
  and star imports). A typed or constructed receiver binds to that type's
  methods and bases: `new svc.Runner().start()`, `pkg.Runner().m()`, a Go
  value a package function returned (`r, err := jobs.Open(p)`, by the
  function's declared result type — another package's type is looked up
  there, a dependency's is filed as external — typed from the end of its
  `:=` to the end of its block), a parameter of a package type (`t
  *util.T`), and a Go bare call in the calling package's own directory. A
  single exact binding is `high`.
- The call is refused and recorded as `not-in-imported-module`
  (`{"module": …}`) only when that lookup is decisive: the receiver is the
  module itself (`mod.f()`, `import { f }; f()`) and the module — every
  file an alias may name — defines nothing by that name, or the module's
  file cannot be found. A path through a module-level value (`pkg.Var.m()`,
  `mod.instance.m()`, a default export cgg cannot name), the result of a
  call (`useThing().m()`, a builder chain off `new X()`), a class whose
  bases may hold the method, a Go type whose embedded fields may promote
  it, or several files that each provide a different callable, keeps the
  resolver's earlier readings.
- Plugins record what that needs: JS/TS `re-export` and `local-export`
  import records (`export … from`, `export { a as b }`, `export default
  X`, CommonJS `module.exports` / `exports.k`) and TypeScript `import x =
  require('./m')`; Python's importable module name in `FileFacts::packages`;
  Go's own package import path (a `package-path` record) and values made
  through an imported package (`r := jobs.NewRunner()` is typed as that
  call, `w := &jobs.Runner{}` as `jobs.Runner`); Go parameters keep a
  package qualifier (`t *util.T` is `util.T`); a JS/TS file's own package
  (`package-name`) and a default export it cannot name (`<value>`). A Go
  method on a generic type keeps its owner (`func (m *Map[K, V]) Get` is
  `pkg.Map.Get`, was `pkg.Get`).
- **A bare call no longer binds to a method of an unrelated type, nor to
  another package's sub** (FINDINGS A6). The cross-file name fallbacks
  (the scoped and the global by-name lookups) now apply each language's
  unqualified-name scope, as the intra-file linker already did for some:
  Python, Rust, JS/TS and PHP never reach a method (`collect()` is not
  `Dates::collect`, `list(x)` not a generated `Command.list`); Go reaches
  its own package's directory only; Perl its own package only, intra-file
  too (`zlist()` in `package main` is not `Repo::zlist`); Java and C#
  reach constructors, statically imported members, and the members of the
  calling class, its enclosing classes, their bases and — by dispatch —
  the overrides in classes derived from them. A definition nested in the
  calling function is always in scope. Kotlin, Groovy, Scala, C++, Swift,
  Dart and Objective-C are unchanged: lambdas with receiver, closure
  delegates, argument-dependent lookup and unrecorded base types make
  their bare-name scope a matter of types cgg does not have. Perl now
  records `Pkg->m()`'s class as its receiver; it read as a bare `m()`.
- Java `import static a.b.C.m;` resolves exactly (the member name was
  appended to a path that already ended in it, so it never matched and
  fell to name matching), `import static a.b.C.*;` is recorded as a
  wildcard, and C# `using static` brings a class's members into scope.
- Same-named callables are never chosen by indexing order. The scoped
  by-name lookup returns the callable in the file it matched (it returned
  the last callable with that qualified name anywhere — a Zig `assert`
  copied into a test case won over `std.debug`'s). Copies of one qualified
  name are narrowed by evidence to one — the copy in a module the file
  imports (path, segment-aligned: `-import(lists, …)` is never `lists1`),
  else the caller's own file, else the one in its directory — and with no
  evidence bind nothing, recorded; the same holds for the bare-name
  fallback through a module alias (`const Type = @import("Type.zig");
  Type.fromInterned()` is `Type.zig`'s, an external `matcher.expect()`
  none of the workspace's `expect`s).
- A copy is a file: the overloads or clauses one file declares under a
  name stay together (a two-arity Erlang function in the caller's
  directory was dropped as two copies). Copies of the very module a call
  names (`cerl:f` in the compiler and in two test-data suites) resolve to
  the one outside test code when neither the caller's file nor its
  directory holds one.
- A local shadows an import of the same name. Go records a parameter or
  `:=` local named like an import binding (`c *app.RequestContext` in a
  file importing `c ".../client"`) over its scope, and a Python, JS or TS
  parameter named like an import is the receiver, not the module: such a
  call keeps the reading it had rather than being refused as a miss in
  the package (FINDINGS R9).
- Java and C# resolve a bare name to a member of the calling class or one
  it inherits before any import (JLS 15.12.1), binding the whole overload
  set; an import or `import static q.C.*` reaching an overloaded member
  binds the set too. Overloaded inherited methods (`testQuery` on a
  shared test base) and statically imported overloads (`CookieUtil.add`)
  were not bound at all (FINDINGS R10).
- JS/TS: a package's `exports` map (`package.json`, `deno.json`;
  conditional targets and `*` patterns) names the file a sub-path
  specifier reaches (`@std/assert/instance-of` → `instance_of.ts`,
  FINDINGS R11).
- External packages are labelled external, not refused (FINDINGS R12). A
  bare JS/TS specifier is matched only whole and inside the importer's own
  package (`baseUrl`, `NODE_PATH`) unless it is a path alias (`@/`, `~`,
  `#`, `$`, a tsconfig `paths` prefix or catch-all `"*"`) or a package the
  tree names: `next/navigation` no longer reaches a `navigation.ts`, nor
  `react` another package's `react/` directory. A specifier that names no
  file is a dependency; so is one matched only by that guess (a test stub
  of the package) that lacks the name; and a workspace package that
  re-exports a dependency (`import dayjs from "dayjs"; export default
  dayjs`, `export * from "@testing-library/react"`) labels the call with
  the dependency. Go in module mode: an import path no `go.mod` covers is
  a dependency even when a directory shares its name (`reflect`).
- JS/TS refusals need a module cgg can read: a value it cannot
  (`module.exports = { ...x }`, a default export naming a variable,
  TypeScript `export = make()`) is no proof any name is absent;
  `module.exports = { ...require('./x') }` re-exports `./x`'s names;
  `module.exports = require('./m')` and `export = require('./m')` carry
  `./m`'s value as their own (an instance's class methods resolve); a
  relative module cgg did not analyze (`types.d.ts`) is decisive only for
  `mod.f()`; a default-exported class with no constructor is
  `class-without-explicit-init`.
- Zig: `const addRunArtifact = link.addRunArtifact;` is recorded (an
  `alias` import record) and followed to the file `link` is, and a bare
  name the calling file declares is never bound to another file's copy
  (FINDINGS R13).
- Erlang `m:f(…)` names module `m` (FINDINGS R14). The grammar nests the
  call inside a `remote` node and the plugin had read only the call, so
  every remote call was a bare `f`: `wxWindow:refreshRect(…)` inside
  `wxDialog:refreshRect` bound to itself, `lists:map` to a local `map`.
  The call is now `m:f` with receiver `m` and binds `m`'s `f` only — the
  function of the call's arity, `high` when that is one — in-file when
  `m` is the file's own module. Erlang receivers are no longer rewritten
  by type inference (a `file` receiver had become a `File` some function
  returns).
- F#: a bare call never reaches a type's member (FINDINGS R15). Dart: the
  scoped lookup binds only in a file the caller imports, not in a file
  whose path merely contains an imported name (FINDINGS R16).
- Java/C#: the calling class a bare name resolves in is its qualified
  owner, not its bare name (FINDINGS R17). The member lookup added for
  R10 keyed the class by its last segment, so a call inside a nested
  `Nimbus.X._Fields` bound every generated class's
  `_Fields.findByThriftId` (220 targets) and `unset_aze()` reached
  `Supervisor`'s copy; the bare-call scope test likewise accepted any
  class sharing the caller's bare name. A class now counts by its
  qualified path, or through a recorded base.
- Java/C#: copies of one class (one qualified name vendored into several
  samples or modules) narrow to the caller's copy — the one sharing the
  longest directory prefix with the calling file; a tie is refused, never
  fanned out (FINDINGS R18). `InitializeComponent()` in a WinForms sample
  no longer reaches every sample's designer file.
- Java/C#: a bare call to a member that a class derived from the calling
  class overrides is a virtual call: it binds the member and those
  overrides (never a sibling class's), and over `--fanout-cap` it is
  refused and recorded as `fanout-cap-exceeded` (FINDINGS R20). Binding
  the declaration alone had left every override looking uncalled (285
  dead findings newly `high`, `ImmutableActionSet.EmptySet.addOne`).
- Zig: `const assert = std.debug.assert;` follows the alias to the module
  the tree holds (`lib/std/debug.zig`), at `high`; where the aliased
  module is not in the tree (`std` outside the Zig repository) the call is
  external, never name-matched to a workspace `assert` (FINDINGS R19:
  7,255 wrong `assert` edges in `tigerbeetle`, 125 in `ghostty`).

- **Parameters and locals shadow other names** (WS14; JavaScript,
  TypeScript, Python, Lua, Scala, Kotlin, Swift, Rust, Dart, OCaml, Zig).
  Plugins now record every parameter and local variable with the span it
  is in scope over (`FileFacts::locals`, from grammar node kinds). A bare
  call through one — `cb()` with a parameter `cb`, `t("…")` after `const
  { t } = useLocale()`, `f x` inside an OCaml function taking `f`, a
  pytest fixture parameter — calls the value it holds, so it is no longer
  name-matched onto a same-named function elsewhere; the site is recorded
  as the new unresolved reason `shadowed-by-local`. A declaration is in
  scope after its initializer (`let now = now();` still reaches the outer
  `now`); a local that is the import its declaration makes (`const m =
  require('./m')`), one aliasing a same-named member (`var pick =
  H.pick`), or one named like an import of the file keeps the import
  reading; a typed local still enters its type's call operator; a local
  may hold a closure another function of the file returns. A receiver
  headed by a local is that value, not a module of the same name.
  Minified bundles (a line over 2,000 bytes) are left as they were.
- Lexical scope for bare calls beyond Python: JavaScript, TypeScript,
  Lua, OCaml, F#, Scala, Kotlin, Swift, Rust, Dart, Haskell and Julia
  bind a call to the innermost visible nested definition (three local
  `let rec go` in one OCaml file), and in OCaml, F# and Lua a later
  same-scope binding shadows an earlier one.
- **Dart library scope.** A bare call binds to what the file's library
  (its parts) and its imports provide — the imported library's top-level
  functions and everything it `export`s, filtered by `show`/`hide`;
  `package:<name>/x.dart` is `lib/x.dart` of the in-tree `pubspec.yaml`
  naming `<name>`; a prefixed import is reached only as `p.f()`. A name
  no in-tree import provides is external (`package:test`'s `expect` no
  longer binds to a workspace file declaring an `expect`). The plugin now
  records `export`, `show`/`hide`, `part`/`part of` and the pubspec
  package.
- **PHP namespaces.** `X::m()` binds the method of the class `X` names
  through the file's namespace and `use` table (grouped `use A\{B, C}`
  included), a dependency's class of the same short name is external,
  `parent::m()` is the caller's base's, and `f()` is the namespace's
  function, else the global one. Copies of one function in several files
  narrow to the one the caller's `require`/`include` chain reaches, or
  bind nothing. The plugin records each class's qualified name and its
  `require`/`include` statements.
- **Zig module paths.** A call through file-level `@import`s and aliases
  (`std.debug.print()`, a typed receiver `pt.navAlignment()` with `pt:
  Zcu.PerThread`) binds the function the file the path ends in declares,
  following `pub const f = @import("x.zig").f` re-exports; a module a
  `build.zig` declares with `addModule` is the tree's whatever its root
  file is called (`@import("xev")` → `src/main.zig`); a module the tree
  does not hold is external.
- **Scala.** A bare call reaches the calling class, its bases (`extends
  A with B` now records both), the objects the file imports members of
  (`import a.Obj._`, `import a.Obj.m`, with the object's own bases), and a
  package object's members — never an unrelated class's member
  (`assert` is not some suite's `assert`); a member the calling class
  inherits outranks an import. Traits are scopes (their methods are
  `Trait::m`). An import binds only the name it names.
- Elixir: a bare call reaches the calling module and the modules it
  `import`s or `use`s (options after the module name ignored). Perl: a
  bareword before `=>` is an autoquoted key, not a call.

- **Interface and abstract dispatch no longer leaves overrides looking
  dead** (Java, C#, Python, Rust, and declaration nodes for TypeScript,
  Swift, Scala, Dart). Outside Rust, nothing linked a called base or
  interface member to the members that override it, so an override
  reached only through `Validator v = …; v.member()` was reported dead at
  `high`; Java and C# declared a dispatch model they did not have. Under
  `--dead-code` / `--dynamic-dispatch` the declaration → override fan-out
  that Python had (`dispatch:inheritance`) now runs for every language
  that records class bases (Java, C#, Kotlin, Scala, Groovy, TypeScript,
  JavaScript, Swift, Dart, PHP, Ruby), walking bodiless intermediate
  classes and, in Java, an anonymous class body's own base. A base member
  whose override is called is a dispatch surface (`implemented-trait-surface`,
  as for Rust traits). An override of a contract the tree does not declare
  — `@Override`/`override` with no in-tree base member, a C# explicit
  `void I.M()`, a Rust impl of an outside trait, a Python method of a class
  with an outside base — carries the new evidence
  `implements-external-contract` and is never `high`: the runtime calls
  it. An unresolved same-name site whose receiver is a variable, a type
  parameter or an unknown type, and a site refused over `--fanout-cap`, are
  now doubt rather than contradiction, but only when the site could legally
  call the member (a Java/C# `private` member from outside its class, or a
  package-private one from another package, is never such a site's
  target); a `super.m()` refused as outside the tree is no doubt for
  in-tree members (except Rust, whose `super::` is a module).
- Java and C# record every class with its bases (`FileFacts::classes`), so
  `super.m()` / `base.M()` whose chain leaves the tree is refused as
  `super-base-out-of-graph` instead of being name-matched onto an unrelated
  workspace member (`base.OnPaint()` → `Other.OnPaint`). C# `base.M()` is
  read as `super` and now binds to an in-tree base member. An inherited
  member reached through a chain of same-named class copies narrows to the
  copy nearest the caller (`nearest_class_copies`).
- TypeScript interface members and `abstract` methods, Swift protocol
  requirements, Scala abstract `def`s and Dart abstract methods are emitted
  as bodiless declaration nodes (tagged `abstract`), so a call typed to the
  interface binds to its declaration — the Rust model — and dispatch fans
  out from there. Duck-typed fan-out and in-file bare-call resolution prefer
  a concrete candidate over such a declaration. TypeScript `abstract class`
  now owns its members (`A.draw`, was `draw`), `extends A implements B`
  records both bases, Swift and Dart record supertypes, and Dart mixins own
  their members.

- **Scope and type follow-ups to WS14** (WS14b; Rust, Zig, Perl, PHP,
  Scala, Kotlin, OCaml).
  - Rust: a pattern binding is in scope after its value, not in it —
    `if let Some(parts) = parts(..)` / `while let` / `for x in x()` call
    the outer function again, and the binding now covers the `if`/`while`
    body (not its `else`). A macro invocation (`err!(…)`) is never
    shadowed by a value of the same name (`RefRecord::macro_call`).
  - Zig: locals are typed from what is written (`const x: ?*T`, `T{…}`)
    or from what the called function is declared to return (`self.m()
    orelse return`, `try IO.init(…)`, another file's function followed
    through its return type), parameters with optional/pointer/`const`
    markers peeled. A receiver typed as a container reaches that
    container's member — containers are recorded with their spans
    (`FileFacts::type_spans`), including `@This()` aliases and
    container-level aliases such as `pub const frame =
    Functions(@This()).frame;` / `const C = Common(Self)` — and a name the
    container does not declare is refused. A call on a type function's
    result (`list.Managed(T).init()`) reaches the struct it returns, or is
    external / refused, never a same-named `init` of the caller's file.
    A function-local `const X = @import("x.zig").X` is followed; `const
    fatal = std.process.fatal;` in a function no longer shadows. A typed
    receiver the lookup cannot follow is read as written (as C++).
  - Perl: `$self->m()` on the sub's invocant (`my $self = shift;`, `my
    ($c, …) = @_;`, a signature's first parameter, `shift->m`) binds the
    caller package's `m`, else the first up its bases (`use parent`/`use
    base`, `@ISA`, and — from a small stdlib table — `use Mojo::Base
    'X'`, Moose/Moo `extends`/`with`); inherited from a base outside the
    tree it is external. `$self->SUPER::m()` starts at the bases.
  - PHP: of several global definitions none of which the caller's include
    chain reaches, one declared inside a conditional (`if
    (!function_exists('f'))`) yields to the one unconditional definition
    (medium); two unconditional copies stay refused.
  - Scala: a bare call reaches the member of the type around it, else its
    bases, each base resolved through the declaring file's imports
    (exact, relative, wildcard) and package — not by simple name — and a
    companion object's members are not the class's. `this(…)` in an
    auxiliary constructor is a construction of the class, not a call to
    its `def this` members. A bare name an explicit import brings in from
    a package the tree does not declare is `external-module`.
  - Kotlin: inside `x.run { … }`, `x.apply { … }`, `with(x) { … }` a bare
    call is `x`'s member when `x`'s type declares one, else the enclosing
    scope's call it was before (`RefRecord::implicit_receiver`); a
    lambda or object expression sees the parameter types of the function
    around it.
  - OCaml: a call inside a non-`rec` `let f … = …` to `f` is never that
    binding itself (`RefRecord::not_def`); under `let rec` it is.
- Not covered (WS14b): Zig receivers that are field chains
  (`page.rows.ptr()`, `priv.config orelse …`); Perl Moose/Moo `has`
  accessors; PHP functions with two unconditional copies (WordPress
  `__`); Scala bare calls bound in-file to another class's same-named
  member; Kotlin primary-constructor properties as receiver types.

- **Functions passed as values are references in Java, C# and more Python
  positions; reflective lookups by a literal name are doubt** (WS6,
  FINDINGS B3). Java never read a method reference and C# never read a
  method group, yet both plugins declared the value-reference signal, so
  a method whose only use was `xs.forEach(this::onItem)`,
  `new Thread(this::run)`, `Type::new`, `Select(Double)`,
  `evt += OnChanged`, `new EventHandler(this.OnClick)`,
  `Func<int,int> f = Triple` or `nameof(Named)` was reported `high`
  dead code. Such a site is now recorded as the call through its
  receiver it stands for (`RefRecord::value_ref`) — resolved by the same
  steps a call is (typed receivers, `this`/`super`/`base`, the calling
  class and its bases, imports) — and every edge it yields is tagged
  `reference`. A C# member read through a variable (`value.Value`) is not
  taken as a method group: it is a property far more often. Python now
  also reads `return f`, `yield f`, a bare decorator `@deco`, a default
  `cb=f`, a comprehension value `{k: f for …}`, `x is f` (each kept only
  where the file defines or imports the name, or through `self`/`cls` or
  an imported module), and `a = b = f`. A value-position name no callable
  carries, or that a local binding shadows, is dropped before
  resolution.
  - These sites are recorded only when reference edges are kept
    (`--reference-edges`, or `--dead-code`, which turns it on): **the
    default graph is unchanged** (full corpus, 283 repositories: 0 edges
    added, removed or rescored; 37 more Python `value-ref-*` unresolved
    records, all from chained assignments).
  - Reflection: Java `getMethod`/`getDeclaredMethod("m")`, C#
    `GetMethod("M")`, Ruby `send(:m)` and PHP `call_user_func('f')` are
    now captured (Java's call node has no `function` field, and the C#,
    Ruby and PHP plugins never ran the capture), and a reflective lookup
    by a literal name caps a same-named finding at `medium`
    (`name-collides-with-screened-site`, screen `reflection`) — it never
    becomes an edge. A module load (`require("x")`, `import_module("x")`)
    names a file and caps nothing (screen `module-load`).
  - A plain value reference naming a function or method from its own
    file is doubt for that callable as well as for a closure.
  - Dead code, full corpus: 1,873 findings leave `high` and none enter it
    — Java 1,059 (708 live through a reference from live code, 322
    referenced only from dead code, 26 reflection, 3 unresolved
    reference sites), C# 723 (629 / 75 / 1 / 18), Python 91 (85 / 5 /
    0 / 1). JabRef 267 → 12, Avalonia samples 36 → 4, eShop 22 → 4,
    MediatR 11 → 2, Newtonsoft.Json 144 → 116.
- Not covered (WS6): a C# method group or Python attribute reached
  through a variable (`handler.OnClick`); Kotlin/Scala/Swift/Dart
  function references (`::f`, `f _`); a reflective lookup caps every
  same-named callable of the language, not only the receiver's type's.

- **Methods a framework or runtime invokes by annotation, signature or
  registration are dead-code roots** (WS7, FINDINGS B4). Each was
  reported `high` dead code because nothing in source calls it. New
  framework rules (all `node: false`: they mark a root and mint no entry
  node) cover:
  - Java lifecycle and DI: `@PostConstruct`/`@PreDestroy` (JSR-250),
    Spring `@Bean`/`@EventListener`/`@TransactionalEventListener`, Guice
    `@Provides`/`@ProvidesInto*`/`@Inject`, Dagger `@Provides`/`@Binds`/
    `@Multibinds`/`@ContributesAndroidInjector`, JSR-330 `@Inject`,
    Gradle `@TaskAction` and task input/output getters, Gradle's service
    registry (`@Provides`, and `configure` on a
    `ServiceRegistrationProvider`), Gradle model rules, Jackson/Moshi
    (de)serialization members, EventBus `@Subscribe`.
  - Java serialization: `readObject(ObjectInputStream)`,
    `writeObject(ObjectOutputStream)`, `readObjectNoData()`,
    `readResolve()`, `writeReplace()` — matched by name *and* parameter
    list (`signature_methods_for`), so a `readObject(String)` helper
    stays reportable.
  - Test data sources (`--include-tests`): the member a JUnit
    `@MethodSource("p")` (bare form: the test's own name;
    `Class#m` qualifies the owner) or `@ArgumentsSource(X.class)`, an NUnit
    `[TestCaseSource("X")]`/`nameof(X)`/`typeof(T)`, or an xUnit
    `[MemberData(nameof(X), MemberType = typeof(T))]`/`[ClassData(typeof(T))]`
    names (`member_sources_for`); TestNG `@DataProvider` and lifecycle
    annotations; NUnit `[TestCase]`, `[TestCaseSource]` and fixture hooks;
    JUnit 4 `@Parameters`. Names in attribute arguments are read only to
    root a member of the named (or the annotated) class — never as an edge.
  - C# `[OnDeserialized]`/`[OnDeserializing]`/`[OnSerialized]`/
    `[OnSerializing]` and Newtonsoft `[OnError]`.
  - C/C++: a function named by identifier in `signal`, `atexit`,
    `at_quick_exit`, `on_exit`, `pthread_create`, `pthread_once`,
    `pthread_key_create`, `qsort`, `bsearch` (and `std::call_once`). The
    C plugin now runs the registrar-argument capture the C++ plugin
    already had.
  - The C/C++ → asm FFI linker no longer turns a *value* reference into a
    call edge (`atexit(_fini)`, `run_handler(name, …)`).
  - **The default graph is unchanged except one wrong edge** (full corpus,
    283 repositories, `hcl-terraform-aws` timed out on the old side): one
    C++ `ffi` edge removed (`run_handler(name, value)` bound to an asm
    label `name`); 0 added or rescored; no `<framework-entry>` node or
    edge changes. Audit records: +83 C/C++ `value-ref-*` unresolved
    records for registration arguments that name no callable (data
    pointers in `qsort(entries, …)`).
  - Dead code, full corpus, none newly `high`: 1,644 findings leave `high`
    — Java 1,609 (DI providers 704, serialization hooks 469, Dagger
    bindings 217, Gradle model rules 78, Spring 53, Jackson/Moshi 34,
    Gradle tasks 16, service-provider `configure` 13, JSR-250 10, other
    live through a newly rooted caller 15), C# 35 (serialization
    callbacks). With `--include-tests`: 2,178 (Java 2,130, adding 440
    test data sources; C# 48). groovy-gradle 639 → 44, storm 453 → 11,
    kapua 240 → 11, nextcloud-android 164 → 4, JabRef with tests
    304 → 10, Newtonsoft.Json 116 → 83.
- Not covered (WS7): NUnit `[ValueSource]` (parameter attributes are not
  recorded); a data source inherited from a base test class and not
  qualified; Kotlin/Groovy copies of these annotations; C `sigaction`
  handlers, function pointers in struct fields, `std::thread t(fn)` and
  algorithm comparators; Newtonsoft.Json's `#if`-split methods misparsed
  as callables named `if` (extraction, WS8).

- **Extraction bugs across twelve languages (WS8, FINDINGS A8, A9, A10,
  C5).** Each one either hid callables (so their calls had no source or
  no target) or minted callables and edges that do not exist:
  - **Dart**: a class method's callable covered only its signature, so
    every call in a method body had no source (dart-flame: zero edges
    from any method). Methods, getters, setters, operators and
    constructors now span their bodies. A bare call inside a method is
    first the enclosing class's member, and across files reaches only a
    library function or a member of the calling class's ancestry, never
    a method of an unrelated class.
  - **Scala**: `b.m()` was recorded as one name `b.m`; the member and its
    receiver are now split (`new T(…).m()` reads as a `T` receiver).
    Paren-less sites (`b.size`, a bare `helper`) are recorded too, kept
    only when some `def` is declared without a parameter list under that
    name, bound only through a typed receiver or scope (never by name
    fan-out), and leave no audit record when they bind nothing (a value
    read, not a call). The same rule applies to the new paren-less sites
    of Ruby and is what `RefRecord::paren_less` marks.
  - **C**: functions returning a pointer (`char *f(void)`) were dropped;
    a pointer-to-function variable (`int (*fp)(int);`) was recorded as a
    function; a macro invocation with no `;` (`LIST(X)` then `int
    helper(void) {…}`) named the next function after the macro and drew
    an edge to it (A8).
  - **C/C++ headers**: a `.h` whose only C++ is `virtual` members was read
    as C and lost them.
  - **C++**: a local constructed with arguments (`std::ifstream
    info(path);`) became a callable (A9); `ns::Foo x` parameters were
    read as `name: Type` and named `ns`; a definition under a macro
    folded its return type into its qualified name (`std::string
    to_string`, `ERL_NIF_TERM wxeReturn::make_bool`).
  - **Julia**: every `function f()` drew a `high` self-edge from its own
    signature (A10).
  - **C#**: `#if`/`#else` splitting a statement or a method header
    produced callables named `if` and namespaces named after `#if`
    symbols (Newtonsoft.Json); a file that does not parse is re-read with
    its conditional directives blanked (offsets unchanged). `new
    Alpha().Run()` now resolves on `Alpha` and up its bases; a call
    through a typed receiver its type does not declare reaches an
    extension method on that type (`p.Faker()`, `new P().Faker()`).
    `partial` method parts cap at medium in the dead-code report.
  - **Ruby**: a bare paren-less call (`helper`) is recorded unless a local
    of that name is in scope (Ruby's own rule); a bare call reaches the
    calling class's method, a superclass's or an included module's, or a
    top-level one — never an unrelated class's method.
  - **PHP**: `$this->m()` bound nothing; it now resolves on the calling
    class, its bases and its `use`d traits, and through a dependency's
    base is external (`$this->assertCount()` is PHPUnit's).
  - **Lua**: `function M.f()` was named `M.f` as one simple name and
    calls as `M.f` / `obj:m` text, so cross-file calls never matched;
    names and receivers are split, assigned functions (`M.f = function`)
    and named-table fields are callables, a call through a `require`d
    module binds in that module's file (a module no file is: external),
    and a bare call never reaches a table member.
  - **Elixir**: a capture `&f/1` / `&M.f/2` is a value reference of that
    arity (with `--reference-edges` / `--dead-code`), and its operand is
    no longer a phantom call to `f/0`.
  - **Python**: a local bound to its own lambda (`f = lambda: …; return
    f`) is that function when named as a value.
  - **Kotlin**: a top-level one-line `object X { fun f() = 1 }`, which the
    grammar misparses, keeps its scope (`X.f`).
  - **Java**: the `static` checks read the keyword token, not text an
    annotation argument can contain.
- Already fixed by earlier work: TypeScript `private`/`protected`
  visibility (WS2) and `abstract class` scope (WS5).
- **Calls written with explicit type arguments are calls of the named
  function** (WS9, FINDINGS C1, B5; C++, Go, Dart, C#, Scala, Swift, F#,
  Julia). Each was either dropped silently or recorded under a name
  that kept its type arguments, which no callable carries, so the site
  was screened as external:
  - **C++**: `f<int>()` (`template_function`) was skipped outright;
    `b.m<int>()`, `B::s<int>()`, `ns::f<int>()`, `b.template m<int>()`
    and `x.Base::template f<int>()` kept `<int>` in the name. The name
    is now read from the tree without its template arguments or the
    `template` disambiguator, and the scope is split on the tree's
    nested qualified names, so `::` inside an argument (`f<std::string>`)
    no longer cuts the name.
  - **Go**: `F[int](x)` and `pkg.F[*T](err)` parse as a conversion to a
    generic type, and `F[int](a, b)` as a call through an index
    expression; both were dropped. They are recorded as calls when the
    head is a bare name or a package the file imports (Go methods take
    no type parameters, so `x.f[k](v)` on a value stays an element
    read, as does any index that is a literal or an expression).
  - **Dart** `f<int>()` / `b.m<T>()` (`instantiation_expression`) and
    **Scala** `f[Int]()` / `b.m[Int]()` (`generic_function`, named
    `f[Int]`) are calls of what they wrap.
  - **C#**: `a.M<T>()` kept the name `M<string>`; `x?.M()` was dropped
    (B5). Both are recorded as the plain member call, and a
    null-conditional receiver (`x?.y.M()`) reads as `x.y`.
  - **Swift**: `Wrap<Int>.s()` in expression position is parsed as two
    comparisons around an implicit-member call. Comparison operators do
    not associate in Swift, so that nesting (with no space before `<` or
    between `>` and `.`) is read as the static call `Wrap.s()`.
  - **F#** `f<int> x` (a type application) was dropped; **Julia**
    `Foo{Int}(x)` kept `{Int}` in the name, and a short-form method with
    type parameters or a return type (`f(x::T) where {T} = …`,
    `h(x)::Int = …`) was not a definition, its head recorded as a call
    to itself.
  - Java, Kotlin, TypeScript, Rust (turbofish) and Groovy already
    resolved these forms.
- **The step-1c scoped lookup is evaluated per name** (cross-file
  resolver). Building every file's map of same-named definitions in
  files matching its import fragments read every file of the language
  against every fragment, for every file: 20 s of CPU on
  `hcl-terraform-aws`, which therefore timed out at
  `CGG_REPO_TIMEOUT=60` under corpus load. The answer for each name is
  unchanged (same candidates, same order, same cap of 8).
- **A receiver written in a non-bare shape resolves as its bare, typed
  form** (WS10, FINDINGS C2). Every plugin recorded a receiver as its
  raw text, so `(f).m()`, `((Foo) o).m()`, `(o as Foo).M()`,
  `(await x).m()`, `f!.m()` and `(*p).m()` bound nothing, and a
  construction (`new Foo().m()`, whose text starts with a lowercase
  `new`) was fanned out by name to every same-named method, decoys
  included. A shared reader (`cgg_lang::receiver`) now looks through
  parentheses, `await`/`try`, non-null assertions and dereferences, and
  reads casts and constructions as the type they name, by grammar node
  kind: Java/C#/C/C++ casts, `as` (C#, TypeScript, Kotlin `as`/`as?`,
  Swift `as!`/`as?`, Dart), TypeScript `<Foo>x`, Go `x.(T)`, C++
  `static_cast<T*>(x)` and Scala `x.asInstanceOf[T]` (cast operators
  spelled as calls are listed in `cgg_core::stdlib::CAST_INTRINSICS`);
  `new Foo(…)` (Java, C# with or without an initializer, JS/TS, PHP,
  Scala, Groovy), `Foo(…)` where the language constructs by calling the
  type (Python, Kotlin, Swift, Dart, Scala, C++), `Foo{…}` / `&Foo{…}`
  (Go, C++) and Ruby `Foo.new`. Such a receiver is flagged
  (`RefRecord::typed_receiver`): it is looked up on its type and up its
  bases whatever its case (Go's `&server{}`), is never fanned out by
  name, and keeps C# extension-method and Solidity `using` lookups. A
  parenthesised expression with no name (`(a + b).m()`) and a call's
  result (`make().m()`) keep their old reading. Python: a receiver type
  the calling file declares is that file's class, never a same-named
  class of another file.
  - **TypeScript**: `.ts`/`.mts`/`.cts` files are parsed with the
    TypeScript grammar instead of TSX (`LanguagePlugin::ts_language_for`).
    TSX reads `<Foo>x` and `<T>(x) => …` as an unclosed JSX element and
    lost every call after it in the file.
  - **Null-conditional calls**: Dart `x?.m()` and PHP `$x?->m()` were
    never recorded; they are now the member call they are (C# `x?.M()`
    was already fixed by WS9).
  - **Solidity `using L for T;`** (and `for *`): a call on a value typed
    `T` that `T` does not declare reaches library `L`'s function.
  - **Scala**: calls through a dependency are refused like Java's —
    imports are judged against the tree's packages, and a receiver
    headed by a package every file sees without an import (`math.ceil`,
    `sys.error`, `java.util.UUID`; `cgg_core::stdlib::SCALA_IMPLICIT_PACKAGES`)
    is external unless a local, a member `val`, a package segment or a
    class of that name is in the tree. A bare call to a member of the
    caller's class beats an external import, as in Java/Kotlin/C#.
- **Optional, nullable, union and wrapper annotations type a value as the
  class they name** (WS11, FINDINGS C3). Such an annotation used to be
  typed *worse* than no annotation: Python `x: Optional[Foo]` gave the
  receiver `Optional`, which was booked as a stdlib call; `x: Foo | None`,
  `x: "Foo"`, TS `x: Foo | undefined`, Swift `Foo?`/`Foo!`, Kotlin and
  C# `Foo?`, PHP `?Foo $x` / `Foo|null $x`, Dart `Foo? x` and Scala
  `Foo | Null` gave a receiver no type is named, so the call was left
  unresolved. A shared reader (`cgg_core::declared_type`) now removes
  nullability markers, null union members and "maybe" wrappers, and
  unquotes Python forward references. The language-specific names live
  in `cgg_core::stdlib` (`MAYBE_TYPE_WRAPPERS`, `UNION_TYPE_CONSTRUCTORS`,
  `NULL_TYPE_MEMBERS`). Containers (`list[Foo]`, `Option<T>`, Java
  `Optional<T>`) keep their own type. A union of several real types
  (`Foo | Bar`) is left untyped and gets the reading an unannotated value
  gets (medium, capped name fan-out). It is never bound to its first
  member, and a TS return type `Foo | Bar` no longer returns `Foo`.
  The reader applies to parameters, return types (`-> Optional[Foo]`,
  `-> Foo?`, `): ?Foo`), Python class and `self.x: T` field annotations,
  and Kotlin/C# nullable locals and properties. Related fixes:
  - A default value is no longer part of a parameter's type: `x: Foo =
    None` was typed `Foo = None`, and a C# `Foo x = null` was named
    `null`.
  - TS optional parameters (`x?: Foo`) are named `x`.
  - Type-first parameters skip annotations and attributes (`@Nullable Foo
    x`, `[FromBody] Foo x`) and the modifiers Dart `required`/`covariant`,
    C# `ref`/`in`/`params`/`this`, and PHP promoted-property visibility.
  - A Kotlin nested type (`Hpack.Reader?`) is its inner type.
  - C# and Kotlin locals are looked up in the calling function first. A
    file-wide last-write-wins map retyped `JArray a` as another method's
    `IEnumerable? a`.
  - C# extension methods whose type-parameter list carries an attribute
    with arguments are recognised.
- **Closure parameters are typed where the type is written or declared**
  (WS11; Dart, Scala, C#). `(Foo x) => x.m()`, `(x: Foo) => x.m()` and
  `case x: Foo => x.m()` type `x` within the closure's own span
  (`FileFacts::scoped_types`). An untyped closure passed positionally to
  a bare call takes its parameter types from the callee's declared
  callback type (`void each(void Function(Foo) cb)`, `def withTempDir(f:
  File => Unit)`, `Action<Foo>` / `Func<Foo, R>`;
  `FileFacts::closure_args`, `type_hints::settle_closure_args`). This
  happens only when every same-language definition of that name agrees,
  the type is concrete (not a type parameter or `Any`/`Object`), and the
  arity matches; otherwise the closure keeps its old fan-out. The Dart
  grammar reads `(x) => x.m()` as `((x) => x).m()`, which made the
  closure text the receiver; the call is now recorded on the body
  expression. Dart `x!.m()` is read as `x.m()`.
  - A/B (283 repos, none excluded), by confidence:
    - **HIGH net:** Python +415 (+125 of them medium→high), PHP +247,
      Dart +220, Scala +118, TS +68, Java +59, Kotlin +41, C# +24.
    - **MEDIUM net:** Dart −68.6k (Flutter `testWidgets((WidgetTester
      tester) …)` callbacks: each `tester.pump()` bound to 4–5 same-named
      decoys, now to `WidgetTester.pump` only), Java −1.0k, Kotlin −0.9k,
      Python −0.2k, Scala +1.3k, C# +0.6k (per-function locals rebind
      2.7k newtonsoft edges to the declared writer/reader type).
    - **Dead code:** 4 findings leave HIGH (2 C#, 2 Python), none
      become HIGH.
- **Function-defining macros generate their functions** (WS12, FINDINGS
  C4; C, C++). `#define DEF_GETTER(n) int get_##n(void) { … }` invoked as
  `DEF_GETTER(x)` defined `get_x` for the compiler but not for cgg: the
  generated names were not callables, calls to them were external or
  unresolved (or bound to a header prototype only), and the macro read as
  dead. An invocation written where items go — file, namespace or class
  scope, with or without a trailing `;`, however the grammar happened to
  parse it — is now expanded one level (parameters substituted, `#`
  stringizing, `##` pasting, `__VA_ARGS__`, GNU `, ## __VA_ARGS__`; no
  rescanning) when the macro is the last same-named `#define` earlier in
  the file or the first one found in the file's `#include "…"` closure,
  and the function definitions of the expansion that parse cleanly
  become callables of the invoking file: methods of the enclosing class
  and namespace in C++, tagged `macro:<name>` (kept out of by-name
  fan-out, reported dead at no more than medium), spans placed inside
  the invocation, calls inside them attributed to them. The expansion
  runs after every C/C++ file is extracted and before header prototypes
  are unified, so a prototype now merges into the generated body
  (`uv__check_close`, `erts_port_task_pre_alloc_init_thread`). What the
  grammar made of the invocation itself (a prototype or field named after
  the macro) is dropped; a macro used as a function header (`TEST(a, b) {
  … }`), an invocation inside a function body, and a file the grammar
  cannot read as a translation unit are left alone. An item-position
  invocation of a function-like macro is credited to it (a reference at
  its first byte, outside every function; the dead-code root
  `toplevel:macro-invocation`), an unexpanded one names its identifier
  arguments (`name_mentions`) and credits an argument that is itself a
  function-like macro (`LIST(DECLARE)`). A function header the grammar
  folded behind such invocations (`DEF(x)\nint f(void) {…}`) now starts at
  its own return type, so the invocations are no longer inside it.
  Plugins record candidates in `FileFacts::fn_macros` /
  `FileFacts::macro_invocations`; `cgg_lang::plugins::c_macro::expand`
  consumes them.
- **A quoted `def` inside a macro is not a definition** (WS12, FINDINGS
  A11; Elixir, Clojure). Elixir `quote do def unquote(name)(…)` became a
  callable named `unquote` with a HIGH self-edge from every `unquote(…)`
  in its module; Clojure `` `(defn ~n …) `` became a callable named `~n`.
  Definitions whose name is unquoted are no longer extracted (`quote`,
  `unquote`, `unquote_splicing` join the Elixir stdlib list). Elixir
  `defmacrop`, `defdelegate`, `defguard` and `defguardp` are now
  definitions. Generating the callable a same-file macro invocation would
  define is not done (the name is usually computed by interpolation).
- **Elixir calls through a module resolve to that module** (WS12b).
  `Mod.f()`, `&Mod.f/1` and `__MODULE__.f()` never resolved: the plugin
  recorded the whole text (`MyApp.Accounts.get`) as the name. The call is
  now recorded as `f` through the module path (`path_receiver`), and the
  resolver binds it to the `f` of the module the path names — through the
  file's `alias A.B`, `alias A.B, as: C` and `alias A.{B, C}` (now one
  normalized `alias` import each), a module nested in the caller's (which
  Elixir aliases automatically), or the full name — picking the clause
  of the call's arity, never another module's `f`
  (`LibIndex::resolve_elixir`). Modules come from `defmodule` (nested
  modules joined with `.`, recorded as `elixir-module` imports). A module
  the tree does not define, and Erlang modules not in the tree
  (`:ets.new`), are external; `:mod.f()` for an Erlang module in the tree
  binds to its `mod:f`. A tree module that declares no `f` is refused
  (`not-in-imported-module`), or external when it `use`s a dependency
  whose macros may have generated it.
  - A/B (283 repos, none excluded), by confidence:
    - **HIGH net:** Elixir +3,919 (4,060 added; 141 removed, all the
      `unquote` self-edges and fake `unquote` callables), C +643, C++
      +322, Clojure 0 (7 edges re-attributed from fake `~name` callables
      to the enclosing `defmacro`).
    - **MEDIUM net:** C++ +324 (994 added; 670 removed, see the
      specialization cap below), C +156, Elixir −4.
    - **Dead code:** no HIGH finding changes. Medium findings fall in
      the repositories that changed: Elixir −831, C −95, Clojure −22,
      C++ −16.
- **Rust (WS13, FINDINGS C6): `let x = Type::f(..)` is typed by `f`'s
  declared return type**, not read as constructing a `Type` (`AssocCallLocal`,
  settled by
  `type_hints::settle_assoc_call_locals` once every file is parsed): a
  return of `Self`/the type (also behind `Result`, `Option`, a pointer
  or a lock) keeps the reading, another named type retypes the local
  (type arguments kept: `-> web::Data<Ctx>` is `Data<Ctx>`), anything
  else leaves it untyped; no declaration in the tree (an external
  `File::open`) keeps the constructor reading. `let x: T = ..` and an
  unqualified struct literal `let x = T { .. }` now type their local,
  and an untyped re-binding (`let r = r.finish();`, `let (r, _) = ..`)
  hides the earlier `let`'s type, as a later `let` hides a parameter's.
- **A type a file `use`s from outside the workspace is not a same-named
  workspace type** (`use actix_web::web::Data;` vs a test-module
  `struct Data`). Only a trait impl a workspace crate wrote for it can
  be the callee (no other crate can write an inherent impl), a wrapper
  form (`Data<Ctx>`) still reaches its argument, and anything else is
  `external-module`. 721 edges were rebound (`context.pool()` →
  `LemmyContext::pool` instead of a test `Data::pool`), 305 refused as
  external, ~560 `Rc::new`/`Cell::new`-style calls on imported std
  types now screened as stdlib. `pub(crate) use a::B;` was recorded as
  the path `(crate) use a::B`; the `use` clause is now read from the
  grammar.
- **Trait overloads respect `--fanout-cap`.** A typed lookup landing on
  several impls of one generic trait for one type (`<Bytes as
  From<u8>>::from`, `<Bytes as From<&str>>::from`, …) binds to the impl
  the argument's literal type selects (`RefRecord::arg_type`: string,
  byte string, char, bool, suffixed number, `format!`,
  `.to_string()`), and otherwise, over the cap, to the trait's single
  in-graph declaration or nothing: a std trait's set is refused
  (`fanout-cap-exceeded`, or `ambiguous-in-file` where the impls share
  the caller's file; ~1,100 medium edges, each set had at most one
  right target). Within the cap nothing changes.
- Dead code: a method declared in a `pub trait` carries `pub` (it was
  `Unknown` and could reach `high`); names an unexpanded item-position
  macro invocation passes (`make_error! { Io(E): has_source, … }`) are
  `name_mentions`; a macro invoked by path outside any function
  (`crate::for_each_tuple!(…)`) is a `toplevel:macro-invocation` root.
  Bare-name item-position invocations (`new_id!(DocId, "doc")`) were
  already credited through `toplevel:invocation`; impls of outside
  traits (Rocket `Fairing::info`) already cap at medium.
- Builtin type lists moved to `cgg_core::rust_types`
  (`SMART_POINTERS_AND_LOCKS`, `DEREF_TRANSPARENT_WRAPPERS`,
  `FIELD_WRAPPERS`, `LOCK_WRAPPERS`, `RETURN_WRAPPERS`) and the
  web-framework response traits/wrappers to
  `cgg_core::frameworks::rules` (`RESPONSE_TRAITS`,
  `SELF_CONVERTING_WRAPPERS`); verified output-identical on 7 Rust
  repositories.
- Not covered: arguments typed only by inference (`Bytes::from(x)`)
  stay refused over the cap; a derive's generated impls are not
  modelled (a `pub trait` it implements is no longer `high`);
  `#[cfg]` duplicates of one method bind one copy from a typed receiver
  (the other can read `high`); the file-wide fallback for a Rust
  receiver with no visible `let` is kept (refusing it was measured to
  drop 161 high edges, ~70% of them right).

### Performance

- **`--dead-code` no longer takes minutes on a tree with a large dead
  region.** Each dead region's confidence was the weakest of its
  members' findings, found by scanning the whole findings list once per
  member — O(dead members × findings). On `zig-zig` (~328k candidate
  callables, one region holding most of them) that scan alone ran for
  ~170 s, so `--dead-code` took 3 min 33 s against a 36 s graph and
  tripped the corpus per-repo cap. Findings are now looked up by id
  from a map built once; the dead-code phase on `zig-zig` drops to
  ~2.7 s. Paired `--no-graph --dead-code` runs (median of 3, `zig-zig`
  1): `zig-zig` 198.0 s → 39.1 s, `erlang-otp` 23.4 s → 8.6 s,
  `dart-flutter` 12.9 s → 10.2 s, `groovy-gradle` 9.2 s → 8.0 s; eight
  other repositories within ±0.2 s. The default graph is untouched
  (7-repo paired subset −0.9%, none ≥1 s). Output is byte-identical
  (graph, audit and dead-code report).
- **Locals collection no longer stalls on generated byte literals.** The
  parameter/local walk (WS14) asked tree-sitter for the field name of
  every node, which is slow on the children of a node with a huge child
  count; one 6.5 MB Qt resource file (`resources_rc.py`, a single bytes
  literal of ~1.5M escape nodes) spent 2.4 s there. Only identifiers and
  nodes the walk descends into need the field now: 0.2 s, output
  byte-identical. `app-snlquest-kivy` 7.8 s → 5.8 s (0.10.2: 5.1 s).
- **Release measurement vs 0.10.2** (`--jobs 1`, 282 repositories): total
  281.9 s → 263.7 s (−6.5%), median per repository +5.2%, 83 faster.
  Known cost: `zig-zig` (the largest tree) is ~12% slower with an audit
  written (97 s → 109 s at `--jobs 1`), almost all from the WS14 Zig
  library scopes (cross-file reference resolution) and the Zig locals
  walk — correctness work, kept; a follow-up will profile both.

### Compatibility

- **WS17 changes confidences, not edges, except in Rust.** 574,663 edges
  rise to `high` and 1,836 Python edges fall to `medium` (see *Changed*);
  a consumer filtering on `high` now keeps far more of the graph, and a
  rendering that marks non-`high` arrows marks far fewer. The Rust
  child-module `use` fix removes 34 edges and adds 112 (5 repositories):
  removed are wrong bindings to another crate's same-named type
  (`salvo_csrf::finder::HeaderFinder::new` from `salvo_jwt_auth`'s tests,
  the `openssl` `Keycert::new` from the `rustls` module, `AppState::new`
  of another example crate) and a by-name fan-out of
  `nkb_community::rebuild` onto two unrelated trait methods; added are the
  calls those paths actually name (87 `salvo` chained builder calls, 11
  aliased re-exports such as `backpressure_snapshot`, 13 `FakeEnv`
  builder calls through `pub use fake::FakeEnv`). Dead-code findings are
  unchanged.
- **The default graph changes.** Full corpus, 283 repositories:
  146,535 edges removed, 208 added. Removed by language: Go 64,584
  (58,597 in `hcl-terraform-aws`, mostly `knownvalue.StringExact` from
  `terraform-plugin-testing` bound to the provider's own `knownvalue`
  package), Java 54,684, Kotlin 8,422, Python 8,096, TypeScript 5,389,
  JavaScript 3,125, C# 1,201, C++ 1,034. Every removed edge class was
  checked by pattern and sampled: calls into a dependency or the standard
  library bound by name, plus — C++ — free-function calls that had bound
  to a same-named class member. Exceptions: 330 removed edges inside
  bundled or minified files (`*.min.js`, webpack bundles) whose
  dependency sources are inlined, and 6 C++ edges demoted high → medium
  whose target's qualified name is mis-split beyond reading back. The 208
  added C++ edges are the right targets those calls now reach: the free
  function or constructor a member had shadowed (`ui::IsTableColumn`,
  `chrono::day::day`), exact template specializations
  (`external_constructor<value_t::array>::construct`), functions in an
  unnamed namespace (`kythe::(anonymous)::main`), and calls a bogus
  receiver rewrite had hidden (`date::format`, `dap::Error`, nlohmann's
  own `std::swap` specialization).
- Graph-level `unresolved` falls by 477,946: calls into dependencies that
  were filed as resolver gaps (fan-out cap, candidates elsewhere) are now
  `external`. High-confidence dead findings rise by 36 (Java 34, C# 2):
  each one's only callers were the removed wrong edges.
- Not covered: a local variable shadowing an import of the same name is
  read as the import (Kotlin `kotlinx.coroutines.runBlocking {}` and
  `File(x).readText()`, listed here before, are covered by the receiver
  work below); JS aliases defined only in bundler config
  (webpack/babel) without a tsconfig/deno entry or a directory of the same
  name; a call chained off an imported *function* (`verify(mock).run()`,
  a tagged template `` sql`…`.execute() ``) keeps its old duck-typed
  reading.
- Visibility (Java, C#, TypeScript; `protected`): **the default graph
  does not change** — full corpus, 283 repositories, 0 edges added,
  removed or re-scored (`hcl-terraform-aws` excluded: it times out on both
  sides). High-confidence dead findings fall by 19,317, every one to
  `medium`, and none rises. Java −16,770: 8,445 modifier-less interface
  members, 4,186 public methods behind an annotation argument or a
  comment, 4,076 protected members (3,585 of them `@Override`), 63
  protected members behind an annotation argument. C# −2,547: 1,256
  interface members, 141 public and 15 protected members behind an
  attribute argument, 1,135 protected members (1,063 `override`).
  `app-spring-mall` falls from 1,087 to 9 (its MyBatis mapper interfaces)
  and `java-spring-batch` from 299 to 6. Most non-override protected
  members sampled are invoked by a framework or through dispatch (ASP.NET
  page handlers, Guice `@Provides`, visitor methods, a Kotlin subclass); a
  genuinely unused protected helper now reports at `medium`. TypeScript,
  JavaScript and Kotlin: no finding changes band.
- Parameter typing, C++ templates, Kotlin receivers and extensions,
  `super`, Python wrapped receivers (FINDINGS A2, A3, A7): **the default
  graph changes.** Full corpus, 283 repositories (`hcl-terraform-aws`
  excluded: it times out on both sides; `zig-zig` from a re-run, its
  dead-code pass times out on both sides): 43,449 edges removed (2,632
  `high`), 24,121 added (2,411 `high`), 3,477 re-scored, in 123
  repositories. Kotlin −37,725 / +12,895 (2,867 re-scored): calls on
  chained, multi-line, constructed, literal, parenthesised and `!!`
  receivers that had been bound as bare names; out-of-scope extensions and
  self- or sibling-bound `super` calls removed; constructed receivers
  (+2,249), in-scope extensions (+3,622), inherited members and `super`
  bases added, and the remaining chained receivers duck-typed like
  Java's and Python's. Java −4,242 / +5,048: `super` resolved through the
  base chain (+2,871 / −997), generic parameters typed as the generic
  (resolution through the import instead of every same-named nested
  class, −1,783; same-file `medium` → `high` intra-file), comma generics
  (+889 / −376), parameters behind an annotation argument (+1,167 / −819).
  Python +2,827 / −906 and JavaScript/TypeScript +495 / −83: `super`
  calls. C++ +1,806 / −405: templates read as themselves on `.`, pointee on
  `->`. C# +754, PHP +125: parameters behind an attribute. Go +62: a
  `<-chan` parameter no longer mis-slices the signature. Rust +48 / −20:
  `pub(crate)` parameters typed. Every class was sampled; the removed
  edges are calls bound by a coincidence of name.
- Dead code: high-confidence findings rise by 66 (Java +68, Rust +3,
  Python −5). The Java ones are lifecycle callbacks (26 `@PreDestroy` /
  `@PostConstruct`), overrides of an external contract (17), method
  reference targets (3) and members reached only through untyped
  receivers, plus one serialization hook: each was `medium` only because
  an unrelated `super.x()` or same-named site sat unresolved, which the
  report counts as a possible caller. The Rust three are Rocket
  `Fairing::info` impls whose only
  caller was a wrong duck-typed edge. Framework roots for these are FINDINGS
  B2/B3/B4. The 5 Python findings leaving `high` are now reached through
  `super()`.
- Not covered: a receiver typed as an external type loses calls to a
  workspace extension of that type in C# (extension methods) and Solidity
  (`using L for T`), as Kotlin's did before; a nullable `Foo?` parameter
  (Dart, C#) is typed `Foo?` and resolves nothing (FINDINGS C3); a C++
  parameter of a namespace-qualified type (`const ns::Foo& x`) is still
  read by the `name: Type` parser and never typed; a C++ smart pointer
  with no `->` in sight (`out.get()->m()`) is not followed.
- Module-scoped calls, bare-call scope and same-name copies (FINDINGS A4,
  A5, A6, R1–R20): **the default graph changes.** Full corpus, 283
  repositories, none excluded: 299,896 edges removed (46,595 `high`),
  452,851 added (311,469 `high`) and 275,014 re-scored (267,026 `medium` →
  `high`: exact module and same-package bindings), in 208 repositories.
  Removed / added by language: Go −86,001 / +23,909 (−60,143 / +12,369 of
  it in `hcl-terraform-aws`: receivers typed through a dependency's
  package — `d *schema.ResourceData` — filed as external rather than
  duck-matched; bare calls into another package; decoys beside
  package-made values), Java −42,517 / +99,416 (bare calls bound to
  methods of unrelated classes dropped; static imports exact; inherited
  and own-class overload sets, and overrides below the calling class,
  bound), Python −26,391 / +13,604 (builtins such as `list()`/`filter()`
  bound to methods; module-head decoys; relative imports now exact),
  TypeScript −21,791 / +12,938 and JavaScript −14,922 / +5,433 (calls
  through an import bound in the imported module; `app-calcom-nextjs`'s
  generated `prisma.<model>.<op>()` and npm `next/*` imports no longer
  bound to workspace functions; minified bundles), Perl −5,335 / +684
  (`Pkg->m()` exact; other packages' subs), PHP −1,429, C# −554 / +5,317,
  Rust −359. Erlang −49,720 / +255,615: `m:f(…)` now binds module `m`
  (OTP's own `lists`/`io` are in the tree). Outside the module-scoped
  languages the change is the scoped lookup and its same-name copies:
  Zig −32,320 / +30,823 (`const assert = std.debug.assert` external where
  `std` is not in the tree), Scala −6,737 / +877, OCaml −5,541 / +3,929,
  Dart −3,882 / +69, F# −1,921 / +187, and under 150 each in Lua, Kotlin,
  Haskell, Elixir, Clojure, Groovy and Lean — a call now reaches the copy
  in the module it imports or its own directory (the compiler's `cerl`,
  not a test-data copy; `std.debug.assert`), and other modules'
  same-named functions it reached by name (Haskell `lift` in five
  modules, Lua `assert`, a Play `status`) are dropped. Every class was
  sampled.
- Dead code: 209 findings rise to `high` and 50 leave it (Java +189 /
  −46, C# +18, Python +1 / −4, Rust +1). Of the Java/C# rises, 106 lost
  only the doubt of an unrelated same-named call site that now binds to
  its own class or base (a `configure`, `setup` or `write` elsewhere;
  framework-invoked `configure`/`readObject`/`@PostConstruct` hooks among
  them), 74 are overrides reached only by dispatch from a call bound to
  the base declaration (C# `JProperty.RemoveItemAt`, Java
  `DoubleDimensionMergerV9.setupEncodedValueWriter`) that an unrelated
  site or a wrong sibling edge had held, 21 lost wrong incoming edges
  (`getDelegate()` bound across unrelated classes), and 6 are now called
  only from dead code. Each was `medium`
  only because a wrong edge or an unrelated same-named site pointed at it
  (FINDINGS B2, B4, C2).
- Not covered: a Go package variable aliasing a function (`var New =
  sdk.New`), a JS module that builds its exports at run time and an npm
  package the tree also has a directory named like (`next/headers`) are
  refused as `not-in-imported-module` rather than external; Zig
  `@import("x.zig")` aliases are not followed to their file; a JS/TS path
  alias is matched by path suffix, not read from `tsconfig` `paths`
  targets; Go block scope is tracked only for values made through a
  package.

- WS14 (scope model beyond Py/JS/TS/Go). Full corpus, 283 repositories,
  none excluded (ab/WS14-v9), counting re-scored edges: `high` +208.1k
  net, `medium` −358.4k net; dead-code findings unchanged. Per language
  (`high` net / `medium` net): Dart +113.2k / −263.4k (bare calls into
  `package:test` and `dart:` libraries are external; `expect` /
  `testWidgets` bind to the in-tree `flutter_test` at `high`), PHP
  +68.5k / −37.2k (WordPress global functions, namespaced static calls;
  stub copies refused unless the include chain reaches one), Zig +18.9k /
  −16.1k, OCaml +5.5k / −3.3k, JavaScript +2.1k / −1.7k, TypeScript
  +0.1k / −16.9k (calls through destructured props and hook results),
  Python −1.0k / −4.7k (mostly pytest fixture parameters, whose value the
  test calls), Perl −0.3k / −8.2k (fat-comma keys), Elixir −2.4k medium,
  Kotlin +0.2k / −1.2k, F# +0.4k / −1.0k, Scala −0.0k / −1.1k (trait
  members now `Trait::m`; 19.0k calls to unrelated classes' members
  refused, 16.1k rebound), Lua +0.2k / −0.7k, Rust +0.4k / −0.3k,
  Swift −0.1k medium. Share of edges at `high`: Dart 6 → 35%, PHP
  17 → 87%, Elixir 65 → 90%, OCaml 65 → 77%, Zig 45 → 53%, Perl
  17 → 25%, TypeScript 64 → 68%. Latency (perf/WS14.md, 10 repositories,
  median of 5): no repository slower by 1 s or more; `scala-spark`
  −1.1 s; total +0.3%.
- Not covered (WS14): OCaml `open`/local-open/module aliases, F# `open`,
  Ruby `require`, Lua module tables (`function M.f` is not extracted,
  WS8), Swift module/target visibility; Scala self-types; a JS/TS prop
  holding a bound action creator of the same name when the file does not
  import it.

- WS5 (interface/abstract dispatch). Full corpus, 283 repositories,
  `hcl-terraform-aws` excluded (timeout on both sides; ab/WS5-v3). Edges
  (`high` net / `medium` net): Java +2 / +4.9k (C# 6.3k / Java 6.1k
  `medium` added are inherited members reached through now-recorded
  bodiless classes and `base.M()`; 664 Java, 234 C#, 32 Python, 12 Kotlin
  `super` calls into outside bases refused; 1.6k C# and 185 Java edges to
  same-named class copies far from the caller dropped), C# 0 / +4.5k,
  TypeScript +0.4k / +9.4k (calls typed to an interface or abstract member
  bind to its declaration; 5.2k edges re-keyed by the abstract-class owner),
  Scala +0.5k / +0.3k, Dart +19 / +0.7k (1.8k re-keyed by mixin owner),
  Swift +11 / −13, Python 0 / −72, Rust 0 / −16 (wrong copies). The default
  graph gains no `Via::Dynamic` edge; the fan-out runs only under
  `--dynamic-dispatch`, which `--dead-code` turns on. Dead code at `high`:
  Java −757, Rust −630, Python −394, C# −245 (outside-contract overrides
  1.0k, now live through dispatch 274, doubt from untyped sites 620,
  reachable only from dead code 91, base-member surfaces 46); one finding
  newly `high` (its only edge was a wrong `super` binding; its real caller
  is a method reference). Remaining carry-over `high`s are framework or
  reflective entry points (lifecycle and Gradle annotations, Gradle
  service `configure`, serialization hooks, method references → later
  workstreams). Latency (perf/WS5.md, median of 5): default graph, 10
  repositories, none slower by 1 s or more, total +0.7%; `--dead-code`,
  4 repositories, largest +0.5 s (`groovy-gradle`, +3.5%).

- WS14b. Full corpus, 283 repositories, `hcl-terraform-aws` excluded
  (timeout on both sides; ab/WS14b-v9). Dead-code findings unchanged.
  Edges (`high` net / `medium` net): Zig +42.7k / −10.8k (typed receivers
  bind their container's member: 34.5k added at `high`, 8.3k re-scored
  medium → high; 5.9k `medium` name-matched edges removed — rebound to
  the typed container's member, calls on std types now external, type
  function results), Scala +8.6k / −10.4k (bases through imports: 3.9k
  rebound from same-named classes of other packages, e.g. spark's
  `connect.test.QueryTest`; `this(…)` delegation no longer bound to
  `def this`), Perl +3.3k / −0.2k (invocant calls), OCaml −385 / +83
  (self-edges of non-recursive `let`s), PHP 0 / +88 (unconditional
  definition over fallbacks), Rust +21 / +15, Kotlin −12 / −48 (scope
  lambdas: wrong self-class bindings dropped, captured parameters typed).
  WS14 regressions recovered (same target as before WS14): Rust 37 of 49
  `shadowed-by-local` sites (all 22 `if let` ones; the rest are values
  passed as parameters or `quote!` interpolations), Zig 105 of 437
  `candidates-in-other-files` and 86 of 266 `shadowed-by-local` (the
  rest: field-chain receivers, comptime function parameters), Perl 28 of
  291 (every invocant call with a sub; the rest are `key => $obj->m` on
  untyped objects, or Moose accessors), PHP 5 of 39. Latency (perf/WS14b.md, 9
  repositories, median of 5):
  none slower by 1 s or more; largest `scala-spark` +0.67 s (+7.4%),
  `zig-zig` +0.48 s, `app-wordpress` +0.29 s; total +2.1%.
- **WS8 changes the default graph** (full corpus, 283 repositories,
  `hcl-terraform-aws` timed out on both sides; edges by confidence,
  removed / added): C high 950 / 42,385,
  medium 587 / 13,409 (pointer-returning functions; removals are macro
  attribute names now named correctly, swallowed headers, and 139 dual
  C/C++ MIDL headers now read as C++); C++ high 3,569 / 3,650, medium
  14,036 / 7,527, 1,898 medium → high (mostly qualified-name renames of
  macro-misparsed definitions, decoys dropped by `ns::Foo` parameter
  typing, edges to constructed locals removed); C# high 265 / 11,686,
  medium 3,772 / 11,454 (Newtonsoft.Json re-parsed: renames out of the
  misparsed namespaces; 507 sites now over the fan-out cap); Dart high
  4 / 27,101, medium 10,773 / 44,312 (method bodies now sources; the
  removed are duck-typed sites now over the cap, recorded); Scala
  high 0 / 17,353, medium 0 / 80,465; PHP high 0 / 52,599, medium
  1,591 / 22,353 (`$this` resolved; removed: `static::`/`self::` fan-out
  to unrelated classes); Lua high 115 / 7,515, medium 1,638 / 16,379
  (rebound through the split names); Ruby high 0 / 4,482, medium 486 /
  3,150 (removed: bare calls bound to unrelated classes); Julia high 997,
  medium 1,059 removed (signature self-edges); Kotlin 9 rebound;
  Elixir 2 removed (phantom capture calls). Unresolved records: Scala
  +196.6k and Lua +73.7k (receiver-qualified calls formerly screened as
  whole dotted names), PHP −99.3k, C −25.3k, C# −25.4k, Dart −20.3k.
  Dead code: 56 C# findings leave `high` (misparsed `#if` callables
  gone), 22 drop to medium (partial methods), none newly `high`.
  Two audit-merge loops that scanned a file's buckets (or every file
  record) once per cross-file record are now indexed; without that the
  extra Scala/Lua sites cost scala-spark 3.9 s. Latency (perf/WS8.md, 10
  repositories, median of 5): none slower by 1 s or more; largest
  `scala-spark` +0.79 s (+8.4%, 42% more edges), `lua-neovim` +0.12 s;
  total −0.9%.
- **WS9 changes the default graph** (full corpus, 283 repositories;
  `zig-zig`, which timed out under corpus load, diffed on its own: C++
  high 21 / 653, medium 138 / 1,098, the removed all edges from
  `std::forward<_Args>(…)` to a misparsed definition named
  `std::forward<_Args>`; elsewhere, edges by confidence, removed /
  added): Go high 0 / 5,555
  (`hcl-terraform-aws` 5,427: `errs.IsA[*T](err)` and friends); C# high
  0 / 22, medium 0 / 9,185 (Newtonsoft.Json 8,495:
  `JsonConvert.DeserializeObject<T>`); C++ high 0 / 2,337, medium 9 /
  5,903 (the 9 removed are `cmake` calls of an explicit specialization,
  `New<AT>()`, now bound to the primary template `New`); Dart high
  0 / 1,133, medium 0 / 2,433; Scala high 0 / 576, medium 0 / 1,625;
  F# high 0 / 30, medium 0 / 12; Julia high 1 / 27, medium 0 / 71, 3
  high → medium (37 new short-form methods; the removed edge now has
  the nested method as its source). Newly recorded sites that bind
  nothing are unresolved with their reason (Scala +11.6k, Dart +11.0k,
  C++ +3.8k, C# +1.1k), not dropped. Dead code: 4 C# findings leave
  `high` (members called only with type arguments or through `?.`),
  none newly `high`. `hcl-terraform-aws` now finishes the dead-code run
  under the 60 s cap (18.2 s → 13.1 s for the default graph at
  `--jobs 4`). Latency (perf/WS9.md, 14 repositories, median of 5):
  `hcl-terraform-aws` 17.6 s → 6.6 s (−62.7%); none slower by 1 s or
  more, largest `zig-zig` +0.63 s (+1.8%); total −13.2%.
- **WS10 changes the default graph** (full corpus, 283 repositories,
  none excluded; edges by confidence, removed / added, and medium → high
  rescores): Java high 0 / 433 (+196 rescored), medium 4,516 / 10,015;
  PHP high 0 / 5,004 (+213), medium 172 / 849; Go high 0 / 1,345
  (+5,447: `meta.(*conns.AWSClient).X()` in `hcl-terraform-aws`),
  medium 201 / 390; C++ high 0 / 150 (+118), medium 185 / 1,937;
  TypeScript high 88 / 513 (+19), medium 723 / 791; Dart medium 0 /
  1,865, high 0 / 60; Scala medium 1,483 / 700, high 0 / 35; Ruby medium
  0 / 564; Python medium 69 / 378, high 0 / 55; JavaScript medium 298 /
  164, high 0 / 51 (+35); Solidity medium 0 / 163; Kotlin medium 1 /
  124, high 0 / 8; C# medium 0 / 60, high 0 / 13; Groovy medium 109 /
  10, high 0 / 10; Swift medium 11 / 25, high 0 / 6. Removed edges are
  name-matched fan-out from construction and cast receivers onto
  same-named decoys and onto workspace methods of external types (`new
  TextEncoder().encode`, `new Date().getTime`, `pd.Series(…)`,
  `JWTKeyCollection().add`), and Scala `math.*`/`sys.*`/`java.*` calls
  bound to workspace functions (1,423 now external); the 88 TypeScript
  `high` removals are the same calls re-attributed to the method that
  encloses them once the file parses. Dead code: no high-confidence
  finding changes. Not covered: an awaited receiver is typed as the
  value awaited (`(await t).M()` with `t: Task<Foo>` reads `Task`); a
  cast to a C++ template parameter (`static_cast<This*>(this)`) is a
  typed miss; Groovy classes the grammar loses the scope of keep losing
  calls through a constructed receiver; a nullable parameter
  (`Foo? n`, `?Foo $n`) is still untyped (WS11); Go same-package
  parameters are not typed, so `f.M()` stays duck-typed while
  `Foo{}.M()` binds. Latency (perf/WS10.md, 17 repositories, median of
  5): none slower by 1 s or more, largest `groovy-gradle` +0.27 s
  (+3.4%); total +1.5%.
- Optional / nullable / union annotation typing and typed closure
  parameters (WS11): **the default graph changes**. Full corpus, 283
  repositories, none excluded. Edges dropped by language: Dart 86.5k,
  C# 2.8k, Java 2.0k, Kotlin 2.0k, Scala 1.1k, Python 0.5k, TypeScript
  0.1k. Almost all are medium duck-typed decoys of a receiver that now
  has its declared type: 85.6k kept their correct target, and 3.3k were
  rebound to the declared type's member. Some sites are newly
  unresolved (`candidates-in-other-files`): 741 Scala typed patterns
  whose member is a Java interface method or an implicit-class
  extension, which the Scala resolver does not reach; 527 Dart; 379
  Java and 203 Kotlin receivers now typed as a type outside the tree;
  55 C#; 34 TypeScript; 32 Python.
  - HIGH drops (Java 28, Kotlin 29, C# 11, Scala 3) were checked
    individually. Each was either a wrong old edge (self-binding of
    `equals`/`grammar` through an untyped parameter, a static helper of
    another class), now refused or rebound to the declared type, or a
    receiver whose declared type is an interface outside the tree.
  - A multi-type union stays duck-typed at medium. In a 10-edge sample
    per language, Python and TypeScript union fan-outs were the
    incorrect ones (Python 7/10, TypeScript 6/10; HIGH 5/5 each).
- Function-defining macros, quoted definitions and Elixir module calls
  (WS12, WS12b): **the default graph changes**. Full corpus, 283
  repositories, none excluded. Edges removed: C 616 high / 12 medium,
  Elixir 141 high / 12 medium, Clojure 7, C++ 670 medium (all now
  `fanout-cap-exceeded`, see below). Of the
  C removals, 551 came from a misparsed function whose span had swallowed
  the macro invocations after it (a callable named `__BITS`, `if`,
  `lev_child_start`, … "calling" the macro) and now credit the macro from
  outside any function; 65 were rebound from a header prototype to the
  generated body it now merges into. The Elixir removals are the
  `unquote` self-edges; the 12 medium ones were rebound to a
  now-recorded `defmacrop` of the calling module.
  - Precision (logs/WS12-precision-sample.txt): C 11/11 correct; Elixir
    HIGH 6/6, medium 5/5; Clojure 7/7 (re-attributions). C++ HIGH 4/6
    exact, the other 2 bind a call inside a generated method to the
    nested macro's unexpanded template (`TypeOf<STRUCT>::serializeFields`);
    C++ medium 6/8 correct (2 duck-typed decoys: a vendored gtest copy,
    a CRTP `getDerived()` receiver).
  - **Template specializations respect `--fanout-cap`.** A typed owner
    lookup indexes every specialization under the bare template name, so
    `TypeOf<T>::type()` reached all 114 `TypeOf<X>::type` specializations
    (cmcppdap's, generated by the macros above, and hand-written ones
    alike) with no cap. Such a lookup now binds to the specialization the
    receiver writes exactly (`TypeOf<A>::type()`), and otherwise is
    refused as `fanout-cap-exceeded` when more specializations than the
    cap are involved (the cap counts specializations, not the overloads
    each declares). A receiver written without template arguments, and a
    Rust type's trait impls (`<T as From<U>>`), are unaffected. The 670
    removed C++ medium edges are these over-cap sets: `TypeOf<…>` 169,
    `AsStringView<…>` 162, `DenseMapInfo<…>` 110, `DartConverter<…>` 106,
    gtest printers 96, cmake artifact getters 21. No other language
    changes.
  - Not covered: nested expansion (an X-macro list passing a
    function-defining macro credits it but generates nothing); a macro
    defined in a header the invoking file reaches only through `-I` paths
    no `#include "…"` names; Elixir module-body macro calls through a
    module (`MyApp.Gen.defgetter(:x)`) bind but, like every call outside
    a function, draw no edge; functions injected by an in-tree `use`
    macro are refused.
  - Latency (perf/WS12.md, 17 C, C++, Elixir, Clojure, Rust and Java
    repositories, median of 5): none slower by 1 s or more, largest
    `dart-flutter` +0.32 s (+3.5%); total +1.6%.
- Rust leftovers (WS13): **the default graph changes, Rust only.** Full
  corpus, 283 repositories, none excluded, 24 changed. HIGH edges
  −29 / +249, 127 medium→high, 43 high→medium; medium edges −3,557 /
  +1,285. Of the removed edges 721 were rebound to another target, ~1,085
  are trait-overload sets now refused (`fanout-cap-exceeded` 548,
  `ambiguous-in-file` 537 where the impls share the caller's file), 268
  became `candidates-in-other-files`, and the rest are external or std
  calls no longer bound by name, or sets narrowed to the target that
  remains. High-confidence dead-code findings −50 (54 leave the top band,
  4 enter it: two private methods nothing calls, one `#[cfg]` duplicate,
  and one method whose loop-variable receiver borrows another function's
  local type); on one 23-crate workspace 16 → 14.
  - Precision (target/remediation/logs/WS13-precision.txt): foreign-type
    rebinds 4/4 and refusals 5/5 correct, overload picks by literal 4/4,
    std-type screens 3/3; added HIGH 7/8 verified. Of the 29 removed HIGH
    edges about half had the right target, lost where an untyped
    re-binding (`let (resp, _) = resp.into_parts();`) now hides the
    earlier typed `let`.
  - Latency (perf/WS13.md, 14 Rust, Dart, Erlang, Groovy and CMake
    repositories, median of 5): none slower by 1 s or more, largest
    `erlang-otp` +0.17 s (+2.2%); total +1.0%.

## [0.10.2] - 2026-10-11

Rust resolution and dead-code accuracy, from FIX_PLAN.md v2. A bugfix
release: every graph change is a wrong edge removed or a missed edge
found, and the one new flag is opt-in. **The default graph changes**
(see *Compatibility*): measured against 0.10.1 over the
282-repository corpus, 25 repositories change: net edges Rust +5,027,
Java +9 (a builder-method tie-break), Python −29 (below). Every dropped
edge was checked: 923 path calls into external crates or std that had been
name-matched to workspace functions (`serde_json` 437, `mpsc` 129,
cortex-m `debug` 58, `serde_yaml`, `hex`, `toml`, `diesel::update`, …),
326 methods on receivers of external type, 508 fan-out sets narrowed, 319
retargeted, 291 confidence or resolver changes, 25 other. High-confidence
dead-code findings fall 26,873 → 26,018 (on one 23-crate workspace,
105 → 17). Pre-existing, not chased: a `Type::f()` call is still read as
a constructor; `zig-zig` exceeds 60 s under `--dead-code` on both binaries.

### Compatibility

- Shipped as a patch although edges are dropped: each dropped edge was a
  wrong one (a call into an external crate or std, or a duck-typed match
  the receiver's type rules out). Consumers diffing graphs across the
  upgrade will see Rust fan-out shrink and ~5,000 new Rust edges.
- Macro-generated callables (`macro:<name>`) are new nodes in Rust trees
  that define and invoke a `macro_rules!` in the same file.

### Performance

`perf-compare.sh 17b89f3 3`, all 282 repositories, none excluded: total
286.6 s → 267.5 s (−6.7%), median per repository 0.0% (133 faster, 125
slower), median of the 48 repositories over 1 s −1.2%. The total is
three large non-Rust trees, re-sampled at 7 interleaved runs with
byte-identical graphs: `hcl-terraform-aws` (mostly Go) 28.7 s → 18.2 s,
`scala-spark` 13.9 s → 9.5 s. The import-path scan visits each matching
file once per referencing file and used to clone two strings per
definition per visit; definitions are now resolved to ids once. Rust
repositories are flat within noise (ripgrep +1.4%, axum +0.9%, lemmy
+0.4%, vaultwarden +1.4%; ntex +6.9% on a 262 ms run at load 7.5).

### Fixed

> **Since path calls existed, `extcrate::f()` was name-matched to any
> workspace `f`.** A one-segment path receiver (`serde_json`) carries no
> `::`, so step 4c never saw it and step 5 duck-typed it: on one
> 23-crate workspace 450 `serde_json::from_str` sites bound to local
> `FromStr` impls. `RefRecord::path_receiver` now marks path receivers.

- Turbofish callees (`f::<T>()`, `x.parse::<u8>()`) produced no reference
  and no unresolved record.
- `trait_impl_target` was empty for any impl whose type has generics or a
  lifetime (`<Printer<'_> as Output>`), and kept a truncated generic for
  generic traits, so `--dynamic-dispatch` never reached those impls.
- An in-workspace module head (`mod jobs;` + `jobs::Runner::spawn()`) and
  a `use crate::…` import were judged external.
- `Arc::new(a::B::new())` typed the local as `Arc`; `x: Arc<Mutex<dyn T>>`
  typed the parameter as `Arc`. Both now see through wrapper chains, and
  a lock guard (`x.lock()`) types as its contents.
- Rust locals were file-wide last-write-wins; now the `let` in scope.
- `async fn` methods got no `self.<field>` facts; a field typed by the
  struct's generic parameter now uses its trait bound; `Option<T>`/`Vec<T>`
  fields are no longer typed as `T`.
- Receivers are normalized: struct literals read as their type path,
  parens/`?`/`.await` peeled, multi-line receivers joined; inside macros
  `self.x.m()` keeps `self`.
- Cargo dependency renames (`foo = { package = "bar" }`, including
  `workspace = true` renames) and `[lib] name` aliases, glob imports,
  `mod x;` declarations and re-export-only crates now count as
  in-workspace path heads.
- External extractor wrappers (`State<AppState>`) and workspace `Deref`
  wrappers resolve methods on their inner type; type aliases and `Deref`
  targets feed the owner index.
- wasm-bindgen extern methods are indexed under their `this: &T` owner
  (a one-parameter signature lost its closing `)`).
- `self.m()` resolves to the exact owner across files of one crate, and a
  `self`/`this` call with candidates in several impl blocks prefers the
  caller's own block (also fixes a Java builder ambiguity).
- A builder chain is typed as the builder only when it does not end in
  `build`/`finish`/`create`/… ; a bare `X::builder()` is left untyped.
- A bare call no longer binds to an `async` method (Rust, Python). This is
  the Python change: py-falcon and py-litestar lose wrong fan-out edges
  (`list(data)` → a repository's `list` method) and gain high single ones.

### Changed

- Over-cap Rust fan-out made entirely of one workspace trait's impls binds
  to the trait declaration instead of being dropped.
- Item-position invocations of same-file `macro_rules!` are expanded
  (no-repetition arms). Generated callables are real call targets tagged
  `macro:<name>`, kept out of by-name fan-out and implicit-trait rooting,
  and reported dead at no more than medium (`macro-generated`).
- Dead code: new `implemented-trait-surface` evidence and
  `value-position`/`attribute-string` screens (serde attribute strings,
  functions passed as values in macros) cap a finding at medium; an
  `IntoResponse`/`Responder` impl is a root when its type is returned
  unwrapped; `def_variant` is filled in; `--why-live` explains a doubted
  trait declaration.

### Added

- `--guess-unique-names` (opt-in; Python `guess_unique_names`, Node
  `guessUniqueNames`): bind an unplaced Rust call to a globally unique
  name at `low`, resolver `cross-file:name-unique`.

## [0.10.1] - 2026-09-25

Adds `--locations` (#10, Serge Bakharev) and fixes how mermaid and
GraphML labels are escaped. The graph is unchanged: callables, edges and
dead-code findings are identical to 0.10.0 on all 282 corpus
repositories. Default *rendered* mermaid changes in 30 of them, and
GraphML in one, only where a label was misread (see *Fixed*).

### Added

- **`--locations`.** Mermaid, DOT and GraphML can name the file and line
  of each call. Off by default.
  Mermaid and DOT still draw one arrow per caller/callee pair and list
  every site on it (`-->|"src/lib.rs:42,88"|`, `label="src/lib.rs:42,88"`);
  a `via` tag stays in front (`std src/lib.rs:42`). GraphML keeps one
  edge per call site and adds `site_file` and `site_line`. A rolled-up
  arrow has no single site and keeps its `Nx` count, as does an edge
  from a synthetic caller — the marker's line is on the edge, but the
  edge does not carry the marker's file. `-t json` already records
  `site_line` on every edge and the caller's file on the source
  callable; asking for `--locations` there warns rather than changing
  the document. The flag lives on `RunOptions` because `--rollup`
  measures its budget against the rendered document, and a location
  label is larger than a bare arrow.

  Reachable from all four front ends: `--locations` on the CLI,
  `locations=` on `cgg.analyze()` and the render methods in Python,
  `locations` on the Node options and `toMermaid` / `toDot` /
  `toGraphml`, and `"locations"` in the C ABI's options JSON — no new
  exported symbol. Contributed by Serge Bakharev (#10).

### Fixed

> **Since mermaid output existed, a label that began with a backtick
> could make mermaid reject the entire default diagram.** A quoted
> mermaid label that starts with `` ` `` is parsed as a markdown string.
> F#'s ``` ``double-tick`` ``` names and an unclosed tick are not well
> formed, and mermaid then refuses the whole document, not the one node.
> Over the 282-repository corpus this made the default diagram
> unrenderable for **4 repositories** — `fsharp-paket` (1,248 such
> labels), `app-fsautocomplete-expecto`, `app-orleans-samples` and
> `app-riffraff-play` — and dropped the ticks from 15 labels in
> `r-ggplot2`, `app-tweetconf-shiny` and `rust-bat`. Checked by rendering
> each repository's affected labels with mermaid-cli before and after.
> The graph was never affected; `-t json`, DOT and GraphML were not
> either.

- **Mermaid labels are escaped for everything mermaid-cli misreads.**
  Node and edge labels now share one escape, `mermaid_escape`:
  - A leading backtick is written `#96;` (above).
  - `&` before a letter, digit or `#` becomes `&amp;`. The renderer
    decodes HTML entities even without their `;`, so a file named
    `amp&amp.py` displayed as `amp&.py`.
  - `#name;` and `#123;` are mermaid entity codes. Their `#` is written
    `#35;`, so `x#quot;y` no longer displays as `x"y`. A `#` that starts
    no code (`C#`, `Foo#bar`) keeps its bytes.
  - A line break becomes a space. Mermaid does render a break inside
    quotes, so this changes no picture. It keeps each statement on one
    line for tools and agents that read mermaid a line at a time.
    900 labels carry one, most of them a C/C++ prototype's wrapped
    parameter list or a Clojure form (`zig-zig` 625, `app-metabase-compojure`
    91, `dart-flutter` 88).

  The same escape fixes the new `--locations` edge labels. As merged,
  their escape wrote `\|` and `\\`, which mermaid displays literally
  (`p\|q.py`, `back\\slash.py`), and left `<`/`>` raw, so `lt<gt>.py`
  displayed as `lt.py`.

  Default mermaid changes in 30 of 282 corpus repositories: 1,300
  leading-tick labels, 900 multi-line labels and 136 `&` labels. To
  confirm that nothing else changed, each repository's new diagram was
  re-derived from its 0.10.0 diagram by applying only these rules, and
  all 30 match byte for byte. Regression tests:
  `labels_escape_what_mermaid_would_misread` and
  `a_hostile_path_stays_on_one_edge_statement` in
  `crates/cgg-format/src/mermaid.rs`.
- **GraphML no longer emits characters XML cannot carry.** XML 1.0 has no
  form for most C0 control characters, so a parser rejects the whole
  document on the first one. A callable or file whose name contains one,
  which is legal on Linux, made every GraphML run over that tree
  unreadable. `erlang-otp` hits this: a test fixture function named
  `c0_bad_name_` + U+0001 + `_test`. These characters are now written as
  U+FFFD, and every corpus GraphML document parses. Regression test:
  `control_characters_do_not_break_the_document` in
  `crates/cgg-format/src/graphml.rs`.

### Performance

Like for like: the pipeline code is the same in both releases. The
default path changes only in the formatters: one flag test per edge,
and an escape that walks each label once instead of three `replace`
passes. `scripts/release.sh` against v0.10.0, `--jobs 1`, all 282
corpus repositories. Load average was 8–11 on a 64-core host shared
with a running vLLM server:

| | v0.10.0 | 0.10.1 |
| --- | --- | --- |
| total wall | 293.6 s | 298.0 s (+1.5%) |
| median per-repo delta | — | +0.3% |
| repos faster | — | 137 of 282 |
| graphs identical | — | 282 of 282 |

23 repositories over 150 ms moved by more than 5%, the largest being
`app-ocamlorg-dream` at +30.2%. Each was re-sampled as three
interleaved pairs, keeping the minimum of each binary. 19 came back
within ±4.3%. `app-ocamlorg-dream` measured +4.6% and
`app-metabase-compojure` +2.5%, on runs of 15 s and 34 s. `java-gson`
(+8.1%), `app-jupyterhub-tornado` (+7.5%) and `app-terminus-hanami`
(−8.9%) each moved by exactly one 50 ms step of the re-sampler's timer.
With no code change in the pipeline, we read all of it as noise on a
loaded machine, not a regression. `cargo test --workspace` takes 8.7 s
on a warm build and `docs-check.py` 0.2 s.

## [0.10.0] - 2026-09-24

A minor release because the default graph moves substantially. Over the
282-directory corpus it has **5,892,455 edges against 0.9.1's
5,515,949 (+6.8%) and 2,698,195 callables against 2,688,642**. Every
edge and node 0.9.1 had that 0.10.0 lacks was traced to a mechanism
before release: guesses replaced by a certain binding (Java, Scala,
Kotlin, Haskell and Erlang calls that had been bound to a same-named
function in an unrelated class or module), calls now attributed to an
inline route handler's node, what the C grammar invented from C++
headers, C prototypes merged into their bodies, and untyped C++
receivers whose candidate sets grew past `--fanout-cap`. The largest
single gain is Erlang, where every call into a multi-clause function was
dropped as ambiguous until now (+143k edges on OTP).

### Performance

Paired A/B against 0.9.1 over the whole corpus (`scripts/perf-compare.sh
v0.9.1 3`, median of 3 per repository): **304,836 ms → 307,744 ms,
+1.0%**, inside the 1–1.5% noise floor the script reports for its own
total. Like-for-like apart from the new default work: overload and
clause binding, following in-tree `#include <…>` headers, and PR 9's
cross-language lookups all add edges, and the run is 6.8% more edges
for 1.0% more time.

The machine was loaded throughout (load average 5.6–8.9 from unrelated
resident services), which inflates per-repository deltas; the five
repositories that moved by more than ~150 ms in that run were
re-measured paired at `--jobs 1`, median of 5:

| repository | 0.9.1 | 0.10.0 | Δ |
| --- | ---: | ---: | ---: |
| app-bamboobsc-struts | 10,752 ms | 10,869 ms | +1.1% |
| app-rn-expensify | 19,008 ms | 19,669 ms | +3.5% |
| app-metabase-compojure | 33,066 ms | 34,639 ms | +4.8% |
| php-laravel | 8,556 ms | 8,501 ms | −0.6% |
| smithy-protocol-tests | 6,202 ms | 6,276 ms | +1.2% |

None exceeds 5%. The two largest are not new edges (Metabase gains 75,
Expensify 22); `--profile` puts Metabase's in `xfile::import-table`, and
splitting the repository puts all of it in the JavaScript frontend
(436 ms → 1,050 ms; the Clojure backend is flat). The JavaScript plugin
now records `export … from 'm'` and assigned `require('m')` as imports,
and each import's module becomes a path fragment that the import table
tests against **every file of the language** — a scan that is quadratic
in file count and predates this release, now run with more fragments.
Replacing it with an index is the follow-up. `cargo test --workspace`:
8.9 s warm.

### Added

- **Lean 4.** `.lean` files: `def`/`theorem`/`lemma`/`abbrev`/`instance`/
  `axiom`/`opaque`/`constant` declarations, structures and inductives
  (fields and constructors), function application and dot-projection
  calls, and the lemma references inside tactic blocks (`exact`,
  `apply`, `simp [..]`, `rw [..]`). Cross-file resolution follows
  `import`/`open`; `@[simp]`/`@[ext]` attributes and an `instance` marker
  are recorded so dead-code reporting can treat implicitly used
  declarations as live. Contributed by Nathan Howell. The grammar is
  vendored (`crates/cgg-lang/vendor/lean4`), because the published
  crate's `links = "tree-sitter"` cannot coexist with the workspace
  runtime; before landing, a dotted-name bug that named 128 Batteries
  declarations `….rfl`, anonymous instances named after their body, and
  references to a declaration's own binders were fixed, and the grammar
  ran clean under AddressSanitizer and UBSan on 4,766 real, mutated and
  pathological inputs. 46 languages.

- **Inline Go route handlers get a node.** `m.Get("/", func() string
  { … })` — how Martini writes every route — passes a `func_literal`
  that had no name and so no node, and the route had nothing to point
  at. Go now mints `handler_at_<line>` for a closure handed to a
  registrar verb, as JavaScript has since 0.5; `sort.Slice`, goroutines
  and `defer func(){}()` mint nothing. On `app-pixlserv-martini` the
  rule enumerates 3 routes where it enumerated 2.
- **Electron IPC and lifecycle entries.** `ipcMain.handle`/`handleOnce`/
  `on`/`once`, `ipcRenderer.on`/`once`,
  `contextBridge.exposeInMainWorld` and `app.on`/`once` are entry points,
  with the channel as the route (`electron::handle('fonts:list')`).
  Registrars may now name their receiver, and a receiver path matches
  on any suffix, so `window.electron.ipcRenderer.on(…)` binds while a
  jQuery `$(x).on('click', …)` in the same app does not. Electron was a
  detect-only rule; on `app-marktext-electron` it enumerates 179 entries.
- **`#include <header.h>` follows headers in the tree.** A build that
  passes `-I` writes its own headers in angle brackets —
  `<helper_cuda.h>` across the CUDA samples, `<spdlog/spdlog.h>` in
  spdlog's tests — and cgg followed only quoted includes, so every call
  into those headers was unresolved or guessed. A standard, POSIX,
  Windows or compiler header (`<stdio.h>`, `<sys/types.h>`, `<vector>`,
  `<immintrin.h>`) is still never followed, even into a vendored copy.
- **Overload sets bind.** Two same-file candidates with one qualified
  name — `matrix4::element(int, int)` and its `const` twin, Java's
  `add(int)`/`add(String)` — were reported `ambiguous-in-file` and the
  call dropped, although the callee was never in doubt. Worse, the
  dropped call then reached cross-file resolution, which guessed a
  same-named method on an *unrelated class*: on Druid,
  `FunctionTest.testArrayContains` was bound to
  `ExprEvalTest.assertExpr` rather than its own class's overloads, and
  9,567 such edges in that one repository are now rebound to the right
  class. Each overload gets a `medium` edge, bounded by `--fanout-cap`
  (0 still means never guess) — only in languages that overload (C++,
  Java, C#, Kotlin, Scala, Swift, Groovy, F#, Solidity, TypeScript,
  Julia); a name repeated in JavaScript, Python or C is a different
  function in another scope or `#ifdef` arm and stays ambiguous. In the
  clause languages — Erlang,
  Elixir, Haskell — same-name definitions are the clauses of one
  function, or of one function per arity (`f/1` and `f/2`), so the call
  binds once, at `high`, to the first clause of the function whose arity
  it passes; Erlang and Elixir calls now record their arity (a pipe
  `x |> f(a)` counts the piped value).

- **C ↔ C++ ↔ Obj-C cross-language resolution.** A qualified-name
  lookup that misses in the caller's language tries the other languages
  in `cgg_core::lang_family`, so a C++ file that `#include`s a C header
  resolves the call to the function defined in the `.c` file, and the
  reverse. The simple-name and owner-method indexes stay
  single-language, so duck-typed fan-out is unchanged. Only the C
  family is enabled. Contributed by Serge Bakharev (#9).

- **Content-detection for `.h` headers.** A `.h` file is parsed with the
  C++ grammar when its first 8 KiB, after comments and string literals
  are removed, contains `namespace`, `template<`, a class or struct
  base list, an access specifier, `using`, `enum class`, `constexpr`,
  `noexcept`, `::`, a C++ standard-library include (`<vector>`,
  `<string>`, `<experimental/filesystem>`), or an include path
  containing `++` (`<bits/stdc++.h>`). The sibling-file heuristic
  remains the fallback. `extern "C"` is not a trigger, and neither is a
  keyword inside a comment or a string. Contributed by Serge Bakharev
  (#9). Across the corpus this and the entry above add 61k edges and 5k
  nodes; what they remove is what the C grammar invented from C++
  headers — member initialisers read as calls (`f0_`, `value_`,
  `nSize_`), `static_assert`/`throw`/`move` as functions, and
  in-class declarations as free functions.

### Fixed

- **Seven frameworks were never detected on real applications**, each
  for a different extraction gap, and each now detected on the corpus
  app that uses it:
  - OCaml qualified names (`Dream.run`, `Alcotest.check`) record their
    top module as a use, so a library used without `open` is seen —
    dream, alcotest.
  - Erlang `-include_lib("eunit/include/eunit.hrl")` is recorded —
    eunit.
  - JavaScript `export … from 'm'` and `x = require('m')` assigned to an
    existing binding are imports — sails.
  - PowerShell `Import-Module (Join-Path … -ChildPath 'X.psm1')` records
    the child path — DSC resources, 82 entries on NetworkingDsc.
  - Padrino and Puma are detected from `config/apps.rb` and
    `config/puma.rb`, which is how an app declares them when the gem is
    only in the Gemfile.
  - An import pinned to a version (`https://deno.land/x/oak@v12.1.0/mod.ts`,
    `jsr:@oak/oak@^17`) matches its unpinned prefix; `@` in first position
    still opens an npm scope — oak.
  cmdliner's corpus evidence moved from opam, which vendors it under the
  module name `OpamCmdliner`, to ocaml-ci and ocaml.org, which use it
  directly.
- **Elixir one-line definitions were misnamed.** `def g, do: f(1)` was
  extracted as a function named `g, do: f`, so nothing could call it;
  guarded heads (`def h(a) when a > 0`) are named from the call, not the
  guard. Test `one_line_and_guarded_defs_are_named_and_calls_carry_arity`.
- **`#include "../x.h"` resolves.** The joined path
  `src/net/../common/util.h` matched no indexed file, and the `..` also
  defeated the suffix fallback, so every include that climbed a
  directory contributed nothing. Paths are normalised lexically; test
  `c_parent_relative_include_resolves_to_the_named_header`. The same
  lookup serves Dart, Solidity and Nix relative imports and Bash
  `source`, so `import '../src/common.dart'` resolves too — on Flutter,
  `getLocalEngineArguments` and `tick` in the tool and framework tests
  were unreachable from every test that imported them this way.

- **Prototype unification covers C and Objective-C bodies.**
  `unify_declarations` keys off `has_body`, which only the C++ plugin
  set. C function definitions and Objective-C method and function
  definitions now set it, so a `.h` prototype parsed as C is dropped
  when the `.c` or `.m` body is in the tree. Quoted Objective-C
  `#import`s are recorded as `include` and followed like `#include`.
  Contributed by Serge Bakharev (#9).

### Known limitations

- Lean dot-projections (`xs.foldl f`) and applications of names bound
  inside tactic proofs are resolved by name, so they are `medium`
  guesses; cgg does not elaborate Lean types. Macro and notation
  expansion and typeclass-method dispatch need the Lean kernel and are
  reported as unresolved.

### Compatibility

- Calls written inside an inline Go route handler (`router.GET("/x",
  func(c *gin.Context) { … })`) and inside an Electron IPC or lifecycle
  closure are now edges from the minted `handler_at_<line>` node, not
  from the function that registered the route — the registering function
  does not make those calls; the framework does, per request. This is
  how JavaScript and TypeScript route closures have been attributed
  since 0.5. The handler is reached from its `<framework-entry>` node
  (the route), not from the registering function.
- A `.h` header that is now parsed as C++ no longer takes part in C's
  global same-name guessing: a C function it calls binds through its
  `#include` chain or not at all. The guesses this removes were mostly
  wrong — CUDA's `rendercheck_gl.h` had `glBindBuffer` bound to the
  `.c` files of two unrelated Tegra samples.

### Changed

- **Releases are gated on outstanding work and on packaging.** 0.9.0
  shipped without a finished Lean 4 plugin that sat on a contributor's
  fork as a branch, because only open pull requests were checked, and
  that plugin could not have been published as it stood: its grammar was
  patched to a git fork through `[patch.crates-io]`, which is dropped
  from a packaged crate, so the release would have succeeded while
  `cargo install cgg` failed for every user. Now:
  - `scripts/unmerged-inventory.sh` lists open PRs, unmerged branches and
    every contributor fork's branches ahead of `main`; `scripts/release.sh`
    fails on any not acknowledged in `scripts/unmerged-acknowledged.txt`.
  - docs-check **check 14** rejects a `[patch]`/`[replace]` section or a
    git dependency in any Cargo manifest, on every commit.
  - `scripts/release.sh` packages every publishable crate and verifies it
    against crates.io, packs the root and five platform npm packages, and
    builds the Python sdist through `twine check`.
  - The release workflow verifies the crates in a job that PyPI and npm
    publishing wait on, and after publishing requires every npm platform
    package — not only the root — to be served before it reports success
    (on 0.9.1 the 105 MB `linux-x64-gnu` package lagged the root, and a
    fresh `npm install` skipped it).
  - `scripts/compare-release.py` honours `CGG_REPO_TIMEOUT` and
    `CGG_TOTAL_BUDGET` like every other corpus script, and names any
    repository the budget excluded.
- **`scripts/sync-app-manifest.py` no longer erases what it cannot
  measure.** It only measures rules with matcher lists, and rewrote each
  app's claims from that measurement alone, so one run dropped 231
  hand-maintained detect-only claims (`~beego`, `~ktor`, …) and the
  marker-only `solidity-public` claim — 1,495 entries on OpenZeppelin —
  and deleted every comment inside `APPS`. It now keeps claims for rules
  outside its measurement, claims a marker-only rule it saw enumerate,
  and rewrites entries in place. An empty `APPS_UNVERIFIED=( )` is
  parsed correctly by it, `docs-check.py` and `framework-coverage.py`;
  a lazy `\n\)` match had run on into the next array. Every
  enumerating rule now has a real application: 155 of 155.

## [0.9.1] - 2026-09-24

Fixes the 0.9.0 known issue. The graph is unchanged: every one of the
280 corpus repositories renders byte-identical output on 0.9.0 and
0.9.1. What changes is the audit, which now keeps records it used to
erase.

### Fixed

> **Since 0.2.0, the audit erased unresolved, stdlib and external
> records for calls that share a start byte with a resolved call.** A
> chained call — `runners.GetUITaskRunner()->PostTask(...)`,
> `this->Log().Error(...)`, Python's `a.b().c()` — is two calls that both
> begin at `runners`. Reconciliation cleared every audit record at a
> site that ended up with any edge, so when the inner call resolved and
> the outer one did not, the outer call vanished: no edge and no record.
> That is the "dropped without an audit record" known issue in 0.9.0,
> and it was never C++-specific — 0.9.0 only exposed it, because the
> outer calls now correctly exceed `--fanout-cap` instead of carrying a
> wrong guess. Over the corpus, 229,446 unresolved and 284,580 stdlib or
> external records that previous releases erased are now kept; any
> unresolved-call count taken from an earlier release is low by that
> class. Graphs were never affected.

- **Audit reconciliation is per call, not per site.** A record is cleared
  only when an edge at its site lands on a callable of the record's name,
  or on the constructor of the class that name constructs (`Widget(3)`
  binds `Widget.__init__`). The per-site de-duplication of unresolved
  records is keyed the same way. Regression test:
  `chained_call_dropped_at_the_cap_stays_in_the_audit_when_the_inner_call_resolves`
  in `crates/cgg/tests/resolve.rs`, which fails on 0.9.0.

### Performance

The graph is identical, and the change is one lookup in a single
post-processing pass. Timed at `--jobs 1` on the two largest corpus
repositories, one run each: `dart-flutter` 50.7 s on 0.9.0 and 47.2 s on
0.9.1, `zig-zig` 103.2 s and 103.4 s — no difference beyond run-to-run
noise.

## [0.9.0] - 2026-09-23

A new language, Kivy KV (#5); typed C++ resolution (#8); Python
inheritance fan-out and instance-field types (#7); and a fix for
parenthesised Python imports that had been wrong since 0.2.0. Before
release, every node and edge of 0.8.5 was diffed against this tree over
the whole corpus (280 repositories) and each loss was required to have
an explanation; eight regressions in the C++ work were found that way and
fixed before shipping.

> **Known issue: some chained C++ calls are dropped without an audit
> record.** On dart-flutter and cmake, a call through a chained receiver
> — `task_runners.GetUITaskRunner()->PostTask(...)`,
> `this->Log().Error(...)` — that 0.8.5 bound by name-guessing can be
> absent from 0.9.0's graph *and* from its unresolved list. The guesses
> that disappear were wrong in every case checked (`PostTask` went to
> `CompatTaskRunner::PostTask`; the call reaches `fml::TaskRunner`), so
> the graph loses no correct edge that was verified, but a drop is meant
> to be audited, never silent. About 2,500 medium-confidence edges across
> the corpus are in this class. It will be fixed in a 0.9.x release.

### Compatibility

This is a minor release because the default graph changes materially for
C++ and Python: the resolvers now type receivers, so many name guesses
become bindings and many wrong guesses disappear. Output for every other
language that 0.8.5 supported is unchanged. Measured over the
280-repository corpus against 0.8.5:

- Name-guessed (`medium`) edges that a typed receiver now contradicts are
  gone, replaced where the type resolves by a `high` binding.
- C++ fan-out sets that were guessed over an incomplete candidate list —
  0.8.5 never indexed out-of-line method bodies under their real name —
  now see every candidate; where that exceeds `--fanout-cap` the site is
  audited as `fanout-cap-exceeded` instead of carrying up to five wrong
  edges (about 20,000 edges, 99% of them verified to be this case).
- A C++ prototype and its body are one node; edges to the prototype move
  to the body, and nodes renamed with their true owner or anonymous
  namespace keep their edges under the new name.

`--fanout-cap 0` still means "never guess", and every edge still carries
its confidence and resolver, so consumers that want only bindings can
filter on `high`.

### Added

- **Python inheritance fan-out (opt-in).** `--dynamic-dispatch` (and
  therefore `--dead-code`) emits `dyn` edges from a base method to each
  subclass override, walking past intermediate bases that do not define
  the method — including a bodiless `class Middle(Base): pass`, now
  recorded as a class declaration (`FileFacts::classes`) so the chain does
  not end at it. `__init__`/`__new__`/`__del__` and nested functions are
  excluded. The edges carry resolver `dispatch:inheritance`. The default
  graph is unchanged: this pass does not write `trait_impl_target`, so it
  cannot leak declaration→override edges into C++, Java, or any other
  language that already records bases. This is the template-method shape
  (`BaseStep.run` calls `self.execute`, overridden two levels down) from
  the same reachability audit as the import fix.
- **Python `self.field` types (default graph).** `self.controller =
  Controller(...)` in `__init__` and class annotations (`controller:
  Controller`) propagate as `self.controller` types, so
  `self.controller.open()` resolves the same way Rust `self.store.foo()`
  already did. This *does* grow the default Python edge set: a typed
  receiver replaces a same-name guess. Nested classes are matched by
  full qualified name, so a nested `class App` does not share field
  types with a module-level `class App`. A field assigned two different
  types (`self.game = Game()` here, `BaseGame()` there) is left untyped
  rather than taking the last assignment; a class-level annotation is the
  declared type and wins. `Optional[T]`, `T | None` and quoted forward
  references unwrap to `T`; containers (`list[T]`, `dict[str, T]`) do
  not, because `self.items.clear()` on a `list[T]` is `list.clear`.
- **Generic class-field extraction.** The Python plugin now records every
  class-level `name = Type(...)` assignment in `FileFacts::class_fields`,
  framework-agnostically. Useful for any descriptor-driven library (Kivy,
  Django, SQLAlchemy, Pydantic, attrs).
- **Observer callback matching in framework rules.** `RuleSpec` gains an
  `observer_types` field; when a rule lists type names and a class declares
  a matching field, the corresponding `on_<field>` method is recognised as
  a framework-invoked callback.
- **Value references through `or` / `and` / ternary.** `handler = x or
  _default` and `f = a if c else b` now record the callable as a
  reference, reducing false-positive dead-code reports.
- **Kivy KV (`.kv`) language plugin.** Event bindings become callables
  and a kv→python linker resolves them onto Python methods of the matching
  widget class. Multi-statement suites, `app.root` and a built-in `kivy`
  framework rule (`App.build`, `on_start`/`on_stop`, `on_touch_*`,
  `.bind()`, `Clock.schedule_*`, `on_<prop>` observers) are included.
- **Per-language line-length guard (`skip_reason: long-line`).** Some
  tree-sitter grammars parse in time quadratic in line length; a file
  whose longest line exceeds the plugin's threshold is skipped before
  parsing. Currently only Kivy KV sets a cap (32 KB/line). The guard
  bounds cost per line, not per file — the real fix is a parse-time
  budget, which is a pre-existing gap, not this PR's to solve.
- **Colon-less KV rule headers.** `<BaseChipIcon>` without a trailing
  colon (KivyMD style) is now accepted by the vendored grammar.
- **KV rule recovery after parse errors.** A text-level
  `harvest_unparsed_rule_calls` pass attributes calls to the enclosing
  `<Rule>:` even when the grammar fails to wrap it as a tree-sitter
  `rule` node (e.g. after an unclosed parenthesis).  The same pass mints
  a `kv_rule` node for any rule whose property-expression calls (e.g.
  `text: root.get_setting(...)`) have no enclosing `on_*` binding,
  keeping the graph at one node per rule rather than one per property.
- **20 inherited-property observer names** added to the kivy framework
  rule (`on_text`, `on_state`, `on_active`, `on_press`, `on_release`,
  etc.), so subclass observers of built-in Kivy properties are no longer
  reported as dead code.
- **kv→python unresolved references are audited.** Every kv→python
  reference the linker cannot bind now appears in the audit with a reason
  (`no-candidate-cross-file`, `no-enclosing-callable`, `fanout-cap-exceeded`,
  or `kv-python: N candidates, no owner match`), and the linker honours
  `--fanout-cap`.

### Known limitations

- KV embedded in `Builder.load_string('''…''')` inside Python files is
  not seen by the Kivy plugin.
- A `.h` header is parsed as C unless a `.cpp`/`.cc` sibling shares its
  stem (`header_verdict`). Class declarations in such headers are invisible
  to the C++ resolver improvements above; on Carvera_Community_Firmware
  188 of 323 headers are C-parsed.

### Changed

- **Corpus: one checkout per repository, every checkout under test, and
  a real application behind each framework.** Fourteen directories in
  the benchmark corpus were second clones of repositories already
  present, measured twice by every script that walks the corpus; they are
  gone, and the rows that needed them (`kivy-carvera`,
  `solidity-openzeppelin`, the combined xv6 row) read the one checkout,
  the last through a `REPO_DIR` alias in `scripts/benchmark.sh`. Every
  corpus directory is now an `APPS` entry, so framework coverage runs on
  all of them, with claims measured by `scripts/sync-app-manifest.py`
  rather than written by hand. 119 applications were added — one for each
  framework rule no application exercised and one for each framework
  whose only evidence was its own repository — and no repository was
  removed. Rules never detected in any real application fell from 98 to
  7, and each of those seven is a detection gap in cgg with an
  application already in the corpus to fix it against (dream, eunit,
  oak, padrino, puma, sails, powershell-dsc).
- `scripts/release.sh` measured its self-analysis with `-o /dev/null`,
  which cannot create the `/dev/null.audit.json` sidecar; it uses
  `--no-graph`.

- **README benchmark table re-measured.** The per-language table had not
  been regenerated since v0.4.0 (`f433c76`), so 29 of its 45 rows carried
  counts from a resolver several releases old (ripgrep 6,984 edges where
  the current binary finds 7,008; zod 1,795 callables where it finds
  1,701). Regenerated from this tree. Regenerating with the 0.8.5 binary
  produces identical rows for every existing language, so the movement
  is the table catching up, not this change. A Kivy row is added
  (Carvera_Controller, 642 callables; ctags has no KV parser, so its
  recall column is empty).

### Fixed

> **Parenthesised `from … import (…)` blocks never bound their first and
> last names, in every release since 0.2.0.** Calls through those names
> fell to the same-name fan-out, which is a guess; past `--fanout-cap`
> they resolved to nothing and `--report-unreferenced` reported the called
> function as unreferenced. Any dead-code conclusion drawn from a Python
> tree that uses this import style was affected. Details below.

- **Parenthesised from-imports lost their first and last binding.** The
  Python plugin forwards the import's item list to the resolver as one
  comma-separated blob, and the resolver trims whitespace per item. For
  a multi-line block importing `create_remediation_request` first and
  `_create_client as c` last, the first item arrived as
  `(create_remediation_request` and the last as
  `c)`, so neither registered as a binding. Every call through such a
  name then took the duck-typed same-name path: a `medium` edge to every
  same-named definition in the tree (wrong ones included), and once the
  count passed `--fanout-cap`, no edge at all — a live function reported
  as unreferenced. Middle items in a block were unaffected, which is why
  it survived: it only bit the first or last name. Reported from a
  reachability audit of two large Python codebases; the reporter's shape
  is now `parse_import`'s unit test and the end-to-end test
  `parenthesised_from_import_binds_at_high_confidence_past_the_fanout_cap`.
  The items blob is normalised at extraction (parentheses, line breaks,
  trailing comma) and the resolver trims stray parentheses per item.
  Measured over the 175-repository corpus, Python only: 1,572 edges
  upgraded from `medium` guess to `high` binding, 76 wrong fan-out edges
  removed, 12 edges past the cap restored, 0 high-confidence edges lost;
  dead-code findings +10 / −6, every one of the ten a function whose only
  incoming edge was a false fan-out. Affected repositories include
  powertools-lambda (288 upgrades), py-scrapy (95), py-dash (166),
  app-fastapi-dispatch (37) and pyspark (687).
- **`--fanout-cap 0` is documented as "never guess".** A single same-named
  candidate is still a guess — the receiver may be a third-party object
  cgg never saw — and `0` already suppressed it with an audited
  `fanout-cap-exceeded {candidates: 1}` record; the help text and README
  now say so, for reachability audits where a false edge costs more than
  a missing one.

- **kv→python name-only fallback checked the wrong field.** The bare-
  receiver guard (`root`/`self`/`app`) tested `context` (the rule class
  name) instead of `receiver_hint` (the actual receiver), rejecting the
  exact case it was written to keep. Rooted chains now emit
  `Confidence::Low`.
- **`last_event_def` span leaked across rules.** An `on_*` binding in
  `<A>:` could extend its byte span into the next `<B>:`, corrupting
  `--since` line-range intersection. The index is now saved/restored on
  rule and widget entry, and clamped to the enclosing widget's `end_byte`.
- **`refine_owner_via_fields` resolved to the Kivy descriptor type.**
  `ObjectProperty`, `StringProperty`, etc. are now skipped; the lookup
  prefers the rule class when multiple classes declare the same field.
- **Ternary value-ref widening captured the condition.** `a if cond else
  b` now descends only into the consequence and alternative;
  `not_operator` is no longer descended into.
- **PEP 8 private classes (`_MarkerHoverToolTip`) are classes.** Their
  methods were classified as free functions, and a receiver typed as
  `_CollectErrors` was rejected by the cross-file resolver, which only
  accepted a type name starting with an uppercase letter.
- **Python functions nested inside a method were classified as methods,
  and bare calls ignored lexical scope.** A `def` was a method whenever
  *any* enclosing scope looked like a class, so `def _scan()` inside a
  method was a method and a bare `_scan()` call never bound to it; where a
  module-level `_scan` also existed, the call bound there instead, at high
  confidence. Method-ness is now decided by the immediate scope, and a
  bare call sees a nested function only inside the function that defines
  it, with the innermost definition shadowing outer ones. Calls through a
  receiver (`self.getc()` on a callback passed in as a value) still find
  a nested function by name, because values escape their scope. A class
  defined inside a function whose name is defined more than once in the
  file (tests that each declare a local `_CrawlSpider`) is never used as a
  receiver type, because the resolver cannot tell the copies apart.

#### C++

- **C++ out-of-line definitions used the wrong simple name, and class
  method prototypes were never extracted.** `void Widget::draw(...)` in
  a `.cpp` kept simple name `Widget::draw`, so a call looking up `draw`
  never found the body. Class methods declared as `field_declaration`
  were skipped. The simple name is now the last segment; when any body
  shares a prototype's qualified name and parameter list, the empty
  declaration is dropped. Overloads and anonymous-namespace bodies stay
  separate; parameter names, defaults, comments, `std::` prefixes, and
  `T[]` versus `T*` do not keep a pair apart. After a cv-qualifier the
  next identifier is the type, so `void draw(const uint32_t);` still
  matches `void Widget::draw(const uint32_t n)`.

- **C++ calls through typed locals, parameters, and fields did not use
  that type.** The plugin never filled `local_types`, so `w->draw()`
  fell back to a bare-name lookup. Fields declared in a header were
  invisible to calls in a `.cpp`. Locals, parameters, `new T()` as a
  call to `T::T`, and `FieldType` entries are recorded; a run-wide field
  index rewrites `obj->field->method()` / `this->field->method()`.
  `unique_ptr<T>` / `shared_ptr<T>` fields contribute `T`. Locals are
  scoped to the enclosing function, so two `stream` variables in one
  file keep their own types. Global constructors are named `T::T` so they
  unify with the out-of-line body. A typed call reaches every definition
  of a name, not only the last-indexed one.

- **C++ object-like macros used as receivers were left untyped.**
  `#define THE_APP App::instance` appears as an uppercase identifier, so
  the propagator skipped it and `THE_APP->run()` never bound. Object-like
  `#define`s are recorded as `MacroAlias` (function-like macros stay
  callables; numeric replacements are ignored). A run-wide pass expands
  macro chains and `Owner::field` / `base->field` hops against the field
  index, then rewrites bare macro receivers and `MACRO->field->…` like
  typed locals. A parenthesized replacement `(App::instance)` is
  unwrapped.

- **C++ virtual calls and indexed member-pointer tables did not reach
  overrides.** `s->draw()` on a `Shape*` bound only `Shape::draw`.
  `(m->*table[i])()` was not a named call at all. Bases are recorded on
  methods, `virtual` is kept as an attribute, and `&Type::method` in a
  table initializer is a `MemberPtrTake`. A virtual call fans out to
  every override of that static type; an indexed `->*` call reaches
  every address-taken method in the table, then those overrides. That
  set is the vtable, so it is not sent through the duck-typing cap.
  The extra edges are `dyn` / low confidence — a site runs at most one
  of them — and, like every `Via::Dynamic` edge, they are emitted only
  with `--dynamic-dispatch` (which `--dead-code` turns on); the default
  graph is unchanged.

- **Scope of the C++ resolver changes: C++ files only.** The per-site,
  enclosing-callable local-type lookup and the modifier-aware `Type
  name` parameter parser above apply to files the C++ plugin extracted.
  Every other language keeps the file-wide lookup and the parser it
  was written against; as first submitted, the new versions ran for
  all 45 languages and changed resolution in 95 of 174 corpus
  repositories (PHP alone lost 8,142 typed-receiver edges). With the
  scoping, every non-C/C++ repository is byte-identical to 0.8.5.

- **The C++ resolver changes lost calls 0.8.5 resolved; eight are fixed.**
  Found by diffing every node and edge of 0.8.5 against this tree over the
  whole corpus and requiring each loss to be explained. None of these
  shipped — they were regressions inside the unreleased #8 work — and each
  has a regression test in `crates/cgg/tests/resolve.rs` or the C++ plugin:
  - *Class-qualified member calls* (`this->Base::Close()`) recorded
    `Base::Close` as the called name. That only matched while out-of-line
    bodies carried the same misnamed simple name, which #8 fixed; the call
    is now the method `Close` on the class `Base`.
  - *A header declaration merged into a body elsewhere* disappeared from
    the header, so a caller that `#include`s only the header lost the call
    (mocks in the Carvera firmware). Merged declarations are remembered on
    the header (`FileFacts::unified_decls`) and the include closure reads
    them.
  - *Phantom prototypes*: a macro in front of a method
    (`JSON_HEDLEY_NON_NULL(2) token_type scan_literal(...) { ... }`) made
    the first call inside the body read as a declared method named
    `JSON_ASSERT`, which made every real `JSON_ASSERT` call in
    nlohmann/json ambiguous. A declaration with a `{` before its
    declarator is not a prototype.
  - *Bare calls inside a member function* now prefer the enclosing class,
    as C++ name lookup does, instead of going ambiguous against a
    same-named function elsewhere in the file.
  - *Same-named free functions in independent programs* (cuda-samples
    defines `BlackScholesCPU` once per sample) were merged into one
    declaration with several bodies; the call went ambiguous. A free
    function declared here with bodies in more than one other file keeps
    its declaration, as 0.8.5 did.
  - *Type aliases* — `using Rect = TRect<float>;`, `typedef Foo Bar;` —
    are recorded and followed, so a receiver typed `Rect` looks in
    `TRect`. flutter's engine is written this way throughout.
  - *Template members*: the in-class prototype `Cursor::name` and the
    out-of-line body `Cursor<A>::name` were never paired, so a bare call
    to the member inside the class was ambiguous (zig's libunwind).
    Template argument lists are ignored when pairing.
  - *A typed receiver whose class cgg cannot find* (a template, a COM
    interface, a class in a header parsed as C) dropped the call. It now
    falls back to the receiver as written — what 0.8.5 resolved it with —
    at medium confidence, so typing can add precision but not lose a call.

  The macro-receiver rewrite #8 introduced is also now limited to C and
  C++ sources: a Python or Java receiver that shares a C macro's name is
  not that macro.

### Performance

Paired A/B against the 0.8.5 release commit (`scripts/perf-compare.sh
v0.8.5 3`, median of 3 per repository, baseline built in its own
worktree), load 8.3 / 7.8 / 8.0 at measurement time:

| | 0.8.5 | 0.9.0 | delta |
| --- | --- | --- | --- |
| corpus total, 270 of 280 repos | 258,180 ms | 259,808 ms | +0.6% |

Flat: within the script's 1–1.5% noise floor. The 40-minute budget
stopped before `smithy-protocol-tests` and the nine repositories after
it. Only three repositories whose run exceeds a second moved by more than
300 ms: `erlang-otp` +437 ms (+5.6%), which is new default work — its
vendored asmjit C++ now gets typed resolution — and two that got faster,
`app-bamboobsc-struts` −340 ms and `app-symfony-messenger` −366 ms. The
per-change blocks below were measured when each change landed.

#### Kivy KV support (#5)

Paired A/B against the 0.8.5 release commit (`scripts/perf-compare.sh
11986c1 3`, median of 3 samples per repo, baseline built in its own
worktree), machine load 7.68 / 8.98 / 7.78 at measurement time:

| | 0.8.5 | this tree | delta |
| --- | --- | --- | --- |
| corpus total, 170 of 174 repos | 190,746 ms | 194,152 ms | +1.8% |

The 30-minute budget stopped the run before `verilog-picorv32`,
`vhdl-uvvm`, `zig-http` and `zig-zig`. The script's own noise floor for
this total is 1–1.5%, so +1.8% reads as flat, and it is **not
like-for-like**: `.kv` files were unknown-extension skips in 0.8.5 and
are parsed now. The Kivy application rows therefore carry new default
work, not overhead — `app-carvera-kivy` 296 → 411 ms (23 KV files;
KV parse plus extraction is 178 ms of that run), `kivy-kivymd` 205 →
288 ms. Every non-Kivy row over 150 ms that the 3-sample table showed
more than 5% slower was re-sampled with ten interleaved runs of each
binary, minimum taken: `ocaml-dune` −4.3%, `go-fzf` −1.2%,
`csharp-newtonsoft` −2.3%, `graphql-github` +0.8% (jitter);
`go-caddy` +9.9% is +16 ms on a 162 ms run with byte-identical output
and no Go code path touched (jitter at that scale); and
`app-torch-ultralytics` +5.1% is +12 ms on 234 ms, which Python pays
for the widened value-reference capture (194 more references recorded
on that repository) and the class-field scan. No repository moves by
more than the noise band for a reason in the code. Graph output is
byte-identical to 0.8.5 on 165 of 174 corpus repositories; the nine
that differ are the eight Kivy repositories and `py-falcon` (seven
handlers newly reached through ternary branches).

`cargo test --workspace`: 886 tests, 9 s on a warm build. Pre-commit
hook end to end (tests, release build, README regeneration,
docs-check): 9 s warm.

#### C++ resolver (#8)

Paired A/B against the previous `main` commit (`scripts/perf-compare.sh
e673534 3`, median of 3 per repo, baseline in its own worktree), load
10.0 / 14.2 / 20.1 at measurement time (the corpus identity pass had just
finished):

| | main before | with the C++ resolver | delta |
| --- | --- | --- | --- |
| corpus total, 165 of 175 repos | 192,963 ms | 192,694 ms | −0.1% |

Flat within the script's 1–1.5% noise floor; the 30-minute budget
stopped before `smithy-protocol-tests` and the nine repositories after
it alphabetically. Not like-for-like on C++ files, which now get
prototype unification, typed receivers, macro receivers and a run-wide
field index: `app-carvera-firmware-cpp` 281 → 319 ms and
`app-smoothieware-cpp` 193 → 216 ms in the 3-sample table, re-sampled
with ten interleaved runs of each binary as +5.6% (232 → 245 ms) and
+1.8%; the larger C++-bearing repositories sit at +2.3% (`cmake-kitware`),
+2.5% (`erlang-otp`), +4.0% (`dart-flutter`), +4.3% (`cpp-nlohmann-json`,
+0.6% on re-sampling). Every non-C++ row over 150 ms that showed more
than 5% either way was noise under the decaying load: `go-fzf` +9.6% in
the table is −13.7% over ten runs, `app-godot-demos` +10.0% is −1.8%,
and the same table shows `bash-acme` −20.9% and `app-immich-nestjs`
−14.2% with byte-identical output. Outside C/C++, graph output is
byte-identical to the previous `main` on every repository; no default
graph carries a `dynamic` edge.

#### C++ follow-up fixes

Not yet timed. They change which declarations and receivers a call is
looked up through, not how much work the pipeline does; the release
run's paired comparison against 0.8.5 will measure them with everything
else in this entry.

#### Python inheritance fan-out and field types (#7)

Paired A/B against the previous `main` commit (`scripts/perf-compare.sh
b12637e 3`, median of 3 per repo, baseline in its own worktree), load
11.1 / 10.8 / 17.0 at measurement time:

| | main before | with #7 | delta |
| --- | --- | --- | --- |
| corpus total, 165 of 175 repos | 191,146 ms | 192,306 ms | +0.6% |

Flat within the script's 1–1.5% noise floor; the 30-minute budget
stopped before `smithy-protocol-tests` and the nine repositories after
it. Twelve rows over 150 ms moved more than 5% either way. Eight are
languages this change does not touch and whose output is byte-identical
(`ocaml-dune` +14.9%, `app-gin-photoprism` +9.0%, `app-lemmy-actix`
−11.8%, …). The two Python rows and the two largest non-Python rows were
re-sampled with ten interleaved runs of each binary at `--jobs 1`, minimum
taken: `app-pydantic-core` +0.1%, `app-saleor-celery` +0.0%,
`ocaml-dune` +0.1%, `app-gin-photoprism` +0.8%. No repository moves for
a reason in the code.

Graph effect, 175-repository corpus against the previous `main`: 133
repositories byte-identical, and every difference in the other 42 is in
Python callables. Default graphs gain 5,542 high- and 3,284
medium-confidence edges and 1,926 edges move from a medium guess to a
high binding; 3,763 medium-confidence guesses are replaced by the typed
target. Seventeen high-confidence edges leave the default graph: thirteen
were wrong (`set()` — the builtin — bound to `_LazyEvent.set` in
litestar, and nested functions bound across test functions in scrapy and
pyspark), and four in scrapy's `test_item` are kept at medium because
the local class shares its name with the enclosing test class.
Dead-code findings fall from 765,281 to 763,328 corpus-wide (−2,001
Python findings, +48): each new finding is a function whose only
incoming edge was a same-name guess that the typed receiver now replaces,
or a test-only call through a class with a dynamic base
(`class _XMLSpider(self.spider_class)`), which a typed receiver cannot
follow. No default graph carries a `dynamic` edge.

`cargo test --workspace`: 941 tests.

### Credits

- Kivy KV support, the generic class-field/observer machinery and the
  value-reference widening were contributed by @SergeBakharev in #5,
  validated over five review rounds on eight Kivy applications.
- C++ type-inference improvements (out-of-line bodies, typed receivers,
  macro receivers, virtual and member-pointer fan-out) were contributed by
  @SergeBakharev in #8.
- Python inheritance fan-out, `self.field` types and PEP 8 private-class
  classification were contributed by @SergeBakharev in #7.

## [0.8.5] - 2026-09-18

Security fixes from a review done for a downstream third-party import,
with the reproductions kept as regression tests. Two findings; both
were confirmed on the released 0.8.4 binary before anything was changed.

### Fixed

- **A deeply nested source file aborted the whole process, and took any
  host embedding the library down with it.** Every language plugin walks
  its syntax tree by recursive descent, and nothing bounded the
  recursion. The rayon worker stack was the 2 MiB default, which
  overflows somewhere between 1,000 and 2,000 tree levels — reached by
  input as ordinary as a 3,000-term `a + b + c …` expression, a fluent
  `.m().m()…` chain, an `if / else if` ladder or a 3,000-deep array or
  object literal. Reproduced in C, C++, C#, Go, Java, JavaScript,
  TypeScript, Python, Ruby, Rust, Kotlin, PHP, Lua, Swift, Scala, Groovy,
  Clojure and the YAML/JSON descriptor languages; the `-n 0` path DFS
  (`query.rs::dfs_paths`) overflowed the same way on a 50,000-function
  call chain. A stack overflow is not a panic, so the `catch_unwind` in
  the C ABI and the Python and Node modules could not turn it into an
  error: the process died. Affected every release through 0.8.4.

  Three changes, each necessary:
  `analyze` now hosts the run on a dedicated thread with a 128 MiB stack
  and gives the pool workers the same (`ANALYZE_STACK_SIZE`), because
  rayon lets the calling thread join the work and a deep file could land
  on whichever thread had the small stack; extraction is gated on the new
  iterative `cgg_lang::exceeds_depth`, so a tree deeper than
  `MAX_TREE_DEPTH` (4,000 levels — roughly 2,000 nested calls, which cost
  two levels each, or 4,000 nested operators or brackets) is skipped as
  `skip_reason: too-deep` and counted, never walked; and `dfs_paths`
  stops at 100,000 levels and reports it through the existing
  `truncated` signal. A file that sat on the old cliff now analyzes (the
  2,000–4,000 band used to crash); one past the cap is reported instead
  of killing the run. Regression tests:
  `crates/cgg/tests/deep_nesting.rs` (a 100,000-deep file is skipped and
  audited; 3,000-deep lists and a 3,000-term C expression analyze) and
  `cgg-lang::parser::depth_tests` (the check itself must not recurse: it
  returns on a 100,000-deep tree).

- **`--since` executed commands from the analyzed repository's own
  `.git/config`, and accepted git options through the revspec.** It
  shells out to `git diff` inside the tree being analyzed, and git runs
  what that tree's config names: a `core.fsmonitor` command executed on
  a plain `git diff`, and so did a `diff.<driver>.command` routed by
  `.gitattributes`, both verified on 0.8.4. Pointing `--since` at an
  untrusted checkout was arbitrary code execution. Separately, the
  revspec was passed bare, so `--since=--output=/some/path` made git
  write that file (verified); `since` is also a Python, Node and C
  option, so a service forwarding a caller's revspec inherited it.
  Affected every release with `--since`.

  Git is now invoked with `-c core.fsmonitor=false` (command-line `-c`
  overrides repo config), `--no-ext-diff --no-textconv`, and
  `--end-of-options` immediately before the revspec. All three vectors
  are gone and a `-`-leading revspec is a clean error; `--since HEAD`
  still seeds the changed callable. Regression tests:
  `crates/cgg/tests/since_security.rs` (a repository carrying a
  `core.fsmonitor` command and a diff driver, and an `--output=`
  revspec; the sentinels each would have written must not exist).

> **The 0.8.4 npm package cannot be loaded.** `crates/cgg-node/index.js`
> is generated by `napi build` and hardcodes the platform-package
> version it accepts. It was last regenerated at 0.8.3, every Cargo item
> was bumped for 0.8.4 with every gate green, and the published
> `cgg-callgraphgenerator@0.8.4` tarball (verified from the registry)
> demands `0.8.3` bindings in 27 places while its platform packages ship
> as 0.8.4 — so `require("cgg-callgraphgenerator")` throws
> `Native binding package version mismatch` on every platform.
> Affected: 0.8.4 only, npm only; the CLI, crates, wheel and C ABI were
> unaffected. `index.js` is regenerated for this release — and so is
> `index.d.ts`, which had been left without the `nodeIds` option and
> the `toMermaid(nodeIds)` parameter the module already accepted — and
> `docs-check.py` check 13 now fails the commit whenever the embedded
> version and `package.json` disagree, which the pre-commit hook runs.

### Added

- `SkipReason::TooDeep` / audit slug `too-deep`, for the depth gate above.
- `scripts/docs-check.py` check 13: npm binding-version parity.

### Compatibility

- The default graph is unchanged: 25 corpus repositories rendered
  byte-identical mermaid on 0.8.4 and 0.8.5, and no real file in them
  reaches the depth cap. The cap only ever trades an abort for a
  reported skip.
- A `--since` revspec beginning with `-` is now an error instead of a
  git option. A revspec that names a revision is unaffected.
- Memory safety was checked, not assumed: the 44 grammars under
  AddressSanitizer on 315 malformed inputs (nine shapes per grammar,
  budget-bounded) and 145 of the 164 corpus repositories, plus Valgrind
  memcheck on the native binary over two real repositories, found no
  heap, use-after-free or uninitialised-read defect. Every sanitizer
  report reduced to the stack overflow fixed above.

### Performance

`scripts/perf-compare.sh`, 0.8.4 (`668fde7`) against this change built
from the working tree, median of 7 alternating runs per repository at
`--jobs 1`. The corpus sweep is budget-bounded at 30 minutes and
stopped before `erlang-otp`, so this is **98 of the 164 corpus
repositories**, the smaller ones. **Load at measurement: 7.2 rising to
about 10 on a 5-day-up host** — an unrelated vLLM inference server held
roughly five cores the whole time — which inflates every absolute
number and widens the spread; the alternation keeps the *relative*
figure meaningful.

| | 0.8.4 | 0.8.5 | delta |
| --- | --- | --- | --- |
| **total, 98 repos** | **97,449 ms** | **99,647 ms** | **+2.3%** |
| `app-ombi-quartz` | 597 ms | 644 ms | +7.9% |
| `app-django-netbox` | 3,121 ms | 3,327 ms | +6.6% |
| `app-ghostfolio-nestjs` | 223 ms | 236 ms | +5.8% |
| `app-black-click` | 790 ms | 835 ms | +5.7% |
| `app-metabase-compojure` | 6,030 ms | 6,356 ms | +5.4% |
| `elixir-phoenix` | 187 ms | 197 ms | +5.3% |
| `app-avalonia-samples` | 368 ms | 387 ms | +5.2% |
| `app-blazor-samples` | 402 ms | 422 ms | +5.0% |

Those are every repository over 150 ms that moved 5% or more; none
moved the other way. The script's own noise floor on the total is
1–1.5%, so +2.3% is a small real cost, about a point above jitter, and
it has one identifiable source: **the depth gate is one extra iterative
walk over every node of every parsed tree**, before extraction, and its
cost scales with node count. It is corpus-wide rather than one
repository — the rows above are node-dense trees, not outliers — and
the alternative is a bound that cannot be trusted, so it ships. The
larger thread stacks are reserved virtual memory and cost nothing
measurable; the hosting thread is one spawn per analysis.

**Like-for-like:** the only work the new binary does that 0.8.4 did not
is that traversal. No default changed. Output is unchanged: 25 corpus
repositories rendered byte-identical mermaid on both binaries, and no
real file reaches the depth cap.

Test suite: `cargo test --workspace` 17.5 s wall (847 tests) under the
same load. Pre-commit hook: its test run plus release build measured
60.3 s wall directly; the README regeneration and docs-check add about
two seconds.

## [0.8.4] - 2026-09-17

### Fixed

- **The Rust cross-file resolver emitted guessed edges at sites it had
  already bound, into helpers it could not reach, and by bare name where
  the receiver was known.** Measured on cgg's own tree: 1,976 of 5,449
  edges were `cross-file:imports / medium`; 299 landed on a site the
  intra-file pass had already resolved (the dedupe key included the
  destination, so a fan-out to *other* destinations passed), 550 pointed
  into another file's private `mod tests` helper, 212 came from calls
  inside macro token trees whose receiver had been dropped, and 405 came
  from a lowercase path-headed receiver (`super::dynuse::extract`,
  `serde_json::from_str`) treated as a variable and fanned out. Every
  class was found by reading the audit sidecar and confirmed against the
  source before anything was changed.

  Ten resolver changes, each with a unit test that fails on 0.8.3:
  cross-file skips a site intra-file already bound, keyed
  `(src, site_byte, name)` so chained calls at one byte survive; fan-out
  candidates are filtered by `Vis::Private` and by a `::tests::` module
  the caller does not import, with the fan-out cap judged *before* the
  filter so a filter can only shrink an edge set; macro-argument calls
  keep their receiver (`p.id()`, `NodeIds::resolve(..)`,
  `TrustKind::Network.f()`), drop turbofish, retry bare only on a
  crate-wide unique name, and bind through by-name fan-out only when a
  single candidate survives (an impl preferred over its trait's own
  declaration); `use crate::x::y;` and `pub use` chains have their
  leading `crate`/`self`/`super` rewritten so they match the callable
  index; a `::`-path receiver rewrites `crate`/`super`/`self` from the
  caller, tries every prefix as an owner (enum-variant receivers,
  builder chains), and matches an external-crate head only by full
  path; `owner_from_qn` no longer files `<A as TryFrom<B>>::try_from`
  under `B`; `<StdType as Trait>::m` impls are not indexed under the
  bare std owner unless the workspace declares a type of that name;
  let-type inference sees through `Arc/Rc/Box/RefCell/Cell/Mutex/RwLock/
  Pin/Cow` and `.clone()`; FFI pass B requires the language family and
  owner to match; integration-test files are qualified
  `<crate>::tests::<file>` instead of colliding on the crate root.

- **Value references were logged as `ambiguous-in-file` calls.** 940 of
  the 972 such entries on cgg's own tree were bare identifier arguments.
  They now carry `value-ref-ambiguous` / `value-ref-no-enclosing`; the
  dead-code roots and evidence passes accept both alongside the old
  reasons, so a function passed as a value at module scope keeps its
  `toplevel:invocation` root — on flask, 1,024 roots and 127 findings,
  **identical to 0.8.3** (re-measured 2026-09-16 against a fresh clone;
  earlier drafts of this entry and the PR description quoted 113 and 126,
  two different runs against two different flask revisions, and the
  count moves with upstream flask — the identity is the claim, not the
  number). A `Via::Reference` edge is emitted for any target except a
  closure bound to the same name.

- **`--write-roots` wrote a baseline that could not be read back.**
  `render_baseline` interpolated `regex::escape`'s output straight into a
  TOML *basic* string, so any qualified name carrying a regex
  metacharacter emitted `\.` — not one of the escapes TOML recognises
  there. Every dot-joined name hit it, so the command produced an
  unloadable file for any tree containing Python. Escaping now happens
  for the basic string on top of the regex escaping, innermost first; a
  TOML *literal* string would avoid the second layer but cannot hold an
  apostrophe, and Rust lifetimes put those in qualified names
  (`ExtractCtx<'a>::new`). `baseline_round_trips_and_has_no_timestamp`
  missed it because it rendered a *default* report — no findings, so no
  `[[allow]]` line, so the escaping never ran.

- **git invocations inherited the ambient git environment.** Git exports
  `GIT_DIR` and `GIT_INDEX_FILE` to every process it spawns, and they
  outrank both `-C <path>` and `current_dir`. The pre-commit hook runs
  `cargo test --workspace`, so the `--since` fixtures ran `git init` and
  `git add -A` against the real repository that was mid-commit —
  observed setting `core.bare=true` on it and staging the entire working
  tree. `since.rs` had the same hole with a quieter failure: `--since` is
  documented as anchored on the tree being analyzed, but a leaked
  `GIT_DIR` overrode the `-C <toplevel>` meant to enforce that, so a run
  from inside any hook resolved the revspec against whichever repository
  invoked the hook. Both call sites now strip the eight repo-scoping
  variables.

### Changed

- **The graph document schema is `cgg.graph.v2`.** No field changed
  meaning; two `UnresolvedReason` tags were added, which is additive by
  the rule in `cgg_format::json::GRAPH_SCHEMA`. The readers already
  shipped do not treat it that way — through 0.8.3 an unrecognised
  `stage` is a hard serde error, so a 0.8.3 binary rejected the whole
  document at a byte offset (``unknown variant `value-ref-ambiguous` ...
  at line 14346 column 38``) rather than reporting a version it was too
  old to read. The tag makes that failure legible:
  `declares schema "cgg.graph.v2", but this cgg reads "cgg.graph.v1"`.
  `--from-graph` still reads `cgg.graph.v1`, so no document written by an
  earlier release is orphaned, and 0.8.4's own reader no longer has the
  flaw — an unknown `stage` degrades to `UnresolvedReason::Other` — so a
  genuinely additive change after this one will not need a bump.

### Added

- **`--skip-minified`, off by default.** With it, the walker skips
  `.min.{js,mjs,cjs,css}` and any file with one of those extensions
  averaging more than 2,000 bytes per line, recording each as
  `skip_reason: minified` with a summary count. Without it — the
  default — those files are analyzed like any other source.

  Opt-in because a bundle is *real, parseable source*: the filter is
  accurate, but an accurate filter nobody switched on still removes
  callables the caller never agreed to lose, and this is the only
  graph-content switch in cgg that removes rather than adds. Measured
  on `app-wordpress`: 2,313 analyzed / 27,361 callables at the default,
  2,117 / 19,051 with the flag, 612 files skipped; 1,681 -> 990 ms,
  minimum of three at `--jobs 8` after a warm-up.
  `walk::minified_files_are_analyzed_by_default` locks the default and
  fails if the gate is ever removed.
- **The auto `--jobs` cap rises to 32 once a host has 32 physical cores**
  (was fixed at 8). Graph byte-identical at any job count.

### Compatibility

**The default graph shrinks, deliberately.** This departs from the
standing rule that the default edge set only ever grows. On cgg's own
tree the change removes 765 unique edges and adds 79; by call-site byte
the removals break down as 550 into another file's private `mod tests`
helper, 188 at sites that keep a surviving edge (a fan-out narrowed to
one target), 14 FFI edges from a Python stub into the Node binding, and
20 sites left with no edge, every one read by an independent reader
(3 were real calls). On the firecracker sources in `llmitm-v5`
(`vercel_sandbox/src/firecracker`): 2,180 removed (1,040 narrowed, 446
external-head or std-impl, 268 tests-helper, 426 sites left dark: of
357 read individually 25 were real calls, the rest are the
macro-argument width rule, roughly 36 real by the sampled rate), 867
added. **A 0.8.3 binary cannot read a graph this version writes, and says so
badly.** Two `UnresolvedReason` variants are new, and 0.8.3's derived
`Deserialize` has no fallback for a tag it does not know, so
`--from-graph` fails with
`unknown variant value-ref-ambiguous ... at line 98994 column 38`
rather than a version message. The document still declares
`"schema": "cgg.graph.v1"`, which 0.8.3 accepts, so nothing in it
announces the break.

The reader is fixed here rather than the tag: an unrecognised `stage`
now deserializes into the existing `UnresolvedReason::Other(String)`
variant — documented as "any other / legacy reason, preserving the
original text" — keeping the original text so `slug()` and metrics
bucketing still name it. Verified by rewriting 935 `value-ref-ambiguous`
tags in a real graph to an invented one: 0.8.3 refuses it, this version
replays it to a byte-identical mermaid graph. The fallback is narrow on
purpose — it fires only for a tag outside `KNOWN_UNRESOLVED_STAGES`, so
a *known* tag with a malformed `detail` is still a hard error rather
than being quietly reclassified.

`cgg.graph.v1` therefore stays honest from 0.8.4 on: a future reason is
an additive change, not a break. What it does **not** do is help a
0.8.3 binary already installed — that one-time cost stands. A schema
bump is the only change that would reach an installed 0.8.3 (which
already reports a declared mismatch for a schema string it does not
know), at the cost of a second accepted tag; it is left as the
maintainer's decision.

**Dead-code baselines over Rust integration tests must be
regenerated.** Qualifying integration-test callables
`<crate>::tests::<file>::<name>` instead of the crate root fixes a real
collision (`cgg::fixture` was defined in three different test files),
but `--write-roots` writes each accepted finding as an anchored regex
over the qualified name, so every existing entry for a Rust
integration-test callable stops matching and those findings return.

Reproduced on cgg's own tree: 0.8.3 writes a 1,004-entry baseline
with `--write-roots --include-tests`; read back against the same
source with `--dead-code --include-tests`, 0.8.3 reports 0 findings
and this version reports 79 — 68 of them the requalified `::tests::`
names, with 36 more baseline entries stale. It bites
only under `--include-tests`, since test-scope findings are withheld by
default, so the blast radius is anyone running `--include-tests` with
`--fail-on-dead` in CI: **re-run `--write-roots` on upgrade.** Node ids
are content hashes of the qualified name, so id-keyed tooling shifts
for the same callables.

The rename is not reverted: the collision it fixes is worse than the
one-time regeneration. Keying baselines on `path:line` instead of the
qualified name would make them immune to this class of change and is
worth its own discussion — it trades immunity to renames for
sensitivity to every edit that moves a line, which is the more frequent
event.

Not covered, and still wrong: a single-segment external receiver
(`serde_json::from_str(..)` arrives as receiver `serde_json`,
indistinguishable from a local variable) still produces 64 false edges
on cgg's tree.

### Performance

**Per configuration, because the three changes here have nothing to do
with each other and only one of them is on by default.**

`scripts/compare-release.py`, 0.8.3 release binary (`e86b6be`) against
this change, over the 110 repositories `scripts/benchmark.sh` lists,
re-cloned 2026-09-16. Minimum of two alternating runs, **one repo at a
time** — the script's `--jobs 1`, which its own help calls the setting
for published numbers. The identical comparison measured eight
repos concurrently reads −3.0% where the serial one reads +1.3%: the
two arms did not slow equally under load (0.8.3 +13.5%, this change
+8.7%) and the cause was not isolated, so the serial figure is the
one quoted. The pinned-jobs arm is one replicate. Run-to-run spread on
the 0.8.3 arm across the three configurations below is 99.6-100.2 s,
so ~0.6%.

| configuration | wall | graph |
| --- | --- | --- |
| **default, host under 32 physical cores** — the resolver changes alone, both binaries pinned `--jobs 8` | 100.0s -> 101.3s (**+1.3%**) | edges 2,641,237 -> 2,491,103 (-5.7%); callables +9 |
| **default, host at 32+ physical cores** — the same graph, plus `MAX_AUTO_JOBS_WIDE_HOST` | 100.2s -> 70.4s (**-29.7%**) | same counts as the row above: 1,202,660 callables, 2,491,103 edges |
| **`--skip-minified`** (opt-in), both pinned `--jobs 8` | 99.6s -> 88.5s (**-11.1%**) | callables 1,202,651 -> 1,150,838 (-4.3%); edges -9.0%; unresolved sites -8.3% |

Read together: **on an ordinary host with default flags this release
costs about 1% of wall and returns a 5.7% smaller, more precisely
resolved edge set.** The speedups are real and both are available on
request — one by passing a flag, one by having the cores.

Within the same run, the 108 repos whose callable count is unchanged
read +1.2%; in the separate `--skip-minified` run, the 87 repos the
skip never touches read +1.0%. Repos under 150 ms are noise by this
script's own note; restricting to the 63 above it moves nothing
(+1.3% / -30.6% / -11.5%).

**Edges do not fall everywhere.** Across these 110 repos no repo gains,
but that is a fact about this corpus and not about the change — two
repos outside it do gain, measured directly: `rust-ntex`
17,650 -> 19,173 (**+1,523**) and `csharp-mediatr` 418 -> 420 (+2).
Both were reported by a reviewer running a larger corpus, and neither
is in `benchmark.sh`: `compare-release.py` iterates the corpus
*directory*, not the manifest, so two people on the same commit can be
measuring different repo sets with nothing saying so.

`determinism-sweep.py`: 25 repos x 3 runs, 0 nondeterministic. Graph
byte-identical (mermaid) at `--jobs 1/4/8/16/32` on `rust-ripgrep`,
`app-wordpress` and `ts-zod`, with and without `--skip-minified`.

**Independently replicated on a second corpus.** The same three
configurations, measured by a reviewer against the 0.8.3 release binary
over a different and larger corpus — 164 repository directories rather
than the 110 `benchmark.sh` names — on a 32-physical-core host, serial,
minimum of two alternating runs after a discarded warm-up:

| configuration | wall | graph |
| --- | --- | --- |
| resolver alone, both pinned `--jobs 8` | 287.5s -> 286.1s (**-0.5%**) | edges 5,109,423 -> 4,812,000 (-5.8%); callables +12 |
| default `--jobs`, 32 physical cores | 285.6s -> 213.7s (**-25.2%**) | same counts as the row above |
| `--skip-minified`, both pinned `--jobs 8` | 284.8s -> 270.0s (**-5.2%**) | callables -3.6%; edges -8.4%; unresolved -7.4% |

The 0.8.3 arm was re-measured in each of the three sweeps and spread
287.5 / 285.6 / 284.8 s — about 0.9%, which is this harness's noise
floor and wider than the -0.5% pinned result. **The resolver changes are
therefore indistinguishable from wall-neutral on this corpus**, against
+1.3% on the smaller one; the two runs agree that the cost is at most
about a percent, and disagree on its sign, which is what a sub-noise
effect looks like. Edge and callable deltas, being deterministic, agree
closely across both corpora (-5.8% vs -5.7% edges).

The `+12` callables in the pinned row are not analyzed source: they are
`<framework-entry>` nodes. Integration-test handlers in different
`tests/*.rs` files previously collided under one bare crate-root name
and deduplicated into a single entry node; the `tests::` requalification
makes them distinct, which is the collision that change exists to fix.
Real file-backed callables are byte-identical — checked on `rust-salvo`,
17,678 before and after, zero added and zero removed.

Four repos in this corpus gain edges — `rust-ntex`, `csharp-mediatr`,
`rust-bat`, `rust-ripgrep` — where the 110-repo corpus has none. The
last two are the same repositories at different revisions and move in
opposite directions on the two clone dates, so a per-repo edge delta is
a fact about a revision, not about the release.

## [0.8.3] - 2026-08-26

### Fixed

- **`--rollup` and every large tree got dramatically faster: two
  accidental quadratics removed from type propagation.** Strategy 4 of
  the receiver-type propagator asks, per receiver, "which functions
  return a type named like this receiver, and is one of them called
  earlier in this file". It answered both halves by brute force. For the
  first it walked the **corpus-wide** `return_types` map once per
  receiver, allocating a `to_lowercase()` and a `format!()` per entry.
  For the second it scanned every reference in the file, once per
  surviving candidate.

  On `erlang-otp` that measured **817,607,605 map iterations** and
  **1,864,725,063 reference-scan steps**, costing 60.2s of a 91s run —
  66% of wall.

  Both inputs are loop-invariant. The lowercasing depends only on the
  map, so `ReturnTypeIndex` hoists it to once per run. The "called
  earlier" predicate only ever needs the *earliest* bare call per name,
  so it is answered by scanning for the first few lookups and by a
  per-file map after that — whichever is cheaper for the file in hand.

  **`erlang-otp`: 19,819 -> 10,834 ms (-45.3%)**, median of 9 alternated
  pairs on an idle host, and 95,851 -> 33,857 ms (**-64.7%**) at
  `--jobs 1`.

  The variance matters more than the median. 0.8.2's nine runs of that
  repo ranged **19,116-36,222 ms** — a 90% spread on identical input.
  0.8.3's range is 10,271-11,120 ms, an 8% spread. The quadratic's cost
  scaled with allocator and scheduling pressure, so removing it removed
  the unpredictability too. That is why this one repository has poisoned
  every corpus perf sweep it appeared in: the +38.6% attributed to it
  during the 0.8.2 measurements was this variance, not a real delta.

- **`--profile` works on release builds; the README said it did not.**
  `profile.rs` moved from `#[cfg]`-compiling spans out of release to a
  runtime flag, for the reason its own doc comment gives — a debug build
  distorts the ratios you are reading, and a pathological input is
  exactly when you need the truth. The flag table was never updated.
  This mattered: the investigation above depended on profiling a release
  build of a 177 MB tree, which the README described as impossible.

### Added

- **`profile::count` — count-only tallies, reported beside the span
  table.** A span answers "how long"; a tally answers "how many", which
  is the question when the suspicion is an accidentally-quadratic loop.
  Time alone cannot distinguish one slow iteration from ten million fast
  ones, and that distinction was the whole diagnosis here. Same
  `ENABLED` gate as spans, so a run without `--profile` pays one relaxed
  atomic load and a predicted branch.

- Per-language instrumentation of the type propagator, behind
  `--profile`. The attribution is load-bearing rather than decorative:
  `erlang-otp` was assumed to be an Erlang problem, and the first
  measurement put 1.86 billion inner-scan steps in an unnamed catch-all
  bucket. Naming C and C++ showed **`cpp` alone accounts for 93% of
  them, from 171 vendored files**, while Erlang's 4,106 files and
  731,928 references contribute essentially none. The repository is slow
  because it vendors the BEAM VM's C++ sources.

### Compatibility

**No graph changes.** Verified against 0.8.2 across all 164 benchmark
repositories, none excluded: `-t json` byte-identical once timings are
normalised, `-t mermaid` byte-identical, and the ordered callable-id
list identical element-wise. Order was checked as strictly as identity
because 0.8.2 numbers mermaid ids by graph position, so a reordering
that preserved both sets would still rewrite every id and every arrow.

Per-language totals were compared separately, because "no repo changed"
is not the same claim as "no language changed": **47 languages
exercised, 0 changed** — files, callables and edges identical for every
one.

The comparison normalises `cgg_version` out of the JSON document. It
embeds the version, so a released binary and a bumped one differ on
every repo for a reason that has nothing to do with the graph — and an
earlier run of this check passed only because it compared 0.8.2 against
an unreleased branch still calling itself 0.8.2. Mermaid carries no
version string, which is what exposed it.

### Performance

Paired and alternated, median of 3 runs per repo at `--jobs 16`, 164
repos, against the 0.8.2 release binary:

| | 0.8.2 | 0.8.3 |
| --- | --- | --- |
| corpus total | 294.8s | 266.2s (**-9.7%**) |
| median per-repo | — | **-4.3%** |
| repos >5% faster | — | 60 |

Largest wins: `aws-lambda-go` -71.1%, `go-fzf` -67.0%,
`csharp-mediatr` -63.5%, `erlang-otp` -43.2%, `c-redis` -29.2%.

**On regressions, and on a measurement mistake worth recording.** An
earlier revision of this change built the per-file map unconditionally,
which charged an O(references) pass to every file in every language to
fix a cost only some of them pay. That is the failure mode this entry
exists to avoid, and it was caught by per-repo timing rather than by the
total — which read a healthy -8.9% throughout.

The regression list it produced was itself misleading. Filtered at a
150 ms floor it named 15 repos; **14 of those had sub-second baselines
and are not measurable on this host**, where identical runs of the same
two commits gave `fsharp-paket` +49.4% and then -34.3%. Timing here is
now reported only for repos with a baseline of **1 second or more**, and
a regression is not treated as real unless it reproduces across runs. By
that standard no reproducible regression was found at any point.

## [0.8.2] - 2026-08-25

### Added

- **`--node-ids short|hash`, and mermaid now numbers its nodes by
  default.** A mermaid node id is written once in the node's declaration
  and again on both ends of every edge that touches it — on cgg's own
  tree, 2,232 nodes against 3,792 edge pairs — and it was a
  ten-character base36 content hash. That is the worst possible string
  for a BPE tokenizer to carry three times per node, and the primary
  consumer of this format is a coding agent reading it in a context
  window, where those tokens are the whole budget.

  Nodes are now numbered `N0`, `N1`, … in graph order. Across the
  164-repo benchmark corpus that takes the mermaid output from
  **217,119,809 to 172,590,073 bytes — 20.5% smaller** (24.1% on cgg's
  own tree, which is denser in `::`-qualified names than the corpus
  average). The token saving is larger than the byte saving, because
  `N7` is one token where `Cu7kwiat260` is several. `--node-ids hash`
  restores the previous output, which is what you want to diff two
  revisions' diagrams or line one up against `-t json`. Only mermaid's
  default changed; dot and graphml still hash unless asked, and `-t json`
  cannot be renumbered at all — its ids are the identity `--from-graph`
  reads back — so asking there prints a warning rather than quietly
  doing nothing.

  **Verified corpus-wide that no node or edge moved.** Over all 164
  repositories, none excluded: `-t json` from the old and new binaries is
  identical once per-run timings are normalised — every callable, edge,
  id, confidence and resolver provenance — and `--node-ids hash` is
  byte-identical to the old default output. The numbered rendering
  declares exactly the same nodes and draws exactly the same arrows as
  the hashed one: **2,148,745 nodes and 2,433,611 arrows checked, zero
  differences.**

  **The qualified name is deliberately not the id.** It looks like the
  obvious answer and is wrong twice over. Qualified names are not
  unique — 41 of cgg's own 2,232 callables share one with another
  callable, and corpus-wide 17.7% of callables share
  `(language, file, owner, qualified_name)` because C++, C#, Java and
  Erlang have overloads in quantity — so using the name as the id merges
  distinct functions and silently reroutes their edges. And it is
  *bigger*: a name repeated on every edge renders the same graph at
  379,524 bytes, 39% worse than the hash it would have replaced.
  Numbering is the only scheme that is both smaller and collision-free,
  and it is collision-free by construction.

  Reachable from all four front ends: `--node-ids` on the CLI,
  `node_ids=` on `cgg.analyze()` and `Graph.to_mermaid()` in Python,
  `nodeIds` in the Node options and `toMermaid("hash")`, and
  `"node_ids"` in the C ABI's options JSON — no new exported symbol,
  which is what passing options as a document is for.

- **A prebuilt `linux-aarch64` CLI binary.** Wheels have shipped for that
  target for several releases while the CLI did not, so `cargo install`
  — a from-source compile — was the only route on ARM Linux. That was a
  gap in the release matrix, not a limitation: the node job already
  cross-compiles the identical Rust and the identical 44 tree-sitter C
  grammars for `linux-arm64-gnu` on an x86 runner, and the CLI now uses
  the same toolchain and environment.

  Verified before it was added, on hardware rather than by symmetry:
  cross-built on x86_64 and executed on a real aarch64 machine, where
  its mermaid, dot and graphml output over the same tree is
  **byte-identical** to a natively-built binary, and the `--from-graph`
  and `--dead-code` paths both run. CI cannot make that check — an x86
  runner cannot execute an ARM binary, and its ARM smoke tests are
  skipped for exactly that reason — so the job asserts the weaker thing
  it can: that `readelf` reports AArch64, which catches a cross-build
  that silently produced an x86 binary under an ARM name.

### Fixed

- **`--rollup` measured its budget against the wrong renderer once the
  node-id scheme became selectable.** The budget is a claim about the
  *rendered* size, and the rendering is a third larger under
  `--node-ids hash` than under numbering. Measuring the numbered form
  while emitting the hashed one would have let a run sail past the budget
  it was given — silently, because the stderr line reports the figure it
  measured, not the document it wrote. The scheme is resolved once
  (`NodeIds::resolve`) and both the budget and the artifact read that one
  answer; a regression test picks a budget strictly between the two
  renderings of one graph and asserts the schemes disagree about whether
  it fits.

  Caught before release, so no shipped version is affected — the flag and
  the defect arrived in the same unreleased change.

- **`scripts/docs-check.py` check 8 read the wrong `#[pyo3(signature)]`.**
  It searched for the first one in `crates/cgg-py/src/lib.rs`, which was
  `fn analyze`'s only for as long as no other function had one. The first
  renderer to take a keyword argument shifted it, and the check reported
  all 28 of `analyze`'s keywords as missing. It is anchored on
  `fn analyze` now.

### Changed

- **crates.io is published by the release workflow, gated on every other
  registry succeeding first.** It was manual by design, and the design
  was half right: crates.io *is* the one channel where a mistake cannot
  be undone, because a version can never be re-uploaded — only yanked.
  But the answer to that is ordering, not a human. Every other channel is
  recoverable (PyPI takes `skip-existing`, npm can be re-run, a GitHub
  release can be recreated), so they now all prove themselves first and
  the irreversible act happens last, in a `crates` job with
  `needs: publish`. If wheels, npm or the release binaries fail, no crate
  is uploaded and the version number is still free.

  Requires a `CARGO_REGISTRY_TOKEN` repository secret. It keeps
  `environment: release`, so an approval gate can be put in front of it
  in repo settings.

  A `preflight` job checks all three publish credentials before anything
  is published. Without it a missing crates.io token surfaces at the very
  end — GitHub, PyPI and npm ship, then `crates` dies on auth and three
  of four registries sit at the new version. Checking inside `crates`
  would be correct and useless: by then the irreversible ordering has
  already released the recoverable channels.

  Three supporting changes in `scripts/publish-crates.sh`, which the job
  runs rather than reimplementing:

  - `--yes` skips the typed-version confirmation. CI has no tty; the
    prompt stays the default for humans, who can still change their mind.
  - **Resumable.** `already uploaded` now counts as success. Because the
    version is spent either way, a run that dies after three of six
    crates has to be *finishable* — previously a re-run failed on the
    first crate that had landed, leaving the workspace half-published
    with no way forward.
  - The last crate is verified on the index like every other. It was
    skipped because nothing depends on it, which is true for *ordering*
    and wrong for *verification*.

  Resumability creates a hole on its own — a tag whose manifest disagreed
  with it could report success while publishing nothing, since every
  crate would read as already uploaded. The job therefore asserts the tag
  matches `Cargo.toml` before it runs, and independently reads back all
  six crates from the registry afterwards.

### Compatibility

**Mermaid node ids changed shape, and this ships as a patch release.**
`cgg -t mermaid` now writes `N0`, `N1`, … where 0.8.1 wrote
`Cu7kwiat260`. Anything that parses cgg's mermaid ids — rather than its
labels — needs `--node-ids hash` to keep the old form. Nothing else
changed: dot, graphml and json are byte-identical to 0.8.1's, and the
hashed mermaid rendering is byte-identical too.

By this project's own versioning policy a new flag is a MINOR bump, and
a changed default output arguably more so. It ships as 0.8.2 by explicit
decision, on the grounds that the **graph** is provably untouched — see
the verification below — and only the rendering moved. Calling that out
here rather than letting a patch number imply nothing happened.

**Numbered ids make graph order observable, so order was verified too.**
A content hash is a pure function of a callable's identity: before this
release, if a parallel phase had ever emitted callables in a different
order, every id stayed put and the diagram was unchanged. An ordinal has
no such protection — a reorder would shift every id and every edge line
with it. `scripts/determinism-sweep.py` deliberately stopped varying
`--jobs`, and `tests/determinism.rs` covered thread counts only on a
small fixture, so this combination had no coverage on real input.

It does now, three ways. A new test,
`mermaid_is_byte_identical_at_every_thread_count`, pins the rendering at
`--jobs 1/2/3/8/32` with the hashed form as a control. Across the corpus,
**157 repositories were rendered at multiple worker counts and every one
was byte-identical** — 152 at `--jobs 1,2,8,32` and the five largest at
`--jobs 1,2,3,8,32,64`, none excluded. And the corpus A/B below settles
the root question: the JSON is byte-identical to 0.8.1's, and JSON
serialises callables in graph order, so the order these ordinals read is
the order 0.8.1 already shipped.

**The graph is unchanged, and that was checked rather than assumed.**
Across all 164 repositories of the benchmark corpus, none excluded:
`-t json` from 0.8.1 and 0.8.2 is identical once per-run timings are
normalised — every callable, edge, id, confidence level and resolver
provenance — and `--node-ids hash` output is byte-identical to 0.8.1's
default. The numbered rendering declares exactly the same nodes and
draws exactly the same arrows as the hashed one: **2,148,745 nodes and
2,433,611 arrows compared, zero differences.**

### Performance

**The project's own perf gate cannot measure this change, and saying so
is the honest headline.** `scripts/perf-compare.sh` benchmarks with
`-t json -o /dev/null` (`bench_one`). This release touches the *mermaid*
writer; the JSON path it times is byte-identical to 0.8.1's. So the table
below is a regression check on the shared pipeline — walk, parse,
resolve — and nothing in it can be an effect of the change.

Paired A/B, `146bb7b` (post-0.8.1) against this commit, both built on the
same 64-core host, median of 3 runs per repo at `--jobs 1`, 153 of 164
repos (the sweep was stopped at its time budget), load average 2.08 at
start:

| | total | median per-repo | faster / slower |
| --- | --- | --- | --- |
| repos ≥150 ms (90 of them) | — | **+0.0%** | 43 / 40 |
| all 153 repos | 240,095 → 250,373 ms (+4.3%) | | |
| all 153 **excluding `erlang-otp`** | **+0.1%** | | |

**That +4.3% is one repository.** `erlang-otp` went 26,181 → 36,277 ms,
which is **98% of the entire delta** while being 10.9% of the baseline
total. It is the corpus's known pathological case — 177 MB, 3,851 `.erl`
files, the repo CLAUDE.md records as having run for 3h40m in an
unguarded sweep. A formatter change cannot cause it: the timed command
never renders mermaid. Reported here rather than smoothed into the total,
because promoting exactly this shape to a corpus-wide claim is the
mistake 0.6.2 had to retract.

Corroborating that the deltas are noise: `rust-salvo` read **-20.3%** in
one sweep and **-0.4%** in a clean repeat of the same two commits.

**What did change, measured directly** — the rendered artifact, which is
what mermaid's cost actually is for its consumer:

| `cgg ./crates -t mermaid` | bytes | `o200k_base` tokens |
| --- | --- | --- |
| 0.8.1 (hashed ids) | 275,772 | 127,536 |
| 0.8.2 (numbered ids) | 209,237 | 80,360 |
| delta | **-24.1%** | **-37.0%** |

Corpus-wide, all 164 repos: 217,119,809 → 172,590,073 bytes, **-20.5%**.
The token saving outruns the byte saving because a random base36 string
costs roughly one token per two characters while `N7` is one token.

**Recall under `--rollup` improves, and that is the practical effect.**
The budget is a claim about *rendered* size, so a smaller rendering means
a finer granularity fits. At `--rollup 100k` across all 164 repos:
135 repos fold to the same granularity, **29 fold finer, none fold
coarser**, and total nodes emitted go 109,558 → 149,413 — **+36.4% more
of the graph retained for the same budget**. `scala-play` goes from
`package` (11 nodes) to `module` (2,058); `graphql-github` from 3 nodes
to the full 1,625-node graph.

Test suite: 778 tests, unchanged in runtime. The pre-commit hook is
unaffected; its `cgg` invocations now write ~24% less to `target/`.

## [0.8.1] - 2026-08-22

**Output-side only. The analysis is untouched.** No resolver phase, no
plugin, no framework rule and no id derivation changed, and the graph
this release builds for a given tree is the same graph 0.8.0 built —
verified by running both binaries over one fixed tree: `mermaid`, `dot`
and `graphml` come back byte-identical. Everything below is about what
gets *emitted* from that graph and how it can be sliced afterwards.

### Added — `--rollup`, `--rollup-by`, `--from-graph`

- **`--rollup BUDGET` folds the graph to a coarser granularity when the
  rendered output would exceed a token budget.** The default graph of a
  real tree does not fit in a context window — this repo's own `crates/`
  is ~2,200 callables and ~5,200 edges, 123,000 tokens of mermaid —
  and the view usually wanted at that size is "which module calls which",
  not "which function calls which". Budgets accept `100k`, `120000`,
  `1.5m`. A graph already under budget is left **byte-identical**, so the
  flag is safe to leave in a wrapper script.

- **`--rollup-by LEVEL` names the granularity outright:** `callable`,
  `type`, `module`, `file`, `package`, `dir:N`, `language`. With
  `--rollup` it is a floor the budget may coarsen past. `package` is the
  nearest ancestor directory holding a build manifest (`Cargo.toml`,
  `package.json`, `go.mod`, `pyproject.toml` and friends) — the only
  level that reads the filesystem, falling back to `dir:1` where it finds
  none. Measured on `cgg ./crates`: 2196 nodes at `callable`, 365 at
  `type`, 241 at `module`, 141 at `file`, 26 at `package`, 21 at
  `language`.

  Rollup is a `Graph` -> `Graph` transform in the pipeline, not a
  formatter mode, so all four output formats and all four front ends get
  it from one implementation. It runs last — after `--filter`/`-n`, after
  `--exclude-*`, after dead-code marking — and composes with all of them.

- **`--from-graph FILE` re-queries a graph saved by an earlier `-t json`
  run** instead of walking source. `-t json` already wrote a document
  `serde` could read back; this is the reader plus the guardrails one
  needs. `--filter`, `-n`, `--exclude-*` and `--rollup` all apply to the
  loaded graph and produce byte-identical output to the same flags run
  against the tree.

- `-t json` now carries `"schema": "cgg.graph.v1"` and the writing cgg
  version, as two wrapper keys. Node ids are explicitly not comparable
  across versions, so an unlabelled or mismatched document is a warning
  and a different schema is an error rather than a silent misread.

- New `weight` field on an edge: how many call sites it stands for.
  Always `1` in an ordinary graph, and only a fold raises it. `mermaid`
  and `dot` fold it into their existing `Nx` label; `graphml` gains a
  `weight` edge attribute, whose `<key>` is declared only when some edge
  uses it; JSON skips the field entirely when it is `1`.

  **Default output is unchanged.** Verified by running this build and a
  pristine 0.8.0 build over the same fixed tree: `mermaid`, `dot` and
  `graphml` are byte-identical. `-t json` differs by exactly the two new
  wrapper keys (`schema`, `cgg_version`) plus the per-file parse timings
  that already differ between any two runs.

- New `CallableKind::Group` and a `rollup` field on a callable, carrying
  the member/file/language/internal-call counts a group node stands for.
  A distinct kind rather than borrowing `Function`, because a consumer
  filtering `kind == "method"` must not be handed a directory — and it
  can only appear in a graph the caller explicitly asked to roll up.

- New audit events: `rolled_up` (the level chosen, the budget, every
  granularity measured and rejected, and whether the budget was met) and
  `graph_replayed`.

- **All four front ends carry the whole surface.** The CLI, `cgg-py`
  (`rollup=`, `rollup_by=`, `rollup_format=`, `from_graph=`, plus
  `Callable.rollup` and `Edge.weight`), `cgg-node` (the same in
  camelCase, with `RollupInfo` and regenerated `index.d.ts`), and
  `cgg-ffi` — which needed **no ABI change at all**: options cross as a
  JSON document precisely so a new feature does not add an entry point,
  and that held. Verified from C, Python and JavaScript against the same
  trees the CLI was run on.

  `cgg-node`'s graph-type conversions now destructure with no `..` rest,
  the guard `cgg-py` already used. Without it the option keywords reached
  the pipeline while `Callable.rollup` and `Edge.weight` did not, so
  JavaScript could ask for a fold and be unable to observe it, and a
  folded edge's call count was dropped at the boundary. That is a build
  error now.

### Honesty properties

- **A rollup is never silent.** It is announced on stderr — and unlike
  every other advisory, **`-q` does not suppress it**, because it is the
  only thing distinguishing a graph of your code from a graph of your
  directory layout. It is also stated in a comment header inside the
  mermaid itself, so it survives copy-paste of the block, and recorded in
  the audit.
- **A budget that cannot be met says so** rather than returning something
  over it quietly. If no granularity renders smaller than the un-rolled
  graph — which happens on trees small enough for the banner and the
  per-node member tags to dominate — the un-rolled graph is returned,
  because a "budgeted" artifact larger than the unbudgeted one is
  strictly worse than not having the flag.
- **Aggregation follows the logic, not convenience.** A group edge's
  confidence is the **maximum** over the edges it folds ("at least one
  call exists" is a disjunction — as strong as its best evidence);
  `unreferenced` is the **minimum** and is set only when *every* member
  carries it ("nothing calls anything in here" is a conjunction, which
  one referenced member falsifies).
- **`--from-graph` refuses what it cannot honour.** `--dead-code`,
  `--include-external`, `--dynamic-dispatch`, `--since` and `--lang` all
  need analysis-time facts a saved graph does not contain; each is
  rejected with the reason rather than silently producing an ordinary
  graph. A document that was itself filtered is detected (its metrics
  outnumber its contents) and warned about, because replaying it can only
  narrow it further.
- **`<framework-entry>` nodes fold by `(trust kind, framework)`,** not by
  path. They share one sentinel path, so a path-based level would
  collapse every entry in the tree into a single node — destroying the
  one thing an entry node exists to say. Folding on the framework keeps
  that and the trust boundary, and states the count
  (`⟨412 framework entries — INFERRED⟩`). A framework with a single entry
  passes through whole, because folding it would gain nothing and cost
  its route.

  Exempting them from rollup entirely was tried first and is wrong: it
  gives `--rollup` a floor it cannot get under. On `java-spring-batch`,
  10,639 callables fold to **two** language groups while **412** entry
  nodes pass through untouched and are 99% of the output — about 50,000
  tokens no granularity could reduce, so `--rollup 40k` failed at every
  rung and could only warn. Folding on the framework, that repo fits at
  `package` in 1,122 tokens.
- **The token count is an estimate, is documented as one, and is
  calibrated against a measurement.** No tokenizer ships in the binary —
  cgg is offline, deterministic and single-binary, and a BPE vocabulary
  is none of those at the size it would add. The count is
  `max(words x 2.5, bytes / 1.8)`.

  The divisor is measured, not a rule of thumb. `bytes / 3.5` — the usual
  figure for code — was tried first and under-counts cgg's own output by
  about half, which makes the budget not a bound at all: `--rollup 40k`
  returned 65-80k real tokens. Mermaid is far denser than prose because
  40% of it is base36 node ids and `::`-dense qualified names. Both
  columns below are measured, not projected:

  | target | real tokens | `bytes/3.5` | `bytes/1.8` |
  | --- | --- | --- | --- |
  | `cgg/crates` full | 123,639 | 76,496 (0.62x) | 148,781 (1.20x) |
  | `cgg/crates` type | 25,438 | 13,526 (0.53x) | 27,116 (1.07x) |
  | `cgg/crates` file | 14,648 | 7,823 (0.53x) | 15,527 (1.06x) |
  | `cgg/crates` package | 1,890 | 1,216 (0.64x) | 2,424 (1.28x) |
  | `ripgrep` full | 162,291 | 101,521 (0.63x) | 197,402 (1.22x) |
  | `ripgrep` type | 35,505 | 18,750 (0.53x) | 37,491 (1.06x) |
  | `redis` full | 789,069 | 429,660 (0.54x) | 835,451 (1.06x) |
  | `redis` file | 72,666 | 36,950 (0.51x) | 73,615 (1.01x) |

  1.8 is the bottom of the measured 1.78-2.25 range on purpose: the
  estimate should **bound** the real count, not split it. Erring high
  costs one extra rung of folding; erring low hands back an artifact over
  the budget, which is the failure the flag exists to prevent. Range is
  now 1.01-1.28x — never under.

  Calibrated against `o200k_base`, a proxy for token density rather than
  the tokenizer any particular model charges. A 2x error is much larger
  than the spread between BPE families, so the correction holds either
  way; the residual 10-25% slack is the tokenizer-specific part. README,
  `--help` and the skill state the measured range.

### Fixed

- Qualified-name splitting in the rollup keys is bracket-aware. A plain
  `rfind` lands inside a Rust trait-impl wrapper and produced the group
  name `cgg::cli::<cgg_format::OutputFormat` — a dangling bracket, and a
  type nobody wrote.
- `clippy::collapsible_match` in `cgg-lang/src/plugins/clojure.rs`, which
  failed `cargo clippy --workspace --all-targets -- -D warnings` on
  current clippy before any of this work. Unrelated to the feature;
  fixed because it blocked the gate.
- **`CallableNode` no longer carries `RollupMeta` inline.** The struct is
  held one-per-callable for a whole run, and the 64-byte field grew it
  208 -> 272 bytes: a 31% widening of the hottest structure in the
  pipeline, paid by every analysis to carry something that is `None`
  unless someone passed `--rollup`. A corpus-wide paired A/B put the cost
  at +2.9%. Boxed, the field costs 8 bytes and the struct is 216; the
  allocation is paid only by group nodes, which are by construction few,
  and `Box<T>` is serde-transparent so the wire format does not move.
  `CallEdge` was measured too and is unchanged at 88 bytes — `weight`
  landed in padding that already existed. `crates/cgg-core/tests/sizes.rs`
  pins both numbers, because the growth happened and nothing noticed
  until a timing run went looking.

### Performance

Paired A/B against the 0.8.0 baseline, both binaries built from this
machine's cache and run alternately over the same tree — `cgg ./crates`
(2,196 callables, 5,214 edges) at `--jobs 1`, 7 pairs, wall clock from
each run's own summary line:

| | median | min | max |
| --- | --- | --- | --- |
| 0.8.0 baseline | 973.5 ms | 952.0 | 1038.2 |
| 0.8.1 | 965.7 ms | 939.9 | 1028.7 |

Median delta **-0.8%**. Per-pair deltas run +5.1%, -0.9%, -1.6%, +2.0%,
+0.9%, -6.0%, -4.9% — a spread wider than the median difference in both
directions, which is noise, not a move. That is the expected result:
`apply_rollup` returns before rendering anything when neither flag is
set, so the default path gains one branch.

Cost of the new paths, same tree, wall clock per run:

| Run | Times |
| --- | ----- |
| default (no rollup) | 467 / 346 / 356 ms |
| `--rollup 40k` (folds at `type`) | 422 / 437 / 373 ms |
| `--rollup 1k` (walks every rung) | 364 / 374 / 435 ms |
| `--rollup-by module` | 410 / 438 ms |
| `--from-graph` + `--rollup-by module` | 108 / 63 / 74 ms |

Folding is one O(V+E) pass per rung and every render after the first is
of a dramatically smaller graph, so even a budget that walks the whole
ladder stays inside run-to-run variance.

`--from-graph` is the number that matters: ~70 ms against ~360 ms,
because it skips walking, parsing and resolving entirely.

#### Corpus A/B against 0.8.0

`scripts/perf-compare.sh` against `affee30`, median of 5 per repo, on a
64-core Linux host with the 164-repo corpus.

The first run — before the `CallableNode` boxing above — came back
**+2.9%** over 97 repos (142,965 ms -> 147,135 ms) before its 30-minute
budget stopped it. That is above the script's own ~1-1.5% noise floor and
was the signal that found the struct growth; nothing in the rollup pass
explains it, because `apply_rollup` returns before rendering when neither
flag is set.

After boxing, over 14 repos chosen for callable density (258,885
callables — the population the regression scales with, deliberately
excluding `erlang-otp` and `zig-zig`, which add ten minutes and no
signal):

| | 0.8.0 | 0.8.1 | delta |
| --- | --- | --- | --- |
| **total** | 33,745 ms | 33,618 ms | **-0.4%** |
| median per repo | | | **+1.05%** |

Per-repo range -2.1% to +6.6%, with sub-150ms repos flagged noisy by the
script. Both readings sit inside the noise floor, so this is **flat** —
not an improvement. Two caveats, stated rather than buried: `scala-spark`
is 24s of the 33.7s total, so the total is weighted heavily toward one
repo, which is why the median is quoted beside it; and this is a single
run, not the repeated pair the script asks for before *claiming* a
change. Claiming flat needs less evidence than claiming a win, which is
the direction this errs.

Timings are from an x86_64 host; the single-tree numbers above were taken
on aarch64. They are not comparable to each other and are not presented
as such.

## [0.8.0] - 2026-08-19

### Changed — BREAKING: node ids are content-derived, not sequential

- **`CallableId`/`FileId` are now stable, content-derived hashes instead
  of a per-run sequential counter.** Every emitted graph — mermaid,
  json, dot, graphml — previously numbered nodes `0, 1, 2, …` in
  file-discovery order, so the same source tree could mint a different
  id for the same function from one run to the next (a new file
  appearing earlier in the walk order shifts every id after it), and an
  id was meaningless outside the run that produced it. An id is now a
  blake3 hash of the node's own identity — a file's relative path, or a
  callable's `(language, file path, owner qualified name, qualified
  name, signature hint)` — so **the same node gets the
  same id on every run**, and adding, removing or editing an unrelated
  file never changes it.

  The signature is part of the key because the first four components are
  **not unique**. A file that declares several callables sharing a
  qualified name — overloads, which C++, C#, Java and Erlang have in
  quantity — hashes them identically. Over the 113-repo benchmark corpus
  that is **309,347 of 1,745,670 callables (17.7%)**, peaking at 52.8%
  in one repo, and every one of them falls through to the collision path
  where the id is decided by declaration order rather than content. That
  breaks the guarantee this change exists to provide: delete the first
  of two overloads and the second inherits its id, so a consumer diffing
  ids across runs reads "unchanged" while the id now names a different
  function. Including the signature takes that population to **2.25%** —
  the residual being callables cgg genuinely cannot tell apart, where no
  key can do better.

  **The path component is relative to the analysis root, not the path
  you typed.** `cgg-walk` reports each file under the root it was given,
  so hashing the raw path made an id a function of the invocation rather
  than of the code — the same file, same content, same name produced
  four different ids:

  ```text
  cgg /tmp/smoke2   Ck1v6lk3phz
  cgg smoke2        Cf83zjoounv
  cgg .             Cn10c7f0lc7
  cgg t.py          Cvgb78ftyly
  ```

  That defeated the point: two checkouts at different paths, or CI and a
  laptop, would agree on the graph and disagree on every id in it. With
  one root the root is now stripped entirely, so ids are
  location-independent; with several roots the root's directory name is
  kept as a prefix, because `src/m.py` and `tests/m.py` are different
  files and collapsing both to `m.py` would push them into the
  order-dependent redraw. Three regression tests cover it — nothing did
  before.

  `start_byte` was measured as an alternative and rejected. It is unique
  corpus-wide, but it churns on movement — one comment line added at the
  top of `spdlog`'s busiest header moved 135 of 1,157 ids, destroying
  the diffability this change exists for — and it still lets a survivor
  inherit a deleted sibling's id, because removing a definition shifts
  the next one into its byte offset.

  What holds: editing an unrelated file changes nothing, moving code
  within a file changes nothing (verified by running `cargo fmt --all`
  over cgg's own tree — 318 callables, 0 ids changed), and removing one
  overload leaves its siblings alone.

  A collision, if one ever occurs, is resolved by drawing the next
  window from the same node's own hash stream — never by comparing to
  whichever other node it collided with. Every draw is 52 bits wide, so
  **no id ever exceeds 52 bits**; that bound is what keeps `cgg-node`'s
  `number` binding exact.

  **Wire format changed too.** An id used to be a bare integer
  (`{"src": 0, "dst": 1}` in JSON; `C0`, `n0` in mermaid/dot/graphml).
  It is now the type's prefix character followed by lowercase base36
  digits (`{"src": "C4k2j9qh3xz"}`; `Chco17z7ulm`, `nhco17z7ulm`). This
  is unconditional — there is no flag and no fallback to the old
  numeric scheme, because only a handful of consumers depend on raw id
  values today and every one of them (the CLI's own formatters,
  `cgg-py`, `cgg-node`) was updated in this same change.

  **If you store or diff raw ids across runs, this changes what you see
  even though the graph is unchanged**: ids no longer renumber on every
  run, so a diff against a previous run's ids is now meaningful for the
  first time — but a diff against pre-upgrade output will show every id
  as new, once. `cgg-py`'s `Callable.id`/`Edge.src`/`Edge.dst`/
  `File.id` are `u64` now (Python's `int` already covers the range, so
  nothing on the Python side needed a type change beyond that).
  `cgg-node`'s equivalents are `i64` on the Rust side and `number` in
  the generated `index.d.ts` — N-API has no native `u64` binding, and
  `number` is exact here only because every id stays inside 52 bits,
  comfortably under `Number.MAX_SAFE_INTEGER` (2^53-1).
  Verified: across the corpus no `cgg-node` id is negative, unsafe, or
  disagrees with the value the CLI reports for the same callable.
  `cgg-node`'s `Graph.files` getter, which used to return
  `Array<string>` of bare paths indexed by `Callable.file`, now returns
  `Array<{ id, path }>` — matching by id was already how `cgg-py`
  worked, and the old "index equals id" invariant depended on the
  sequential scheme this change removes. `cgg-ffi`'s C ABI is
  unaffected: it never exposed raw ids, only rendered strings/JSON, by
  design.

### Performance

- Measured with `scripts/perf-compare.sh` against `072dbb0`, the commit
  0.7.0 shipped from plus one docs-only commit (`git diff --name-only
  ea9fbef 072dbb0` matches no `.rs`/`.toml`/`.lock` file, so it is
  perf-identical to the 0.7.0 release). Median of 7 runs per repo,
  alternating which binary goes first. Machine load at measurement time:
  **2.90, 3.17, 4.32** on a 64-thread host.

  The corpus budget stopped the sweep after **67 of 113 repos**
  (alphabetical prefix, through `erlang-otp`). That is a partial sweep
  and is stated as one rather than presented as full coverage.

  | comparison | median per-repo | total (excl. `erlang-otp`) |
  | --- | --- | --- |
  | 0.8.0 vs 0.7.0 | **+3.5%** | +2.9% |

  So content-derived ids cost roughly **3%** — a blake3 hash and a
  `HashSet` probe per callable replacing an integer increment. Against
  the harness's own stated noise floor of 1–1.5% on a total, the
  per-repo median is a real cost, not jitter. **The comparison is
  like-for-like**: this release enables no new work by default, and the
  resulting graph is byte-identical to 0.7.0's on all 113 corpus repos
  (nodes and edges by name, including `via` and confidence).

  Regressions over 5% on repos whose baseline exceeds 150 ms:
  `bash-acme` +12.9% (155→175 ms), `app-spring-mall` +10.6%
  (406→449 ms), `app-eshop-aspnet` +7.0%, `app-vaultwarden-rocket`
  +6.8%, `app-flaskbb-flask` +6.1%, `app-thingsboard-concurrent` +5.9%
  (5732→6072 ms), `elixir-phoenix` +5.5%, `app-druid-jaxrs` +5.4%. All
  are the same per-callable hashing cost; none is a repo-shape effect,
  and the move is corpus-wide rather than one repository — 51 of 67
  slower, 14 faster, 2 flat.

  **`erlang-otp` is excluded from the total and the exclusion is the
  point.** The same binary measured 26,651 ms in one sweep and 36,280 ms
  in another — a 36% spread with no code change between them. A direct
  alternating measurement (5 samples, median, default jobs) puts it at
  **26.9 s against 0.7.0's 28.1 s**, i.e. slightly faster, so the large
  positive deltas some sweeps report for it are machine contention, not
  a regression. It is 28% of the corpus total, so leaving it in swings
  the headline number by ten points in either direction. This is the
  trap 0.6.x fell into and CLAUDE.md records: quote the median, not a
  total one repository can dominate.

  Developer-facing latency, on the same host:

  | | timing |
  | --- | --- |
  | `cargo test --workspace` (warm) | 5.9 s / 6.1 s / 14.0 s cold |
  | `.githooks/pre-commit` end to end | 6.8 s / 6.8 s |

  Two changes in this release were made *because* they were measured.
  Keeping the mermaid/dot dedup keys `Copy` avoids two `String`
  allocations per edge plus two more per lookup. And the redundant
  `include_by_last` sort in `cross_file.rs` was dropped rather than
  re-keyed: sorting those buckets by `PathBuf` cost **+30% on
  `erlang-otp`** on its own, and the buckets are already built in
  discovery order, so the sort never did anything.

### Testing

- **The determinism sweep now covers the whole corpus, and runs in
  processes.** Three defaults made it both slower and weaker than it
  read. `--repos` defaulted to 14 of 113, so a green sweep described a
  random eighth of the corpus while sounding like it described all of
  it. `--runs` defaulted to 4, but determinism is a pairwise property —
  every run is compared against the first, so run 2 is the one that can
  detect a difference and later runs are only further chances at an
  intermittent one; with ~5.5k cells across the corpus, breadth samples
  that far better than depth per cell. And the sweep ran strictly
  serially.

  Parallelising it with threads changed nothing — 142s / 139s / 146s at
  4 / 8 / 16 workers over a fixed subset, with python at 102% CPU and
  zero cgg children. The cost is this script, not cgg: `json.loads` ->
  `strip_timings` -> `json.dumps` over multi-megabyte graphs, which is
  GIL-bound. Processes fixed it:

  | executor | 8w | 16w | 32w | 48w |
  | --- | --- | --- | --- | --- |
  | ThreadPool | 140s | 139s | 146s | — |
  | ProcessPool | 80s | 49s | 42s | 37s |

  ~3.8x at the new default of `cores/2`.

- **16 framework rules now have a real application behind them.**
  `APPS_UNVERIFIED` — rules cgg detects but that nothing proves it can
  *enumerate* — goes from 45 to 29, and 121 rules now enumerate entry
  points in a real application. The distinction matters: a rule that
  detects without enumerating leaves every handler of that framework at
  in-degree zero, which is not merely incomplete but wrong.

  The applications are projects *built on* each framework, not the
  framework's own repository. An earlier attempt used the framework
  repos and they do enumerate — but only because their own test suites
  exercise their own decorators, which is close to circular. `martini`
  made the point: `go-martini/martini` does not import itself, so its
  import-path detect never fired at all.

  Two rules stay unverified with their real reason recorded rather than
  boilerplate. `martini` is a **cgg gap**: `martini-contrib/render`
  registers 21 routes as `m.Get("/x", func(...){...})` and cgg records a
  value reference only for a bare identifier, so an inline closure
  handler binds to no callable. `symfony-messenger` has no application
  using the component.

  This also fixed three stale `~` gap markers and eight never-cloned
  cloud APPS entries, so `scripts/framework-coverage.py` exits 0 again.

### Compatibility / migration

- **The default graph is unchanged.** Verified across all 113 benchmark
  repositories: nodes and edges compare identical to 0.7.0 by name,
  including `via` and confidence. Only the *identifiers* changed.
- **Raw ids are not comparable across versions.** A diff of ids against
  pre-0.8.0 output shows every node as new, once. From 0.8.0 forward a
  diff against a previous run is meaningful for the first time.
- **JSON ids are strings, not numbers.** `{"src": 0}` is now
  `{"src": "C4k2j9qh3xz"}`, and the `callables`/`files` objects are
  keyed by the same string. jq expressions calling `tonumber` on an id
  will fail; drop the coercion.
- **`cgg-py`**: `Callable.id`, `Edge.src`, `Edge.dst` and `File.id` are
  `u64`. Python's `int` already covers the range, so no caller change is
  needed unless it assumed ids were small or sequential.
- **`cgg-node`**: the same fields are `number`, and `Graph.files` now
  returns `Array<{ id, path }>` instead of `Array<string>` indexed by
  `Callable.file` — that indexing only worked while ids were sequential.
  Match by id.
- **`cgg-ffi`**: unaffected. The C ABI never exposed raw ids, only
  rendered strings and JSON, which is why it needed no change.

  **`erlang-otp` is excluded from the totals above and the exclusion is
  the point.** The same binary measured 26,651 ms in one sweep and
  36,280 ms in another — a 36% spread with no code change between them.
  A direct alternating measurement (5 samples, median) puts it at
  **26.9 s against `main`'s 28.1 s**, i.e. slightly *faster*, so the
  large positive deltas that appear for it in some sweeps are machine
  contention rather than a regression. It is 28% of the corpus total, so
  leaving it in swings the headline number by ten points in either
  direction. This is the same trap CLAUDE.md records for 0.6.x: quote
  the median, not a total one repo can dominate.

  Two changes in this branch were made *because* they were measured, not
  because they looked cleaner. Keeping the mermaid/dot dedup keys `Copy`
  avoids two `String` allocations per edge plus two more per lookup. And
  the redundant `include_by_last` sort in `cross_file.rs` was dropped
  rather than re-keyed: sorting those buckets by `PathBuf` to restore
  discovery order cost **+30% on `erlang-otp`** on its own, and the
  buckets are already built in discovery order, so the sort was never
  doing anything.

## [0.7.0] - 2026-08-17

### Added

- **Cloud entry points across five platforms and sixteen languages.**
  Google Cloud Functions had no rule in any language; Azure, Cloudflare
  and Deno detected their framework and enumerated nothing from it.
  Ruby and PHP — *first-party managed runtimes* on Lambda and Cloud
  Functions, as officially supported as Python — had no cloud rule at
  all.

  | Platform | Runtimes |
  | --- | --- |
  | AWS Lambda | Go, Java, Python, JS, TS, C#, Rust, **Ruby, PHP, Kotlin, Scala, Groovy, Swift, C++** |
  | AWS CDK | Python, TS — binds `handler="app.lambda_handler"` across files |
  | Google Cloud Functions | Python, JS, TS, Go, Java, C#, **Ruby, PHP, Kotlin, Scala, Groovy** |
  | Azure Functions | C#, Java, Python, JS, TS, **F#, PowerShell, Kotlin, Scala, Groovy** |
  | Firebase | JS, TS, Python |
  | Cloudflare Workers | JS, TS, **Rust** |
  | Deno | JS, TS |

  Verified on real repositories, all now APPS entries:
  `functions-framework-nodejs`, `firebase/functions-samples` (17 Python
  and 2 JS entries), both Azure quickstarts, `cloudflare/workers-rs`,
  `denoland/std`, `powertools-lambda-python` (1,282 entries),
  `aws-cdk-examples`.

- **`--fanout-cap`, `--no-graph`, `--report-unreferenced`**, an
  `unresolved_by_module` audit event, and five specific
  `UnresolvedReason` variants replacing the blanket
  `no-candidate-in-file`.

- **The span profiler is compiled into every build.** It was
  `#[cfg]`-compiled out of release, so the one build anyone runs could
  not answer "where is this dwelling?" — exactly the question a
  pathological input raises, and one a debug build cannot answer because
  it distorts the ratios. `--profile` now enables collection at runtime.
  Four quadratics were found with it within the hour.

### Fixed

> **Four superlinear resolver paths made large inputs unusable.**
> `erlang-otp` ran for **3 hours 40 minutes** without finishing;
> `cmake-kitware`, `dart-flutter` and `zig-zig` timed out. Any run that
> did complete produced a correct graph — no published number was wrong
> — but four repositories in the benchmark corpus could not be analysed
> at all, and the corpus scripts had no timeout, so a sweep containing
> one of them never returned.

- **`enclosing_callable_id` scanned every callable in the graph, per
  reference.** On Zig's compiler that is 572,840 references against
  344,808 callables. The reference loop was 449s of CPU while the
  resolution inside it was 1.8s. Indexed by `(file, start, end)`.
- **The `#include` closure had no memo**, so a C include diamond was
  re-walked exponentially — 25 includes at depth 8. Fixed with a *depth
  map*, not a visited set: `depth` counts down, so a plain set would
  refuse to re-expand a header first reached by a long path and lose the
  deeper definitions, order-dependently.
- **Include resolution scanned every file** per include per file;
  `HashMap` iteration is unordered, so even the exact-match
  short-circuit read half the map and a miss read all of it.
- **The FFI duplicate check scanned the whole edge list** per candidate
  per reference.

- **Multi-argument generics were dropped from every base-type rule.**
  `implements RequestHandler<String, String>` was truncated by a
  `trim_end_matches` that could not tell a generic's `>` from the
  container's delimiter. Not Lambda-specific: **MediatR** went from
  `entries NOT enumerated` to enumerating.
- **Kotlin, Scala and Groovy recorded no base types**, so every
  `base_types` rule for them was inert — including `android-worker`,
  `spring-batch` and `gradle-plugin`, which had never fired. F#, Scala
  and Groovy recorded no attributes.
- **JS/TS options objects were invisible to registrar capture**, which
  is how Azure's v4 model writes every handler.

### Changed

- **Corpus scripts are time-bounded.** `CGG_REPO_TIMEOUT` (60s/repo) and
  `CGG_TOTAL_BUDGET` (1800s/run) now bound `benchmark.sh`,
  `perf-compare.sh` and `framework-coverage.py` — whose per-repo cap was
  900s, which across a hundred repos is not a timeout. A repo that trips
  the cap is named and excluded, never silently averaged in.

- **`perf-compare.sh` now measures the whole corpus.** It measured nine
  hand-picked repos totalling **1.8 seconds** — 0.7% of the corpus's
  258s — and it is the same nine that produced the "+4–6.8% corpus-wide
  regression" this project retracted in 0.6.2. It contained none of the
  repos where this release's quadratics lived, so it would have reported
  *flat* for a fix that took `erlang-otp` from 3h40m to 24.5s.

- **A fifth optimisation was reverted.** An inverted
  `(language, path fragment)` index took `hcl-terraform-aws` to 16.6s;
  the full-corpus sweep caught it losing **9,331 nodes and edges across
  34 repositories**. The match is `path.contains(fragment)`, which
  permits a fragment to begin mid-segment, and no segment-aligned index
  reproduces that. `hcl` is 49s instead of 17s as a direct result.

### Performance

Machine load at measurement: see below. Comparison is **not**
like-for-like in one direction — this release enables cloud rules for
nine more languages that the baseline did not have, so some of the added
edges are new default work.

`scripts/perf-compare.sh` against `v0.6.7`, 9-repo smoke set, `--jobs 1`:

| repo | 0.6.7 | 0.7.0 | delta |
| --- | --- | --- | --- |
| rust-ripgrep | 193 ms | 185 ms | -4.1% |
| python-flask | 84 ms | 89 ms | +6.0% (noise) |
| js-express | 66 ms | 72 ms | +9.1% (noise) |
| go-fzf | 166 ms | 158 ms | -4.8% |
| c-jq | 99 ms | 94 ms | -5.1% (noise) |
| cpp-spdlog | 266 ms | 253 ms | -4.9% |
| csharp-serilog | 94 ms | 98 ms | +4.3% (noise) |
| swift-alamofire | 193 ms | 194 ms | +0.5% |
| cpp-nlohmann-json | 628 ms | 611 ms | -2.7% |
| **TOTAL** | **1789 ms** | **1754 ms** | **-2.0%** |

The script's own noise floor on that total is ~1–1.5%, so **-2.0% is
flat**, not an improvement. Every per-repo move flagged `(noise)` has a
baseline under 150 ms.

**The corpus is the real number, and it is not comparable as a total**,
because 0.6.7 could not finish four of its repositories:

| repo | 0.6.7 | 0.7.0 |
| --- | --- | --- |
| erlang-otp | 3h 40m, never finished | **24.5s** |
| cmake-kitware | timed out | **4.4s** |
| dart-flutter | timed out | **15.3s** |
| zig-zig | timed out | **48.2s** |
| hcl-terraform-aws | 62s | 49.2s |

Whole corpus, 113 repositories, 185,222 files, 1,745,670 callables,
7.7 GB, `--jobs 8`, one pass each: **258s**, with **89 repos under one
second**, 6 between 10s and 60s, and **none over two minutes**.

Graph size against a clean `v0.6.7` build, all 113 repositories:
**nodes 1,000,768 → 1,745,670 (+74.4%)**, **edges 1,904,932 → 2,382,130
(+25.1%)**, with **zero repositories losing a single node or edge**.
Most of that gain is the four repositories that previously produced no
graph at all; excluding them, 49 repositories gain from the new rules
and the capture fixes, led by `app-rails-mastodon` (+897 nodes),
`js-express` (+552) and `app-saleor-celery` (+427 edges).

Test suite: **690 tests in 5.1s**. Gates (test + clippy + fmt +
docs-check) total **6.7s**.

### Compatibility

The default graph remains a superset of 0.6.7's: no repository in the
corpus lost a node or an edge. Two behaviour changes are worth naming:
scoping the registrar-verb gate per language moves JS/TS dead-code
findings (-69 on Ghost, +6 on cal.com), and inline handlers that carry
no route string now register, which adds synthesized handler nodes
(+1.4% on Ghost).

### Added / Fixed / Changed — cloud entry points (filed late)

These three subsections describe work that shipped **in 0.7.0** but
was left under `## [Unreleased]` when that release was cut, so it sat
unattributed until the 0.8.0 bump found it. Moved here rather than
rolled into 0.8.0, which would have claimed already-released features
as new. The summary bullet and language table above cover the same
work; these add the per-platform detail.

### Added — cloud entry points

- **Google Cloud Functions, Azure Functions, Firebase, Cloudflare
  Workers and Deno** — 18 enumerating rules across five platforms.
  Google Cloud Functions had **no rule in any language**; Azure,
  Cloudflare and Deno detected their framework and enumerated nothing
  from it.

  | Platform | Runtimes | Mechanism |
  | --- | --- | --- |
  | Google Cloud Functions | Python, JS, TS, Go, Java, C# | Functions Framework decorators, `functions.http('name', h)`, and the `HttpFunction`/`IHttpFunction` contracts |
  | Azure Functions | C#, Java, Python, JS, TS | `[Function]`/`[FunctionName]`/`@FunctionName`, the v2 Python decorators, v4's `app.http('name', { handler })` |
  | Firebase Functions | JS, TS, Python | v2 trigger registrars, `@https_fn.on_request` |
  | Cloudflare Workers | JS, TS | module-worker `fetch`/`scheduled`/`queue`/`email`, plus legacy `addEventListener('fetch', …)` |
  | Deno | JS, TS | `Deno.serve` handlers, default-exported `fetch` |

  Verified on real repositories, each now an APPS entry:
  `functions-framework-nodejs` (3 entries), `firebase/functions-samples`
  (17 Python + 2 JS), both Azure quickstarts (2 each),
  `cloudflare/workers-rs` (3), `denoland/std` (1).

### Fixed — cloud entry points

- **A registration needed a route string, and three platforms had
  none.** `is_registration_shape` required a leading string literal
  before it would name an inline handler, so `Deno.serve((req) => …)`,
  Firebase's `onRequest((req, res) => …)` and Express middleware
  `app.use(fn)` enumerated nothing.

  The string was never what made that gate safe — the caller's
  *registrar-verb* gate is, and `describe`, `it`, `map`, `then` and
  `setTimeout` are registrar verbs in no rule. Measured before removing
  it: **+1.4% nodes on Ghost, +0.1% on cal.com**, and wall clock
  unchanged to slightly faster.

- **Inline closures inside an options object were invisible.** Azure
  Functions' v4 model writes every handler as
  `app.http("name", { handler: async (req, ctx) => … })`, and only
  argument position was scanned — the whole runtime enumerated nothing.
  `javascript.rs` also carried its own copy of the closure scan rather
  than calling the shared helper, so fixing the helper alone was not
  enough.

- **Cloudflare's detection missed `@cloudflare/workers-types`**, the
  import a TypeScript Worker actually uses, so the commonest Worker in
  existence was not detected at all.

### Changed — cloud entry points

- **Firebase's deprecated v1 vocabulary is deliberately not
  registered.** `onCreate`/`onUpdate`/`onDelete`/`onWrite`/`onRun`
  collide with ORM lifecycle hooks and event emitters across the whole
  language, and verb gating happens at extraction time — carrying them
  cost a measured **5.3% on Ghost and 1.9% on Immich** for a deprecated
  API. Bisected by stripping rule groups one at a time; Azure's verbs,
  by contrast, cost -0.2%. A named v1 handler still binds by value
  reference; only its entry label is lost.

  Net effect of the whole change set, nine paired runs at `--jobs 1`
  against 0.6.7: **-3.1% median, -2.0% min** on Ghost.

## [0.6.7] - 2026-08-14

**CI smoke test. No functional change** — the graph 0.6.7 produces is
byte-identical to 0.6.6's.

0.6.6's `publish` job failed after all fourteen build jobs passed: the
root npm package's `prepublishOnly` re-runs `napi prepublish`, and
`napi` is not on PATH in that step, so `npm publish` exited 127. Five
platform packages shipped at 0.6.6 while the root stayed at 0.6.5 — the
split-brain the post-publish verification check exists to catch, and it
did catch it. The root package was then published by hand and the
workflow fixed to pass `--ignore-scripts`.

That fix cannot be exercised except by tagging, so this release exists
to tag.

**Result: the fix works, and the smoke test earned its keep by finding a
second bug.** `npm publish --ignore-scripts` succeeded
(`+ cgg-callgraphgenerator@0.6.7`) and all three channels shipped — PyPI
five wheels and an sdist, npm root plus five platform packages, three
GitHub release binaries, none of it by hand.

The `publish` job still went red, on the verification check itself: it
read `npm view` **one second** after the publish and got 0.6.6, because
`dist-tags` propagation through the registry CDN takes a few seconds.
A false alarm on the one check whose value is being trustworthy — the
next real split-brain would be waved through as "just the propagation
thing". It now polls for up to five minutes instead of reading once.

## [0.6.6] - 2026-08-14

### Added

- **The three enhancements from the same field report.**

  **Duck-typed fan-out is narrowed by what a candidate can accept.** A
  call passing `data=`/`context=` fanned out to four same-named
  `evaluate` methods, three of which accept neither keyword and require
  four others. Keyword names are now captured at the call site and
  checked against each candidate's `signature_hint` — which the
  extractors already recorded, so no new extraction. Measured on the
  reported shape: **4 candidates → 1**.

  Deliberately one-sided. A candidate is eliminated only when a keyword
  is *provably* not one of its parameters and it has no `**kwargs`; an
  unparseable signature accepts anything, and if narrowing would empty
  the set the original fan-out stands. Narrowing must not become a way
  to lose real edges.

  **`--report-unreferenced`** lists callables nothing points at, in
  place of the graph. Not `--dead-code`: it asks a strictly weaker
  question — "does anything point at this?" — and the weakness is the
  feature. Reachability cascades, so one unrooted framework handler
  drags its whole subtree into the report; a reference check cannot,
  because it never looks past one edge. Entries cgg already treats as
  roots are bucketed separately rather than hidden. The case that
  prompted it: two classes documented as the serialization contract
  between two pipeline stages, imported by nothing, found by grep.

  **Unresolved calls are grouped by external module**, largest first,
  in the audit (`unresolved_by_module`) with a one-line stderr summary.
  On one package in the report, 74 unresolved calls mapped almost
  exactly onto a dependency the reader had no access to, and the tally
  quantified the evidence gap — after they grouped it by hand. On
  Netflix's dispatch it reports 27,974 unresolved across 353 modules,
  led by sqlalchemy (3,726) and alembic (1,334).

  **Cost.** Paired medians of five runs at `--jobs 1` against 0.6.5:
  photoprism -0.6%, dispatch +0.7%, ghost +1.8%, netbox +2.0%, flaskbb
  +3.3%. Two rounds of profiling took the grouping from +4.7% to +1.8%
  on the worst case — a quarter-million unresolved calls were each
  scanning their file's whole import list, then each allocating a key —
  by indexing imports once per file and borrowing the keys.

- **Twelve resolver and reporting fixes from a field report** — a
  call-graph audit of a ~200-file Python service (AWS Lambda +
  Powertools + Pydantic). Every one was reproduced against 0.6.5 before
  being fixed, and two reported issues turned out not to need work:
  `--dead-code-report` with `--dead-code-format json` already wrote JSON
  (the repro re-read a stale file), and the Powertools dead-code cascade
  was closed by this release's Lambda rules.

  **Wrong edges** — worse than missing ones, because they read as facts:

  - `super().m()` resolved to the *calling class's own* `m` when the base
    was outside the analyzed tree. Combined with the real forward edge
    this formed a phantom cycle, so a reader tracing control flow
    concluded infinite recursion. `super()` now excludes the calling
    class, and reports `super-base-out-of-graph` when nothing remains.
  - A bare `helper(2)` resolved to a same-file `Holder.helper` **at
    `high`**, outranking the correct `from lib import helper` target at
    `medium`. A bare identifier cannot reach a method in Python, Rust,
    Go, JS/TS or PHP — Ruby, Java and C# are excluded, where it can — and
    an unambiguous import binding is now `high`, because it is not a
    guess.

  **Silently dropped calls**:

  - Duck-typed fan-out above 5 candidates emitted no edges *and no
    record*: indistinguishable from "there is no call here". One method
    with 24 call sites by grep showed 2 inbound edges with no signal that
    22 were dropped. Now recorded as `fanout-cap-exceeded` with the
    candidate count, and the cap is `--fanout-cap`.

  **Resolution that never existed**:

  - **Class instantiation now links to the constructor.** 107
    constructors in the audited service had zero inbound edges out of
    1206 — "who constructs X?" was unanswerable for every Python class.
  - **Inherited methods resolve through the base chain.** `w.apply()`
    produced no edge when `apply` came from a base while `w.extra()` on
    the same receiver resolved, because nothing walked the MRO.
  - **Calling an instance resolves to `__call__`** (`__invoke`, `call`).
    In the audited service this was the single most load-bearing edge in
    the system — the boundary where application code hands control to a
    model — and it was invisible.

  Measured on the benchmark corpus: **+12% edges on netbox, +15% on
  flaskbb**, for no wall-clock cost (medians of five paired runs at
  `--jobs 1` against 0.6.5: dispatch -0.7%, photoprism +0.0%, flaskbb
  +1.6%, netbox +2.0%).

  **Reasons that were factually wrong.** `no-candidate-in-file` was
  reported for names cgg had parsed and indexed — in one case with nine
  candidates — which reads as "this name does not exist". Five specific
  reasons replace it: `fanout-cap-exceeded`, `candidates-in-other-files`
  (with a count), `not-in-scope-for-bare-call`,
  `class-without-explicit-init` and `super-base-out-of-graph`. Where two
  passes record the same site, the specific reason wins.

  **Reporting**:

  - `metrics` in `-t json` was **all zeros** while the graph was fully
    populated. `confidence_histogram` and `unresolved_calls` are exactly
    what a programmatic consumer reads to gauge trust, and zeros suggest
    a clean, fully-resolved graph.
  - `--dead-code-format json` with nowhere to write **exited 0** after
    discarding the report — a silent-failure trap for scripted use. It
    now fails, and `--no-graph` gives the report stdout.
  - `--why-live` rendered definition-side liveness and a real call path
    with the same `LIVE` label. A function only ever *named* in a
    module-level registry now reads `LIVE (root itself — no call path)`.
  - **Pydantic validators are roots.** `@model_validator` /
    `@field_validator` methods are invoked by Pydantic, so a validator
    that provably runs on every construction was reported as dead — and
    dead code cascades, taking everything it calls with it.
  - **`Protocol` / `ABC` stubs are no longer counted as call targets.**
    A body-less declaration was returned as a third implementation
    alongside two real ones, inflating any count of write paths.

- **AWS Lambda entry points, across all six runtimes.** Lambda was the
  largest hole in framework coverage and the one that mattered most:
  nothing in a handler's own file calls it, so before this every Lambda
  codebase reported its entire handler module as dead. Six rules existed
  and five of them enumerated nothing — they only disclosed the gap.

  | runtime | mechanism | shape |
  | --- | --- | --- |
  | Go | `lambda.Start` and its four variants | B |
  | Java | `handleRequest` on `RequestHandler`/`RequestStreamHandler` | D |
  | Python | `lambda_handler` convention; Powertools routes and `process_partial_response` | A + B |
  | JS / TS | `handler`/`lambdaHandler`, middy, Powertools decorators | A + B |
  | C# | `[LambdaFunction]`, `FunctionHandler` | A |
  | Rust | `service_fn` (already worked) | B |

  Verified against real repositories rather than fixtures alone:
  `powertools-lambda-python` yields 1,282 Powertools entries and 338
  `lambda_handler` entries; `aws-cdk-examples` exercises the TypeScript,
  C#, Java and Go rules at once. All three are now APPS entries.

- **CDK stacks are read as source**, which is the part no convention can
  replace. `_lambda.Function(self, "Api", handler="app.lambda_handler")`
  binds to `lambda_handler` in `app.py` — across files, and whether or
  not the handler's own module imports anything AWS-related. That case
  previously produced no entry by any route.

  This needed two pieces. `decode_string_target` learned the
  `module.function` form every AWS runtime uses (narrowly: the directory
  prefix is stripped only when what remains still carries a dot, so
  `"application/json"` cannot become a claim on a callable named `json`,
  and a filename extension is rejected outright). And the name index
  gained a **file-stem** lookup, because `orders.processOrder` names a
  module, not a type — Python happens to qualify callables that way, but
  JavaScript, TypeScript and Go do not qualify by file at all.

- **`scripts/security-check.sh`** — a pre-publish gate that runs before
  `release.sh`. Eight checks: trufflehog over the working tree *and* git
  history, a direct byte-search for this machine's real tokens in both,
  no credential-shaped files in the repo, `.env` gitignored,
  `cargo-deny` + `npm audit`, no workflow step that could print a secret,
  what `cargo package` and `npm pack` would actually ship, and the
  permissions on local token files.

  Each check was verified to fire by planting the thing it looks for.
  That caught a flaw in the first version: **`--results=verified,unknown`
  finds nothing.** trufflehog only marks a finding `verified` when it can
  authenticate against the live API, so a real credential that has since
  been rotated reports as `unverified` — and three randomly generated
  AWS / GitHub / npm credentials planted in the tree went completely
  undetected. Fixed to `verified,unknown,unverified`, then re-verified.

  The `Lob` detector is excluded because it matches `test_<alnum>`, which
  is every pytest function name in `crates/cgg-py/tests`, and Lob's test
  endpoint accepts any such string — so it reports twelve function names
  as *verified secrets*.

### Changed

- **The registrar-verb gate is now scoped to the file's language.** It
  was the union of every rule in the table, so adding Go's `Start` made
  every Ruby, PHP and Python file pay an argument scan for its own
  `start` calls — a measured +5.6% on `homebox-chi` and +3.6% on
  `photoprism` from the Lambda rules alone. A verb can only ever match a
  rule of its own language, so narrowing loses nothing at match time.

  Paired A/B against 0.6.5 at `--jobs 1`, medians of five warmed runs:
  `homebox-chi` **-3.9%**, `photoprism` **-2.5%**, `netbox` **-1.7%**,
  `ghost` **-1.1%**, `calcom` +0.2% — so the feature lands net faster
  than 0.6.5 rather than merely paying for itself.

  **This changes output on JavaScript and TypeScript trees**, and the
  effect is disclosed rather than buried: string references captured
  under a *foreign* language's verb no longer suppress dead-code
  findings, and inline closures at those call sites are no longer minted
  as `handler_at_N` nodes. Net dead-code findings move by -69 on `ghost`
  and +6 on `calcom`. Go and Python output is byte-identical.

- `release.sh` now gates on the formatters it was missing:
  **`ruff format --check`** (it ran `ruff check` only, and nine files had
  drifted out of format while reporting clean), **markdownlint over all
  22 tracked docs** rather than just README and CHANGELOG, `node --check`
  on the hand-written JavaScript, and a TOML parse of every manifest.
  Extending ruff to `crates/cgg-py/tests/` surfaced 13 real lint errors,
  now fixed — including two `subprocess.run` calls without an explicit
  `check`, both of which genuinely expect a nonzero exit.

  `CLAUDE.md` disables MD013 in-file, with the reason: it is agent-facing
  prose written as long unwrapped paragraphs on purpose. Every other rule
  still applies to it.

### Fixed

- **Multi-argument generics were dropped from every base-type rule.**
  `implements RequestHandler<String, String>` was truncated to
  `RequestHandler<String, String` by a `trim_end_matches` that could not
  tell a generic's `>` from the container's own delimiter, and
  `is_type_name` then rejected it for containing a space. Any rule keyed
  on a multi-argument generic interface silently never fired.

  Not a Lambda-specific bug, and it is how it was found: Java is the one
  runtime where the entry point is a declared contract, so its rule
  should have been the easiest of the six and produced nothing. Measured
  against 0.6.5 on a `IRequestHandler<GetUser, UserDto>` fixture,
  **MediatR** goes from `entries NOT enumerated` to `1 entry`.

- **JS/TS options objects were invisible to registrar capture.**
  `collect_value_refs` descended into `pair` but never into the `object`
  holding the pairs, so every options-bag registration was skipped —
  which is how CDK, and much of the JS ecosystem, passes a handler.

- **Docs claimed a distribution state that three releases had overtaken.**
  All four registries have been on 0.6.5 since the tag, but the prose had
  not caught up, and in two places it steered users away from a working
  install:

  - `README.md` announced "**It is not on npm yet** — `cgg-callgraphgenerator`
    404s on the registry as of 0.6.3" under a heading reading *Node — built,
    not yet published*, and told readers to build from a clone. The package
    has been on npm since v0.6.4. Replaced with the `npm install` line, a
    runnable snippet, and the `optionalDependencies` layout — verified in a
    container: `added 2 packages`, the root plus only `linux-x64-gnu`, and
    the snippet renders a graph.
  - `crates/cgg-py/README.md` and `INSTALL.md` both said the only prebuilt
    wheel was `manylinux_2_17_x86_64` and that macOS, Windows and aarch64
    Linux fall back to a multi-minute source build. Five wheels have
    shipped since 0.6.4. Corrected to the real matrix, with musl Linux and
    Windows-on-arm64 named as what actually reaches the sdist — verified by
    a clean `pip install`, which downloads the 10.1 MB wheel and builds
    nothing.

  `INSTALL.md` also pinned its download URL and `git clone --branch` to
  v0.6.4, and `PUBLISHING.md` still described crates.io as "live at 0.6.3",
  PyPI as one-wheel-per-release, and every GitHub release as `assets=0`.

  None of this is checked by `docs-check.py`: its eleven checks cover
  counts, flags and CHANGELOG structure, but nothing compares a prose claim
  about a registry against that registry.

- **The npm publish step could go green without publishing.**
  `napi prepublish` ships only the per-platform packages; the root
  package — the one users install — needs its own `npm publish`, which
  the workflow never ran. On v0.6.5 that produced five platform packages
  at 0.6.5, a root package still at 0.6.4, and a green job. Caught by
  installing from the registry in a container rather than trusting the
  job status. The workflow now publishes the root and then asserts that
  `npm view` reports the version it just built, failing loudly if not.

  `prepublish` also tries to attach the `.node` files to a GitHub release
  that the workflow already created, which 400s. Those errors are logged
  and swallowed, so a green job proves nothing on its own — hence the
  explicit check.

### Removed

- **`test_results/`** — 63 files, last touched three months before this
  release, regenerated by nothing and linked from no document. It was an
  archive of the original task-by-task build-out (`task01` … `task12`),
  and it had gone from stale to wrong: `task06-stackgraphs-crossfile`
  documents a working "stack-graphs integration", while
  `stack_graphs_resolver.rs` has been a 46-line no-op stub since the
  tree-sitter 0.26 upgrade and CLAUDE.md tells agents not to assume it
  resolves anything. It also cited cgg 0.1.0 and tree-sitter 0.23/0.24.

  cgg's primary reader is a coding agent scanning the repo, so a
  contradicted claim in a plausible-looking directory is worse than no
  directory. It shipped in no artifact — zero files in any crate package
  or the sdist — so nothing users install changes. `git show
  v0.6.5:test_results/...` still has it.

## [0.6.5] - 2026-08-12

> ## ⚠ Node IDs and node order change in this release
>
> **cgg produced a different graph on different machines for the same
> commit, and 0.6.5 fixes that.** The walker returned files in filesystem
> enumeration order, which is not stable across machines, and node ids are
> positional — so `C0`, `C1`, … were assigned differently depending on
> whose disk the files came off.
>
> **If you have committed cgg output, expect a one-time diff** when you
> regenerate it on 0.6.5: node ids are renumbered and nodes are declared
> in a new (sorted) order. **Edges, callables and every semantic property
> are unchanged** — the same graph, written down in a stable order.
>
> After this release, the same commit gives the same bytes on any machine.
> That is what "deterministic" and "diffable in a PR" were supposed to
> mean, and until now they only held for one machine at a time.

### Fixed

- **The graph depended on filesystem enumeration order.** `cgg-walk` used
  `WalkBuilder::build()` with no sort, so it yielded readdir order — which
  differs between machines for byte-identical trees. Node ids are
  positional, so the same commit produced different `C0`/`C1`/… ids and a
  different declaration order on each machine, making the mermaid output
  non-diffable across a team and undercutting both "deterministic" and
  "diffable in a PR".

  Found by installing 0.6.4 through all five distribution channels in five
  containers and diffing the output of one fixture: **three distinct
  graphs**. The enumeration orders were genuinely different
  (`lib.rs app.py mod.go app.js` / `app.js mod.go app.py lib.rs` /
  `lib.rs mod.go app.py app.js`) and the graphs tracked them exactly.

  The `--jobs` determinism test could not catch this: it varies thread
  count against one directory on one host, where readdir order is a
  constant. Fixed with `sort_by_file_path`, covered by a new test that
  asserts sorted order directly, and verified by re-running the same
  binary in all three containers — one identical graph.

  **This changes node ids and node order for any tree the filesystem did
  not already enumerate in sorted order.** Edges and semantics are
  unaffected.

- The release tarballs shipped `libcgg.d` (a make-style dep-info file) and
  `libcgg.rlib` (the Rust lib target's archive, unusable from C), because
  the packaging step globbed `libcgg.*`. Now copies explicit extensions.

### Added

- `INSTALL.md` — the minimum packages each distribution channel actually
  needs, established by installing into bare `ubuntu:24.04` containers and
  adding only what each channel refused to work without. Notable findings:
  Ubuntu's Rust (1.75) cannot build cgg (needs 1.85), a C compiler is
  required even though cgg is a Rust program, and `python3-venv` is
  mandatory on 24.04 because the system Python is PEP 668 managed.

## [0.6.4] - 2026-08-12

Documentation correctness pass. No behaviour change; the code fixes below
are to comments that ship inside published artifacts.

### Fixed

- **PyPI 0.6.2 and 0.6.3 shipped without an sdist**, so `pip install` on
  macOS, Windows and aarch64 Linux failed outright with "no matching
  distribution" — there was no source fallback to build from.
  `scripts/publish-python.sh` only ever built the wheel. It now builds,
  `twine check`s and uploads an sdist alongside every wheel, and the
  missing 0.6.3 sdist was uploaded (verified by forcing a source install
  from PyPI with `--no-binary :all:`).

- **`crates/cgg-node` doc comments were wrong, and they ship to npm.**
  `index.d.ts` is generated from them, so the types users read in their
  editor claimed `toJson()` was "byte-identical to `cgg -t json`" (it
  embeds per-run `parse_ms`/`wall_ms`; mermaid, dot and graphml *are*
  byte-identical) and that the analysis runs on "libuv's thread pool"
  (it is `spawn_blocking` on tokio's, via napi's `tokio_rt`). Both
  corrected at the source and the stubs regenerated.

- **The C example in `crates/cgg-ffi/README.md` did not compile** —
  missing `<stdio.h>`, so `NULL`, `stderr`, `fputs` and `puts` were all
  undeclared. It now builds clean under `-Wall -Wextra`.

- **`CHANGELOG.md` had lost the whole `[0.6.2]` entry** while 0.6.2 was
  live on two registries: an edit adding 0.6.3 replaced the header
  instead of inserting before it, so 0.6.2's content sat under the
  0.6.3 heading. Restored, and `docs-check` check 10 now fails on a
  skipped patch version.

### Documentation

Every factual claim in every markdown file was re-verified against a
command rather than accepted. The corrections that mattered most:

- **A pipeline stage that does not exist.** README documented
  "Stack-graphs resolution" as step 3 of the resolution pipeline;
  descriptor linking was missing entirely.
- **Verification commands that silently prove the wrong thing.** The
  `push` and `docs-sync` skills told an agent to check plugin counts
  with `rg -c 'plugin\.register'` (returns nothing — the calls are
  `reg.register(`, so it "proves" zero plugins), to find
  `trait_impl_target` in `main.rs` (it is in `lib.rs`, so it "proves"
  dynamic dispatch was removed), and used `rg -E` as extended-regex
  (it is `--encoding`, and errors). A verification procedure whose
  commands lie is worse than none.
- **Self-contradictions in `cgg-frameworks`**: bucket A pointed at
  `root_attributes`, which is not a `FrameworkRule` field; "`detect` is
  the gate" was disproven in both directions by live test; "route paths
  are not captured" (they are — the gap is the HTTP verb); "there is no
  `base = …` matcher" while the same doc documented `base_types`.
- **Counts and measurements**: 178 → **211** dependency packages; six →
  **seven** C ABI functions; seven → **eight** trust-boundary kinds
  (`public` was missing); 40 → **44** grammars; `--jobs 32` is 1.4× on
  pandoc, not "roughly twice as fast"; NetBox is ~3.0 s, not 6.8 s; and
  the Python concurrency and speedup figures were re-measured.
- **Unprovable claims deleted**, notably "the highest-confidence band is
  roughly 20-45% precise", which has no provenance anywhere in the repo
  and cannot be established without manually reviewing every finding.

`docs-check` gains check 10 (CHANGELOG integrity) and its docstring's
stale "Seven checks" is now eleven.

## [0.6.3] - 2026-08-12

> Published to crates.io and PyPI. **Not tagged**, and not on npm — the
> npm packages publish from a `v0.6.3` tag, which has not been pushed.

### Added

- **Node.js bindings**, `crates/cgg-node`. The package builds on all five
  platforms in CI but is **not published to npm yet** — `npm install
  cgg-callgraphgenerator` does not work until a `v*` tag runs the publish
  job. Build it locally with `napi build --platform --release`.

  ```js
  const cgg = require("cgg-callgraphgenerator");
  const g = await cgg.analyze("./src");
  console.log(g.toMermaid());
  ```

  `crates/cgg-node` is an N-API module over `cgg::analyze`, a translation
  layer with no analysis logic — the same contract `cgg-py` and `cgg-ffi`
  hold. `analyze` is async and runs on libuv's pool so a server does not
  stall its event loop; `analyzeSync` is there for scripts. TypeScript
  definitions are generated from the Rust, so they cannot drift.

  Shapes mirror the Python module field for field — `Edge` is
  `src`/`dst`/`siteLine`/`siteByte`/`confidence`/`via` — because two
  bindings over one pipeline should not describe the same graph with
  different words. Same single rename from the CLI: `entryNodes: true`.

  15 tests, including byte-identical parity with the binary across all
  four formats and seven option combinations, with a guard that fails if
  no option changed the graph — otherwise parity could pass while the
  module ignored every keyword it was given.

  **Native, not a wrapper over the C ABI.** npm needs a per-platform
  artifact either way, so the C ABI would buy nothing here while costing
  an FFI dependency and a slower boundary.

  **Packaged the way npm does native modules**: one package per platform,
  listed as `optionalDependencies`, so npm installs only the one matching
  the host. That needs no install script, which matters more than it
  looks — `npm ci --ignore-scripts` is common in CI and in
  security-conscious orgs, and a source-build `postinstall` silently
  produces a broken install under it. A source package was considered and
  rejected for that reason: it also needs a Rust toolchain, ~53 s of
  compilation, and leaves 779 MB of build artifacts. npm has no `sdist`
  equivalent to fall back on the way PyPI does.

  Naming: `cgg` is taken on npm (an unrelated ChampionGG API wrapper), so
  the package matches PyPI rather than inventing a third spelling.

- `.github/workflows/release.yml` gains a five-target Node matrix, and the
  publish job now pushes to npm as well as PyPI.

## [0.6.2] - 2026-08-11

> Published to crates.io and PyPI. Not tagged.

### Fixed

- **The PyPI page told people to `pip install cgg` — the wrong project.**
  0.6.1's wheel embedded a stale README: it was edited while the maturin
  build was already running, so maturin had read the previous text. The
  repository was correct the whole time; only the published artifact was
  wrong. PyPI metadata cannot be edited after upload, which is why this
  costs a version rather than a re-upload.

  `scripts/publish-python.sh` now compares the wheel's embedded
  description against `crates/cgg-py/README.md` and refuses to upload on
  a mismatch — catching both that race and a plainly forgotten rebuild.
  Verified to fire on the 0.6.1 wheel.

### Performance — the "0.6.0 regression" was one atypical repository

**There is no corpus-wide regression.** Paired A/B over 29 repositories,
both binaries run back to back within each trial:

| | |
| --- | --- |
| median per-repo delta | **+0.0%** |
| total wall across all 29 | +2.7% |
| within ±5% | 18 of 29 |
| **faster** | **10 of 29** |
| worse than +10% | 2 |

Only `c-jq` regresses in every paired trial. Its magnitude is unstable
between sessions (+23% to +45%), and `cpp-nlohmann-json`, which looked
like a second case at +9.5% in one run, came back +0.0% in another — it
was noise.

**Where the earlier "+4-6.8%" came from.** `scripts/perf-compare.sh` uses
a fixed 9-repo set that contains `c-jq`, so one anomalous repository
carried a ninth of the weight of the headline number. Two earlier entries
in this file reported that as a real, corpus-wide regression. It was not.

**It is not the C grammar.** No tree-sitter crate changed between v0.5.0
and now — 44 of them, all identical versions; the 0.26 upgrade predates
0.5.0 and is inside both binaries. And `c-redis` is 13 MB of C across 950
files and is unaffected (−1.6%).

**What makes `c-jq` different is its shape, not its language:**

| repo | analyzed files | biggest file | top 8 files |
| --- | --- | --- | --- |
| c-jq | 69 | 22% of bytes | 63% |
| c-redis | 950 | 5.1% | 20.7% |
| cpp-spdlog | 157 | 14.2% | 48.3% |

69 work items across 8 workers, one of them a fifth of the total work, so
wall time is the critical path of a single file. That is long-tail load
imbalance, and it amplifies any change in how work is scheduled. The
0.6.x per-call pool does schedule slightly differently — `install` runs
the driver on a pool worker where 0.5.0 drove from the main thread — but
on any tree without that skew the difference does not survive the noise.

**Consequence: this is not worth optimising the pipeline for.** The thing
to fix, if anything, is the load imbalance itself — splitting or ordering
large files so one item cannot dominate a phase — which would help every
skewed repository rather than reverting a change that exists to make
`--jobs` work on the second call.

Recorded because it was diagnosed wrongly twice: first blamed on the
`ExtractCtx` threading, then correctly narrowed to the pool but wrongly
reported as corpus-wide. Both earlier claims came from measuring one
repository, or a repo set weighted towards it.

## [0.6.1] - 2026-08-11

**First release published to crates.io.** `cargo install cgg` works, and
`cgg` is usable as a library dependency. 0.6.0 shipped only as a git tag.

### Packaging

- **Published to PyPI as `cgg-callgraphgenerator`** — `pip install
  cgg-callgraphgenerator`, then `import cgg`. PyPI's `cgg` belongs to an
  unrelated GGUF tool with 49 releases, so the short name was never
  available; the long form spells out what CGG stands for. That package
  also ships a top-level `cgg` module, so **the two must not share an
  environment** — both write to `site-packages/cgg/` and pip will not stop
  you. Documented in both READMEs.

  The wheel is `manylinux_2_17` + `abi3-cp39`: built in maturin's CentOS 7
  container, because PyPI rejects plain `linux_x86_64` wheels and a wheel
  built on a modern box links a glibc newer than most users have. One
  wheel covers every CPython from 3.9 up. 10.1 MB.
  `scripts/publish-python.sh` does the build, the clean-venv test and the
  upload.

- All six library/binary crates now carry the metadata a registry listing
  needs — `repository`, `homepage`, `keywords`, `categories`,
  `rust-version` — inherited from the workspace so the listing cannot
  drift from it, plus a per-crate `README.md`. The root README lives
  outside every package directory, so without one each crates.io page
  would have rendered blank.
- The five internal library crates say so on their own front page: they
  are published only so `cgg` can depend on them by version, and their
  APIs change freely between minors to serve that one consumer.
- `cgg-py` and `cgg-ffi` stay `publish = false`. The artifact anyone
  wants from those is a wheel and a shared library, not a crate.

### Added

- **`crates/cgg-ffi` — a C ABI.** One shared library (`libcgg.so`) or
  static archive (`libcgg.a`) serves C, .NET, Java, Go, Ruby and anything
  else with an FFI, so a binding is source rather than another native
  artifact per language per platform.

  Seven functions. Options cross as a JSON document and results as strings,
  which is the load-bearing decision: adding a cgg flag adds a JSON key,
  not an entry point, so **the ABI does not change when cgg gains a
  feature** and no wrapper needs rebuilding. It is affordable because
  rendering is nearly free next to analysis — 6.5 ms for `to_json()` and
  1.3 ms for `to_mermaid()` against 137.7 ms of analysis on cgg's own
  tree. `cgg_analyze` returns an opaque handle rather than a rendered
  string, so mermaid *and* JSON *and* the metrics cost one analysis.

  Output is byte-identical to the CLI across all four formats, asserted by
  test. Statically linked, a C program depends on nothing but libc and
  libgcc — the CLI's self-contained promise survives the boundary.

  Unknown option keys are an error rather than ignored: C callers
  hand-write the JSON, so a silently-dropped `"hopz"` is the failure this
  boundary is most exposed to.

- **The Rust library needs only one dependency now.** `cgg` re-exports
  `OutputFormat`, `Result`/`Error` and the graph types, so a consumer no
  longer has to name `cgg-format` and `anyhow` in its own manifest just to
  call the API — which also stopped their versions from drifting from the
  ones cgg was built against.

- `RunOptions` derives `Serialize`/`Deserialize`, with `#[serde(default,
  deny_unknown_fields)]`, which is what the JSON options boundary is built
  on.

### Fixed

- **`cgg::analyze` no longer leaks memory per call.** 0.6.0 leaked ~161
  bytes every time it was called. `cgg_resolve::type_hints` had a
  `leak_str` helper that `Box::leak`ed a copy of every parameter name and
  type, with a comment calling that "acceptable because we're in a
  short-lived analysis pass" — true while the pipeline was private to a
  binary that analyzed once and exited, and false the moment 0.6.0 made it
  a library, a Python module and a C ABI callable in a loop. A host
  process analyzing on a loop grew without bound.

  The leak existed only to dodge a borrow conflict: the strings are slices
  of `def.signature_hint`, and `facts` is mutably borrowed later in the
  same function. They now go into an owned `Vec` that the function drops.
  **The allocation count is unchanged** — the leaked version called
  `to_string()` too — so this costs nothing; the strings are simply freed.

  Verified under valgrind: 0 bytes definitely lost on `cgg-walk`,
  `cgg-format`, a single 467-line file and all of `./crates`, where 0.6.0
  lost 161 bytes in 28 blocks. Graph output is byte-identical on
  `./crates`, `c-jq`, `go-fzf` and `python-flask`, and still deterministic
  across `--jobs` 1–32.

  Diagnosis note, because it is the reason 0.6.0 shipped with this:
  **`mimalloc` hides leaks from valgrind entirely.** With the global
  allocator in place valgrind reported no leak summary at all; the 161
  bytes only appeared once it was removed. The CLI was never affected — it
  analyzes once and exits.

- `docs-check.py` check 9: `Box::leak`, `.leak()` and `mem::forget` in the
  pipeline crates must be listed in `ALLOWED_LEAKS` with a reason. A leak
  justified by "the process is about to exit" has to be re-checked when
  that stops being true, and nothing was re-checking. The one remaining
  entry is `profile.rs`, which is bounded by `&'static str` span literals
  and compiled out of release builds.

### Performance

Flat. `scripts/perf-compare.sh` against the previous commit, median of 7
over the standard 9-repo set: **2258 ms → 2260 ms, +0.1%** — far inside
the ~1–1.5% noise floor. Expected: the leak fix changes where the strings
are freed, not how many are allocated.

The "+4–6.8% regression" reported against 0.5.0 was later re-measured
across 29 repositories and is **not corpus-wide** — median per-repo delta
is +0.0% and 10 of 29 are faster. See the 0.6.2 entry.

## [0.6.0] - 2026-08-11

The pipeline is a library, and there is a Python module on top of it.

```python
import cgg
g = cgg.analyze("./src")
print(g.to_mermaid())
```

The 1,035-line `run()` inside `main.rs` was private to a bin-only crate,
so nothing outside the binary could invoke it. `crates/cgg` now has a
`[lib]` target alongside its `[[bin]]`, and `crates/cgg-py` is a PyO3
extension module over it. Both front ends call `cgg::analyze`, so the
resolver ordering that CLAUDE.md calls load-bearing exists in exactly one
place.

**The CLI is unchanged.** Graph output is byte-identical to 0.5.0 across
all four formats, and so is the stdout/stderr interleaving, the exit
codes, and every advisory's `-q` gating. The binary links no libpython
and grew 48 KB.

### Added

- `cgg::analyze(&RunOptions) -> RunOutcome`, performing no I/O beyond
  reading source — no writes, no stdout/stderr, no `process::exit`.
  Everything a run writes comes back as an ordered `Vec<Emission>`.
- `crates/cgg-py`: `import cgg`. Every option that changes the graph is a
  keyword argument, with one rename — `entry_nodes=True` rather than
  `--no-entry-nodes`, same default. Four renderers, `.callables`,
  `.edges`, `.files`, `.metrics`, `.notices`, `.jobs`, `to_dict()`,
  `callable()`, `callers_of()`, `callees_of()`. `abi3-py39`, so one wheel
  per platform serves every CPython >= 3.9. Build with
  `scripts/build-python.sh`.
- `docs-check.py` checks 7 and 8: the self-analysis showcase filter must
  agree across every file that names it and must still produce a graph
  spanning three or more crates, and every `RunOptions` field must be
  reachable from `cgg-py` or listed as deliberately deferred.

### Fixed

Three bugs that a binary running one analysis per process could not
reach, and a second caller can:

- **`--jobs` was ignored after the first analysis in a process.**
  `build_global()`'s error was dropped with `let _ =`, and the global
  pool can only be set once, so later calls silently reused the first
  call's thread count. Now a per-call pool entered with
  `ThreadPool::install`, with `RunOutcome::jobs` reporting
  `rayon::current_num_threads()` read inside it.
- **One project's framework rules suppressed the next project's.**
  `set_extra_registrar_verbs` wrote to a `OnceLock` where only the first
  call took effect, so the second project analyzed in a process could
  lose its entry points. The switch now travels in a per-run
  `cgg_lang::ExtractCtx`; `DEADCODE_SIGNALS`, `EXTRA_REGISTRAR_VERBS` and
  `HAS_EXTRA_VERBS` are gone.
- **`--write-roots` called `std::process::exit(0)` inside the pipeline.**
  Harmless in a binary; linked into CPython it would terminate the
  interpreter with no traceback. It returns the baseline now.

### Performance

**cgg is roughly 4–5% slower on the standard 9-repo comparison set.**
Measured with `scripts/perf-compare.sh` against 0.5.0, median of 7:

| repo | 0.5.0 | unreleased | delta |
| --- | --- | --- | --- |
| rust-ripgrep | 236 ms | 238 ms | +0.8% |
| python-flask | 129 ms | 130 ms | +0.8% |
| js-express | 83 ms | 83 ms | +0.0% |
| go-fzf | 219 ms | 226 ms | +3.2% |
| c-jq | 145 ms | 182 ms | +25.5% |
| cpp-spdlog | 308 ms | 308 ms | +0.0% |
| csharp-serilog | 115 ms | 120 ms | +4.3% |
| swift-alamofire | 238 ms | 242 ms | +1.7% |
| cpp-nlohmann-json | 724 ms | 756 ms | +4.4% |
| **TOTAL** | **2197 ms** | **2285 ms** | **+4.0%** |

Three runs of the full set gave totals of **+4.0%, +5.5% and +6.8%**, with
`c-jq` at +25.5%, +21.5% and +25.9%. The direction is reproducible and
well above the ~1–1.5% noise floor, so this is a real regression, not
jitter. The spread tracks machine load, which was 1.0–2.8 across the
three runs — `perf-compare.sh` warns that a loaded machine invalidates
the comparison, so treat +4% as the floor and re-run on an idle box
before tagging.

The graph is byte-identical to 0.5.0 on every repo in the table, so the
cost buys nothing in output — it is the price of the correctness fixes
above. `parse` CPU rises ~7% while wall time rises more, so the loss is mostly
parallel efficiency rather than extra work.

> **This entry is wrong twice over.** It blamed the `ExtractCtx`
> threading, and it reported a corpus-wide regression. Neither holds: a
> 29-repository paired comparison puts the median per-repo delta at
> +0.0%, with 10 repositories faster, and the only consistently slower
> one is `c-jq` — whose file-size skew makes it uniquely sensitive to
> scheduling. The table below is a 9-repo set containing it. See the
> 0.6.2 entry.

**Recovering this is open follow-up work.** It is a deliberate trade for
now: the globals it replaced made a second analysis in one process return
wrong answers, and correctness at 4% is a better default than speed that
silently lies.

### Compatibility

**No change to the CLI.** Every flag, every output format, every exit
code and the stdout/stderr interleaving are what 0.5.0 produced, verified
byte-for-byte on `./crates` and on the 9-repo comparison corpus. The
default graph does not grow: this release adds no resolver and no rule.

**`cgg-lang` has a breaking API change.** `LanguagePlugin::extract` takes
`&ExtractCtx` as its first argument, and `set_deadcode_signals`,
`deadcode_signals`, `set_extra_registrar_verbs` and `is_registrar_verb`
are gone from the crate root — `ExtractCtx::is_registrar_verb` replaces
the last. All 44 in-tree plugins are updated. An out-of-tree plugin must
add the parameter; `ExtractCtx::plain()` is the no-switches context that
plugin tests use.

**The Rust library API is new, and pre-1.0.** `cgg::analyze`,
`RunOptions`, `RunOutcome`, `Emission` and `cgg::emit` are public as of
this release and may change in any 0.x minor — `RunOptions` in
particular gains a field whenever a graph-affecting flag is added, and it
is deliberately *not* `#[non_exhaustive]`, because `From<&Cli>`
destructures it with no `..` rest so that a new flag fails to compile
until it is routed. Pin an exact minor if you depend on it.

## [0.5.0] - 2026-08-07

Two releases in one. The framework rule table went from 51 rules to 394
across 36 languages, and then the tool was taught to use the machine it
runs on. **Whole-corpus latency fell from 3,202s to 205s.**

### Performance

0.4.2 → 0.5.0, measured on the **shipped default worker count** — which
is what you actually get, not a tuned best case:

| repo | 0.4.2 | 0.5.0 default | 0.5.0 `--jobs 32` |
| --- | --- | --- | --- |
| app-druid-jaxrs | 143.7 s | **18.6 s** (7.7×) | 8.0 s (18×) |
| c-redis | 41.4 s | **7.9 s** (5.2×) | 2.6 s (15.7×) |
| rust-ripgrep | 0.53 s | **0.27 s** (2.0×) | 0.40 s |
| app-django-netbox | 4.07 s | **3.58 s** | 3.74 s |
| python-flask | 0.18 s | **0.13 s** | 0.16 s |

**Two numbers, on purpose.** The default is deliberately conservative —
half the physical cores, capped at 8 — so cgg is a good guest on a shared
host. On a large tree more workers genuinely help, and `--jobs 32`
roughly doubles the default again. Small repositories are *faster* at
the default, where thread-spawn cost dominates.

The corpus-wide figure below was measured before that cap existed, at one
worker per logical CPU. It is the ceiling the parallelism reaches, not
what an untuned run produces:

**Whole corpus: 3,202 s → 205 s (−93.6%)** over 103 repositories, 100 of
them comparable. 73 of 100 repositories are more than 5% faster. **None
is more than 10% slower in absolute terms** — the 9 that show a
percentage regression are
all sub-200ms runs where a few milliseconds of process startup dominates.

**`zig-zig` could not be analysed at all before this release.** It
exceeded a 1,800-second timeout on 0.4.2 and now completes in 498s,
producing 344,807 callables. That is a capability change, not a speed
one, and it is why the raw corpus node and finding totals jump: excluding
that one repository, nodes move +8,107 and dead-code findings move
**−9,146**. `dart-flutter` and `erlang-otp` still exceed 1,800s on both
releases and are excluded from every total here.

Standard 9-repo comparison set:

| repo | latency | nodes | edges | entry | dead |
| --- | --- | --- | --- | --- | --- |
| rust-ripgrep | 399→249 ms | 2,906 | 7,106 | 0 | 1,429→1,420 |
| python-flask | 158→118 ms | 1,732→1,736 | 1,744→1,752 | 444→452 | 174→131 |
| js-express | 102→75 ms | 546→548 | 393 | 0 | 65→66 |
| go-fzf | 263→229 ms | 1,615 | 10,291 | 0 | 131 |
| c-jq | 123→130 ms | 1,119 | 21,724 | 0 | 425→424 |
| cpp-spdlog | 350→315 ms | 1,357 | 11,412 | 0 | 809 |
| csharp-serilog | 118→121 ms | 1,689 | 1,864 | 0 | 663→658 |
| swift-alamofire | 414→313 ms | 2,538 | 6,737 | 0 | 946→826 |
| cpp-nlohmann-json | 911→788 ms | 5,567 | 7,075 | 0 | 2,109→2,105 |
| **TOTAL** | **2,839→2,339 ms** | **19,069→19,075** | **68,346→68,354** | **444→452** | **6,751→6,570** |

Reproduce with `scripts/compare-release.py OLD_BIN NEW_BIN`. Note that
`--jobs 1` is the setting for numbers being published; the default runs
repositories concurrently, which is sound for an A/B delta but not for an
absolute latency claim.

### Parallelism

cgg parallelised exactly one phase before this release — the per-file
parse loop — and everything after it ran on one core. On Druid that was
110% CPU on a 64-core machine for 150 seconds.

Five phases now run in parallel, each verified to produce a
**byte-identical graph** at any thread count:

- **Cross-file resolution.** The single biggest win, and the reason Druid
  went from 150s to 8s. A 637-line per-file loop that read shared indexes
  and wrote only its own output.
- **Intra-file linking and type propagation.** Per-file and independent.
- **Framework matching**, fanned out across rules once the per-language
  indexes are hoisted out of the loop.
- **Audit serialisation** — 569ms of a Druid run spent on one core
  serialising JSON. Output is byte-identical to `to_writer_pretty`.

**The allocator was the ceiling.** Thread scaling stopped paying after
four cores, and the profiler showed why: the *same work* cost 6.8s of CPU
at `--jobs 4` and 10.6s at `--jobs 64` — 56% more CPU to produce
identical output. That is the system allocator serialising under
extraction's load, which allocates a `String` per name, per reference,
per qualified path, on every worker at once. **cgg now uses `mimalloc`
as its global allocator**; on its own that took Druid from 138s to 106s.

Two ordinary inefficiencies turned up in the same pass and are worth
naming because neither needed parallelism to fix: `known_refs` was
rebuilt **once per file** from identical data (1,273 files × ~10,000
names on netbox), and each file's audit record was located by linear
scan, making that step O(files²).

### Added: `--profile`

`RunMetrics::phases` records four coarse buckets. That stopped being
enough once "link" grew a type propagator, a cross-file resolver, an FFI
linker, a descriptor linker, a framework engine with six matchers and a
dead-code pass — a 25% regression inside that bucket is invisible from
outside it.

`--profile` prints a per-span breakdown. It is **compiled out of release
builds**: `span()` is `#[cfg]`-reduced to a constant `None`, so there is
no atomic load, no clock read and no branch to argue about. The numbers
this project publishes are measured on release binaries, and a profiler
that *could* perturb them is a profiler that makes those numbers
arguable. Debug builds collect by default. For release-speed numbers with
attribution, build with `RUSTFLAGS="-C debug-assertions=on"`.

Spans accumulate into per-thread-cached atomics rather than a locked map.
The first version used a global mutex and reported 263% CPU on a run the
plain binary did at 212% — it was measuring the contention it caused.

### Framework coverage: 45 → 343 frameworks, 12 → 36 languages

The rule table went from 51 to 394 `(id, language)` rules.

**The failure this fixes is silence.** An unrecognised framework
previously produced *no coverage line at all* — a real aiohttp app with
two routes reported `recognised (none)` and `seen, no rules (none)`, so
the disclosure pointed the reader at an empty list. Most of the new rules
are deliberately **detect-only**: they enumerate nothing and carry a
`gap` string naming the concrete construct to inspect by hand. A rule
that enumerates badly is worse than one that declines and says why.

Six detection gaps that were defects are closed, each traced to a
specific real-world idiom:

| framework | what was missed |
| --- | --- |
| `actix-actor` | `rust.rs` never populated `base_types`, so no base-type rule could fire on Rust at all |
| `chi` | handlers wrapped in `chain.ToHandlerFunc(...)` |
| `sinatra` | `get "/x" do … end` — Ruby hangs the block off the call's `block` field, never the argument list |
| `worker-threads` | worker modules that identify *themselves* rather than being named at a literal spawn path |
| `spring-messaging` | Spring AMQP puts `@RabbitListener` on the class and `@RabbitHandler` on the method |
| `nestjs-schedule` | nothing — the rule was correct; the corpus app scheduled via `SchedulerRegistry` |

New trust boundaries: **`TrustKind::Public`** for Solidity, where the
language *is* the framework — every `public`/`external` function is
callable by any address on the chain. 1,495 entries on OpenZeppelin, and
dead-code false positives there fell 37%. **`TrustKind::Ffi`** is now
produced, for `#[no_mangle]`/PyO3/wasm-bindgen exports.

**Descriptor → implementation linking** (`Via::Descriptor`). cgg parses
`.proto` and the languages that implement it, so it can now link
`service Greeter { rpc SayHello }` to the Go method serving it — an edge
neither file references. `.proto` rpcs became callables to make this
possible. The match requires the implementing type to *name the service*:
method name alone matches `Get` everywhere, and a missing edge is a gap
while a wrong edge is a lie about where control goes.

### Fixed: two nondeterminism defects, one of them shipped in 0.4.2

> **Read this section even if you skip the rest.** cgg's central claim is
> that the same input yields the same graph. Two code paths broke that,
> and **one of them is in the released 0.4.2 binary**. Neither produced a
> wrong edge *set* — only a varying edge or node *order* — which is
> precisely why they survived: a spot check passes, and only a byte-diff
> of two runs shows it.

- **`--dead-code` produced a different graph on every run, on any
  codebase with traits.** `--dead-code` force-enables
  `--dynamic-dispatch`, and `dispatch::fanout` iterated a `HashMap` to
  emit its declaration→implementation edges. Rust's `RandomState`
  reseeds per process, so the fan-out edges came out in a different order
  each time. Four runs over cgg's own source produced four different
  graphs. **This is present in 0.4.2 and every release that had
  `--dynamic-dispatch`.** If you diffed dead-code output between runs and
  saw churn, this was why. Fixed by sorting the keys.
- **`-n 0 --max-paths N` produced a different graph on every run when the
  cap truncated.** Entry points were walked in `HashMap` order, so *which*
  paths survived the cap varied. Node counts swung 7–9 across four runs of
  the same command. Without truncation the result was identical either
  way, which is why it hid. Fixed by sorting the entry set.

Both are now covered by `crates/cgg/tests/determinism.rs`, and both tests
were verified to *fail* against the unfixed code — a regression test that
has never seen the bug it guards is a guess.

**The determinism test that shipped alongside the parallelism work did
not catch either of these**, because its fixture had no trait with
multiple implementations and never triggered path truncation. That is the
more useful lesson than the bugs themselves: a green determinism suite is
only evidence for the shapes it actually exercises.

### Fixed: four plugin bugs that silently disabled whole languages

> **Read this section.** Each of these made a language's framework
> detection impossible, with no error and no warning — the coverage table
> simply reported nothing and looked correct doing it.

- **Lua recorded every `require` as the literal string `"("`.**
  `arguments.child(0)` returns the `(` token; it needed `named_child(0)`.
  Kong now detects across 744 files where it previously detected none,
  and Lua cross-file resolution gains real edges.
- **C and C++ ignored system includes entirely.** Only quoted includes
  were recorded, so `#include <gtest/gtest.h>` produced nothing and no
  C/C++ rule keyed on a system header could fire. System includes are now
  recorded under a distinct `system-include` kind, so the cross-file
  resolver still correctly ignores them.
- **Erlang recorded only `-import(...)`.** `-behaviour(gen_server)` — the
  only way Erlang declares an OTP contract — was invisible.
- **`FrameworkRule::has_matchers()` omitted `methods`.** Any methods-only
  rule (the structural-typing escape hatch that exists precisely for Go
  interfaces and Elixir OTP behaviours) filed itself under "seen, no
  rules" no matter how many entries it minted — a rule reporting a gap it
  did not have. Elixir went 0 → 359 entries on a real Phoenix app.

Registrar capture was added to the Elixir, Perl and Clojure plugins,
which had none: Phoenix's router now enumerates 151 routes on Plausible,
and Mojolicious 283 on its own tree. Lua was assessed and deliberately
**not** changed — its two rules are declared-gap rules, so capture there
would have had no consumer.

### Added: verification that the table cannot rot

- **`tests/detect_prefixes.rs`** synthesises, for every rule, a file
  importing that rule's own first `detect` prefix, and asserts the rule
  fires. A rule whose prefix does not match how the language actually
  writes that import is worse than no rule, because the coverage table
  then implies the framework was considered and found absent. This test
  found the Lua, C/C++ and Erlang bugs above.
- **`tests/determinism.rs`** asserts the graph is identical at 1, 2, 8
  and 32 threads. It compares *structure*, not bytes: the JSON and audit
  documents embed per-run timings, so a naive hash comparison reports
  nondeterminism that is not there.
- **`scripts/sync-app-manifest.py`** derives the corpus manifest from
  measurement rather than by hand, and **`APPS_UNVERIFIED`** in
  `benchmark.sh` states out loud which rules no real application
  exercises, with a reason each.

### Changed

#### Dependency disclosure: `mimalloc`

**cgg takes a new dependency in this release** — the first since
`b2afced` removed the update check and every network dependency. Stated
plainly because a dependency added for speed is still a dependency:

| | |
| --- | --- |
| crate | `mimalloc` 0.1.52 → `libmimalloc-sys` 0.1.49 |
| licence | **MIT** (both), already on `deny.toml`'s permissive allow-list |
| what it is | Microsoft's general-purpose allocator, set as cgg's `#[global_allocator]` |
| ships C | yes — `libmimalloc-sys` bundles mimalloc's C source and compiles it at build time via `cc` |
| new transitive deps | none. `cc` 1.2.62 was already in `Cargo.lock` |
| generation | **mimalloc v3.3.2** — upstream's recommended line, not the v2 "stable" line. Selected by leaving the `v2` feature off; every number above was measured on v3. Take `features = ["v2"]` for the conservative choice |
| features | none. `override` is **off**, which matters: mimalloc serves only Rust's `Global`, so the 44 tree-sitter C parsers that handle untrusted input keep glibc's hardened allocator |

**It does not change cgg's build requirements.** 45 crates in the graph
already required `cc` — every tree-sitter grammar, plus
`crates/cgg-lang/build.rs` compiling a vendored `parser.c` for the Smithy
grammar — and `skills/cgg-install/SKILL.md` already documents the C
toolchain check. A from-source install without a C compiler was already
broken before 0.5.0. Cost measured: +4.3s on a clean release build, and a
416 KB static library. Nothing changes at runtime; cgg still makes no
network requests.

**One advisory exists and does not apply.** RUSTSEC-2022-0094
(`unsound`, bad alignment) is patched in mimalloc >= 0.1.39; the pin is
0.1.52. `cargo deny check` passes all four checks — advisories, bans,
licenses, sources.

What it buys: thread scaling stopped paying past four cores because the
system allocator serialised under extraction's allocation load. mimalloc
alone took Druid from 138s to 106s, and is a substantial part of the
overall 15× speedup.

If you would rather not ship it, removing the `#[global_allocator]`
attribute in `crates/cgg/src/main.rs` and the two `Cargo.toml` entries
restores the previous allocator; everything else in this release stands
without it.

#### Other changes

- `--profile` is a new flag (see above).
- `scripts/compare-release.py` and `scripts/sync-app-manifest.py` are new
  release tooling.

### Compatibility

The default graph grows, as it only ever does: +8,107 nodes and +20,581
edges across the corpus, excluding the repository that previously timed
out. Dead-code findings *fall* by 9,146 — the new entry points give
previously-unreferenced handlers a caller.

## [0.4.2] - 2026-08-06

One real application per framework, and every detection gap that was a
defect closed. 0.4.1 checked the documentation against the code; this
release checks the *framework rules* against real applications, which
found six gaps and two counting bugs that no fixture had exercised.

### Performance

0.4.1 → 0.4.2: latency **flat**.

Measured against **0.4.0**, not 0.4.1 — 0.4.1 was never committed
separately, so it is not a ref that can be checked out and built. 0.4.1
was itself flat against 0.4.0, so the 0.4.1 → 0.4.2 delta is flat too.
Two full runs, because a single run's per-repo numbers did not reproduce:

| repo | 0.4.0 | 0.4.2 run 1 | 0.4.2 run 2 |
| --- | --- | --- | --- |
| rust-ripgrep | 429 / 421 ms | 430 ms | 426 ms |
| python-flask | 158 / 161 ms | 166 ms | 162 ms |
| js-express | 107 / 100 ms | 99 ms | 101 ms |
| go-fzf | 273 / 274 ms | 291 ms | 283 ms |
| c-jq | 155 / 149 ms | 149 ms | 152 ms |
| cpp-spdlog | 308 / 303 ms | 305 ms | 318 ms |
| csharp-serilog | 137 / 136 ms | 140 ms | 139 ms |
| swift-alamofire | 420 / 427 ms | 429 ms | 427 ms |
| cpp-nlohmann-json | 943 / 939 ms | 908 ms | 920 ms |
| **TOTAL** | **2,930 / 2,910 ms** | **2,917 ms (−0.4%)** | **2,928 ms (+0.6%)** |

**−0.4% and +0.6% — a 1.0% spread against a 1.0–1.5% noise floor, so
flat.** Per-repo deltas are *not* reported as real: they did not
reproduce between runs. `cpp-spdlog` swung −1.0% → +5.0% and `go-fzf`
+6.6% → +3.3%, on code paths this release does not touch. Two baseline
columns are shown for the same reason — the baseline binary itself
measured 2,930 ms and 2,910 ms on identical code.

Graph output on the same 9-repo set, 0.4.0 → 0.4.2, one methodology
(whole repo, default mode; `dead` from `--dead-code`, high-confidence
plus withheld):

| repo | nodes | edges | entry | dead |
| --- | --- | --- | --- | --- |
| rust-ripgrep | 2,906 | 7,100 | 0 | 1,429 |
| python-flask | 1,698→1,732 | 1,734→1,738 | 238→272 | 174 |
| js-express | 546 | 393 | 0 | 65 |
| go-fzf | 1,615 | 9,991 | 0 | 131 |
| c-jq | 1,119 | 5,463 | 0 | 425 |
| cpp-spdlog | 1,357 | 1,464 | 0 | 809 |
| csharp-serilog | 1,689 | 1,864 | 0 | 663 |
| swift-alamofire | 2,538 | 6,437 | 0 | 946 |
| cpp-nlohmann-json | 5,567 | 6,738 | 0 | 2,109 |
| **TOTAL** | **19,035→19,069** | **41,184→41,188** | **238→272** | **6,751** |

Only Flask moves, and only by the entry nodes the collapse fix
un-merged. Dead-code findings are unchanged everywhere — this release
adds entry points, it does not change what counts as unreferenced.

> **These numbers are not comparable to the 0.4.1 table below.** That one
> was gathered per-repo through `scripts/benchmark.sh`, which scans a
> configured *subdirectory* (`js-express` → `lib/`); this one scans whole
> repositories, as `scripts/perf-compare.sh` does. Hence js-express 285
> vs 546 nodes for the same code. Neither is wrong; they answer different
> questions, and mixing them in one column would be.

Reproduce with `scripts/perf-compare.sh` and
`scripts/framework-coverage.py`.

### Framework detection

The corpus went from 38 to **43 of 45 frameworks enumerating entry
points**. The two that remain are architectural limits cgg already
declares — not misses, and not silent.

> **Two counting bugs are disclosed below.** Both overstated or
> understated what cgg found, in the one table a reader consults to size
> an attack surface. Neither was caught by a fixture — both needed a real
> application.

#### One application per framework

`scripts/benchmark.sh` gains an `APPS=( … )` corpus: 35 applications that
*use* a framework, never the framework's own repository. A router's test
suite proves the grammar parses; it does not prove cgg recognises the
hand-off as an application writes it. Tracked two ways:

- **`scripts/docs-check.py`** — new gate, pure text, runs in pre-commit.
  Fails when a rule in `rules.rs` has no application, or an application
  claims a framework with no rule.
- **`scripts/framework-coverage.py`** (`benchmark.sh --apps`) — measures
  against the corpus and fails when a declared framework does not fire.
  Reports registrations and *distinct entry nodes* as separate columns,
  because they are not the same number and only reporting the first is
  how the collapse below stayed invisible.

The corpus, measured end to end. `registrations` is how many
hand-offs the resolver matched; `entry nodes` is how many distinct
nodes they became. The two differ when a framework carries no route
string to key a node on — see the collapse fix below.

| application | nodes | edges | entry nodes | registrations | time |
| --- | --- | --- | --- | --- | --- |
| fastapi-dispatch | 4,662 | 4,264 | 249 | 356 | 775 ms |
| django-netbox | 10,416 | 11,155 | 281 | 281 | 3,896 ms |
| flaskbb-flask | 2,890 | 5,119 | 159 | 164 | 381 ms |
| saleor-celery | 23,721 | 67,661 | 112 | 153 | 13,047 ms |
| black-click | 2,607 | 2,070 | 5 | 7 | 818 ms |
| torch-ultralytics | 3,284 | 5,356 | 1 | 160 | 739 ms |
| ghost-express | 20,320 | 47,954 | 272 | 356 | 8,245 ms |
| ghostfolio-nestjs | 1,908 | 3,252 | 106 | 124 | 416 ms |
| immich-nestjs | 9,351 | 16,955 | 273 | 403 | 12,298 ms |
| calcom-nextjs | 19,160 | 48,715 | 152 | 218 | 9,199 ms |
| spring-mall | 14,264 | 2,896 | 112 | 252 | 1,410 ms |
| thingsboard-concurrent | 49,316 | 151,454 | 587 | 640 | 39,080 ms |
| akka-samples | 526 | 457 | 9 | 9 | 91 ms |
| druid-jaxrs | 92,192 | 395,116 | 531 | 653 | 136,612 ms |
| micronaut-graalapp | 15 | 2 | 1 | 1 | 28 ms |
| gin-photoprism | 11,473 | 63,759 | 44 | 44 | 9,396 ms |
| memos-echo | 6,678 | 11,155 | 6 | 6 | 1,167 ms |
| fiber-recipes | 1,551 | 2,646 | 49 | 67 | 305 ms |
| homebox-chi | 10,181 | 10,282 | 98 | 103 | 2,710 ms |
| temporal-samples | 1,026 | 1,578 | 167 | 171 | 185 ms |
| eshop-aspnet | 2,568 | 873 | 57 | 69 | 266 ms |
| masstransit-sample | 217 | 21 | 13 | 18 | 51 ms |
| ombi-quartz | 14,962 | 7,055 | 429 | 513 | 2,224 ms |
| axum-cratesio | 3,451 | 12,568 | 57 | 70 | 1,223 ms |
| lemmy-actix | 2,330 | 10,046 | 135 | 207 | 749 ms |
| actix-examples | 776 | 599 | 189 | 242 | 126 ms |
| vaultwarden-rocket | 2,613 | 7,160 | 302 | 310 | 639 ms |
| rails-mastodon | 11,698 | 11,961 | 323 | 335 | 11,244 ms |
| resque-sinatra | 789 | 755 | 49 | 49 | 156 ms |
| grape-swagger | 668 | 536 | 142 | 183 | 134 ms |
| monica-laravel | 13,172 | 12,989 | 314 | 342 | 5,978 ms |
| symfony-demo | 241 | 24 | 13 | 14 | 52 ms |
| wordpress | 26,906 | 39,036 | 604 | 1,479 | 6,745 ms |
| codeigniter-starter | 26 | 7 | 2 | 2 | 40 ms |
| cuda-samples | 6,403 | 5,894 | 1 | 1 | 1,076 ms |
| **TOTAL** | **372,361** | **961,370** | **5,844** | **8,002** | **271.5 s** |

Two applications dominate that total: **Druid at 137 s** (92k nodes,
395k edges) and **thingsboard at 39 s**. They are the largest trees cgg
has been run against and are included deliberately — a framework corpus
that only holds small apps would not exercise the resolver at scale.
Excluding them the other 33 finish in 95 s combined.

A `~` prefix marks a framework cgg detects but cannot enumerate. It must
still appear in the coverage table's "seen, no rules" section — the
marker asserts the gap is *disclosed*, not that it is absent — and a `~`
that starts enumerating is flagged as stale.

#### Detection gaps closed

Each was a distinct real-world idiom no fixture had exercised:

| framework | what was missed | entries |
| --- | --- | --- |
| `actix-actor` | **`rust.rs` never populated `base_types`** — every base-type rule was dead on Rust | 0 → 30 |
| `chi` | handlers wrapped in `chain.ToHandlerFunc(...)` | 0 → 103 |
| `sinatra` | `get "/x" do … end` — Ruby hangs the block off the call's `block` field, never the argument list | 0 → 24 |
| `worker-threads` | worker modules that identify *themselves* (`import worker_threads` + `parentPort`) rather than being named at a spawn site | 0 → 7 |
| `nestjs-schedule` | nothing — the rule was correct; the corpus app scheduled via `SchedulerRegistry` and had no `@Cron` | 0 → 5 |
| `spring-messaging` | Spring AMQP puts `@RabbitListener` on the class and `@RabbitHandler` on the *method* | 0 → 1 |

The wrapper case is worth stating precisely, because the code declined to
handle it on purpose. `collect_value_refs` skipped nested calls, reasoning
that the walker visits every call on its own turn. It does — but a
wrapper's own turn *bails*, because its verb is not a registrar verb, so
nothing captured it. Descending is therefore not the double work the
comment feared. Only the innermost callee is the handler, so the recursion
emits a call's own name only when it found nothing deeper: that is what
separates `ToHandlerFunc` from `ctrl.Handle`.

`nextjs` and `blazor` remain detected-but-not-enumerated, each with a
`gap:` string saying why: Next.js routes come from file-system layout,
and `.razor` components carry `@page` in markup cgg does not parse.

#### Fixed: entry nodes collapsed onto shared names

**A routeless entry took only the last segment of its handler's qualified
name.** Every Django view named `get` merged into one
`<framework-entry>::network::django::get` node. NetBox reported **10 entry
nodes for 150 registrations** — and the coverage table said "128 entries",
so the disclosure was honest about the framework and wrong about what
could be queried. Filtering the documented attack-surface query returned 8
nodes for ~128 endpoints, and the fan-out from each was the union of
unrelated handlers.

Now the whole qualified name. NetBox reports **281**; WordPress 604,
Mastodon 323, Ghost 272. Frameworks that carry a route string
(`@app.route("/users")`) were never affected.

#### Fixed: per-language entry counts were summed, not split

`into_coverage` keyed entry counts on `(framework, "")` — an empty
language — so a framework with a rule per language reported the
**combined** total on every row. Ghost printed
`express (network, 349 entries)` twice for one set of 349, inviting the
reader to sum it to 698. Now split correctly: **301 JavaScript + 48
TypeScript**. The coverage table also names the language whenever two rows
would otherwise be indistinguishable.

## [0.4.1] - 2026-08-06

A documentation audit that turned into a correctness release. Every
factual claim in `README.md` and the bundled skills was checked against
a deterministic symbolic check — `cgg` itself, `cargo test`,
`cgg --help`, `rg`, the benchmark corpus. Most claims held. The ones
that did not split into two kinds, and both kinds are fixed here: places
where the documentation described something better than the code did,
and places where the code was quietly wrong.

### Performance

0.4.0 → 0.4.1: latency **flat** (within noise).

Maintenance release. Every metric identical to 0.4.0 — latency, nodes, edges,
entry points and findings all unchanged, as intended.

| repo | latency | nodes | edges | entry | dead |
| --- | --- | --- | --- | --- | --- |
| rust-ripgrep | 433→429 ms | 2,906 | 7,100 | 0 | 1,429 |
| python-flask | 161→157 ms | 1,460 | 1,734 | 238 | 174 |
| js-express | 103→105 ms | 285 | 393 | 0 | 65 |
| go-fzf | 287→284 ms | 1,615 | 9,991 | 0 | 131 |
| c-jq | 143→147 ms | 1,119 | 5,463 | 0 | 425 |
| cpp-spdlog | 310→325 ms | 1,357 | 1,464 | 0 | 809 |
| csharp-serilog | 143 ms | 1,689 | 1,864 | 0 | 663 |
| swift-alamofire | 422→436 ms | 2,522 | 6,437 | 0 | 946 |
| cpp-nlohmann-json | 946→937 ms | 5,567 | 6,738 | 0 | 2,109 |
| **TOTAL** | **2,948→2,963 ms** | **18,520** | **41,184** | **238** | **6,751** |

Measured across a 9-repo, 9-language comparison set. All four releases
built from source and measured together on one machine, interleaved per
repo with a discard warmup and rotated ordering. Reproduce with
`scripts/perf-compare.sh`.

**Latency noise floor is ~1.0–1.5% on the total** — two identical runs
of the same commits differ by that much, so smaller deltas are reported
as flat. Node/edge/entry/finding counts are exact and deterministic.

Zeros mean the feature did not exist in that release, not that it found
nothing. `a→b` marks a value that changed; a single value did not.

### Fixed

> **Read this section even if you skip the rest.** The first entry
> silently fabricated half of Elixir's edges. Like the `#include`
> nondeterminism fixed in 0.4.0, it produced a plausible wrong answer
> rather than an error — so nothing signalled that the graph was wrong.

- **Elixir: a definition head was recorded as a call to itself.**
  `def run(x) do … end` parses its head, `run(x)`, as a nested `call`
  node, and the walker recorded it like any other call site. Each
  phantom reference then resolved either to the function itself (a
  self-loop) or to a same-named function in another module (a bogus
  cross-file edge) — and marked its own function reachable, hiding it
  from `--dead-code`. On phoenix this was **1,404 of 2,858 edges**.
  Removing them changes no real edge: every removed edge sat exactly at
  a `def`/`defp`/`defmacro` head offset inside its own source callable,
  and no edge was added. Suppression is keyed on the head's start
  offset, so default arguments, guards, body calls and genuine
  recursion are all untouched. The benchmark row moves from 3,431 edges
  to 1,723.
- **`--max-paths` truncation was silent.** `-n 0` stopped enumerating
  at the cap and said nothing, so a capped path set was
  indistinguishable from a complete one — the caller asked for every
  route through a callable and got a prefix. Hitting the cap now prints
  a note on stderr and records a `paths_truncated` audit event. The
  event fires only when the cap actually turned away work that had been
  reached, not merely when the count landed on the limit.
- **`--dead-code` with no `-o` produced no report.** The sidecar path is
  derived from `-o`, so with the graph on stdout the report was dropped
  and only a one-line summary survived — while the documented
  invocation was `cgg ./src --dead-code`. The text report now goes to
  stderr in that case. JSON has no stderr fallback (interleaving it with
  the run summary would parse as nothing); it names the flag to pass
  instead.
- **The text report was written to a `.json` file.** The sidecar
  extension now follows `--dead-code-format`: `<output>.deadcode.txt`
  for `text`, `<output>.deadcode.json` for `json`.
- **`--write-roots` silently emitted a graph.** It lives inside the
  dead-code pass, so without `--dead-code` it fell through and printed
  ordinary mermaid — a no-op wearing the costume of a baseline. It now
  implies `--dead-code`, as `--why-live` already did.
- **`--ignore-attributes` named the wrong languages.** The "matched
  nothing" note and the `--help` text both said attribute capture was
  "python, rust" long after seven more plugins had learned it. The note
  now reads the list off the plugin registry, so it cannot rot again.
- **README self-analysis graph could not be regenerated.** It sat
  outside the `cgg:begin`/`cgg:end` markers, so the pre-commit hook
  never touched it and it had drifted to stale node ids. It is now a
  `raw:self` marker block patched on every commit.
- **The README graph generator silently dropped edges.** `clean()`
  matched edges with `" --> " in line`, which is false for cgg's own
  collapsed form `A -->|3x| B`. Every multi-site edge vanished from the
  README graphs with no error — the nodes stayed and only the arrow went
  missing. Fixed, with a `--self-test` the hook now runs.

### Changed

- **The cache feature is removed.** cgg never had an on-disk cache: the
  flags were declared in the initial commit as part of a planned task
  list and no implementation ever landed. What shipped was a hollow
  shell — `--cache DIR` and `--no-cache` parsed and were never read, an
  unused `bincode` workspace dependency, a `RESOLVER_FORMAT_VERSION`
  constant existing only to salt cache keys, a `.cgg-cache/` gitignore
  entry, and a `CacheMetrics` block emitted in **every** audit file as
  `{"hits":0,"misses":0,"bytes_read":0,"bytes_written":0}` — which reads
  as "the cache ran and got no hits", not "there is no cache". All of it
  is gone.

  The `cgg` skill had also been advising agents to leave the cache on
  because it "makes re-runs near-instant".

  **Breaking:** `--cache` and `--no-cache` are no longer accepted, so a
  command line passing either now exits 2. Unlike `--stack-graphs` and
  `--no-update-check` — kept as inert flags because they once had
  behavior a script might depend on suppressing — these never did
  anything, so nothing can depend on their effect.

  **Breaking (audit schema):** `metrics.cache` is no longer present in
  the audit document.
- `--include-tests` help text no longer claims to be "a reserved future
  knob, honored as a no-op". It has been live since 0.4.0: it widens the
  dead-code *report*, not the analysis.
- `--roots` help text now describes the discovery order it has actually
  used since 0.4.0 — analyzed paths first, then the working directory.

### Documentation

- **Three bundled skills, not two.** `skills/cgg-frameworks/SKILL.md`
  shipped in 0.4.0 and was never listed in the README;
  `install-skill.sh` had been installing it all along.
- **The audit jq recipe in the `cgg` skill did not run.** The audit
  document is a JSON array of events, so `.unresolved[]` errored with
  `Cannot index array with string`. Replaced with working queries, plus
  one that buckets unresolved sites by `reason.stage`.
- **The `cgg` skill listed six languages as lacking cross-file
  resolution that have it** (Bash, Clojure, Elixir, Erlang, Fortran,
  Julia), contradicting the README's own language table and the
  benchmark numbers. Three genuinely yield none: HCL, Verilog/SV and
  Assembly. Verilog is the subtle one — it parses `` `include ``, so it
  looks resolved, but task/function calls are never captured and so
  nothing ever crosses a file; the README table has always marked its
  cross-file column `—`, and the benchmark measures picorv32 at 0%.
- **`cgg-frameworks` contradicted itself on attribute capture**, saying
  nine languages in Step 2 and "Rust and Python only" in the limitations
  section, and pointed at `crates/cgg-core/src/frameworks_rules.rs`,
  which does not exist (it is `frameworks/rules.rs`). Its verification
  recipe also assumed the old `.deadcode.json` naming.
- Benchmark table: added the five interface/descriptor languages
  (smithy, proto, graphql, openapi, asyncapi) that had plugins and
  benchmark entries but no row, and corrected `xv6 (c+asm)` from 2,087
  to 2,092 edges. All 45 rows now reproduce exactly.
- License section enumerated seven licenses; the dependency tree
  actually uses Zlib (`foldhash`) and Unicode-3.0 (`unicode-ident`) too.
  It now points at `deny.toml` as the authority.
- Verilog's language-table row explains that `` `include `` yields no
  edges because task/function *calls* are not captured — only module
  instantiation is.
- **The `## CLI` usage synopsis never listed `--since`.** The flag
  shipped with a table row and its own worked example, but the usage
  block above them was never updated. `docs-check.py` had only ever
  validated the flag *table*, so nothing noticed.
- **The license section pointed at the wrong artifact.** It claimed
  `MIT OR Apache-2.0 OR LGPL-2.1-or-later` was "the only copyleft
  identifier anywhere in `Cargo.lock`" — but lockfiles record no license
  fields at all, so that check could never have run. The claim itself
  holds (`r-efi` is the sole crate offering an LGPL disjunct across all
  176 packages); it now names the dependency tree, which is where the
  evidence actually lives.
- `docs-check.py` grew a sixth check so the synopsis cannot drift again:
  every flag in `cgg --help` that still does something must appear in
  the usage block, and a flag named there that no longer exists fails
  the commit. Deprecated no-ops (`--stack-graphs`, `--no-update-check`)
  are exempt — they identify themselves with "No effect" in their help
  text, and the synopsis is the wrong place to advertise a flag that
  does nothing.

## [0.4.0] - 2026-08-06

Two features that ask opposite questions of the same graph.

**Dead-code reporting** asks what nothing calls. **Framework entry
points** answer why so much of the apparent answer was wrong: cgg
resolves calls it can see in source, and frameworks invoke user code by
means that are not calls. A route handler rendered as a node with
in-degree zero — which is not merely an incomplete graph but a false
claim that nothing calls it, and which then cascaded into a dead-code
finding for the handler *and* for every private helper reachable only
from it.

They ship together because neither is honest without the other. Both are
**best effort by construction**, both state their evidence, and both say
plainly what they could not see.

**Also fixes a correctness bug that silently affected every C/C++ graph
cgg has ever produced** — `#include` resolution was nondeterministic, so
C/C++ edge counts varied run to run. See *Fixed* below.

### Performance 0.4.0

0.3.0 → 0.4.0: latency **flat** (within noise).

**+2,159 edges (+5.5%) with no node change and no latency cost.** Five
repos moved, for three distinct reasons:

- **ripgrep +1,520** — Rust macro-argument call extraction. Calls inside
  `format!`/`writeln!`/`vec!` produced no edge at all before, because
  tree-sitter leaves macro bodies as unstructured token trees.
- **flask +440, express +180, alamofire +24** — of flask's gain, 238 are
  the entry-node edges themselves; the rest is new extraction reaching
  call sites it previously missed.
- **spdlog: a range replaced by a value.** The table shows 1,469 → 1,464,
  but that −5 is not a decrease — 0.3.0 has no stable edge count on this
  repo. Ten runs of the *same* 0.3.0 binary on the *same* input give
  1460 ×3, 1463 ×4, 1466 ×1, 1469 ×2; the collection run simply drew
  1,469. Ten runs of 0.4.0 give 1464 every time. `collect_include_defs`
  resolved each `#include` by taking the first `HashMap` iteration
  match, and Rust reseeds its hasher per process, so when several files
  matched an include suffix — routine in C/C++, where many directories
  carry their own `common.h` — the winner varied per run and a different
  header meant a different set of imported definitions. 0.4.0 prefers
  the exactly-resolved path, then the lowest `FileId`.

  This is also why the 0.2.0 and 0.3.0 totals in these tables are ±6
  edges run-to-run, and why their spdlog rows should be read as
  "1460–1469", not as the single number shown.

Entry points and dead-code reporting appear here for the first time.
Entry nodes are ON by default, so this is new default work absorbed at
no measurable latency cost, offset by removing the inert stack-graphs
orchestration.

| repo | latency | nodes | edges | entry | dead |
| --- | --- | --- | --- | --- | --- |
| rust-ripgrep | 442→433 ms | 2,906 | 5,580→7,100 | 0 | 0→1,429 |
| python-flask | 137→161 ms | 1,460 | 1,294→1,734 | 0→238 | 0→174 |
| js-express | 101→103 ms | 285 | 213→393 | 0 | 0→65 |
| go-fzf | 315→287 ms | 1,615 | 9,991 | 0 | 0→131 |
| c-jq | 177→143 ms | 1,119 | 5,463 | 0 | 0→425 |
| cpp-spdlog | 307→310 ms | 1,357 | 1,469→1,464 | 0 | 0→809 |
| csharp-serilog | 142→143 ms | 1,689 | 1,864 | 0 | 0→663 |
| swift-alamofire | 450→422 ms | 2,522 | 6,413→6,437 | 0 | 0→946 |
| cpp-nlohmann-json | 932→946 ms | 5,567 | 6,738 | 0 | 0→2,109 |
| **TOTAL** | **3,003→2,948 ms** | **18,520** | **39,025→41,184** | **0→238** | **0→6,751** |

Measured across a 9-repo, 9-language comparison set. All four releases
built from source and measured together on one machine, interleaved per
repo with a discard warmup and rotated ordering. Reproduce with
`scripts/perf-compare.sh`.

**Latency noise floor is ~1.0–1.5% on the total** — two identical runs
of the same commits differ by that much, so smaller deltas are reported
as flat. Node/edge/entry/finding counts are exact and deterministic.

Zeros mean the feature did not exist in that release, not that it found
nothing. `a→b` marks a value that changed; a single value did not.

### Dead-code reporting

cgg already computed the thing a dead-code finder
needs — a resolved call graph — but had no way to ask "what does nothing
call?". `--dead-code` answers that, annotating the normal graph output
rather than replacing it.

The report is **best effort by construction**: cgg reports what it could
not find a caller for, which is not the same as proving no caller
exists. Every output surface says so, every finding carries the evidence
both for and against it, and `--why-live` inverts the question so the
reasoning can be checked in the opposite direction. cgg never modifies
code and takes no position on what should be done about a finding.

#### Added

- **`--dead-code`.** Marks callables nothing appears to reference as
  `unreferenced` in whatever `-t` selects — mermaid label + `classDef`,
  dot dashed node + tooltip, a graphml `<data>` key, a json field. The
  detailed report (evidence, roots, per-language capability table) goes
  to a `<output>.deadcode.json` sidecar, the same convention the audit
  already used.
- **`--why-live PATTERN`.** Prints the shortest path from a root proving
  a callable is live, preferring high-confidence direct edges and
  non-test roots. Answers "why do you think this is used?" and, when no
  path exists, says so as a derivation rather than an assertion.
- **`cgg-deadcode.toml`.** `roots` entries are entry points and confer
  liveness transitively; `[[allow]]` entries are reviewed findings that
  are suppressed *without* being made live, so accepting one hides it
  and nothing else. Parsed with `deny_unknown_fields`, so a typo is a
  hard error rather than a silently ignored line. `--write-roots`
  generates a baseline; `--roots FILE` pins it.
- **Supporting flags:** `--dead-code-format`, `--dead-code-confidence`,
  `--dead-code-report`, `--ignore-names`, `--ignore-attributes`,
  `--fail-on-dead` (exit 3, opt-in).
- **Calls inside Rust macro arguments are now extracted.** tree-sitter
  leaves macro bodies as unstructured token trees, so a real call like
  `writeln!(out, "{}", xml_escape(s))` produced no edge. Rust edge
  counts rise ~12-27% depending on macro density; no other language is
  affected.
- **New extraction signals:** normalized `Vis` for 7 languages (was 2),
  `TestRole` and test-file classification, `ExportRecord` (Rust
  `pub use`, Python `__all__`), `DynUse` reflection hints
  (suppression-only, never an edge), and `UnreachableRegion` for
  statements after an unconditional terminator across 6 language
  families.
- **`LanguagePlugin::signals()`** — a per-plugin manifest of which
  optional signals it actually extracts, so a report can distinguish
  "this definition genuinely has no attributes" from "cgg never looked".

#### Removed

- **The update check, and with it every network call cgg makes.**
  `update_check.rs` made one `GET` to `api.github.com` per day to read a
  release tag. Its dependency, `minreq`, carried the entire HTTP/TLS
  stack — `rustls`, `rustls-webpki`, `webpki-roots` — and with it three
  RustSec advisories (RUSTSEC-2026-0098/0099/0104).

  Clearing those advisories in place meant `minreq` 2 → 3, which pulls
  `aws-lc-rs`/`aws-lc-sys` and a build-time C toolchain — a poor trade
  for a feature whole exploit surface was "someone lies to you about the
  latest version number". Removing the feature clears them outright and
  makes *offline* a property of the code rather than a default that can
  be flipped: the workspace now contains zero network call sites.

  `--no-update-check` is still accepted and does nothing, so existing
  command lines keep working. To keep an installed binary current, use
  `cargo install-update -a` (from the `cargo-update` crate) or re-run
  `cargo install --git`.

### Framework entry points

cgg resolves calls it can see in source; frameworks invoke user code by
means that are not calls. That did not merely leave the graph
incomplete — it made it **wrong**: a route handler rendered as a node
with in-degree zero, which is a claim ("nothing calls this") and a false
one.

`<framework-entry>` nodes fix that, mirroring the exit nodes
`--include-external` already minted for control leaving the tree. They
are **on by default**, deliberately unlike the exit-node flags: an exit
node tells you nothing you did not already know from reading the call,
while an entry node tells you something the source cannot state at all.

Entry nodes are an **inference, not an observation** — nothing in your
source says the call happens — so coverage is disclosed rather than
implied. Every run prints which frameworks were recognised, which were
seen and not understood, and which languages have no rules at all.

#### Added

- **`<framework-entry>` nodes.** One per entry point with real identity
  — a route, a queue, a command — carrying a trust-boundary kind in the
  qualified name (`<framework-entry>::network::flask::route("/users")`).
  Edges are `Via::FrameworkEntry(framework)` at `Confidence::Low`,
  tagged `entry` in mermaid, bold purple in dot, and `framework-entry`
  in a new graphml edge attribute.
- **Trust-boundary kinds** — `network`, `queue`, `schedule`, `cli`,
  `ffi`, `lifecycle`, `test` — filterable because they are part of the
  name: `cgg ./src --filter '<framework-entry>::network::' -n 3`
  enumerates attack surface and its blast radius in one query. Only
  `network` is asserted to carry untrusted input; `queue` depends on who
  can enqueue, which cgg cannot see.
- **Framework rules for 40+ frameworks** across python, javascript,
  typescript, java, kotlin, go, ruby, php, csharp, rust and cpp,
  covering all six hand-off shapes: attribute markers (Flask, FastAPI,
  Spring, Jakarta/Quarkus, Micronaut, NestJS, ASP.NET MVC, Symfony,
  Rocket, Actix, Celery, Click), value refs (Express, Gin, Echo, Fiber,
  Chi, net/http, Axum, Django `urls.py`, Temporal), inline closures,
  base types (PyTorch, Quartz, MassTransit, Sidekiq, Akka,
  `BackgroundService`, `Runnable`), string targets (Rails
  `'photos#index'`, Laravel's `@` string *and* `[C::class,'m']` array,
  WordPress hooks) and module paths (`worker_threads`, piscina).
- **A coverage table on every run.** Three sections, stated separately:
  what was recognised (with entry counts), what was *seen and not
  enumerated* (with the reason), and which languages have no rules.
  A framework that is recognised but matched nothing is reported as a
  gap too, because "flask (network, 0 entries)" reads as "this app has
  no routes". Also emitted as an `AuditEvent::FrameworkCoverage`, with
  `FRAMEWORK_ENTRY_DISCLAIMER` copied in by the engine so no formatter
  can drop it.
- **`[[framework]]` blocks in `cgg-deadcode.toml`,** so the gap list is
  actionable: a framework cgg does not ship rules for can be covered
  locally without waiting for a release.
- **`--no-entry-nodes`** to opt out, and **`--framework-coverage`** to
  print the table even when nothing was recognised.
- **CUDA kernels are entry points.** `tree-sitter-cpp` parses
  `saxpy<<<a,b>>>(x)` as nested comparison operators, so the launch
  produces no edge and the kernel plus every `__device__` helper read as
  dead. Treating `__global__` as a root qualifier fixes the cascade
  without fighting the grammar.

#### Extraction

- **Attribute capture** for java, csharp, typescript, javascript, php,
  kotlin and cpp (previously rust and python only). Stored **verbatim**,
  because `python.rs` refines a `DefVariant` from raw decorator text and
  `--ignore-attributes` matches what the user actually wrote. This also
  raises those languages' dead-code confidence ceiling.
- **Value-reference capture** for python, javascript, typescript, go,
  java, csharp, php and ruby (previously rust only), with two long-
  standing gaps closed: `intra_file` could only bind a value ref within
  one file, and a value ref resolved across files was tagged
  `Via::Direct` — claiming a call site that does not exist and escaping
  the `--reference-edges` flag meant to gate it.
- **Base-type capture** (`DefRecord::base_types`) for python, java,
  csharp, javascript, typescript, php and ruby, including Ruby's
  `include Sidekiq::Job` mixins. This is the principled replacement for
  the hardcoded `LIFECYCLE` name list.
- **PHP import capture** (`use`/`namespace`) and **PHP static calls**
  (`C::m()`), neither of which was extracted before. PHP's graph on the
  Laravel corpus goes from **329 edges to 16,355** (0 → 15,408
  cross-file); the run costs ~70% more wall time as a result, which is
  the price of a language whose call graph was previously ~1% resolved.
- **TypeScript signal manifest.** `TypeScriptPlugin` reused `JsWalker`
  but declared no signals and skipped the unreachable/reflection passes,
  so the dead-code capability table said cgg had never looked. Both
  fixed.
- `RefRecord` gains `context` and `route`; `DefRecord` gains
  `base_types`; `CallableNode` gains `framework_entry`. All additive and
  serde-defaulted.

#### Verified against real applications

Seven applications *using* each framework — not the frameworks' own
repositories, which never import themselves and exercise no rule:

| app | framework | entries found |
| --- | --- | --- |
| NetBox | Django | 128 network · 22 cli |
| Netflix Dispatch | FastAPI | 318 network · 38 cli |
| Mastodon | Rails + Sidekiq | 199 network · 109 queue |
| macrozheng/mall | Spring Boot | 250 network · 1 schedule |
| PhotoPrism | Gin + Chi | 44 network |
| crates.io | Axum | 70 network |
| Ultralytics | PyTorch | 159 lifecycle (root-marked, no nodes) |

Both payoffs move in the right direction on those applications, which
is the test a phase has to pass to earn its place — entry nodes up,
dead-code findings down:

| app | findings without entry nodes | with |
| --- | --- | --- |
| Ultralytics | 1,400 | 1,169 (−17%) |
| Netflix Dispatch | 2,564 | 2,133 (−17%) |

That exercise found five defects that fixtures had not:

- **A UTF-8 panic aborted the entire run.** `detect.rs` sliced a file's
  head at byte 2048 without checking the char boundary, so any file
  whose first 2 KiB contain non-Latin text crashed the process. Mastodon
  ships ~90 such translation catalogues. `type_hints.rs` had the same
  bug on `ty[..1]` for a non-ASCII identifier.
- **Rust value refs lost their route.** The registration context was
  emitted as a *second* record sharing the first's `(name, site_byte)`,
  and the context-less one won — so every axum route resolved anonymous.
- **Ambiguous verbs matched ordinary code.** `crate_ids.get(id)` and
  `session.get("user_id")` became "routes" in an axum project. A match on
  a verb like `get`/`add`/`use` now needs corroboration: an identity, or
  a receiver-less call (axum's `get(handler)` is a free function; a map
  lookup is not).
- **String routing applied everywhere.** Decoding a string into a
  handler name is now opt-in per rule (`string_targets`), set only for
  the four frameworks that route that way.
- **A marker-only rule detected everywhere.** CUDA has no import to gate
  on, so it counted as "detected" in every repository containing a C++
  file and was reported as a coverage gap in all of them.

Three coverage gaps closed as a direct result:

- **Inherited framework contracts.** A real application never inherits
  the framework base directly — NetBox writes `class
  CircuitListView(generic.ObjectListView)` and only three levels up does
  anything name Django's `View`. Base-type matching now walks the
  inheritance chain (depth-capped, cycle-guarded): Django 65 → 128
  entries, PyTorch 143 → 159, Sidekiq 96 → 109.
- **`utoipa::path`.** The `utoipa-axum` pattern registers handlers
  through `.routes(routes!(a, b, c))`, a proc-macro whose token tree
  cgg cannot read — but every one of those handlers carries its method
  and path in a `#[utoipa::path]` attribute. crates.io went 7 → 70.
- **Sidekiq workers carry no import.** Rails autoloads, so
  `app/workers/*.rb` names `Sidekiq::Worker` without requiring it; the
  convention directory is the only marker. Mastodon 0 → 109.

### Fixed

> **Read this section even if you skip the rest.** The first entry
> changed results *silently, on every run, for multiple releases*. A bug
> that returns a plausible wrong answer is worse than one that crashes:
> nothing prompts you to go looking, and any number you published in the
> meantime was wrong without saying so.

**`#include` resolution was nondeterministic — this silently affected
every C/C++ graph cgg has ever produced.** `collect_include_defs` picked
its target with `HashMap::values().find(...)`, and Rust seeds its hasher
per process, so when several files matched an include suffix — routine
in C/C++, where many directories carry their own `common.h` — the winner
varied run to run, and a different header meant a different set of
imported definitions.

Measured on `cpp-spdlog`: the same binary on the same input produced
1460 ×3, 1463 ×4, 1466 ×1, 1469 ×2 across ten runs. It now prefers the
exactly-resolved path, then the lowest `FileId`, and gives 1464 every
time.

Consequences worth knowing:

- Any C/C++ edge count published before 0.4.0 — including this
  project's own README benchmark table — was one draw from a range, not
  a fixed value.
- Determinism is a headline claim in the README. It did not hold for
  C/C++, and no test covered it. `dead_code_output_is_byte_stable` and
  the `edge_order_invariance` unit tests now do.
- The bug predates 0.3.0; it is fixed here rather than in a patch
  release because it was found while building the dead-code engine,
  whose whole model assumes a stable graph.

- **Invalid `--filter` / `--exclude-*` patterns are now a hard error.**
  A bad regex was silently mapped to match-everything, while
  `apply_exclusions` silently dropped it — two opposite silent failures
  for the same mistake.
- **Config discovery was working-directory-relative,** so
  `cgg /path/to/project` from anywhere else silently ignored that
  project's `cgg-deadcode.toml`. Discovery now searches upward from each
  analyzed path first.
- **`cross_file` de-duplicated edges with an O(edges) scan per resolved
  reference.** Invisible while PHP resolved almost nothing; ~4s of a
  Laravel run once it started resolving properly. Now indexed.
- GraphML dropped the edge `via` tag entirely, so a consumer could not
  tell an inferred edge from a resolved call.
- **Haskell definitions were never qualified by their module.**
  `extract_module` looked for a `module_name` node that
  `tree-sitter-haskell` 0.23 does not have (the kind is `module`, and
  the keyword is an anonymous token of the same name), so every Haskell
  callable came out as a bare `work` rather than `Data.Thing.work` and
  same-named functions in different modules were indistinguishable.
  Silent, because an unqualified name is still a perfectly good name.
  Haskell now joins with `.`, matching how modules are written and
  imported; on pandoc this resolves ~250 previously-unresolved calls.

### Changed

- **`--stack-graphs` has no effect** and its help text now says so. The
  integration was removed in the tree-sitter 0.26 upgrade (upstream
  pins tree-sitter 0.24); the orchestration around the resulting stub
  still ran on every invocation, deep-copying the graph, the facts and
  every file's source bytes into a thread before blocking on a
  60-second timeout. Removing it, and the retained source-byte corpus
  it kept alive, made ordinary runs measurably faster.
- Dead-code-only extraction is gated behind the mode, so a run without
  `--dead-code` does not pay for it.

### Compatibility

Default output is unchanged except for the two edge-count effects noted
above (Rust macro-argument calls, C/C++ `#include` determinism), both of
which only ever *add* or *stabilise* edges. `--stack-graphs` is still
accepted. `--include-tests`, previously parsed and never read, now has
real semantics.

**The default graph grows.** Entry nodes are on by default, so node and
edge counts move for every language with framework rules. This follows
the project's standing rule that the default graph only ever grows in
default mode; `--no-entry-nodes` restores the previous shape exactly.

Adding `Via::FrameworkEntry` is a compile error in exactly the two
`match` arms that classify edges for output, so no formatter can
silently ignore it.

## [0.3.0] - 2026-06-30

Five interface/descriptor languages, taking cgg from 39 to **44**
languages. These map an API model's shape graph onto the call-graph
model, so a descriptor renders as a topology of
service → operation → message/structure → field-type edges. Purely
additive: no existing language's graph changes.

### Performance

0.2.0 → 0.3.0: latency **flat** (within noise).

Five interface/descriptor languages added. Graph unchanged on this set (+3
edges) because those languages are not present in it.

| repo | latency | nodes | edges | entry | dead |
| --- | --- | --- | --- | --- | --- |
| rust-ripgrep | 432→442 ms | 2,906 | 5,580 | 0 | 0 |
| python-flask | 149→137 ms | 1,460 | 1,294 | 0 | 0 |
| js-express | 95→101 ms | 285 | 213 | 0 | 0 |
| go-fzf | 317→315 ms | 1,615 | 9,991 | 0 | 0 |
| c-jq | 170→177 ms | 1,119 | 5,463 | 0 | 0 |
| cpp-spdlog | 310→307 ms | 1,357 | 1,463→1,469 | 0 | 0 |
| csharp-serilog | 147→142 ms | 1,689 | 1,864 | 0 | 0 |
| swift-alamofire | 452→450 ms | 2,522 | 6,413 | 0 | 0 |
| cpp-nlohmann-json | 934→932 ms | 5,567 | 6,738 | 0 | 0 |
| **TOTAL** | **3,006→3,003 ms** | **18,520** | **39,019→39,025** | **0** | **0** |

**Caveat on this table:** cgg's `#include` resolution is nondeterministic
in this release (fixed in 0.4.0). `cpp-spdlog`'s edge count varies
1460–1469 across runs of this same binary, so its row — and the totals —
are one draw from a range, not a fixed value.

Measured across a 9-repo, 9-language comparison set. All four releases
built from source and measured together on one machine, interleaved per
repo with a discard warmup and rotated ordering. Reproduce with
`scripts/perf-compare.sh`.

**Latency noise floor is ~1.0–1.5% on the total** — two identical runs
of the same commits differ by that much, so smaller deltas are reported
as flat. Node/edge/entry/finding counts are exact and deterministic.

Zeros mean the feature did not exist in that release, not that it found
nothing. `a→b` marks a value that changed; a single value did not.

### Added

- **Smithy, Protobuf, GraphQL, OpenAPI/Swagger, and AsyncAPI plugins.**
  - Smithy: `service → operation → structure → shape-member` edges;
    traits and prelude primitives skipped. The published
    `tree-sitter-smithy` crate pins an incompatible `tree-sitter 0.20`,
    so its generated `parser.c` is **vendored** under
    `crates/cgg-lang/vendor/smithy/` (MIT, see `PROVENANCE.md`),
    compiled by a new `crates/cgg-lang/build.rs`, and bound through
    `tree_sitter_language::LanguageFn`.
  - Protobuf: message field types + gRPC `service` rpc →
    request/response message edges.
  - GraphQL: SDL `type → field-type`, `implements`, and `union` member
    edges; built-in scalars skipped.
  - OpenAPI/Swagger and AsyncAPI: YAML **or** JSON (both parsed with the
    YAML grammar), content-detected by their root `openapi:` /
    `swagger:` / `asyncapi:` key via a new `cgg-lang::detect` rule, so
    ordinary `.yaml`/`.json` config/data files are untouched.
    Operation → schema and schema → schema (`$ref`) edges; AsyncAPI adds
    channel/message edges.
- **Cross-file resolution for descriptor languages.** References in
  Smithy/Protobuf/GraphQL/OpenAPI/AsyncAPI resolve by global simple-name
  within the model (bounded to ≤4 candidates) — see
  `cgg-resolve::cross_file`.

### Changed / Improved

- **Per-language stdlib filter audit.** 21 stdlib lists (bash, c, cpp,
  clojure, dart, elixir, erlang, go, groovy, haskell, hcl, javascript,
  kotlin, lua, objc, perl, php, python, ruby, typescript, zig) tuned
  against real-world `external`-bucket noise. Eight remain seeded from
  language references only (csharp, fortran, java, julia, ocaml, r,
  scala, swift).
- Docs synced to the code: README language table/count (44), embedded
  mermaid graphs, self-stats, and the Limitations / Potential-future-
  improvements sections; `skills/cgg/SKILL.md`; `CLAUDE.md`; and the
  `scripts/benchmark.sh` targets for the five new languages.

### Compatibility / migration

- **To keep the previous behavior: do nothing.** The five new languages
  only add graphs for file types that previously produced none. No
  existing language's nodes or edges change. `.yaml`/`.json` files are
  analyzed only when their root key marks them as an OpenAPI/AsyncAPI
  document.

## [0.2.0] - 2026-06-18

A resolver-precision pass (the `necessary_fixes.md` program) plus four
opt-in output modes. Verified against a 38-language real-world corpus:
**the default graph is a strict superset of the previous one — 0 nodes
and 0 edges lost in any language** (checked at per-call-site,
overload-distinguishing granularity), and faster.

### Performance

Baseline for the series; 0.1.0 predates this CHANGELOG and was not
measured. Dead-code reporting and framework entry points did not exist.

| repo | latency | nodes | edges | entry | dead |
| --- | --- | --- | --- | --- | --- |
| rust-ripgrep | 432 ms | 2,906 | 5,580 | 0 | 0 |
| python-flask | 149 ms | 1,460 | 1,294 | 0 | 0 |
| js-express | 95 ms | 285 | 213 | 0 | 0 |
| go-fzf | 317 ms | 1,615 | 9,991 | 0 | 0 |
| c-jq | 170 ms | 1,119 | 5,463 | 0 | 0 |
| cpp-spdlog | 310 ms | 1,357 | 1,463 | 0 | 0 |
| csharp-serilog | 147 ms | 1,689 | 1,864 | 0 | 0 |
| swift-alamofire | 452 ms | 2,522 | 6,413 | 0 | 0 |
| cpp-nlohmann-json | 934 ms | 5,567 | 6,738 | 0 | 0 |
| **TOTAL** | **3006 ms** | **18,520** | **39,019** | **0** | **0** |

**Caveat on this table:** cgg's `#include` resolution is nondeterministic
in this release (fixed in 0.4.0). `cpp-spdlog`'s edge count varies
1460–1469 across runs of this same binary, so its row — and the totals —
are one draw from a range, not a fixed value.

Measured across a 9-repo, 9-language comparison set. All four releases
built from source and measured together on one machine, interleaved per
repo with a discard warmup and rotated ordering. Reproduce with
`scripts/perf-compare.sh`.

**Latency noise floor is ~1.0–1.5% on the total** — two identical runs
of the same commits differ by that much, so smaller deltas are reported
as flat. Node/edge/entry/finding counts are exact and deterministic.

Zeros mean the feature did not exist in that release, not that it found
nothing. `a→b` marks a value that changed; a single value did not.

### Added

- **Update check.** A best-effort, **opt-out**, once-a-day "newer
  release available?" notice. It runs on a background thread that
  overlaps the analysis, prints a single line to stderr only in an
  interactive terminal, and caches its result in
  `$XDG_CACHE_HOME/cgg/update-check.json` (so the network is hit at most
  once per 24h). It is cgg's *only* network access, never affects the
  graph/output/exit-code, and is disabled by `--no-update-check`,
  `--quiet`, a non-interactive invocation, or `CGG_NO_UPDATE_CHECK` /
  `DO_NOT_TRACK` / `CI`. (Adds cgg's first network dependency, `minreq`
  - rustls — binary stays self-contained, no system OpenSSL.)
- **`--include-external` / `--include-stdlib`** — surface calls into
  third-party / standard-library code as deduplicated leaf "exit nodes"
  (one node per `(language, receiver, name)` symbol; every call site
  collapses onto it with multiplicity). Edges tagged `ext` / `std`.
- **`--dynamic-dispatch`** — for interface/trait dispatch, emit fan-out
  edges from each method *declaration* to every concrete *implementation*
  (one low-confidence edge per impl). The exact call-site → declaration
  edge is always emitted; this flag adds the over-approximated dispatch.
  Edges tagged `dyn`. (Plugin capture wired for Rust; resolver/format
  machinery is language-agnostic.)
- **`--reference-edges`** — when a function is passed *by name* as a
  value (`register(handler)`), emit a reference edge distinct from a
  call edge, repairing the "registered handler looks like dead code"
  distortion. Edges tagged `ref`. (Rust.)
- New `Via` edge kinds (`External`, `Stdlib`, `Reference`) and
  `CallableNode` fields (`synthetic`, `trait_impl_target`), rendered as
  label tags in mermaid (`ext`/`std`/`dyn`/`ref`), edge styles in dot,
  and serialized in json/graphml.
- **Structured unresolved-call audit** — each unresolved record now
  names the resolution *stage* that rejected it
  (`no-candidate-in-file`, `ambiguous-in-file`, `no-candidate-cross-file`,
  …) plus the evidence it had (candidate counts, which name-screen was
  applied). The unresolved population is now sliceable by category for
  regression tracking.

### Changed / Improved (default mode — no flags needed)

- **Toolchain.** Moved to the Rust **2024 edition**; minimum supported
  Rust is now **1.85** (was 1.80). No API changes — a one-line
  match-ergonomics adjustment was the only code impact.
- **Cache format.** `RESOLVER_FORMAT_VERSION` bumped to `2` so stale
  `.cgg-cache` entries from 0.1.x are re-extracted (the new
  function-as-value records and edge kinds need a fresh pass).
- **Owner-qualified disambiguation.** Same-name candidates
  (`Parser::new` vs `Cursor::new`, and `Self::new` inside an impl) are
  now disambiguated by the call's owner qualifier instead of being
  abandoned as ambiguous.
- **Cross-file receiver resolution.** Method calls on a receiver of
  known type now resolve through an `(owner type, method)` index —
  including through import aliases (`use a::b::Engine as Motor`) and
  multi-segment receiver paths. This also made resolution **faster**:
  the index replaces a per-call-site O(callables) scan with an O(1)
  lookup (≈ −40% wall time on method-heavy Kotlin, −33% on Rust).
- **Standard-library name-collision ordering.** A project method whose
  name collides with stdlib vocabulary (`EntityId::len`) is no longer
  siphoned into the stdlib bucket — owner ownership is checked first.

### Fixed

- The summary line's `cross-file` count used a formula that predated
  edge deduplication; it now counts actual inter-file edges of the whole
  analysis and stays consistent with the `edges` total even under
  `--filter`/`-n`.
- A latent subtract-overflow panic in the summary computation
  (surfaced by the new synthetic edges).

### Compatibility / migration

- **To keep the previous behavior: do nothing.** All new behavior is
  either a strictly-additive precision improvement or gated behind an
  opt-in flag. With no new flags, the default graph contains every node
  and edge the previous version produced (verified across 38 languages),
  plus newly-resolved direct edges — nothing is removed or retargeted at
  the unique-edge level.
- **To get the new structural views:** add the opt-in flags above. They
  only *add* tagged edges/nodes. Downstream consumers can include or
  exclude them by the mermaid label tags (`ext`/`std`/`dyn`/`ref`) or by
  the `via` / `confidence` fields in json/graphml.
- **Audit consumers:** the unresolved `reason` field is now a structured
  object (`{"stage": …}`); the deserializer still accepts the old
  free-form string, so existing tooling that only reads other fields is
  unaffected.
