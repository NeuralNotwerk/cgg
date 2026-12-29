//! Intermediate facts produced by the per-file extraction pass.
//!
//! Each language plugin walks its tree-sitter AST once and emits a
//! [`FileFacts`] value describing the callables defined in the file
//! and the call sites referencing other callables. Every later stage —
//! the intra-file linker, the scope-aware cross-file resolvers, the FFI
//! linker — consumes this same shape.
//!
//! The shape follows codescope's "definition vs reference" split but
//! is strongly typed, carries fully-qualified names from day one, and
//! tracks byte ranges alongside line ranges (byte ranges are what
//! tree-sitter speaks natively and the intra-file linker needs for
//! smallest-enclosing-range containment).

use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::path::PathBuf;

use crate::graph::CallableKind;
use crate::ids::FileId;

/// The [`RefRecord::context`] of a Kotlin operator or infix use
/// ([`FileFacts::operator_uses`]), which marks it while it is lent to the
/// file's references for its receiver to be typed. For a value called like
/// a function the value's name follows.
pub const OPERATOR_USE_CONTEXT: &str = "<operator>";

/// Sentinel `RefRecord::receiver_hint` value marking a function
/// referenced as a *value* (passed by name to a registrar/callback)
/// rather than called — Issue 4. The leading control char can never
/// appear in real source, so it cannot collide with a real receiver.
/// The resolver turns these into `Via::Reference` edges (gated behind
/// `--reference-edges`) and never lets them reach the unresolved /
/// external buckets.
pub const VALUE_REF_HINT: &str = "\u{1}value-ref";

/// Attribute of a C-family definition written under `#if 0`, which no
/// build compiles: no framework rule enters it.
pub const DISABLED_CODE: &str = "#if 0";

/// `RefRecord::slot` of the qualifier a registrar capture emits beside a
/// wrapped handler (`SiteView` of `path("/x", SiteView.as_view())`): a
/// type whose entry methods a rule may name, read only as an owner. It
/// is a value, never a call of a callable named like it: `auth` of
/// `router.use("/", auth.routes())` is not a function `auth`.
pub const QUALIFIER_SLOT: &str = "\u{1}qualifier";

/// `DefRecord::attributes` entry naming the protocol (or interface) a
/// Clojure method declares or implements: `protocol:P`. The declaration
/// also carries `abstract`; `dispatch::fanout` links it to the
/// implementations.
pub const CLOJURE_PROTOCOL_ATTR: &str = "protocol:";

/// `ImportRecord::kind` of a Clojure `import-vars` re-export: `path` is
/// the source var (`a.b/f`), `alias` the re-exported one (`this.ns/f`).
pub const CLOJURE_REEXPORT_KIND: &str = "reexport";

/// `DefRecord::attributes` entry naming the multimethod (its qualified
/// name, `a.b/m`) a Clojure `defmulti` declares or a `defmethod`
/// implements. `dispatch::fanout` links the one to the others.
pub const CLOJURE_MULTIMETHOD_ATTR: &str = "multimethod:";

/// The attribute of a JS/TS callable that is the module's default export
/// (`export default function h`, `export default h`) or a member of the
/// object it default-exports (`export default { fetch() {…} }`, through
/// `const w = {…}; export default w` or `module.exports = {…}`): the
/// object a module-worker runtime (Cloudflare Workers, Deno) calls.
pub const DEFAULT_EXPORT_ATTR: &str = "default-export";

/// The attribute of a function a JS/TS module-level object literal holds
/// ([`FileFacts::js_objects`]) when the file also uses the object as a value
/// (`register(api)`, `api[key]`, `export default api`): whatever has the
/// object may call the function, and no call names it.
pub const HELD_OBJECT_ATTR: &str = "held-object";

/// The attribute of the word a Lean `macro`, `elab` or `notation` defines.
pub const LEAN_SYNTAX_ATTR: &str = "syntax";

/// The attribute of a SQL trigger: the database fires it, and no call names
/// it.
pub const SQL_TRIGGER_ATTR: &str = "trigger";

/// `ImportRecord::kind` of a var a Clojure file refers under another name
/// (`:refer [f] :rename {f g}`): `path` is the var (`a.b/f`), `alias` `g`.
pub const CLOJURE_REFER_AS_KIND: &str = "refer-as";

/// `ImportRecord::kind` of a name (`alias`) that a Clojure `:use` or
/// `:refer :all` of the namespace `path` leaves out.
pub const CLOJURE_EXCLUDE_KIND: &str = "refer-exclude";

/// The branch index ([`DefRecord::preproc_branches`]) of what a Clojure
/// reader conditional defines for the JVM, and for JavaScript.
pub const CLOJURE_CLJ_BRANCH: u32 = 0;
pub const CLOJURE_CLJS_BRANCH: u32 = 1;

/// The attribute of a function that is a method of the class a Clojure
/// `:gen-class` generates, called through the class only.
pub const CLOJURE_GEN_CLASS_ATTR: &str = "gen-class";

/// The same of the class's `main`.
pub const CLOJURE_GEN_CLASS_MAIN_ATTR: &str = "gen-class:main";

/// The attribute of a Clojure `letfn` spec's callable (WS37): a function
/// local to its `letfn` form, nested in the definition holding it, reached
/// by a bare call in the form's scope and never from another file.
pub const CLOJURE_LETFN_ATTR: &str = "letfn";

/// Marks the [`AttributedContainer`] of an F# module, whose owner is the
/// module's full path: every nested one, and any that is `[<AutoOpen>]`.
pub const FSHARP_MODULE_ATTR: &str = "module";

/// Marks an [`AttributedContainer`] over a whole F# file with a
/// `module rec` or `namespace rec`, where every `let` sees itself.
pub const FSHARP_REC_ATTR: &str = "rec";

/// Marks the [`AttributedContainer`] of an F# `type T with …` whose file
/// does not declare `T`: the type's own members win over its members.
pub const FSHARP_EXTENSION_ATTR: &str = "extension";

/// The attribute of an F# module opened with what declares it
/// (`[<AutoOpen>]`), beside [`FSHARP_MODULE_ATTR`].
pub const FSHARP_AUTO_OPEN_ATTR: &str = "AutoOpen";

/// The attribute of a function declared in another function's body (Scala,
/// Swift, Dart), whose qualified name is its enclosing type's member's: only
/// a bare call inside the function around it reaches it.
pub const NESTED_FN_ATTR: &str = "nested-fn";

/// The attribute of the callable a Nix file is when its expression is a
/// function (a module, a `callPackage` package, an overlay). Only a path
/// (`import ./m.nix`) reaches it, never its name, and what it contains is
/// not local to it: the file's value is what it returns.
pub const NIX_FILE_ATTR: &str = "nix-file";

/// The attribute of a Lua function written under a string key, in a table
/// nested in another or in the one the file returns: only a call through that
/// table (`FileFacts::ns_calls`) reaches it, never one by its bare name.
pub const LUA_KEYED_ATTR: &str = "table-key";

/// The attribute of a Haskell type class instance's method or a class's
/// default method: which body a call runs is chosen by the argument's
/// type, which cgg does not infer, so an edge to one is never `high`.
pub const HASKELL_TYPECLASS_MEMBER_ATTR: &str = "typeclass-member";

/// The attribute of a C++ function defined inside a class as a friend
/// (`friend void swap(X&, X&) {…}`): named under the class, but a function
/// of the enclosing namespace that argument-dependent lookup reaches by
/// bare name, not a member of the class.
pub const FRIEND_ATTR: &str = "friend";

/// Attribute prefix on a Rust trait method whose trait generates client
/// types (`#[zbus::proxy] trait Notifications` makes
/// `NotificationsProxy`): `generated-owner:NotificationsProxy`. The
/// resolver indexes the method under each such owner too.
pub const GENERATED_OWNER_ATTR: &str = "generated-owner:";

/// Attribute on the synthetic module-scope definition injected by
/// [`FileFacts::inject_module_scope_def`] (`--module-scope-calls`): the
/// caller of last resort for references outside every real definition.
/// Carries onto the graph node as `synthetic`, keeping it out of
/// dead-code candidates and framework matching.
pub const MODULE_SCOPE_ATTR: &str = "module-scope";

/// The `(file, index)` key under which a file's module scope
/// ([`FileFacts::module_scope`]) is minted in the run's definition-id map.
/// Past every index of [`FileFacts::definitions`], which never holds it.
pub const MODULE_SCOPE_DEF_INDEX: u32 = u32::MAX;

/// `RefRecord::receiver_hint` of an Objective-C selector value
/// (`@selector(tap:)`, `NSSelectorFromString(@"tap:")`): the method of
/// that selector on whichever class receives the message — resolved
/// against every class declaring it, never as a bare function name.
pub const OBJC_SELECTOR_RECEIVER: &str = "\u{1}selector";

/// Sentinel `RefRecord::receiver_hint` value marking a *string literal*
/// argument of a registration call — `Route::get('/x', 'C@method')`,
/// `get 'photos', to: 'photos#index'`. `name` holds the literal
/// verbatim; decoding it into a symbol is framework-specific and
/// therefore belongs to the framework rule engine, not to a plugin.
///
/// Like [`VALUE_REF_HINT`] this never reaches the unresolved / external
/// buckets, and per §8 of the design it never manufactures an edge on
/// its own: a string that happens to look like a method name is not
/// evidence of a call. It only feeds entry-node synthesis, where the
/// framework rule supplies the missing premise that the framework does
/// invoke whatever that string names.
pub const STRING_REF_HINT: &str = "\u{1}string-ref";

/// Variant tag on a definition, refining the callable kind with
/// language-specific hints. The pipeline collapses this onto the
/// [`CallableKind`] enum when building the final graph node.
#[derive(Copy, Clone, Debug, Default, Eq, PartialEq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DefVariant {
    #[default]
    FreeFunction,
    InherentMethod,
    TraitMethod,
    TraitDefaultMethod,
    AsyncFunction,
    Constructor,
    Destructor,
    NamedClosure,
    NamedLambda,
    StaticMethod,
    ClassMethod,
    Property,
}

impl DefVariant {
    /// The variant as its serialized (snake_case) name.
    pub fn as_str(self) -> &'static str {
        match self {
            DefVariant::FreeFunction => "free_function",
            DefVariant::InherentMethod => "inherent_method",
            DefVariant::TraitMethod => "trait_method",
            DefVariant::TraitDefaultMethod => "trait_default_method",
            DefVariant::AsyncFunction => "async_function",
            DefVariant::Constructor => "constructor",
            DefVariant::Destructor => "destructor",
            DefVariant::NamedClosure => "named_closure",
            DefVariant::NamedLambda => "named_lambda",
            DefVariant::StaticMethod => "static_method",
            DefVariant::ClassMethod => "class_method",
            DefVariant::Property => "property",
        }
    }

    pub fn to_callable_kind(self) -> CallableKind {
        match self {
            DefVariant::FreeFunction | DefVariant::AsyncFunction => {
                CallableKind::Function
            }
            DefVariant::InherentMethod
            | DefVariant::TraitMethod
            | DefVariant::TraitDefaultMethod
            | DefVariant::StaticMethod
            | DefVariant::ClassMethod => CallableKind::Method,
            DefVariant::Constructor => CallableKind::Constructor,
            DefVariant::Destructor => CallableKind::Destructor,
            DefVariant::NamedClosure | DefVariant::NamedLambda => CallableKind::Closure,
            DefVariant::Property => CallableKind::Property,
        }
    }
}

/// Normalized cross-language visibility.
///
/// The language-native spelling stays in [`DefRecord::visibility`]
/// (`"pub(crate)"`, `"fileprivate"`, `"protected internal"`); this is
/// its canonical projection. Normalization happens in the *plugin*,
/// because only the plugin knows the language's default rule — Java's
/// absent modifier means package-private, Kotlin's means public, C#'s
/// means private, and Go encodes visibility in the identifier's first
/// letter. A downstream normalizer could not tell `""` meaning
/// "language default" from `""` meaning "cgg never looked".
#[derive(Copy, Clone, Debug, Default, Eq, PartialEq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Vis {
    /// Not determined. Cross-check `PluginSignals::visibility` to learn
    /// whether that means "not extractable" or "not implemented".
    #[default]
    Unknown,
    /// Visible outside the compilation unit.
    Public,
    /// Visible within the crate / assembly / package, but not outside.
    Internal,
    /// Declaring type and its subtypes only.
    Protected,
    /// Declaring type / file / module only.
    Private,
}

impl Vis {
    pub fn is_unknown(&self) -> bool {
        matches!(self, Vis::Unknown)
    }
    /// Whether a caller could exist outside the analyzed unit.
    pub fn escapes_unit(&self) -> bool {
        matches!(self, Vis::Public | Vis::Unknown)
    }
}

/// What role a definition plays in a test suite.
#[derive(Copy, Clone, Debug, Eq, PartialEq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum TestRole {
    /// A test case, invoked by a harness and never by project code.
    Case,
    /// A harness lifecycle hook (`setUp`, `@BeforeEach`, a pytest
    /// fixture, `TestMain`).
    Fixture,
    /// Not a test itself, but lexically inside a test-only container
    /// such as `#[cfg(test)] mod tests` or a `describe` block.
    Support,
}

/// A callable referenced by an identifier-shaped literal rather than by
/// a call — `getattr(o, "method")`, `Class.forName("...")`, `send(:sym)`.
///
/// This is a **suppression-only** signal. It never creates an edge:
/// doing so would put a guess into the call graph, which is the one
/// thing cgg refuses to do. It exists so the dead-code report can say
/// "something names this string, so cgg may simply be unable to see the
/// call".
/// [`DynUse::via`] values that load a *module* by name (`require("x")`,
/// `importlib.import_module("x")`) rather than look a member up. The
/// literal names a file or package, not a callable, so it is reported but
/// does not cap a same-named callable's dead-code finding.
pub const DYN_MODULE_LOADERS: &[&str] = &["require", "importScripts", "import_module"];

/// [`DynUse::via`] of a reflective enumeration of a whole type's members
/// (`typeof(T).GetMethods()`, `cgg_core::stdlib::MEMBER_ENUMERATION_APIS`):
/// the [`DynUse::name`] is the type, and every method it owns is under
/// the `reflection` screen (WS28b).
pub const DYN_MEMBERS_OF: &str = "members-of";

/// [`DynUse::via`] of a property a Groovy or Kotlin file reads or writes
/// (`d.size`): the [`DynUse::name`] is the property, and a Java `getSize()`,
/// `isSize()` or `setSize(…)` may be what runs.
pub const DYN_BEAN_PROPERTY: &str = "bean-property";

/// [`DynUse::via`] of a Bash function name built at run time
/// (`"${root}_add"`): the [`DynUse::name`] is the literal text with a `*`
/// for the expansions (`*_add`), or a plain name a command variable holds.
pub const DYN_NAME_PATTERN: &str = "name-pattern";

/// C#, Apex, JavaScript, TypeScript and Dart: which property each accessor of a file belongs to, and the property
/// names the file writes, `--dead-code` only. An accessor's node is named
/// for its keyword (`A.get`), and the default graph draws no edge for a
/// property read, so this is what tells an accessor something may run from
/// one nothing names. By name alone: the receiver's type is not read.
/// Suppression-only, like [`DynUse`]; never an edge.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct PropertyUses {
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub accessors: Vec<PropertyAccessor>,
    /// Names read (`x.Size`, `{ Size: 3 }`, `nameof(Size)`), sorted.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub read: Vec<String>,
    /// Names assigned (`x.Size = 3`, `new X { Size = 3 }`), sorted.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub written: Vec<String>,
}

impl PropertyUses {
    pub fn is_empty(&self) -> bool {
        self.accessors.is_empty() && self.read.is_empty() && self.written.is_empty()
    }
}

/// One accessor of [`PropertyUses::accessors`].
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct PropertyAccessor {
    /// Where its definition starts ([`DefRecord::start_byte`]).
    pub start_byte: u32,
    /// The property's or event's name; [`INDEXER_NAME`] for an indexer's.
    pub property: String,
    pub runs_on: AccessorUse,
}

/// The uses of its property that run an accessor.
#[derive(Copy, Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum AccessorUse {
    /// A `get` with a body.
    Read,
    /// A `set` or `init` with a body.
    Write,
    /// One without a body (`{ get; set; }`), which holds no code apart from
    /// the property it declares, or an event's `add`/`remove`.
    Any,
}

/// The name [`PropertyUses`] gives an indexer (`this[int i]`).
pub const INDEXER_NAME: &str = "this[]";

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct DynUse {
    /// The identifier-shaped literal.
    pub name: String,
    /// The construct that named it (`getattr`, `send`, `forName`).
    pub via: String,
    pub site_line: u32,
    pub site_byte: u32,
}

/// A callable *named* somewhere cgg cannot turn into an edge: a function
/// passed as a value inside a macro's arguments (`format!("{}",
/// x.map(iso_day))`), or a path written in an attribute string
/// (`#[serde(default = "default_hops")]`).
///
/// Suppression-only, like [`DynUse`]: it never becomes an edge and never
/// reaches the unresolved buckets. The dead-code report uses it to say
/// "this callable is named here, so cgg may be blind to its caller" —
/// resolved relative to the naming file, never by simple name across the
/// workspace, because helper names like `default_true` repeat per module.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct NameMention {
    /// The name or path as written (`iso_day`, `Vec::is_empty`).
    pub name: String,
    /// What named it: `macro-arg`, or `attr:<key>` (`attr:default`).
    pub via: String,
    pub site_line: u32,
    pub site_byte: u32,
}

/// A region of code that cannot be reached because control cannot get
/// there — statements after an unconditional terminator.
///
/// Unlike everything else in a dead-code report, this is a proof rather
/// than a hypothesis: it is derived from the shape of the syntax tree,
/// not from whether cgg could find a caller.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct UnreachableRegion {
    pub start_line: u32,
    pub end_line: u32,
    pub start_byte: u32,
    pub end_byte: u32,
    /// `"after-return"`, `"after-throw"`, `"after-break"`,
    /// `"after-continue"`, `"after-panic"`.
    pub cause: String,
}

/// A name this file makes visible to other modules.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ExportRecord {
    /// The exported name as other modules see it.
    pub name: String,
    /// `"__all__"`, `"export"`, `"pub-use"`, `"capitalized"`.
    pub kind: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub target: String,
}

