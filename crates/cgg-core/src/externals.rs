//! External-dependency inventory (`--externals`).
//!
//! The data model for the report that lists every library a scanned tree
//! reaches outside itself — third-party packages, the standard library,
//! the operating system, natively linked libraries and spawned programs —
//! and every call site that reaches one.
//!
//! The inventory is built by `cgg_resolve::externals` after every resolver
//! has run. It only *reads* resolver state: the per-file `stdlib_calls` /
//! `external_calls` audit buckets, the import records, and the
//! [`ExternalUse`] side channel that extraction fills when the run asks
//! for it. Nothing here ever becomes a resolver input, so turning the
//! feature on cannot change an in-tree edge.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

use crate::graph::Confidence;
use crate::ids::CallableId;
use crate::stdlib::SqlGroup;

/// Schema identifier of the JSON report.
pub const EXTERNALS_SCHEMA: &str = "cgg.externals.v1";

/// Printed at the top of every report, text and JSON alike.
pub const EXTERNALS_DISCLAIMER: &str = "BEST EFFORT — a call is attributed to a library only \
from evidence cgg can see in this tree: the import or include the call is written through, a \
declared receiver type, a foreign-function declaration, or a literal program or library name. \
A call through a value whose type cgg cannot see is counted as `unattributed`, never guessed. \
Calls cgg never sees at all (reflection, generated code, macros it does not expand) are absent; \
a command or library whose name is built at run time is listed under `<dynamic>`. Dependency manifests are not read: a library appears here because the \
code calls or imports it.";

/// What kind of thing a call leaves the tree for.
#[derive(
    Clone,
    Copy,
    Debug,
    Default,
    PartialEq,
    Eq,
    Hash,
    PartialOrd,
    Ord,
    Serialize,
    Deserialize,
)]
#[serde(rename_all = "kebab-case")]
pub enum ExternalKind {
    /// A package, crate, module or namespace from outside the tree.
    ThirdParty,
    /// The language's standard library, runtime or builtins.
    Stdlib,
    /// The operating system: syscalls, libc/POSIX/Win32 APIs.
    System,
    /// A foreign library reached by FFI or dynamic loading.
    Native,
    /// An external program the code runs, forks itself into, or hands a
    /// command line to a shell for. The library is the program, read
    /// from a literal argument (its first word, path dropped; a shell's
    /// `-c`/`/c`/`-Command` string and a wrapper such as `sudo`/`env`/
    /// `xargs` name the program they run), `<dynamic>` when it is built at
    /// run time, and `<fork>` (`stdlib::FORK_LIBRARY`) for a fork that
    /// runs no new program (`fork()`, `os.fork()`, `pcntl_fork()`), whose
    /// symbol is the fork API.
    Process,
    /// A call that sends SQL to a database (`cgg_lang::sql_text`,
    /// `cgg_core::stdlib::SQL_TEXT_APIS`): the library is the database
    /// API's (`sqlite3`, `pg`, `embedded-sql`), the symbol the statement's
    /// first verb (`SELECT`, `CALL`, `FRAGMENT`), or `<dynamic>` when the
    /// text is built at run time with no literal head. The site carries
    /// the verbs, the procedures called and whether the text is dynamic
    /// ([`ExternalSite::sql`]).
    Sql,
    /// Left the tree, but no evidence names the library.
    #[default]
    Unattributed,
}

impl ExternalKind {
    /// Every kind, in report order.
    pub const ALL: [ExternalKind; 7] = [
        ExternalKind::ThirdParty,
        ExternalKind::System,
        ExternalKind::Native,
        ExternalKind::Process,
        ExternalKind::Sql,
        ExternalKind::Stdlib,
        ExternalKind::Unattributed,
    ];

    /// What a bare `--externals` selects.
    pub const DEFAULT: [ExternalKind; 5] = [
        ExternalKind::ThirdParty,
        ExternalKind::System,
        ExternalKind::Native,
        ExternalKind::Process,
        ExternalKind::Sql,
    ];

