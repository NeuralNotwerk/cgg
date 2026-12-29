//! Root discovery.
//!
//! Reachability is only as good as its roots, so this is the part of the
//! engine that decides whether the whole analysis is useful or noise.
//! Every rule reads only fields cgg actually populates today, and every
//! root it produces carries the rule that fired and the evidence for it
//! — a whole-program claim that cannot be inspected cannot be argued
//! with, and therefore should not be believed.

use std::collections::{HashMap, HashSet};

use cgg_core::audit::{AuditUnresolvedCall, UnresolvedReason};
use cgg_core::deadcode::{RootKind, RootRecord};
use cgg_core::frameworks::rules::{RESPONSE_TRAITS, SELF_CONVERTING_WRAPPERS};
use cgg_core::graph::{CallableKind, CallableNode, Graph};
use cgg_core::ids::{CallableId, FileId};
use cgg_core::{FileFacts, ImportRecord};

/// Names that are program entry points in every language cgg supports.
const UNIVERSAL_ENTRY: &[&str] = &["main"];

/// Language-specific entry points, keyed by plugin id.
const LANG_ENTRY: &[(&str, &[&str])] = &[
    ("go", &["init", "TestMain"]),
    // `child_spec/1`: a supervisor calls it on every module its
    // children list names (`{Mod, opts}`), `use GenServer` or not.
    ("elixir", &["start", "start_link", "init", "child_spec"]),
    ("erlang", &["start", "start_link", "init", "behaviour_info"]),
    // `Reset_Handler` is the CMSIS linker-script entry (`ENTRY(Reset_Handler)`)
    // of every Cortex-M startup file, written in C or assembly. `wmain` and
    // `wWinMain` are the wide-character forms of `main` and `WinMain` the
    // Windows C runtime calls (`/ENTRY` or `UNICODE` builds).
    (
        "c",
        &[
            "_start",
            "WinMain",
            "wWinMain",
            "wmain",
            "DllMain",
            "Reset_Handler",
        ],
    ),
    (
        "cpp",
        &[
            "_start",
            "WinMain",
            "wWinMain",
            "wmain",
            "DllMain",
            "Reset_Handler",
        ],
    ),
    // The Windows and UEFI forms of `main`, which `std.start` calls.
    ("zig", &["_start", "WinMain", "wWinMain", "EfiMain"]),
    ("clojure", &["-main"]),
    // Run once, by the transaction that deploys the contract.
    ("solidity", &["constructor"]),
    // The C entry PackageCompiler builds an application around.
    ("julia", &["julia_main"]),
    ("asm", &["_start", "Reset_Handler"]),
    ("rust", &["_start"]),
];

/// The attribute that marks the entry point of a program in a language
/// where no name does.
const ENTRY_ATTR: &[(&str, &str)] = &[
    ("fortran", cgg_core::FORTRAN_PROGRAM_ATTR),
    ("fsharp", "EntryPoint"),
    ("clojure", cgg_core::CLOJURE_GEN_CLASS_MAIN_ATTR),
];

/// Rust traits whose methods are invoked by syntax, an operator, or a
/// derive rather than by any call a graph can see. `<T as Display>::fmt`
/// has no visible caller and never will.
const IMPLICIT_RUST_TRAITS: &[&str] = &[
    "Drop",
    "Display",
    "Debug",
    "Default",
    "From",
    "Into",
    "TryFrom",
    "TryInto",
    "Deref",
    "DerefMut",
    "Iterator",
    "IntoIterator",
    "DoubleEndedIterator",
    "ExactSizeIterator",
    "PartialEq",
    "Eq",
    "PartialOrd",
    "Ord",
    "Hash",
    "Clone",
    "Copy",
    "Serialize",
    "Deserialize",
    "Error",
    "FromStr",
    "Add",
    "Sub",
    "Mul",
    "Div",
    "Rem",
    "Neg",
    "Not",
    "AddAssign",
    "SubAssign",
    "Index",
    "IndexMut",
    "Fn",
    "FnMut",
    "FnOnce",
    "Future",
    "Send",
    "Sync",
    "Write",
    "Read",
    "AsRef",
    "AsMut",
    "Borrow",
    "BorrowMut",
    "ToString",
    // serde drives these from inside the deserializer.
    "Visitor",
    "Serializer",
    "Deserializer",
    "SeqAccess",
    "MapAccess",
];

/// The HCL blocks that do nothing unless something reads them.
const HCL_READ_ONLY: &[&str] = &[
    "variable",
    "local",
    "data",
    "ephemeral",
    "dependency",
    "feature",
    "function",
    "source",
];

/// Lifecycle hooks a framework or runtime invokes directly.
const LIFECYCLE: &[(&str, &[&str])] = &[
    // `<clinit>`/`<instance-init>`: initializer blocks, which the JVM runs
    // when the class loads or with every constructor.
    ("apex", &["<clinit>", "<instance-init>"]),
    ("groovy", &["<clinit>", "<instance-init>"]),
    ("java", &["<clinit>", "<instance-init>", "main"]),
    // `run`, `call` and the Android callbacks: `CONTRACT_LIFECYCLE`.
    // `<clinit>`: what an `object` runs when it is first used.
    ("kotlin", &["<clinit>", "main"]),
    ("scala", &["<clinit>"]),
    // The values of fields (`cgg_lang`'s Dart plugin).
    ("dart", &["<clinit>", "<instance-init>"]),
    (
        "csharp",
        &[
            "Main",
            "Dispose",
            "ToString",
            "Equals",
            "GetHashCode",
            // Field and auto-property initializers (`cgg_lang`'s C#
            // plugin), run on first use or with every constructor.
            "<clinit>",
            "<instance-init>",
            // Top-level statements: the program's entry point.
            cgg_core::TOP_LEVEL_STATEMENTS_NAME,
        ],
    ),
    (
        "swift",
        &[
            // Stored properties' values (`cgg_lang`'s Swift plugin).
            "<clinit>",
            "<instance-init>",
            "viewDidLoad",
            "viewWillAppear",
            "applicationDidFinishLaunching",
        ],
    ),
    ("objc", &["viewDidLoad", "applicationDidFinishLaunching"]),
    // perl calls these itself: destruction, `AUTOLOAD` for an undefined
    // method, `import`/`unimport` on `use`/`no`, `CLONE` on a new thread
    // (perlobj, perlmod), and the tie interface on a tied variable
    // (perltie). Compared exactly, so `destroy` stays reportable.
    (
        "perl",
        &[
            "DESTROY",
            "AUTOLOAD",
            "import",
            "unimport",
            "CLONE",
            "CLONE_SKIP",
            "TIESCALAR",
            "TIEARRAY",
            "TIEHASH",
            "TIEHANDLE",
            "FETCH",
            "STORE",
            "FETCHSIZE",
            "STORESIZE",
            "EXISTS",
            "DELETE",
            "CLEAR",
            "FIRSTKEY",
            "NEXTKEY",
            "SCALAR",
            "UNTIE",
            "PUSH",
            "POP",
            "SHIFT",
            "UNSHIFT",
            "SPLICE",
            "EXTEND",
            "PRINT",
            "PRINTF",
            "WRITE",
            "READLINE",
            "GETC",
            "READ",
            "CLOSE",
            "BINMODE",
            "OPEN",
            "EOF",
            "FILENO",
            "SEEK",
            "TELL",
        ],
    ),
];

/// Dunder / conventional names invoked by the language runtime. PHP's magic
/// names have no trailing `__`: [`PHP_MAGIC_METHODS`].
/// (Not JS/TS: no JavaScript runtime calls a `__name__` method, so one
/// there is rooted only by a coincidence of spelling.)
const DUNDER_LANGS: &[&str] = &["python", "ruby", "lua"];
/// PHP's magic methods other than `__construct`: the engine calls each on
/// an object that exists (a string conversion, an undefined property, a
/// `clone`, `serialize`, destruction), at no call site. Lowercase, as PHP
/// method names ignore case. `__construct` runs only for `new`, so it has
/// a rule of its own ([`php_container_constructors`]).
const PHP_MAGIC_METHODS: &[&str] = &[
    "__tostring",
    "__get",
    "__set",
    "__isset",
    "__unset",
    "__call",
    "__callstatic",
    "__invoke",
    "__sleep",
    "__wakeup",
    "__serialize",
    "__unserialize",
    "__clone",
    "__destruct",
    "__set_state",
    "__debuginfo",
];
/// Of [`CONVENTIONAL_METHODS`], the ones a JS/TS runtime or framework calls
/// (`toString` by string conversion, `initialize` by Backbone's and
/// Prototype's constructors); `equals`, `hashCode`, `Dispose` and `to_s`
/// are other languages' contracts.
const JS_CONVENTIONAL_METHODS: &[&str] = &["toString", "initialize"];
const CONVENTIONAL_METHODS: &[&str] = &[
    "initialize",
    "to_s",
    "toString",
    "equals",
    "hashCode",
    "Dispose",
];

/// Lifecycle names of [`LIFECYCLE`] the runtime calls only on a type
/// that implements its contract: a JVM `run`/`call` (`Runnable`,
/// `Callable`, `Thread`, `CommandLineRunner`, …), an Android callback,
/// an OTP behaviour callback. Rooted only on a member of a class that
/// declares a base (Java, Kotlin, the latter also needing `override`),
/// of a module declaring a behaviour (Erlang `-behaviour`, Elixir
/// `use`/`@behaviour`); a class with no base has no contract to fulfil.
const CONTRACT_LIFECYCLE: &[(&str, &[&str])] = &[
    (
        "erlang",
        &[
            "handle_call",
            "handle_cast",
            "handle_info",
            "terminate",
            "code_change",
            "handle_continue",
        ],
    ),
    (
        "elixir",
        &[
            "handle_call",
            "handle_cast",
            "handle_info",
            "terminate",
            "code_change",
            "handle_continue",
            // `gen_statem`'s, in its `handle_event_function` mode.
            "handle_event",
        ],
    ),
    (
        "java",
        &[
            "run",
            "call",
            "onCreate",
            "onStart",
            "onResume",
            "onPause",
            "onDestroy",
        ],
    ),
    (
        "kotlin",
        &[
            "run",
            "onCreate",
            "onStart",
            "onResume",
            "onPause",
            "onDestroy",
        ],
    ),
];

/// Attribute markers that mean "called from outside this source tree".
const FFI_EXPORT_ATTRS: &[&str] = &[
    "no_mangle",
    "export_name",
    "pyfunction",
    "pymethods",
    "pyclass",
    "wasm_bindgen",
    "napi",
    "uniffi::export",
    "unsafe(no_mangle)",
    cgg_core::facts::DART_ENTRY_POINT,
];

/// Attribute markers for framework-invoked callables.
const FRAMEWORK_ATTRS: &[&str] = &[
    "app.route",
    "route",
    "get",
    "post",
    "put",
    "delete",
    "patch",
    "pytest.fixture",
    "fixture",
    "click.command",
    "click.group",
    "celery.task",
    "task",
    "tokio::main",
    "actix_web::main",
    "command",
    "event_handler",
    // Rust runtime hooks the compiler wires in (`#[panic_handler]`, also
    // re-exported as `#[defmt::panic_handler]`).
    "panic_handler",
    "alloc_error_handler",
];

/// Attribute markers for test cases and harness hooks.
const TEST_ATTRS: &[&str] = &[
    "test",
    "tokio::test",
    "async_std::test",
    "bench",
    "rstest",
    "proptest",
    "quickcheck",
    "test_case",
    "pytest.mark",
    "Test",
    "Fact",
    "Theory",
    "TestMethod",
];

/// The discovered root set, split by whether liveness proved through it
/// counts as production liveness or only as test liveness.
#[derive(Debug, Default)]
pub(crate) struct RootSet {
    pub(crate) records: Vec<RootRecord>,
    /// Node indices of production roots.
    pub(crate) production: Vec<u32>,
    /// Node indices of test roots.
    pub(crate) test: Vec<u32>,
    /// Node indices of the tests the built-in name/attribute rules
    /// recognise, whichever rule rooted them. Root coverage is measured
    /// from production roots plus these: a framework harness (WS18) roots
    /// far more test code, and letting that reach lift a language over the
    /// coverage threshold reported findings from languages whose
    /// production entry points cgg cannot see.
    pub(crate) coverage_test: Vec<u32>,
    /// Which rules fired, per language, for the capability table.
    pub(crate) rules_by_language: HashMap<String, Vec<String>>,
}

impl RootSet {
    fn push(
        &mut self,
        graph: &Graph,
        id: CallableId,
        kind: RootKind,
        rule: &str,
        detail: String,
        seen: &mut HashSet<CallableId>,
    ) {
        if !seen.insert(id) {
            return;
        }
        let Some(node) = graph.callables.get(&id) else {
            return;
        };
        let Some(pos) = graph.callables.get_index_of(&id) else {
            return;
        };
        if kind.is_test() {
            self.test.push(pos as u32);
        } else {
            self.production.push(pos as u32);
        }
        let rules = self
            .rules_by_language
            .entry(node.language.clone())
            .or_default();
        if !rules.iter().any(|r| r == rule) {
            rules.push(rule.to_string());
        }
        self.records.push(RootRecord {
            id,
            qualified_name: node.qualified_name.clone(),
            language: node.language.clone(),
            kind,
            rule: rule.to_string(),
            detail,
        });
    }
}

/// Strip the punctuation around an attribute so `#[tokio::test]`,
/// `@pytest.fixture(scope="module")` and `[Fact]` all compare as their
/// bare key. Mirrors vulture's `@foo.bar(x, y)` -> `@foo.bar` rule.
///
/// **Discards arguments by design.** A rule asking "is this a route?"
/// must not care which route. Anything that needs the route string
/// wants [`attribute_string_arg`] instead — the two are deliberately
/// separate accessors so neither can be mistaken for the other.
pub fn attribute_key(attr: &str) -> &str {
    let a = attr.trim();
    let a = a.strip_prefix("#[").unwrap_or(a);
    let a = a.strip_prefix('[').unwrap_or(a);
    let a = a.strip_prefix('@').unwrap_or(a);
    // Lean writes `@[export sym]`, stored as `@[export]`.
    let a = a.strip_prefix('[').unwrap_or(a);
    let a = a.strip_suffix(']').unwrap_or(a);
    let a = a.split('(').next().unwrap_or(a);
    let a = a.split('=').next().unwrap_or(a);
    a.trim()
}

