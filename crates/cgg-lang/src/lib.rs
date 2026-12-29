//! Language plugin trait, registry, detection, and parser pool.
//!
//! Task 3 landed detection and parser pooling. Task 4 adds the
//! [`LanguagePlugin::extract`] entry point through which each plugin
//! produces `FileFacts` from a parsed tree-sitter tree.

#![deny(missing_debug_implementations)]
#![warn(unreachable_pub)]
// `..Default::default()` on a fully-specified struct literal is
// intentional across the plugins: it is what keeps ~90 construction
// sites compiling unchanged when a new optional extraction signal is
// added to `DefRecord`. The lint is right that it has no effect
// *today* — the point is the day a field lands.
#![allow(clippy::needless_update)]

pub mod angularjs;
pub mod bridges;
pub mod c_units;
pub mod channels;
pub mod closure_names;
pub mod closure_types;
pub mod constructed_locals;
pub mod cs_project;
pub mod cs_values;
pub mod csharp_di;
pub mod deploy;
pub mod detect;
pub mod eex;
pub mod element_values;
pub mod embedded_sql;
pub mod erb;
pub mod externals;
pub mod factories;
pub mod foreign_symbols;
pub mod go_values;
pub mod graphql_ops;
pub mod grpc;
pub mod haml;
mod header_sniff;
pub mod html_sinks;
pub mod http;
mod http_mounts;
mod http_paths;
pub mod inversify;
pub mod jinja;
pub mod js_routers;
pub mod jsp;
pub mod jvm_config;
pub mod jvm_constants;
pub mod keyed_objects;
pub mod locals;
pub mod lombok;
pub mod member_aliases;
pub mod member_values;
pub mod notebook;
pub mod parser;
pub mod plugins;
pub mod property_reads;
pub mod py_values;
pub mod queues;
pub mod razor;
pub mod receiver;
pub mod receiver_bindings;
pub mod salesforce;
pub mod scala_patterns;
pub mod serverless_plugins;
pub mod shared_state;
pub mod spring;
pub mod sql_text;
pub mod ssm;
pub mod tree_files;
pub mod trpc;
mod ts_values;
pub mod value_copies;

use std::fmt;
use std::path::Path;

use cgg_core::{FileFacts, ids::FileId};

/// Per-run extraction switches, threaded rather than process-global.
///
/// Both values used to be `static`s in this module, set by the driver just
/// before the parallel phase. That was fine for a binary running one
/// analysis and exiting, and wrong for a library: two analyses in one
/// process wrote each other's switches, so `cgg::analyze` had to take a
/// process-wide lock for its whole duration to stop them. Passing them
/// instead removes the globals, the lock, and the reason a Python caller
/// could not use a thread pool.
///
/// Borrowed, not owned: one of these is built per run in `cgg::analyze` and
/// shared by every worker, so `extract` pays a pointer rather than a clone.
#[derive(Clone, Copy, Debug)]
pub struct ExtractCtx<'a> {
    /// Collect the extra signals only `--dead-code` consumes.
    ///
    /// Unreachable-statement detection and reflection capture are an extra
    /// tree walk per file: ~6% on Go and ~11% on JavaScript on the
    /// benchmark corpus, so an ordinary run must not pay for them.
    pub deadcode_signals: bool,

    /// Record value references that carry a receiver (Java method
    /// references, C# method groups) and the value positions added with
    /// them (Python `return f`, `yield f`, `@deco`, defaults, …).
    ///
    /// Their only consumers are `--reference-edges` and `--dead-code`
    /// (which turns reference edges on): an ordinary run drops every
    /// reference edge, so recording these there would only add audit
    /// noise and extraction time.
    pub reference_sites: bool,

    /// Record `--externals` side-channel facts (`FileFacts::external_uses`):
    /// foreign declarations, process spawns, library loads, syscalls and
    /// import forms `imports` does not carry. Off in an ordinary run, which
    /// pays nothing for them.
    pub externals: bool,
    /// Record attribute reads that could run a property getter
    /// (Python `sample_grid(voxel.feats, device=pipeline.device)`)
    /// plus the declarative type tables the property-edge pass reads:
    /// typed parameters and declared return types. The only consumer is
    /// `--property-edges`; an ordinary run neither captures these reads
    /// nor fills the tables, so its facts — and its graph — are
    /// untouched. Python only today.
    pub property_sites: bool,

    /// Registrar verbs contributed by user-authored framework rules,
    /// pre-lowercased.
    ///
    /// Argument capture is gated on the built-in verb list so an ordinary
    /// `foo(x)` costs nothing — measured on TypeORM, capturing
    /// unconditionally doubled the run and minted four thousand nodes for
    /// `describe('...', () => {})` blocks shaped exactly like a route
    /// registration and not one. A user rule naming a verb cgg does not
    /// ship would be inert under that gate, which is what this widens.
    extra_verbs: &'a std::collections::HashSet<String>,

    /// The user-authored framework rules themselves, for
    /// [`Self::is_user_registrar`].
    user_rules: &'a [cgg_core::frameworks::FrameworkRule],

    /// The language currently being extracted, or `""` for "any".
    ///
    /// A verb can only match a rule of its own language, so knowing it
    /// narrows the gate from the union of every rule in the table to the
    /// handful that could actually fire. Empty means the caller did not
    /// say, and the union is used — the conservative answer.
    language: &'a str,

    /// The file being extracted is test code
    /// (`cgg_core::classify_test_file`), so a test harness's verbs count
    /// as registrar verbs in it.
    test_file: bool,

    /// The file is a view template read as code (JSP, Razor, HAML, ERB
    /// rewrites): no call in it registers anything. A template's
    /// `scope(:field, key: :width)` or `match` is a view helper, never a
    /// route, so registrar capture is off for the whole file.
    template: bool,

    /// The `lombok.config` defaults in force for the file (`crate::lombok`):
    /// Lombok's own defaults when no config applies.
    lombok: Option<&'a crate::lombok::LombokConfig>,

    /// C++: the macros of this file that open and close namespaces, set
    /// only when the pipeline extracts it again for them
    /// (`plugins::cpp_ns_macros`).
    pub(crate) cpp_namespaces: &'a [plugins::cpp_ns_macros::NamespaceEvent],

    /// In-tree registrar wrappers this file may call (`addRoute` of
    /// `function addRoute(p, h) { app.get(p, h) }`), each with the
    /// registrar it forwards its callback to. A call of one is captured
    /// as a call of that registrar ([`ExtractCtx::wrapper_target`]).
    /// `None` on the first extraction of every file; set only when the
    /// pipeline re-extracts a file that calls a wrapper found in it.
    wrappers: Option<&'a WrapperCalls>,

    /// One file's memo of the module specifiers of evidence-gated
    /// registrar rules (`rules::registrars_need_mint_evidence`) that it
    /// quotes, filled on the first gated verb. Without it every such call
    /// scans the whole source again, which on a minified bundle with
    /// hundreds of `.register(…)` calls cost more than a second.
    mint_evidence: Option<&'a MintEvidence>,

    /// The files the walker admitted, for an extractor that reads a file
    /// other than the one it extracts (Angular's `templateUrl`, a package
    /// manifest, the markup beside a code-behind). `None` (`plain()`, a
    /// direct `extract` call) reads no other file.
    tree_files: Option<&'a TreeFiles>,
}