    /// The stable slug used on the command line and in JSON.
    pub fn slug(self) -> &'static str {
        match self {
            ExternalKind::ThirdParty => "third-party",
            ExternalKind::Stdlib => "stdlib",
            ExternalKind::System => "system",
            ExternalKind::Native => "native",
            ExternalKind::Process => "process",
            ExternalKind::Sql => "sql",
            ExternalKind::Unattributed => "unattributed",
        }
    }

    /// Parse a slug.
    pub fn from_slug(s: &str) -> Option<Self> {
        ExternalKind::ALL.into_iter().find(|k| k.slug() == s)
    }

    /// The sentinel path leaf nodes of this kind live in, and the first
    /// segment of their qualified names.
    pub fn sentinel(self) -> &'static str {
        match self {
            ExternalKind::ThirdParty => "<external>",
            ExternalKind::Stdlib => "<stdlib>",
            ExternalKind::System => "<system>",
            ExternalKind::Native => "<native>",
            ExternalKind::Process => "<process>",
            ExternalKind::Sql => "<sql>",
            ExternalKind::Unattributed => "<unattributed>",
        }
    }
}

impl std::fmt::Display for ExternalKind {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.slug())
    }
}

/// Which kinds a run asked for. `None` on `RunOptions` means the feature
/// is off; an empty list is never constructed by the parsers.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(try_from = "SpecRepr", into = "SpecRepr")]
pub struct ExternalsSpec {
    kinds: Vec<ExternalKind>,
    /// The statement groups a `sql` site must hold one of to be shown
    /// (`sql:write`); empty = every `sql` site.
    sql_groups: Vec<SqlGroup>,
}

impl Default for ExternalsSpec {
    fn default() -> Self {
        Self {
            kinds: ExternalKind::DEFAULT.to_vec(),
            sql_groups: Vec::new(),
        }
    }
}

impl ExternalsSpec {
    /// Every kind.
    pub fn all() -> Self {
        Self {
            kinds: ExternalKind::ALL.to_vec(),
            sql_groups: Vec::new(),
        }
    }

    /// Parse the command-line value: `all`, `default`, or a comma list
    /// of kind slugs, where `sql:<group>` (`sql:write`, `sql:schema`)
    /// selects the `sql` sites of that statement group; `sql` alone
    /// selects every `sql` site and wins over `sql:<group>`.
    pub fn parse(s: &str) -> Result<Self, String> {
        let s = s.trim();
        if s.is_empty() || s == "default" {
            return Ok(Self::default());
        }
        let mut kinds = Vec::new();
        let mut groups = Vec::new();
        let mut every_sql = false;
        for part in s.split(',').map(str::trim).filter(|p| !p.is_empty()) {
            if part == "all" {
                return Ok(Self::all());
            }
            let k = if let Some(g) = part.strip_prefix("sql:") {
                let g = SqlGroup::from_slug(g.trim()).ok_or_else(|| {
                    format!(
                        "unknown SQL statement group `{g}` (expected one of: {})",
                        SqlGroup::ALL.map(|g| g.slug()).join(", ")
                    )
                })?;
                if !groups.contains(&g) {
                    groups.push(g);
                }
                ExternalKind::Sql
            } else {
                let k = ExternalKind::from_slug(part).ok_or_else(|| {
                    format!(
                        "unknown externals kind `{part}` (expected all, or a comma list of: {}; `sql:<group>` for one statement group: {})",
                        ExternalKind::ALL.map(|k| k.slug()).join(", "),
                        SqlGroup::ALL.map(|g| g.slug()).join(", ")
                    )
                })?;
                every_sql |= k == ExternalKind::Sql;
                k
            };
            if !kinds.contains(&k) {
                kinds.push(k);
            }
        }
        if kinds.is_empty() {
            return Ok(Self::default());
        }
        kinds.sort();
        if every_sql {
            groups.clear();
        }
        groups.sort();
        Ok(Self {
            kinds,
            sql_groups: groups,
        })
    }

    /// Whether a kind is shown (as opposed to withheld).
    pub fn shows(&self, k: ExternalKind) -> bool {
        self.kinds.contains(&k)
    }

    /// Whether a `sql` site of these statement groups is shown.
    pub fn shows_sql(&self, groups: &[SqlGroup]) -> bool {
        self.shows(ExternalKind::Sql)
            && (self.sql_groups.is_empty()
                || groups.iter().any(|g| self.sql_groups.contains(g)))
    }