/// First string-literal argument of an attribute, unquoted.
///
/// `@app.route("/users", methods=["POST"])` -> `Some("/users")`.
/// `#[get("/")]` -> `Some("/")`. `@celery.task` -> `None`.
///
/// This is the accessor [`attribute_key`] deliberately is not: an entry
/// node's identity is the route, and `attribute_key` throws the route
/// away. Handles `"`, `'` and Python's raw/f prefixes; stops at the
/// first literal because every framework in the inventory puts the path
/// first.
pub fn attribute_string_arg(attr: &str) -> Option<String> {
    let open = attr.find('(')?;
    let body = &attr[open + 1..];
    let chars = body.char_indices().peekable();
    for (i, c) in chars {
        if c != '"' && c != '\'' {
            continue;
        }
        // Walk to the matching close quote, honouring backslash escapes.
        let mut j = i + c.len_utf8();
        let bytes = body.as_bytes();
        while j < bytes.len() {
            if bytes[j] == b'\\' {
                j += 2;
                continue;
            }
            if bytes[j] == c as u8 {
                return Some(body[i + 1..j].to_string());
            }
            j += 1;
        }
        return None;
    }
    None
}

/// Last `.`/`::`/`\`-separated segment of an attribute key: the verb.
/// `app.route` -> `route`, `org.springframework.GetMapping` ->
/// `GetMapping`, `get` -> `get`, PHP `ORM\PrePersist` and
/// `\Doctrine\ORM\Mapping\PreUpdate` -> `PrePersist`, `PreUpdate`.
pub fn attribute_verb(attr: &str) -> &str {
    let key = attribute_key(attr);
    key.rsplit(['.', ':', '\\']).next().unwrap_or(key)
}

fn has_attr(attrs: &[String], wanted: &[&str]) -> Option<String> {
    for a in attrs {
        let key = attribute_key(a);
        if wanted.contains(&key) {
            return Some(a.trim().to_string());
        }
    }
    None
}

/// The attribute that makes `node` a test in any project. A PHP docblock
/// tag (`@test`) is prose outside a PHPUnit class, so it is left to the
/// `phpunit` rule, which knows the class.
fn test_attr(
    node: &cgg_core::graph::CallableNode,
    suffix: Option<&str>,
) -> Option<String> {
    has_path_attr(&node.attributes, TEST_ATTRS, suffix)
        .filter(|a| !(node.language == "php" && a.starts_with('@')))
}

/// [`has_attr`], also reading a `::`-qualified attribute by its last
/// segment. In Rust the path names the proc-macro itself:
/// `#[ntex::test]` IS a test attribute and `#[tauri::command]` a command,
/// exactly as `#[tokio::test]` is. A `.`-qualified key is a method on
/// some object (`@cache.get`) and keeps the exact comparison. With
/// `suffix`, a last segment ending in it also matches — Rust's `*_test`
/// attribute macros (`#[wasm_bindgen_test]`, `#[crate::rt_test]`).
fn has_path_attr(
    attrs: &[String],
    wanted: &[&str],
    suffix: Option<&str>,
) -> Option<String> {
    if let Some(a) = has_attr(attrs, wanted) {
        return Some(a);
    }
    for a in attrs {
        let key = attribute_key(a);
        let last = key.rsplit("::").next().unwrap_or(key);
        let qualified = last.len() < key.len();
        if (qualified && wanted.contains(&last))
            || suffix.is_some_and(|s| last.len() > s.len() && last.ends_with(s))
        {
            return Some(a.trim().to_string());
        }
    }
    None
}

/// Every type name a Rust function's return type mentions outside a
/// [`SELF_CONVERTING_WRAPPERS`] generic: `-> Result<Json<A>, AppError>`
/// yields `Result`, `AppError` — never `A`.
fn rust_returned_types(graph: &Graph) -> HashSet<String> {
    let mut out = HashSet::new();
    for c in graph.callables.values() {
        if c.language != "rust" {
            continue;
        }
        let Some((_, ret)) = c.signature_hint.split_once("->") else {
            continue;
        };
        let ret = ret.split(" where ").next().unwrap_or(ret);
        let mut stack: Vec<String> = Vec::new();
        let mut word = String::new();
        let flush = |word: &mut String, stack: &[String], out: &mut HashSet<String>| {
            if !word.is_empty() {
                let wrapped = stack
                    .iter()
                    .any(|g| SELF_CONVERTING_WRAPPERS.contains(&g.as_str()));
                if !wrapped && word.starts_with(char::is_uppercase) {
                    out.insert(word.clone());
                }
            }
        };
        let mut last = String::new();
        for ch in ret.chars() {
            if ch.is_alphanumeric() || ch == '_' {
                word.push(ch);
                continue;
            }
            if ch == ':' {
                // `a::b::C` — only the last segment names the type.
                word.clear();
                continue;
            }
            flush(&mut word, &stack, &mut out);
            if !word.is_empty() {
                last = std::mem::take(&mut word);
            }
            match ch {
                '<' => stack.push(std::mem::take(&mut last)),
                '>' => {
                    stack.pop();
                }
                _ => last.clear(),
            }
        }
        flush(&mut word, &stack, &mut out);
    }
    out
}

/// Discover roots.
///
/// `user_patterns` are `(pattern_label, matcher)` pairs supplied by the
/// caller; matching is left to the caller so this module stays free of
/// regex/glob policy.
#[cfg(test)]
pub(crate) fn discover(
    graph: &Graph,
    facts: &[FileFacts],
    user_matches: &[(String, CallableId)],
    framework_matches: &[(String, CallableId)],
) -> RootSet {
    discover_with(graph, facts, user_matches, framework_matches, &[])
}