/// The verb a registrar gates on, lowercased. A rule may name the
/// receiver too (`ipcMain.handle`) so that the resolver can tell Electron
/// IPC from every other `.handle(…)`; the extraction gate sees only the
/// callee's last segment, so that is what it must be keyed on.
fn registrar_verb(v: &str) -> String {
    // `Agent:tools` gates on `Agent`; the slot is the matcher's business.
    let v = cgg_core::frameworks::split_registrar_slot(v).0;
    v.rsplit(['.', ':'])
        .next()
        .unwrap_or(v)
        .to_ascii_lowercase()
}

/// The built-in registrar verbs, lowercased once per process.
///
/// Still a global, and legitimately so: it is a cache of a compile-time
/// constant, identical for every run, not per-run state.
fn builtin_verbs() -> &'static std::collections::HashSet<String> {
    static SET: std::sync::OnceLock<std::collections::HashSet<String>> =
        std::sync::OnceLock::new();
    SET.get_or_init(|| {
        cgg_core::frameworks::rules::registrar_verbs()
            .iter()
            .map(|v| registrar_verb(v))
            .collect()
    })
}

/// The built-in verbs of one language, lowercased once per process.
///
/// `None` when the language has no registrar-bearing rule, which is the
/// cheapest possible answer: every call in such a file skips the gate.
fn builtin_verbs_for(
    language: &str,
) -> Option<&'static std::collections::HashSet<String>> {
    #[allow(clippy::type_complexity)]
    static BY_LANG: std::sync::OnceLock<
        std::collections::HashMap<&'static str, std::collections::HashSet<String>>,
    > = std::sync::OnceLock::new();
    BY_LANG
        .get_or_init(|| {
            let mut m: std::collections::HashMap<
                &'static str,
                std::collections::HashSet<String>,
            > = std::collections::HashMap::new();
            for spec in cgg_core::frameworks::rules::SPECS {
                // A test harness's verbs gate only test files
                // ([`builtin_harness_verbs_for`]).
                if spec.registrars.is_empty() || is_harness(spec) {
                    continue;
                }
                m.entry(spec.language)
                    .or_default()
                    .extend(spec.registrars.iter().map(|v| registrar_verb(v)));
            }
            m
        })
        .get(language)
}

/// Whether a rule's registrars are a test harness's block verbs.
fn is_harness(spec: &cgg_core::frameworks::rules::RuleSpec) -> bool {
    spec.kind == cgg_core::frameworks::TrustKind::Test
}

/// The test-harness verbs of one language (`describe`, `it`, `test`, …),
/// lowercased once per process.
///
/// Kept apart from [`builtin_verbs_for`] because they are the commonest
/// call names in a test suite and mean nothing outside one: a gate that
/// admitted them everywhere would capture `re.test(s)` in production code
/// and mint a handler per `describe` block of a tree no harness rule
/// covers. A file classified as test code admits them
/// ([`ExtractCtx::for_test_file`]).
fn builtin_harness_verbs_for(
    language: &str,
) -> Option<&'static std::collections::HashSet<String>> {
    #[allow(clippy::type_complexity)]
    static BY_LANG: std::sync::OnceLock<
        std::collections::HashMap<&'static str, std::collections::HashSet<String>>,
    > = std::sync::OnceLock::new();
    BY_LANG
        .get_or_init(|| {
            let mut m: std::collections::HashMap<
                &'static str,
                std::collections::HashSet<String>,
            > = std::collections::HashMap::new();
            for spec in cgg_core::frameworks::rules::SPECS {
                if spec.registrars.is_empty() || !is_harness(spec) {
                    continue;
                }
                m.entry(spec.language)
                    .or_default()
                    .extend(spec.registrars.iter().map(|v| registrar_verb(v)));
            }
            m
        })
        .get(language)
}

/// Whether the call `context` is written the way a test harness's verbs
/// are: bare or chained off another of them (`it`, `describe.only`), or
/// through a harness receiver (`t.test`, `QUnit.test`, `Deno.test`).
/// `re.test(s)` and `router.beforeEach(g)` are not.
pub fn written_as_harness_call(language: &str, context: &str) -> bool {
    let Some(verbs) = builtin_harness_verbs_for(language) else {
        return false;
    };
    // A modifier (`each`, `skipIf`) is never the first verb: bare
    // `each(xs, f)` is lodash's.
    let mut segs = context.split('.').map(str::trim).peekable();
    let js = matches!(language, "javascript" | "typescript");
    if js
        && segs
            .peek()
            .is_some_and(|s| cgg_core::frameworks::rules::HARNESS_RECEIVERS.contains(s))
        && context.contains('.')
    {
        segs.next();
    } else if js
        && segs.peek().is_some_and(|s| {
            cgg_core::frameworks::rules::HARNESS_CHAINED_ONLY.contains(s)
        })
    {
        return false;
    }
    segs.all(|seg| {
        verbs.contains(seg)
            || (seg.bytes().any(|b| b.is_ascii_uppercase())
                && verbs.contains(&seg.to_ascii_lowercase()))
    })
}

/// The receiver-qualified registrars of one language (`lambda.run`),
/// lowercased, with every unqualified verb of the language beside them.
fn builtin_registrar_paths_for(
    language: &str,
) -> Option<&'static (Vec<String>, std::collections::HashSet<String>)> {
    #[allow(clippy::type_complexity)]
    static BY_LANG: std::sync::OnceLock<
        std::collections::HashMap<
            &'static str,
            (Vec<String>, std::collections::HashSet<String>),
        >,
    > = std::sync::OnceLock::new();
    BY_LANG
        .get_or_init(|| {
            let mut m: std::collections::HashMap<
                &'static str,
                (Vec<String>, std::collections::HashSet<String>),
            > = std::collections::HashMap::new();
            for spec in cgg_core::frameworks::rules::SPECS {
                if spec.registrars.is_empty() || is_harness(spec) {
                    continue;
                }
                let e = m.entry(spec.language).or_default();
                for v in spec.registrars {
                    let v = cgg_core::frameworks::split_registrar_slot(v).0;
                    if v.contains(['.', ':']) {
                        e.0.push(v.to_ascii_lowercase());
                    } else {
                        e.1.insert(v.to_ascii_lowercase());
                    }
                }
            }
            for e in m.values_mut() {
                e.0.sort();
                e.0.dedup();
            }
            m
        })
        .get(language)
}

/// Per language, the registrar verbs (lowercased) that every non-harness
/// rule naming them takes only bare (`rules::registrar_qualifiers` of
/// exactly `[""]`).
fn builtin_bare_only_verbs_for(
    language: &str,
) -> Option<&'static std::collections::HashSet<String>> {
    static BY_LANG: std::sync::OnceLock<
        std::collections::HashMap<&'static str, std::collections::HashSet<String>>,
    > = std::sync::OnceLock::new();
    BY_LANG
        .get_or_init(|| {
            use std::collections::{HashMap, HashSet};
            let mut bare: HashMap<&'static str, HashSet<String>> = HashMap::new();
            let mut other: HashMap<&'static str, HashSet<String>> = HashMap::new();
            for spec in cgg_core::frameworks::rules::SPECS {
                if spec.registrars.is_empty() || is_harness(spec) {
                    continue;
                }
                let only_bare = cgg_core::frameworks::rules::registrar_qualifiers(
                    spec.id,
                    spec.language,
                )
                .is_some_and(|q| q == [""]);
                let into = if only_bare { &mut bare } else { &mut other };
                for v in spec.registrars {
                    let v = cgg_core::frameworks::split_registrar_slot(v).0;
                    into.entry(spec.language)
                        .or_default()
                        .insert(v.to_ascii_lowercase());
                }
            }
            for (lang, set) in bare.iter_mut() {
                if let Some(o) = other.get(lang) {
                    set.retain(|v| !o.contains(v));
                }
            }
            bare
        })
        .get(language)
}