    /// The selected kinds, in canonical order.
    pub fn kinds(&self) -> &[ExternalKind] {
        &self.kinds
    }

    /// The statement groups `sql` sites are restricted to, in canonical
    /// order; empty = every `sql` site.
    pub fn sql_groups(&self) -> &[SqlGroup] {
        &self.sql_groups
    }
}

/// The serde form of [`ExternalsSpec`]: `true`/`"all"`/`"a,b"`/`["a","b"]`.
#[derive(Serialize, Deserialize)]
#[serde(untagged)]
enum SpecRepr {
    Flag(bool),
    Text(String),
    List(Vec<String>),
}

impl TryFrom<SpecRepr> for ExternalsSpec {
    type Error = String;
    fn try_from(r: SpecRepr) -> Result<Self, String> {
        match r {
            SpecRepr::Flag(true) => Ok(Self::default()),
            SpecRepr::Flag(false) => {
                Err("`externals: false` is spelled by omitting the key".into())
            }
            SpecRepr::Text(s) => Self::parse(&s),
            SpecRepr::List(v) => Self::parse(&v.join(",")),
        }
    }
}

impl From<ExternalsSpec> for SpecRepr {
    fn from(s: ExternalsSpec) -> Self {
        let mut out = Vec::new();
        for k in &s.kinds {
            if *k == ExternalKind::Sql && !s.sql_groups.is_empty() {
                out.extend(s.sql_groups.iter().map(|g| format!("sql:{}", g.slug())));
            } else {
                out.push(k.slug().to_string());
            }
        }
        SpecRepr::List(out)
    }
}

/// What a site's attribution rests on, strongest first.
#[derive(
    Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize,
)]
#[serde(rename_all = "kebab-case")]
pub enum ExternalEvidence {
    /// The cross-file resolver refused the call as written through an
    /// out-of-tree import (`UnresolvedReason::ExternalModule`).
    ResolverRefusal,
    /// The receiver head or written qualifier is bound by an import.
    QualifiedImport,
    /// A bare name the file imports selectively.
    SelectiveImport,
    /// A foreign-function declaration that names its library.
    ForeignDeclaration,
    /// A process or library-loading API with a literal argument.
    LiteralArgument,
    /// A syscall instruction, an OS API table entry, or a system header.
    SystemInterface,
    /// The receiver's type, bound by an import.
    TypedReceiver,
    /// The receiver is a local whose type comes from a construction
    /// written through an import (`hub = fancyfw.Hub()`, then
    /// `hub.expose(…)`): the call goes to the constructed library. Never
    /// `high`: the local's type is the last construction assigned to it.
    ConstructedReceiver,
    /// The receiver is a local, field or parameter holding the result of
    /// a call into a library, followed through plain assignments and
    /// member reads (`conn = psycopg2.connect(…)`, `cur = conn.cursor()`,
    /// then `cur.execute(…)`): the call stays in that library. Never
    /// `high`: the value is the one assignment the scope makes, read
    /// without control flow.
    CallResultReceiver,
    /// The receiver is a name another in-tree file binds to a library
    /// value, read through an import of it (`from core import hub`, then
    /// `hub.on(…)`, with `hub = fancyfw.Hub()` in `core.py`), a Go
    /// package's `var` of another file, or a type's static member
    /// (`Core.CLIENT.newCall(…)`): the call goes to that library. Never
    /// `high`: the value is the declaring file's one module-level
    /// binding of the name, read without control flow.
    ImportedReceiver,
    /// The receiver is a local holding the result of an operator its
    /// library type defines to return that type
    /// (`cgg_core::stdlib::RECEIVER_TYPE_PRESERVING_OPERATORS`:
    /// `d = Path.cwd() / name`, then `d.mkdir()`), the left operand a value
    /// of that type followed like the other receivers. Never `high`.
    OperatorResultReceiver,
    /// The method is inherited: the receiver is an object of an in-tree
    /// class (`self`, `super()`, a value declared or constructed as one)
    /// that neither declares the method nor inherits it from an in-tree
    /// base, and whose only bases outside the tree are one library's
    /// (`class Repo(orm.Repository)`, then `self.find_by(…)`). The symbol
    /// names the library's class (`Repository.find_by`). Never `high`: the
    /// library may inherit the method from another in turn.
    InheritedMember,
    /// The receiver is a handle on a library loaded at run time from a
    /// literal name (`lib = ctypes.CDLL("libfoo.so")`, then
    /// `lib.foo_init()`), or a symbol looked up by a literal name in one
    /// (`dlsym(h, "f")`, `GetProcAddress(h, "f")`, `lib.get(b"f")`) and
    /// the function pointer that lookup returned: the call is that
    /// library's symbol. Never `high`: the handle is the one binding its
    /// scope makes, read without control flow.
    LoadedLibraryReceiver,
    /// The first segment of a receiver expression, bound by an import.
    ChainHead,
    /// A C-family name carrying the prefix of the one included
    /// third-party header it could come from (`curl_easy_init`,
    /// `<curl/curl.h>`).
    NamePrefix,
    /// An HDL instance of a module the tree never defines (vendor
    /// primitives, IP cores).
    UndefinedInstance,
    /// The language's stdlib vocabulary, with no import evidence.
    StdlibScreen,
    /// A JavaScript/TypeScript test harness's global object (`cy`, `vi`,
    /// `crate::stdlib::JS_HARNESS_GLOBALS`) heads the receiver, and nothing
    /// in the file binds the name.
    HarnessGlobal,
    /// The only external wildcard import that could supply the name.
    SoleWildcard,
    /// A database API call the file's imports name (or one of its marker
    /// methods, Prisma's `$queryRaw`) handed SQL text or a procedure name
    /// (`cgg_core::stdlib::SQL_TEXT_APIS`), where no stronger evidence
    /// attributed the call.
    SqlApi,
    /// Nothing: the call left the tree, the library is unknown.
    None,
}

