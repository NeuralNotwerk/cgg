# cpp

> Re-checked against 0.17.0 (2026-12-08): a block-scope namespace alias applies only in its block and a suffix several header copies match picks the nearest include root, `high` only for a sole match or sole best ancestor root (0.16.1, §04, §14); `medium` edges carry an `uncertain` cause (§14). `file:line` citations were moved with the code through the 0.15.1→0.17.0 diff; ones marked as drifted before still may be.
>
> Re-checked against 0.15.1 (2026-12-04): embedded-SQL hosts `.sqC`/`.sqx`, the `parse_source` macro rewrite (export/calling-convention macros, `Q_OBJECT`/`GENERATED_BODY()`, `UFUNCTION`/`UPROPERTY`/`Q_INVOKABLE` as attributes), Catch2/doctest `TEST_CASE` bodies as callables, the 27 C++ rules of 0.14.0 (Qt, QtTest, Boost.Test, gRPC C++, ROS 2, JUCE, Arduino, embedded RTOS, …), `Reset_Handler`, gRPC stub clients and the narrowed protobuf link are added; closed and partly closed gaps in §16 are marked. Revised 2026-11-25 against cgg 0.13.3: C++ now has a locals table and function-value references, records `override` and `abstract`, makes base/delegating initializers calls, narrows workspace namespace aliases, types `auto x = f()` locals from declared return types, and has `gtest`/`gtest-fixture`/`libfuzzer` harnesses, `implements-external-contract` evidence and unreachable-region consumption; the affected sections are corrected. `file:line` citations not otherwise revised date from the 0.11.0 audit and may have drifted.

The C++ plugin is `CppPlugin` (`crates/cgg-lang/src/plugins/cpp.rs`, 2,939 lines including inline tests). It parses C++ with the crates.io grammar `tree-sitter-cpp` 0.23 (`Cargo.toml:89`, `tree_sitter_cpp::LANGUAGE`, cpp.rs:45-47). Nothing is vendored.

A single recursive `CppWalker` (cpp.rs:101-862) keeps two stacks:

- a namespace/class `scope` stack;
- a `class_stack` with a parallel `bases` stack.

The walker records:

- function definitions and prototypes, including out-of-line `Class::method` bodies;
- field and local types;
- type aliases, namespace aliases and object-like macros;
- `#include` directives;
- call sites, `new` expressions and member-pointer tables.

It also runs the shared registrar-argument capture for registration calls. After the walk, `extract` (cpp.rs:49-83) runs `c_values::collect` when reference sites are on (function values, `data_members`, `type_names`), `c_macro::scan_invocations`, the unreachable-region scan under `--dead-code`, and `preproc::mark` (preprocessor branches). Parameters and locals come from the shared `locals::collect_c` pass.

The plugin declares the signals `attributes`, `unreachable` and `impls` (cpp.rs:36-43). It does **not** declare `visibility`, `exports`, `test_defs`, `value_refs` or `dyn_uses`. There is no `resolver_kind` override, so resolution uses the generic pipeline.

C++ shares several passes with C and Objective-C (the "C family", `cgg_core::lang_family`, lang_family.rs:28):

- **Macro expansion:** `c_macro.rs`, run for C and C++ only (cgg/src/lib.rs:885-890).
- **Prototype/body unification:** `cpp::unify_declarations`, which runs over C, C++ and Obj-C (cgg/src/lib.rs:892).
- **Include-closure resolution:** in `cross_file.rs`.

C++-specific resolver branches:

- `cross_file.rs`: `cpp_virtual_dispatch` at 2920, the untyped-receiver fallback at 2524, the `several` typed-call rule at 6153, and the include-declared external escape at 5347.
- `intra_file.rs`: class-first bare lookup at 449, and the scope-qualified rule at 524.
- `heads.rs`: `cpp_scopes` at 168/194, namespace aliases at 625, and the external-namespace refusal at 694.
- `type_hints.rs`: the type-alias index at 121, member chains at 579, macros and aliases at 640, and the untyped fallback at 933.

Fixtures cited below live under `<scratch>/parity/cpp/` (f1 … f14). Each was run with `target/release/cgg` 0.11.0 using `-t json -o FILE` and dumped with `show.py` in the same directory.

## 01. Detection & parsing

**Supported:**

- **Extensions:** `.cc .cpp .cxx .C .hpp .hh .hxx`, plus the embedded-SQL hosts `.sqC`/`.sqx`, whose `EXEC SQL` statements are blanked before parsing (cpp.rs:34-36, 49-60). The detect.rs test table maps `j.cpp` and `k.cc` to cpp (detect.rs:688-689). In fixture f11, `x.cc` was detected as `extension:.cc`.
- **`.h` disambiguation** (`header_verdict`, detect.rs:382). `.h` belongs to the C plugin (c.rs:25-27), but a `.h` is re-assigned to cpp in two cases:
  - **Content sniff** (`has_cpp_content`, detect.rs), over the first 256 KiB with comments and strings stripped. In a header a C compiler also reads code from, what only a C++ or GPU compiler reads (`#ifdef __cplusplus`, `__CUDACC__`) counts only in the first 8 KiB, and only when it opens a namespace, a template, a class with a base, an access specifier or a virtual member (`defines_cpp`). The triggers are:
    - a raw string `R"(`;
    - a C++ standard-library include (`<vector>`, or any `<…++…>`; the list is `CPP_STDLIB_HEADERS`);
    - a struct or class with a member function, constructor, destructor, static member, access specifier or base; a reference or defaulted parameter; an `operator` function; `class X;` (`header_sniff::declares_cpp`);
    - `#ifndef __cplusplus` / `#error`;
    - `namespace`;
    - `template <`;
    - `enum class`;
    - a base clause;
    - an access specifier;
    - `using`;
    - `constexpr` or `noexcept`;
    - any `::`;
    - a `virtual` member.

    `extern "C"` is deliberately not a trigger. In fixture f11, `cls.h` (`class Foo { public: virtual void x(); };`) was detected as `header-content:cpp`.
  - **Sibling heuristic:** a same-stem `.cpp/.cc/.cxx/.hpp/.hh/.hxx/.C` file in the same directory (detect.rs:236-254). In fixture f11, `x.h` next to `x.cc` was detected as `header-heuristic:cpp`, and `plain.h` was detected as `header-heuristic:c`.
  - Tests: `header_disambiguation_prefers_cpp_when_sibling_exists` (cgg/tests/detect.rs:88), and the detect.rs unit tests at 742-1060.