/// A single callable definition extracted from a file.
///
/// `Default` is derived so plugins can construct a record with
/// `..Default::default()` and stay source-compatible as optional
/// extraction signals are added.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct DefRecord {
    /// Last segment of `qualified_name`, i.e. the identifier as
    /// written in source.
    pub simple_name: String,
    /// Fully-qualified name. Joiner is `::` for Rust, `.` for Python
    /// and other `.`-ish languages, `/` for Go (package path + func).
    pub qualified_name: String,
    pub variant: DefVariant,

    /// Inclusive 1-based line numbers for human display.
    pub start_line: u32,
    pub end_line: u32,

    /// Half-open byte range in the source.
    pub start_byte: u32,
    pub end_byte: u32,

    /// Optional single-line signature preview.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub signature_hint: String,

    /// The declared return type as the declaring file means it (a Kotlin
    /// alias followed, a class by its path), set before type propagation
    /// where the resolver can tell; the signature is read otherwise.
    #[serde(skip)]
    pub resolved_return: Option<String>,

    /// Language-native visibility (`"pub"`, `"public"`, `""`).
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub visibility: String,

    /// Attributes / decorators attached at the definition site
    /// (`"#[get]"`, `"@app.route('/x')"`, `"@Override"`).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub attributes: Vec<String>,

    /// Where the declaration starts when leading decorators, attributes
    /// or annotations sit outside `start_*` (Python decorators, TS/JS
    /// decorators, Rust outer attributes): `(line, byte)` of the first
    /// one. `None` when there are none or the span already holds them
    /// (Java, C#, Kotlin and PHP put them inside the declaration node).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub decl_start: Option<(u32, u32)>,

    /// Normalized visibility. See [`Vis`].
    #[serde(default, skip_serializing_if = "Vis::is_unknown")]
    pub vis: Vis,

    /// Test role, when this definition is part of a test suite.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub test_role: Option<TestRole>,

    /// Base classes / interfaces of the type owning this definition —
    /// `class Encoder(nn.Module)`, `implements Runnable`, `: IJob`.
    ///
    /// Recorded on the *method*, not the type, because cgg's model has
    /// no node for a type: the only thing a framework rule can mark is a
    /// callable, so the contract has to travel with one. Names are
    /// stored as written, including any qualifier (`nn.Module`), since
    /// the matcher compares both the full path and the last segment.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub base_types: Vec<String>,

    /// This definition has a function body (or is `= default` / `= delete`).
    ///
    /// A C-family header prototype and the out-of-line definition are the
    /// same function. The driver drops the prototype when a body with the
    /// same qualified name and parameter list exists, so callers land on
    /// the node whose span contains the calls. A pure declaration —
    /// nothing in the tree defines it — stays, with this flag false. The
    /// C, C++ and Objective-C plugins set it from the grammar node;
    /// `..Default::default()` leaves it false and the prototype is never
    /// absorbed. Not copied onto the graph. Scala: a `def` with a body; on a
    /// constructor, that the class body's own code is part of it.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub has_body: bool,

    /// Declared inside a conditional statement (PHP `if (!function_exists
    /// ('f')) { function f() … }`): a fallback that exists only when no
    /// other definition was loaded. R: assigned under an `if`. Not copied
    /// onto the graph.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub conditional: bool,

    /// C, C++ and Objective-C (WS36): the preprocessor branches the
    /// definition sits in, outermost first, each as the start byte of its
    /// `#if`/`#ifdef`/`#ifndef` chain and the branch's position in that
    /// chain (0 for the `#if` body, then each `#elif`/`#else` in order).
    /// Two definitions are alternatives — never both compiled — when they
    /// sit in different branches of one chain. Not copied onto the graph.
    ///
    /// Clojure: a reader conditional's platform, as chain 0 and one index
    /// per platform (`#?(:clj (defn f …) :cljs (defn f …))`).
    ///
    /// Bash: the `if`, `case`, `&&`/`||`, loop, subshell and function
    /// around the definition, each as its start byte and the arm (`u32::MAX`
    /// for a function's body). Empty for one that always runs.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub preproc_branches: Vec<(u32, u32)>,

    /// C family: the signature of a prototype `unify_declarations` merged
    /// into this body when the prototype gives default arguments the
    /// body's own parameter list does not repeat (`int f(int x = 0);` in
    /// the header, `int f(int x) { … }` in the source). A call may leave
    /// those arguments out, so arity narrowing reads this list. Empty
    /// otherwise. Not copied onto the graph.
    ///
    /// SQL: the routine's parameter list, `f(a int, b text=)`, a parameter
    /// a call may leave out ending in `=` and a `VARIADIC` one in `...`;
    /// empty when none is written in parentheses.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub declared_signature: String,

    /// C++: declared inside a class body — written there, or an
    /// out-of-class body whose in-class declaration
    /// `unify_declarations` merged into it. A bare call names it only
    /// from inside the class or a class derived from it. `false` for an
    /// out-of-class body whose class the run never saw, and in every
    /// other language. Not copied onto the graph.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub class_member: bool,

    /// Objective-C++: a member of a C++ class, read by the C++ plugin. Its
    /// node is a `cpp` one, so C++ files and headers find it.
    #[serde(skip)]
    pub cpp_member: bool,

    /// C family: `static` where the signature does not say so. Its file
    /// declares it in a prototype (`static int f(void); int f(void) { … }`),
    /// or a macro writes the word. In-memory only.
    #[serde(skip)]
    pub declared_static: bool,

    /// Rust: the generic parameters of the `impl` block the method is
    /// written in, with their bounds and the block's `where` clause
    /// (`B: Backend, T` for `impl<B: Backend, T> S<B, T>`), so a parameter
    /// or return typed `B` reads as its bound as a function's own `<B:
    /// Backend>` does. Empty outside an `impl` and in every other
    /// language. Not copied onto the graph.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub impl_generics: String,

    /// TypeScript: the return type annotation as written (`Channel<T>`
    /// for `function f(): Channel<T>`, `Promise<Store>`), without the
    /// colon. A local assigned from a bare call of the function
    /// (`const c = f()`) is typed from it. Scala: the return type written,
    /// else the class a body that is one construction builds (`def make() =
    /// new Db()`), which `signature_hint` stops short of. Empty when there is
    /// none and in every other language. Not copied onto the graph.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub declared_return: String,

    /// The block a function declared in another function's body
    /// ([`NESTED_FN_ATTR`]) sits in: a bare call reaches it from inside
    /// that span only. In-memory only.
    #[serde(skip)]
    pub nested_in: Option<(u32, u32)>,
}

impl DefRecord {
    /// See [`NESTED_FN_ATTR`].
    pub fn is_nested_fn(&self) -> bool {
        self.attributes.iter().any(|a| a == NESTED_FN_ATTR)
    }

    /// The signature whose parameter list says which argument counts the
    /// definition accepts: the merged prototype's when it gives defaults
    /// ([`DefRecord::declared_signature`]), else its own.
    pub fn arity_signature(&self) -> &str {
        if self.declared_signature.is_empty() {
            &self.signature_hint
        } else {
            &self.declared_signature
        }
    }

    /// Whether this is an inline closure a plugin minted as its own
    /// callable because a registration call hands it off
    /// (`handler_at_<line>`): a `NamedClosure` carrying the `synthetic`
    /// attribute. Its body is still part of the function that writes it,
    /// which hands it off: the resolver links that function to it and
    /// types its calls with that function's scope.
    pub fn is_minted_closure(&self) -> bool {
        self.variant == DefVariant::NamedClosure
            && self.attributes.iter().any(|a| a == "synthetic")
    }

    /// Whether this is what a Kotlin `object` runs when it is first used:
    /// a `<clinit>` spanning the object, as a class's constructor spans
    /// the class. It holds the object's members and is no scope of
    /// theirs: a property declared in it is the object's, not a local.
    pub fn is_object_initializer(&self) -> bool {
        self.variant == DefVariant::Constructor
            && self.simple_name == crate::STATIC_INITIALIZER_NAME
    }

    /// Whether this is a Clojure `deftype` or `defrecord`, which `->Name`
    /// (and a record's `map->Name`) constructs.
    pub fn is_clojure_type(&self) -> bool {
        self.signature_hint.starts_with("(deftype ")
            || self.signature_hint.starts_with("(defrecord ")
    }

    /// Whether `self` and `other` sit in different branches of one
    /// preprocessor chain, so that no configuration compiles both
    /// ([`DefRecord::preproc_branches`]).
    pub fn preproc_exclusive(&self, other: &DefRecord) -> bool {
        self.preproc_branches.iter().any(|&(g, i)| {
            other
                .preproc_branches
                .iter()
                .any(|&(h, j)| g == h && i != j)
        })
    }
}

/// A single call-site reference extracted from a file.
///
/// `Default` is derived so plugins can construct a record with
/// `..Default::default()` and stay source-compatible as optional
/// fields are added — the same contract [`DefRecord`] already has.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct RefRecord {
    /// Identifier at the call site as written (`foo`, `do_thing`,
    /// `obj.method`'s `method`).
    pub name: String,
    /// Fully-qualified receiver path when determinable from the
    /// source alone (e.g. `a::b::c` in a Rust path; `self.method`
    /// yields `self.method`). Empty if no path information is
    /// available; resolution is the job of Task 6+.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub receiver_hint: String,

    pub site_line: u32,
    pub site_byte: u32,

    /// The registrar call this reference sits inside, when it is an
    /// argument to one: `app.get`, `Route::get`, `router.HandleFunc`.
    /// Empty for an ordinary call site.
    ///
    /// This is the landing zone for framework route metadata. Nothing
    /// else could hold it: `attribute_key` discards arguments by design
    /// (`@app.route('/x')` normalizes to `app.route`), and `DynUse` is
    /// suppression-only by explicit contract. Without it an entry node
    /// could say *that* a route exists but never *which* — and a list of
    /// anonymous routes is not an attack surface map.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub context: String,

    /// First string literal argument of `context`'s call — the route
    /// path, queue name, or command string. Empty when there was none.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub route: String,
    /// The string `context`'s call passes under a `name`, `id` or `uri`
    /// key — a keyword argument, an options-object property or a labelled
    /// argument (`mcp.add_tool(f, name="search")`, `tool({ name: "search",
    /// execute })`, `&mcp.Tool{Name: "search"}`). Empty when there was
    /// none. Only a `tool`-kind rule reads it: a tool's name is what the
    /// model calls it by, and the first string argument there is as often
    /// a description or a model id as a name.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub name_arg: String,
    /// Keyword-argument names at the call site (`f(data=1, ctx=2)` ->
    /// `["data", "ctx"]`).
    ///
    /// Used to eliminate duck-typed fan-out candidates whose signature
    /// cannot accept the call: a call passing `data=`/`context=` is not
    /// reaching a method that takes `w, x, y, z`. Empty when the call
    /// passes none, or when the plugin does not capture them.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub kwargs: Vec<String>,

    /// Set when this reference was extracted from inside a macro's raw
    /// token tree (Rust `refs_from_token_tree`), where any `receiver_hint`
    /// was inferred from bare token adjacency rather than a typed
    /// expression, and can therefore name a type alias's bare name or a
    /// file-wide `var_types` guess that turns out wrong in a way an
    /// ordinary expression's receiver cannot. `context` already carries
    /// registrar/route metadata for Rust (`refs_from_args`), so this is a
    /// separate field rather than an overload: the resolver uses it as
    /// permission to retry a failed qualified lookup with the receiver
    /// dropped, once, and only on a crate-wide-unique simple name.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub from_macro_arg: bool,

    /// Set when `receiver_hint` is a *path* the call was written through
    /// (Rust `serde_json::from_str`, receiver `serde_json`) rather than a
    /// value (`parser.from_str`). A one-segment path carries no `::` of
    /// its own, so without this the resolver cannot tell an external
    /// crate head from a local variable and fans the call out by name
    /// to every same-named method in the workspace.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub path_receiver: bool,

    /// Set when the call is a method call (`… . name (`) whose receiver
    /// the extractor could not recover — a chain inside a macro's tokens.
    /// An empty `receiver_hint` then does not mean a bare call, so the
    /// bare-call rule (a bare name is never a method) must not apply.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub dot_call: bool,

    /// Set when the call is written through `->` (`recv->name()`, C/C++):
    /// the receiver is dereferenced. A receiver declared as a class
    /// template then reaches what its `operator->` returns — the template's
    /// first argument, recorded under [`DEREF_SUFFIX`] — while `recv.name()`
    /// reaches the template itself.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub arrow: bool,

    /// Set when the call is a macro invocation (Rust `err!(…)`). Macros
    /// live in their own namespace: a local value of the same name
    /// (`Err(err) => err!(…)`) does not shadow one.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub macro_call: bool,

    /// Set when the receiver is the enclosing method's invocant — a
    /// Perl `my $self = shift;` / `my ($class, …) = @_;` / signature's
    /// first parameter, or `shift->m()`. The call then names a method of
    /// the caller's own package or one it inherits.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub invocant: bool,

    /// Set when `receiver_hint` is an implicit receiver the call was not
    /// written through: a bare call inside a Kotlin `x.run { … }` /
    /// `x.apply { … }` / `with(x) { … }` lambda, whose receiver `x` is
    /// recorded. The call is `x`'s member when its type declares one, and
    /// otherwise a call to an enclosing scope (a bare call).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub implicit_receiver: bool,

    /// Set on a bare call whose `self` the source may not show: inside a
    /// Ruby block (which `instance_exec` / `instance_eval` can run against
    /// another object), or in a class reopened by a qualified name with no
    /// superclass written (`class Lib::Name`, whose ancestors are the
    /// library's). A member of another type of the file is then kept as a
    /// guess when the calling scope reaches none of the name.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub loose_self: bool,

    /// The start byte of a same-file definition the call cannot be to:
    /// the non-recursive binding it sits in (OCaml `let f x = f (x + 1)`
    /// without `rec` calls an earlier `f`, never itself).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub not_def: Option<u32>,

    /// How many arguments the call passes, where the language makes a
    /// function's arity part of its identity — Erlang's `f/1` and `f/2`
    /// are different functions that share a name — or selects among
    /// overloads (Java, Scala, C++: `type_hints::accepts_arity`). `None`
    /// when unknown or irrelevant.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub arity: Option<u32>,

    /// Swift: the argument labels the call writes, one per argument in
    /// order — the label, `_` for an unlabeled argument, `{` for a
    /// trailing closure — when any argument is labeled (WS28). Swift
    /// overloads are told apart by their labels as often as by their
    /// count (`init(count:)`, `init(data:)`); see
    /// `type_hints::accepts_labels`. Kotlin: the same, a named argument's
    /// name being its label, when the call names one or ends in a lambda.
    /// Empty otherwise.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub arg_labels: Vec<String>,

    /// Set when the site *names* a callable as a value without calling
    /// it, written in a shape that carries its receiver: a Java method
    /// reference (`this::m`, `Type::m`, `Type::new`), a C# method group
    /// (`Select(F)`, `evt += this.H`, `Func<int> f = F`). The record is
    /// resolved exactly as a call through that receiver would be, and
    /// every edge it produces is a [`crate::graph::Via::Reference`] edge —
    /// gated behind `--reference-edges` like every other reference.
    ///
    /// Unlike a [`VALUE_REF_HINT`] record, whose receiver is plumbing,
    /// `receiver_hint` here is a real receiver. Plugins emit these only
    /// when the run asked for reference sites (`ExtractCtx`), so an
    /// ordinary run's graph and audit are untouched.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub value_ref: bool,

    /// Set when `name` is a class the site constructs (Java `new C(…)`,
    /// `C::new`, `super(…)`), which a bare call of a method named like a
    /// class (`Tuple(a, b)` through a static import) is not.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub constructs: bool,

    /// Set when the site names a member with no argument list, in a
    /// language where that is either a value read or a call to a method
    /// declared without parameters (Scala `b.size`, a bare `helper`).
    /// Such a record is kept only when some callable of its language is
    /// declared without a parameter list under that name and no local
    /// binding shadows it (`cgg_resolve::value_refs::prune_paren_less`);
    /// otherwise it is a value read, not a call, and is dropped before
    /// resolution.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub paren_less: bool,

    /// Set when `receiver_hint` is a *type* rather than an expression:
    /// the call's receiver was a cast (`((Foo) o).m()`, `(o as Foo).M()`,
    /// `o.(Foo).M()`), a construction (`new Foo().m()`, `Foo().m()`,
    /// `Foo{A: 1}.M()`), read from the tree by the plugin. The receiver
    /// is then an instance of that type whatever its spelling: a
    /// lowercase type name (`&server{}`) is still a type, never a
    /// variable to fan out by name over. (Type propagation does not set
    /// it: a value it types keeps the reading it always had.)
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub typed_receiver: bool,

    /// Set by type propagation when it rewrote `receiver_hint` to a type
    /// it only guessed at: a variable's type read from the file-wide
    /// last-write-wins map where no declaration in the calling function
    /// (or a field / top-level one) confirms it, a return-type name match,
    /// or a constructor heuristic. The rewrite still drives resolution
    /// exactly as before; the flag only keeps a binding through that
    /// receiver from being reported at `high` confidence, which means the
    /// receiver's type is known, not inferred.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub weak_receiver_type: bool,

    /// Set by type propagation when it rewrote a Go `receiver_hint` to the
    /// type a declaration gives it: `pubsub` → `pubsub.PublishSubscriber`
    /// for a parameter `pubsub pubsub.PublishSubscriber`. The new head is
    /// the type's package, never a local of the same name (a parameter is
    /// not in scope in the signature its type is written in) (WS27).
    /// C#, Java, Groovy: the type was written in another file (a method's
    /// declared return type, an inherited field's type), so this file's
    /// scopes and imports do not say which type of that name it is.
    /// Scala: the receiver is a value of the type, not its companion object.
    /// In-memory only.
    #[serde(skip)]
    pub retyped_receiver: bool,

    /// Kotlin: the receiver and arguments as expressions, and what
    /// `cgg_resolve::kotlin_types` read off them. In-memory only.
    #[serde(skip)]
    pub kotlin: Option<Box<crate::kotlin::KtSite>>,

    /// Set when the site *reads* an attribute off a receiver without
    /// calling it (`voxel.feats`, `pipeline.device`) and the read is
    /// a candidate for a property edge: an edge to the `@property`
    /// getter the attribute resolves to, emitted only when the
    /// receiver's type is known from a declaration and that type (or a
    /// base of it) declares exactly one such property. Gated behind
    /// `--property-edges`; plugins emit these only when the run asked
    /// for property sites, so an ordinary run's facts are untouched.
    /// Reads that resolve to nothing are dropped silently — a value
    /// read that is not a property is not a miss.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub property_read: bool,

    /// The module qualifier of the receiver's type, set by type
    /// propagation alongside the [`RefRecord::receiver_hint`] rewrite:
    /// `sampler = pkg.samplers.Sampler(...)` types `sampler` as
    /// `Sampler` and carries `pkg.samplers` here. The hint must stay
    /// a bare type name (owner lookups key on it), but two same-named
    /// classes in different modules are told apart by where their
    /// declaration file sits — the qualifier says which module the
    /// written constructor path named. `None` when the type came from a
    /// bare spelling or a non-constructor source.
    /// C#: the whole path of the type of a field another file declares,
    /// `?` after it where that is not certain.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub receiver_module: Option<String>,

    /// The type of the call's single argument, where its syntax states it
    /// (a literal, `format!`, a `.to_string()` call): `&str`, `String`,
    /// `char`, `u8`. A Rust type implementing one generic trait several
    /// times (`impl From<&str> for T`, `impl From<u8> for T`) is called
    /// through whichever impl the argument's type selects; this picks it.
    /// `None` when unknown. The Rust plugin sets it, and the Kotlin one on
    /// operator uses.
    ///
    /// Before type propagation it may instead hold
    /// [`ARG_VAR_PREFIX`]`<name>`: the argument is the variable (or
    /// `self.field`) `<name>`, possibly `.clone()`d, whose type propagation
    /// reads where the call is and writes here — or clears.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub arg_type: Option<String>,

    /// The keyword, option key or argument label a registrar argument was
    /// passed under: `tools` for `create_react_agent(m, tools=[t])` (Python
    /// `tools=`, a JS/TS options object's `tools:`, a Swift, Kotlin or
    /// Dart label, a C# `tools:` named argument). Empty for a positional
    /// argument. A rule's registrar written `Agent:tools`
    /// ([`crate::frameworks::split_registrar_slot`]) matches only the
    /// arguments passed under that slot, so `prompt=p` is not a tool.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub slot: String,
}

/// Go: a function or method value written into a struct field, `RunE: run`
/// in a `cobra.Command{…}` or `e.HTTPErrorHandler = f`
/// ([`FileFacts::field_values`]).
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct FieldValue {
    /// The struct's type as written (`cobra.Command`), or the value whose
    /// field is assigned (`s.echo`). Type propagation writes the type's
    /// import path and name here (`github.com/spf13/cobra.Command`; the
    /// name empty when only the package is known).
    pub owner: String,
    /// `owner` is a value, not a type.
    pub assigned: bool,
    pub field: String,
    /// The value: a name, and what it is selected from (`h` of `h.run`),
    /// empty for a bare one.
    pub name: String,
    pub through: String,
    pub site_line: u32,
    pub site_byte: u32,
    /// The declarations the value names. Filled by type propagation, which
    /// drops the records it finds none for.
    #[serde(skip)]
    pub targets: Vec<(FileId, u32)>,
}

/// The modules a Julia file declares and the files it includes
/// ([`FileFacts::julia_scopes`]).
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct JuliaScopes {
    /// In source order, so an enclosing module comes first.
    pub modules: Vec<JuliaModule>,
    /// The path each `include("x.jl")` names, and where it is written: the
    /// file's code runs in the module around the `include`. Empty for a
    /// path that is not written out.
    pub includes: Vec<(String, u32)>,
    /// The names each `export` lists, and where it is written. Empty for
    /// one computed (`@eval export $name`).
    pub exports: Vec<(String, u32)>,
    /// The span of each `@reexport using M`: what it brings in, the module
    /// around it exports as well.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub reexports: Vec<(u32, u32)>,
    /// The `struct`s and `abstract type`s of the file.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub types: Vec<JuliaType>,
    /// The functions declared without a method (`function f end`), and
    /// where: other modules add the methods.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub generics: Vec<(String, u32)>,
    /// What each definition of the file takes, in source order.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub methods: Vec<JuliaMethod>,
    /// What each call of the file passes, by where it is written.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub calls: Vec<JuliaCall>,
    /// Uses of macros (`@m x`) and of operators that are not Base's
    /// (`a ⊕ b`): references only when the tree defines the name.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub deferred: Vec<RefRecord>,
    /// Definitions written by their bare name that add a method to a
    /// function of a module outside the tree (`import Base: show`, then
    /// `show(io, x::T) = …`): the start byte and that module.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub extends: Vec<(u32, String)>,
}

/// `module M … end` in a Julia file.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct JuliaModule {
    pub name: String,
    pub start_byte: u32,
    pub end_byte: u32,
}