/// [`discover`], with the top-level calls a resolver bound (see
/// [`super::DeadCodeOptions::top_level_calls`]).
pub(crate) fn discover_with(
    graph: &Graph,
    facts: &[FileFacts],
    user_matches: &[(String, CallableId)],
    framework_matches: &[(String, CallableId)],
    top_level: &[crate::factories::TopLevelBinding],
) -> RootSet {
    let mut set = RootSet::default();
    let mut seen: HashSet<CallableId> = HashSet::new();
    // `--module-scope-calls`: a file's module scope runs when the file is
    // loaded, so it is a root — what its top-level code calls or names is
    // live, exactly as the top-level-invocation rule below credits those
    // sites when no module scope gives them a caller.
    for (id, node) in &graph.callables {
        if node
            .attributes
            .iter()
            .any(|a| a == cgg_core::MODULE_SCOPE_ATTR)
        {
            let path = graph
                .files
                .get(&node.file)
                .map(|f| f.path.display().to_string())
                .unwrap_or_default();
            set.push(
                graph,
                *id,
                RootKind::TopLevelInvocation,
                "toplevel:module-scope",
                format!("module top level of {path}"),
                &mut seen,
            );
        }
    }
    let returned_unwrapped = rust_returned_types(graph);
    // Clojure protocols and interfaces the tree declares (`defprotocol`,
    // `definterface`): their implementations are reached through the
    // declaration's dispatch fan-out, the others' are not.
    // Elixir's `defprotocol` the same.
    let declared_protocols: HashSet<&str> = graph
        .callables
        .values()
        .filter(|n| {
            matches!(n.language.as_str(), "clojure" | "elixir")
                && n.attributes.iter().any(|a| a == "abstract")
        })
        .filter_map(|n| {
            n.attributes
                .iter()
                .find_map(|a| a.strip_prefix(cgg_core::CLOJURE_PROTOCOL_ATTR))
        })
        .collect();
    let r_run = crate::r_packages::run_from_outside(graph, facts);
    let verilog_contracts = crate::verilog::outside_contracts(graph, facts);
    let haskell_classes: HashSet<&str> = facts
        .iter()
        .filter_map(|f| f.haskell.as_deref())
        .flat_map(|h| h.classes.iter().map(|c| c.name.as_str()))
        .collect();
    // Clojure multimethods the tree declares (`defmulti`).
    let clojure_multimethods: HashSet<&str> = graph
        .callables
        .values()
        .filter(|n| n.language == "clojure")
        .filter_map(|n| {
            n.attributes
                .iter()
                .find_map(|a| a.strip_prefix(cgg_core::CLOJURE_MULTIMETHOD_ATTR))
                .filter(|m| *m == n.qualified_name)
        })
        .collect();

    // --- Rule: synthesized framework entry nodes -------------------------
    //
    // An entry node is where control enters the tree, so it is a root by
    // construction — and unlike the fiction it replaces, this one is
    // literally true. The node genuinely has in-degree zero and the
    // handler it points at genuinely has a caller.
    //
    // This is the one place a synthetic node may be a root. Every other
    // synthetic node is a *sink* (`<external>`, `<stdlib>`); marking one
    // of those live would say nothing.
    for (id, node) in &graph.callables {
        if let Some(kind) = node.framework_entry {
            // A test harness's node proves test liveness only: code the
            // tests alone reach is "only used by tests", not production.
            let root_kind = if kind == cgg_core::frameworks::TrustKind::Test {
                RootKind::TestEntry
            } else {
                RootKind::FrameworkCallback
            };
            set.push(
                graph,
                *id,
                root_kind,
                "framework:entry-node",
                format!("synthesized entry node `{}`", node.qualified_name),
                &mut seen,
            );
        }
    }
    // A test case is the harness's entry, not code "only used by tests":
    // its own finding would say the test is unused except by tests. So
    // what a test-harness node points at is a test root itself, which
    // keeps the helpers only those cases reach in the test-only bucket.
    let harness: HashSet<CallableId> = graph
        .callables
        .iter()
        .filter(|(_, n)| n.framework_entry == Some(cgg_core::frameworks::TrustKind::Test))
        .map(|(id, _)| *id)
        .collect();
    if !harness.is_empty() {
        for e in graph.edges.iter().filter(|e| harness.contains(&e.src)) {
            let Some(src) = graph.callables.get(&e.src) else {
                continue;
            };
            // Test classes in these languages were production roots
            // before WS18 (every member), so their cases keep counting
            // toward root coverage exactly as before; those of a rule
            // added since do not.
            let rule = src.qualified_name.split("::").nth(2).unwrap_or("");
            if graph.callables.get(&e.dst).is_some_and(|d| {
                cgg_core::frameworks::rules::harness_counts_toward_root_coverage(
                    rule,
                    &d.language,
                )
            }) && let Some(pos) = graph.callables.get_index_of(&e.dst)
            {
                set.coverage_test.push(pos as u32);
            }
            set.push(
                graph,
                e.dst,
                RootKind::TestEntry,
                "framework:test-harness",
                format!("run by `{}`", src.qualified_name),
                &mut seen,
            );
        }
    }

    // --- Rule: framework-invoked callables with no node ------------------
    //
    // Bucket D per §8: `Encoder.forward` has a framework caller but mints
    // no entry node, because one `Module.forward` node fanning out to
    // every model is visually useless. Without this rule the handler and
    // every private helper it calls are reported — the cascade that
    // doubles the cost of each missed entry point.
    for (label, id) in framework_matches {
        let kind = if let Some(rule) =
            label.strip_prefix(cgg_core::frameworks::TEST_ROOT_LABEL_PREFIX)
        {
            // A test-class member mark (see `TEST_CLASS_MEMBERS_ARE_ROOTS`):
            // these were production roots before WS18 and still count
            // toward root coverage, unless their rule is newer than that.
            let rule = rule.split(':').next().unwrap_or(rule);
            if graph.callables.get(id).is_some_and(|d| {
                cgg_core::frameworks::rules::harness_counts_toward_root_coverage(
                    rule,
                    &d.language,
                )
            }) && let Some(pos) = graph.callables.get_index_of(id)
            {
                set.coverage_test.push(pos as u32);
            }
            RootKind::TestEntry
        } else {
            RootKind::FrameworkCallback
        };
        set.push(
            graph,
            *id,
            kind,
            "framework:rule",
            format!("invoked by framework rule `{label}`"),
            &mut seen,
        );
    }

    // --- Rule: top-level invocation (all languages) -------------------
    //
    // `intra_file` narrows a call to exactly one definition and then
    // discards the edge when there is no enclosing callable to hang it
    // on (a call at module top level). The callee is genuinely used, but
    // nothing in the graph says so. Without this rule every Python, JS,
    // Ruby, Lua and shell entry point reads as dead.
    //
    // A Ruby symbol naming a method at class level (`alias show? index?`,
    // `validate :check`, `alias_method :a, :b`), a Swift, Dart or Scala
    // function value in a property, field or object-member initializer
    // (`let f = Self.process`, `final cb = _onTap;`, `val h = handle _`)
    // or a Lua module's table of functions (`return { check = check }`)
    // names a function
    // of its own file: it credits the same-named callables of its file,
    // not every callable of that name in the tree (WS26).
    let own_file_sites = own_file_value_sites(facts);
    // JS/TS top-level code of a vendored file (a library copied into the
    // tree) never calls the project's functions by name: its `$.each(…)`,
    // `model.save()` credit the same-named callables of vendored files
    // only, not every `each` and `save` of the tree.
    let vendored: HashSet<cgg_core::FileId> = facts
        .iter()
        .filter(|f| {
            matches!(f.language.as_str(), "javascript" | "typescript")
                && is_vendored_js(if f.root_path.is_empty() {
                    &f.path
                } else {
                    std::path::Path::new(&f.root_path)
                })
        })
        .map(|f| f.file)
        .collect();
    let own_file = |u: &AuditUnresolvedCall| {
        u.src.is_none()
            && own_file_sites.contains(&(u.file, u.site_byte, u.name.as_str()))
    };
    // A site outside any callable, and its language. An assembly table
    // (`.word Reset_Handler`) also names C and C++ functions, which the
    // asm resolver never binds (`no-candidate-in-file`): the linker joins
    // them, so every unbound asm site outside a label counts.
    let top_site = |u: &AuditUnresolvedCall| -> Option<String> {
        if own_file(u) {
            return None;
        }
        let lang = graph
            .files
            .get(&u.file)
            .map(|f| f.language.clone())
            .unwrap_or_default();
        let top = matches!(
            u.reason,
            UnresolvedReason::NoEnclosingCallable | UnresolvedReason::ValueRefNoEnclosing
        ) || (lang == "asm" && u.src.is_none());
        top.then_some(lang)
    };
    // A top-level value a resolver bound exclusively names its target: it
    // is credited below, and the site credits nothing else by its name (a
    // module-level `on_handoff=on_handoff` is the function, not a
    // same-named method). A bound call keeps its by-name reading too,
    // which stands in for the calls of that name no resolver binds; so
    // does an assembly site, which is how it reaches the C functions the
    // linker joins.
    let bound_sites: HashSet<(cgg_core::FileId, u32, &str)> = top_level
        .iter()
        .filter(|b| b.exclusive)
        .map(|b| (b.file, b.site_byte, b.name.as_str()))
        .collect();
    // A site of a project file wins over a vendored one of the same name
    // (otherwise the last site of the name stands for all of them).
    let mut by_site: HashMap<(String, String), &AuditUnresolvedCall> = HashMap::new();
    for (key, u) in graph.unresolved.iter().flat_map(|u| {
        let Some(lang) = top_site(u) else {
            return Vec::new();
        };
        if lang != "asm" && bound_sites.contains(&(u.file, u.site_byte, u.name.as_str()))
        {
            return Vec::new();
        }
        let linked: &[&str] = if lang == "asm" { ASM_LINKED_LANGS } else { &[] };
        linked
            .iter()
            .map(|l| ((l.to_string(), u.name.clone()), u))
            .chain(std::iter::once({
                let name = crate::case_fold::key(&lang, &u.name).into_owned();
                ((lang, name), u)
            }))
            .collect::<Vec<_>>()
    }) {
        match by_site.entry(key) {
            std::collections::hash_map::Entry::Occupied(mut e) => {
                if vendored.contains(&e.get().file) || !vendored.contains(&u.file) {
                    e.insert(u);
                }
            }
            std::collections::hash_map::Entry::Vacant(e) => {
                e.insert(u);
            }
        }
    }
    if !by_site.is_empty() {
        for (id, node) in &graph.callables {
            if node.synthetic {
                continue;
            }
            let name = crate::case_fold::key(&node.language, &node.simple_name);
            let key = (node.language.clone(), name.into_owned());
            if let Some(u) = by_site.get(&key)
                && (!vendored.contains(&u.file)
                    || u.file == node.file
                    || vendored.contains(&node.file))
            {
                let path = graph
                    .files
                    .get(&u.file)
                    .map(|f| f.path.display().to_string())
                    .unwrap_or_default();
                set.push(
                    graph,
                    *id,
                    RootKind::TopLevelInvocation,
                    "toplevel:invocation",
                    format!("called from module top level at {path}:{}", u.site_line),
                    &mut seen,
                );
            }
        }
    }

    // Module-level calls a resolver bound, in this file or through an
    // import or include into another (a C# top-level `app.MapApi()`, a
    // Python script's `main()` imported from a module, an R or Bash
    // `source()`d function, a ScalaTest body): exactly the callables the
    // call names. In input order.
    for b in top_level {
        let path = graph
            .files
            .get(&b.file)
            .map(|f| f.path.display().to_string())
            .unwrap_or_default();
        for id in &b.targets {
            let Some(n) = graph.callables.get(id).filter(|n| !n.synthetic) else {
                continue;
            };
            // A vendored file's guess into the project (see `vendored`).
            if vendored.contains(&b.file)
                && n.file != b.file
                && !vendored.contains(&n.file)
                && b.confidence != cgg_core::graph::Confidence::High
            {
                continue;
            }
            set.push(
                graph,
                *id,
                RootKind::TopLevelInvocation,
                "toplevel:invocation",
                format!("called from module top level at {path}:{}", b.site_line),
                &mut seen,
            );
        }
    }

    // A top-level C or C++ call or macro argument that may mean either of the
    // file's definitions of a name (one per `#if` branch) uses them all.
    let own_choice = |u: &AuditUnresolvedCall| {
        u.src.is_none()
            && u.reason == UnresolvedReason::AmbiguousInFile
            && graph
                .files
                .get(&u.file)
                .is_some_and(|f| cgg_core::same_family(&f.language, "c"))
    };
    if !own_file_sites.is_empty() || graph.unresolved.iter().any(own_choice) {
        let mut by_file_name: HashMap<(cgg_core::FileId, &str), Vec<CallableId>> =
            HashMap::new();
        for (id, node) in &graph.callables {
            if !node.synthetic {
                by_file_name
                    .entry((node.file, node.simple_name.as_str()))
                    .or_default()
                    .push(*id);
            }
        }
        for u in graph.unresolved.iter().filter(|u| {
            own_choice(u)
                || matches!(
                    u.reason,
                    UnresolvedReason::NoEnclosingCallable
                        | UnresolvedReason::ValueRefNoEnclosing
                ) && own_file(u)
        }) {
            let Some(ids) = by_file_name.get(&(u.file, u.name.as_str())) else {
                continue;
            };
            let path = graph
                .files
                .get(&u.file)
                .map(|f| f.path.display().to_string())
                .unwrap_or_default();
            for id in ids {
                set.push(
                    graph,
                    *id,
                    RootKind::TopLevelInvocation,
                    "toplevel:invocation",
                    format!("named at class or module level at {path}:{}", u.site_line),
                    &mut seen,
                );
            }
        }
    }

    // --- Rule: a JS/TS import used at module top level ----------------
    //
    // `const app = makeApp({ register: registerTools })` or
    // `register('x', h.searchDocs)` at module scope, the names imported
    // from a project module: there is no caller to hang an edge on, and
    // intra-file, finding no definition in the file, files the site
    // `no-candidate-in-file`, which the top-level rule above does not read.
    // The site names the imported function (by the name it was exported
    // as), so it credits the callables of that name.
    js_toplevel_import_uses(graph, facts, &mut set, &mut seen);

    // --- Rule: a minted closure handed off at module top level ---------
    //
    // `app.get('/x', () => helper())` at top level: the closure is its own
    // callable (`handler_at_<line>`) because the call registers it, and
    // with no rule claiming it nothing reaches it. Written inline, its
    // calls were top-level invocations; a minted closure inside a function
    // is reached from that function instead (`intra_file`).
    minted_toplevel_closures(graph, &mut set, &mut seen);

    // Clojure: a top-level `alias/f` call or `#'alias/f` value names one
    // var — `f` of the namespace the file's `:require` gives `alias`,
    // through `import-vars` re-exports — and credits exactly the callables
    // of that qualified name (a multimethod's `defmethod`s among them).
    clojure_qualified_toplevel(graph, facts, &mut set, &mut seen);
    // Zig: a container-level value through a module or a type
    // (`.free = mod.free`, `.deinit = Self.deinit`) names the function of
    // the file that `@import` gives the module, or of this file.
    zig_qualified_toplevel(graph, facts, &mut set, &mut seen);
    // Julia: `function Tables.columns(t::T)` extends a generic of a module
    // the tree imports and does not declare; only that module calls it.
    julia_external_generics(graph, facts, &mut set, &mut seen);

    // --- Rule: C-family macro invoked outside any function -------------
    //
    // `DEF_GETTER(x)` at file scope uses the macro, but the `#define` is
    // usually in a header the invoking file includes, which the intra-file
    // pass cannot see: the site is on record with no enclosing callable
    // and whichever reason resolution gave up with. Only a callable that
    // is itself a macro is credited this way.
    let mut macro_sites: HashMap<&str, &AuditUnresolvedCall> = HashMap::new();
    for u in &graph.unresolved {
        if u.src.is_none()
            && graph
                .files
                .get(&u.file)
                .is_some_and(|f| cgg_core::same_family(&f.language, "c"))
        {
            macro_sites.entry(u.name.as_str()).or_insert(u);
        }
    }
    if !macro_sites.is_empty() {
        for (id, node) in &graph.callables {
            if !cgg_core::same_family(&node.language, "c")
                || !node.attributes.iter().any(|a| a == "macro")
            {
                continue;
            }
            if let Some(u) = macro_sites.get(node.simple_name.as_str()) {
                let path = graph
                    .files
                    .get(&u.file)
                    .map(|f| f.path.display().to_string())
                    .unwrap_or_default();
                set.push(
                    graph,
                    *id,
                    RootKind::TopLevelInvocation,
                    "toplevel:macro-invocation",
                    format!(
                        "macro invoked outside any function at {path}:{}",
                        u.site_line
                    ),
                    &mut seen,
                );
            }
        }
    }

    // --- Rule: Rust macro invoked by path outside any function ---------
    //
    // `crate::for_each_tuple!(impls);` at module level uses the macro, but
    // a path-written macro name is screened before resolution and never
    // reaches the unresolved list the top-level rule reads. The macro is
    // credited by its last path segment, and only a callable that is
    // itself a `macro_rules!` qualifies.
    let mut rust_macro_sites: HashMap<&str, (&FileFacts, u32)> = HashMap::new();
    for f in facts.iter().filter(|f| f.language == "rust") {
        for r in f.references.iter().filter(|r| r.macro_call) {
            let inside = f
                .definitions
                .iter()
                .any(|d| d.start_byte <= r.site_byte && r.site_byte < d.end_byte);
            if inside {
                continue;
            }
            let last = r.name.rsplit("::").next().unwrap_or(&r.name);
            rust_macro_sites.entry(last).or_insert((f, r.site_line));
        }
    }
    if !rust_macro_sites.is_empty() {
        let mut ids: Vec<(&CallableId, &cgg_core::graph::CallableNode)> = graph
            .callables
            .iter()
            .filter(|(_, n)| {
                n.language == "rust"
                    && !n.synthetic
                    && n.attributes.iter().any(|a| a == "macro")
            })
            .collect();
        ids.sort_by_key(|(id, _)| **id);
        for (id, node) in ids {
            if let Some((f, line)) = rust_macro_sites.get(node.simple_name.as_str()) {
                set.push(
                    graph,
                    *id,
                    RootKind::TopLevelInvocation,
                    "toplevel:macro-invocation",
                    format!(
                        "macro invoked outside any function at {}:{line}",
                        f.path.display()
                    ),
                    &mut seen,
                );
            }
        }
    }

    // Bases of the definitions a contract lifecycle name could root, and
    // the Erlang files declaring a behaviour.
    let mut contract_bases: HashMap<(FileId, u32), bool> = HashMap::new();
    let behaviour_files: HashSet<FileId> = crate::frameworks::otp_callback_modules(facts);
    for f in facts {
        let Some((_, names)) = CONTRACT_LIFECYCLE.iter().find(|(l, _)| *l == f.language)
        else {
            continue;
        };
        for d in &f.definitions {
            if names.contains(&d.simple_name.as_str()) {
                contract_bases.insert((f.file, d.start_byte), !d.base_types.is_empty());
            }
        }
    }

    // Scala constructors that run their class's body.
    let scala_bodies: HashSet<(FileId, u32)> = facts
        .iter()
        .filter(|f| f.language == "scala")
        .flat_map(|f| f.definitions.iter().map(move |d| (f.file, d)))
        .filter(|(_, d)| d.variant == cgg_core::DefVariant::Constructor && d.has_body)
        .map(|(file, d)| (file, d.start_byte))
        .collect();

    // --- Rule: a member of a well-known outside contract ---------------
    //
    // A member of a class deriving, directly or through the tree's own
    // classes, from a standard-library or test-library type the tree does
    // not declare (`cgg_core::stdlib::OUTSIDE_CONTRACTS`: Dart
    // `Matcher.describe`, Java `Comparable.compareTo`, Python
    // `logging.Handler.emit`) is called by that library. A contract member
    // an ancestor the tree declares also declares is reached through that
    // declaration's dispatch instead.
    outside_contract_members(graph, facts, &mut set, &mut seen);

    // The functions a behaviour asks of an Erlang module declaring it.
    behaviour_callbacks(graph, facts, &mut set, &mut seen);

    let zig = ZigRoots::build(facts);

    // --- Remaining per-node rules ---------------------------------------
    for (id, node) in &graph.callables {
        if node.synthetic {
            continue;
        }
        let lang = node.language.as_str();
        let test_suffix = (lang == "rust").then_some("_test");
        if (test_attr(node, test_suffix).is_some()
            || (is_test_name(lang, &node.simple_name) && in_go_test_file(graph, node)))
            && let Some(pos) = graph.callables.get_index_of(id)
        {
            set.coverage_test.push(pos as u32);
        }

        // KV event bindings are invoked by the Kivy runtime, not by
        // anything in the analyzed Python. Treat every kivy callable as
        // a lifecycle root so the Python methods they call stay live.
        if lang == "kivy" {
            set.push(
                graph,
                *id,
                RootKind::LifecycleCallback,
                "kivy:kv-binding",
                "KV event binding invoked by the Kivy runtime".into(),
                &mut seen,
            );
            continue;
        }

        // A proto `rpc` or an OpenAPI operation is called by remote
        // clients: rooting it keeps the implementation the descriptor
        // linker found (and everything that calls) live.
        if crate::descriptor::is_descriptor_operation(node) {
            set.push(
                graph,
                *id,
                RootKind::FrameworkCallback,
                "descriptor:operation",
                format!("{} operation served to remote clients", node.language),
                &mut seen,
            );
            continue;
        }

        // Program entry points.
        let lang_entries = LANG_ENTRY
            .iter()
            .find(|(l, _)| *l == lang)
            .map(|(_, n)| *n)
            .unwrap_or(&[]);
        if UNIVERSAL_ENTRY.contains(&node.simple_name.as_str())
            || lang_entries.contains(&node.simple_name.as_str())
            || ENTRY_ATTR
                .iter()
                .any(|(l, a)| *l == lang && node.attributes.iter().any(|n| n == a))
        {
            set.push(
                graph,
                *id,
                RootKind::ProgramEntry,
                "builtin:main",
                format!("entry point `{}`", node.simple_name),
                &mut seen,
            );
            continue;
        }

        if lang == "zig"
            && let Some((kind, rule, why)) = zig.root(node)
        {
            set.push(graph, *id, kind, rule, why, &mut seen);
            continue;
        }

        // OCaml `let _ = start ()`: it runs when the module is loaded, and
        // binds no name to read.
        if lang == "ocaml" && node.simple_name == "_" {
            set.push(
                graph,
                *id,
                RootKind::TopLevelInvocation,
                "toplevel:invocation",
                "a module-level `let _`, run when the module is loaded".into(),
                &mut seen,
            );
            continue;
        }

        // FFI exports: callers are outside this tree by definition.
        // Uses the shared classifier so the export/import distinction is
        // decided in exactly one place.
        if let Some((family, crate::ffi::FfiDirection::Export)) =
            crate::ffi::classify_ffi(&node.attributes)
        {
            set.push(
                graph,
                *id,
                RootKind::FfiExport,
                "ffi:export",
                format!("exported over {family}"),
                &mut seen,
            );
            continue;
        }
        if let Some(a) = has_attr(&node.attributes, FFI_EXPORT_ATTRS) {
            set.push(graph, *id, RootKind::FfiExport, "ffi:export", a, &mut seen);
            continue;
        }

        // Test cases and harness hooks.
        if let Some(a) = test_attr(node, test_suffix) {
            set.push(
                graph,
                *id,
                RootKind::TestEntry,
                "builtin:test-attr",
                a,
                &mut seen,
            );
            continue;
        }
        if is_test_name(lang, &node.simple_name) && in_go_test_file(graph, node) {
            set.push(
                graph,
                *id,
                RootKind::TestEntry,
                "builtin:test-name",
                format!("name `{}` matches a test convention", node.simple_name),
                &mut seen,
            );
            continue;
        }

        // rstest's `#[fixture]` builds a test's argument; in Rust no
        // other framework's marker is spelled so. It was a production root
        // before, so it still counts toward root coverage.
        if lang == "rust"
            && let Some(a) = has_path_attr(&node.attributes, &["fixture"], None)
        {
            if let Some(pos) = graph.callables.get_index_of(id) {
                set.coverage_test.push(pos as u32);
            }
            set.push(
                graph,
                *id,
                RootKind::TestEntry,
                "builtin:test-attr",
                a,
                &mut seen,
            );
            continue;
        }

        // Framework callbacks.
        // A Verilog `task` is a routine like any other, no marker.
        if lang != "verilog"
            && let Some(a) = has_path_attr(&node.attributes, FRAMEWORK_ATTRS, None)
        {
            set.push(
                graph,
                *id,
                RootKind::FrameworkCallback,
                "builtin:framework-attr",
                a,
                &mut seen,
            );
            continue;
        }

        // A web framework's response conversion (`IntoResponse`,
        // `Responder`) is invoked by the framework on whatever a handler
        // returns — but only on the type actually returned. `Result<_,
        // AppError>` hands `AppError` to it; `Json<Resp>` hands it `Json`,
        // and `Resp`'s own impl is never called. So the impl is a root only
        // when some function's return type names its type outside a
        // wrapper that has a conversion of its own.
        if lang == "rust"
            && node
                .trait_impl_target
                .as_deref()
                .is_some_and(|t| RESPONSE_TRAITS.contains(&t))
            && let Some(ty) = crate::names::owner_from_qn(&node.qualified_name)
            && returned_unwrapped.contains(ty)
        {
            set.push(
                graph,
                *id,
                RootKind::FrameworkCallback,
                "rust:returned-response",
                format!("`{ty}` is returned by a handler; the framework converts it"),
                &mut seen,
            );
            continue;
        }

        // A Clojure method implementing a protocol or interface the tree
        // does not declare (`(reify Runnable (run [_] …))`, a Java
        // listener's `proxy`): the outside code that holds the object
        // calls it. An Elixir `defimpl Jason.Encoder` the same.
        if matches!(lang, "clojure" | "elixir")
            && !node.attributes.iter().any(|a| a == "abstract")
            && let Some(p) = node
                .attributes
                .iter()
                .find_map(|a| a.strip_prefix(cgg_core::CLOJURE_PROTOCOL_ATTR))
            // `__deriving__` is what `@derive P` runs.
            && (!declared_protocols.contains(p) || node.simple_name == "__deriving__")
        {
            set.push(
                graph,
                *id,
                RootKind::LifecycleCallback,
                if lang == "elixir" {
                    "elixir:external-contract"
                } else {
                    "clojure:external-contract"
                },
                format!("implements `{p}`, declared outside the tree"),
                &mut seen,
            );
            continue;
        }
        // The same for an instance of a class the tree does not declare
        // (`instance Show T`): the library that takes the value calls it.
        if lang == "haskell"
            && let Some(class) = crate::haskell_modules::class_of(&node.attributes)
            && !haskell_classes.contains(class)
        {
            set.push(
                graph,
                *id,
                RootKind::LifecycleCallback,
                "haskell:external-contract",
                format!("an instance of `{class}`, declared outside the tree"),
                &mut seen,
            );
            continue;
        }
        // A method of a SystemVerilog class whose base is outside the tree
        // (`uvm_test`): the base runs `build_phase`, `body`, `write`.
        if let Some(base) = verilog_contracts.get(id) {
            set.push(
                graph,
                *id,
                RootKind::LifecycleCallback,
                "verilog:external-contract",
                format!(
                    "a method of a class derived from `{base}`, declared outside the tree"
                ),
                &mut seen,
            );
            continue;
        }
        // R: a `print` method, an exported function, a class's method.
        if lang == "r"
            && let Some(why) = r_run.get(&(node.file, node.start_byte))
        {
            set.push(
                graph,
                *id,
                RootKind::LifecycleCallback,
                "r:run-from-outside",
                why.clone(),
                &mut seen,
            );
            continue;
        }
        // A Nix module, package or overlay file: a configuration, a flake or
        // `nix-build` loads it by its path.
        if node.attributes.iter().any(|a| a == cgg_core::NIX_FILE_ATTR) {
            set.push(
                graph,
                *id,
                RootKind::LifecycleCallback,
                "nix:file",
                "a file Nix loads by its path".to_string(),
                &mut seen,
            );
            continue;
        }
        // `(defn -run [this] …)` in a `:gen-class` namespace: Java calls
        // it through the class.
        if lang == "clojure"
            && node
                .attributes
                .iter()
                .any(|a| a == cgg_core::CLOJURE_GEN_CLASS_ATTR)
        {
            set.push(
                graph,
                *id,
                RootKind::LifecycleCallback,
                "clojure:gen-class",
                "a method of the class `:gen-class` generates".to_string(),
                &mut seen,
            );
            continue;
        }
        // A `defmethod` of a multimethod the tree does not declare
        // (`print-method`, a library's): the library dispatches to it.
        if lang == "clojure"
            && let Some(m) = node
                .attributes
                .iter()
                .find_map(|a| a.strip_prefix(cgg_core::CLOJURE_MULTIMETHOD_ATTR))
            && m != node.qualified_name
            && !clojure_multimethods.contains(m)
        {
            set.push(
                graph,
                *id,
                RootKind::LifecycleCallback,
                "clojure:external-contract",
                format!("a method of `{m}`, declared outside the tree"),
                &mut seen,
            );
            continue;
        }

        // The simulator (or the hardware) elaborates these and runs them.
        if matches!(lang, "vhdl" | "verilog")
            && let Some((kind, rule, why)) =
                node.attributes.iter().find_map(|a| match a.as_str() {
                    cgg_core::VHDL_PROCESS_ATTR => Some((
                        RootKind::LifecycleCallback,
                        "vhdl:process",
                        "run by the simulator",
                    )),
                    cgg_core::VHDL_ARCHITECTURE_ATTR => Some((
                        RootKind::LifecycleCallback,
                        "vhdl:architecture",
                        "elaborated with its entity",
                    )),
                    cgg_core::HDL_TESTBENCH_ATTR => Some((
                        RootKind::TestEntry,
                        "hdl:testbench",
                        "a unit without ports, simulated as the top",
                    )),
                    cgg_core::HDL_INTERFACE_ATTR => Some((
                        RootKind::LifecycleCallback,
                        "verilog:interface",
                        "elaborated with the design that names it",
                    )),
                    cgg_core::DPI_EXPORT_ATTR => Some((
                        RootKind::LifecycleCallback,
                        "verilog:dpi-export",
                        "exported to C",
                    )),
                    cgg_core::RANDOMIZE_HOOK_ATTR => Some((
                        RootKind::LifecycleCallback,
                        "verilog:randomize",
                        "run by `randomize()`",
                    )),
                    _ => None,
                })
        {
            set.push(graph, *id, kind, rule, why.to_string(), &mut seen);
            continue;
        }

        // The database fires a trigger; nothing calls it by name.
        if lang == "sql"
            && node
                .attributes
                .iter()
                .any(|a| a == cgg_core::SQL_TRIGGER_ATTR)
        {
            set.push(
                graph,
                *id,
                RootKind::LifecycleCallback,
                "sql:trigger",
                "fired by the database".to_string(),
                &mut seen,
            );
            continue;
        }

        // Terraform applies every resource and prints every output; only
        // what exists to be read can be unused.
        if lang == "hcl"
            && !HCL_READ_ONLY
                .contains(&node.qualified_name.split("::").next().unwrap_or_default())
        {
            set.push(
                graph,
                *id,
                RootKind::LifecycleCallback,
                "hcl:applied",
                "applied by the tool that reads the file".to_string(),
                &mut seen,
            );
            continue;
        }

        // Trait methods invoked by syntax, an operator, or a derive. Not
        // for an impl a macro stamped out: rooting every generated
        // `Display`/`From` would make the whole generated surface — and
        // whatever it calls — live whether or not anything uses it.
        if lang == "rust"
            && !node.attributes.iter().any(|a| a.starts_with("macro:"))
            && let Some(t) = &node.trait_impl_target
        {
            // `trait_impl_target` keeps generic arguments, so
            // `From<OutputFormatArg>` must be compared as `From`.
            let bare = t.split('<').next().unwrap_or(t).trim();
            if IMPLICIT_RUST_TRAITS.contains(&bare) {
                set.push(
                    graph,
                    *id,
                    RootKind::LifecycleCallback,
                    "rust:implicit-trait",
                    format!("implements `{bare}`, invoked implicitly"),
                    &mut seen,
                );
                continue;
            }
        }

        // A Kotlin operator is called by syntax: a use whose receiver has
        // no known type draws no edge.
        if lang == "kotlin"
            && !node.synthetic
            && crate::kotlin_operators::is_operator(&node.signature_hint)
        {
            set.push(
                graph,
                *id,
                RootKind::LifecycleCallback,
                "kotlin:operator",
                "an `operator fun`, called by syntax".to_string(),
                &mut seen,
            );
            continue;
        }

        // Runtime-invoked lifecycle and conventional names.
        let lifecycle = LIFECYCLE
            .iter()
            .find(|(l, _)| *l == lang)
            .map(|(_, n)| *n)
            .unwrap_or(&[]);
        // A C# static constructor (`static Foo() { … }`) runs on the
        // type's first use, like a JVM `static { … }` block.
        let static_ctor = lang == "csharp"
            && node.kind == CallableKind::Constructor
            && node
                .signature_hint
                .split_whitespace()
                .any(|w| w == "static");
        // The body of a Scala class or trait runs whenever an instance is
        // built, often by what the source does not show: a class below it
        // (`extends Base`), a test runner, an injector.
        let class_body = lang == "scala"
            && node.kind == CallableKind::Constructor
            && scala_bodies.contains(&(node.file, node.start_byte));
        // The garbage collector runs a finalizer (`~Type()`).
        let finalizer = lang == "csharp" && node.kind == CallableKind::Destructor;
        // A JSP page's body (`cgg_lang::jsp`): the servlet container runs
        // it for a request, and its `_jspService_N` continuations with it.
        let jsp_page = lang == "java"
            && node.simple_name.starts_with(cgg_core::JSP_SERVICE_METHOD)
            && crate::names::owner_from_qn(&node.qualified_name)
                .is_some_and(|o| o.starts_with("Jsp_"));
        // A Razor view's body (`cgg_lang::razor`): the MVC runtime renders
        // it, and its `Execute_N` continuations with it.
        let razor_view = lang == "csharp"
            && node.simple_name.starts_with(cgg_core::RAZOR_PAGE_METHOD)
            && crate::names::owner_from_qn(&node.qualified_name)
                .is_some_and(|o| o.starts_with("Razor_"));
        // A HAML or ERB view's body (`cgg_lang::haml`, `erb`): Rails
        // renders it.
        let haml_view = lang == "ruby"
            && node.simple_name == cgg_core::HAML_VIEW_METHOD
            && crate::names::owner_from_qn(&node.qualified_name)
                .is_some_and(cgg_core::is_ruby_view_class);
        // An EEx/HEEx template's body (`cgg_lang::eex`): Phoenix renders it.
        let eex_view = lang == "elixir"
            && node.simple_name == cgg_core::HAML_VIEW_METHOD
            && crate::names::owner_from_qn(&node.qualified_name)
                .is_some_and(|o| o.starts_with(cgg_core::EEX_CLASS_PREFIX));
        // A Jinja/Django template's function (`cgg_lang::jinja`): the
        // template engine renders it.
        let jinja_template = lang == "python"
            && node.start_line == 1
            && node
                .simple_name
                .starts_with(cgg_core::JINJA_FUNCTION_PREFIX)
            && node.qualified_name.rsplit('.').next() == Some(node.simple_name.as_str());
        let contract = CONTRACT_LIFECYCLE
            .iter()
            .find(|(l, _)| *l == lang)
            .is_some_and(|(_, n)| n.contains(&node.simple_name.as_str()))
            && fulfils_contract(node, &contract_bases, &behaviour_files);
        if lifecycle.contains(&node.simple_name.as_str())
            || contract
            || jinja_template
            || static_ctor
            || class_body
            || finalizer
            || jsp_page
            || razor_view
            || haml_view
            || eex_view
            || if matches!(lang, "javascript" | "typescript") {
                JS_CONVENTIONAL_METHODS.contains(&node.simple_name.as_str())
            } else {
                CONVENTIONAL_METHODS.contains(&node.simple_name.as_str())
            }
            || (DUNDER_LANGS.contains(&lang) && is_dunder(&node.simple_name))
            // Every Dart class overrides `Object`'s, as it does `hashCode`.
            || (lang == "dart" && node.simple_name == "operator==")
            || (lang == "php"
                && node.kind != CallableKind::Function
                && PHP_MAGIC_METHODS
                    .contains(&node.simple_name.to_ascii_lowercase().as_str()))
        {
            set.push(
                graph,
                *id,
                RootKind::LifecycleCallback,
                "builtin:lifecycle",
                format!("`{}` is invoked by the runtime", node.simple_name),
                &mut seen,
            );
            continue;
        }
    }

    // --- Rule: declared exports are public API ---------------------------
    //
    // An exported name is reachable from outside the analyzed tree by
    // definition, so nothing inside it needs to call it.
    let mut exported: HashSet<String> = HashSet::new();
    for f in facts {
        for e in &f.exports {
            // PowerShell's are read by module below.
            if !e.kind.starts_with("ps-") {
                exported.insert(e.name.clone());
            }
        }
    }
    powershell_module_exports(graph, facts, &mut set, &mut seen);
    if !exported.is_empty() {
        for (id, node) in &graph.callables {
            if node.synthetic {
                continue;
            }
            if exported.contains(&node.simple_name) {
                set.push(
                    graph,
                    *id,
                    RootKind::ExportedApi,
                    "lang:export",
                    format!("exported as `{}`", node.simple_name),
                    &mut seen,
                );
            }
        }
    }

    let reexported = collect_rust_reexports(facts);
    if !reexported.is_empty() {
        for (id, node) in &graph.callables {
            if node.synthetic || node.language != "rust" {
                continue;
            }
            let last = node
                .qualified_name
                .rsplit("::")
                .next()
                .unwrap_or(&node.qualified_name);
            if reexported.contains(last) {
                set.push(
                    graph,
                    *id,
                    RootKind::ExportedApi,
                    "rust:reexport",
                    format!("re-exported via `pub use` as `{last}`"),
                    &mut seen,
                );
            }
        }
    }

    // --- User-declared roots --------------------------------------------
    for (label, id) in user_matches {
        set.push(
            graph,
            *id,
            RootKind::UserDeclared,
            "user:roots",
            format!("matched `{label}`"),
            &mut seen,
        );
    }

    // Last: it reads which classes the rules above keep alive.
    for (id, detail) in php_container_constructors(graph, facts, &set.records) {
        set.push(
            graph,
            id,
            RootKind::LifecycleCallback,
            "php:container-constructor",
            detail,
            &mut seen,
        );
    }

    // Discovery order (IndexMap position), not hash order — this is a
    // user-facing report and graph order is the readable one.
    set.records
        .sort_by_cached_key(|a| graph.callables.get_index_of(&a.id));
    set.production.sort_unstable();
    set.test.sort_unstable();
    set.coverage_test.sort_unstable();
    for v in set.rules_by_language.values_mut() {
        v.sort();
    }
    set
}