/// [`cgg_core::ViewRef::kind`] of a registrar wrapper: a module-level
/// function (`name`) or a method (`Owner::name`) that hands one of its parameters to the registrar
/// `detail` (`function addRoute(p, h) { app.get(p, h) }`). The pipeline
/// re-extracts the files calling one, with the wrapper read as that
/// registrar ([`ExtractCtx::wrapper_target`]).
pub const REGISTRAR_WRAPPER_KIND: &str = "registrar-wrapper";

/// [`cgg_core::ViewRef::kind`] of a call read as a registrar's because it
/// calls a wrapper: `name` is the registrar, `detail` `<end byte>:<site>`
/// with the [`WrapperTarget::site`]. Whether that registrar is some
/// rule's is judged there, never in the calling file.
pub const WRAPPER_SITE_KIND: &str = "registrar-wrapper-site";

/// [`cgg_core::ViewRef::kind`] of a registration whose route is written as
/// a constant (`name`, as written: `routes.Users`). `detail` is the
/// call's end byte, its callee, and the value when this file declares the
/// constant, one per line. The pipeline reads the others from the files
/// declaring them ([`route_constant_in`]).
pub const ROUTE_CONSTANT_KIND: &str = "route-constant";

/// [`cgg_core::ViewRef::kind`] of one route a Rails, Phoenix or Plug
/// router draws: `name` the controller path (`admin/posts`) or module, and
/// in `detail` the `rule`, `verb`, `path`, `action` and the last line of
/// the call's arguments (`end`). A route served by nothing the tree names
/// has an empty `name`.
pub const ROUTE_KIND: &str = "router-route";

/// [`cgg_core::ViewRef::kind`] of what keeps a Rails routes file from being
/// read whole: `name` a macro the DSL does not have (its routes are known
/// only if no method of the tree has that name), `draw:x` for the file
/// `config/routes/x.rb` it loads, empty where a route is computed. `detail` lists the names written in it, one per line.
pub const ROUTE_UNREAD_KIND: &str = "router-unread";

/// [`cgg_core::ViewRef::kind`] of a Ruby `module` by its full name.
pub const RUBY_MODULE_KIND: &str = "ruby-module";

/// [`cgg_core::ViewRef::kind`] of a constant a Ruby file mixes in
/// (`include`, `extend`, `prepend`, with or without a receiver) or derives
/// a class from: `name` as written, `detail` `mixin` or `super`, then the
/// enclosing modules on the next line.
pub const RUBY_ANCESTOR_KIND: &str = "ruby-ancestor";

/// [`cgg_core::ViewRef::kind`] of a method a Ruby class or module makes
/// public (`public :edit`) and the file does not define there: it is
/// inherited, or defined where the class is opened elsewhere.
pub const RUBY_PUBLISHED_KIND: &str = "ruby-published";

/// [`cgg_core::ViewRef::kind`] of a gem a `Gemfile` or `.gemspec`
/// declares: Bundler requires it, so no source file has to.
pub const GEM_KIND: &str = "gem-dependency";

/// `ViewRef::kind` of a method written in a JS/TS object literal under a
/// key a rule reads (`rules::OBJECT_MEMBERS`): `name` the member,
/// `site_byte` its definition's first byte, `detail` one line per object
/// around it, innermost first, `<key the object is the value of>\t<its
/// own keys, comma-separated>`; the outermost object of a variable has
/// the variable's name as its key, prefixed `=`.
pub const OBJECT_MEMBER_KIND: &str = "object-member";

/// `ViewRef::kind` of the actions a chained `only`, `except` or `apiOnly`
/// leaves a JS/TS `router.resource(…)`: `name` that verb, `site_byte` the
/// first byte of the `resource` call's arguments, `detail` their end, then
/// the actions named, one a line.
pub const RESOURCE_ACTIONS_KIND: &str = "resource-actions";

/// The URL path the constant `name` holds in `text`, as a member of the
/// object `owner` when it is one (`ROUTES` of `ROUTES.users`).
pub fn route_constant_in(text: &str, owner: Option<&str>, name: &str) -> Option<String> {
    let value = channels::string_constant(text, name)
        .or_else(|| channels::object_constant(text, owner?, name))?;
    value.starts_with('/').then_some(value)
}

/// The URL or URL path the module `text` gives the constant a client's
/// requests start at, as [`route_constant_in`] finds it, `{}` standing for
/// each part the file does not write; a default
/// (`process.env.API || "http://localhost/api"`) counts.
pub fn base_constant_in(
    language: &str,
    text: &str,
    owner: Option<&str>,
    name: &str,
) -> Option<String> {
    let constants = http_paths::Constants::new(language, text, &[]);
    if language == "python" {
        return constants.base(name, 0);
    }
    channels::string_constant(text, name)
        .or_else(|| channels::object_constant(text, owner?, name))
        .or_else(|| constants.base(name, text.len()))
        .filter(|v| v.starts_with('/') || v.contains("://"))
}

/// What a call of a registrar wrapper stands for.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct WrapperTarget {
    /// The registrar call's callee, as the wrapper writes it.
    pub registrar: String,
    /// Where the wrapper calls it, as `<byte>:<path>`.
    pub site: String,
}

/// The registrar wrappers one file calls.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct WrapperCalls {
    /// Module-level functions, by name.
    pub by_name: std::collections::HashMap<String, WrapperTarget>,
    /// Methods, by the start byte and the method name of each call: the
    /// calls of one chain (`svc.put(d).then(f)`) all start at one byte.
    pub by_site: std::collections::HashMap<(u32, String), WrapperTarget>,
}

impl WrapperCalls {
    pub fn is_empty(&self) -> bool {
        self.by_name.is_empty() && self.by_site.is_empty()
    }
}

/// A shared empty set, so [`ExtractCtx::plain`] allocates nothing.
fn no_extra_verbs() -> &'static std::collections::HashSet<String> {
    static EMPTY: std::sync::OnceLock<std::collections::HashSet<String>> =
        std::sync::OnceLock::new();
    EMPTY.get_or_init(std::collections::HashSet::new)
}

impl<'a> ExtractCtx<'a> {
    /// Context for a run with user framework rules.
    pub fn new(
        deadcode_signals: bool,
        extra_verbs: &'a std::collections::HashSet<String>,
    ) -> Self {
        Self {
            deadcode_signals,
            reference_sites: false,
            externals: false,
            property_sites: false,
            extra_verbs,
            user_rules: &[],
            language: "",
            test_file: false,
            template: false,
            lombok: None,
            wrappers: None,
            cpp_namespaces: &[],
            tree_files: None,
            mint_evidence: None,
        }
    }

    /// The same context, knowing the user's framework rules.
    #[must_use]
    pub fn with_user_rules(
        self,
        user_rules: &'a [cgg_core::frameworks::FrameworkRule],
    ) -> Self {
        Self { user_rules, ..self }
    }