impl ExternalEvidence {
    /// How sure the attribution is, on cgg's edge-confidence scale.
    pub fn confidence(self) -> Confidence {
        match self {
            ExternalEvidence::ResolverRefusal
            | ExternalEvidence::QualifiedImport
            | ExternalEvidence::SelectiveImport
            | ExternalEvidence::ForeignDeclaration
            | ExternalEvidence::LiteralArgument
            | ExternalEvidence::SystemInterface => Confidence::High,
            ExternalEvidence::TypedReceiver
            | ExternalEvidence::ConstructedReceiver
            | ExternalEvidence::CallResultReceiver
            | ExternalEvidence::ImportedReceiver
            | ExternalEvidence::OperatorResultReceiver
            | ExternalEvidence::InheritedMember
            | ExternalEvidence::LoadedLibraryReceiver
            | ExternalEvidence::ChainHead
            | ExternalEvidence::NamePrefix
            | ExternalEvidence::UndefinedInstance
            | ExternalEvidence::StdlibScreen
            | ExternalEvidence::HarnessGlobal
            | ExternalEvidence::SqlApi => Confidence::Medium,
            ExternalEvidence::SoleWildcard | ExternalEvidence::None => Confidence::Low,
        }
    }

    /// The stable slug.
    pub fn slug(self) -> &'static str {
        match self {
            ExternalEvidence::ResolverRefusal => "resolver-refusal",
            ExternalEvidence::QualifiedImport => "qualified-import",
            ExternalEvidence::SelectiveImport => "selective-import",
            ExternalEvidence::ForeignDeclaration => "foreign-declaration",
            ExternalEvidence::LiteralArgument => "literal-argument",
            ExternalEvidence::SystemInterface => "system-interface",
            ExternalEvidence::TypedReceiver => "typed-receiver",
            ExternalEvidence::ConstructedReceiver => "constructed-receiver",
            ExternalEvidence::CallResultReceiver => "call-result-receiver",
            ExternalEvidence::ImportedReceiver => "imported-receiver",
            ExternalEvidence::OperatorResultReceiver => "operator-result-receiver",
            ExternalEvidence::InheritedMember => "inherited-member",
            ExternalEvidence::LoadedLibraryReceiver => "loaded-library-receiver",
            ExternalEvidence::ChainHead => "chain-head",
            ExternalEvidence::NamePrefix => "name-prefix",
            ExternalEvidence::UndefinedInstance => "undefined-instance",
            ExternalEvidence::StdlibScreen => "stdlib-screen",
            ExternalEvidence::HarnessGlobal => "harness-global",
            ExternalEvidence::SqlApi => "sql-api",
            ExternalEvidence::SoleWildcard => "sole-wildcard",
            ExternalEvidence::None => "none",
        }
    }
}