/// The PHP constructors no `new` in the tree need reach: a class is built
/// by name, or by the container or framework that calls it. Such a class
/// is one
///
/// * the source names (`Foo::class`; a string holding its name, beside
///   `new $class`), which `make(Foo::class)`, a route table or `new $class`
///   constructs;
/// * another member of which is a root (a controller action, a command's
///   `handle`): whatever calls that built the object first. A magic method
///   says nothing here, because every one is a root;
/// * a library finds: the class, one it extends or a trait it uses names a
///   class of a namespace the tree does not declare as its base,
///   interface, trait or attribute, or as an attribute of a member
///   (`implements ProcessorInterface`, `#[AsLiveComponent]`). Not an
///   exception, which only `throw new` constructs;
/// * the constructor or root method of a class already found takes as a
///   parameter: a container builds it, or the implementations of an
///   interface, to pass it.
///
/// A class with no constructor of its own runs its base's. A constructor
/// `new Foo` reaches has an edge and needs no root, and one of a class
/// nothing names stays a finding.
fn php_container_constructors(
    graph: &Graph,
    facts: &[FileFacts],
    roots: &[RootRecord],
) -> Vec<(CallableId, String)> {
    let last = |t: &str| t.rsplit(['\\', ':']).next().unwrap_or(t).to_string();
    let mut ctors: HashMap<String, Vec<CallableId>> = HashMap::new();
    let mut members: HashMap<String, Vec<CallableId>> = HashMap::new();
    for (id, n) in &graph.callables {
        if n.language != "php" || n.synthetic {
            continue;
        }
        let Some(owner) = crate::names::owner_from_qn(&n.qualified_name) else {
            continue;
        };
        if n.simple_name.eq_ignore_ascii_case("__construct") {
            ctors.entry(last(owner)).or_default().push(*id);
        }
        members.entry(last(owner)).or_default().push(*id);
    }
    if ctors.is_empty() {
        return Vec::new();
    }
    let mut bases: HashMap<String, Vec<String>> = HashMap::new();
    let mut implementers: HashMap<String, Vec<String>> = HashMap::new();
    // In file order, so that which rule names a class first is stable.
    let mut queue: std::collections::VecDeque<(String, String)> =
        std::collections::VecDeque::new();
    for f in facts.iter().filter(|f| f.language == "php") {
        for c in &f.classes {
            let class = last(&c.class_qn);
            for b in &c.base_types {
                let b = last(b);
                implementers
                    .entry(b.clone())
                    .or_default()
                    .push(class.clone());
                bases.entry(class.clone()).or_default().push(b);
            }
        }
        for m in f.name_mentions.iter().filter(|m| m.via == "class-name") {
            if let Some((class, _)) = m.name.rsplit_once("::") {
                let class = last(class);
                let why = format!(
                    "`{class}` is named as a class ({}:{}), and constructed by name",
                    f.path.display(),
                    m.site_line
                );
                queue.push_back((class, why));
            }
        }
    }
    for (class, why) in php_classes_a_library_finds(facts) {
        queue.push_back((last(class), why));
    }
    let mut root_members: HashSet<CallableId> = HashSet::new();
    for r in roots.iter().filter(|r| r.rule != "builtin:lifecycle") {
        let Some(n) = graph.callables.get(&r.id).filter(|n| n.language == "php") else {
            continue;
        };
        if let Some(owner) = crate::names::owner_from_qn(&n.qualified_name) {
            root_members.insert(r.id);
            let class = last(owner);
            let why = format!(
                "whatever calls `{}` ({}) constructs `{class}`",
                n.qualified_name, r.rule
            );
            queue.push_back((class, why));
        }
    }
    let mut done: HashSet<String> = HashSet::new();
    let mut out = Vec::new();
    while let Some((class, why)) = queue.pop_front() {
        if !done.insert(class.clone()) {
            continue;
        }
        let own = ctors.get(&class).map(Vec::as_slice).unwrap_or(&[]);
        out.extend(own.iter().map(|c| (*c, why.clone())));
        if own.is_empty() {
            for b in bases.get(&class).into_iter().flatten() {
                queue.push_back((b.clone(), why.clone()));
            }
        }
        let injected = members
            .get(&class)
            .into_iter()
            .flatten()
            .filter(|m| root_members.contains(*m) || own.contains(*m));
        for m in injected {
            let Some(n) = graph.callables.get(m) else {
                continue;
            };
            for t in php_parameter_types(&n.signature_hint) {
                let t = last(t);
                let why = format!(
                    "`{}` takes a `{t}`, which its container constructs",
                    n.qualified_name
                );
                for i in implementers.get(&t).into_iter().flatten() {
                    queue.push_back((i.clone(), why.clone()));
                }
                queue.push_back((t, why));
            }
        }
    }
    out
}