    /// Whether a user rule of this file's language registers handlers
    /// through a call written `context`: its verb, and its receiver where
    /// the rule writes one. A plugin that mints closures for user rules
    /// only asks this, so a rule of another language changes nothing.
    pub fn is_user_registrar(&self, context: &str) -> bool {
        if self.user_rules.is_empty() || self.template {
            return false;
        }
        let context = context.to_ascii_lowercase();
        self.user_rules
            .iter()
            .filter(|r| r.language == self.language)
            .flat_map(|r| &r.registrars)
            .any(|v| {
                let v = cgg_core::frameworks::split_registrar_slot(v)
                    .0
                    .to_ascii_lowercase();
                context
                    .strip_suffix(v.as_str())
                    .is_some_and(|head| head.is_empty() || head.ends_with(['.', ':']))
            })
    }

    /// The same context, recording receiver-carrying value references
    /// (see [`ExtractCtx::reference_sites`]).
    #[must_use]
    pub fn with_reference_sites(self, on: bool) -> Self {
        Self {
            reference_sites: on,
            ..self
        }
    }

    /// The same context, recording `--externals` side-channel facts (see
    /// [`ExtractCtx::externals`]).
    #[must_use]
    pub fn with_externals(self, on: bool) -> Self {
        Self {
            externals: on,
            ..self
        }
    }

    /// The same context, recording property-read candidates and the
    /// declarative type tables they resolve through (see
    /// [`ExtractCtx::property_sites`]).
    #[must_use]
    pub fn with_property_sites(self, on: bool) -> Self {
        Self {
            property_sites: on,
            ..self
        }
    }

    /// The same context, narrowed to one language's registrar verbs.
    ///
    /// Called once per file by the pipeline, which knows the language the
    /// generic constructor does not. Copies two pointers and a bool.
    #[must_use]
    pub fn for_language(self, language: &'a str) -> Self {
        Self { language, ..self }
    }

    /// The same context for a file that is (or is not) test code: in one,
    /// the language's test-harness verbs gate like registrar verbs, so
    /// `it('adds', () => …)` hands its callback to the harness rule.
    #[must_use]
    pub fn for_test_file(self, test_file: bool) -> Self {
        Self { test_file, ..self }
    }

    /// The same context with a file's `lombok.config` defaults.
    #[must_use]
    pub fn for_lombok(self, lombok: Option<&'a crate::lombok::LombokConfig>) -> Self {
        Self { lombok, ..self }
    }

    /// The same context, reading other files only among the walked ones
    /// (see [`TreeFiles`]).
    #[must_use]
    pub fn with_tree_files(self, tree_files: &'a TreeFiles) -> Self {
        Self {
            tree_files: Some(tree_files),
            ..self
        }
    }