/// `struct T <: S … end` or `abstract type T <: S end` in a Julia file.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct JuliaType {
    pub name: String,
    pub start_byte: u32,
    pub is_abstract: bool,
    /// The supertype's last name; empty when none is written.
    pub parent: String,
    /// How many arguments the constructor Julia writes takes: one per
    /// field. `None` when the fields could not all be read.
    pub fields: Option<u32>,
    /// It declares a constructor itself, and so gets none from Julia.
    pub inner_constructor: bool,
    /// `@kwdef`: it can be built from keyword arguments alone.
    pub keywords: bool,
}

/// What a Julia method takes ([`JuliaScopes::methods`]).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct JuliaMethod {
    pub start_byte: u32,
    /// The positional arguments it needs, and the most it takes (`None`
    /// with a varargs parameter). Keyword arguments choose no method.
    pub required: u32,
    pub max: Option<u32>,
    /// The declared type of each positional parameter, as written; empty
    /// for one with none.
    pub types: Vec<String>,
    /// Written `T{X}(…)`: only a call that names the parameters reaches it.
    pub braces: bool,
    /// `(m::T)(x) = …`: the type whose values are called.
    pub called_type: String,
}

/// What a Julia call passes ([`JuliaScopes::calls`]).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct JuliaCall {
    /// The site byte of its reference.
    pub site_byte: u32,
    /// The callee is itself a call (`T(1)(x)`), not a name: another call
    /// starts at the same byte.
    pub computed: bool,
    /// The positional arguments, a `do` block's function included.
    pub args: u32,
    /// There may be more (`f(xs...)`).
    pub open: bool,
    /// Written `T{X}(…)`.
    pub braces: bool,
    /// The type of each argument whose type is certain, empty for the
    /// others; empty when none is.
    pub types: Vec<String>,
    /// The type of the value called, when it is one: a parameter declared
    /// `m::T`, a local set once to `T(…)`, or `T(…)` itself.
    pub callee_type: String,
}

/// One thing an OCaml file binds, and where its name is in scope
/// ([`FileFacts::ocaml_bindings`]).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct OcamlBinding {
    /// Empty for an `open` or `include`, which bring the names they hold.
    pub name: String,
    pub what: OcamlBound,
    pub from: u32,
    pub to: u32,
    /// The start byte of the `struct … end` around it; `None` at the
    /// file's own level.
    pub structure: Option<u32>,
    /// Bound in an expression (`let … in`), so no member of the structure.
    pub local: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum OcamlBound {
    /// The start byte of the callable a `let` defines; `None` for a value
    /// that is none (`external`, `let (a, b) = …`).
    Value(Option<u32>),
    Module(OcamlModuleExpr),
    Open(OcamlModuleExpr),
    Include(OcamlModuleExpr),
}

/// What a module is written as. A functor, and its application, is its
/// body.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum OcamlModuleExpr {
    /// `A.B`.
    Path(String),
    /// `A.B`, for the result of applying it: `A.B (C)`, or a functor whose
    /// body is not written out; and where that starts.
    Applied(String, u32),
    /// The `struct … end` that starts there.
    Structure(u32),
    /// A functor's parameter or a first-class module, by where it is
    /// written: one of the modules handed to it ([`OcamlFill`]).
    Hole(u32),
    Opaque,
}

/// The parameter of a functor or a function that a hole is
/// ([`FileFacts::ocaml_slots`]).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct OcamlSlot {
    /// Where the functor's `struct … end` (or the application its body is),
    /// or the function's `let`, starts.
    pub owner: u32,
    pub arg: OcamlArg,
    pub hole: u32,
}

/// Which argument: a functor's by position, a function's by position among
/// those with no label, or by label.
#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum OcamlArg {
    At(u32),
    Labeled(String),
}

/// A module written where a hole takes it ([`FileFacts::ocaml_fills`]).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct OcamlFill {
    pub to: OcamlFillTo,
    /// `Opaque` for a value that is not a module written out.
    pub module: OcamlModuleExpr,
    pub site_line: u32,
    pub site_byte: u32,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum OcamlFillTo {
    /// `(val if c then (module A) else (module B))`: that hole of the file.
    Hole(u32),
    /// `F (A)`.
    Functor(String, OcamlArg),
    /// `f (module A)`.
    Function(String, OcamlArg),
    /// `(module A)` as a value, which whatever holds it unpacks. Recorded on
    /// a `--dead-code` run only.
    Value,
}

/// A value an OCaml file reads by name ([`FileFacts::ocaml_reads`]).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct OcamlRead {
    pub name: String,
    pub site_line: u32,
    pub site_byte: u32,
    /// The definitions it may name that no call or function value recorded
    /// there is linked to, as `(file, start byte)`, and whether each is a
    /// guess (`cgg_resolve::ocaml_modules`).
    #[serde(skip)]
    pub defs: Vec<(FileId, u32, bool)>,
}

/// What an `.mli` shows of the `.ml` beside it
/// ([`FileFacts::ocaml_interface`]): the names it declares, in a nested
/// signature too.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct OcamlInterface {
    /// Values and modules, and whether each is declared at the file's own
    /// level.
    pub names: Vec<(String, bool)>,
    /// It includes a signature it does not write out, at its own level.
    pub open: bool,
    /// The same of a nested one, or a module typed by a signature's name.
    pub nested_open: bool,
}

/// An OCaml file as a compilation unit, read by the driver from the `dune`
/// file that builds it ([`FileFacts::ocaml_unit`]).
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct OcamlUnit {
    /// The directory whose files see each other as modules.
    pub group: String,
    /// The libraries the directory's stanzas name; `None` when no `dune`
    /// file builds it.
    pub libraries: Option<Vec<String>>,
    /// The library the file is a module of.
    pub library: Option<OcamlLibrary>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct OcamlLibrary {
    /// Its `name`, which is also its module's, then its `public_name`.
    pub names: Vec<String>,
    /// Whether its modules are reached through the library's own.
    pub wrapped: bool,
}

/// The R package a file belongs to, from the `DESCRIPTION` above it
/// ([`FileFacts::r_package`]).
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct RPackage {
    /// Its name (`Package:`), as `pkg::f()` writes it.
    pub name: String,
    /// The directory of its `DESCRIPTION`, which tells two packages of one
    /// name apart.
    pub root: String,
    /// The place of an `R/` file in the order the package loads them; a
    /// later file's function replaces an earlier one of its name. `None`
    /// for a file under `tests/`, which sees the package's functions and
    /// adds none.
    pub load_order: Option<u32>,
}

/// What Ruby code says of its classes and of the values its names hold
/// ([`FileFacts::ruby`]). A value is written as the chain of names that
/// yields it, without arguments: `Foo.new`, `@store.log`, `make` (a call on
/// `self`), `%x` (the local `x`), `self.class`.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct RubyFacts {
    /// Every `class`, `module` and `X = Class.new(…)`, in source order.
    pub types: Vec<RubyType>,
    /// Every `def` inside one of them, in source order.
    pub methods: Vec<RubyMethod>,
    /// Every assignment of an instance or class variable, and of an
    /// attribute through `self`.
    pub ivars: Vec<RubyIvar>,
    /// The constants given a value: the type around them, the name, the
    /// value (`None`: one no chain of names yields).
    pub consts: Vec<(Option<u32>, String, Option<String>)>,
    /// The receiver of a call where it is a chain of names: the call's
    /// first byte, the length of its receiver hint, the chain.
    pub receivers: Vec<(u32, u32, String)>,
    /// Constructions no class is written at: `new` on `self`,
    /// `self.class.new`. The call's first byte, its line, the value.
    pub built: Vec<(u32, u32, String)>,
    /// Locals holding what a chain of names yields, over the code where
    /// that is certain.
    pub locals: Vec<ScopedType>,
    /// The attributes assigned through a receiver other than `self`.
    pub sets: Vec<String>,
}

/// One declaration of a Ruby class or module; a reopened one has several.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct RubyType {
    /// `A::B`, by the declarations around it.
    pub qn: String,
    /// The type it is written in, by its index in [`RubyFacts::types`].
    pub parent: Option<u32>,
    pub start_byte: u32,
    pub end_byte: u32,
    pub module: bool,
    /// The superclass as written; `?` for one a call computes.
    pub superclass: Option<String>,
    /// What it mixes in, as written, in source order.
    pub mixins: Vec<(RubyMixin, String)>,
    /// `attr_reader`, `attr_accessor`, `attr_writer`: the name, whether it
    /// is the class object's, readable, writable.
    pub attrs: Vec<(String, bool, bool, bool)>,
    /// `alias_method :new, :old`, `alias new old`.
    pub aliases: Vec<(String, String)>,
    /// `delegate :m, to: :x`: the method and the value it is called on.
    pub forwards: Vec<(String, String)>,
}

/// How a Ruby module joins a class.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum RubyMixin {
    Include,
    Prepend,
    /// Its methods become the class object's.
    Extend,
    /// What a module extends the classes that include it with
    /// (`def self.included(base) = base.extend(X)`).
    ExtendIncluder,
}

/// Whose method a Ruby `def` is.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum RubyLevel {
    #[default]
    Instance,
    /// The class object's: `def self.m`, a `def` in `class << self`.
    Singleton,
    /// Both (`module_function`).
    Both,
    /// The class object's of every class including the module
    /// (`class_methods do … end`).
    IncluderSingleton,
    /// An instance method of the type around the one it is written in
    /// (`extension do … end`).
    Outer,
    /// No type cgg can name (a `def` in another method's block).
    Unowned,
}

/// One Ruby `def`.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct RubyMethod {
    pub start_byte: u32,
    pub end_byte: u32,
    /// The type it is written in.
    pub owner: u32,
    pub name: String,
    pub level: RubyLevel,
    /// What it returns, when every way out of it yields a chain of names or
    /// `nil`; empty otherwise.
    pub returns: Vec<String>,
}

/// One assignment of a Ruby instance or class variable.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct RubyIvar {
    /// The type it is written in.
    pub owner: u32,
    /// Whether `self` is the class object there.
    pub singleton: bool,
    /// `@name`.
    pub name: String,
    pub at: u32,
    /// `None`: a value no chain of names yields.
    pub value: Option<String>,
}

/// A type's body, or one of several, and the values it declares
/// ([`FileFacts::member_scopes`]).
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct MemberScope {
    /// The type's path, as its members' qualified names spell it.
    pub owner: String,
    pub start_byte: u32,
    pub end_byte: u32,
    /// Its supertypes as written.
    pub bases: Vec<String>,
    /// A Swift `extension` of the type.
    pub extends: bool,
    pub values: Vec<MemberValue>,
}

/// A field, property or primary constructor parameter.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct MemberValue {
    pub name: String,
    /// The declaration's span.
    pub start_byte: u32,
    pub end_byte: u32,
    /// C#: the last name of its type, where that says whether it can be
    /// called: a call passes over a field that cannot. Empty: a call of the
    /// name means this value.
    pub type_name: String,
    /// Not inherited.
    pub private: bool,
}

/// What a call through a TypeScript namespace, or on a Go receiver typed
/// through struct fields, names ([`FileFacts::ns_calls`]).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct NsCall {
    /// The callable's qualified name (`A.B.f`, `A.B.C.constructor`). Of a
    /// value that is one of several TypeScript types (`x: A | B`), the names
    /// of each one's, a line each.
    pub qn: String,
    /// The definitions of it the call can reach, as `(file, start byte)`.
    /// Empty when the name is no callable the call can reach: a member the
    /// namespace does not export, or one holding a value (a Go field).
    pub defs: Vec<(FileId, u32)>,
    /// Something the tree does not show may answer the name instead: the
    /// edge is never `high`.
    pub doubtful: bool,
}

impl NsCall {
    /// The name `qn` leads to `defs` and nothing else.
    pub fn new(qn: String, defs: Vec<(FileId, u32)>) -> Self {
        NsCall {
            qn,
            defs,
            doubtful: false,
        }
    }

    /// The callables' qualified names.
    pub fn names(&self) -> impl Iterator<Item = &str> {
        self.qn.split('\n')
    }
}

/// A value a JavaScript/TypeScript file binds inside a function or a block
/// and the span it is in scope in ([`FileFacts::ts_hiding`]).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct TsHiding {
    pub name: String,
    pub start_byte: u32,
    pub end_byte: u32,
    /// The name is a type there as well (a class, an enum).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub names_type: bool,
}

/// A field a JavaScript/TypeScript class only ever gives a `new X()`
/// ([`FileFacts::built_fields`]).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct BuiltField {
    /// One of the class's methods, whose `this.<field>` it is.
    pub start_byte: u32,
    pub end_byte: u32,
    pub field: String,
    /// The class as written (`A`, `ns.A`).
    pub class: String,
}

/// A module-level object literal of a JavaScript/TypeScript file and what
/// its keys hold ([`FileFacts::js_objects`]).
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct JsObject {
    /// The binding and the keys that lead to it (`api`, `api.users`);
    /// empty for the object that is a CommonJS module's exports
    /// (`module.exports = { … }`), `default` for `export default { … }`,
    /// and `.api` for an object under a key of the former. Of the objects
    /// nested in those two only the names, the objects and the shorthand
    /// methods ([`JsFunctionForm::Option`]) are read.
    pub path: String,
    /// Where the literal starts.
    pub start_byte: u32,
    /// By key, in source order; of a repeated key, the last.
    pub members: Vec<JsMember>,
    /// What else carries keys into it, in source order: the path a spread
    /// names (`...base`, `...ns.base`), or `None` for what cgg cannot read
    /// (another spread, a computed key, `Object.assign` to the object).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub spreads: Vec<Option<String>>,
    /// Keys something writes later that the literal does not have, where
    /// it has spreads.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub written: Vec<String>,
}

/// A write that may put another function where a call of the name or member
/// goes: an assignment, or the initialiser of a name the file assigns as
/// well ([`FileFacts::js_writes`]).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct JsWrite {
    /// `f`, or `api.load` where the file imports `api`.
    pub path: String,
    pub site_byte: u32,
    /// What is written, where that is a name, a member or a call short
    /// enough to compare; else empty.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub value: String,
}

/// A name a JavaScript/TypeScript file binds to a member of something the
/// module names: `const { list } = nest.users`, `const save = api.save`,
/// `const { users: u } = require('./nest').nest`
/// ([`FileFacts::js_reads`]).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct JsRead {
    pub name: String,
    /// What the name stands for, by segment; the first is a name, or a
    /// `require('…')` as written.
    pub path: Vec<String>,
    /// Where the declaration is.
    pub site_byte: u32,
    /// The span the name is in scope in ([`TsHiding`]); `None` at the
    /// file's own level.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub scope: Option<(u32, u32)>,
}

/// One key of a [`JsObject`].
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct JsMember {
    pub name: String,
    pub value: JsMemberValue,
    /// The source shows something that may replace the value: the binding
    /// or the key is written again, or a later spread or computed key may
    /// carry the same key; or it is a getter, whose result is what a call
    /// runs. A call through it is never certain.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub doubtful: bool,
}

/// How a [`JsMember`]'s function is written.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum JsFunctionForm {
    /// `save() {…}`.
    Method,
    /// `save: function () {…}`.
    Expression,
    /// `save: function store() {…}`: a callable under its own name.
    Named,
    /// `save: () => {…}`: `this` is not the object.
    Arrow,
    /// `save() {…}` in an object nested in the module's own export, as
    /// often a framework's options as a namespace: a callable by the name
    /// it has as a method anywhere, reached by the whole path too.
    Option,
}

/// What a [`JsMember`] holds.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum JsMemberValue {
    /// The function defined at `start` ([`DefRecord::start_byte`]).
    Function { start: u32, form: JsFunctionForm },
    /// A name or a dotted path of the module (`{ dep }`, `{ run: m.dep }`).
    Name(String),
    /// Another object literal: the [`JsObject`] of the longer path.
    Object,
    /// The literal `true`.
    True,
    /// Anything else.
    Value,
}

/// What a JavaScript/TypeScript file says to and of a Vuex store
/// ([`FileFacts::vuex`]).
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct VuexFacts {
    /// The stores made at module level (`new Vuex.Store({…})`): the
    /// [`JsObject::path`] of the options and the names bound to the store
    /// (`default` for `export default`, empty for `module.exports`).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub stores: Vec<(String, Vec<String>)>,
    /// Names bound to the modules webpack's `require.context` finds in a
    /// directory, each under its file's name: `(name, directory)`.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub module_dirs: Vec<(String, String)>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub calls: Vec<VuexCall>,
}

/// `dispatch('user/login')` or `commit('SET')`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct VuexCall {
    pub site_line: u32,
    pub site_byte: u32,
    /// `commit`, which runs a mutation; else `dispatch`, an action.
    pub commit: bool,
    pub name: String,
    /// `{ root: true }`: the name is the store's, not the module's.
    pub root: bool,
    pub on: VuexOn,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum VuexOn {
    /// The context an action is passed; the action's `actions` literal
    /// starts here.
    Context(u32),
    /// A store, as written (`store`, `this.$store`).
    Store(String),
}

/// A call whose head or bare name a value hides ([`FileFacts::ns_hidden`]).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct NsHidden {
    /// The receiver as written.
    pub receiver: String,
    /// A namespace of the tree has the hidden name: a capitalised one is
    /// the value all the same, not a type.
    pub names_namespace: bool,
}

/// Ends a TypeScript call marker (`f() as ReturnType`) that the JS/TS
/// plugin read off a computed annotation (`ReturnType<typeof f>`) rather
/// than a bare call's value: the resolver reads `f`'s declared return type
/// for it, and leaves it typed as the operator (`ReturnType`, which types
/// nothing) when it cannot.
pub const TS_DECLARED_CALL_MARKER: &str = " as ReturnType";

/// Marks a [`RefRecord::arg_type`] that names a variable to be typed,
/// not a type.
pub const ARG_VAR_PREFIX: &str = "=";

/// Heads the base of a Rust chain marker that starts at a function
/// (`let (a, b) = t::pair()?;`), before the function's path.
pub const RUST_FN_BASE: &str = "()";

/// Heads the base of a Rust chain marker that is a path alone, a unit
/// struct's value if it names one (`let b = B;`).
pub const RUST_UNIT_BASE: &str = "=";

/// A Rust method call on a value reached only from types that other crates
/// declare (`n.parent().unwrap().kind()`, `n: tree_sitter::Node`).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct OutsideReceiver {
    /// The call's [`RefRecord::site_byte`] and [`RefRecord::name`]: the
    /// calls of one chain share their first byte.
    pub site_byte: u32,
    pub method: String,
    /// The paths of the types the value is made of; none for builtin and
    /// prelude types alone.
    pub types: Vec<String>,
    /// The methods it was reached through. One a trait of the tree declares
    /// may have returned a type of the tree.
    pub via: Vec<String>,
    /// The declarations of the tree it was read from, whose types have to be
    /// other crates' too.
    pub from: Vec<RustDeclared>,
}

/// A declaration of the tree a Rust value's type is read from.
#[derive(Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum RustDeclared {
    /// A free function, by the path it is called by.
    Function(String),
    /// A method or associated function of a type or trait, by bare names.
    Method(String, String),
    Field(String, String),
}

/// What a Rust function returns or a field holds: `types` when it is made of
/// other crates' types alone (see [`OutsideReceiver::types`]).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RustMade {
    /// A free function goes by its name alone here.
    pub of: RustDeclared,
    pub start_byte: u32,
    pub types: Option<Vec<String>>,
}