/// The PHP classes that name a library's class (`FileFacts::php_contracts`),
/// themselves or through a class of the tree they derive from, each with
/// why it is constructed.
fn php_classes_a_library_finds(facts: &[FileFacts]) -> Vec<(&str, String)> {
    let php = || facts.iter().filter(|f| f.language == "php");
    let contracts: Vec<(&str, &[String])> = php()
        .flat_map(|f| &f.php_contracts)
        .map(|(c, names)| (c.as_str(), names.as_slice()))
        .collect();
    if contracts.is_empty() {
        return Vec::new();
    }
    let namespaces: HashSet<String> = php()
        .flat_map(|f| f.imports.iter().filter(|i| i.kind == "package"))
        .map(|i| i.path.to_ascii_lowercase())
        .collect();
    // A class below a namespace the tree declares is the tree's, whether or
    // not its own namespace holds a file.
    let of_tree = |name: &str| {
        let name = name.to_ascii_lowercase();
        name.match_indices('\\')
            .any(|(i, _)| namespaces.contains(&name[..i]))
    };
    let exception = |name: &str| name.ends_with("Exception") || name.ends_with("Error");
    let mut found: HashMap<String, String> = HashMap::new();
    let mut out: Vec<(&str, String)> = Vec::new();
    let mut queue: std::collections::VecDeque<&str> = std::collections::VecDeque::new();
    for (class, names) in &contracts {
        if names.iter().any(|n| exception(n)) || exception(class) {
            continue;
        }
        // A name without a namespace is PHP's own (`JsonSerializable`).
        if let Some(outside) = names.iter().find(|n| n.contains('\\') && !of_tree(n))
            && !found.contains_key(&class.to_ascii_lowercase())
        {
            found.insert(class.to_ascii_lowercase(), outside.clone());
            queue.push_back(class);
        }
    }
    let mut derived: HashMap<String, Vec<&str>> = HashMap::new();
    for f in php() {
        for c in f.classes.iter().filter(|c| !exception(&c.class_qn)) {
            for b in &c.base_types {
                let base = crate::libscope::php_class_fqn(f, c.line, b);
                derived.entry(base).or_default().push(&c.class_qn);
            }
        }
    }
    while let Some(class) = queue.pop_front() {
        let Some(outside) = found.get(&class.to_ascii_lowercase()).cloned() else {
            continue;
        };
        for d in derived
            .get(&class.to_ascii_lowercase())
            .into_iter()
            .flatten()
        {
            if found
                .insert(d.to_ascii_lowercase(), outside.clone())
                .is_none()
            {
                queue.push_back(d);
            }
        }
        out.push((
            class,
            format!("`{class}` names `{outside}`, whose library finds and constructs it"),
        ));
    }
    out
}

/// The class names a PHP signature declares its parameters with.
fn php_parameter_types(signature: &str) -> impl Iterator<Item = &str> {
    let params = signature.split_once('(').map_or("", |(_, p)| p);
    params
        .split(',')
        .filter_map(|p| p.split_once('$'))
        .flat_map(|(t, _)| {
            t.split(|c: char| !(c.is_alphanumeric() || matches!(c, '_' | '\\')))
        })
        .filter(|t| {
            t.trim_start_matches('\\')
                .starts_with(|c: char| c.is_uppercase())
        })
}

/// Roots the members of well-known outside contracts (see the rule in
/// [`discover_with`]), in callable order.
fn outside_contract_members(
    graph: &Graph,
    facts: &[FileFacts],
    set: &mut RootSet,
    seen: &mut HashSet<CallableId>,
) {
    let langs: HashSet<&str> = cgg_core::stdlib::OUTSIDE_CONTRACTS
        .iter()
        .map(|(l, _, _)| *l)
        .collect();
    if !graph
        .callables
        .values()
        .any(|c| langs.contains(c.language.as_str()))
    {
        return;
    }
    fn owner_of(c: &cgg_core::graph::CallableNode) -> Option<&str> {
        crate::names::owner_from_qn(&c.qualified_name).map(crate::dispatch::type_stem)
    }
    let declared_members: HashSet<(&str, &str, &str)> = graph
        .callables
        .values()
        .filter(|c| langs.contains(c.language.as_str()))
        .filter_map(|c| {
            owner_of(c).map(|o| (c.language.as_str(), o, c.simple_name.as_str()))
        })
        .collect();
    let hierarchy = crate::dispatch::ClassHierarchy::build_scoped(graph, facts);
    // What a method record itself names as its class's bases, where the class
    // records are exact: an anonymous class's (`new Base<T>() {…}`), which the
    // class around it does not have.
    let own_bases: HashMap<(FileId, u32), &[String]> = facts
        .iter()
        .filter(|f| {
            langs.contains(f.language.as_str())
                && crate::dispatch::CLASS_RECORDS_ARE_EXACT.contains(&f.language.as_str())
        })
        .flat_map(|f| f.definitions.iter().map(move |d| (f.file, d)))
        .filter(|(_, d)| !d.base_types.is_empty())
        .map(|(file, d)| ((file, d.start_byte), d.base_types.as_slice()))
        .collect();
    for (id, node) in &graph.callables {
        let lang = node.language.as_str();
        if node.synthetic || !langs.contains(lang) {
            continue;
        }
        let unnamed = hierarchy.unnamed_bases(node.file, node.start_byte);
        let owner = owner_of(node);
        if owner.is_none() && unnamed.is_none() {
            continue;
        }
        let name = node.simple_name.as_str();
        let mut ancestors: Vec<String> = Vec::new();
        for b in unnamed
            .or_else(|| own_bases.get(&(node.file, node.start_byte)).copied())
            .unwrap_or_default()
        {
            let b = crate::dispatch::type_stem(b);
            ancestors.push(b.to_string());
            ancestors.extend(hierarchy.ancestors(lang, b).iter().cloned());
        }
        // An anonymous class has none of the bases of the class around it.
        if let Some(owner) = owner.filter(|_| unnamed.is_none()) {
            ancestors.extend(hierarchy.ancestors(lang, owner).iter().cloned());
        }
        let mut contract: Option<&str> = None;
        for a in ancestors.iter() {
            if hierarchy.declares(lang, a) {
                if declared_members.contains(&(lang, a.as_str(), name)) {
                    contract = None;
                    break;
                }
            } else if contract.is_none() {
                let a = a.trim_start_matches(crate::class_scope::OUTSIDE_BASE);
                if cgg_core::stdlib::is_outside_contract_member(lang, a, name) {
                    contract = Some(a);
                }
            }
        }
        let Some(base) = contract else {
            continue;
        };
        set.push(
            graph,
            *id,
            RootKind::LifecycleCallback,
            "builtin:outside-contract",
            format!("`{name}` fulfils `{base}`, which its library calls"),
            seen,
        );
    }
}

/// Erlang: the functions of a module declaring `-behaviour(B)` that `B`
/// calls, by name and arity: the `-callback`s of a `B` in the tree, or
/// those of an OTP behaviour (`stdlib::ERLANG_OTP_CALLBACKS`).
fn behaviour_callbacks(
    graph: &Graph,
    facts: &[FileFacts],
    set: &mut RootSet,
    seen: &mut HashSet<CallableId>,
) {
    let mut declared: HashMap<&str, HashSet<(&str, u32)>> = HashMap::new();
    for e in facts
        .iter()
        .filter_map(|f| f.erlang.as_deref())
        .filter(|e| !e.callbacks.is_empty())
    {
        declared
            .entry(e.module.as_str())
            .or_default()
            .extend(e.callbacks.iter().map(|(n, a)| (n.as_str(), *a)));
    }
    // Per file, the callbacks its behaviours ask for and which asks.
    let mut asked: HashMap<FileId, HashMap<(&str, u32), &str>> = HashMap::new();
    for f in facts.iter().filter(|f| f.language == "erlang") {
        for b in f.imports.iter().filter(|i| i.kind == "behaviour") {
            let b = b.path.as_str();
            let of = asked.entry(f.file).or_default();
            if let Some(callbacks) = declared.get(b) {
                of.extend(callbacks.iter().map(|c| (*c, b)));
            } else if let Some((_, callbacks)) = cgg_core::stdlib::ERLANG_OTP_CALLBACKS
                .iter()
                .find(|(m, _)| *m == b)
            {
                of.extend(callbacks.iter().map(|c| (*c, b)));
            }
        }
    }
    if asked.is_empty() {
        return;
    }
    for (id, node) in &graph.callables {
        let Some(of) = asked.get(&node.file) else {
            continue;
        };
        let name = node.simple_name.as_str();
        let Some(arity) = crate::intra_file::clause_arity(&node.signature_hint, name)
        else {
            continue;
        };
        if let Some(b) = of.get(&(name, arity)) {
            set.push(
                graph,
                *id,
                RootKind::LifecycleCallback,
                "builtin:behaviour-callback",
                format!("`{name}/{arity}` is a callback of the behaviour `{b}`"),
                seen,
            );
        }
    }
}