    /// The walked files an extractor may read besides its own file.
    pub fn tree_files(&self) -> Option<&'a TreeFiles> {
        self.tree_files
    }

    /// The same context with one file's mint-evidence memo (see the
    /// `mint_evidence` field).
    #[must_use]
    pub fn for_mint_evidence(self, mint_evidence: Option<&'a MintEvidence>) -> Self {
        Self {
            mint_evidence,
            ..self
        }
    }

    /// The per-file memo [`Self::for_mint_evidence`] set, if any.
    pub(crate) fn mint_evidence(&self) -> Option<&'a MintEvidence> {
        self.mint_evidence
    }

    /// The same context with the namespaces a C++ file's macros open.
    #[must_use]
    pub fn for_cpp_namespaces(
        self,
        cpp_namespaces: &'a [plugins::cpp_ns_macros::NamespaceEvent],
    ) -> Self {
        Self {
            cpp_namespaces,
            ..self
        }
    }

    /// The same context with the registrar wrappers a file calls (see the
    /// `wrappers` field).
    #[must_use]
    pub fn for_wrappers(self, wrappers: Option<&'a WrapperCalls>) -> Self {
        Self { wrappers, ..self }
    }

    /// The registrar the call at byte `at`, written as `callee`, forwards
    /// to when it calls an in-tree registrar wrapper: a method the pipeline
    /// matched at that very site, or a function named bare (`addRoute`) or
    /// through one module or package qualifier (`routes.addRoute`), never
    /// through `this`/`self`.
    pub fn wrapper_target(&self, callee: &str, at: u32) -> Option<&'a WrapperTarget> {
        let w = self.wrappers?;
        if !w.by_site.is_empty() {
            let method = callee.rsplit(['.', ')']).next().unwrap_or(callee);
            if let Some(t) = w.by_site.get(&(at, method.to_string())) {
                return Some(t);
            }
        }
        let (head, name) = match callee.rsplit_once('.') {
            Some((h, n)) => (Some(h), n),
            None => (None, callee),
        };
        if head.is_some_and(|h| {
            h.is_empty()
                || h.contains(['.', '(', ' '])
                || matches!(h, "this" | "self")
                // `router.get(…)` beside an in-tree `get(p, h)` is the
                // router's.
                || self.is_registrar_verb(name)
        }) {
            return None;
        }
        w.by_name.get(name)
    }

    /// The registrar's callee of [`Self::wrapper_target`].
    pub fn wrapper_registrar(&self, callee: &str, at: u32) -> Option<&'a str> {
        self.wrapper_target(callee, at)
            .map(|t| t.registrar.as_str())
    }

    /// The file's `lombok.config` defaults (Lombok's own when none).
    pub fn lombok(&self) -> &crate::lombok::LombokConfig {
        static DEFAULT: std::sync::OnceLock<crate::lombok::LombokConfig> =
            std::sync::OnceLock::new();
        self.lombok
            .unwrap_or_else(|| DEFAULT.get_or_init(Default::default))
    }

    /// The same context for a view template (see the `template` field):
    /// no registrar verbs at all.
    #[must_use]
    pub fn for_template(self, template: bool) -> Self {
        Self { template, ..self }
    }

    /// Whether the file is a view template ([`Self::for_template`]).
    pub(crate) fn is_template(&self) -> bool {
        self.template
    }

    /// Whether a call written as `context` (`Lambda.run`, `app.get`) is a
    /// registration some rule of this language names *with its receiver*
    /// when it names one.
    ///
    /// [`Self::is_registrar_verb`] gates on the callee's last segment only,
    /// which is right for argument capture: the rule engine still checks
    /// the receiver. A plugin that would *mint a callable* for a closure
    /// handed to the call needs the stricter answer, or every
    /// `MainActor.run { … }` becomes a handler because some rule
    /// registers `Lambda.run`.
    pub fn is_registrar_context(&self, context: &str) -> bool {
        if self.template {
            return false;
        }
        let verb = context.rsplit(['.', ':']).next().unwrap_or(context);
        if !self.is_registrar_verb(verb) {
            return false;
        }
        let lower = context.to_ascii_lowercase();
        let verb = verb.to_ascii_lowercase();
        if self.extra_verbs.contains(&verb)
            || (self.test_file
                && builtin_harness_verbs_for(self.language)
                    .is_some_and(|s| s.contains(&verb)))
        {
            return true;
        }
        let Some((paths, bare)) = builtin_registrar_paths_for(self.language) else {
            // Unscoped context: the per-language tables do not apply.
            return self.language.is_empty();
        };
        bare.contains(&verb)
            || paths.iter().any(|p| {
                lower == *p
                    || lower
                        .strip_suffix(p.as_str())
                        .is_some_and(|head| head.ends_with(['.', ':']))
            })
    }

    /// Whether a file with these imports may hold a bare registrar call
    /// of a rule whose verbs are bare-only (Ktor's `get("/x") { … }`):
    /// true when the language has no such rule, else only in a file
    /// importing one of their `detect` prefixes. Bare `on { … }`
    /// (mockito-kotlin) or `post { … }` (Android `View.post`) elsewhere
    /// is no registration, and minting its closure would move its calls
    /// off their caller.
    pub fn bare_registrars_allowed(&self, imports: &[cgg_core::ImportRecord]) -> bool {
        // Asked at every bare call: the table is read once per language.
        type Prefixes = std::collections::HashMap<&'static str, Vec<&'static str>>;
        static BARE_ONLY: std::sync::OnceLock<Prefixes> = std::sync::OnceLock::new();
        let bare_only = BARE_ONLY.get_or_init(|| {
            let mut out = Prefixes::new();
            for spec in cgg_core::frameworks::rules::SPECS {
                if cgg_core::frameworks::rules::registrars_bare_only(
                    spec.id,
                    spec.language,
                ) {
                    out.entry(spec.language).or_default().extend(spec.detect);
                }
            }
            out
        });
        bare_only.get(self.language).is_none_or(|prefixes| {
            imports
                .iter()
                .any(|i| prefixes.iter().any(|d| i.path.starts_with(d)))
        })
    }

    /// Whether `context` names a verb that the language's rules write only
    /// receiver-qualified (`app.entity`, never a bare `entity`) through a
    /// receiver none of them writes: `schema.Entity(…)` is not Durable
    /// Functions' `df.app.entity(…)`. A user verb, a bare form of the
    /// verb in any rule, or a test harness's verb in a test file admits it.
    pub fn verb_needs_its_receiver(&self, context: &str) -> bool {
        let Some((paths, bare)) = builtin_registrar_paths_for(self.language) else {
            return false;
        };
        let verb = context
            .rsplit(['.', ':'])
            .next()
            .unwrap_or(context)
            .to_ascii_lowercase();
        // In a test file a harness's hook is a harness's, whatever else the
        // language's rules qualify (`router.beforeEach`).
        let harness = self.test_file
            && builtin_harness_verbs_for(self.language)
                .is_some_and(|s| s.contains(&verb));
        if bare.contains(&verb) || self.extra_verbs.contains(&verb) || harness {
            return false;
        }
        let tail = |p: &String| {
            p.strip_suffix(verb.as_str())
                .is_some_and(|head| head.ends_with(['.', ':']))
        };
        if !paths.iter().any(tail) {
            return false;
        }
        let lower = context.to_ascii_lowercase();
        !paths.iter().any(|p| {
            lower == *p
                || lower
                    .strip_suffix(p.as_str())
                    .is_some_and(|head| head.ends_with(['.', ':']))
        })
    }

    /// Whether `context`, a call written through a receiver, matches a
    /// receiver-qualified registrar some rule of the language writes
    /// (`app.get`, `Lambda.run`), never a bare verb alone.
    pub fn is_registrar_path(&self, context: &str) -> bool {
        if self.template || !self.is_registrar_context(context) {
            return false;
        }
        let lower = context.to_ascii_lowercase();
        let verb = context
            .rsplit(['.', ':'])
            .next()
            .unwrap_or(context)
            .to_ascii_lowercase();
        if self.extra_verbs.contains(&verb) {
            return true;
        }
        builtin_registrar_paths_for(self.language).is_some_and(|(paths, _)| {
            paths.iter().any(|p| {
                lower == *p
                    || lower
                        .strip_suffix(p.as_str())
                        .is_some_and(|head| head.ends_with(['.', ':']))
            })
        })
    }

    /// An ordinary run: no dead-code signals, no user rules.
    ///
    /// What the plugin tests use, and the default for anyone calling
    /// `extract` directly.
    pub fn plain() -> ExtractCtx<'static> {
        ExtractCtx {
            deadcode_signals: false,
            reference_sites: false,
            externals: false,
            property_sites: false,
            extra_verbs: no_extra_verbs(),
            user_rules: &[],
            language: "",
            test_file: false,
            template: false,
            lombok: None,
            wrappers: None,
            cpp_namespaces: &[],
            tree_files: None,
            mint_evidence: None,
        }
    }

    /// Whether a call's verb could ever be matched by a framework rule.
    ///
    /// Runs once per call site in every file, and misses for nearly all of
    /// them, so the miss path must not allocate: probe the borrowed string
    /// and only build a lowercased copy when the verb actually contains an
    /// uppercase byte (Go's `GET`, NestJS's `Get`). An unconditional
    /// `to_ascii_lowercase()` here allocated per call site and gave back
    /// everything the set lookup won.
    ///
    /// A set, not a linear scan: the built-in list grew from ~30 to 157
    /// verbs, which turned this into O(call sites x 157) string compares
    /// and showed up as a ~25% extraction regression.
    #[inline]
    pub fn is_registrar_verb(&self, verb: &str) -> bool {
        if verb.is_empty() || self.template {
            return false;
        }
        // Narrowed to this file's language when the caller named one.
        // A language with no registrar-bearing rule can only match a
        // user verb, and most calls in every other language stop here
        // instead of probing the union of the whole table.
        let builtin = if self.language.is_empty() {
            builtin_verbs()
        } else {
            match builtin_verbs_for(self.language) {
                Some(set) => set,
                None => {
                    return (self.test_file && self.is_harness_verb(verb))
                        || (!self.extra_verbs.is_empty()
                            && (self.extra_verbs.contains(verb)
                                || self
                                    .extra_verbs
                                    .contains(&verb.to_ascii_lowercase())));
                }
            }
        };
        if builtin.contains(verb) {
            return true;
        }
        if self.test_file && self.is_harness_verb(verb) {
            return true;
        }
        // `is_empty` first: the overwhelmingly common case is no user rules,
        // and a length check beats hashing the verb a second time.
        if !self.extra_verbs.is_empty() && self.extra_verbs.contains(verb) {
            return true;
        }
        if verb.bytes().any(|b| b.is_ascii_uppercase()) {
            let lower = verb.to_ascii_lowercase();
            return builtin.contains(&lower)
                || (!self.extra_verbs.is_empty() && self.extra_verbs.contains(&lower));
        }
        false
    }

    /// Whether `context`, a call written through a receiver (`fs.watch`),
    /// names a JS/TS verb every rule naming it takes only bare
    /// (`rules::registrar_qualifiers` of `[""]`: Vue's `watch(…)`,
    /// Nitro's `defineEventHandler(…)`). Such a call registers nothing,
    /// and minting its closure would move its calls off their caller. A
    /// user verb admits it as before.
    pub fn verb_is_bare_only(&self, context: &str) -> bool {
        if !matches!(self.language, "javascript" | "typescript") {
            return false;
        }
        let verb = context.rsplit(['.', ':']).next().unwrap_or(context);
        if verb.len() == context.len() {
            return false;
        }
        let lower = verb.to_ascii_lowercase();
        if self.extra_verbs.contains(&lower) || self.extra_verbs.contains(verb) {
            return false;
        }
        builtin_bare_only_verbs_for(self.language).is_some_and(|s| s.contains(&lower))
    }

    /// Whether a bare call of a [`Self::verb_is_bare_only`] verb (`watch(…)`,
    /// `onMount(…)`, `defineEventHandler(…)`) may mint its closure in
    /// this file: only where a rule naming the verb has its evidence —
    /// an import under one of its `detect` prefixes, or a path its
    /// `detect_paths` or registration directories name (a Svelte 5
    /// `*.svelte.js` module, Nitro's auto-importing `server/api/`). A
    /// gulpfile's `watch('src', () => …)` registers nothing. Every other
    /// verb is admitted.
    pub fn bare_only_verb_admitted(
        &self,
        verb: &str,
        imports: &[cgg_core::ImportRecord],
        path: &std::path::Path,
    ) -> bool {
        let lower = verb.to_ascii_lowercase();
        if !matches!(self.language, "javascript" | "typescript")
            || self.extra_verbs.contains(&lower)
            || !builtin_bare_only_verbs_for(self.language)
                .is_some_and(|s| s.contains(&lower))
        {
            return true;
        }
        let slashed = format!("/{}", path.to_string_lossy().replace('\\', "/"));
        let path_names = |marker: &str| {
            if let Some(ext) = marker.strip_prefix('*') {
                slashed.ends_with(ext)
            } else if marker.ends_with('/') {
                slashed.contains(&format!("/{marker}"))
            } else {
                slashed.ends_with(&format!("/{marker}"))
            }
        };
        cgg_core::frameworks::rules::SPECS.iter().any(|spec| {
            spec.language == self.language
                && spec.registrars.iter().any(|v| {
                    cgg_core::frameworks::split_registrar_slot(v)
                        .0
                        .eq_ignore_ascii_case(verb)
                })
                && (imports.iter().any(|i| {
                    spec.detect.iter().any(|d| {
                        let d = d.trim_end_matches('/');
                        i.path == d
                            || i.path.strip_prefix(d).is_some_and(|r| r.starts_with('/'))
                    })
                }) || spec.detect_paths.iter().any(|m| path_names(m))
                    || cgg_core::frameworks::rules::registrar_paths_for(
                        spec.id,
                        spec.language,
                    )
                    .iter()
                    .any(|m| path_names(m)))
        })
    }

    /// Whether `verb` gates only as a test-harness verb here: this is a
    /// test file and no route rule or user rule of the language names it.
    pub fn is_harness_only_verb(&self, verb: &str) -> bool {
        if !self.test_file || !self.is_harness_verb(verb) {
            return false;
        }
        let lower = verb.to_ascii_lowercase();
        let routed = builtin_verbs_for(self.language).is_some_and(|s| s.contains(&lower));
        !routed && !self.extra_verbs.contains(&lower) && !self.extra_verbs.contains(verb)
    }

    /// Whether `verb` is one of this language's test-harness verbs.
    pub fn is_harness_verb(&self, verb: &str) -> bool {
        let Some(set) = builtin_harness_verbs_for(self.language) else {
            return false;
        };
        set.contains(verb)
            || (verb.bytes().any(|b| b.is_ascii_uppercase())
                && set.contains(&verb.to_ascii_lowercase()))
    }
}