/// What an [`ExternalUse`] records.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum ExternalUseKind {
    /// An import form the plugin's `imports` does not carry (dynamic
    /// `import()`, Kivy `#:import`, HCL `module` source, Proto `import`).
    Import,
    /// A foreign-function declaration (`DllImport`, `#[link]` block,
    /// `foreign import`, OCaml `external`, `bind(c)`).
    ForeignDecl,
    /// A call that spawns a program (`subprocess.run`, `exec.Command`).
    ProcessSpawn,
    /// A call that loads a native library (`dlopen`, `ctypes.CDLL`).
    LibraryLoad,
    /// A syscall instruction (`syscall`, `int 0x80`, `svc`).
    Syscall,
    /// A use of an external provider or package that is not a call
    /// (Terraform provider, Bazel repository, Nix fetcher, HDL library).
    Provider,
    /// A call whose qualifier the plugin does not record on its call
    /// site (Haskell `T.pack`): side-channel only.
    QualifiedCall,
    /// A type the file declares (`module` is its name). Not a use: it
    /// makes a qualifier naming that type internal, for the languages
    /// whose plugin records no declaration for it (a Rust `enum` with no
    /// `impl`).
    Declares,
    /// A name the file defines as a callable, passed as a plain argument
    /// to a call (`hub.register(on_tick)`): `module` is the passed name,
    /// `symbol` the callee's last identifier. Read with the call's own
    /// attribution: a call that leaves the tree hands the callable to that
    /// library ([`Library::handoffs`]).
    CallbackArg,
    /// A call into a library loaded at run time, through its handle
    /// (`lib.f()` after `lib = ctypes.CDLL("x")`), a lookup of a symbol
    /// by a literal name (`dlsym(h, "f")`), or the function pointer such
    /// a lookup returned. `module` is the library as written (empty when
    /// the load's argument is not a literal, `<self>` for the running
    /// process's own symbols), `symbol` the library's function, `alias`
    /// the handle as written, `form` the callee as written (`lib.f`,
    /// `dlsym`). Recorded by `cgg_lang::library_handles`.
    HandleCall,
}

/// A use of something outside the tree that the call graph does not
/// carry. Recorded only when the run asks for externals; never read by a
/// resolver.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ExternalUse {
    pub kind: ExternalUseKind,
    /// The module, library, program or provider as written.
    pub module: String,
    /// The symbol used (function, API), or empty.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub symbol: String,
    /// A local name the use binds, or empty.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub alias: String,
    /// The construct that produced it (`subprocess.run`, `DllImport`).
    pub form: String,
    pub site_line: u32,
    pub site_byte: u32,
}

/// One binding of a name the `--externals` pass may follow from a call
/// back to the value it holds (`conn = psycopg2.connect(…)`, `self._c =
/// httpx.AsyncClient()`, `private val ok = OkHttpClient()`, a field
/// declared `c *redis.Client`). Recorded only when the run asks for
/// externals, by `cgg_lang::receiver_bindings`; never read by a resolver.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReceiverBinding {
    /// The name bound, as one key: a plain name (`conn`), or `this.x` for
    /// a member of the enclosing type, whichever way it is written
    /// (`self.x`, `this.x`, `@x`, `$this->x`, a field declaration), or
    /// `this.m()` for what calling a TypeScript method declares it returns
    /// (`declared`). `this` itself is no binding but a scope, `byte` to
    /// `end_byte`, inside a JS/TS class: `value` `function` where `this`
    /// is another object, `class` where it is a nested class's.
    pub target: String,
    /// The value, whitespace-collapsed, every argument list written
    /// `(…)` and every index `[…]`; empty when the binding has none (a
    /// declaration, a destructuring, a loop variable).
    pub value: String,
    /// The declared type as written, or empty.
    pub declared: String,
    /// The simple name of the type a `this.x` member belongs to; for a
    /// plain name, the type whose body or method writes it; empty outside
    /// any type.
    pub owner: String,
    /// A declaration (`let`, `val`, a field, a typed local) rather than an
    /// assignment to a name declared elsewhere.
    pub decl: bool,
    pub line: u32,
    /// Where the binding is written: the start of the statement.
    pub byte: u32,
    /// Where it takes effect: the end of the statement. A name used
    /// before this byte is not this binding's (`x = x.next()`).
    pub end_byte: u32,
}