/// Whether a callable carrying a [`CONTRACT_LIFECYCLE`] name sits where
/// the runtime calls it: a member of a class declaring a base (a Kotlin
/// one marked `override`), a function of an Erlang module declaring a
/// `-behaviour` or of an Elixir module that `use`s or declares one.
fn fulfils_contract(
    node: &cgg_core::graph::CallableNode,
    bases: &HashMap<(FileId, u32), bool>,
    behaviour_files: &HashSet<FileId>,
) -> bool {
    match node.language.as_str() {
        "erlang" => behaviour_files.contains(&node.file),
        "kotlin" => {
            node.attributes.iter().any(|a| a == "override")
                && bases
                    .get(&(node.file, node.start_byte))
                    .copied()
                    .unwrap_or(false)
        }
        _ => bases
            .get(&(node.file, node.start_byte))
            .copied()
            .unwrap_or(false),
    }
}

/// A Go test function counts only in a `_test.go` file, which is all
/// `go test` reads.
fn in_go_test_file(graph: &Graph, node: &cgg_core::graph::CallableNode) -> bool {
    node.language != "go"
        || graph.files.get(&node.file).is_some_and(|f| {
            f.path
                .file_name()
                .is_some_and(|n| n.to_string_lossy().ends_with("_test.go"))
        })
}

/// Directories that hold JS/TS libraries copied into a tree (`vendor`
/// itself is never walked).
const JS_VENDOR_DIRS: &[&str] = &[
    "vendors",
    "third_party",
    "third-party",
    "thirdparty",
    "bower_components",
    "jspm_packages",
    "web_modules",
];

/// A JS/TS file that is a library copied into the tree: under a
/// [`JS_VENDOR_DIRS`] directory. (A minified copy of a project file, a
/// `*.min.js` beside its source, calls what its source calls.)
fn is_vendored_js(path: &std::path::Path) -> bool {
    path.components().any(|c| {
        c.as_os_str()
            .to_str()
            .is_some_and(|c| JS_VENDOR_DIRS.contains(&c))
    })
}

fn is_dunder(name: &str) -> bool {
    name.starts_with("__") && name.ends_with("__") && name.len() > 4
}

/// Name-based test detection. A stopgap until real per-file test
/// classification lands; it is deliberately conservative, and notably
/// rejects vulture's `*test*` glob, which swallows `latest`, `contest`
/// and `protest`.
fn is_test_name(lang: &str, name: &str) -> bool {
    // `Test` then a word boundary: `TestFoo`, `Test_foo`, `Test2`, never
    // `Testing`, `Tester` or PowerShell's `Test-Path` verb form.
    let word_after = |prefix: &str| {
        name.strip_prefix(prefix)
            .and_then(|rest| rest.chars().next())
            .is_some_and(|c| !c.is_lowercase() && c != '-')
    };
    match lang {
        // `go test`'s own rule: the suffix must not start with a
        // lowercase letter.
        "go" => {
            matches!(name, "Test" | "Benchmark" | "Fuzz" | "Example")
                || word_after("Test")
                || word_after("Benchmark")
                || word_after("Fuzz")
                || word_after("Example")
        }
        "python" => name.starts_with("test_") || name == "setUp" || name == "tearDown",
        "ruby" => name.starts_with("test_"),
        "rust" => false, // covered by #[test]; a bare `test_` fn is not a test
        // Pester tests are `Describe`/`It` blocks, never functions, and
        // `Test-*` is an approved verb for production functions.
        "powershell" => false,
        _ => name.starts_with("test_") || name == "Test" || word_after("Test"),
    }
}

/// The functions a PowerShell module exports by name or pattern
/// (`FunctionsToExport` of its `.psd1` manifest, `Export-ModuleMember`),
/// among those defined under the module's directory. A bare `*` names none
/// in particular and roots nothing.
fn powershell_module_exports(
    graph: &Graph,
    facts: &[FileFacts],
    set: &mut RootSet,
    seen: &mut HashSet<CallableId>,
) {
    use cgg_lang::plugins::powershell::{
        PS_EXPORT_KIND, PS_MANIFEST_EXPORT_KIND, wildcard_matches,
    };
    let modules: Vec<(&std::path::Path, &std::path::Path, Vec<&str>)> = facts
        .iter()
        .filter(|f| f.language == "powershell")
        .filter_map(|f| {
            let names: Vec<&str> = f
                .exports
                .iter()
                .filter(|e| e.kind == PS_EXPORT_KIND || e.kind == PS_MANIFEST_EXPORT_KIND)
                .map(|e| e.name.as_str())
                .filter(|n| n.chars().any(|c| c != '*'))
                .collect();
            let dir = f.path.parent()?;
            (!names.is_empty()).then_some((dir, f.path.as_path(), names))
        })
        .collect();
    if modules.is_empty() {
        return;
    }
    for (id, node) in &graph.callables {
        if node.language != "powershell"
            || node.synthetic
            || node.qualified_name.contains('.')
        {
            continue;
        }
        let Some(path) = graph.files.get(&node.file).map(|f| f.path.as_path()) else {
            continue;
        };
        let by = modules.iter().find(|(dir, _, names)| {
            path.starts_with(dir)
                && names.iter().any(|n| wildcard_matches(n, &node.simple_name))
        });
        if let Some((_, module, _)) = by {
            let module = module
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_default();
            set.push(
                graph,
                *id,
                RootKind::ExportedApi,
                "lang:export",
                format!("exported by `{module}`"),
                seen,
            );
        }
    }
}

/// Names re-exported by a Rust `pub use`.
///
/// Reads `ImportRecord { kind: "pub-use" }` directly rather than
/// refactoring `cross_file::resolve`, whose re-export map is a local in
/// a 50 KB function.
fn collect_rust_reexports(facts: &[FileFacts]) -> HashSet<String> {
    let mut out = HashSet::new();
    for f in facts {
        if f.language != "rust" {
            continue;
        }
        for imp in &f.imports {
            if imp.kind != "pub-use" {
                continue;
            }
            let ImportRecord { path, alias, .. } = imp;
            let name = if alias.is_empty() {
                path.rsplit("::").next().unwrap_or(path).to_string()
            } else {
                alias.clone()
            };
            if !name.is_empty() && name != "*" {
                out.insert(name);
            }
        }
    }
    out
}

/// Minted closures ([`cgg_core::DefRecord::is_minted_closure`]) that no
/// other real callable of their file contains, as top-level roots.
fn minted_toplevel_closures(
    graph: &Graph,
    set: &mut RootSet,
    seen: &mut HashSet<CallableId>,
) {
    let minted = |n: &CallableNode| {
        n.synthetic
            && n.kind == CallableKind::Closure
            && n.attributes.iter().any(|a| a == "synthetic")
    };
    let mut by_file: HashMap<cgg_core::FileId, Vec<(u32, u32)>> = HashMap::new();
    let mut closures: Vec<(&CallableId, &CallableNode)> = Vec::new();
    for (id, n) in &graph.callables {
        if n.attributes
            .iter()
            .any(|a| a == cgg_core::MODULE_SCOPE_ATTR)
        {
            continue;
        }
        if minted(n) {
            closures.push((id, n));
        }
        by_file
            .entry(n.file)
            .or_default()
            .push((n.start_byte, n.end_byte));
    }
    for (id, n) in closures {
        let enclosed = by_file.get(&n.file).is_some_and(|spans| {
            spans.iter().any(|&(s, e)| {
                s <= n.start_byte
                    && n.end_byte <= e
                    && (s, e) != (n.start_byte, n.end_byte)
            })
        });
        if enclosed {
            continue;
        }
        let path = graph
            .files
            .get(&n.file)
            .map(|f| f.path.display().to_string())
            .unwrap_or_default();
        set.push(
            graph,
            *id,
            RootKind::TopLevelInvocation,
            "toplevel:invocation",
            format!("handed off at module top level at {path}:{}", n.start_line),
            seen,
        );
    }
}

/// What tells the Zig functions the build system, the standard library or
/// the linker call.
#[derive(Default)]
struct ZigRoots {
    /// Files named `build.zig`.
    build: HashSet<FileId>,
    /// Files that declare the program's entry.
    program: HashSet<FileId>,
    /// Files that are a struct with fields.
    structs: HashSet<FileId>,
    /// The file-level functions, by file and start.
    top: HashSet<(FileId, u32)>,
}

impl ZigRoots {
    fn build(facts: &[FileFacts]) -> Self {
        let mut out = Self::default();
        let entries = LANG_ENTRY
            .iter()
            .find(|(l, _)| *l == "zig")
            .map_or(&[][..], |(_, n)| *n);
        for f in facts.iter().filter(|f| f.language == "zig") {
            if f.path.file_name().is_some_and(|n| n == "build.zig") {
                out.build.insert(f.file);
            }
            if f.zig_values
                .iter()
                .any(|v| v.field && v.container == u32::MAX)
            {
                out.structs.insert(f.file);
            }
            for d in &f.definitions {
                if d.variant != cgg_core::DefVariant::FreeFunction {
                    continue;
                }
                out.top.insert((f.file, d.start_byte));
                let name = d.simple_name.as_str();
                if UNIVERSAL_ENTRY.contains(&name) || entries.contains(&name) {
                    out.program.insert(f.file);
                }
            }
        }
        out
    }

    fn root(
        &self,
        node: &cgg_core::graph::CallableNode,
    ) -> Option<(RootKind, &'static str, String)> {
        let sig = node.signature_hint.trim_start();
        let words = sig.split('(').next().unwrap_or("");
        let has = |w: &str| words.split_whitespace().any(|x| x == w);
        let name = node.simple_name.as_str();
        // `export fn f()`: the linker's, or the host's.
        if has("export") {
            return Some((
                RootKind::FfiExport,
                "ffi:export",
                format!("`export fn {name}`"),
            ));
        }
        if !has("pub") {
            return None;
        }
        let top = self.top.contains(&(node.file, node.start_byte));
        if top && name == "build" && self.build.contains(&node.file) {
            return Some((
                RootKind::ProgramEntry,
                "zig:build",
                "`zig build` runs the `build` of build.zig".into(),
            ));
        }
        // The panic handler of a program before `std.debug.FullPanic`.
        if top
            && name == "panic"
            && self.program.contains(&node.file)
            && sig.contains("noreturn")
        {
            return Some((
                RootKind::LifecycleCallback,
                "zig:panic",
                "`panic` of the file declaring the program's entry".into(),
            ));
        }
        let (_, params) = cgg_core::stdlib::ZIG_STD_HOOKS
            .iter()
            .find(|(n, _)| *n == name)
            .filter(|_| !top || self.structs.contains(&node.file))?;
        params.contains(&zig_param_count(sig)?).then(|| {
            (
                RootKind::LifecycleCallback,
                "zig:std-hook",
                format!("`{name}`, called by the standard library on the value's type"),
            )
        })
    }
}

/// The number of parameters a Zig signature declares.
fn zig_param_count(sig: &str) -> Option<usize> {
    let mut depth = 0u32;
    let mut count = 0usize;
    let mut text = false;
    for c in sig[sig.find('(')?..].chars() {
        match c {
            '(' | '[' | '{' => {
                text |= depth > 0;
                depth += 1;
            }
            ')' | ']' | '}' => {
                depth -= 1;
                if depth == 0 {
                    return Some(count + usize::from(text));
                }
            }
            ',' if depth == 1 => {
                count += usize::from(text);
                text = false;
            }
            c => text |= !c.is_whitespace(),
        }
    }
    None
}

fn zig_qualified_toplevel(
    graph: &Graph,
    facts: &[FileFacts],
    set: &mut RootSet,
    seen: &mut HashSet<CallableId>,
) {
    let zig: Vec<&FileFacts> = facts.iter().filter(|f| f.language == "zig").collect();
    if zig.is_empty() {
        return;
    }
    let mut by_file_name: HashMap<(cgg_core::FileId, &str), Vec<CallableId>> =
        HashMap::new();
    let mut file_by_path: HashMap<std::path::PathBuf, cgg_core::FileId> = HashMap::new();
    for (id, n) in &graph.callables {
        if n.language == "zig" && !n.synthetic {
            by_file_name
                .entry((n.file, n.simple_name.as_str()))
                .or_default()
                .push(*id);
        }
    }
    for f in &zig {
        file_by_path.insert(f.path.clone(), f.file);
    }
    for f in &zig {
        for r in f.references.iter().filter(|r| {
            r.value_ref
                && !r.receiver_hint.is_empty()
                && !f
                    .definitions
                    .iter()
                    .any(|d| d.start_byte <= r.site_byte && r.site_byte < d.end_byte)
        }) {
            let head = r.receiver_hint.split('.').next().unwrap_or("");
            // `const mod = @import("mod.zig")`: that file, beside this one.
            let target = f
                .imports
                .iter()
                .find(|i| {
                    i.kind == "import" && i.alias == head && i.path.ends_with(".zig")
                })
                .and_then(|i| {
                    let p = f.path.parent()?.join(&i.path);
                    let p = normalize_path(&p);
                    file_by_path.get(&p).copied()
                });
            let file = match target {
                Some(t) => t,
                // A module the tree does not hold.
                None if f.imports.iter().any(|i| i.alias == head) => continue,
                None => f.file,
            };
            let Some(ids) = by_file_name.get(&(file, r.name.as_str())) else {
                continue;
            };
            let path = f.path.display().to_string();
            for id in ids {
                set.push(
                    graph,
                    *id,
                    RootKind::TopLevelInvocation,
                    "toplevel:invocation",
                    format!("named at container level at {path}:{}", r.site_line),
                    seen,
                );
            }
        }
    }
}