pub use cgg_core as core;
pub use detect::{DetectResult, DetectVerdict, LanguageDetector};
pub use parser::{ParseOutcome, ParserPool, exceeds_depth};
pub use tree_files::TreeFiles;

/// A line longer than this marks a minified or bundled file (WS14). The
/// pipeline collects no parameter/local scope evidence for one, so a
/// plugin records no bare value-position name in one either: without
/// scope evidence its reused short names cannot be told from functions.
pub const MINIFIED_LINE_BYTES: usize = 2000;

/// How deep a file may nest. The driver skips a deeper syntax tree, and a
/// plugin that reads the source without one stops at blocks, brackets or
/// local names nested past it (`FileFacts::too_deep`): what is kept per
/// level would otherwise grow with the square of a hostile file's size.
pub const MAX_NESTING: usize = 4000;

/// One file's extraction scope for whole-source lookups the registrar
/// code repeats per call: the string constant a route names
/// (`r.GET(usersPath, h)`). Without it every `client.Get(ctx, id)` in a
/// generated Go file scanned the whole file again for a constant `ctx`.
///
/// [`enter_file`] pushes a fresh memo on this thread and the guard pops it,
/// so a file whose extraction runs nested inside another's on one thread
/// (rayon work stealing) gets its own. With no scope open every lookup
/// computes afresh.
#[derive(Debug)]
pub struct FileScope(());

thread_local! {
    static ROUTE_CONSTANTS: std::cell::RefCell<
        Vec<std::collections::HashMap<String, Option<String>>>,
    > = const { std::cell::RefCell::new(Vec::new()) };
}

/// Open a [`FileScope`] for one file's `extract`; drop it when done.
#[must_use]
pub fn enter_file() -> FileScope {
    ROUTE_CONSTANTS.with(|s| s.borrow_mut().push(std::collections::HashMap::new()));
    FileScope(())
}

impl Drop for FileScope {
    fn drop(&mut self) {
        ROUTE_CONSTANTS.with(|s| {
            s.borrow_mut().pop();
        });
    }
}

/// `compute()` for the constant `name`, memoised in the innermost open
/// [`FileScope`] of this thread.
pub(crate) fn route_constant(
    name: &str,
    compute: impl FnOnce() -> Option<String>,
) -> Option<String> {
    let hit = ROUTE_CONSTANTS.with(|s| s.borrow().last().map(|m| m.get(name).cloned()));
    match hit {
        None => compute(),
        Some(Some(v)) => v,
        Some(None) => {
            let v = compute();
            ROUTE_CONSTANTS.with(|s| {
                if let Some(m) = s.borrow_mut().last_mut() {
                    m.insert(name.to_string(), v.clone());
                }
            });
            v
        }
    }
}

/// A per-file memo for [`ExtractCtx::for_mint_evidence`]: build one
/// (`MintEvidence::new()`) for each file extracted, never share one
/// between files.
pub type MintEvidence = std::sync::OnceLock<Vec<&'static str>>;

/// A test of a node's kind, answered by kind id.
///
/// `Node::kind` measures and UTF-8-validates the name's C string on every
/// call, and a walk that asks it of every node of a file pays that per
/// node. A public kind id names exactly the kind `Node::kind` returns, so
/// a table of `test` over the grammar's ids answers what the name test
/// did; an id past the table (`ERROR` and its repeat) asks `test` itself.
pub(crate) struct KindTable {
    table: Vec<bool>,
    test: fn(&str) -> bool,
}

impl KindTable {
    pub(crate) fn new(language: &tree_sitter::Language, test: fn(&str) -> bool) -> Self {
        let table = (0..language.node_kind_count())
            .map(|id| test(language.node_kind_for_id(id as u16).unwrap_or("")))
            .collect();
        KindTable { table, test }
    }

    pub(crate) fn has(&self, node: tree_sitter::Node<'_>) -> bool {
        match self.table.get(node.kind_id() as usize) {
            Some(&b) => b,
            None => (self.test)(node.kind()),
        }
    }
}

/// The kind and field names of a grammar, for a walk that asks them of every
/// node: [`KindTable`] for any kind, and each field name's search of the
/// grammar's made once.
pub(crate) struct Grammar {
    kinds: Vec<&'static str>,
    /// The fields by [`Grammar::slot`] of their names.
    fields: Vec<Vec<(&'static str, u16)>>,
}

impl Grammar {
    const SLOTS: usize = 128;

    pub(crate) fn new(language: &tree_sitter::Language) -> Self {
        let kinds = (0..language.node_kind_count())
            .map(|id| language.node_kind_for_id(id as u16).unwrap_or(""))
            .collect();
        let mut fields = vec![Vec::new(); Self::SLOTS];
        // Field ids start at 1.
        for id in 1..=language.field_count() as u16 {
            if let Some(name) = language.field_name_for_id(id) {
                fields[Self::slot(name)].push((name, id));
            }
        }
        Grammar { kinds, fields }
    }