/// The two-phase AST pass output for a single file.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct FileFacts {
    pub file: FileId,
    pub path: PathBuf,
    /// The path inside the analyzed tree, headed by the root's own
    /// directory name (`proj/pkg/mod.py`), whatever spelling of the root
    /// was typed and wherever the tree sits on disk. Set by the driver;
    /// empty in facts built elsewhere, where readers fall back to
    /// [`Self::path`]. Read where a resolver matches path *text*, so that
    /// directories above the root cannot change the graph.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub tree_path: String,
    /// Whether the file has syntax errors. A type around an error may be
    /// lost, and its methods then read as functions of the file's own
    /// level. Set by the driver. In-memory only.
    #[serde(skip)]
    pub parse_errors: bool,
    /// A plugin that reads the source itself found it nested past
    /// `cgg_lang::MAX_NESTING` and stopped: the driver skips the file as
    /// `too-deep`. In-memory only.
    #[serde(skip)]
    pub too_deep: bool,
    /// The path below the analysis root, with nothing of the root itself
    /// (`pkg/mod.py`): what a decision about a file's *role* reads (a
    /// test, template, helper or route directory), since neither the
    /// directories a tree sits in nor the name its checkout was given say
    /// anything about the code. Set by the driver; empty in facts built
    /// elsewhere, where readers fall back to [`Self::path`].
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub root_path: String,
    pub language: String,
    pub definitions: Vec<DefRecord>,
    pub references: Vec<RefRecord>,
    /// Import / use / package declarations, serialized as the raw
    /// source slice with a structural tag. Task 6 consumes these for
    /// scope-aware resolution.
    pub imports: Vec<ImportRecord>,
    /// C#: the namespaces the project's SDK opens in every file
    /// (`<ImplicitUsings>`). Kept apart from [`Self::imports`]: they are
    /// there whether or not the project uses them, so they are evidence
    /// that a framework is present and never a reason to call another
    /// import ambiguous.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub implicit_usings: Vec<String>,
    /// C#: the `class_qn` of each type declared with type parameters,
    /// which names a type apart from one of its name without them.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub generic_types: Vec<String>,
    /// Local variable type annotations: (var_name, type_name, scope_byte).
    /// Used by the type propagator to rewrite receiver_hints.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub local_types: Vec<LocalType>,
    /// Which of [`Self::local_types`] were read off a `Type::f(…)` path
    /// call and still need `f`'s return type checked.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub assoc_call_locals: Vec<AssocCallLocal>,
    /// Typed bindings declared outside every callable: a module's own
    /// `const c = new Client()` (JS/TS), a package-level `var c =
    /// pkg.NewClient()` (Go). A receiver they name, at a site where no
    /// local or parameter of the name is in scope, is typed the way a
    /// local's would be (see [`ModuleType`]).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub module_types: Vec<ModuleType>,
    /// Dart: the top-level types the file declares, of every kind (a class,
    /// an enum, a typedef), so that a type name can be told from one an
    /// import brings from outside the tree.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub declared_types: Vec<String>,
    /// Dart, Scala: the types the file itself writes for its values and calls,
    /// taken before types other files declare are read into it. In-memory
    /// only.
    #[serde(skip)]
    pub written_types: Vec<String>,
    /// Class fields (`StreamOutput* streams` on `Kernel`). The call is
    /// usually in another file from the declaration, so the propagator
    /// indexes these across the whole run and walks one `->` / `.` hop.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub field_types: Vec<FieldType>,
    /// Object-like macros (`#define THEKERNEL Kernel::instance`). The
    /// replacement is kept as text; the type propagator expands chains
    /// of such macros and field hops against [`Self::field_types`].
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub macro_aliases: Vec<MacroAlias>,
    /// `&Type::method` stored into a table that an indexed `->*` call
    /// later dispatches through.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub member_ptr_takes: Vec<MemberPtrTake>,
    /// Names this file makes visible to other modules.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub exports: Vec<ExportRecord>,
    /// Identifier-shaped literals used for dynamic dispatch.
    /// Suppression-only; never becomes an edge.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub dyn_uses: Vec<DynUse>,
    /// C# property names used and the accessors they may run
    /// (`--dead-code` only). Suppression-only; never becomes an edge.
    #[serde(default, skip_serializing_if = "PropertyUses::is_empty")]
    pub property_uses: PropertyUses,
    /// Callables named where no edge can be drawn (macro arguments,
    /// attribute strings). Suppression-only; never becomes an edge.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub name_mentions: Vec<NameMention>,
    /// Uses of things outside the tree the call graph does not carry
    /// (`--externals` only): foreign declarations, process spawns,
    /// library loads, syscalls, import forms `imports` omits. Never read
    /// by a resolver, so recording one cannot change an in-tree edge.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub external_uses: Vec<crate::externals::ExternalUse>,
    /// Bindings of names to values and declared types (`--externals`
    /// only, `cgg_lang::receiver_bindings`): what the externals pass
    /// follows from a receiver back to the library call or type it holds.
    /// Never read by a resolver.
    #[serde(skip)]
    pub receiver_bindings: Vec<crate::externals::ReceiverBinding>,
    /// Receivers type propagation rewrote, as (site_byte, call name,
    /// receiver as written), in rewrite order. Read by the externals
    /// pass, which needs the receiver as the source wrote it (`self._c`,
    /// `app.router`) and whether the one it sees is a propagated type, and
    /// by Kotlin's extension lookup for the latter.
    #[serde(skip)]
    pub written_receivers: Vec<(u32, String, String)>,
    /// Dart: the receiver of a call as a chain of names, as (site_byte,
    /// length of the receiver hint, `cgg_lang::receiver::dart_chain`), where
    /// it is more than one name. The length tells the calls of `a.b().b()`
    /// apart, which start at one byte. Read, and emptied, where the resolver
    /// settles types.
    #[serde(skip)]
    pub receiver_chains: Vec<(u32, u32, String)>,
    /// Dart: the members of an `extension … on T`, as (start_byte of the
    /// definition, the name of `T`, `*` for a type parameter).
    #[serde(skip)]
    pub extension_targets: Vec<(u32, String)>,
    /// Dart: the variables a check (`x is Foo`) may give another type than
    /// they are declared with, over the code the check guards. Read, and
    /// emptied, where the resolver settles types.
    #[serde(skip)]
    pub promotions: Vec<ScopedType>,
    /// Dart: the classes that declare no unnamed constructor, so that
    /// `Foo()` enters no code of theirs.
    #[serde(skip)]
    pub silent_constructors: Vec<String>,
    /// Statements that control flow cannot reach.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub unreachable: Vec<UnreachableRegion>,
    /// Class-level field declarations: `name = Type(...)`.
    ///
    /// Framework-agnostic: the Python plugin records every class-level
    /// assignment whose RHS is a call, without interpreting what the
    /// type means.  Framework rules consume these — e.g. Kivy's rule
    /// uses them to recognise `on_<field>` methods as property observers.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub class_fields: Vec<ClassFieldDecl>,
    pub classes: Vec<ClassDecl>,
    /// C++: the file's `using` declarations and directives ([`CppUsing`]).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub cpp_using: Vec<CppUsing>,
    /// C and C++: the macros that open a namespace, only close braces, are
    /// another name for something, or stand for nothing.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub cpp_scope_macros: Vec<CppScopeMacro>,
    /// C++: the macros written alone on a line, which may open or close a
    /// namespace.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub cpp_macro_lines: Vec<CppMacroLine>,
    /// C++: the variables whose type only the tree's declarations settle
    /// ([`CppTyped`]).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub cpp_typed: Vec<CppTyped>,
    /// Objective-C: the `@property` names the file declares. A
    /// `@selector` naming one names an accessor nothing writes out.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub objc_properties: Vec<String>,
    /// C family: the object-like macros that stand for words or nothing,
    /// and whether `static` is one (`#define STATIC static`). In-memory
    /// only.
    #[serde(skip)]
    pub specifier_macros: Vec<(String, bool)>,
    /// C++: the type parameters of the file's templates (`T`).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub cpp_type_params: Vec<String>,
    /// C++: those parameters with the span of the template each belongs
    /// to. After `cpp_types::settle`, only the ones a class or an
    /// alias of the tree shares its name with.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub cpp_type_param_spans: Vec<(String, u32, u32)>,
    /// C++: the file's own functions it stores by name, in an initializer
    /// (`{ .close = shut }`) or an assignment (`ops->close = shut`).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub cpp_stored_functions: Vec<String>,
    /// C++: the calls written from the global scope (`::f()`, `::A::f()`),
    /// by site byte and called name.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub cpp_rooted: Vec<(u32, String)>,
    /// C++: the objects its declarations construct ([`Construction`]).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub constructions: Vec<Construction>,
    /// C++: the data members that are objects of a named class, by the path
    /// of the class declaring them and their name, with what their own
    /// initializer constructs (`M m{3};`), else a construction without
    /// arguments.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub cpp_member_objects: Vec<(String, String, Construction)>,
    /// C++: what each constructor's initializer list names (`: m(3)`), by
    /// the start of the constructor. The construction has no type.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub cpp_member_inits: Vec<(u32, String, Construction)>,
    /// C-family declarations this file made that were merged into a body
    /// in another file ([`UnifiedDecl`]). The prototype is gone from
    /// `definitions`, but a file that `#include`s this one still sees the
    /// name — the include closure reads this list too — and the body the
    /// declaration was merged into.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub unified_decls: Vec<UnifiedDecl>,
    /// C++ type aliases, `using Rect = TRect<float>;` and `typedef Foo Bar;`,
    /// as (alias, aliased type as written). A receiver typed `Rect` is a
    /// `TRect`; without the alias its methods are looked up on a class
    /// that does not exist.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub type_aliases: Vec<MacroAlias>,
    /// C++ receivers the type propagator rewrote, as (site_byte, call
    /// name, receiver as written). When the typed lookup then finds
    /// nothing — the class is a template, an alias chain it cannot
    /// follow, a COM interface, or declared in a header parsed as C —
    /// the resolver retries with the receiver as written, so typing can
    /// only add precision, never drop a call 0.8.5 resolved.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub untyped_receivers: Vec<(u32, String, String)>,

    /// Data member names the file's structs and classes declare, recorded
    /// with value-position sites (C, C++). A bare value-position name one
    /// of them carries is read as that field, not a function
    /// (`cgg_resolve::value_refs::prune`).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub data_members: Vec<String>,

    /// Type names the file declares, recorded with value-position sites
    /// (C, C++, Objective-C): `typedef` names and struct, union, enum and
    /// class tags. A bare value-position name one of them carries, in the
    /// file or its `#include` closure, is a type (`va_arg(ap, DWORD)`), not
    /// a function (`cgg_resolve::value_refs::prune`, WS27).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub type_names: Vec<String>,
    /// Locals whose recorded type (`LocalType`) was read off a call
    /// through a module (`x = mod.Cls(…)`, recorded as the bare `Cls`): the
    /// module the type came from is lost, so a receiver typed through one
    /// of these names is a guess (`RefRecord::weak_receiver_type`).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub module_typed_locals: Vec<String>,
    /// Typed parameters (`pipeline: ImagePipeline`), recorded
    /// per enclosing definition so the property-edge pass can type a
    /// receiver that is a parameter of the method it is read in.
    /// Deliberately not in [`Self::local_types`]: the type propagator
    /// reads that table for every call in the file, and feeding it
    /// parameter types would rewrite receiver_hints of calls the run
    /// never asked to retype. Consumed only by
    /// `cgg_resolve::property_edges` (`--property-edges`).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub param_types: Vec<LocalType>,
    /// Functions and methods whose signature declares a named return
    /// type (`-> SparseTensor`), as (qualified name, type stem). The
    /// property-edge pass reads it to type a variable assigned from a
    /// call (`voxel = pipeline.decode_tex_slat(…)`) through the edge
    /// that call minted.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub function_returns: Vec<FunctionReturn>,
    /// Assignments whose right-hand side is a call
    /// (`voxel = pipeline.decode_tex_slat(texture_slat)`), as
    /// (variable, call site line). The property-edge pass joins the site
    /// against minted call edges to learn which callee produced the
    /// value, then reads [`Self::function_returns`] for its type.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub call_assignments: Vec<CallAssign>,
    /// Package / namespace / module names under which this file's code
    /// is importable by the rest of the tree, as the language's own
    /// declarations or manifests state them: the Java or Kotlin
    /// `package`, every C# `namespace` the file declares (nested blocks
    /// joined), the `module` path of the Go file's enclosing `go.mod`
    /// (and of every module a local `replace` points into the tree), the
    /// `name` of the JS/TS file's enclosing `package.json`, the dotted
    /// module name of a Python file (`pkg.sub.mod`; a package's
    /// `__init__.py` is `pkg.sub`).
    ///
    /// The resolver unions them across the run to tell an import of a
    /// workspace package from one of an external dependency — a call
    /// through the latter is never name-matched onto a workspace
    /// callable — and maps a Python import onto the file it names.
    /// Empty for C++ (judged from file paths and qualified names).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub packages: Vec<String>,
    /// Names bound to a *value* — a parameter, a local variable, a
    /// closure's parameter — over the byte span where the binding is in
    /// scope (from the declaration to the end of its block or function).
    /// A bare call through such a name (`cb()`, `debug("x")` after
    /// `const debug = makeDebug()`) calls whatever value the name holds,
    /// never a same-named function elsewhere in the tree; a receiver
    /// headed by one (`c.json()` with a parameter `c`) is not an import
    /// of that name. Recorded only inside callables; a function the code
    /// declares by name is a definition, not one of these.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub locals: Vec<LocalBinding>,
    /// JavaScript/TypeScript: the test-harness globals
    /// ([`crate::stdlib::JS_HARNESS_GLOBALS`]: `cy`, `vi`, …) this file
    /// writes as a receiver (`cy.`) without declaring the name at module
    /// level. Recorded only when the file's locals were read (it is not
    /// minified), so a local or parameter of the name is known too: a
    /// receiver headed by one of these that nothing binds at the call is
    /// the library's object. Empty in facts built elsewhere, which keeps
    /// every receiver's ordinary reading.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub harness_globals: Vec<String>,
    /// Named container types and the span of their body (Zig `const
    /// Surface = struct { … }`, recorded by path: `Outer.Inner`). A
    /// language whose qualified names carry no owner places a method in
    /// its type by span instead. A name bound to `@This()` is recorded
    /// with the span of the container it names (the whole file at file
    /// level).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub type_spans: Vec<TypeSpan>,
    /// TypeScript: the file's own scope and its `namespace` blocks, each
    /// with the names it declares ([`TsScope`]).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub ts_scopes: Vec<TsScope>,
    /// TypeScript: the namespace member a call names, by the call's index
    /// in [`Self::references`]: `A.B.f()`, a bare `f()` inside `namespace
    /// A.B`, `new A.B.C()`, `A.B.C.m()`. Settled over the whole tree
    /// before linking (`cgg_resolve::ts_namespaces`, and `go_fields` for a
    /// Go call on a field's value, `s.db.Get()`), once the references
    /// no longer change places; a call absent here is no namespace's.
    /// R: the package function a call names (`r_packages`). Julia: the
    /// function `M.f()` names (`julia_modules`). OCaml: what a bare or
    /// qualified name leads to (`ocaml_modules`). Ruby: the method of the
    /// class a receiver is built with (`ruby_types`). Lua: the function a
    /// local, a field or a method name holds (`lua_tables`). Solidity and
    /// Apex: the function the declared types select (`solidity_types`,
    /// `apex_types`), and so Java for a receiver that is no `this`
    /// (`java_types`). An Aura bundle's script: the function of its helper
    /// (`aura_helpers`).
    /// In-memory only.
    #[serde(skip)]
    pub ns_calls: HashMap<usize, NsCall>,
    /// C#, Dart, Swift, Groovy, Scala, C++: the types the file declares or extends,
    /// with the values each declares, read once before linking
    /// (`cgg_resolve::member_values`). In-memory only.
    #[serde(skip)]
    pub member_scopes: Vec<MemberScope>,
    /// The start bytes of the definitions bound at the file's own level,
    /// not inside a function or a call's argument, where the plugin tells
    /// them apart (R).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub module_level_defs: Vec<u32>,
    /// Julia: the modules, `include`s and `export`s of the file. `None`
    /// when it has none.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub julia_scopes: Option<Box<JuliaScopes>>,
    /// Solidity: the declarations, types and calls of the file
    /// (`cgg_resolve::solidity_types`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub solidity: Option<Box<crate::solidity::SolidityFacts>>,
    /// Apex: the declarations, types and calls of the file
    /// (`cgg_resolve::apex_types`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub apex: Option<Box<crate::apex::ApexFacts>>,
    /// Java: the declarations, types and calls of the file
    /// (`cgg_resolve::java_types`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub java: Option<Box<crate::java::JavaFacts>>,
    /// An Aura bundle's helper: the calls it makes on itself, by the byte
    /// each starts at and the function called (`cgg_resolve::aura_helpers`).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub aura_self_calls: Vec<(u32, String)>,
    /// OCaml: the values, modules, `open`s and `include`s of the file, in
    /// source order (`cgg_resolve::ocaml_modules`).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub ocaml_bindings: Vec<OcamlBinding>,
    /// OCaml: the functor and function parameters that are modules, and the
    /// modules handed to such.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub ocaml_slots: Vec<OcamlSlot>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub ocaml_fills: Vec<OcamlFill>,
    /// OCaml: the values read by name, on a `--dead-code` run only.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub ocaml_reads: Vec<OcamlRead>,
    /// The start bytes of the definitions whose body runs when the file is
    /// loaded, whether or not anything reads them (OCaml `let routes =
    /// make ()` in a module). Recorded on a `--dead-code` run only.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub run_at_load: Vec<u32>,
    /// The bodies of types without a name ([`AnonymousBody`]). Kotlin,
    /// Scala, Groovy, PHP, JavaScript and TypeScript; a Java member's
    /// `base_types` say it.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub anonymous_bodies: Vec<AnonymousBody>,
    /// OCaml: what an `.mli` file declares.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ocaml_interface: Option<OcamlInterface>,
    /// OCaml: how `dune` builds the file.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ocaml_unit: Option<OcamlUnit>,
    /// Ruby: the classes and modules of the file, what they mix in, and the
    /// values its names hold (`cgg_resolve::ruby_types`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ruby: Option<Box<RubyFacts>>,
    /// Lua: what the file's names and tables hold
    /// (`cgg_resolve::lua_tables`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub lua: Option<Box<crate::LuaFacts>>,
    /// Starlark: what the file's names hold (`cgg_resolve::starlark_names`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub starlark: Option<Box<crate::starlark::StarlarkFacts>>,
    /// Protobuf, GraphQL, Smithy, OpenAPI, AsyncAPI: the exact names
    /// (`cgg_resolve::idl_names`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub idl: Option<Box<crate::idl::IdlFacts>>,
    /// QL: the file's modules, imports and declarations
    /// (`cgg_resolve::ql_modules`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ql: Option<Box<crate::ql::QlFacts>>,
    /// Nix: what the file's names and attribute sets hold
    /// (`cgg_resolve::nix_sets`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub nix: Option<Box<crate::NixFacts>>,
    /// Fortran: the scopes, names and types of the file
    /// (`cgg_resolve::fortran_names`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fortran: Option<Box<crate::FortranFacts>>,
    /// R: the package the file belongs to, read by the driver.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub r_package: Option<RPackage>,
    /// R: the classes, objects, dispatches and aliases of the file
    /// (`cgg_resolve::r_packages`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub r: Option<Box<crate::RFacts>>,
    /// Go: the calls whose receiver's declared type is a dependency's
    /// (`s.hc.Do()`, `hc *http.Client`), by index in
    /// [`Self::references`], with the import path. No callable of the tree
    /// is the callee. Filled by type propagation. Java: the same, with the
    /// type's path (`java_types`). In-memory only.
    #[serde(skip)]
    pub dep_receivers: HashMap<usize, String>,
    /// Go: the functions written into struct fields, for framework rules
    /// that name the field ([`crate::frameworks::FrameworkRule::fields`]).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub field_values: Vec<FieldValue>,
    /// JavaScript/TypeScript: what hides a namespace's name: parameters,
    /// locals, nested functions, classes and enums, by the language's own
    /// scopes (a `var` its whole function, a `let` its whole block).
    /// [`Self::locals`] does not serve: it leaves some of these out.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub ts_hiding: Vec<TsHiding>,
    /// JavaScript/TypeScript: the fields with no written type that a class
    /// builds in its methods (`constructor() { this.a = new A() }`), per
    /// method. What `A` is, the resolver looks up; a call through one it
    /// cannot place keeps its reading by name.
    pub built_fields: Vec<BuiltField>,
    /// JavaScript/TypeScript: the object literals bound at module level,
    /// whose functions are called through the binding (`api.load()`). Not
    /// recorded for a minified file.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub js_objects: Vec<JsObject>,
    /// JavaScript/TypeScript: the names bound to a member of an object
    /// literal, a namespace or an import of the file. Not recorded for a
    /// minified file, nor for a name the file assigns again.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub js_reads: Vec<JsRead>,
    /// JavaScript/TypeScript: every write to a name the file assigns, and to
    /// a member of what it imports. Not recorded for a minified file.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub js_writes: Vec<JsWrite>,
    /// JavaScript/TypeScript: the calls, by site byte, of a name or member
    /// that holds more than one value; `true` where the one write to the
    /// member may be its definition, which a target in this file then is.
    /// In-memory only.
    #[serde(skip)]
    pub js_rewritten: HashMap<u32, bool>,
    /// JavaScript/TypeScript: Vuex stores and the actions and mutations
    /// called by name.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub vuex: Option<Box<VuexFacts>>,
    /// JavaScript/TypeScript: the members of the file's object literals and
    /// namespaces written as values (`const f = api.save`). Only those that
    /// name a function become [`Self::references`].
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub js_value_reads: Vec<RefRecord>,
    /// JavaScript/TypeScript: the calls through a [`Self::js_reads`] name
    /// or a `require('…')` that another module answers, by index in
    /// [`Self::references`], as the receiver and name they stand for.
    /// In-memory only.
    #[serde(skip)]
    pub js_through: HashMap<usize, (String, String)>,
    /// The calls whose head or bare name [`Self::ts_hiding`] hides, by
    /// index in [`Self::references`]: none names a member of a namespace. Only filled when the tree has a
    /// namespace. In-memory only.
    #[serde(skip)]
    pub ns_hidden: HashMap<usize, NsHidden>,
    /// The start bytes of the functions, constructors and static methods
    /// the file's namespaces hold. In-memory only.
    #[serde(skip)]
    pub ns_members: std::collections::HashSet<u32>,
    /// The table a module file returns, as `(key, local)` for each field
    /// naming a file-level function (Lua `return { check = check_phase }`):
    /// a caller's `m.check()` through a `require` of the file runs
    /// `check_phase`. An empty key is the module itself, a function the
    /// file returns by name (`return f`).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub module_returns: Vec<(String, String)>,
    /// PHP: the fully qualified name of each trait the file declares. A
    /// trait's method comes before an inherited one.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub php_traits: Vec<String>,
    /// PHP: each class whose body mixes traits in (`use T;`), by its fully
    /// qualified name, with the traits as written. They are among the
    /// class's bases too, where an interface looks the same.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub php_mixes: Vec<(String, Vec<String>)>,
    /// PHP: each call of a value (`$x()`, `($this->f)()`), by site, with
    /// the callee as written. The call is recorded as `__invoke` on the
    /// value until receivers are typed, and as written again where that
    /// finds no class of the tree with an `__invoke`.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub php_value_calls: Vec<(u32, String)>,
    /// PHP: each class (fully qualified) with the classes its header and
    /// its members' attributes name through a `use` or absolutely: bases,
    /// traits, `#[AsTool]`. Filled only under `--dead-code`, where one a
    /// library declares means the library may construct the class.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub php_contracts: Vec<(String, Vec<String>)>,
    /// PHP: `$this-><name>` of each property assigned a construction, with
    /// the class as written (`$this->own = new Tmpl()`). Read only to keep
    /// a library's object from being called by name.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub php_built_fields: Vec<(String, String)>,
    /// Zig: what each function returning a `type` returns, by the
    /// function's `DefRecord::start_byte`: its own qualified name for the
    /// container written there, `m.Other()` for another type function's
    /// result, or the name of a type. Not recorded when it returns one of
    /// several.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub zig_type_results: Vec<(u32, String)>,
    /// Zig: the receivers of its calls, by `site_byte`. In-memory only.
    #[serde(skip)]
    pub zig_sites: Vec<ZigSite>,
    /// Zig: the fields and values its containers declare.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub zig_values: Vec<ZigValue>,
    /// Zig: the functions whose declared return type is a type parameter,
    /// as `(start byte, parameter)`: its position, and the number of
    /// parameters; `None` when a function around it takes the type.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub zig_param_returns: Vec<(u32, Option<(u32, u32)>)>,
    /// The behaviour an Erlang module declares (see [`ErlangFacts`]).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub erlang: Option<Box<ErlangFacts>>,
    /// A Haskell module's exports, imports and classes (see
    /// [`HaskellFacts`]).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub haskell: Option<Box<HaskellFacts>>,
    /// What only the VHDL linker reads (see [`VhdlFacts`]).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub vhdl: Option<Box<VhdlFacts>>,
    /// What the Lean linker reads (see [`crate::LeanFacts`]).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub lean: Option<Box<crate::LeanFacts>>,
    /// What the HCL linker reads (see [`HclFacts`]).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hcl: Option<Box<HclFacts>>,
    /// What only the Verilog linker reads (see [`crate::VerilogFacts`]).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub verilog: Option<Box<crate::VerilogFacts>>,
    /// The objects a file keeps in dicts it builds (see [`KeyedObject`]).
    /// Python only.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub keyed_objects: Vec<KeyedObject>,
    /// What only the JS/TS resolver passes read (see [`JsFacts`]).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub js: Option<Box<JsFacts>>,
    /// What only the Python resolver passes read (see [`PyFacts`]).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub py: Option<Box<PyFacts>>,
    /// Lua: the dotted paths under a host global
    /// ([`crate::stdlib::LUA_HOST_GLOBALS`]) this file writes, as written
    /// less a leading `_G.` (`kong.db` for `kong.db = DB.new()`,
    /// `ngx.req.get_headers` for `function ngx.req.get_headers() … end`).
    /// The tree supplies that part of the host's table, so a call written
    /// through it keeps its in-tree reading; a call through any other part
    /// of the table is the host's.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub host_global_writes: Vec<String>,
    /// The names an import list admits or hides (Haskell `import M (f,
    /// g)`, `import M hiding (h)`, Fortran `use m, only: f` and the names
    /// a rename `x => f` takes away, Perl `use M qw(f)`), one entry per
    /// such import, tied to its record by `site_byte`. An import with no
    /// list brings every name it exports and has no entry.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub import_lists: Vec<ImportList>,
    /// File-scope locals bound to a member of another file-scope name
    /// (Lua `local check_phase = phase_checker.check`): a bare call through
    /// one is the call `head.member(…)`.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub member_aliases: Vec<MemberAlias>,
    /// Untyped locals that hold another variable's value as it is (`var x
    /// = this.d;`, `val d = d ?: return`): each has that variable's type.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub value_copies: Vec<ValueCopy>,
    /// Go: the types and values the source writes.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub go: Option<Box<GoFacts>>,
    /// C#: what the file declares, and the values it calls methods on.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub csharp: Option<Box<crate::csharp::CsFacts>>,
    /// TypeScript: the types the file declares, and the values it calls
    /// methods on. In-memory only.
    #[serde(skip)]
    pub typescript: Option<Box<crate::typescript::TsFacts>>,
    /// Dart and Swift: the types the file declares, and the values it reads
    /// out of collections. In-memory only.
    #[serde(skip)]
    pub elements: Option<Box<crate::elements::ElFacts>>,
    /// Python: what the file declares, and the values it calls methods on.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub py_values: Option<Box<crate::py_types::PyValues>>,
    /// In-tree classes the file imports under another name, as (name,
    /// class path), sorted: Kotlin and Groovy `import a.b.Foo as Bar`. Set
    /// by the resolver, which knows what the tree declares.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub renamed_classes: Vec<(String, String)>,

    /// Named functions declared inside another function's body, by start
    /// byte, with the span their name is visible in: the block around them
    /// (Kotlin: from the declaration on). Kotlin and Rust, whose names for
    /// them carry the type around them, not the function; empty of any
    /// block that did not parse, where a type's members may look nested.
    #[serde(default, skip_serializing_if = "std::collections::BTreeMap::is_empty")]
    pub local_functions: std::collections::BTreeMap<u32, (u32, u32)>,

    /// Kotlin: calls written as syntax (`a + b`, `a[i]`, `useCase(x)`, `by
    /// d`, `a shows b`), under the name of the function they would call.
    /// Most are the language's own; `kotlin_operators` binds the rest.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub operator_uses: Vec<RefRecord>,

    /// Kotlin: the values the file declares and the lambdas it passes.
    /// In-memory only.
    #[serde(skip)]
    pub kotlin: Option<Box<crate::kotlin::KtFacts>>,
    /// Objective-C: members, methods and messages, from an `.m`/`.mm` file
    /// or a header. In-memory only.
    #[serde(skip)]
    pub objc: Option<Box<crate::objc::ObjcFacts>>,
    /// `--module-scope-calls`: the synthetic `<module>` caller of the
    /// file's top-level references. Kept out of
    /// [`FileFacts::definitions`] on purpose: every reader of that list
    /// (nesting, containment, a module path read off qualified names)
    /// would take it for a real definition spanning the file.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub module_scope: Option<DefRecord>,
    /// Containers whose own attribute exposes their members to a
    /// framework (`#[pymethods] impl`, `#[Object] impl`): the span of the
    /// container and its attributes as written. Read only by framework
    /// detection; never a source of call edges.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub attributed_containers: Vec<AttributedContainer>,
    /// Handlers this file's markup wires to an event: `Click="OnSave"` in
    /// the sibling `X.xaml` of `X.xaml.cs`, `@onclick="Save"` in `X.razor`,
    /// a Godot scene's `[connection … method="OnTimeout"]`. Each names a
    /// method this file defines. Read only by framework detection.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub markup_bindings: Vec<MarkupBinding>,
    /// Framework hand-offs with no call expression, read by
    /// `cgg_resolve::frameworks::spring`: view names a Spring `@Controller`
    /// returns or sets, and the exceptions controllers throw. Never a call
    /// site: no resolver reads it, so a string cannot become an edge or
    /// an unresolved call.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub view_refs: Vec<ViewRef>,
    /// Names whose type is written and whose scope is narrower than any
    /// callable: a closure's typed parameter (`(Foo x) => …`, `(x: Foo)
    /// => …`) or a typed pattern (`case x: Foo => …`), each with the span
    /// it is in scope over. A receiver inside that span named by one is an
    /// instance of its type, whatever an outer binding of the same name is.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub scoped_types: Vec<ScopedType>,
    /// Closures with untyped parameters passed as a positional argument
    /// of a bare call (`each((x) => x.run())`, `withTempDir { dir => … }`).
    /// When every definition of the callee in the tree declares that
    /// parameter as the same callback type, its parameter types become the
    /// closure's [`FileFacts::scoped_types`].
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub closure_args: Vec<ClosureArg>,
    /// Function-like macros this file defines (C/C++ `#define F(a, b) …`).
    /// Consumed and cleared by the C-family macro expansion pass before
    /// resolution (`cgg_lang::plugins::c_macro::expand`).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub fn_macros: Vec<FnMacro>,
    /// Call-shaped `NAME(…)` written where items go (file, namespace or
    /// class scope, C/C++): candidate invocations of a function-like macro
    /// that may define functions. Consumed and cleared with
    /// [`Self::fn_macros`].
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub macro_invocations: Vec<MacroInvocation>,
    /// Calls written as a registrar's handler argument
    /// (`app.get("/x", makeHandler(db))`): the function called there may
    /// be a handler factory, whose returned closure serves the route.
    /// Read only by the framework matcher (`cgg_resolve::frameworks`),
    /// which enters the called function when the call binds to exactly
    /// one in-tree callable whose body returns a function. No resolver
    /// reads it: the call itself is an ordinary reference.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub handler_factories: Vec<HandlerFactory>,
    /// The dependencies the file's package manifest declares, for a
    /// language whose calls cannot leave the package and its dependency
    /// closure (Rust: the crate's `Cargo.toml`). `None` when no manifest
    /// was read; the resolver then narrows nothing for the file.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub manifest_deps: Option<ManifestDeps>,
    /// The module the file's top-level items are declared in, where the
    /// plugin derives it from the file's place (Rust: `report::views` for
    /// `report/src/views/mod.rs`). Read for files whose definitions
    /// cannot say (a `mod.rs` that only declares and re-exports).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub module_path: Option<String>,
    /// Rust: the inline modules (`mod m { … }`) of the file, in source
    /// order, so an enclosing one comes before those inside it. Each is
    /// a scope of its own: it sees neither the `use`s nor the items of
    /// the module around it. C#: the `namespace N { … }` blocks, by full
    /// name (a nested one also sees what is around it); a file-scoped
    /// `namespace N;` is only in [`FileFacts::packages`].
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub inline_modules: Vec<InlineModule>,
    /// Rust: the [`LocalType`]s (`var_name`, `scope_byte`) that a pattern
    /// binds (`if let Some(c) = x`, `Kind::Chunked(state, _) =>`), filled
    /// as type propagation settles them. Such a type holds only where its
    /// pattern is in scope; the file-wide reading of a name, which a site
    /// with no `let` of its own falls back to, never takes it.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub rust_pattern_locals: Vec<(String, u32)>,
    /// Kotlin, Java, Groovy: the packages and types imported with `*` (not
    /// `import static`), which [`FileFacts::imports`] writes like an import
    /// of one name. In-memory only.
    #[serde(skip)]
    pub star_imports: Vec<String>,
    /// Rust: the calls (`site_byte`, method) through a variable declared
    /// with a builtin type (`n: i32`) or one with type arguments
    /// (`v: Vec<u8>`), and that type whole. In-memory only.
    #[serde(skip)]
    pub rust_declared_receivers: Vec<(u32, String, String)>,
    /// Rust: the method calls whose receiver is made of types written with
    /// another crate's path. In-memory only.
    #[serde(skip)]
    pub rust_outside_receivers: Vec<OutsideReceiver>,
    /// Rust: what the file's functions return and its structs hold.
    /// In-memory only.
    #[serde(skip)]
    pub rust_made: Vec<RustMade>,
    /// Rust: the structs, enums, unions and aliases the file declares.
    /// In-memory only.
    #[serde(skip)]
    pub rust_types: Vec<String>,
    /// The symbols the file uses by a literal name: looked up in a library
    /// loaded at run time, or called through cgo. In-memory only.
    #[serde(skip)]
    pub symbol_lookups: Vec<SymbolLookup>,
    /// The functions the file declares and another language defines: Rust
    /// `extern` blocks, .NET `[DllImport]` stubs. In-memory only.
    #[serde(skip)]
    pub foreign_decls: Vec<ForeignDecl>,
    /// C family: which functions `extern "C"` covers. `None` when the file
    /// never writes it. In-memory only.
    #[serde(skip)]
    pub c_linkage: Option<Box<CLinkage>>,

    /// The crates a Rust file names with `extern crate x;`: evidence of
    /// the framework, as a `use` is. No name of the file leads through it.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub rust_extern_crates: Vec<String>,
    /// Rust: the byte spans of the file's `trait` bodies, so a member is
    /// known to be declared by a trait whatever variant it was recorded
    /// as (an `async fn` default method is `AsyncFunction`).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub rust_trait_spans: Vec<(u32, u32)>,
    /// Directives that limit C macro-body call extraction. Cleared before
    /// resolution together with the function-like macro definitions.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub c_macro_directives: Vec<CMacroDirective>,
    /// Literal replacement calls, resolved in the invocation's scope. Kept
    /// separate so other passes do not treat them as ordinary source sites.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub c_macro_body_refs: Vec<RefRecord>,
    /// The function-like macros that the replacement lists of this file's
    /// macros invoke, and those a call reaches through several aliases.
    /// In-memory only.
    #[serde(skip)]
    pub c_macro_uses: Vec<CMacroUse>,
    /// C and C++: declarations with an `alias` attribute. Cleared before
    /// resolution, when each becomes a definition.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub symbol_aliases: Vec<SymbolAlias>,
    /// C and C++: for a call held in another call's arguments, its first
    /// byte and the enclosing identifier callees with the argument index
    /// (innermost first). Read and cleared by the macro-body pass: a
    /// macro invocation handed to a macro that drops that argument is
    /// never expanded.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub c_macro_arg_nesting: Vec<(u32, Vec<(String, u32)>)>,
}