/// `a/./b/../c` → `a/c`, lexically.
fn normalize_path(p: &std::path::Path) -> std::path::PathBuf {
    let mut out = std::path::PathBuf::new();
    for c in p.components() {
        match c {
            std::path::Component::CurDir => {}
            // A leading `..` (a root given as `../x`) must stay: popping
            // nothing dropped it, so the path matched no file.
            std::path::Component::ParentDir => {
                if matches!(
                    out.components().next_back(),
                    Some(std::path::Component::Normal(_))
                ) {
                    out.pop();
                } else {
                    out.push("..");
                }
            }
            other => out.push(other.as_os_str()),
        }
    }
    out
}

/// Julia methods that extend a generic function of an external module:
/// a definition named `M.f` (`function Logging.handle_message(…)`,
/// `Tables.columns(t::T) = …`) where `M` is a module some Julia file of
/// the tree imports (`using`/`import`, path head or alias), or `Base` /
/// `Core`, and no module of the tree is named `M`. The module's generic
/// dispatches to it; no call in the tree names the method itself.
fn julia_external_generics(
    graph: &Graph,
    facts: &[FileFacts],
    set: &mut RootSet,
    seen: &mut HashSet<CallableId>,
) {
    let jl: Vec<&FileFacts> = facts.iter().filter(|f| f.language == "julia").collect();
    if jl.is_empty() {
        return;
    }
    let mut imported: HashSet<&str> = ["Base", "Core"].into_iter().collect();
    for f in &jl {
        for i in &f.imports {
            if !matches!(i.kind.as_str(), "using" | "import") {
                continue;
            }
            let path = i.path.trim();
            if path.starts_with('.') {
                continue; // a relative import names a module of the tree
            }
            if let Some(head) = path.split(['.', ':', ' ', ',']).next()
                && !head.is_empty()
            {
                imported.insert(head);
            }
            if !i.alias.is_empty() {
                imported.insert(i.alias.as_str());
            }
        }
    }
    // Modules the tree declares: the scope segments of every qualified name.
    let mut tree_modules: HashSet<&str> = HashSet::new();
    for n in graph.callables.values() {
        if n.language != "julia" {
            continue;
        }
        if let Some(scope) = n
            .qualified_name
            .strip_suffix(n.simple_name.as_str())
            .map(|s| s.trim_end_matches('.'))
        {
            tree_modules.extend(scope.split('.').filter(|s| !s.is_empty()));
        }
    }
    let mut hits: Vec<(CallableId, &str)> = Vec::new();
    for (id, n) in &graph.callables {
        if n.language != "julia" || n.synthetic {
            continue;
        }
        let Some((head, _)) = n.simple_name.split_once('.') else {
            continue;
        };
        if imported.contains(head) && !tree_modules.contains(head) {
            hits.push((*id, head));
        }
    }
    // `+(a::T, b::T) = …`: run by `a + b`, which is no call site.
    for (id, n) in &graph.callables {
        if n.language == "julia"
            && !n.synthetic
            && n.simple_name.chars().all(|c| {
                c.is_ascii_punctuation()
                    || matches!(c, '÷' | '×' | '√' | '\u{2190}'..='\u{22ff}')
            })
        {
            set.push(
                graph,
                *id,
                RootKind::LifecycleCallback,
                "julia:operator",
                format!("runs where the operator `{}` is used", n.simple_name),
                seen,
            );
        }
    }
    // `import Base: show`, then `show(io, x::T) = …`; and `(m::T)(x) = …`,
    // which every call of a value of type `T` runs, most of them on values
    // whose type is not written.
    let by_place: HashMap<(cgg_core::FileId, u32), CallableId> = graph
        .callables
        .iter()
        .filter(|(_, n)| n.language == "julia" && !n.synthetic)
        .map(|(id, n)| ((n.file, n.start_byte), *id))
        .collect();
    for f in &jl {
        let Some(s) = f.julia_scopes.as_deref() else {
            continue;
        };
        for (at, module) in &s.extends {
            if let Some(id) = by_place.get(&(f.file, *at)) {
                hits.push((*id, module));
            }
        }
        for m in s.methods.iter().filter(|m| !m.called_type.is_empty()) {
            if let Some(id) = by_place.get(&(f.file, m.start_byte)) {
                set.push(
                    graph,
                    *id,
                    RootKind::LifecycleCallback,
                    "julia:callable-value",
                    format!("runs when a value of type `{}` is called", m.called_type),
                    seen,
                );
            }
        }
    }
    for (id, head) in hits {
        set.push(
            graph,
            id,
            RootKind::LifecycleCallback,
            "julia:external-generic",
            format!("extends a generic function of the external module `{head}`"),
            seen,
        );
    }
}

fn clojure_qualified_toplevel(
    graph: &Graph,
    facts: &[FileFacts],
    set: &mut RootSet,
    seen: &mut HashSet<CallableId>,
) {
    let clj: Vec<&FileFacts> = facts.iter().filter(|f| f.language == "clojure").collect();
    if clj.is_empty() {
        return;
    }
    let aliases: HashMap<cgg_core::FileId, HashMap<&str, &str>> = clj
        .iter()
        .map(|f| {
            let m = f
                .imports
                .iter()
                .filter(|i| i.kind == "require" && !i.alias.is_empty())
                .map(|i| (i.alias.as_str(), i.path.as_str()))
                .collect();
            (f.file, m)
        })
        .collect();
    let reexports: HashMap<&str, &str> = clj
        .iter()
        .flat_map(|f| f.imports.iter())
        .filter(|i| i.kind == cgg_core::CLOJURE_REEXPORT_KIND)
        .map(|i| (i.alias.as_str(), i.path.as_str()))
        .collect();
    let mut by_qn: HashMap<&str, Vec<CallableId>> = HashMap::new();
    for (id, n) in &graph.callables {
        if n.language == "clojure" && !n.synthetic {
            by_qn
                .entry(n.qualified_name.as_str())
                .or_default()
                .push(*id);
        }
    }
    // Every qualified site outside the file's definitions. A qualified
    // call resolves in another file, so the audit files it in the
    // external or no-candidate buckets rather than as a top-level site:
    // read it off the facts instead.
    for f in &clj {
        let Some(file_aliases) = aliases.get(&f.file) else {
            continue;
        };
        for r in &f.references {
            let Some((ns, name)) = r.name.split_once('/') else {
                continue;
            };
            if ns.is_empty()
                || name.is_empty()
                || !r.receiver_hint.is_empty() && !r.value_ref
                || f.definitions
                    .iter()
                    .any(|d| d.start_byte <= r.site_byte && r.site_byte < d.end_byte)
            {
                continue;
            }
            let ns = file_aliases.get(ns).copied().unwrap_or(ns);
            let mut qn = format!("{ns}/{name}");
            for _ in 0..8 {
                if by_qn.contains_key(qn.as_str()) {
                    break;
                }
                match reexports.get(qn.as_str()) {
                    Some(next) => qn = (*next).to_string(),
                    None => break,
                }
            }
            let Some(ids) = by_qn.get(qn.as_str()) else {
                continue;
            };
            let path = f.path.display().to_string();
            for id in ids {
                set.push(
                    graph,
                    *id,
                    RootKind::TopLevelInvocation,
                    "toplevel:invocation",
                    format!("called from module top level at {path}:{}", r.site_line),
                    seen,
                );
            }
        }
    }
}

/// Languages whose functions an assembly file's top-level symbol
/// references (vector and syscall tables) may name.
const ASM_LINKED_LANGS: &[&str] = &["c", "cpp"];

/// Languages whose class- or module-level value references name the
/// declaring file's own callables (see the top-level rule in
/// [`discover`]). Not OCaml, F# or Haskell: a bare name at module level
/// there is as often an `open`ed or imported module's (WS26b A/B: scoping
/// them only added 61 `medium` findings, removing none).
const FILE_SCOPED_VALUE_REF_LANGS: &[&str] = &[
    "ruby", "swift", "dart", "scala", "lua", "erlang", "clojure", "zig", "groovy",
];

/// `(file, site byte, name)` of the value-reference records of the
/// [`FILE_SCOPED_VALUE_REF_LANGS`] files.
/// Per JS/TS file, the names its relative imports bind, keyed by
/// `(file, receiver, name)` as a site writes them and mapped to the name
/// the module exports: `import { a as b } from './m'` gives `("", "b") ->
/// "a"`; `import * as h from './m'` and `const h = require('./m')` give
/// every `("h", x) -> x`, stored as `("h", "*")`. A default import names
/// no exported function by its own name and is left out.
fn js_toplevel_imported_names(facts: &[FileFacts]) -> JsImportedNames {
    let mut out = JsImportedNames::default();
    for f in facts
        .iter()
        .filter(|f| matches!(f.language.as_str(), "javascript" | "typescript"))
    {
        for imp in &f.imports {
            let p = imp.path.trim();
            if !(p.starts_with("./") || p.starts_with("../")) {
                continue;
            }
            match imp.kind.as_str() {
                "from-import" => {
                    for item in imp.alias.split(',') {
                        let item = item.trim();
                        let (orig, local) =
                            item.split_once(" as ").unwrap_or((item, item));
                        let (orig, local) = (orig.trim(), local.trim());
                        if orig.is_empty() || orig == "default" || orig == "*" {
                            continue;
                        }
                        out.names.insert(
                            (f.file, String::new(), local.to_string()),
                            orig.to_string(),
                        );
                    }
                }
                "import" if !imp.alias.is_empty() => {
                    out.namespaces.insert((f.file, imp.alias.clone()));
                }
                _ => {}
            }
        }
    }
    out
}

fn js_toplevel_import_uses(
    graph: &Graph,
    facts: &[FileFacts],
    set: &mut RootSet,
    seen: &mut HashSet<CallableId>,
) {
    let imported = js_toplevel_imported_names(facts);
    if imported.names.is_empty() && imported.namespaces.is_empty() {
        return;
    }
    let mut spans: HashMap<cgg_core::FileId, Vec<(u32, u32)>> = HashMap::new();
    for node in graph.callables.values() {
        if !node.synthetic {
            spans
                .entry(node.file)
                .or_default()
                .push((node.start_byte, node.end_byte));
        }
    }
    // (name exported, file, line) per top-level use, in file order.
    let mut wanted: HashMap<String, (cgg_core::FileId, u32)> = HashMap::new();
    for f in facts
        .iter()
        .filter(|f| matches!(f.language.as_str(), "javascript" | "typescript"))
    {
        let file_spans = spans.get(&f.file);
        for r in &f.references {
            let inside = file_spans.is_some_and(|v| {
                v.iter().any(|&(a, b)| a <= r.site_byte && r.site_byte < b)
            });
            if inside {
                continue;
            }
            if let Some(orig) =
                imported.get(&(f.file, r.receiver_hint.as_str(), r.name.as_str()))
            {
                wanted.entry(orig).or_insert((f.file, r.site_line));
            }
        }
    }
    if wanted.is_empty() {
        return;
    }
    for (id, node) in &graph.callables {
        if node.synthetic
            || !matches!(node.language.as_str(), "javascript" | "typescript")
        {
            continue;
        }
        let Some((file, line)) = wanted.get(&node.simple_name) else {
            continue;
        };
        let path = graph
            .files
            .get(file)
            .map(|f| f.path.display().to_string())
            .unwrap_or_default();
        set.push(
            graph,
            *id,
            RootKind::TopLevelInvocation,
            "toplevel:invocation",
            format!("imported and used at module top level at {path}:{line}"),
            seen,
        );
    }
}

#[derive(Default)]
struct JsImportedNames {
    names: HashMap<(cgg_core::FileId, String, String), String>,
    namespaces: HashSet<(cgg_core::FileId, String)>,
}

impl JsImportedNames {
    fn get(&self, key: &(cgg_core::FileId, &str, &str)) -> Option<String> {
        let (file, recv, name) = *key;
        if recv.is_empty() {
            return self
                .names
                .get(&(file, String::new(), name.to_string()))
                .cloned();
        }
        self.namespaces
            .contains(&(file, recv.to_string()))
            .then(|| name.to_string())
    }
}