    fn slot(name: &str) -> usize {
        let b = name.as_bytes();
        let ends = b.first().zip(b.last());
        let (first, last) = ends.map_or((0, 0), |(f, l)| (*f as usize, *l as usize));
        (first * 5 + last * 11 + b.len() * 23) % Self::SLOTS
    }

    /// `node.kind()`.
    pub(crate) fn kind(&self, node: tree_sitter::Node<'_>) -> &'static str {
        match self.kinds.get(node.kind_id() as usize) {
            Some(k) => k,
            None => node.kind(),
        }
    }

    /// `node.child_by_field_name(name)`.
    pub(crate) fn field<'t>(
        &self,
        node: tree_sitter::Node<'t>,
        name: &str,
    ) -> Option<tree_sitter::Node<'t>> {
        let (_, id) = self.fields[Self::slot(name)]
            .iter()
            .find(|(n, _)| *n == name)?;
        node.child_by_field_id(*id)
    }
}

/// Push `node`'s named children onto `stack` so that popping visits them
/// first to last: the pre-order walk the side-channel collectors make,
/// without a `Vec` per node. `named_children` resets `cursor` to `node`.
pub(crate) fn push_named_children<'t>(
    stack: &mut Vec<tree_sitter::Node<'t>>,
    node: tree_sitter::Node<'t>,
    cursor: &mut tree_sitter::TreeCursor<'t>,
) {
    let at = stack.len();
    stack.extend(node.named_children(cursor));
    stack[at..].reverse();
}

/// Byte length of the longest line in `source`.
///
/// A "line" is the span between consecutive `\n` bytes (or start/end of
/// the slice).  The `\n` delimiter itself is not counted.  Used by the
/// pipeline to skip files whose longest line exceeds a grammar's
/// [`LanguagePlugin::max_line_bytes`] threshold.
pub fn longest_line_bytes(source: &[u8]) -> usize {
    source
        .split(|&b| b == b'\n')
        .map(|l| l.len())
        .max()
        .unwrap_or(0)
}

/// Which optional extraction signals a plugin actually produces.
///
/// This is a *manifest*, not a behaviour switch. It lets a consumer
/// distinguish "this definition genuinely has no attributes" from "cgg
/// never looked for attributes in this language" — the difference
/// between a finding and a guess. Dead-code analysis reports it as a
/// per-language capability table so uneven coverage is disclosed rather
/// than silently papered over.
///
/// Defaults to all-false, so a plugin that extracts nothing optional
/// needs no implementation and no edit.
#[derive(Copy, Clone, Debug, Default, Eq, PartialEq, Hash)]
pub struct PluginSignals {
    /// Populates `DefRecord::visibility` / `vis`.
    pub visibility: bool,
    /// Populates `DefRecord::attributes` with real source attributes or
    /// decorators (not hardcoded node-kind tags).
    pub attributes: bool,
    /// Records what the file exports (`__all__`, `export`, `pub use`).
    pub exports: bool,
    /// Tags definitions with a `TestRole`.
    pub test_defs: bool,
    /// Records functions passed by name as values (`register(handler)`).
    pub value_refs: bool,
    /// Captures identifier-shaped literals used for dynamic dispatch
    /// (`getattr(o, "m")`), as a suppression-only signal.
    pub dyn_uses: bool,
    /// Detects statements following an unconditional terminator.
    pub unreachable: bool,
    /// Records which interface/trait a definition implements.
    pub impls: bool,
}

/// Language plugin contract.
///
/// `id` / `extensions` / `shebangs` / `ts_language` are stable and
/// small — the detector, parser pool, and driver all rely on them.
/// `extract` is the per-file analysis entry point.
pub trait LanguagePlugin: Send + Sync + fmt::Debug {
    fn id(&self) -> &'static str;
    fn extensions(&self) -> &'static [&'static str];
    /// Interpreter names a `#!` line may name (`python3`, `node`). Matched
    /// against the program's basename, or `env`'s first operand, as a
    /// whole word optionally followed by a version — never as a
    /// substring of the line (see `detect`).
    fn shebangs(&self) -> &'static [&'static str] {
        &[]
    }
    /// Exact file names this language owns whatever their extension:
    /// build and task files that have none (`CMakeLists.txt`, `BUILD`,
    /// `Gemfile`). File-format names, matched case-sensitively.
    fn filenames(&self) -> &'static [&'static str] {
        &[]
    }

    /// Which optional extraction signals this plugin actually produces.
    /// Cheap and constant; never called per file.
    fn signals(&self) -> PluginSignals {
        PluginSignals::default()
    }

    /// Per-language cap on the longest source line (in bytes) that the
    /// tree-sitter grammar can parse in reasonable time.  `None` means
    /// no limit (the default for all grammars whose parse time is
    /// linear in line length).  A file whose longest line exceeds this
    /// is skipped with [`cgg_core::audit::SkipReason::LongLine`].
    fn max_line_bytes(&self) -> Option<usize> {
        None
    }

    /// A same-length copy of `source` for the grammar to parse in its
    /// place — byte offsets and lines unchanged — when the language has a
    /// construct the grammar cannot read but a local rewrite can. Extraction
    /// still reads the original bytes, so a node's text is what the file
    /// says. `None` (the default) parses the source as is. Fortran uses it
    /// to blank fixed-form column-1 comments (`plugins/fortran.rs`), and the
    /// C, C++ and Objective-C plugins to blank macros the grammar cannot
    /// read (`plugins::c_family::parse_rewrite`); the path lets a plugin
    /// tell source forms apart by extension.
    fn parse_source(&self, _path: &Path, _source: &[u8]) -> Option<Vec<u8>> {
        None
    }

    /// Whether [`Self::extract`] reads the tree. When it does not, a run
    /// without `--externals` (whose side channels do) parses a blank file.
    fn reads_tree(&self) -> bool {
        true
    }

    fn ts_language(&self) -> tree_sitter::Language;

    /// The grammar to parse one file with. Defaults to [`Self::ts_language`];
    /// a plugin whose language has dialects told apart by file extension
    /// (TypeScript's `.ts` and `.tsx`) chooses per file.
    fn ts_language_for(&self, _path: &Path) -> tree_sitter::Language {
        self.ts_language()
    }

    /// Walk `tree` once and produce the definitions + references +
    /// imports for the file. The default returns an empty `FileFacts`,
    /// which is appropriate for languages that don't have a plugin
    /// implementation yet (they still parse, they just contribute no
    /// callables).
    fn extract(
        &self,
        _ctx: &ExtractCtx<'_>,
        _file: FileId,
        _path: &Path,
        _tree: &tree_sitter::Tree,
        _source: &[u8],
    ) -> FileFacts {
        FileFacts::new(_file, _path.to_path_buf(), self.id())
    }
}

/// Registry of registered plugins.
#[derive(Debug, Default)]
pub struct PluginRegistry {
    plugins: Vec<Box<dyn LanguagePlugin>>,
}

impl PluginRegistry {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn register(&mut self, plugin: Box<dyn LanguagePlugin>) {
        self.plugins.push(plugin);
    }

    pub fn all(&self) -> &[Box<dyn LanguagePlugin>] {
        &self.plugins
    }

    pub fn by_id(&self, id: &str) -> Option<&dyn LanguagePlugin> {
        self.plugins.iter().find(|p| p.id() == id).map(|p| &**p)
    }