/// A symbol looked up by a literal name in a library loaded at run time
/// (`lib.get(b"f")`), where the literal is written: the lookup itself, or
/// the call or macro invocation that hands the name to it. Or a cgo call
/// (`C.f()`), which the linker binds.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SymbolLookup {
    pub name: String,
    /// The library as the source names it; empty when it does not.
    pub library: String,
    pub site_line: u32,
    pub site_byte: u32,
    /// A call through what an earlier lookup returned.
    pub through: bool,
    /// A cgo call.
    pub linked: bool,
}

/// A function declared in one language and defined in another.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ForeignDecl {
    /// Where the declaring callable starts.
    pub start_byte: u32,
    pub symbol: String,
    /// The library as the source names it; empty when it does not.
    pub library: String,
    /// Found by name in a library loaded at run time (.NET), not by the
    /// linker.
    pub loaded: bool,
    /// Of Rust's own calling convention: only Rust defines it.
    pub rust_abi: bool,
}

/// The functions of a C-family file declared with C linkage.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct CLinkage {
    /// Definitions under an `extern "C"`, by start byte.
    pub defined: Vec<u32>,
    /// Names a prototype under one declares: a C++ definition of the name
    /// elsewhere has C linkage too.
    pub declared: Vec<String>,
    /// Object-like macros that stand for `extern "C"`.
    pub macros: Vec<String>,
}

/// A call written as a registrar's handler argument (see
/// [`FileFacts::handler_factories`]).
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct HandlerFactory {
    /// The registration as the framework matcher reads a handler value:
    /// `name` is the callee's last segment, `receiver_hint` is
    /// [`crate::VALUE_REF_HINT`], `site_byte` the call's first byte, and
    /// `context`, `route`, `slot` and `name_arg` those of the registrar
    /// call.
    pub record: RefRecord,
    /// One past the call's last byte. The call site the plugin recorded
    /// for it (`record.name` at a byte in `record.site_byte..end_byte`)
    /// is what the resolvers bound.
    pub end_byte: u32,
}

/// A package manifest's dependencies, by package name as the language
/// writes it in code (Rust: `-` read as `_`), and which of the package's
/// targets the file belongs to (see [`FileFacts::manifest_deps`]).
/// Dependencies outside the tree are listed too; only names some file of
/// the tree is the package of mean anything to the resolver.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ManifestDeps {
    /// `[dependencies]`, platform-specific ones included.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub normal: Vec<String>,
    /// `[dev-dependencies]`: tests, benches, examples and test-only code.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub dev: Vec<String>,
    /// `[build-dependencies]`: the build script.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub build: Vec<String>,
    /// `[patch.<registry>]` and `[replace]` entries of the crate's own
    /// manifest or its workspace root's: packages the workspace builds
    /// from the tree wherever a dependency outside the tree pulls them in.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub patched: Vec<String>,
    pub target: ManifestTarget,
}

/// The kind of target a file of a package is compiled into, which
/// decides the dependency tables its code can reach.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum ManifestTarget {
    /// The library or a binary: `normal`, plus `dev` in test-only code.
    #[default]
    Lib,
    /// A test, bench or example target: `normal` and `dev`.
    Dev,
    /// The build script: `build` (and `normal`, read conservatively).
    Build,
}

impl FileFacts {
    /// The index in [`Self::references`] of the call each handler factory
    /// was recorded as: a call (not a value, string or property read) of
    /// the factory's name inside its span, the outermost such. `None` for
    /// a factory whose call the plugin did not record.
    pub fn factory_call_site(&self, factory: &HandlerFactory) -> Option<usize> {
        let r = &factory.record;
        self.references
            .iter()
            .enumerate()
            .filter(|(_, c)| {
                c.name == r.name
                    && !c.value_ref
                    && !c.property_read
                    && c.receiver_hint != crate::VALUE_REF_HINT
                    && c.receiver_hint != crate::STRING_REF_HINT
                    && c.site_byte >= r.site_byte
                    && c.site_byte < factory.end_byte
            })
            .min_by_key(|(_, c)| c.site_byte)
            .map(|(i, _)| i)
    }

    /// [`Self::factory_call_site`] of every handler factory: the reference
    /// indices the resolvers report a top-level binding for. Empty, and
    /// free, in a file with no handler factory.
    pub fn factory_call_sites(&self) -> std::collections::HashSet<usize> {
        self.handler_factories
            .iter()
            .filter_map(|f| self.factory_call_site(f))
            .collect()
    }
}

/// A function-like preprocessor macro (see [`FileFacts::fn_macros`]).
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct FnMacro {
    pub name: String,
    /// Parameter names in order; a variadic `...` is `__VA_ARGS__`, a
    /// GNU named variadic `args...` is `args`.
    pub params: Vec<String>,
    pub variadic: bool,
    /// The replacement text. C retains expression bodies too; item-position
    /// expansion still requires a `{`.
    pub body: String,
    pub start_byte: u32,
    /// Under a configuration branch other than a conventional include guard.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub conditional: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum CMacroDirective {
    Object {
        name: String,
        byte: u32,
        /// The replacement list when it is one name (`#define f impl_f`).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        alias_of: Option<String>,
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        conditional: bool,
    },
    Undef {
        name: String,
        byte: u32,
        conditional: bool,
    },
    ConditionalInclude(u32),
}

/// `name` declared as another symbol of `target`'s code
/// (`__attribute__((alias("target")))`).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SymbolAlias {
    pub name: String,
    pub target: String,
    /// Another definition of `name` takes its place (`weak`).
    pub weak: bool,
    pub start_byte: u32,
    pub end_byte: u32,
    pub line: u32,
}