fn own_file_value_sites(facts: &[FileFacts]) -> HashSet<(cgg_core::FileId, u32, &str)> {
    facts
        .iter()
        .filter(|f| FILE_SCOPED_VALUE_REF_LANGS.contains(&f.language.as_str()))
        .flat_map(|f| {
            f.references
                .iter()
                // A Zig value through a module or type (`mod.f`) names
                // that module's declaration, not this file's.
                // A Groovy `this.&m` in a field initializer is this class's.
                .filter(|r| {
                    r.value_ref
                        && match f.language.as_str() {
                            "zig" => r.receiver_hint.is_empty(),
                            "groovy" => r.receiver_hint == "this",
                            _ => true,
                        }
                })
                .map(move |r| (f.file, r.site_byte, r.name.as_str()))
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::deadcode::testutil::{graph_with, node};

    #[test]
    fn attribute_key_normalizes_every_syntax() {
        assert_eq!(attribute_key("#[test]"), "test");
        assert_eq!(attribute_key("#[tokio::test]"), "tokio::test");
        assert_eq!(attribute_key("@pytest.fixture"), "pytest.fixture");
        assert_eq!(attribute_key("@app.route('/x')"), "app.route");
        assert_eq!(attribute_key("[Fact]"), "Fact");
        assert_eq!(attribute_key("#[export_name = \"x\"]"), "export_name");
        // Lean: `@[export]` read `[export` until 0.14.0.
        assert_eq!(attribute_key("@[export]"), "export");
        assert_eq!(attribute_key("@[builtin_tactic]"), "builtin_tactic");
    }

    // WS18: a `::`-qualified attribute is read by its last segment, and
    // Rust's `*_test` macros are tests; a `.`-qualified decorator keeps
    // the exact comparison, so `@cache.get` is not a route.
    #[test]
    fn path_qualified_attributes_match_by_last_segment_only_for_paths() {
        let mut t = node(0, "c::t::a", "a", "rust");
        t.attributes = vec!["#[ntex::test]".into()];
        let mut r = node(1, "c::t::b", "b", "rust");
        r.attributes = vec!["#[crate::rt_test]".into()];
        let mut cmd = node(2, "c::cmd", "cmd", "rust");
        cmd.attributes = vec!["#[tauri::command]".into()];
        let mut cached = node(3, "m.lookup", "lookup", "python");
        cached.attributes = vec!["@cache.get".into()];
        let helper = node(4, "c::t::helper_test_data", "helper_test_data", "rust");
        let set = discover(&graph_with(vec![t, r, cmd, cached, helper]), &[], &[], &[]);
        let by_id = |i: u32| set.records.iter().find(|x| x.id.as_u32() == i);
        assert_eq!(by_id(0).map(|x| x.kind), Some(RootKind::TestEntry));
        assert_eq!(by_id(1).map(|x| x.kind), Some(RootKind::TestEntry));
        assert_eq!(by_id(2).map(|x| x.kind), Some(RootKind::FrameworkCallback));
        assert!(by_id(3).is_none(), "{:?}", set.records);
        assert!(by_id(4).is_none(), "{:?}", set.records);
    }

    // WS18: what a test-harness entry node points at is a test root, so
    // a test is never "only used by tests"; a non-test entry's target is
    // reached through the node and is not a root of its own.
    #[test]
    fn a_test_harness_node_roots_its_targets_as_tests() {
        let mut h = node(
            0,
            "<framework-entry>::test::cargo-test",
            "cargo-test",
            "rust",
        );
        h.synthetic = true;
        h.framework_entry = Some(cgg_core::frameworks::TrustKind::Test);
        let case = node(1, "c::t::a", "a", "rust");
        let mut g = graph_with(vec![h, case]);
        crate::deadcode::testutil::link(&mut g, 0, 1);
        let set = discover(&g, &[], &[], &[]);
        assert!(set.production.is_empty(), "{:?}", set.records);
        let case_root = set.records.iter().find(|r| r.id.as_u32() == 1);
        assert_eq!(case_root.map(|r| r.kind), Some(RootKind::TestEntry));
    }

    // Root coverage counts the tests the built-in rules recognise and the
    // test-class members that were production roots before WS18 — not
    // every case a framework harness enters.
    #[test]
    fn harness_reach_does_not_lift_root_coverage() {
        let mut h = node(0, "<framework-entry>::test::eunit", "eunit", "erlang");
        h.synthetic = true;
        h.framework_entry = Some(cgg_core::frameworks::TrustKind::Test);
        let case = node(1, "m:add_test", "add_test", "erlang");
        let mut g = graph_with(vec![h, case]);
        crate::deadcode::testutil::link(&mut g, 0, 1);
        let set = discover(&g, &[], &[], &[]);
        assert!(set.coverage_test.is_empty(), "{:?}", set.coverage_test);

        let mut p = node(
            0,
            "<framework-entry>::test::py-unittest",
            "py-unittest",
            "python",
        );
        p.synthetic = true;
        p.framework_entry = Some(cgg_core::frameworks::TrustKind::Test);
        let m = node(1, "m.T.check_a", "check_a", "python");
        let mut g = graph_with(vec![p, m]);
        crate::deadcode::testutil::link(&mut g, 0, 1);
        let set = discover(&g, &[], &[], &[]);
        assert_eq!(set.coverage_test, vec![1]);
    }

    // A harness rule added after WS18 roots its tests without lifting
    // coverage, whether it enters them through a node or marks them.
    #[test]
    fn a_newer_harness_rule_does_not_lift_root_coverage() {
        for (rule, language, counts) in [
            ("phpunit", "php", true),
            ("phpunit-vendor", "php", false),
            ("behat", "php", false),
            ("cpp-test-macros", "cpp", false),
            ("unity", "cpp", false),
            ("gtest-environment", "cpp", false),
            ("criterion-c", "c", false),
            ("cargo-bench", "rust", false),
        ] {
            let mut h = node(
                0,
                &format!("<framework-entry>::test::{rule}"),
                rule,
                language,
            );
            h.synthetic = true;
            h.framework_entry = Some(cgg_core::frameworks::TrustKind::Test);
            let entered = node(1, "T::a", "a", language);
            let marked = node(2, "T::b", "b", language);
            let mark = (format!("test:{rule}:base-type"), CallableId::new(2));
            let mut g = graph_with(vec![h, entered, marked]);
            crate::deadcode::testutil::link(&mut g, 0, 1);
            let set = discover(&g, &[], &[], &[mark]);
            let want: &[u32] = if counts { &[1, 2] } else { &[] };
            assert_eq!(set.coverage_test, want, "{rule}");
            assert!(set.test.contains(&1) && set.test.contains(&2), "{rule}");
            assert!(set.production.is_empty(), "{rule}");
        }
        // rstest's `#[fixture]` counted as a production root before it
        // became a test root.
        let mut f = node(0, "c::t::conn", "conn", "rust");
        f.attributes = vec!["#[fixture]".into()];
        let set = discover(&graph_with(vec![f]), &[], &[], &[]);
        assert_eq!((set.coverage_test, set.test), (vec![0], vec![0]));
    }

    #[test]
    fn main_is_a_production_root() {
        let g = graph_with(vec![node(0, "crate::main", "main", "rust")]);
        let set = discover(&g, &[], &[], &[]);
        assert_eq!(set.production.len(), 1);
        assert!(set.test.is_empty());
        assert_eq!(set.records[0].kind, RootKind::ProgramEntry);
    }

    #[test]
    fn ffi_exports_are_roots_because_callers_are_out_of_tree() {
        let mut n = node(0, "crate::ffi_entry", "ffi_entry", "rust");
        n.attributes = vec!["#[no_mangle]".into()];
        let set = discover(&graph_with(vec![n]), &[], &[], &[]);
        assert_eq!(set.records[0].kind, RootKind::FfiExport);
    }

    #[test]
    fn tests_are_a_separate_root_class_not_production() {
        let mut n = node(0, "crate::tests::it_works", "it_works", "rust");
        n.attributes = vec!["#[test]".into()];
        let set = discover(&graph_with(vec![n]), &[], &[], &[]);
        assert!(
            set.production.is_empty(),
            "a test must not be a production root"
        );
        assert_eq!(set.test.len(), 1);
        assert_eq!(set.records[0].kind, RootKind::TestEntry);
    }

    #[test]
    fn implicit_rust_traits_are_roots() {
        let mut n = node(0, "<F as Display>::fmt", "fmt", "rust");
        n.trait_impl_target = Some("Display".into());
        let set = discover(&graph_with(vec![n]), &[], &[], &[]);
        assert_eq!(set.records[0].kind, RootKind::LifecycleCallback);

        // A user trait is NOT implicitly invoked.
        let mut m = node(0, "<F as Storage>::put", "put", "rust");
        m.trait_impl_target = Some("Storage".into());
        assert!(
            discover(&graph_with(vec![m]), &[], &[], &[])
                .records
                .is_empty()
        );
    }

    #[test]
    fn go_test_naming_requires_more_than_the_prefix() {
        assert!(is_test_name("go", "TestFoo"));
        assert!(is_test_name("go", "Test"));
        assert!(is_test_name("go", "Benchmark"));
        assert!(!is_test_name("go", "Testing"));
        assert!(is_test_name("go", "Test_foo"));
        assert!(is_test_name("go", "ExampleFoo"));
        assert!(!is_test_name("powershell", "Test-Connection"));
        assert!(!is_test_name("java", "Tester"));
        assert!(is_test_name("java", "TestFoo"));
        assert!(
            !is_test_name("python", "latest"),
            "vulture's *test* glob bug"
        );
        assert!(!is_test_name("python", "contest"));
        assert!(is_test_name("python", "test_thing"));
    }

    // The wide-character entry points the Windows C runtime calls are
    // program entries in C and C++, like `main` and `WinMain`; elsewhere
    // the names mean nothing.
    #[test]
    fn windows_wide_entry_points_are_roots_in_c_and_cpp() {
        for lang in ["c", "cpp"] {
            for name in ["wmain", "wWinMain", "WinMain"] {
                let n = node(0, name, name, lang);
                let set = discover(&graph_with(vec![n]), &[], &[], &[]);
                assert_eq!(set.records.len(), 1, "{lang} {name}");
                assert_eq!(set.records[0].kind, RootKind::ProgramEntry);
            }
        }
        let n = node(0, "app.wmain", "wmain", "python");
        assert!(
            discover(&graph_with(vec![n]), &[], &[], &[])
                .records
                .is_empty()
        );
    }

    #[test]
    fn dunder_methods_are_runtime_invoked() {
        let n = node(0, "m.C.__init__", "__init__", "python");
        let set = discover(&graph_with(vec![n]), &[], &[], &[]);
        assert_eq!(set.records[0].kind, RootKind::LifecycleCallback);
        assert!(!is_dunder("__x"));
        assert!(!is_dunder("____"));
        assert!(is_dunder("__init__"));
    }

    #[test]
    fn synthetic_nodes_are_never_roots() {
        let mut n = node(0, "ext::main", "main", "rust");
        n.synthetic = true;
        assert!(
            discover(&graph_with(vec![n]), &[], &[], &[])
                .records
                .is_empty()
        );
    }

    #[test]
    fn roots_are_deduplicated_and_ordered_by_id() {
        let g = graph_with(vec![
            node(0, "crate::main", "main", "rust"),
            node(1, "crate::helper", "helper", "rust"),
        ]);
        // Declare main again as a user root; it must not appear twice.
        let set = discover(&g, &[], &[("^main$".into(), CallableId::new(0))], &[]);
        assert_eq!(set.records.len(), 1);
        assert_eq!(set.records[0].rule, "builtin:main");
    }

    #[test]
    fn generic_trait_arguments_do_not_defeat_the_implicit_trait_rule() {
        // `trait_impl_target` keeps generics, so an exact-match check
        // silently missed every parameterised std trait impl.
        let mut n = node(0, "<T as From<OutputFormatArg>>::from", "from", "rust");
        n.trait_impl_target = Some("From<OutputFormatArg>".into());
        let set = discover(&graph_with(vec![n]), &[], &[], &[]);
        assert_eq!(set.records.len(), 1, "From<...> should match From");
        assert_eq!(set.records[0].kind, RootKind::LifecycleCallback);
    }

    // F8: a response conversion is a root only for a type some function
    // returns unwrapped. `Result<_, AppError>` hands `AppError` to axum;
    // `Json<Resp>` hands it `Json`, so `Resp`'s own impl stays reportable.
    #[test]
    fn response_conversion_is_rooted_only_for_types_returned_unwrapped() {
        let mut err = node(
            0,
            "s::<AppError as IntoResponse>::into_response",
            "into_response",
            "rust",
        );
        err.trait_impl_target = Some("IntoResponse".into());
        let mut resp = node(
            1,
            "s::<Resp as IntoResponse>::into_response",
            "into_response",
            "rust",
        );
        resp.trait_impl_target = Some("IntoResponse".into());
        let mut h = node(2, "s::handler", "handler", "rust");
        h.signature_hint = "async fn handler() -> Result<Json<Resp>, AppError>".into();
        let set = discover(&graph_with(vec![err, resp, h]), &[], &[], &[]);
        let rooted: Vec<u32> = set.records.iter().map(|r| r.id.as_u32()).collect();
        assert!(rooted.contains(&0), "{rooted:?}");
        assert!(!rooted.contains(&1), "{rooted:?}");
    }

    #[test]
    fn serde_visitor_methods_are_runtime_invoked() {
        let mut n = node(0, "<R as Visitor<'de>>::visit_map", "visit_map", "rust");
        n.trait_impl_target = Some("Visitor<'de>".into());
        assert_eq!(
            discover(&graph_with(vec![n]), &[], &[], &[]).records.len(),
            1
        );
    }

    // A function passed as a value at module scope (`callback=_set_app`,
    // an Express middleware in a route list) is recorded as a value ref
    // with no enclosing callable. Relabelling that record must not cost
    // the callee its top-level root — measured on flask, it did: roots
    // fell 1024 -> 995 and 23 real uses became findings.
    // `--module-scope-calls`: the file's `<module>` caller runs on load,
    // so it is a root, and its callees are reached through it.
    #[test]
    fn the_module_scope_is_a_root() {
        let mut m = node(0, "<module>:app.py", "<module>", "python");
        m.synthetic = true;
        m.attributes = vec![cgg_core::MODULE_SCOPE_ATTR.into()];
        let set = discover(&graph_with(vec![m]), &[], &[], &[]);
        assert_eq!(set.production.len(), 1, "{:?}", set.records);
        assert_eq!(set.records[0].kind, RootKind::TopLevelInvocation);
    }

    #[test]
    fn a_module_scope_value_ref_is_a_toplevel_root() {
        let mut g = graph_with(vec![node(0, "app._set_app", "_set_app", "python")]);
        g.unresolved.push(cgg_core::AuditUnresolvedCall::new(
            None,
            cgg_core::FileId::new(0),
            7,
            70,
            "_set_app".into(),
            String::new(),
            cgg_core::UnresolvedReason::ValueRefNoEnclosing,
        ));
        let set = discover(&g, &[], &[], &[]);
        assert_eq!(set.production.len(), 1, "{:?}", set.records);
        assert_eq!(set.records[0].kind, RootKind::TopLevelInvocation);
    }

    // WS13: `crate::m!(..)` outside any function credits the macro `m`;
    // the same invocation inside a function does not (its call is an
    // edge or an unresolved site of its own), and a non-macro callable
    // of that name is never credited.
    #[test]
    fn a_rust_macro_invoked_by_path_at_module_level_is_a_root() {
        let mut m = node(0, "k::each", "each", "rust");
        m.attributes = vec!["macro".into()];
        let f = node(1, "k::other::each", "each", "rust");
        let mut inner = node(2, "k::inner", "inner", "rust");
        inner.attributes = vec!["macro".into()];
        let g = graph_with(vec![m, f, inner]);
        let mut facts = FileFacts::new(cgg_core::FileId::new(0), "a.rs".into(), "rust");
        facts.definitions.push(cgg_core::DefRecord {
            simple_name: "body".into(),
            qualified_name: "k::body".into(),
            start_byte: 100,
            end_byte: 200,
            ..Default::default()
        });
        for (name, byte) in [("crate::each", 10), ("crate::inner", 150)] {
            facts.references.push(cgg_core::RefRecord {
                name: name.into(),
                site_byte: byte,
                site_line: 1,
                macro_call: true,
                ..Default::default()
            });
        }
        let set = discover(&g, &[facts], &[], &[]);
        let rooted: Vec<u32> = set.records.iter().map(|r| r.id.as_u32()).collect();
        assert_eq!(rooted, vec![0], "{:?}", set.records);
        assert_eq!(set.records[0].kind, RootKind::TopLevelInvocation);
    }
}