    /// Registry preloaded with every v1 language plugin.
    pub fn with_v1_plugins() -> Self {
        let mut reg = Self::new();
        plugins::register_all(&mut reg);
        reg
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A kind table answers its test for every node, error nodes
    /// included, whichever grammar parsed the file.
    #[test]
    fn kind_table_agrees_with_the_kind_name() {
        let cases: [(tree_sitter::Language, &str); 3] = [
            (
                tree_sitter_python::LANGUAGE.into(),
                "def f(x):\n    g(x).h()\n    return (\n",
            ),
            (
                tree_sitter_javascript::LANGUAGE.into(),
                "new A(b).c(); f(); x = {",
            ),
            (
                tree_sitter_typescript::LANGUAGE_TSX.into(),
                "const a = <T>(x: T) => g<T>(x); class C { m() { this.n?.() } } ))",
            ),
        ];
        for (language, src) in cases {
            let mut p = tree_sitter::Parser::new();
            p.set_language(&language).unwrap();
            let tree = p.parse(src, None).unwrap();
            let calls = KindTable::new(&language, channels::is_call_kind);
            let errors = KindTable::new(&language, |k| k == "ERROR");
            let mut stack = vec![tree.root_node()];
            let mut seen_error = false;
            while let Some(n) = stack.pop() {
                assert_eq!(
                    calls.has(n),
                    channels::is_call_kind(n.kind()),
                    "{}",
                    n.kind()
                );
                assert_eq!(errors.has(n), n.kind() == "ERROR");
                seen_error |= n.is_error();
                let mut c = n.walk();
                stack.extend(n.children(&mut c));
            }
            assert!(seen_error, "{src}");
        }
    }

    #[test]
    fn v1_registry_has_all_languages() {
        let reg = PluginRegistry::with_v1_plugins();
        assert_eq!(reg.all().len(), 50);
    }

    /// A verb belongs to its own language's rules and no other's.
    ///
    /// `Start` is a registrar only because Go's aws-lambda rule passes
    /// the handler to `lambda.Start`. Before the gate was narrowed,
    /// every Ruby, PHP and Python file paid an argument scan for its own
    /// `start` calls — measured as ~5% on a Go corpus once the verb was
    /// added, and the same tax already existed for every other rule's
    /// vocabulary.
    #[test]
    fn the_registrar_gate_is_scoped_to_one_language() {
        let ctx = ExtractCtx::plain();
        // Unscoped: the union, which is the conservative default.
        assert!(ctx.is_registrar_verb("Start"));
        assert!(ctx.is_registrar_verb("middy"));

        // Scoped: only the language that registers it.
        assert!(ctx.for_language("go").is_registrar_verb("Start"));
        assert!(!ctx.for_language("python").is_registrar_verb("Start"));
        assert!(!ctx.for_language("ruby").is_registrar_verb("Start"));

        assert!(ctx.for_language("javascript").is_registrar_verb("middy"));
        assert!(!ctx.for_language("go").is_registrar_verb("middy"));

        // A language with no registrar-bearing rule matches nothing.
        assert!(!ctx.for_language("cobol").is_registrar_verb("Start"));
    }

    /// WS24: a test harness's block verbs gate only a test file, and only
    /// in a language with a harness rule that registers them.
    #[test]
    fn harness_verbs_gate_only_test_files() {
        let js = ExtractCtx::plain().for_language("javascript");
        assert!(!js.is_registrar_verb("describe"));
        assert!(js.for_test_file(true).is_registrar_verb("describe"));
        assert!(js.for_test_file(true).is_registrar_verb("beforeEach"));
        // Route verbs are unaffected by the test switch.
        assert!(js.is_registrar_verb("get"));
        assert!(js.for_test_file(true).is_registrar_verb("get"));
        let py = ExtractCtx::plain()
            .for_language("python")
            .for_test_file(true);
        assert!(!py.is_registrar_verb("describe"));
    }

    /// WS24: a receiver-qualified registrar mints a handler only through
    /// its receiver, an unqualified one through any.
    #[test]
    fn a_receiver_qualified_registrar_needs_its_receiver() {
        let swift = ExtractCtx::plain().for_language("swift");
        assert!(swift.is_registrar_context("Lambda.run"));
        assert!(swift.is_registrar_context("AWSLambdaRuntime.Lambda.run"));
        assert!(!swift.is_registrar_context("MainActor.run"));
        assert!(!swift.is_registrar_context("run"));
        let js = ExtractCtx::plain().for_language("javascript");
        assert!(js.is_registrar_context("app.get"));
        assert!(!js.is_registrar_context("it"));
        assert!(js.for_test_file(true).is_registrar_context("it"));
    }

    /// Two contexts do not see each other's verbs.
    ///
    /// The property that matters, stated directly. It used to be violated by
    /// a `OnceLock`: the second project analyzed in a process kept applying
    /// the first one's rules. Now the verbs travel with the context, so
    /// there is no shared cell for a second run to inherit — this test can
    /// only fail if someone reintroduces one.
    #[test]
    fn contexts_do_not_share_registrar_verbs() {
        use std::collections::HashSet;

        // Verbs no fixture in this crate contains.
        let a: HashSet<String> = ["zzq_alpha".to_string()].into_iter().collect();
        let b: HashSet<String> = ["zzq_beta".to_string()].into_iter().collect();
        let ctx_a = ExtractCtx::new(false, &a);
        let ctx_b = ExtractCtx::new(false, &b);

        assert!(ctx_a.is_registrar_verb("zzq_alpha"));
        assert!(!ctx_a.is_registrar_verb("zzq_beta"));
        assert!(ctx_b.is_registrar_verb("zzq_beta"));
        assert!(!ctx_b.is_registrar_verb("zzq_alpha"));

        // Interleaving them changes nothing — no order dependence to have.
        assert!(ctx_a.is_registrar_verb("zzq_alpha"));

        // A plain context sees neither, and the built-in table is intact
        // for all three.
        let plain = ExtractCtx::plain();
        assert!(!plain.is_registrar_verb("zzq_alpha"));
        assert!(!plain.is_registrar_verb("zzq_beta"));
        for c in [&ctx_a, &ctx_b, &plain] {
            assert!(c.is_registrar_verb("route"), "built-in table disturbed");
        }
        assert!(!plain.is_registrar_verb(""));
    }

    /// `deadcode_signals` is per-context, not per-process.
    #[test]
    fn deadcode_signals_travel_with_the_context() {
        let empty = std::collections::HashSet::new();
        assert!(ExtractCtx::new(true, &empty).deadcode_signals);
        assert!(!ExtractCtx::new(false, &empty).deadcode_signals);
        assert!(!ExtractCtx::plain().deadcode_signals);
    }

    /// A name read by id is the one the node gives, `ERROR` included.
    #[test]
    fn grammar_reads_kinds_and_fields_by_id() {
        let language = tree_sitter_typescript::LANGUAGE_TYPESCRIPT.into();
        let mut parser = tree_sitter::Parser::new();
        parser.set_language(&language).unwrap();
        let src = "class A<T> extends B<T> { m(x: T): T { return x ? x : f(x) } }\n\
            if (a) { b = 1 } else { c } @@ ) let {q = 1} = z;";
        let tree = parser.parse(src, None).unwrap();
        assert!(tree.root_node().has_error());
        let grammar = Grammar::new(&language);
        let mut stack = vec![tree.root_node()];
        while let Some(n) = stack.pop() {
            assert_eq!(grammar.kind(n), n.kind());
            for f in [
                "name",
                "body",
                "left",
                "right",
                "condition",
                "no such field",
            ] {
                assert_eq!(grammar.field(n, f), n.child_by_field_name(f), "{f}");
            }
            stack.extend(n.children(&mut n.walk()));
        }
    }
}