/// A macro invoked by another one's replacement list or through an alias
/// (see [`FileFacts::c_macro_uses`]), named by where it is defined.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CMacroUse {
    /// The first byte of the call, or of the `#define` that names it.
    pub site_byte: u32,
    /// The call's line; 0 for a `#define`, whose callable knows its own.
    pub site_line: u32,
    /// The defining file, by path: file ids are given after this is made.
    pub file: std::sync::Arc<std::path::Path>,
    /// First byte of the `#define`.
    pub def_byte: u32,
}

/// A call-shaped invocation at item position (see
/// [`FileFacts::macro_invocations`]).
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct MacroInvocation {
    pub name: String,
    /// The text between the invocation's parentheses.
    pub args: String,
    /// From the name's first byte to one past the closing parenthesis.
    pub start_byte: u32,
    pub end_byte: u32,
    pub line: u32,
    /// The enclosing namespace and class names, outermost first (C++).
    pub scope: Vec<String>,
    /// How many of the innermost `scope` entries are classes.
    pub classes: u32,
}

/// An untyped closure passed to a bare call (see
/// [`FileFacts::closure_args`]).
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ClosureArg {
    /// The called name.
    pub callee: String,
    /// Position among the call's positional arguments.
    pub arg_index: u32,
    /// The closure's parameter names, in order.
    pub params: Vec<String>,
    pub start_byte: u32,
    pub end_byte: u32,
}

/// A typed name and the byte span it is in scope over (see
/// [`FileFacts::scoped_types`]).
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ScopedType {
    pub name: String,
    /// The declared type, read through [`crate::declared_type`] and
    /// without type arguments.
    pub type_name: String,
    pub start_byte: u32,
    pub end_byte: u32,
}

/// One framework hand-off (see [`FileFacts::view_refs`]).
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ViewRef {
    /// `view` (a view name) or `throw` (an exception type).
    pub kind: String,
    /// The view name as written (`vets/vetList`) or the exception type's
    /// last segment (`RuntimeException`).
    pub name: String,
    pub site_line: u32,
    pub site_byte: u32,
    /// Kind-specific `key=value` lines (AngularJS registrations and
    /// routes: see `cgg_lang::angularjs`); empty for the others.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub detail: String,
}

/// One markup event binding (see [`FileFacts::markup_bindings`]).
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct MarkupBinding {
    /// `xaml`, `razor` or `tscn`.
    pub kind: String,
    /// The event or signal as written (`Click`, `@onclick`, `timeout`).
    pub event: String,
    /// The handler method's simple name.
    pub handler: String,
    /// 1-based line in the markup file.
    pub line: u32,
}

/// A container carrying attributes (see [`FileFacts::attributed_containers`]).
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct AttributedContainer {
    pub start_byte: u32,
    pub end_byte: u32,
    pub attributes: Vec<String>,
    /// The bare name of the type the container declares, when it is a
    /// class (a JVM class annotation, `rules::CLASS_ANNOTATION_MARKERS`);
    /// empty for a Rust `impl` block.
    #[serde(default)]
    pub owner: String,
}

/// A file-scope local bound to a member of another name (see
/// [`FileFacts::member_aliases`]).
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct MemberAlias {
    /// The local (`check_phase`).
    pub name: String,
    /// The name whose member it reads (`phase_checker`).
    pub head: String,
    /// The member (`check`).
    pub member: String,
    /// Where the declaration starts (the binding's `decl_byte`).
    pub decl_byte: u32,
}

/// A local declared with no type and given another variable's value (see
/// [`FileFacts::value_copies`]).
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ValueCopy {
    /// The local (`x`).
    pub name: String,
    /// What it copies, as a receiver is written: a member of the calling
    /// object (`this.d`, `self.d`, `$this->d`) or a bare name (`d`).
    pub source: String,
    /// Where the copied value is read: what a bare `source` names is
    /// decided here (in `val d = d` it is not the new `d`).
    pub value_byte: u32,
    /// Where the declaration starts (the binding's `decl_byte`).
    pub decl_byte: u32,
    /// The span the local is in scope over.
    pub start_byte: u32,
    pub end_byte: u32,
}

/// What a Go file writes of its types and values
/// (`cgg_lang::go_values`), read by `cgg_resolve::go_fields`.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct GoFacts {
    /// The locals and parameters with a value or a type that says what
    /// they hold.
    pub values: Vec<GoValue>,
    /// The receivers written as more than names and fields
    /// (`s.items[i]`, `s.c.Copy()`).
    pub receivers: Vec<GoReceiver>,
    /// The result types of each function, method and interface method,
    /// by where it starts, when one of them says anything.
    pub results: Vec<(u32, Vec<GoType>)>,
    /// `(type, field, its type)`, for the fields of a package-level struct
    /// whose type is written out: a slice, a map, a function, a struct.
    pub fields: Vec<(String, String, GoType)>,
    /// `type A X` where `X` is no struct, and the interfaces.
    pub underlying: Vec<(String, GoType)>,
    /// Package-level variables of a written-out type.
    pub vars: Vec<(String, GoType)>,
    /// Those made by a generic function given its type arguments.
    pub made: Vec<(String, GoExpr)>,
    /// The generic functions, by where they start; under `--dead-code`,
    /// every function and method.
    pub generics: Vec<(u32, GoGeneric)>,
    /// The values written where a type is given for them, for
    /// `--dead-code`: what a dependency holds, it may call.
    pub handed: Vec<GoHanded>,
    /// The types of the tree a dependency has a value of, read off
    /// [`Self::handed`] by type propagation.
    #[serde(skip)]
    pub held: Vec<GoHeld>,
    /// The constraints of a generic type's parameters, when one says what
    /// a value of it can do.
    pub constraints: Vec<(String, Vec<GoType>)>,
}

/// A type of the tree of which something outside it has a value.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct GoHeld {
    /// What has it: an interface (`zapcore.Encoder`, by its import path), or
    /// a function and the parameter's position.
    pub by: String,
    pub slot: u32,
    /// It takes any value, and calls only what the standard library's
    /// interfaces name (`fmt.Println`).
    pub any: bool,
    /// The type's package directory and name.
    pub dir: String,
    pub name: String,
    /// A struct with exported fields: more often data than behaviour.
    pub data: bool,
    /// It embeds a type outside the tree, whose methods are its too.
    pub open: bool,
}

/// A Go value and where it goes.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct GoHanded {
    pub to: GoSlot,
    pub value: GoExpr,
    pub site_byte: u32,
}

/// What a Go value is written into.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum GoSlot {
    /// The parameter of this position of the function called.
    Arg(GoExpr, u32),
    /// A variable, field or element.
    Place(GoExpr),
}

/// What a call of a generic Go function gives its type parameters.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct GoGeneric {
    /// How many type parameters it has: none, under `--dead-code`, for a
    /// function that is not generic.
    pub count: u32,
    /// Its parameters' types; a variadic one is its element's.
    pub params: Vec<GoType>,
    pub variadic: bool,
}

/// A Go type as written, pointers dropped.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum GoType {
    /// `T`, `pkg.T`.
    Named(String),
    /// `T[X]`, with what it is given: what its members give may be `X`.
    Inst(String, Vec<GoType>),
    /// The type parameter of this position of the generic type or function
    /// a declaration belongs to.
    Param(u32),
    /// In the body of a method: the type parameter of this position of its
    /// receiver's type.
    Own(String, u32),
    /// A slice or an array.
    List(Box<GoType>),
    Map(Box<(GoType, GoType)>),
    Chan(Box<GoType>),
    /// A function, by its results.
    Func(Vec<GoType>),
    Struct(Vec<(String, GoType)>),
    Interface,
    /// A predeclared type, or none that is read.
    #[default]
    Unknown,
}

/// A Go value: a name or a type, and what is taken from it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct GoExpr {
    pub head: GoHead,
    pub steps: Vec<GoStep>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum GoHead {
    Name(String),
    /// A value of this type (`&T{}`, `v.(T)`, `make([]T, n)`).
    Type(GoType),
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum GoStep {
    /// `.name`: a field, a method or a package's member.
    Field(String),
    /// The result of this index of a call.
    Call(u32),
    /// The arguments of the call that follows, of a function reached by its
    /// name alone, which may be generic; `xs...` is `xs[i]`.
    Infer(Vec<Option<GoExpr>>),
    /// `x[i]`.
    Index,
    /// `F[X]` with what is written there, or an element of `F`.
    Inst(Vec<GoType>),
    /// The first and the second variable of `range x`.
    RangeFirst,
    RangeSecond,
    /// `<-x`.
    Receive,
}

/// A Go local or parameter over a span, and what it holds.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct GoValue {
    pub name: String,
    pub source: GoExpr,
    /// Where the value is read: what the source's name means there counts.
    pub value_byte: u32,
    /// The binding's `decl_byte`.
    pub decl_byte: u32,
    pub start_byte: u32,
    pub end_byte: u32,
}

/// The receiver of the call or value reference at `site_byte` whose
/// written receiver has `len` bytes.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct GoReceiver {
    pub site_byte: u32,
    pub len: u32,
    pub value: GoExpr,
}

/// What the receiver of a Zig call is, read off the declarations in scope
/// there: a path of names and calls from a name the file declares, with
/// every pointer, optional, error union, slice and array dropped, which
/// leaves the type a method call is made on. `Pool!.free.next()` is what
/// `next` returns, called on the field `free` of an instance (`!`) of `Pool`;
/// `gpa.create(App)` keeps an argument that names a type (`a/B` for `a.B`);
/// `@This` is the container around the site and `@at:N` the one that starts
/// at byte `N`. Empty when the receiver starts at a local whose type is not
/// known.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ZigSite {
    /// The call's `RefRecord::site_byte` and name.
    pub site_byte: u32,
    pub name: String,
    /// Length of its receiver as written: the calls of a chain start at one
    /// byte.
    pub written: u32,
    pub recv: String,
}

/// A field or value a Zig container declares.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ZigValue {
    /// Where the container's body starts; `u32::MAX` for the file.
    pub container: u32,
    pub name: String,
    /// A field, which only an instance has, not a declaration in scope by
    /// its bare name.
    pub field: bool,
    /// Its type expression (see [`ZigSite`]); empty when it cannot be read.
    pub expr: String,
}

/// A container type's name and body span (see [`FileFacts::type_spans`]).
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct TypeSpan {
    pub name: String,
    pub start_byte: u32,
    pub end_byte: u32,
    /// What declares it, where the language distinguishes (Scala
    /// `class` / `trait` / `object`, `anon` for `new T { … }`). Zig: the
    /// function read off an unnamed struct (`f` of `struct { … }.f`).
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub kind: String,
    /// Its supertypes as written (`QueryTest`, `catalyst.SQLHelper`).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub bases: Vec<String>,
    /// The package it is declared in (Scala).
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub package: String,
    /// Value declarations of the container, name and value as written
    /// (Zig `pub const frame = Functions(@This()).frame;`): a member that
    /// is another name for a function.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub decls: Vec<(String, String)>,
    /// The types its self-type names (Scala `self: Other with Log =>`):
    /// their members are in scope by bare name in its body, though they
    /// are not its supertypes.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub self_types: Vec<String>,
}

/// A name bound to a value over `start_byte..end_byte` (see
/// [`FileFacts::locals`]).
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct LocalBinding {
    pub name: String,
    pub start_byte: u32,
    pub end_byte: u32,
    /// Where the binding's declaration starts (`const m = require('./m')`
    /// starts at `m`, its scope after the initializer): an import the
    /// declaration itself makes lies in `decl_byte..start_byte`.
    #[serde(default)]
    pub decl_byte: u32,
    /// The binding is a parameter — of a named function, or of a lambda
    /// or closure (`(x) =>`, `lambda x:`, `|x|`, `fun x ->`). Its value
    /// comes from the caller, so no definition outside its span is what
    /// a call through it runs, while a local bound by an assignment may
    /// hold a closure some other function of the file returned.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub param: bool,
}

/// A class-level `name = Type(...)` assignment.
///
/// Extracted generically by the Python plugin (and potentially others);
/// interpreted by framework rules.  Useful for Kivy (`StringProperty`),
/// Django (`models.CharField`), SQLAlchemy (`Column`), Pydantic
/// (`Field`), attrs (`attrib`) — any library that uses descriptors or
/// metaclass-driven class fields.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ClassFieldDecl {
    /// Qualified name of the owning class (`module.ClassName`).
    pub class_qn: String,
    /// Field name as written (`text`, `name`, `created_at`).
    pub field_name: String,
    /// Type / constructor name as written (`StringProperty`, `Column`).
    pub type_name: String,
    pub line: u32,
}

/// A C-family prototype `unify_declarations` merged into the body or
/// bodies of its exact signature in another file
/// ([`FileFacts::unified_decls`]). The header still declares the name,
/// and an includer's call through it reaches those bodies: the
/// declaration says which of several same-named bodies (overloads in
/// different files, another program's copy) the call means.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct UnifiedDecl {
    pub simple_name: String,
    pub qualified_name: String,
    /// The bodies the prototype was merged into, as `(file path, start
    /// byte)` (file ids are not assigned yet when declarations are
    /// unified): every body of its qualified name and parameter list
    /// (one, or a test stub beside a class member's real definition),
    /// the prototype's own file included.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub bodies: Vec<(PathBuf, u32)>,
    /// The declaring file also defines a function-like macro of the name,
    /// and every such macro sits in another branch of a preprocessor
    /// chain holding the prototype (`#ifdef X` prototype, `#else #define
    /// f(…)`): the macro and the bodies are alternatives of one call,
    /// whichever the configuration compiles
    /// ([`DefRecord::preproc_exclusive`]).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub macro_alternative: bool,
}

/// The body of a type without a name that says what it implements: Kotlin
/// `object : Job { … }` and an enum entry's body, Scala and Groovy
/// `new Job { … }`, PHP `new class implements Job { … }`, a JS/TS class
/// expression, a TypeScript object literal written as a `Job`. Its members'
/// qualified names are those of the code around it, whose bases these are
/// not.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct AnonymousBody {
    /// Its supertypes as written.
    pub bases: Vec<String>,
    /// The start bytes of its members' definitions, ascending.
    pub members: Vec<u32>,
}

/// A class declaration and the bases it names, recorded for every
/// class the plugin sees — including one with no methods at all.
///
/// Method records carry `base_types` too, but a bodiless class
/// (`class Middle(Base): pass`) has no method record, so an inheritance
/// chain seeded from methods alone ends at it and an override two
/// levels down never links to the base method it overrides.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ClassDecl {
    /// Qualified name of the class (`module.ClassName`).
    pub class_qn: String,
    /// Base types as written, in declaration order.
    pub base_types: Vec<String>,
    pub line: u32,
}

/// A C++ `using A::f;`, `using namespace A;` or `inline namespace A`, which
/// opens itself to the namespace around it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CppUsing {
    /// `A::f`, or the namespace a directive opens.
    pub path: String,
    pub directive: bool,
    /// The namespace or class it is written in; empty at file level.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub within: String,
    /// From the `using` to the end of its block, when it is in a body.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub block: Option<(u32, u32)>,
    /// An `inline namespace`: its names are those of the one around it.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub inline: bool,
}

/// `#define NAME namespace lib {` (see [`FileFacts::cpp_scope_macros`]).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CppScopeMacro {
    pub name: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub params: Vec<String>,
    pub body: String,
}

/// `NAME` or `NAME(arg)` alone on a line (see
/// [`FileFacts::cpp_macro_lines`]).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CppMacroLine {
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub arg: Option<String>,
    pub start: u32,
    /// The end of the name and its argument list.
    pub end: u32,
}

/// C++: a variable declared with a type named in lower case
/// (`details::tracer t;`, `std::unique_ptr<tracer> t;`), which may as well
/// name no class, or given a call's result (`auto t = A::make();`).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CppTyped {
    pub name: String,
    pub place: CppPlace,
    /// The type as written, or the called name and `()` (`A::make<T>()`).
    pub written: String,
    /// Declared a pointer: `->` reaches the type itself.
    pub pointer: bool,
}

/// Where a [`CppTyped`] variable is declared.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum CppPlace {
    /// A local, by the byte [`LocalType::scope_byte`] has.
    Local(u32),
    /// A member of the class of this path.
    Field(String),
    /// A lambda's parameter or init-capture, by the lambda's span.
    Lambda(u32, u32),
    /// A parameter of the definition starting here.
    Param(u32),
}

/// C++: an object made by its declaration (`T x;`, `T x(args);`,
/// `T x{args};`) or by a `new`. Kept apart from the calls: most types have
/// no constructor in the tree, and such a site is nothing to report.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Construction {
    /// The type as written, without qualifiers and template arguments
    /// (`ns::Box`).
    pub type_name: String,
    pub site_line: u32,
    pub site_byte: u32,
    /// How many arguments the declaration passes.
    pub arity: u32,
    /// Written with braces: an `initializer_list` constructor takes any
    /// number of arguments.
    pub braced: bool,
    /// Its one argument is a number, a string, a character, `true`, `false`
    /// or `nullptr`: no copy.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub literal: bool,
    /// The type its one argument is declared with, a parameter of the
    /// function around it: without qualifiers of the type and template
    /// arguments, `T*` for a pointer. Empty where it must be known for a
    /// certain answer and is not (a member's initializer, `return {x};`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub argument: Option<String>,
}

/// The names one TypeScript scope declares: the body of a `namespace` (or
/// `module A {}`) block, or the file itself.
///
/// `namespace A.B { … }` gives two scopes over one span, `A` (declaring
/// `B`) and `A.B`. Blocks of one path merge, across files too when they
/// are [`TsScope::global`]; each sees every name of its own block and the
/// exported names of the others.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct TsScope {
    /// The namespace's full path (`A.B`); empty for the file.
    pub path: String,
    pub start_byte: u32,
    pub end_byte: u32,
    /// Visible to every file: the file is a script (it has no top-level
    /// `import` or `export`), or the block sits in `declare global`.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub global: bool,
    /// `declare namespace`: what it declares is written elsewhere, often
    /// in JavaScript.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub ambient: bool,
    pub members: Vec<TsScopeMember>,
}

/// One name a [`TsScope`] declares (values only, not types).
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct TsScopeMember {
    pub name: String,
    pub exported: bool,
    pub kind: TsMemberKind,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum TsMemberKind {
    /// A variable, an enum: called only when a function is written there.
    #[default]
    Value,
    Function,
    Class,
    Namespace,
    /// `import P = A.B;`: another name for the path held.
    Alias(String),
}

/// A top-level import / use / include descriptor — not yet interpreted.
///
/// Task 4 emits the raw path; Task 6's resolvers parse it according to
/// language-specific rules.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ImportRecord {
    /// `"use"`, `"import"`, `"from-import"`, `"include"`, `"package"`.
    pub kind: String,
    pub path: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub alias: String,
    pub site_line: u32,
    pub site_byte: u32,
    /// The byte span `[start, end)` of the function body or block the
    /// import is written in, when the language scopes such an import to
    /// it (a Python `import` inside a `def`, a Rust `use` inside a block
    /// or an inline `mod`, whose nested modules do not inherit it
    /// ([`FileFacts::inline_modules`]),
    /// a Scala `import` in a block or class body, an Elixir `import`/
    /// `alias` inside a `def`). `None` for an import at module level,
    /// which is visible to the whole file. The resolver lets a scoped
    /// import bind only call sites inside its span
    /// ([`ImportRecord::visible_at`]).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub scope: Option<(u32, u32)>,
}

/// An inline module of a file ([`FileFacts::inline_modules`]).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct InlineModule {
    /// The byte span `[start, end)` of the module's body.
    pub start_byte: u32,
    pub end_byte: u32,
    /// The module's path below the file's own module (`tests`, `a::b`).
    pub path: String,
}

/// An import's name list: the names it admits (`import M (f, g)`) or,
/// with `hiding`, the names it leaves out of an otherwise whole import.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ImportList {
    /// The module, as the import record's `path`.
    pub path: String,
    /// The `site_byte` of the import record the list belongs to.
    pub site_byte: u32,
    pub hiding: bool,
    pub names: Vec<String>,
}

impl ImportList {
    /// Whether this list lets `name` through (`fold`: compared ignoring
    /// ASCII case, as Fortran names are).
    pub fn admits(&self, name: &str, fold: bool) -> bool {
        let listed = self.names.iter().any(|n| {
            if fold {
                n.eq_ignore_ascii_case(name)
            } else {
                n == name
            }
        });
        listed != self.hiding
    }
}

impl ImportRecord {
    /// Whether this import is in scope at byte `site` of its file: always
    /// for a module-level import, inside its span for a scoped one.
    pub fn visible_at(&self, site: u32) -> bool {
        self.scope
            .is_none_or(|(start, end)| start <= site && site < end)
    }