/// The whole report.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct ExternalsReport {
    pub schema: String,
    pub cgg_version: String,
    pub disclaimer: String,
    /// The kinds shown; every other kind is counted in `totals.withheld`.
    pub kinds: Vec<ExternalKind>,
    pub totals: ExternalTotals,
    /// What cgg could and could not attribute, per language.
    pub coverage: Vec<LanguageCoverage>,
    pub libraries: Vec<Library>,
    /// Sites with no evidence naming a library, grouped by language and
    /// called name. Present only when `unattributed` is shown.
    pub unattributed: Vec<UnattributedGroup>,
}

/// Run-level counts. Every external or stdlib call site is counted
/// exactly once, in `by_kind`.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ExternalTotals {
    pub sites: u64,
    pub by_kind: BTreeMap<String, u64>,
    pub libraries_by_kind: BTreeMap<String, u64>,
    /// Shown sites by attribution confidence.
    pub by_confidence: BTreeMap<String, u64>,
    /// Sites of kinds that were not selected.
    pub withheld: BTreeMap<String, u64>,
}

/// Per-language disclosure.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct LanguageCoverage {
    pub language: String,
    pub files: u64,
    /// Import records the plugin extracted, plus side-channel imports.
    pub imports: u64,
    pub sites: u64,
    /// Sites attributed to a library (any kind but unattributed).
    pub attributed: u64,
    pub unattributed: u64,
    /// Import and boundary forms the language reads, by name.
    pub forms: Vec<String>,
}

/// One library and everything that reaches it.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Library {
    /// `L0`, `L1`, … in report order; stable for one document.
    pub id: String,
    pub kind: ExternalKind,
    pub language: String,
    /// The distribution unit: crate, package, module root, program.
    pub name: String,
    /// The modules as written that normalized to `name`.
    pub modules: Vec<String>,
    pub imports: Vec<ImportSite>,
    pub symbols: Vec<SymbolUse>,
    /// In-tree callables that call it directly, most sites first.
    pub callers: Vec<CallerUse>,
    pub sites: Vec<ExternalSite>,
    /// Example branches, root first, ending at the boundary caller and
    /// then `library::symbol`.
    pub branches: Vec<Vec<String>>,
    /// In-tree callables passed as a value to one of its calls
    /// (`hub.register(on_tick)`): the library holds them and may call
    /// them, through code the graph does not carry.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub handoffs: Vec<Handoff>,
    /// Every import of it and every site calling it is test code (the
    /// file's or the caller's `test_role`).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub test_only: bool,
}

/// An in-tree callable handed to a library call as a value.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Handoff {
    /// The callable passed.
    pub callable: CallableId,
    pub qualified_name: String,
    /// The library call it was passed to, as attributed (`Hub.register`).
    pub symbol: String,
    pub path: String,
    pub line: u32,
}

/// Where a library is imported.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ImportSite {
    pub path: String,
    pub line: u32,
    pub module: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub alias: String,
}

/// A symbol of a library and how many sites call it.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SymbolUse {
    pub symbol: String,
    pub sites: u64,
}

/// A boundary caller.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct CallerUse {
    /// `None` for code outside any callable (a script's top level).
    pub callable: Option<CallableId>,
    pub qualified_name: String,
    pub path: String,
    pub line: u32,
    pub sites: u64,
}

/// One call site.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ExternalSite {
    pub caller: Option<CallableId>,
    pub caller_qualified_name: String,
    pub path: String,
    pub line: u32,
    pub symbol: String,
    pub evidence: ExternalEvidence,
    pub confidence: Confidence,
    /// What the SQL a `sql` site sends says.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sql: Option<SqlStatement>,
}