- **Shebangs:** none, because `shebangs()` is not overridden.
- **Re-parse/fallback:** no `#if` blanking (unlike C#). Since 0.14.0 `parse_source` hands the grammar a same-length rewrite (`c_family::parse_rewrite(src, true)`, c_family.rs:323): an export macro in a class head (`class MYLIB_API Win : public QObject`), a calling-convention macro (`void* JUCE_CALLTYPE createPlugin()`) and a bare class-body `Q_OBJECT`/`GENERATED_BODY()` line are blanked, and a `;` is written after a member macro with arguments (`UFUNCTION(…)`); extraction reads the original bytes. Fixture (0.15.1): `Win::onClick`/`Win::wire` keep their class, `createPlugin` is extracted, and `AMy::Fire`/`AMy::Tick` are both extracted after `GENERATED_BODY()`. A file with syntax errors is still extracted (`parse_status: error`). The plugin also cleans up error recovery locally:
  - `clean_qualified` (cpp.rs:542) drops a return type or macro that the grammar folded into a qualified declarator name. Test: `a_recovered_return_type_is_not_a_scope_of_the_name` (cpp.rs:2164).
  - `try_record_prototype` refuses a "declaration" whose text contains `{` before the declarator. This is the macro-prefixed method body case (cpp.rs:594-619). Test: `a_macro_prefixed_method_body_mints_no_phantom_prototype` (cpp.rs:2254).
  - A block-scope `declaration` is never a prototype. This is the most-vexing-parse case `std::ifstream info(path);` (cpp.rs:609). Test: `a_local_constructed_with_arguments_is_not_a_prototype` (cpp.rs:2148).
- **Depth skip:** shared by all languages. A tree deeper than `MAX_TREE_DEPTH` (4,000) is skipped as `too-deep` (cgg/src/lib.rs, `cgg_lang::exceeds_depth`).
- **Minified/long-line handling:** `max_line_bytes` is not overridden. The generic rule that skips locals on lines over 2,000 bytes applies to the C++ locals table (`locals::collect_c`, §07).
- **`vendor/` and other deny-list directories** are skipped by cgg-walk, as for every language.

**Not supported:**

- **CUDA files are not detected.** `.cu` and `.cuh` are not detected. In fixture f8, `cu/k.cu` was skipped as `unknown-extension`. This holds even though the `cuda` framework rule exists, and a frameworks unit test builds facts for `k.cu` (frameworks/mod.rs:3096). In practice CUDA kernels are only seen in `.cpp`/`.cc`/`.h` files.
- **Template/inline includes and other C++ extensions are not detected:** `.inl`, `.tpp`, `.ipp`, `.ino` (Arduino) and `.c++`. In fixture f11 all four test files were skipped as `unknown-extension`. A grep of crates/ for these extensions finds none.
- **`.mm` (Objective-C++)** belongs to the objc plugin (objc.rs:15-17), not cpp.
- **No preprocessor evaluation.** Every `#if`/`#ifdef` branch is parsed:
  - Fixture f11: the `#if 0 … void disabled() {} … #endif` body is extracted as a callable.
  - Fixture f7c: both `impl()` copies under `#ifdef/#else` are extracted, and a call to `impl()` binds both at medium (re-checked 2026-11-25, `lang-docs/cpp/f3`). C++ binds such a same-file set as an overload set; the C/ObjC `preproc_branches` rule (WS36) does not apply, though `preproc::mark` records the branches for C++ too.

## 02. Callables extracted

**How names are formed.** A qualified name (QN) is the open `scope` stack (namespaces, then classes) joined by `::`, plus the name (`qn`/`qualified_name`, cpp.rs:127-133, 365-381):

- An out-of-line declarator that already spells the scope (`math::Calc::add` inside `namespace math`) is not prefixed twice (cpp.rs:375-380). Test: `out_of_line_inside_namespace_matches_the_class` (cpp.rs:2311).
- An anonymous namespace becomes the segment `(anonymous)` (cpp.rs:147-153). Test: `anonymous_namespace_is_its_own_scope` (cpp.rs:2651).
- An unnamed class or struct pushes no scope (cpp.rs:170-174).

**Variants.** A definition's variant (cpp.rs:383-461) is one of:

- `Constructor`: the name equals the enclosing class, or the immediate qualifier.
- `Destructor`: `~X`.
- `InherentMethod`: a `field_identifier`, a qualified name, or an operator.
- `FreeFunction`: an `identifier` declared at global scope.
- **Important:** an `identifier` declared inside a namespace becomes `InherentMethod`, because the scope is not empty (cpp.rs:397-403). Namespace-level free functions are therefore emitted with kind `method`. Fixture f1: `app::detail::helper`, `app::free_fn` and `app::(anonymous)::anon_fn` all have kind `method`, while global `main` has kind `function`.

**Attributes.** Each definition carries:

- the CUDA qualifiers `__global__`/`__device__`/`__host__`, matched on the declaration head only (`cuda_qualifiers`, cpp.rs:2719-2735; test `kernel_qualifier_is_captured_from_the_declaration_head`);
- `virtual`, when the definition has a `virtual` token or a pure-virtual clause (`is_virtual_method`);
- `abstract` for a pure virtual (`= 0`, WS22), and `override` for an `override`/`final` specifier (`attrs::with_override_marker`, WS20; copied from the in-class declaration onto an out-of-class body). Fixture `lang-docs/cpp/f1` (2026-11-25): `Vec::draw` has `['virtual', 'abstract']`, `Derived::draw` has `['override']`;
- the Unreal/Qt member macros `UFUNCTION(…)`, `UPROPERTY(…)` and `Q_INVOKABLE` written before a member (0.14.0), and a function-defining macro's invocation text (`TEST_CASE("…")`). Fixture (0.15.1): `Win::wire ['Q_INVOKABLE']`, `AMy::Fire [… 'UFUNCTION(BlueprintCallable)']`, `TEST_CASE_at_13 ['TEST_CASE("does things")']`. (`AMy::Fire` also picks up `GENERATED_BODY()` as an attribute, which looks unintended.)

Its `base_types` are the enclosing class's bases (cpp.rs:340-355). `visibility` is always empty (cpp.rs:350).

**Supported shapes:**

- **Global free function.** `int main() {}` is a `function`. Fixture f1.
- **Namespace function.** `namespace app { int free_fn(){} }` becomes `app::free_fn`, with kind `method` as noted above. Fixture f1. Test: `namespace_qualified_names` (cpp.rs:2186).
- **In-class method.** `void draw() const {}` becomes `app::Widget::draw`. Fixture f1.
- **Constructor and destructor**, in-class or out-of-line, including a pointer return such as `int *Robot::foo()`. Tests: `class_method_and_constructor` (cpp.rs:2202) and `out_of_line_constructor_destructor_and_pointer_return` (cpp.rs:2348). Fixture f1 extracted `Widget::Widget` ×2 and `Widget::~Widget`.
- **`= default` and `= delete`** count as definitions: `has_body` is set (cpp.rs:322-329). Fixture f13: `Vec(const Vec&) = delete;` becomes a `constructor` node.
- **Pure virtual** `virtual void paint() = 0;` becomes a node tagged `virtual` and `abstract` with `has_body=false`, so a later body can absorb it.
- **Out-of-line member.** For `void Engine::start(int n) {}`, the simple name is the last segment and the QN is the declarator text (`qualified_fn_info`, cpp.rs:506). Test: `out_of_line_simple_name_is_the_method` (cpp.rs:2297). Fixture f3.
- **Nested class member**, in-class (`Widget::Inner::run`, fixture f1) or out-of-line (`void Vec::Inner::f()`, fixture f13).
- **Static member function.** `static Widget make()` is an `InherentMethod`; there is no `StaticMethod` variant for C++. Fixture f1.
- **Operator overloads, in-class or out-of-line:** `operator()`, `operator+=` and `Vec Vec::operator+(…) const` become `Widget::operator()` and similar (`operator_name`, cpp.rs:417-419). Fixtures f1 and f13.
- **Function templates and member templates.** The template parameters are not part of the name: `tmax` and `Widget::conv` (`template_declaration` is walked through, cpp.rs:183-187). Fixture f1.
- **Out-of-line members of class templates.** `template<class T> void Box<T>::put(T)` gets the QN `Box<T>::put`, keeping the template arguments. `unify_declarations` strips them to match the in-class prototype (`strip_template_args`, cpp.rs:1473-1487). Test: `cpp_template_member_prototype_unifies_with_its_out_of_line_body` (cgg/tests/resolve.rs:1018). Fixture f13: `Box<T>::put`, `Box<int>::get`.
- **Prototypes.** A `declaration` or `field_declaration` with a function declarator becomes a `has_body=false` node (cpp.rs:594-629). Fixture f10: `extern "C" int asm_func(int);` stays a node, because no body exists.
- **Prototype/body unification** (`unify_declarations`, cpp.rs:1648) runs across C, C++ and Obj-C files. The key is the template-stripped QN plus an `overload_key`: the normalized parameter list and cv/ref qualifiers, with names, defaults, comments, `std::` and array/pointer differences removed (cpp.rs:1490-1776).
  - A prototype is dropped when a body with that key exists.
  - `virtual` and the bases are copied onto the body.
  - The header keeps its claim to the name for `#include` reachability (`unified_decls`).
  - Tests: `prototype_is_dropped_when_the_body_is_in_another_file` (cpp.rs:2662), `enum_comments_and_array_parameters_still_match` (2351), `cv_qualified_unnamed_type_matches_the_named_body` (2373), `std_qualification_and_array_parameters_match_the_body` (2407), `overloads_and_anonymous_bodies_are_not_merged_away` (2429), `c_header_prototype_is_unified_with_cpp_body` (2566) and `unify_copies_virtual_and_bases_onto_the_body` (2286). Fixture f3: `Engine::start`/`stop`/`util` exist only as bodies.
- **Overloads.** Each overload is its own node; nothing merges them. Fixture f6: `Log::write` ×3 and `f` ×2.
- **Function-like `#define`** becomes a `FreeFunction` node tagged `macro` (cpp.rs:631-660). Fixture f7b: `DEF_GETTER` has `attrs=['macro']`.
- **Macro-generated definitions** are tagged `macro:<NAME>` (see §08). Fixture f7b: `get_a`, `Panel::get_b`, `Panel::on_click` and `ns::on_key`.
- **Synthetic framework entries** are listed in §10.

**Not supported or partial:**

- **Lambdas are never callables.** `cpp.rs` has no `lambda_expression` arm. Calls inside a lambda are attributed to the enclosing function: in fixture f2, `[p]() { p->area(); }` produced the edge `calls -> Shape::area`. A call through a lambda-holding local (`auto process = []{}; process();`) is now `shadowed-by-local` (§07).
- **Conversion operators are not extracted.** `operator bool() const {…}` and `explicit operator bool()` are both missing from fixtures f1 and f13. The `operator_cast` arm (cpp.rs:417) is never reached. The probable, unverified, cause is that the grammar does not nest `operator_cast` in a `function_declarator`, so `unwrap_function_declarator` (cpp.rs:902-935) returns `None`.
- **Explicit full specialization of a free function template** (`template <> int tmax<int>(int, int)`) is not extracted, because the declarator is a `template_function`, which `fn_info_from_declarator` does not handle. Fixture f1 has only one `tmax` node. A class-member specialization written with a qualified name does work (fixture f13: `Box<int>::get`).
- **Inline `friend` functions get the class as owner.** `friend void swap(Widget&, Widget&) {}` becomes `app::Widget::swap`, a method, although it is a namespace-level function (fixture f1). A friend declaration with an out-of-class body is never unified:
  - Fixture f13: `friend bool operator==(…)` gives a prototype node `Vec::operator==`.
  - The body is the separate node `operator==`.
- **Variant gaps.** There is no `StaticMethod` or `Property` variant. (Pure virtuals are tagged `abstract` since 0.11.1, so the abstract-candidate narrowing of duck fan-out applies.)
- **Function-pointer fields and variables** are not callables, by design. Test: `function_pointer_field_is_not_a_callable` (cpp.rs:2382).
- **Inheriting constructors** (`using Vec::Vec;`) produce no record (fixture f13).
- **gtest tests share one QN.** gtest `TEST(Suite, Name)` parses as a function named `TEST`/`TEST_F` (fixture `lang-docs/cpp/f2`, 2026-11-25: nodes `TEST`, `TEST_F`; re-confirmed 0.15.1), so every gtest test shares one QN per macro; they are entered by the `gtest` harness (§11). Catch2/doctest `TEST_CASE("…")`, `SCENARIO`, `TEST_CASE_METHOD`, `TEST_CASE_TEMPLATE` and `TEST_CASE_FIXTURE` bodies are callables `TEST_CASE_at_<line>` (and kin) since 0.14.0, through `C_FN_DEFINING_MACROS` (fixture (0.15.1): `TEST_CASE_at_13 → helper` high). Catch2 `TEMPLATE_TEST_CASE` is not read.
- ~~**Qt `slots:` sections are lost.**~~ Fixed in 0.14.0: the bare `Q_OBJECT` line is blanked before parsing. Fixture (0.15.1, `Q_OBJECT` + `public slots: void onClick()`): `Win::onClick` is extracted and `Win::wire → Win::onClick` is high.

## 03. Call-site forms

`record_call` (cpp.rs:1043) emits one `RefRecord` per `call_expression`. Every call records `arity`, the argument count (cpp.rs:824-827). Test: `calls_record_their_argument_count` (cpp.rs:3035).

**Supported:**

- **Bare call.** `bare();` has the name `bare` and an empty receiver. Fixture f2, L25: `calls -> geo::bare`, high.
- **Scope-qualified call.** For `geo::bare()`, `ns::A<int>::f<float>()` and `Type::f()`, `split_qualified` splits the call by tree nodes into a scope receiver and a bare name, and sets `path_receiver=true` (cpp.rs:798-801, 817, 976-999). Tests: `qualified_call_expression` (cpp.rs:2246), `qualified_calls_are_path_receivers_and_aliases_are_recorded` (2601) and `qualified_calls_without_template_arguments_are_unchanged` (2676). Fixture f2, L26: high.
- **Explicit template arguments.** `gen<int>(1)`, `geo::gen<float>()`, `v.tm<int>()` and `v.template tm<int>()` are recorded under the bare name (`callee_name`, cpp.rs:1263). Test: `template_arguments_are_stripped_from_callee_names` (cpp.rs:2986). Fixture f2, L28/L29/L39/L40: all high.
- **Member calls** `p->area()`, `r.area()` and `v.area()` (`field_expression`). `->` sets `RefRecord::arrow` (cpp.rs:755-758). Tests: `field_expression_call` (cpp.rs:2284) and `an_arrow_call_is_marked` (2144). Fixture f2, L30-32: high.
- **Receiver shapes peeled by `crate::receiver::peel("cpp", …)`** (cpp.rs:771-787):
  - Parentheses, and `(*p).m()`, which sets `deref`, so the call reads as `->`.
  - Casts: `static_cast/dynamic_cast/reinterpret_cast/const_cast` (`CAST_INTRINSICS`, stdlib.rs:35-44), and C casts `((Pump*)x)->m()`.
  - Construction by call: `Foo().m()`, because cpp is in `constructs_by_call` (receiver.rs:46-51).
  - Brace construction: `Foo{}.m()`.

  Each of these sets `typed_receiver`. Fixture f2, L33/L36/L37/L38: high. Fixture f4, L27-28: high.
- **Explicit base-qualified member call.** `this->Base::Close()` has the name `Close` and the receiver `Base` (cpp.rs:791-797). Fixture f5: `this->Mid::draw()` gives `Leaf::draw -> Mid::draw`, high.
- **Chained calls** `p->self()->area()` and `p->get().spin()`: the inner call resolves. The outer call is either fanned out by name at medium (fixture f2, L34; fixture f4, L24) or left unresolved (fixture f2, L35: `Shape::build().area()` is unresolved, `candidates-in-other-files`). Method return types are not used to type a chained receiver (see §05).
- **`new T(args)`** becomes a reference to `T` with arity (`record_new`, cpp.rs:724-742). It binds the constructor, arity-narrowed. Fixture f2, L41: `new Shape(2)` reaches `Shape::Shape(int)`, high.
- **Construction by declaration.** `lib::Engine e;`, `Panel p(1);`, `Panel p{1};` and `static Panel p;` reach the constructor that takes the arguments, `high` when one does (`cpp_construct.rs`); several overloads of one arity are each `medium`. Not read: `T y();` (a function), pointers, references, `extern`, class members, arrays, `T x = …;` and a constructor the compiler generates. Test: `a_declaration_of_a_class_object_calls_its_constructor`.
- **Construction by call.** `Widget(1)` binds the constructors by arity (fixture f1, L12: both one-argument constructors at medium). Fixture f2, L36: `Shape()` binds the zero-argument constructor, high.
- **Indexed member-pointer call** `(m->*table[i])(…)` is recorded as the name `->*` with the table as receiver (cpp.rs:746-754, 1033-1070). `&Type::method` inside a table initializer is recorded as a `MemberPtrTake` (cpp.rs:835-861). These are consumed only by `cpp_virtual_dispatch` (§06). Tests: `member_pointer_table_and_indexed_call_are_recorded` (cpp.rs:2602) and `cpp_member_pointer_table_reaches_overrides` (cgg/tests/resolve.rs:1419).
- **Registrar arguments.** The callee text of every call is passed to `registrar::capture` (cpp.rs:289-294), which is gated on the call's last segment being a registrar verb of some rule (registrar.rs:424-440). Identifier arguments then become value references. For C++ the verbs come from `aws-lambda` (`run_handler`), `cpp-callbacks`, `glib-signals`, `zephyr`, `redis-module`, `sqlite-ext`, `esp-idf` and `freertos` (§10). An argument written `&f`, cast, or wrapped in an ALL-CAPS cast macro (`G_CALLBACK(f)`) is captured. With `--reference-edges` these show as `?ref` edges (fixture f8, `src/app.cpp`: six `-->|?ref|` arrows).
- **Base and delegating member initializers (WS21).** `D() : Base(1)` and `D(int) : D()` are recorded as constructor delegation (receiver `super`, or the class's own name) and resolve through the base chain, limited to constructors; a miss for a constructor name is refused rather than name-matched. Fixture `lang-docs/cpp/f1` (2026-11-25): `Derived() : Vec(1), n_(0)` gives `Derived::Derived → Vec::Vec` high, and `n_(0)` leaves no record.
- **Function values (WS26/WS27).** Under `--reference-edges` or `--dead-code`, `c_values.rs` records function names in arguments (not registrar verbs or ALL-CAPS macro-style callees), initializer lists, initializer and assignment values and returns, through `&`, casts and `?:`, qualified only behind `&` (`&Class::m`), as `value_ref` records. Names a C++ parameter or local in scope binds are pruned (locals table, plus parameters over the whole function), and a name followed by `::` or `(` is never a value. Fixture `lang-docs/cpp/f1`: `run_all(callee_value)`, `void (*fp)() = &only_by_ptr;` and `caller(handler)` give `via: reference` edges at high.
- **Calls inside macro arguments** are ordinary `call_expression`s and are recorded (fixture f7: `SQUARE(2)` binds the `SQUARE` macro node).
- **Calls at namespace/global scope** in initializers (`int g_init = compute();`) are recorded with no enclosing callable. They feed the `toplevel:invocation` dead-code root (fixture f13).

**Not supported:**

- **Global-qualified `::geo::bare()` is unresolved.** The receiver is `::geo`. Fixture f2, L27: `candidates-in-other-files`, and also in the external bucket.
- **Operator expressions are not call sites.** `v + r` and `a == b` produce no reference, so `operator+` is never called (fixture f2, L47).
- **Call operator on an object.** `v(5)`, where `v` has `operator()`, is recorded as a bare call to `v` and goes to `external` (fixture f2, L48). C++ has no `call_operator_names` step.
- **Calling through a function-pointer variable** (`f()`, `fn()`, `lam()`) is `shadowed-by-local` when the name is a parameter or local (§07); otherwise it goes to `external`.
- **Data-member initializers** (`n_(0)`) are not calls and leave no record. (Base and delegating initializers are calls since WS21; see Supported.)
- **`std::make_unique<T>()`/`make_shared<T>()`** go to the stdlib bucket only, with no constructor edge (fixtures f2 and f4).
- **CUDA launches** `k<<<a,b>>>(…)` parse as comparisons and produce no edge. This is why `__global__` is a root (cpp.rs:2706-2718; rules.rs:1381-1384).
- **Paren-less calls** do not exist in C++.

## 04. Imports & module resolution

**Supported:**

- **`#include "x.h"`** becomes an import of kind `include` (cpp.rs:685-705). Test: `include_directive_captured` (cpp.rs:2823). The cross-file resolver follows the transitive include closure to depth 8 (`collect_include_defs`, cross_file.rs:~1790-1805). Fixture f3: `main.cpp` includes `lib/engine.hpp`, and `e.start(1)` gives `Engine::start`, high (`cross-file:imports`).
- **Several header copies matching one include path** (0.16.1): a suffix several files share picks one copy by include root, as in C (`nearest_include_root`, cross_file.rs; see c.md §04): production before test and mock copies, a shared copy before another program's private one, an ancestor root of the includer's directory (nearest first), then the fewest directories climbed and descended. Only a sole match or a sole best ancestor root is `high`; any other pick, and anything reached only through it, is `medium` (`uncertain: shared-include`).
- **`#include <x.h>`** becomes kind `system-include` (cpp.rs:706-721). It is followed only when it is not a platform header (`is_platform_header`). This handles `-I` layouts such as `<spdlog/spdlog.h>` (cross_file.rs:1962-1980). System includes are also the detection input for framework rules (§10).
- **Include-closure scoping.** When several family callables carry the name, a call bound through the include closure reaches only copies in the calling file or its closure files (`c_include_copies`, cross_file.rs:9612; used at 5717-5735). C++ files reach C definitions through an included C header (cross-language within the family, lookup retry under `language_family`, cross_file.rs:8427-8433). Tests: `cpp_file_resolves_call_to_c_definition_via_include` (cross_file.rs:13872), `cpp_include_does_not_import_every_c_function` (11004), `cpp_header_declaration_merged_into_a_body_elsewhere_still_binds_through_include` (cgg/tests/resolve.rs:904) and `cpp_free_function_declared_in_several_programs_binds_to_its_own_declaration` (resolve.rs:934).
- **Namespace aliases.** `namespace fs = std::filesystem;` becomes an import of kind `namespace-alias`. `heads.rs` reads it to expand the head of a qualified receiver before the external check. Fixture f3: `fs::exists` is `external`. Since 0.16.1 a namespace alias declared in a function or block applies only there: `void a() { namespace x = aa::m; x::f(); }` and `void b() { namespace x = bb::n; x::f(); }` bind `aa::m::f` and `bb::n::f` at high, and a third function's `x::f()` binds neither (row `cpp` of `crates/cgg/tests/scoped_imports.rs`; fixture `docs-fx/a/cpp/f1`). `#include` itself is textual and never scoped. Since 0.13.2 an alias of a workspace namespace is rewritten like a Rust `use … as`, so the call binds only that namespace's function (`lookup_in_language`). Fixture `lang-docs/cpp/f1` (2026-11-25): `namespace bl = lib; bl::util(4)` binds only `lib::util`, high; the unrelated global `util` in `other/unrelated.cpp` gets no edge. Under `--externals` (0.17.1) an alias binds its name and is attributed to its top namespace: `namespace hn = hwy::HWY_NAMESPACE; hn::Load(1)` is the third-party library `hwy` (fixture `target/scratch/fx0171docs/cppx`), a `std` alias stays the standard library even in a tree that opens `namespace std`, and an alias is the tree's only when its definitions open that namespace (a directory named like it no longer counts). Through 0.17.0 the alias was filed as a third-party header and `x::f()` reported under a library named `x`.
- **Type aliases.** `using X = T<…>;` and `typedef T X;` (plain name only) are recorded as `type_aliases` (cpp.rs:236-266) and used for typing (§05). They also add names to the workspace scope vocabulary (heads.rs:175-179).
- **External-namespace refusal** (`external_head`, heads.rs:795). cpp is in the language list. A path receiver whose scope segments the tree never declares is recorded as `external-module`. The declared scopes come from callable QNs that are true scope paths, field owners and type aliases (`cpp_scopes`, heads.rs:171-222). Fixture f3: `boost::split` is `external`. Tests: `cpp_namespace_declared_nowhere_is_external` (cross_file.rs:14831) and `cpp_macro_namespace_member_reached_through_an_include_is_kept` (11561).
- **Escape for macro-opened namespaces.** A namespace opened through a macro (`namespace KWSYS_NAMESPACE {`) whose member is declared by the include closure keeps the pre-refusal reading (`declared_by_include`, cross_file.rs:6421-6427).
- **Bare calls are never refused as external** in C++ (heads.rs:707-709: `lang == "cpp"` returns `None` for an empty receiver).
- **Scope-qualified binding (intra-file).** `ns::f()` binds only to a definition declared in exactly that scope path, with anonymous namespaces transparent, or to the constructor `ns::K::K`. It never binds to a member of a class inside the scope (intra_file.rs:518-578). Tests: `cpp_scope_qualified_call_needs_a_scope_path_target` (intra_file.rs:2540) and `cpp_scope_qualified_call_reads_the_real_scope` (1787).
- **QN carries the module.** C++ QNs are anchored for exact multi-segment lookup (`qn_carries_module`, cross_file.rs:6455), and `unique_owner_names` keys C++ owners by QN path (cross_file.rs:6065).

**Not supported or partial:**

- **`using namespace X;` and `using X::f;`** are not imports: `FileFacts::cpp_using` keeps each with the namespace, class or block it is written in, and `cpp_scope.rs` applies it there, same-file and cross-file. Two directives that bring one name leave the call `medium`. Tests: `cpp_classes.rs`. Fixture f2, L25: `bare()` under `using namespace geo` binds `geo::bare`, high, because only one exists. Fixture f3: `using lib::util; util(3)` binds `lib::util`, high.
- **Calls are not limited to the include closure when nothing in the closure declares the name.** Fixture f3: `unrelated()` binds `other/unrelated.cpp::unrelated` at medium, although `main.cpp` never includes it.
- **Not applicable:** `FileFacts::packages`, manifest reading (no CMake/compile_commands/`conanfile`/vcpkg) and `not-in-imported-module` (`modules.rs` has no C++ branch). The cmake plugin is a separate language.
- **C++20 modules** (`import foo;`, `export module`) are not handled (no arm in cpp.rs).

## 05. Type inference & receiver typing

**Supported:**

- **Parameters.** Parameter types are parsed from `signature_hint` (`collect_param_types`, type_hints.rs:1423+). Pointer and reference parameters use the nominal type: in `const Pump& p`, `Pump* pp`, `Motor m`, the receiver type is the class. Test: `cpp_pointer_and_reference_params_use_the_nominal_type` (type_hints.rs:5488). Fixture f4, L7-12: all high.
- **Locals and fields.** `record_local`/`record_field` (cpp.rs:513-581) record `nominal_type`. That is the last scope segment with template arguments, cv, `typename`, `*` and `&` stripped, and **only capitalised names** (cpp.rs:1217-1228). `int`, `string` and `vector` are therefore never types. Locals are scoped by `scope_byte`, and C++ locals are looked up per call site (CLAUDE.md, type_hints step 1). Tests: `local_variable_and_field_types_are_recorded` (cpp.rs:2395), `cpp_typed_local_and_field_chain_resolve` (cgg/tests/resolve.rs:695) and `cpp_same_local_name_in_two_functions_keeps_each_type` (628). Fixture f4, L15-16: high.
- **Template pointee.** For `std::unique_ptr<Motor> um`, `shared_ptr<const Motor>` and `sk_sp<T>`, the variable is its own template type (`unique_ptr`, which is dropped as lowercase) and also has `name#deref`, set to the first type argument, used only for `->` calls (`pointee_type`, cpp.rs:1540; `DEREF_SUFFIX`). Test: `a_template_field_or_local_is_its_own_type_and_derefs_to_its_argument` (cpp.rs:2453). Fixture f4: `um->spin()` and `p->sm->spin()` are high.
- **Field chains.** In `p->motor->spin()` and `this->x->y()`, each segment is typed through `FileFacts::field_types`, run-wide (`member_chain_type`, type_hints.rs:577-589). Test: `cpp_field_chain_rewrites_to_the_field_type` (type_hints.rs:5527). Fixture f4, L22-23: high.
- **Object-like macros.** `#define THEKERNEL Kernel::inst` is recorded as a `macro_alias` (cpp.rs:662-683). The receiver `THEKERNEL->pump->spin()` is expanded and typed (type_hints.rs:638-648). Tests: `object_like_macros_and_static_fields_are_recorded` (cpp.rs:2499), `cpp_object_like_macros_type_as_their_expansion` (type_hints.rs:5657) and `cpp_object_like_macro_receivers_resolve` (resolve.rs:804). Fixture f4, L25: high.
- **Type aliases.** `using MotorAlias = Motor;` and `typedef Pump PumpT;` are resolved run-wide, first definition wins, chains up to 8, with builtins dropped (`type_alias_index`, type_hints.rs:447; rewrite at 928-931). Test: `cpp_receiver_typed_through_an_alias_reaches_the_aliased_class` (resolve.rs:963). Fixture f4, L11-12: high.
- **Casts and constructions** as receivers are covered in §03.
- **Untyped fallback.** A C++ typed receiver whose owner lookup finds nothing is retried with the receiver as written, at medium (`untyped_receivers`, type_hints.rs:936-946; cross_file.rs:2712-2754). Test: `cpp_typed_receiver_with_no_known_class_falls_back_to_the_untyped_guess` (resolve.rs:991).
- **Generic parameter types.** A generic parameter is its outer type (`Map<String, Handler> h` → `Map`), and the parameter list is located structurally, skipping `__attribute__((…))` and `decltype(…)` (CHANGELOG.md:340-351).

**Not supported:**

- **`auto` locals are typed only from a bare call's declared return type.** C++ is in `TYPE_FIRST_RETURN_LANGS` (type_hints.rs:4539): the type in front of a function's name types a bare-call receiver (`make().work()`) and a local assigned from one, when every definition of the name agrees. Fixture `lang-docs/cpp/f1` (2026-11-25): `auto a = make_motor(); a.spin()` binds only `Motor::spin`, high. Still untyped (fixture `lang-docs/cpp/f3`): `auto b = Motor(); b.spin()` and `auto c = std::make_shared<Pump>(); c->spin()` fan out to both `Motor::spin` and `Pump::spin` at medium.
- **Method return types are not used for chained calls** (`lang-docs/cpp/f1`: `h->get().spin()` fans out to both `spin`s at medium).
- **Container elements and range-for variables are untyped.** In fixture f4, `v[0].spin()` and `for (auto& x : v) x.spin()` both fan out (L20-21).
- **Static-field receivers through a path** are unresolved. Fixture f4, L26: `Kernel::inst->pump->spin()` is unresolved, though the macro spelling of the same chain resolves.
- **Template parameter receivers** (`static_cast<D*>(this)->impl()`, CRTP) are unresolved (fixture f5, L18: `impl` with receiver `D`).
- **Not applicable to C++:** `declared_type` nullability, maybe-wrappers, scoped closure parameter types (`closure_types.rs`), implicit receivers and `weak_receiver_type`. The plugin sets none of them.

## 06. Inheritance, dispatch & overloading

**Supported:**

- **Bases.** `base_class_clause` is read through `attrs::base_types` (cpp.rs:163; attrs.rs:173) onto every method's `base_types`. Test: `bases_and_virtual_are_recorded_on_methods` (cpp.rs:2559).
- **Inherited members through a typed receiver.** `l->plain()`, where `Leaf : Mid : Base`, gives `Base::plain`, high (fixture f5, L24-25). This uses the base-chain retry (`resolve_via_bases`, CLAUDE.md step 3).
- **Bare call inside a member.** The enclosing class is searched first (intra_file.rs:443-473); this is the C++ unqualified-lookup rule. Test: `cpp_bare_call_in_a_member_prefers_the_enclosing_class` (resolve.rs:1084). Fixture f11: `S::run(){ process(); }` gives `S::process`, high, over the global `process`. Inherited bare calls also work: in fixture f5, `plain()` inside `Leaf::tick` gives `Base::plain`, high. `cpp_scope.rs` does the lookup for both passes in one order (block `using`s, class, bases, enclosing class, enclosing namespaces with their `using`s) before the fan-out cap; `::f()` starts at the global scope, and an inherited member hides a function of the caller's file. Tests: `cpp_classes.rs`.
- **Explicit base call.** `Base::draw()` and `this->Mid::draw()` reach exactly that class (fixture f5, L10/L15: high).
- **Virtual dispatch** (`cpp_virtual_dispatch`, cross_file.rs:3779, resolver `cross-file:cpp-virtual`). For each resolved edge whose target slot is virtual (declared `virtual` anywhere up the base chain, depth 8), the pass adds a `Via::Dynamic` low edge to every same-named override below the owner, uncapped. Destructors and constructors are excluded.
  - It runs **only under `--dynamic-dispatch`**, which `--dead-code` forces on (cross_file.rs:3179-3185).
  - Note: the function's doc comment (now cross_file.rs:3768-3778) still says the edges "stay in the default graph". That is stale against the gate at 3366-3368.
  - Tests: `cpp_virtual_call_reaches_overrides` (resolve.rs:1172), `cpp_virtual_overrides_are_not_capped` (1089), `cpp_non_virtual_call_does_not_fan_out_to_overrides` (1139), `cpp_typed_derived_pointer_does_not_reach_sibling_overrides` (1194) and `cpp_virtual_dyn_edges_are_opt_in_behind_dynamic_dispatch` (1244).
  - Fixture f5 with `--dynamic-dispatch`: `use -> Mid::draw/Leaf::draw` and `use -> Mid::tick/Leaf::tick` are low dynamic.
- **Member-pointer tables.** `(m->*table[i])()` reaches every `&Type::m` in `table`, plus their overrides (same pass). Test: `cpp_member_pointer_table_reaches_overrides`.
- **Arity-based overload narrowing.** cpp is in `OVERLOAD_ARITY_LANGS` (type_hints.rs:2635). Defaults, varargs and packs are handled by `accepts_arity`. A one-file, one-QN overload set is one callee (`binds_same_name_set`, intra_file.rs:1212) and is exempt from the fan-out cap, binding at medium when several overloads survive. Fixture f6:
  - `l.write(1)` binds `write(int)` and `write(const char*, int=0, int=1)`, both medium.
  - `l.write(1,2)` binds two overloads, medium.
  - `l.write("x",1,2)` binds the three-parameter overload only, high.
  - `l.fmt(1,2,3,4)` (a pack) and `l.va(1,2,3)` (varargs) are high.
  - `f(1)` and `f(1.0,2.0)` each bind one overload, high.
  - `g(1)` with a default argument is high.
- **Typed calls reach every same-QN definition**, for example a real body and a test stub (`several`, cross_file.rs:7277-7291). Test: `cpp_typed_call_reaches_every_definition_not_only_the_last` (resolve.rs:1106).
- **Template specializations.** A typed lookup over several `Name<args>` owners binds the one written exactly, otherwise it is refused over the cap (`narrow_specializations`, cross_file.rs:6752).

**Not supported or partial:**

- **Overloads are not distinguished by argument type** (fixture f6, `write(1)` as above).
- **Inheritance fan-out and dead-code override evidence do not cover C++.** cpp is **not** in `INHERITANCE_LANGS` (dispatch.rs:143; the comment at 103-109 explains that C++ uses `cpp_virtual_dispatch`). So `inheritance_fanout` and the dead-code `overrides_below` evidence do not run for C++ (deadcode/mod.rs:342).
- **`--dynamic-dispatch` `fanout`** (`trait_impl_target`) does not apply. The plugin never sets it, despite declaring the `impls` signal (cpp.rs:40). Test: `cpp_and_rust_are_left_to_their_own_passes` (dispatch.rs:949).
- **`override` and `final`** are recorded as the `override` attribute since 0.11.1 (§02), so `implements-external-contract` fires (§12); nothing else reads them for dispatch.
- **A qualified non-virtual call still gets virtual fan-out.** In fixture f5 with `--dynamic-dispatch`, `Base::draw()` inside `Mid::draw` produced `Mid::draw -> Leaf::draw` (low dynamic). The seed loop (cross_file.rs:3323-3409) does not check whether the site was written with an explicit qualifier.
- **Not applicable:** `super`/`base` keywords (C++ has neither) and `super-base-out-of-graph`.
- **Not supported:** CRTP (fixture f5), extension methods, and mixins or traits (none exist in C++).

## 07. Scoping & shadowing

**Supported:**

- **Per-function local types.** Local *types* are scoped by declaration byte (`scope_byte`, cpp.rs:559), and C++ uses per-call-site lookup (CLAUDE.md step 1; test `cpp_same_local_name_in_two_functions_keeps_each_type`).
- **Anonymous namespaces** are per translation unit. A body in `(anonymous)` absorbs a prototype only in the same file (cpp.rs:1394-1399).
- **Class-first bare lookup** inside members (§06).
- **Locals table (WS27).** `locals::collect_c(…, cpp = true)` (locals.rs:647) records parameters (default-valued and packs included), lambda parameters and init-captures, block declarations (structured bindings, references), range-for, `if`/`switch` initializers, `while` conditions and `catch`, and a body's `T x(arg);` as a variable (most vexing parse); template parameters are not locals, and an ALL-CAPS macro alone on the line before a statement does not make it a declaration. A bare call through a binding is `shadowed-by-local`. Fixture `lang-docs/cpp/f1` (2026-11-25): `void caller(void (*handler)()) { handler(); }` and `auto process = []{}; process();` are both `shadowed-by-local`, with no edge to the global `handler`/`process`.

**Not supported:**

- **No lexical narrowing of nested definitions** (C++ is not in the list; CLAUDE.md step 3), and no positional shadowing.
- **Conditional definitions.** `#if`/`#else` twins both become nodes and both bind, at medium, as an overload set (fixture f7c). There is no `DefRecord::conditional` for C++; `preproc_branches` is recorded but intra-file reads it only for C and ObjC.

## 08. Macros, preprocessor & codegen

**Supported:**

- **Function-defining `#define` expansion** (`c_macro.rs`).
  - Invocations at file, namespace or class scope of the last same-named macro earlier in the file, or the first one in the `#include "…"` closure (depth 8, c_macro.rs:36), are expanded one level, with `#`, `##` and `__VA_ARGS__`/GNU comma handled (c_macro.rs:483-575).
  - The expansion is re-extracted with the C++ walker under the invocation's scope and classes (`cpp::extract_fragment`, cpp.rs:108; c_macro.rs:582-609).
  - Only function definitions that parse cleanly are kept. They are tagged `macro:<NAME>` (c_macro.rs:1-25).
  - Tests: `cpp_class_body_macro_generates_methods` (c_macro.rs:1179), `header_macro_generates_functions_in_the_including_file` (1071), `pastes_and_stringizes` (998) and `variadic_arguments_and_gnu_comma` (1014).
  - Fixture f7b: a header macro used at file, class and namespace scope yields `get_a`, `Panel::get_b`, `Panel::on_click` and `ns::on_key`, all tagged `macro:…`, and all called at high.
- **Function-like macro nodes.** Every `#define NAME(…)` is a callable tagged `macro` (cpp.rs:631-660). A call to it binds (fixture f7: `caller -> SQUARE`, high, cross-file through the include).
- **Object-like macros** are used only to type receivers (§05).
- **Item-position invocations** become dead-code roots (`toplevel:macro-invocation`, roots.rs:616-660; fixture f9: `DEF_GETTER`, `REGISTER`).
- **Identifier arguments of unexpanded invocations** go to `name_mentions`, which only the dead-code report reads (CLAUDE.md). Fixture f9: `registered`, passed only through `REGISTER(registered);`, is reported with the evidence `name-collides-with-screened-site` at medium.
- **Function-defining macros of known frameworks** (`cgg_core::stdlib::C_FN_DEFINING_MACROS`, 0.14.0) name the function they define instead of being expanded: Catch2/doctest `TEST_CASE("…")` → `TEST_CASE_at_<line>`, likewise `SCENARIO`, `TEST_CASE_METHOD`, `TEST_CASE_TEMPLATE`, `TEST_CASE_FIXTURE`; `ZTEST(s, t)` → `s::t`; the invocation is kept as an attribute (§02).
- **Class-body framework macros** are handled by the `parse_source` rewrite (§01): bare `Q_OBJECT`/`GENERATED_BODY()` lines are blanked, and `UFUNCTION(…)`/`UPROPERTY(…)`/`Q_INVOKABLE` become attributes of the next member.
- **Templates** are parsed as their bodies (§02). Template arguments are stripped from call names (§03) and from QNs for unification.

**Not supported or partial:**

- **Single-level expansion only.** There is no nested or rescanned expansion, and macros used inside function bodies are never expanded (c_macro.rs:9-17). In fixture f9, `REGISTER(fn)` expands to a static initializer, not a function, so the `register_fn` call inside it is lost and `register_fn` is reported dead.
- **No `#if` evaluation** (§01). Both branches, and `#if 0` blocks, are extracted (fixture f11: `disabled`).
- **Misparse can still damage the rest of the file, less than before.** In fixture f7, two consecutive semicolon-less macro invocations in a class body after a data member (`int b_; DEF_GETTER(b) DECL_HANDLER(click)`) caused, at 0.11.0, a phantom method `DECL_HANDLER`, no `Panel::get_b`, every later free function reclassified as kind `method` and a lost `ns::on_key`. At 0.15.1 (the same shape, after the 0.14.0 class-body macro fixes):
  - no phantom method;
  - `Panel::get_b` is minted;
  - `free_fn` stays a `function`;
  - `ns::on_key` is minted, but with kind `method`;
  - `Panel::on_click` is still lost, and the file is still `parse_status: error`.

  Each macro alone works (fixtures f7b and f7c/a).
- **Not applicable to C++:** quote/unquote.

## 09. FFI & cross-language links

**Supported:**

- **C/C++ ↔ asm** (`ffi::link_ffi` pass A, ffi.rs:34, C family via `same_family`). Fixture f10:
  - `call_asm() { asm_func(1); }` gives `asm_func` (asm label), medium `ffi:c-asm`.
  - The asm `call c_api` gives `c_api` (cpp), medium `ffi:asm-c`.
  - The same call also binds the C++ `extern "C"` prototype at high (intra-file), because the prototype stays a node when no body exists.
  - Value and string references are skipped (CLAUDE.md step 4).
- **C ↔ C++ ↔ Obj-C by include.** These are same-family name lookups, not FFI edges (§04; CHANGELOG.md:1894).
- **Protobuf rpc → C++ implementation** (`descriptor::link_descriptors`, descriptor.rs:121). This is language-agnostic: the owner, or a base it declares, must contain the service name (folded); since 0.14.0 a class named exactly like the service links only through a server base, and stub/mock/`Unimplemented*` owners, generated files (`*.grpc.pb.h`) and message types are never targets. Fixture f14: `hello.Greeter.SayHello -> GreeterServiceImpl::SayHello`, low `descriptor:grpc`; fixture (0.15.1): a bare `Greeter::SayHello` (exact name, no base) is not linked.
- **gRPC stub clients** (0.15.1, `cgg_lang::grpc`): a call through an `X::NewStub(…)` stub is a `channel-call` reaching the `.proto` rpc (`dispatch`/`grpc`, low).
- **Embedded SQL** (`.sqC`/`.sqx`, 0.15.0): `EXEC SQL CALL p` links to the SQL procedure `p` (`ffi`/`embedded-sql`). Fixture (0.15.1): `run2@host2.sqC → do_thing@p.sql`.
- **Flutter method channels**: C++ handlers are served keys reached from Dart `invokeMethod` (`bridges/flutter.rs`, `cpp` in its languages).

**Not supported:**

- **`extern "C"`, `JNIEXPORT`, `__declspec(dllexport)` and `__attribute__((visibility("default")))`** are not recorded as attributes. `classify_ffi` needs `extern:c`, `jniexport` or `dllexport` attributes (ffi.rs:651-686), so C++ exports are never `ffi:export` roots and get no peer edges. Fixture f9: `extern "C" void c_export()` is reported dead, medium.
- **JNI.** A Java `native` method has no link to `Java_com_x_Native_compute` in C++ (fixture f10: no edge). Pass B links exports only, and the Java `native` attribute is an import (ffi.rs:680).
- **Python `ctypes`/`cffi` → C++.** Not linked (fixture f10: `lib.c_api()` is external, and the bare `c_api()` is unresolved).
- **pybind11/nanobind/Boost.Python, napi/node-addon-api, wasm (Emscripten `EMSCRIPTEN_KEEPALIVE`) and P/Invoke targets.** There are no C++-side rules or attributes. A grep of the plugin finds none. Host-loaded entry points are rooted by the `ffi`-kind rules `juce-plugin` (`createPluginFilter`), `redis-module` and `sqlite-ext` instead (§10).
- **Not applicable to C++:** markup code-behind.

## 10. Frameworks & entry points

Rules with `language: "cpp"` (rules.rs; 27 since 0.14.0). Matching is per exact language, with no family sharing (frameworks/mod.rs:82-111), so the `c-*` rules do not apply to C++ files.

| rule id | kind | node | trigger | evidence |
| --- | --- | --- | --- | --- |
| `cuda` | Lifecycle | true | attribute `__global__`, read from the declaration head by `cuda_qualifiers`; no import gate | rules.rs:6053; fixture f8: `saxpy` in `kern.cpp` gives `<framework-entry>::lifecycle::cuda::saxpy -> saxpy` (low `framework_entry:cuda`); test frameworks/mod.rs:3093 |
| `aws-lambda` | Network | true | detect `aws/lambda-runtime/runtime.h` (system include); registrar `run_handler` (shape B, identifier argument) | rules.rs:10398; fixture f8: `<framework-entry>::network::aws-lambda::my_handler -> my_handler`; cgg/tests/frameworks.rs:1210 |
| `gtest` | Test | true | detect `gtest`, `gmock`, `gtest/gtest.h`, `gmock/gmock.h`; methods `TEST`, `TEST_F`, `TEST_P`, `TYPED_TEST`, `TYPED_TEST_P` (exact case) | rules.rs:16723; fixture `lang-docs/cpp/f2`: `<framework-entry>::test::gtest → TEST`, `→ TEST_F` |
| `gtest-fixture` | Test | true | same detect; `SetUp`/`TearDown` and suite hooks of a class deriving from `testing::Test`/`TestWithParam` (`::testing::Test` read as `testing::Test`) | rules.rs:16745; fixture `lang-docs/cpp/f2`: `<framework-entry>::test::gtest-fixture → Fix::SetUp` |
| `libfuzzer` | Test | true | a file defining `LLVMFuzzerTestOneInput` or its optional hooks (no detect inputs) | rules.rs:16789 |
| `cpp-test-macros` | Test | true | detect doctest/Catch2 headers; **no matchers**. Bodies are callables `<MACRO>_at_<line>` since 0.14.0, but no entry is minted (gap text, rules.rs:16824) | rules.rs:16806; fixture (0.15.1): `TEST_CASE_at_9 → under_test` high, `TEST_CASE_at_9` a medium finding |
| `cpp-runtime` | Lifecycle | false | detect `signal.h csignal stdlib.h cstdlib pthread.h setjmp.h stdio.h`; **no matchers**. A disclosure rule that points at `cpp-callbacks` and lists uncovered shapes | rules.rs:16829; fixture f8 `seen_no_rules: cpp-runtime` |
| `cpp-callbacks` | Lifecycle | false (root marks only) | `detect_calls` and registrars `signal atexit at_quick_exit on_exit pthread_create pthread_once pthread_key_create qsort bsearch call_once`; only identifier arguments that name in-tree functions | rules.rs:8040-8073; fixture f8: `on_sig`, `on_exit_hook`, `thread_main`, `cmp` and `once_fn` are rooted as `framework-callback` with rule `cpp-callbacks:registrar` (5 root marks) |
| `qt-widgets` | Lifecycle | false | base `QWidget`/`QObject`/… with methods `on_*` (auto-connected slots), `*Event` and model overrides | rules.rs:13822; fixture (0.15.1): `Win::paintEvent`, `Win::on_button_clicked` rooted `qt-widgets:base-type` |
| `qtest` | Test | true | detect `QTest`/`QtTest`/`QSignalSpy`; base `QObject`; methods `initTestCase`, `test*`, `*_data`, `benchmark*` (`base_types_need_harness_file`) | rules.rs:13922; fixture (0.15.1): `<framework-entry>::test::qtest → TestX::testFoo` |
| `boost-test` | Test | true | detect `boost/test`; methods `BOOST_*_TEST_CASE*` (exact case) | rules.rs:13949; fixture (0.15.1): `<framework-entry>::test::boost-test → BOOST_AUTO_TEST_CASE` |
| `ztest` | Test | true | detect `zephyr/ztest.h`; attributes `ZTEST*` | rules.rs:13557 |
| `ros2-rclcpp` | Lifecycle | false | base `LifecycleNode`/`Node`; methods `on_configure`, `on_activate`, … | rules.rs:13975 |
| `behaviortree-cpp` | Lifecycle | false | detect `behaviortree_cpp`; node base types and their `tick`/`onStart`/… | rules.rs:14005 |
| `behaviortree-register` | Lifecycle | false | method `BT_REGISTER_NODES` | rules.rs:14045 |
| `juce` | Lifecycle | false | JUCE component/processor base types and their callbacks | rules.rs:14064 |
| `juce-plugin` | Ffi | true | detect `JuceHeader.h`/`juce_audio_processors`; method `createPluginFilter` | rules.rs:14191 |
| `grpc-cpp` | Network | true | detect `grpcpp`/`grpc++`/`*.grpc.pb.h`; base `*::Service`/`*::CallbackService`/`*::AsyncService` | rules.rs:14210; fixture (0.15.1): `<framework-entry>::network::grpc-cpp::GreeterServiceImpl::SayHello` |
| `arduino` | Lifecycle | false | detect `Arduino.h`; free functions `setup`, `loop` | rules.rs:14229 |
| `glib-signals`, `zephyr`, `redis-module` (Ffi), `sqlite-ext` (Ffi), `esp-idf`, `freertos`, `cmsis-vectors`, `stm32-hal` | as for C | as for C | the C twins' triggers (see `c.md` §10) | rules.rs:14514-14742 |

**Helper tables:**

- `member_sources_for`, `signature_methods_for`, `container_attributes_for`, `markup_kinds_for`, `visibility_entries_for` and `self_module_markers_for` have **no cpp entries** (grep). Their entries are only for javascript, typescript, solidity, java, csharp and rust.
- C++ rules do appear in `methods_case_sensitive` (gtest, gtest-fixture, libfuzzer, boost-test, arduino), `methods_are_free_functions` (arduino) and `base_types_need_harness_file` (qtest).
- `TEST_CLASS_MEMBERS_ARE_ROOTS` is python, php and ruby only.

**Registrar verbs active for C++:** `run_handler`, the ten `cpp-callbacks` verbs, and those of `glib-signals`, `zephyr`, `redis-module`, `sqlite-ext`, `esp-idf` and `freertos`. Capture reads `&f`, casts and `G_CALLBACK(f)`. User-supplied verbs can be added through `ExtractCtx` (the registrar gate, registrar.rs:433-440).

**Built-in program entries:** `main`, plus `_start`, `WinMain`, `DllMain` and `Reset_Handler` (roots.rs:32).

**Not covered** (all from the `cpp-runtime` gap text, rules.rs:16829, plus fixtures):

- Qt `connect()` targets and `Q_INVOKABLE` methods. `qt-widgets` roots `on_*` auto-connected slots and event overrides (0.14.0), but fixture (0.15.1) `Win::onClick` (incoming only from dead `wire`) and `Win::invokable` are medium findings.
- `std::thread`/`std::async`.
- Algorithm comparators (`std::sort`).
- `std::function`/`std::bind` stored targets.
- `__attribute__((constructor/destructor))`. Fixture f9: `init_ctor` is reported dead.
- `sigaction`.
- Interrupt vectors other than the CMSIS handler names (`cmsis-vectors`).
- Unreal (`UFUNCTION` is recorded as an attribute but no rule reads it), Boost.Asio handlers, Crow/Drogon/Pistache/cpprestsdk routes, Google Benchmark, ROS topic callbacks (`create_subscription`; ROS 2 lifecycle callbacks are covered by `ros2-rclcpp`). Arduino `setup`/`loop` (`arduino`) and gRPC C++ services (`grpc-cpp`) have rules since 0.14.0.

## 11. Test harness entries

**Supported:**

- **gtest** (`gtest`, `gtest-fixture`), **libFuzzer**, **Boost.Test** (`boost-test`), **QtTest** (`qtest`) and **ztest** harness nodes (§10). Fixture `lang-docs/cpp/f2` (2026-11-25): `TEST`, `TEST_F` and `Fix::SetUp` are `framework:test-harness` roots, and `under_test` (called only from them) is "live only in tests" (`--why-live`), withheld unless `--include-tests`.
- **Name convention.** `is_test_name` uses the default arm for cpp: a name starting with `test_` or `Test`, with a word boundary after `Test` since WS20. It is **not gated** on the file being a test file. Fixture f12: `test_named_in_src` in `src/` is rooted as `test-entry` by `builtin:test-name`. Fixture f8: `test_helper_named` is rooted the same way.
- **Test-file classification** (`testfile.rs:117-123`): `*_test.c/.cc/.cpp`, `test_*` and `*_unittest.*`, plus the generic test directories. This drives the `--include-tests` report scope.

**Not supported:**

- **gtest test names.** `TEST`/`TEST_F` bodies are still callables named after the macro, so all tests of one macro share a QN.
- **Catch2/doctest.** Bodies are callables `TEST_CASE_at_<line>` since 0.14.0, so their calls are edges, but no rule enters them: the bodies themselves are medium findings (fixture (0.15.1) `TEST_CASE_at_9`).
- **Boost.Test cases** are named after the macro (`BOOST_AUTO_TEST_CASE`), like gtest.
- **No rule** for Google Benchmark (`BENCHMARK(fn)`) or CppUnit.
- **No `test_defs` signal** (cpp.rs:36-43), so there is no `TestRole`. The dead-code capability table reports `test_tagging: none` (fixture f8 `capabilities`).
- **`TEST_CLASS_MEMBERS_ARE_ROOTS`** does not include cpp.

## 12. Dead-code analysis

**Capability row** (fixture f8 `--dead-code` JSON):

```text
language cpp: class degraded; visibility none; attributes full; value_references full*; dispatch full; exports none; test_tagging none; max_confidence medium
```

\* `value_references` is observation-based: "full" when the tree has value-reference sites, `none` (with `language-lacks-value-references` on findings) when it has none (fixture `lang-docs/cpp/f2`, 2026-11-25).

**Roots that fire for C++:**

- `builtin:main` (`main`, `_start`, `WinMain`, `DllMain`, `Reset_Handler`).
- `builtin:test-name`.
- `framework:entry-node` (cuda, aws-lambda, grpc-cpp, juce-plugin, redis-module, sqlite-ext, glib-signals, and the test harness nodes).
- `framework:test-harness` (gtest, gtest-fixture, libfuzzer, boost-test, qtest, ztest).
- `framework:rule` (cpp-callbacks, qt-widgets, ros2-rclcpp, behaviortree, juce, arduino, cmsis-vectors, stm32-hal, the embedded RTOS rules).
- `toplevel:invocation` (calls in global initializers; fixture f13 `compute`).
- `toplevel:macro-invocation` (roots.rs:616-660; fixture f9).
- `user:roots`.

`ffi:export`, `lang:export`, `builtin:lifecycle` and `builtin:framework-attr` never fire for C++:

- No FFI attributes are recorded.
- There are no exports.
- `LIFECYCLE` has no cpp entry (roots.rs:100).

**Signals extracted:**

- CUDA attributes, `virtual`, `abstract` and `override` (`attrs::with_override_marker`), `UFUNCTION(…)`/`UPROPERTY()`/`Q_INVOKABLE`, function-defining macro invocation text (`TEST_CASE("adds")`) and `macro:<name>`.
- `unreachable` regions after a terminator (`cfg::unreachable_after_terminator`, under `deadcode_signals`), consumed by `cgg_resolve::unreachable`: edges from them are capped at medium and skipped by liveness. Fixture `lang-docs/cpp/f2` (2026-11-25): `int f() { return 1; dead_after(); }` reports `dead_after` with `incoming-only-from-unreachable-code`.
- `name_mentions` from macro arguments.
- Member-pointer takes, which go only to dispatch.

**Confidence caps and evidence seen for C++:**

- `language-lacks-visibility`: no access specifiers, `static` or anonymous-namespace visibility recorded (cpp.rs:350). Every C++ finding is capped at **medium** (fixtures f8 and f9: all findings medium).
- `macro-generated` (`macro:<name>`). Fixture f9: `get_unused` carries `('macro-generated','DEF_GETTER')`.
- `implicitly-invokable-kind` for constructors. Fixture f9: `Ext::Ext`.
- Destructors are never candidates (`is_candidate`, deadcode/mod.rs:720). Fixture f9: `~Ext` is absent from the findings.
- `name-collides-with-screened-site` (fixture f9: `registered`).
- `implements-external-contract`, from the `override` marker (WS20). Fixture `lang-docs/cpp/f2` (2026-11-25): `Ext::paintEvent() override` (base `QWidget`, outside the tree) carries it. In a file with Qt includes such a `QWidget` event override is now a `qt-widgets:base-type` root (0.14.0) and no longer a finding; the evidence still applies to other external bases.
- Virtual overrides reached by `cpp-virtual` low edges count as reached, because `--dead-code` forces dynamic dispatch. Fixture f9: `Impl::go` is not reported.

**Not supported:**

- **`overrides_below`/`ImplementedTraitSurface`** evidence: cpp is not in `INHERITANCE_LANGS` (deadcode/mod.rs:342).
- **No visibility-based rules.** `static`, file-local and anonymous-namespace functions are treated like extern ones (fixture f9: `file_local_unused` and `(anonymous)::anon_unused` are both medium).
- **`reflection` cap.** Not applicable, because there is no dynuse for C++ (§15).
- **False dead findings in fixtures:**
  - `extern "C"` exports (`c_export`).
  - `__attribute__((constructor))` (`init_ctor`).
  - Qt `connect()` slots and `Q_INVOKABLE` methods (fixture (0.15.1) `Win::onClick`, `Win::invokable`).

## 13. Builtins & stdlib tables

**Supported:**

- **`crates/cgg-core/src/stdlib/cpp.txt`**, 553 lines. This is the stdlib name manifest, registered at stdlib.rs:233. It classifies unresolved sites into the `stdlib` bucket. Fixture f2: `static_cast`, `std::make_unique` and `std::sort` are `stdlib_calls`. Fixture f8: `signal`, `atexit`, `pthread_create`, `qsort`, `std::call_once` and `connect` are `stdlib`. (C has its own 278-line `c.txt`.)
- **`CAST_INTRINSICS`** for cpp: `static_cast`, `dynamic_cast`, `reinterpret_cast`, `const_cast` (stdlib.rs:35-44).
- **Construction by call:** cpp is in `constructs_by_call` (receiver.rs:46-51), but a C++ `Foo::Create()` path is deliberately not a construction (receiver.rs:274-286).
- **`CPP_STDLIB_HEADERS`**, a detection-only list of about 100 header names (detect.rs:489).
- **`is_platform_header`** stops system includes from being followed into vendored libc copies (cross_file.rs:1962-1971).
- **`--include-stdlib` / `--include-external`** mint `<stdlib>::…` and `<external>::…` leaf nodes. Fixture f12 mermaid: `<stdlib>::printf`, `<stdlib>::std::sort`, `<stdlib>::puts` and `<external>::boost::split`, with `std`/`ext` arrow labels.

**Not supported:**

- **`CONSTRUCTING_METHODS`** has no cpp entry (Ruby `new` and Objective-C `alloc` only, stdlib.rs:59-60).
- **No smart-pointer or wrapper table** like `rust_types`. Template pointee is generic: it takes the first type argument of any template (§05).
- **No implicit-package table.** Not applicable.

## 14. Confidence & certainty

**Can be `high`:**

- Intra-file single candidates (fixtures f1, f2, f5 and f6).
- Typed receivers from parameters, locals, fields, casts, constructions, aliases and macros (fixture f4).
- Calls through the include closure to a unique definition (fixture f3: `main -> Engine::start` and `main -> lib::util`, high `cross-file:imports`).
- Inherited members through a typed receiver (fixture f5, L24-25).
- An overload set narrowed by arity to one (fixture f6).
- The general `CertainCtx` rules (CLAUDE.md "high means structurally certain").

**Forced to `medium`:**

- By-name and duck fan-out (fixture f4, `auto` locals).
- More than one surviving overload (fixture f6).
- Several same-QN copies (preprocessor twins, fixture f7c).
- The C++ untyped-receiver fallback (cross_file.rs:2712-2717).
- Static-field chains (fixture f3, L10: `lib::Engine::instance->stop()`, medium).
- Calls to files outside the include closure (fixture f3, `unrelated`).
- A header picked among several copies by rank rather than as a sole best ancestor include root (0.16.1, §04).
- Since 0.17.0 each `medium` edge carries an `uncertain` cause in `-t json` (`Uncertainty`, `crates/cgg-core/src/graph.rs`). Fixture `docs-fx/a/cpp/f1`: `w.g(1)` over `g(int)`/`g(double)` gives `overloads`, `auto v = make(); v.g(1,2)` gives `name-only`; same-file `#ifdef` twins bind as an overload set, `overloads` (`docs-fx/a/cpp/f2`; C++ is not in `PREPROC_ALTERNATIVE_LANGS`), and a ranked header pick gives `shared-include`.

**`low`:**

- `cpp-virtual` dynamic edges.
- Framework entry edges.
- Descriptor links.

**Mermaid `?` marker.** It is generic: an arrow with no `high` site gets a leading `?` (fixture f8: `-->|?ref|`).

**Known high-confidence wrong edge (0.11.0):** a bare call through a function-pointer parameter bound a same-named function at high (fixture f11). Fixed by the C++ locals table in 0.11.1 (§07).

The CHANGELOG reports precision of 30/30 on sampled C++ high-promotion edges, and a C++ medium share of 71.6% → 60.4% (CHANGELOG.md:73-81).

## 15. Dynamic use & reflection

- **No `dynuse` coverage.** `dynuse.rs` `REFLECTIVE` lists python, ruby, java, csharp, javascript, typescript, php and go (dynuse.rs:26-85). Only the java, go, php, ruby, javascript, typescript, csharp and python plugins call `dynuse::extract` (grep). cpp.rs does not call it and does not declare `dyn_uses`.
- **Not handled:** `dlsym`/`GetProcAddress` lookups by literal name, `QMetaObject::invokeMethod(obj, "slot")`, RTTI `typeid`-based dispatch and plugin factories. A grep of the cpp plugin finds no handling.
- **`std::function`/function-pointer dispatch** is unresolved (§03).
- **Member-pointer tables** are the only modelled dynamic call. They are handled through `cpp_virtual_dispatch` under `--dynamic-dispatch` (§06).

## 16. Known gaps & limitations

**Detection and extraction:**

- **Detection:** `.cu`/`.cuh`/`.inl`/`.tpp`/`.ipp`/`.ino`/`.c++` are not detected (fixtures f8 and f11). The CUDA rule therefore cannot see `.cu` kernels.
- **Missing callables:**
  - lambdas;
  - conversion operators (`operator bool`);
  - explicit specializations of free function templates;
  - Catch2 `TEMPLATE_TEST_CASE` bodies (doctest/Catch2 `TEST_CASE`/`SCENARIO`/`TEST_CASE_METHOD`/`TEST_CASE_TEMPLATE`/`TEST_CASE_FIXTURE` bodies are callables `TEST_CASE_at_<line>` since 0.14.0);
  - methods in Qt `slots:` sections after unusual macros (fixtures f1, f8 and f13; the `Q_OBJECT`/`GENERATED_BODY()` case is fixed in 0.14.0, and at 0.15.1 `Q_OBJECT` plus two `;`-less macro lines plus `public slots:` keeps every method).
- **Wrong names or kinds:**
  - namespace free functions get kind `method` (cpp.rs:397-403; fixture f1);
  - inline `friend` functions are owned by the class;
  - out-of-class friend bodies are never unified with the in-class friend declaration (fixtures f1 and f13);
  - gtest tests all share the QN `TEST`/`TEST_F`.

**Calls, imports and typing:**

- **Unrecorded calls:**
  - operators;
  - call operator `obj()`;
  - constructions by declaration;
  - CUDA launches (fixtures f2, f3 and f13).
- **`::ns::f()`** is recorded since 0.14.0 but does not bind (`candidates-in-other-files`, even when `ns::f` is in the calling file; fixture (0.15.1)).
- **Typing gaps:**
  - `auto` locals other than those assigned from a bare call;
  - method return types in chains;
  - containers and range-for;
  - static-field path receivers;
  - template-parameter (CRTP) receivers (fixtures f4 and f5).
- **Imports:**
  - calls bind by name to files outside the include closure at medium (fixture f3);
  - C++20 modules are unsupported.
- **Preprocessor:**
  - no `#if` evaluation, so `#if 0` code is extracted (fixture f11);
  - macro expansion is one level and item position only (c_macro.rs:9-17);
  - consecutive semicolon-less class-body macros can still derail part of a class (fixture f7: `Panel::on_click` lost, `ns::on_key` kind `method`; §08), though two `DECLARE_X(y)` lines no longer derail the class at 0.15.1.
- **Duplicate prototypes:** when the same free function has bodies in two or more other files, the header prototype is kept, and calls bind to the body-less prototype (`unify_declarations`, cpp.rs; fixture f11: `ua -> a/dup.h::dup`, high, and the body in `a/dup.cpp` gets no caller).

**Dispatch and dead code:**

- **Dispatch:**
  - the virtual fan-out also fans out an explicitly qualified (non-virtual) call (fixture f5: `Mid::draw -> Leaf::draw`);
  - cpp is not in `INHERITANCE_LANGS`;
  - the stale doc comment at cross_file.rs:3768-3778 says the virtual edges are in the default graph, but they are gated at 3366-3368.
- **FFI:** no `extern "C"`/`JNIEXPORT`/`dllexport` attributes, so there are no export roots and no JNI, ctypes or pybind11 links (fixtures f9 and f10).
- **Frameworks and tests:**
  - doctest/Catch2 are detected but have no matchers (`cpp-test-macros` gap prose): their bodies are callables but not entries;
  - Qt `connect(...)` slots and `Q_INVOKABLE` (the `qt-widgets` rule roots `on_*` slots and Qt event overrides since 0.14.0), `__attribute__((constructor))`, `std::thread` and the other shapes in the `cpp-runtime` gap (rules.rs:16829) are not covered;
  - there is no benchmark harness rule.
- **Dead code:**
  - every finding is capped at medium (no visibility);
  - `static` and anonymous-namespace functions are not treated as file-local;

**Documentation and tests:**

- ~~**Docs:** README.md:1459 ("function-like macros … not expanded") is stale~~: that sentence is gone; the README now describes function-defining macro expansion, and the C++ row (README.md:525) is consistent with the code.
- **Ignored tests:** a grep of crates/ for `#[ignore` lines mentioning cpp or C++ finds none.

## Summary scorecard

| section | support | note |
| --- | --- | --- |
| 01 Detection & parsing | partial | 9 extensions (incl. `.sqC`/`.sqx`) plus `.h` content and sibling sniffing; export/calling-convention/class-body macro rewrite; `.cu`/`.cuh`/`.inl`/`.tpp`/`.ino` are not detected; no `#if` evaluation |
| 02 Callables extracted | partial | functions, methods, ctors/dtors, operators, templates, out-of-line bodies and prototype unification are good; Catch2/doctest `TEST_CASE` bodies are callables; Unreal/Qt member macros are attributes; no lambdas or conversion operators; namespace functions have kind `method`; friends get the wrong owner |
| 03 Call-site forms | partial | bare, qualified, template, arrow/dot, casts, `new`, base initializers, function values and member-pointer calls work; operators, call operator, constructions by declaration are missing; `::ns::f` is recorded but unbound |
| 04 Imports & module resolution | partial | transitive `#include` closure, external-namespace refusal and namespace aliases (narrowing since 0.13.2) work; `using` declarations and directives apply in their scope; out-of-closure by-name binds |
| 05 Type inference & receiver typing | partial | params, locals, fields, chains, aliases, macros, casts, template pointee and bare-call return types work; no other `auto`, chained method returns, containers or CRTP |
| 06 Inheritance, dispatch & overloading | partial | base chains, class-first lookup, arity overloads, `override`/`abstract` markers and virtual/member-pointer fan-out (opt-in) work; qualified calls are fanned out |
| 07 Scoping & shadowing | partial | locals table (params, lambdas, block declarations) gives `shadowed-by-local`; no lexical narrowing |
| 08 Macros, preprocessor & codegen | partial | one-level function-macro expansion with `macro:` tags and object-macro typing; function-defining macros (`TEST_CASE`) name their function; `Q_OBJECT`/`GENERATED_BODY()` rewrite; no `#if` evaluation; reduced misparse risk |
| 09 FFI & cross-language links | minimal | asm↔C/C++, protobuf rpc, gRPC stub clients → rpc, embedded SQL (`.sqC`/`.sqx`), Flutter channels; no `extern "C"`/JNI/ctypes/pybind11 |
| 10 Frameworks & entry points | partial | 27 rules: Qt Widgets, QtTest, Boost.Test, gRPC C++, ROS 2, BehaviorTree.CPP, JUCE, Arduino, GLib, Zephyr, ESP-IDF, FreeRTOS, CMSIS, STM32 HAL, Redis/SQLite modules, plus the original eight; doctest/cpp-runtime are disclosure-only; no Unreal or web frameworks |
| 11 Test harness entries | partial | gtest, fixtures, libFuzzer, Boost.Test, QtTest, ztest via harness nodes; Catch2/doctest bodies are callables but not entered; `test_`/`Test` name rule (ungated) |
| 12 Dead-code analysis | partial | class `degraded`, max confidence medium; macro, top-level and harness roots, external-contract evidence, unreachable regions; no visibility, exports or FFI roots |
| 13 Builtins & stdlib tables | full | 553-name `cpp.txt`, cast intrinsics, stdlib header list, platform-header guard, include-stdlib/external nodes |
| 14 Confidence & certainty | partial | high for typed, include-anchored and arity-narrowed calls; the 0.11.0 function-pointer-parameter false high is fixed |
| 15 Dynamic use & reflection | none | no dynuse; only member-pointer tables are modelled |
| 16 Known gaps & limitations | n/a | listed above (Qt `slots:`, Catch2/doctest bodies and the README note closed or mostly closed in 0.14.0) |