    /// Whether the file does not write this import: its project declares
    /// it for every file (a C# `global using` of another file, a
    /// `<Using>` item of the project file). It has no line.
    pub fn is_ambient(&self) -> bool {
        self.kind.starts_with("using") && self.site_line == 0
    }
}

/// A local variable with a known type (from explicit declaration).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct LocalType {
    pub var_name: String,
    pub type_name: String,
    /// Byte offset of the enclosing scope (function body start).
    pub scope_byte: u32,
    /// The module qualifier the type was written with (`pkg.samplers`
    /// for `x = pkg.samplers.Sampler(...)`), empty when the type
    /// spelling was bare (`x = Demo(...)`). Lets the resolver tell two
    /// same-named classes apart by where their declaration file sits.
    /// Python, and C# for an inherited field: its type's whole path
    /// ([`RefRecord::receiver_module`]).
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub type_module: String,
}

/// What the receiver of a Dart call made on a literal starts with, before the
/// literal's type: `dart:core.String` for `'key'.t()`. A class of the tree
/// may have the plain name.
pub const DART_CORE: &str = "dart:core.";

/// `DefRecord::attributes` entry of a Dart function marked
/// `@pragma('vm:entry-point')`: the VM or native code calls it by name.
pub const DART_ENTRY_POINT: &str = "vm:entry-point";
/// `DefRecord::attributes` entry of a VHDL process: the simulator runs it,
/// and no call can name it.
pub const VHDL_PROCESS_ATTR: &str = "process";
/// `DefRecord::attributes` entry of a VHDL architecture. It is elaborated
/// with its entity, so whether that is used is asked of the entity.
pub const VHDL_ARCHITECTURE_ATTR: &str = "architecture";
/// `DefRecord::attributes` entry of a Fortran main program.
pub const FORTRAN_PROGRAM_ATTR: &str = "program";
/// `DefRecord::attributes` entry of a VHDL entity or a Verilog module
/// without ports: nothing
/// can connect to it, so it is what a simulation starts from.
pub const HDL_TESTBENCH_ATTR: &str = "testbench";

/// What a Haskell module declares, lists and hides.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct HaskellFacts {
    /// Empty for a file with no `module … where`, which is `Main`.
    pub module: String,
    /// The export list; `None` when the module has none and exports what it
    /// declares.
    pub exports: Option<Vec<HaskellExport>>,
    pub classes: Vec<HaskellClass>,
    /// The imports with a list.
    pub imports: Vec<HaskellImport>,
}

/// One entry of a Haskell export list.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum HaskellExport {
    /// `f` or `M.f`; `module` is empty for the first.
    Name {
        module: String,
        name: String,
    },
    /// `module M`: what the import `M` (or its alias) brings, or the
    /// module's own declarations.
    Module(String),
    Type(HaskellTypeItem),
}

/// `T`, `T(..)` or `T(f, g)` in an import or export list; a type or a class.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct HaskellTypeItem {
    pub name: String,
    pub all: bool,
    pub members: Vec<String>,
}

/// A Haskell type class and the methods it declares.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct HaskellClass {
    pub name: String,
    pub methods: Vec<String>,
}

/// `import M (f, T(..))` or `import M hiding (f)`.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct HaskellImport {
    /// The `site_byte` of its import record.
    pub site_byte: u32,
    pub hiding: bool,
    pub names: Vec<String>,
    pub types: Vec<HaskellTypeItem>,
}

/// What an Erlang file declares about other modules.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ErlangFacts {
    pub module: String,
    /// The functions a module implementing this one must have (`-callback
    /// handle(term()) -> ok.`, or the list an older module's
    /// `behaviour_info(callbacks)` returns), as name and arity.
    pub callbacks: Vec<(String, u32)>,
    pub imports: Vec<ErlangImport>,
}

/// One `-import(m, [f/1, g/2]).`
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ErlangImport {
    /// The `site_byte` of its import record.
    pub site_byte: u32,
    pub functions: Vec<(String, u32)>,
    /// Every entry was read (none is a macro), so what `functions` does
    /// not hold is not imported.
    pub complete: bool,
}

/// What one HCL file names, for `cgg_resolve::hcl_refs`. A block goes by
/// its labels joined with `::`, type first (`variable::region`), and a
/// `locals` entry by `local::name`.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct HclFacts {
    pub refs: Vec<HclRef>,
    /// `(block, source)` of the `module` blocks, and of the `run` blocks
    /// of a test, that write a `source`.
    pub sources: Vec<(String, String)>,
    /// `(start byte, alias)` of the `provider` blocks that write an
    /// `alias`: several blocks share the name `provider::aws`.
    pub aliases: Vec<(u32, String)>,
}

/// One name an HCL expression reads.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct HclRef {
    pub line: u32,
    pub byte: u32,
    /// The blocks it may name, the first declared one being meant. A
    /// provider's alias follows its name (`provider::aws.west`).
    pub targets: Vec<String>,
    /// The block whose module declares the target (`module::vpc` for the
    /// `id` of `module.vpc.id`); empty for the file's own module.
    pub through: String,
}

/// `DefRecord::attributes` entry of a SystemVerilog interface: it is
/// elaborated with the design that names it as a port or a virtual
/// interface, so no instance need name it.
pub const HDL_INTERFACE_ATTR: &str = "interface";
/// `DefRecord::attributes` entry of a task or function `export "DPI-C"`
/// names: C code calls it.
pub const DPI_EXPORT_ATTR: &str = "dpi-export";
/// `DefRecord::attributes` entry of a class's `pre_randomize` and
/// `post_randomize`, which `randomize()` runs.
pub const RANDOMIZE_HOOK_ATTR: &str = "randomize-hook";

/// The declarations of one VHDL file, for `cgg_resolve::vhdl`. Names are in
/// lower case, as VHDL compares them. A *region* is the path of the entity
/// (`top`), architecture (`top.rtl`), package, subprogram, process or
/// protected type a declaration is made in.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct VhdlFacts {
    /// What the call sites are, by `RefRecord::site_byte`; a site not here
    /// is a call of a function.
    pub sites: Vec<(u32, VhdlSite)>,
    /// The arguments and receiver of the subprogram calls that have any, by
    /// site.
    pub calls: Vec<VhdlCall>,
    /// Names that may call a function without an argument list.
    pub bare: Vec<VhdlBare>,
    /// Every signal, constant, variable, file, port, generic, parameter,
    /// loop parameter and type.
    pub objects: Vec<VhdlObject>,
    pub types: Vec<VhdlType>,
    /// The definitions that are subprograms.
    pub subprograms: Vec<VhdlSubprogram>,
    /// Other names of subprograms.
    pub aliases: Vec<VhdlAlias>,
    /// `attribute foreign of f : function is "…"`: the subprogram or
    /// architecture, with its region, and the string.
    pub foreign: Vec<(String, String)>,
    /// Symbols the tree defines as operators (`+`).
    pub operators: Vec<String>,
    /// Byte ranges of the block and generate statements and loops, which
    /// name no region, and of the subprograms, whose overloads share one.
    /// An `inside` field is 1 + the index of the innermost one around a
    /// declaration, 0 for none.
    pub blocks: Vec<(u32, u32)>,
    /// Names of the packages declared here, with or without a body.
    pub packages: Vec<String>,
    /// Byte range and name of each package declaration and body, which are
    /// no definitions: the region of a constant's initial value.
    pub package_spans: Vec<(u32, u32, String)>,
    /// `(package, subprogram)` each package declaration makes visible, and
    /// `(package, "")` for a package declaration that parsed.
    pub exports: Vec<(String, String)>,
    /// `package p is new work.gp …`: `(p, gp)`.
    pub instances: Vec<(String, String)>,
    /// Use clauses.
    pub uses: Vec<VhdlUse>,
    /// Contexts referred to (`context lib.ctx;`): `package` is the context.
    pub contexts: Vec<VhdlUse>,
    /// `configuration c of e`: `(c, e)`.
    pub configurations: Vec<(String, String)>,
    /// `for u : comp use entity work.e`: `(comp, e)`.
    pub bindings: Vec<(String, String)>,
}

/// A subprogram call's receiver and arguments.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct VhdlCall {
    pub byte: u32,
    /// `q(2)` of `q(2).push(x)`; empty when the receiver is a plain path.
    pub receiver: Vec<VhdlPart>,
    pub args: Vec<VhdlArg>,
}

/// A name that may call a function without an argument list.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct VhdlBare {
    pub byte: u32,
    pub line: u32,
    pub name: Vec<VhdlPart>,
    /// For a resolution function (`subtype r is f t`), the type `t` and how
    /// many array levels below it `f` resolves.
    pub resolves: Option<(String, u32)>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct VhdlArg {
    /// The formal of `formal => value`.
    pub formal: Option<String>,
    pub value: VhdlExpr,
}

/// What an expression's type is read from.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum VhdlExpr {
    #[default]
    Unknown,
    /// An integer literal.
    Integer,
    /// A real literal.
    Real,
    /// `10 ns`.
    Time,
    /// A string or bit-string literal.
    Text(VhdlText),
    /// A concatenation with a literal only a string can hold.
    Message,
    Char(char),
    Name(Vec<VhdlPart>),
    /// `(1, 2, others => 0)`; `formal` is the choice, empty when it is no
    /// single name.
    Aggregate(Vec<VhdlArg>),
    Unary(String, Box<VhdlExpr>),
    Binary(String, Box<(VhdlExpr, VhdlExpr)>),
}

/// The characters of a string literal, least restrictive first.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub enum VhdlText {
    /// `0` and `1` only, or none.
    Bits,
    /// Those of `std_ulogic`.
    Logic,
    Any,
}

/// One step of a name.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum VhdlPart {
    /// An identifier, or `all`.
    Id(String),
    /// `(a, b)`: arguments, indices or a converted value.
    Args(Vec<VhdlArg>),
    /// `(7 downto 0)`.
    Slice,
    /// `'length`.
    Attribute(String),
    /// `'(…)`: what precedes it is the type.
    Qualified,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct VhdlObject {
    pub region: String,
    pub name: String,
    /// The path of its type; empty for a type itself and when unknown.
    pub ty: String,
    /// What gives the type when none is written: the first bound a loop
    /// parameter ranges from, the name an alias is of.
    pub source: Option<Box<VhdlExpr>>,
    pub inside: u32,
    /// Declared in a package body, so not seen outside the package.
    pub private: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct VhdlType {
    pub region: String,
    pub name: String,
    pub def: VhdlTypeDef,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum VhdlTypeDef {
    Subtype(String),
    /// Element type and the types of the indices (empty when unknown).
    Array(String, Vec<String>),
    /// Fields and their types.
    Record(Vec<(String, String)>),
    /// Literals; a character one keeps its quotes and case.
    Enum(Vec<String>),
    Integer,
    Real,
    /// `range lo to hi`, of integers or reals.
    Numeric,
    Physical,
    Access(String),
    File,
    Protected,
    /// A generic type or an incomplete one: any type.
    Open,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct VhdlSubprogram {
    /// `DefRecord::start_byte`.
    pub byte: u32,
    pub params: Vec<VhdlParam>,
    /// The path of the type a function returns.
    pub returns: Option<String>,
    pub inside: u32,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct VhdlParam {
    pub name: String,
    pub default: bool,
    /// The path of its type; empty when unknown.
    pub ty: String,
}

/// `alias g is f [integer return bit];`, `function g is new f …;`.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct VhdlAlias {
    pub region: String,
    pub name: String,
    pub target: String,
    /// The parameter types of the signature and the return type.
    pub signature: Option<(Vec<String>, Option<String>)>,
    pub inside: u32,
}

/// `use lib.pkg.all;` or `use lib.pkg.name;`.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct VhdlUse {
    /// The context declaration holding the clause, if one does.
    pub context: String,
    /// The region the clause is in force in: the design unit it stands
    /// before, or the region it is written in.
    pub scope: String,
    pub library: String,
    pub package: String,
    /// `None` for `.all`.
    pub name: Option<String>,
}

/// What a VHDL call site names.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum VhdlSite {
    /// `u : entity work.x port map (…)`.
    Entity,
    /// `u : x port map (…)`, `u : component x …`.
    Component,
    /// `u : configuration work.c …`.
    Configuration,
    /// `p(…);`.
    Procedure,
    /// `f(…)` under a name the standard packages declare (`to_string`),
    /// which the tree may overload.
    Predefined,
    /// `p(…);` under one (`write`).
    PredefinedProcedure,
    /// `u : x;`, a procedure without arguments or a component without
    /// ports.
    ProcedureOrComponent,
}

/// JavaScript/TypeScript: which names the file takes from the global scope,
/// and which it puts there.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct JsFacts {
    /// Bare names the file calls and binds nowhere: no import, declaration,
    /// parameter or `/* global f */` comment. Empty in a file that may bind
    /// names cgg does not see (`with`, a syntax error).
    pub unbound: Vec<String>,
    /// The sites of the bare calls of names it binds in other functions than
    /// those around the call, in order. Empty where [`Self::unbound`] is.
    pub unbound_sites: Vec<u32>,
    /// The classes it declares in a function, by first and last byte, in order
    /// and without those within another.
    pub inner_classes: Vec<(u32, u32)>,
    /// The file is no module: what it declares at top level is global.
    pub script: bool,
    /// Global names the file sets or declares: `window.f = …`, `f = …` to a
    /// name it does not declare, `declare global { … }`. `*` when it copies
    /// names it does not write out (`Object.assign(global, helpers)`).
    pub global_names: Vec<String>,
    /// The constructor parameters its classes keep in a field.
    pub stored_params: Vec<JsStoredParam>,
    /// The functions it may hand to constructors.
    pub handed: Vec<JsHanded>,
    /// Calls of a name the file gives more than one value: the site, its line and
    /// the values that are names.
    pub values: Vec<(u32, u32, Vec<String>)>,
}

impl JsFacts {
    /// Whether one of `spans`, in order and apart from each other, holds
    /// `at`.
    pub fn holds(spans: &[(u32, u32)], at: u32) -> bool {
        let next = spans.partition_point(|(from, _)| *from <= at);
        next > 0 && at < spans[next - 1].1
    }
}

/// `this.check = check` in a constructor taking `check`, or a TypeScript
/// parameter property.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct JsStoredParam {
    /// The constructor's [`DefRecord::start_byte`].
    pub method: u32,
    pub field: String,
    pub index: u32,
    /// The key it is read from, for `constructor({ check })`.
    pub key: String,
}

/// One argument of `new Runner(doCheck, { done: this.onDone })`, or of
/// `super(…)`, that may name a function.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct JsHanded {
    /// The class as written; `super` for a base's constructor.
    pub class: String,
    pub index: u32,
    /// The key it is written under, in an object literal.
    pub key: String,
    /// `doCheck`, `this.onDone`.
    pub value: String,
    pub value_byte: u32,
    /// The method the call is written in, for `this` and `super`.
    pub method: Option<u32>,
}

/// Python: how the file reads the dicts it or another file builds, the
/// functions it hands to constructors, and which names it binds.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct PyFacts {
    /// Names some function declares `global`.
    pub globals: Vec<String>,
    /// Bare names the file calls and binds nowhere: no import, definition,
    /// assignment, parameter or other target. Empty in a file that may
    /// bind names cgg does not see (`from x import *`, `globals()`).
    pub unbound_calls: Vec<String>,
    /// Calls of what a dict holds (`HOOKS[name](x)`, `HOOKS.get(name)(x)`,
    /// `{"load": f}["load"]()`): the site's byte and line, and the entry
    /// written as a subscript.
    pub entry_calls: Vec<(u32, u32, String)>,
    /// Names bound to an entry of a dict.
    pub entry_names: Vec<EntryName>,
    /// Fields a method stores one of its parameters in.
    pub param_fields: Vec<ParamField>,
    /// Functions named in the arguments of a constructor or a method.
    pub handed: Vec<HandedFunction>,
    /// Which functions a call through a dict entry or a stored parameter
    /// reaches. Filled by the resolver.
    #[serde(skip)]
    pub targets: Vec<HeldTarget>,
}

/// A name bound to an entry of a dict (`agent = AGENTS[name]`, `for a in
/// AGENTS.values()`, `for k, a in AGENTS.items()`).
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct EntryName {
    pub name: String,
    /// The entry as a subscript; any key is `_`.
    pub entry: String,
    /// Where the name's scope starts: the `start_byte` of its
    /// [`LocalBinding`] when it has one.
    pub start_byte: u32,
    /// Where the loop or comprehension ends, which bounds the name where
    /// no binding is recorded (module level).
    pub end_byte: u32,
}

/// `self.check = check` in a method taking `check`.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ParamField {
    pub class_qn: String,
    /// The method: `__init__`, or one called later.
    pub method: String,
    pub field: String,
    pub param: String,
    /// Its place among the parameters, `self` not counted; `None` when it
    /// is passed by name only.
    pub index: Option<u32>,
    /// The name its default writes, or nothing.
    pub default: String,
}

/// One argument of a call that may name a function:
/// `Runner(do_check, other=self.on_other)`, `runner.on(do_check)`.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct HandedFunction {
    /// The class as written (`Runner`, `jobs.Runner`); empty for a method.
    pub class: String,
    /// The method called on an object, and where the call starts.
    pub method: String,
    pub call_byte: u32,
    /// The parameter it is passed for: by name, or by place.
    pub keyword: String,
    pub index: u32,
    pub value: String,
    pub value_byte: u32,
    /// The class whose body the call is written in, for a `self.` value.
    pub owner: String,
}

/// A function a call through a held value may reach.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HeldTarget {
    pub site_byte: u32,
    pub site_line: u32,
    /// The name the call is written with.
    pub name: String,
    /// The function's file and [`DefRecord::start_byte`].
    pub file: FileId,
    pub start_byte: u32,
}

/// One value of a dict the file builds: `AGENTS = {"writer": Writer()}`,
/// `self.agents["editor"] = Editor()`. A call through the dict
/// (`AGENTS[name].run()`) reaches the classes of its values.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct KeyedObject {
    /// The dict as written: `AGENTS`, `self.agents`.
    pub container: String,
    /// The string key; `None` for a key cgg cannot read, which may be any
    /// (a variable, a comprehension's).
    pub key: Option<String>,
    /// The class constructed there; empty when the value may be anything.
    pub class: String,
    /// The function or method the value names, when it is no object:
    /// `load`, `mod.load`, `self.load`, or `run` with [`Self::method_of`].
    pub value: String,
    /// The class whose method `value` is (`writer.run`).
    pub method_of: String,
    pub value_byte: u32,
    /// Read as an attribute (`Api.load = f`, `SimpleNamespace(load=f)`),
    /// not by subscript.
    pub member: bool,
    /// The span the name means this dict in: the module, the function, or
    /// for `self.x` the class.
    pub start_byte: u32,
    pub end_byte: u32,
    /// Bound at module level, so another file may import it.
    pub module_level: bool,
}

/// A typed binding declared at module, file or package level (see
/// [`FileFacts::module_types`]). It is the binding a name means inside a
/// callable only where no local or parameter of that callable binds the
/// name ([`FileFacts::locals`]); the resolver checks that, the plugin
/// records only declarations it can read a type off and drops a mutable
/// one the file assigns again.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ModuleType {
    pub var_name: String,
    /// Written the way the language's [`LocalType`]s are (JS/TS: the
    /// annotation or the class constructed; Go: the type, or the
    /// package call that made the value, `pkg.NewClient()`).
    pub type_name: String,
    /// Where the declaration statement starts: the `scope_byte` of the
    /// [`LocalType`] the plugin recorded for it too, when it did.
    pub decl_byte: u32,
    /// The span the binding is visible over: the file, or a namespace
    /// body (TypeScript `namespace N { … }`).
    pub start_byte: u32,
    pub end_byte: u32,
    /// A `let`/`var` (not a `const`): another script or package file may
    /// write it, so a receiver typed through it is a guess, never `high`
    /// ([`RefRecord::weak_receiver_type`]).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub mutable: bool,
}

/// A [`LocalType`] read off a path call (`let x = Type::f(…)`), typed as
/// `Type` on the assumption that `f` constructs one. The resolver checks
/// that assumption against `f`'s declared return type once every file's
/// definitions are known (`type_hints::settle_assoc_call_locals`): an
/// associated function that returns another type retypes the local, one
/// that returns no nameable type leaves it untyped. Rust only.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct AssocCallLocal {
    /// The [`LocalType::var_name`] this record qualifies.
    pub var_name: String,
    /// The [`LocalType::scope_byte`] this record qualifies.
    pub scope_byte: u32,
    /// The associated function called (`f` in `Type::f(…)`).
    pub assoc_fn: String,
}