/// The SQL a `sql` site sends (`--externals`).
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SqlStatement {
    /// Each statement's first keyword, in order (`SELECT`, `CALL`;
    /// `FRAGMENT` for a query-builder fragment).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub verbs: Vec<String>,
    /// Procedures and user functions the text calls, `schema.name` when
    /// qualified; builtins and system procedures left out.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub procedures: Vec<String>,
    /// The text is built at run time.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub dynamic: bool,
    /// The run-time part names a parameter of the calling function.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub parameter: bool,
    /// The statement groups (`read`, `write`, `schema`, `proc`,
    /// `transaction`), canonical order: the text's, or, when the text
    /// names no statement, the group the API function's name fixes
    /// (`groups_inferred`).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub groups: Vec<SqlGroup>,
    /// `groups` came from the API function's name, not the SQL text.
    #[serde(
        default,
        rename = "groups_inferred",
        skip_serializing_if = "std::ops::Not::not"
    )]
    pub inferred: bool,
    /// The group the API function's name fixes when the text names
    /// statements outside it (the text wins).
    #[serde(
        default,
        rename = "conflicting_api_group",
        skip_serializing_if = "Option::is_none"
    )]
    pub conflict: Option<SqlGroup>,
}

/// Unattributed sites of one name in one language.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct UnattributedGroup {
    pub language: String,
    pub name: String,
    pub sites: u64,
    /// The first sites, in file order.
    pub sample: Vec<ExternalSite>,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn spec_parses_every_spelling() {
        assert_eq!(ExternalsSpec::parse("").unwrap(), ExternalsSpec::default());
        assert_eq!(ExternalsSpec::parse("all").unwrap(), ExternalsSpec::all());
        let s = ExternalsSpec::parse("process,third-party,process").unwrap();
        assert_eq!(
            s.kinds(),
            &[ExternalKind::ThirdParty, ExternalKind::Process]
        );
        assert!(ExternalsSpec::parse("thirdparty").is_err());
        let j: ExternalsSpec = serde_json::from_str("true").unwrap();
        assert_eq!(j, ExternalsSpec::default());
        let j: ExternalsSpec = serde_json::from_str(r#"["stdlib"]"#).unwrap();
        assert!(j.shows(ExternalKind::Stdlib) && !j.shows(ExternalKind::Process));
        let back = serde_json::to_string(&j).unwrap();
        assert_eq!(back, r#"["stdlib"]"#);
    }

    #[test]
    fn spec_selects_sql_groups() {
        let s = ExternalsSpec::parse("sql:write,sql:schema,process").unwrap();
        assert_eq!(s.kinds(), &[ExternalKind::Process, ExternalKind::Sql]);
        assert_eq!(s.sql_groups(), &[SqlGroup::Write, SqlGroup::Schema]);
        assert!(s.shows_sql(&[SqlGroup::Read, SqlGroup::Write]));
        assert!(!s.shows_sql(&[SqlGroup::Read]));
        assert!(!s.shows_sql(&[]));
        let back = serde_json::to_string(&s).unwrap();
        assert_eq!(back, r#"["process","sql:write","sql:schema"]"#);
        let again: ExternalsSpec = serde_json::from_str(&back).unwrap();
        assert_eq!(again, s);
        let every = ExternalsSpec::parse("sql:read,sql").unwrap();
        assert!(every.sql_groups().is_empty() && every.shows_sql(&[]));
        assert!(ExternalsSpec::default().shows_sql(&[]));
        assert!(ExternalsSpec::parse("sql:writes").is_err());
    }

    #[test]
    fn evidence_confidence_follows_the_ladder() {
        assert_eq!(
            ExternalEvidence::QualifiedImport.confidence(),
            Confidence::High
        );
        assert_eq!(ExternalEvidence::ChainHead.confidence(), Confidence::Medium);
        assert_eq!(
            ExternalEvidence::CallResultReceiver.confidence(),
            Confidence::Medium
        );
        assert_eq!(
            ExternalEvidence::CallResultReceiver.slug(),
            "call-result-receiver"
        );
        assert_eq!(ExternalEvidence::SoleWildcard.confidence(), Confidence::Low);
        assert_eq!(
            ExternalEvidence::LoadedLibraryReceiver.confidence(),
            Confidence::Medium
        );
        assert_eq!(
            ExternalEvidence::LoadedLibraryReceiver.slug(),
            "loaded-library-receiver"
        );
    }
}