/// A function or method whose signature declares a named return type
/// (`def decode_tex_slat(...) -> SparseTensor:`), with the type stem the
/// annotation resolves to (`Optional[Foo]` → `Foo`; a union, container
/// or primitive is not recorded). Python only today; the property-edge
/// pass joins a call's edge to this through the callee's qualified name.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct FunctionReturn {
    /// Qualified name as the def records it (`module.Class.method`).
    pub def_qn: String,
    /// The declared return type's stem.
    pub type_name: String,
}

/// An assignment whose right-hand side is a call
/// (`voxel = pipeline.decode_tex_slat(texture_slat)`): the variable
/// bound and the line the call sits on. The property-edge pass joins the
/// line against that call's minted edge — the edge, not a re-parse, is
/// the authority on which callee produced the value.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct CallAssign {
    /// The variable bound (`voxel`).
    pub var_name: String,
    /// The call's start line.
    pub site_line: u32,
}

/// A field of a class or struct, recorded so `obj->field->method()` can
/// be typed from the field's declaration rather than from the call site.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct FieldType {
    /// Bare class name (`Kernel`), matching the owner segment of a method.
    pub owner: String,
    pub field: String,
    /// Bare nominal type (`StreamOutput`), pointers and qualifiers removed.
    pub type_name: String,
}

/// An object-like `#define NAME replacement` whose replacement is an
/// identifier, a qualified name, another such macro, or a field hop
/// through one (`THEKERNEL->robot`). Function-like macros are callables
/// instead and are not stored here.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct MacroAlias {
    pub name: String,
    /// Replacement tokens as written, whitespace-collapsed.
    pub replacement: String,
    /// C++ type alias: the namespaces and classes it is declared in, then
    /// `f()` for one written in the body of `f`.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub scope: String,
}

/// One address-taken member, with the table it was stored into.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct MemberPtrTake {
    /// Initializer being filled (`kernel_callback_functions`).
    pub table: String,
    /// Class the pointer names (`Module` in `&Module::on_idle`).
    pub owner: String,
    pub method: String,
}

impl FileFacts {
    /// [`Self::tree_path`], or the path as walked where none was set.
    pub fn path_in_tree(&self) -> std::borrow::Cow<'_, str> {
        if self.tree_path.is_empty() {
            self.path.to_string_lossy()
        } else {
            std::borrow::Cow::Borrowed(&self.tree_path)
        }
    }

    /// [`Self::root_path`], or the path as walked where none was set.
    pub fn path_below_root(&self) -> std::borrow::Cow<'_, str> {
        if self.root_path.is_empty() {
            self.path.to_string_lossy()
        } else {
            std::borrow::Cow::Borrowed(&self.root_path)
        }
    }

    /// Append the synthetic module-scope definition when the file has
    /// references outside every real definition (top-level statements,
    /// `if __name__ == "__main__"` blocks): a caller of last resort, so
    /// those references can become edges instead of unresolved
    /// `no-enclosing-callable` sites.
    ///
    /// The byte span is empty and sits past every site (see below), so
    /// the record contains nothing. References find it as the caller of
    /// last resort: real definitions keep their own references and the
    /// module scope only catches what nothing else claims. `Nesting`
    /// ignores the record entirely, so no real definition gains a
    /// parent. `start_line` is the first unclaimed
    /// reference's line, which is also the line downstream line-based
    /// consumers see. A file whose references all sit inside
    /// definitions gets nothing — definition counts stay untouched —
    /// and the injection is idempotent.
    pub fn inject_module_scope_def(&mut self) {
        let path = self.path.display().to_string();
        self.inject_module_scope_def_as(&path);
    }

    /// [`Self::inject_module_scope_def`], naming the scope by `path` —
    /// the file's path relative to the analyzed root, so the name does
    /// not depend on where the tree was checked out or how it was named
    /// on the command line.
    pub fn inject_module_scope_def_as(&mut self, path: &str) {
        if self.module_scope.is_some() {
            return;
        }
        let claimed = |site: u32| {
            self.definitions
                .iter()
                .any(|d| d.start_byte <= site && site < d.end_byte)
        };
        let Some(first) = self
            .references
            .iter()
            .filter(|r| !claimed(r.site_byte))
            .min_by_key(|r| (r.site_byte, r.site_line))
        else {
            return;
        };
        let end_byte = self
            .definitions
            .iter()
            .map(|d| d.end_byte)
            .chain(self.references.iter().map(|r| r.site_byte))
            .max()
            .unwrap_or(first.site_byte)
            + 1;
        let end_line = self
            .definitions
            .iter()
            .map(|d| d.end_line)
            .chain(self.references.iter().map(|r| r.site_line))
            .max()
            .unwrap_or(first.site_line);
        // The qualified name is unique per file: two files' module scopes
        // must not land in the cross-file resolver's collision indexes
        // (they are keyed by qualified name), and nothing downstream may
        // mistake one file's module scope for another's.
        let qn = format!("<module>:{}", path.replace('\\', "/"));
        self.module_scope = Some(DefRecord {
            simple_name: "<module>".into(),
            qualified_name: qn,
            variant: DefVariant::FreeFunction,
            start_line: first.site_line,
            end_line,
            // An empty span past every site: the minted callable contains
            // nothing either, for the readers of the graph's spans. It is
            // the caller of last resort (`intra_file`'s `module_src`,
            // `cross_file::enclosing_callable_id`), never a container: a
            // file-wide scope made every top-level definition look nested
            // (the import index, Dart/Zig library scopes, Kotlin
            // properties, C++ typing, the Rust module path) and dropped
            // their edges.
            start_byte: end_byte,
            end_byte,
            attributes: vec![MODULE_SCOPE_ATTR.into()],
            ..Default::default()
        });
    }

    /// The receiver of the Zig call `r` as a type expression.
    pub fn zig_receiver(&self, r: &RefRecord) -> Option<&str> {
        let from = self
            .zig_sites
            .partition_point(|z| z.site_byte < r.site_byte);
        let same = || {
            self.zig_sites[from..]
                .iter()
                .take_while(|z| z.site_byte == r.site_byte)
                .filter(|z| z.name == r.name)
        };
        // A receiver typed since is a plain local: the shortest.
        same()
            .find(|z| z.written == r.receiver_hint.len() as u32)
            .or_else(|| same().min_by_key(|z| z.written))
            .map(|z| z.recv.as_str())
    }

    pub fn new(file: FileId, path: PathBuf, language: impl Into<String>) -> Self {
        Self {
            file,
            path,
            tree_path: String::new(),
            parse_errors: false,
            too_deep: false,
            root_path: String::new(),
            language: language.into(),
            definitions: Vec::new(),
            references: Vec::new(),
            imports: Vec::new(),
            implicit_usings: Vec::new(),
            generic_types: Vec::new(),
            local_types: Vec::new(),
            assoc_call_locals: Vec::new(),
            module_types: Vec::new(),
            declared_types: Vec::new(),
            written_types: Vec::new(),
            field_types: Vec::new(),
            macro_aliases: Vec::new(),
            member_ptr_takes: Vec::new(),
            exports: Vec::new(),
            dyn_uses: Vec::new(),
            property_uses: PropertyUses::default(),
            name_mentions: Vec::new(),
            external_uses: Vec::new(),
            receiver_bindings: Vec::new(),
            written_receivers: Vec::new(),
            receiver_chains: Vec::new(),
            extension_targets: Vec::new(),
            promotions: Vec::new(),
            silent_constructors: Vec::new(),
            unreachable: Vec::new(),
            class_fields: Vec::new(),
            classes: Vec::new(),
            unified_decls: Vec::new(),
            constructions: Vec::new(),
            cpp_member_objects: Vec::new(),
            cpp_member_inits: Vec::new(),
            cpp_using: Vec::new(),
            cpp_scope_macros: Vec::new(),
            cpp_macro_lines: Vec::new(),
            cpp_typed: Vec::new(),
            specifier_macros: Vec::new(),
            cpp_type_params: Vec::new(),
            cpp_type_param_spans: Vec::new(),
            cpp_stored_functions: Vec::new(),
            objc_properties: Vec::new(),
            cpp_rooted: Vec::new(),
            type_aliases: Vec::new(),
            untyped_receivers: Vec::new(),
            data_members: Vec::new(),
            type_names: Vec::new(),
            module_typed_locals: Vec::new(),
            param_types: Vec::new(),
            function_returns: Vec::new(),
            call_assignments: Vec::new(),
            packages: Vec::new(),
            locals: Vec::new(),
            harness_globals: Vec::new(),
            type_spans: Vec::new(),
            ts_scopes: Vec::new(),
            ns_calls: HashMap::new(),
            member_scopes: Vec::new(),
            module_level_defs: Vec::new(),
            julia_scopes: None,
            solidity: None,
            apex: None,
            java: None,
            aura_self_calls: Vec::new(),
            ocaml_bindings: Vec::new(),
            ocaml_slots: Vec::new(),
            ocaml_fills: Vec::new(),
            ocaml_reads: Vec::new(),
            run_at_load: Vec::new(),
            anonymous_bodies: Vec::new(),
            ocaml_interface: None,
            ocaml_unit: None,
            ruby: None,
            lua: None,
            starlark: None,
            idl: None,
            ql: None,
            nix: None,
            fortran: None,
            r_package: None,
            r: None,
            dep_receivers: HashMap::new(),
            field_values: Vec::new(),
            ts_hiding: Vec::new(),
            built_fields: Vec::new(),
            js_objects: Vec::new(),
            js_reads: Vec::new(),
            js_writes: Vec::new(),
            js_rewritten: HashMap::new(),
            js_value_reads: Vec::new(),
            js_through: HashMap::new(),
            vuex: None,
            ns_hidden: HashMap::new(),
            ns_members: std::collections::HashSet::new(),
            module_returns: Vec::new(),
            php_traits: Vec::new(),
            php_mixes: Vec::new(),
            php_value_calls: Vec::new(),
            php_contracts: Vec::new(),
            php_built_fields: Vec::new(),
            zig_type_results: Vec::new(),
            zig_sites: Vec::new(),
            zig_values: Vec::new(),
            zig_param_returns: Vec::new(),
            erlang: None,
            haskell: None,
            vhdl: None,
            hcl: None,
            lean: None,
            verilog: None,
            keyed_objects: Vec::new(),
            js: None,
            py: None,
            host_global_writes: Vec::new(),
            import_lists: Vec::new(),
            member_aliases: Vec::new(),
            value_copies: Vec::new(),
            go: None,
            csharp: None,
            typescript: None,
            elements: None,
            py_values: None,
            renamed_classes: Vec::new(),
            operator_uses: Vec::new(),
            kotlin: None,
            objc: None,
            local_functions: Default::default(),
            module_scope: None,
            attributed_containers: Vec::new(),
            markup_bindings: Vec::new(),
            view_refs: Vec::new(),
            scoped_types: Vec::new(),
            closure_args: Vec::new(),
            fn_macros: Vec::new(),
            macro_invocations: Vec::new(),
            handler_factories: Vec::new(),
            manifest_deps: None,
            module_path: None,
            inline_modules: Vec::new(),
            rust_pattern_locals: Vec::new(),
            star_imports: Vec::new(),
            rust_declared_receivers: Vec::new(),
            rust_outside_receivers: Vec::new(),
            rust_made: Vec::new(),
            rust_types: Vec::new(),
            symbol_lookups: Vec::new(),
            foreign_decls: Vec::new(),
            c_linkage: None,
            rust_extern_crates: Vec::new(),
            rust_trait_spans: Vec::new(),
            c_macro_directives: Vec::new(),
            c_macro_body_refs: Vec::new(),
            c_macro_uses: Vec::new(),
            symbol_aliases: Vec::new(),
            c_macro_arg_nesting: Vec::new(),
        }
    }

    pub fn is_empty(&self) -> bool {
        self.definitions.is_empty()
            && self.references.is_empty()
            && self.imports.is_empty()
    }
}

/// True when `s` looks like a type name: starts with an uppercase
/// letter after stripping leading underscores (PEP 8 private classes
/// like `_MarkerHoverToolTip`).
///
/// Shared between the extraction plugin (`starts_uppercase` in
/// `python.rs`) and the resolver (`looks_like_type` in `dispatch.rs`).
pub fn looks_like_type_name(s: &str) -> bool {
    s.trim_start_matches('_')
        .chars()
        .next()
        .is_some_and(|c| c.is_uppercase())
}

/// The last `::` segment of a C++ type name that is outside every
/// template argument list: `std::map<std::string, H>` → `map<std::string,
/// H>`, `Foo<Bar>::Inner` → `Inner`. A plain `rsplit("::")` lands inside
/// the argument list of the first and reads it as `string, H>`.
pub fn last_scope_segment(s: &str) -> &str {
    let mut depth = 0i32;
    let mut start = 0usize;
    let bytes = s.as_bytes();
    let mut i = 0usize;
    while i < bytes.len() {
        match bytes[i] {
            b'<' => depth += 1,
            b'>' => depth -= 1,
            b':' if depth == 0 && bytes.get(i + 1) == Some(&b':') => {
                start = i + 2;
                i += 1;
            }
            _ => {}
        }
        i += 1;
    }
    s[start..].trim()
}

/// Attribute a plugin puts on one part of a method split across the
/// parts of a type: a C# `partial` method, declared (bodiless) in one part
/// and implemented in another. One half is routinely generated (designer
/// files, source generators) or outside the tree, and calls to an
/// unimplemented one are compiled away, so the dead-code report treats
/// it as a contract member (capped at medium), never as corroborated
/// dead code.
pub const PARTIAL_DECLARATION: &str = "partial-declaration";

/// Attribute a plugin puts on a member of an ambient context: a
/// TypeScript `declare module`/`declare global`/`declare namespace` block
/// (or another `declare` declaration). It describes something implemented
/// outside the tree — the runtime's globals, a JavaScript package's types
/// — and has no body. The dead-code report withholds it
/// (`SuppressionReason::AmbientDeclaration`), as it withholds every
/// member of a declaration file ([`is_declaration_file`]).
pub const AMBIENT_DECLARATION: &str = "ambient-declaration";

/// File-name suffixes of declaration files, per language: files holding
/// only declarations of code implemented elsewhere (TypeScript's `.d.ts`,
/// Python's `.pyi` stubs).
pub const DECLARATION_FILE_SUFFIXES: &[(&str, &[&str])] = &[
    ("typescript", &[".d.ts", ".d.mts", ".d.cts"]),
    ("python", &[".pyi"]),
];

/// Whether `path`, a file of `language`, is a declaration file
/// ([`DECLARATION_FILE_SUFFIXES`]).
pub fn is_declaration_file(language: &str, path: &std::path::Path) -> bool {
    let Some(name) = path.file_name().and_then(|n| n.to_str()) else {
        return false;
    };
    DECLARATION_FILE_SUFFIXES
        .iter()
        .filter(|(l, _)| *l == language)
        .flat_map(|(_, s)| s.iter())
        .any(|s| name.len() > s.len() && name.ends_with(s))
}

/// Key suffix under which a C/C++ variable or field declared as a class
/// template records the type its `operator->` reaches: `p#deref` is the
/// `Kernel` of `std::unique_ptr<Kernel> p`, used only for `p->m()`. The
/// variable's own type stays under its plain name, so `p.reset()` is never
/// read as a call on `Kernel`.
pub const DEREF_SUFFIX: &str = "#deref";

/// Key suffix under which the Rust plugin records what an `Option<T>`
/// struct field holds: `cache#some` is the `Cache` of
/// `cache: Option<Cache>`, and `self.cache#some` that field's payload in
/// each of the struct's methods. Read only where the code reaches the
/// payload (`if let Some(c) = &self.cache`, `self.cache.as_ref()`,
/// `.unwrap()`); the field's own type stays `Option`, so
/// `self.cache.take()` is never read as a call on `Cache`.
pub const OPTION_PAYLOAD_SUFFIX: &str = "#some";

/// Suffix of a [`LocalType::var_name`] typing a Python or JS/TS field by
/// what its class assigns it (`self.repo = repo` with a parameter
/// `repo: Repo`, `this.repo = new Repo()`) or by a type written through a
/// namespace import (`ak.Producer`). Read only where that type comes from
/// outside the tree; for any other the field stays untyped.
pub const FIELD_VALUE_SUFFIX: &str = "#value";

/// [`LocalType::type_name`] of an assignment to a JS/TS `let`/`var`
/// local declared from a construction: the local may hold another value
/// from there on, so the construction no longer types it anywhere in its
/// scope.
pub const REASSIGNED_LOCAL: &str = "<reassigned>";

/// The first template argument of a C++ class-template type — `Kernel` of
/// `std::unique_ptr<Kernel>`, `DisplayList` of `sk_sp<DisplayList>`,
/// `Widget` of `std::vector<Widget>` — or `None` for a type that is not a
/// template. It is what `x->m()` reaches when `x` is declared with that
/// type (only a pointer-like template has an `operator->`), and never the
/// type of `x` itself.
///
/// Shared between the extraction plugin (`cpp.rs`) and the resolver
/// (`type_hints.rs`).
pub fn template_pointee(s: &str) -> Option<&str> {
    first_template_arg(last_scope_segment(s))
}

/// First template argument of `unique_ptr<Kernel, Deleter>` → `Kernel`.
///
/// See [`template_pointee`] for what a caller should read it as.
pub fn first_template_arg(s: &str) -> Option<&str> {
    let open = s.find('<')?;
    let mut depth = 0i32;
    for (i, ch) in s[open..].char_indices() {
        match ch {
            '<' => depth += 1,
            '>' => {
                depth -= 1;
                if depth == 0 {
                    return Some(s[open + 1..open + i].trim()).filter(|a| !a.is_empty());
                }
            }
            ',' if depth == 1 => {
                return Some(s[open + 1..open + i].trim()).filter(|a| !a.is_empty());
            }
            _ => {}
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ids::FileId;
    use std::path::PathBuf;

    #[test]
    fn the_last_scope_segment_is_read_outside_template_arguments() {
        assert_eq!(
            last_scope_segment("std::map<std::string, H>"),
            "map<std::string, H>"
        );
        assert_eq!(last_scope_segment("Foo<Bar>::Inner"), "Inner");
        assert_eq!(last_scope_segment("Widget"), "Widget");
        assert_eq!(last_scope_segment("::g::Widget"), "Widget");
    }

    #[test]
    fn a_template_pointee_is_its_first_argument() {
        assert_eq!(template_pointee("std::unique_ptr<Kernel>"), Some("Kernel"));
        assert_eq!(template_pointee("unique_ptr<Kernel, Del>"), Some("Kernel"));
        assert_eq!(template_pointee("sk_sp<DisplayList>"), Some("DisplayList"));
        assert_eq!(
            template_pointee("Microsoft::WRL::ComPtr<IFoo>"),
            Some("IFoo")
        );
        assert_eq!(
            template_pointee("std::map<std::string, H>"),
            Some("std::string")
        );
        assert_eq!(template_pointee("Foo<Bar>::Inner"), None);
        assert_eq!(template_pointee("Kernel"), None);
    }

    #[test]
    fn variant_to_callable_kind_mapping() {
        use CallableKind as K;
        assert_eq!(DefVariant::FreeFunction.to_callable_kind(), K::Function);
        assert_eq!(DefVariant::InherentMethod.to_callable_kind(), K::Method);
        assert_eq!(DefVariant::TraitDefaultMethod.to_callable_kind(), K::Method);
        assert_eq!(DefVariant::Constructor.to_callable_kind(), K::Constructor);
        assert_eq!(DefVariant::NamedClosure.to_callable_kind(), K::Closure);
        assert_eq!(DefVariant::Property.to_callable_kind(), K::Property);
    }

    #[test]
    fn facts_round_trip() {
        let mut f = FileFacts::new(FileId::new(0), PathBuf::from("a.py"), "python");
        f.definitions.push(DefRecord {
            simple_name: "foo".into(),
            qualified_name: "mod.foo".into(),
            variant: DefVariant::FreeFunction,
            start_line: 1,
            end_line: 3,
            start_byte: 0,
            end_byte: 20,
            signature_hint: String::new(),
            visibility: String::new(),
            attributes: Vec::new(),
            ..Default::default()
        });
        let s = serde_json::to_string(&f).unwrap();
        let f2: FileFacts = serde_json::from_str(&s).unwrap();
        assert_eq!(f, f2);
    }

    #[test]
    fn looks_like_type_name_strips_underscores() {
        assert!(looks_like_type_name("Foo"));
        assert!(looks_like_type_name("_Foo"));
        assert!(looks_like_type_name("__Foo"));
        assert!(looks_like_type_name("_MarkerHoverToolTip"));
        assert!(!looks_like_type_name("foo"));
        assert!(!looks_like_type_name("_foo"));
        assert!(!looks_like_type_name("__init__"));
        assert!(!looks_like_type_name(""));
    }
}
