//! `--externals`: attribute every call that leaves the tree to the
//! library it belongs to.
//!
//! Runs once, after every resolver and after the audit reconciliation, so
//! a site is external only when nothing in the tree bound it. It reads
//! the per-file `stdlib_calls` / `external_calls` buckets, the import
//! records, the `RefRecord` behind each site and the
//! [`cgg_core::ExternalUse`] side channel. It writes nothing back: the
//! buckets, the graph and the facts leave exactly as they came in.
//!
//! Every bucket site is accounted for exactly once — under a library, as
//! `unattributed`, or as `withheld` when its kind was not selected.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};

use cgg_core::audit::{AuditFileRecord, AuditUnresolvedCall, UnresolvedReason};
use cgg_core::external::{module_is_stdlib, split_qualified_name};
use cgg_core::externals::{
    CallerUse, EXTERNALS_DISCLAIMER, EXTERNALS_SCHEMA, ExternalEvidence, ExternalKind,
    ExternalSite, ExternalTotals, ExternalUse, ExternalUseKind, ExternalsReport,
    ExternalsSpec, Handoff, ImportSite, LanguageCoverage, Library, SymbolUse,
    UnattributedGroup,
};
use cgg_core::graph::{Confidence, Graph, Uncertainty};
use cgg_core::ids::{CallableId, FileId};
use cgg_core::stdlib::{
    self, FORK_LIBRARY, JS_SPAWN_MODULES, LIBRARY_LOAD_APIS, OS_BINDING_MODULES,
    PROCESS_APIS_NEEDING_COMMAND_LITERAL, PROCESS_FORK_APIS, PROCESS_SPAWN_APIS,
    SHELL_BUILTINS, SYSTEM_APIS, c_header_class, externals_table, stdlib_library_name,
    under_stdlib_root,
};
use cgg_core::{FileFacts, RefRecord};

use crate::heads::{FileHeads, WorkspaceVocab};

mod classes;
mod ffi;
mod handles;
mod imported;
mod process;
mod receivers;
use process::{DYNAMIC, program_of};
use receivers::Receivers;

/// A shown site, for the graph: one edge from `caller` (or the file's
/// top level) to the `(kind, library, symbol)` leaf.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LeafSite {
    pub kind: ExternalKind,
    pub library: String,
    pub symbol: String,
    pub caller: Option<CallableId>,
    pub file: FileId,
    pub line: u32,
    pub byte: u32,
    pub confidence: Confidence,
}

/// The report, plus the leaf sites the graph is built from.
#[derive(Clone, Debug, Default)]
pub struct ExternalsInventory {
    pub report: ExternalsReport,
    pub leaves: Vec<LeafSite>,
    /// Every bucket site plus side-channel site counted, shown or not.
    /// Equal to the bucket totals plus the side-channel sites — the
    /// accounting invariant the tests check.
    pub accounted: u64,
    /// Decorators and annotations on in-tree callables whose head the
    /// file's imports (or a type propagated from a construction written
    /// through one) bind to a third-party library; language markers
    /// excluded. Read by [`unrecognised_decorators`] once entry detection
    /// has run.
    pub decorated: Vec<DecoratedSite>,
}

/// A decorator or annotation of a third-party library on an in-tree
/// callable (`@hub.expose("/run")` on `run_job`, `hub = fancyfw.Hub()`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DecoratedSite {
    pub callable: CallableId,
    pub qualified_name: String,
    pub language: String,
    pub library: String,
    /// The attribute as written.
    pub attribute: String,
    pub file: FileId,
}

/// The libraries whose decorators sit on callables no framework rule
/// entered, as `framework_coverage.seen_no_rules` rows: cgg saw the
/// library mark them and has no entry rules for it, so the callables have
/// no entry node. One row per `(library, language)`, in that order.
pub fn unrecognised_decorators(
    decorated: &[DecoratedSite],
    entered: &HashSet<CallableId>,
) -> Vec<cgg_core::frameworks::SeenFramework> {
    type Rows<'a> =
        BTreeMap<(&'a str, &'a str), (BTreeSet<FileId>, Vec<&'a DecoratedSite>)>;
    let mut by_lib: Rows = BTreeMap::new();
    for d in decorated.iter().filter(|d| !entered.contains(&d.callable)) {
        let e = by_lib
            .entry((d.library.as_str(), d.language.as_str()))
            .or_default();
        e.0.insert(d.file);
        if !e.1.iter().any(|x| x.callable == d.callable) {
            e.1.push(d);
        }
    }
    by_lib
        .into_iter()
        .map(|((library, language), (files, sites))| {
            let shown: Vec<String> = sites
                .iter()
                .take(3)
                .map(|d| {
                    let name = d
                        .qualified_name
                        .rsplit(['.', ':', '/'])
                        .next()
                        .unwrap_or("");
                    format!("{} on {name}", d.attribute)
                })
                .collect();
            let more = if sites.len() > 3 { ", …" } else { "" };
            cgg_core::frameworks::SeenFramework {
                id: library.to_string(),
                language: language.to_string(),
                files: files.len() as u32,
                reason: format!(
                    "third-party library `{library}` decorates {} in-tree callable(s) \
                     ({}{more}) and cgg has no entry rules for it: what calls them \
                     is outside the graph",
                    sites.len(),
                    shown.join("; ")
                ),
            }
        })
        .collect()
}

/// Where an import's module lives.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Class {
    Internal,
    Stdlib,
    System,
    External,
}

/// A local name an import binds.
#[derive(Clone, Debug)]
struct Bind {
    module: String,
    class: Class,
    /// The name is the module itself (`import requests`), not a symbol
    /// taken out of one (`from requests import post`).
    module_binding: bool,
}

/// Languages where a file or directory name is a name in scope without
/// an import (see [`TreeNames::names_in_scope`]).
const FILE_NAMES_IN_SCOPE: &[&str] = &[
    "ocaml", "fsharp", "erlang", "elixir", "haskell", "lean", "rust", "ruby", "php",
    "perl",
];

/// One classified import, for the inventory.
#[derive(Clone, Debug)]
struct ClassifiedImport {
    module: String,
    alias: String,
    line: u32,
    class: Class,
}

/// Names the tree declares, per language: what makes an import internal
/// in the languages `heads.rs` does not judge.
#[derive(Default)]
struct TreeNames {
    /// (language, name): first segments of qualified names, declared
    /// packages and their heads, file stems and directory names.
    names: HashMap<String, HashSet<String>>,
    /// The first segment of each definition's qualified name, by
    /// language: the namespaces and modules the tree declares, without
    /// the file and directory names `names` also holds.
    def_heads: HashMap<String, HashSet<String>>,
    /// Every analyzed file's path, `/`-separated, without extension.
    paths: Vec<String>,
    /// PHP names, lowercased.
    names_lower: HashSet<String>,
    /// The PHP namespaces the tree's files declare, lowercased.
    php_namespaces: HashSet<String>,
    /// `names` without the file stems and directory names, and without a
    /// definition's head that is only its own file's path (Python's
    /// `pkg.mod.f`): what code can name in a language where a file or
    /// directory name enters scope only through an import.
    declared: HashMap<String, HashSet<String>>,
    /// `paths` by their last segment.
    by_last: HashMap<String, Vec<String>>,
    /// JVM languages: the packages the tree declares (`package` clauses,
    /// and the lowercase segments heading a qualified name). JVM package
    /// names are reverse-domain, so a shared first segment (`com`, `io`,
    /// `org`) says nothing: only these make an import internal.
    jvm_packages: HashMap<String, HashSet<String>>,
}

/// Languages whose packages are reverse-domain names: an import is the
/// tree's only under a package the tree declares
/// ([`TreeNames::declares_jvm_package`]).
const JVM_LANGS: &[&str] = &["java", "kotlin", "scala", "groovy"];

impl TreeNames {
    fn build(facts: &[FileFacts]) -> Self {
        let mut t = TreeNames::default();
        for f in facts {
            let lang = f.language.as_str();
            // An Elixir `defimpl Jason.Encoder, for: T` is named by its
            // protocol, which makes neither the tree's.
            let impls: Vec<&str> = f
                .imports
                .iter()
                .filter(|i| i.kind == "elixir-impl")
                .map(|i| i.alias.as_str())
                .collect();
            let in_impl = |d: &cgg_core::DefRecord| {
                impls.iter().any(|m| {
                    d.qualified_name
                        .strip_prefix(m)
                        .is_some_and(|r| r.starts_with("::"))
                })
            };
            for d in f.definitions.iter().filter(|d| !in_impl(d)) {
                let head = d
                    .qualified_name
                    .split([':', '.', '/', '\\', '#'])
                    .find(|s| !s.is_empty())
                    .unwrap_or("");
                if !head.is_empty() {
                    t.def_heads
                        .entry(lang.to_string())
                        .or_default()
                        .insert(head.to_string());
                }
            }
            // The file's own path components: a definition head equal to
            // one is the path, not a name the code declares.
            let path_parts: HashSet<&str> = f
                .path
                .file_stem()
                .and_then(|s| s.to_str())
                .into_iter()
                .chain(f.path.parent().into_iter().flat_map(|p| {
                    p.components().filter_map(|c| match c {
                        std::path::Component::Normal(s) => s.to_str(),
                        _ => None,
                    })
                }))
                .collect();
            let mut declared: Vec<String> = Vec::new();
            let mut add = |n: &str| {
                let n = n.trim();
                if !n.is_empty() {
                    t.names
                        .entry(lang.to_string())
                        .or_default()
                        .insert(n.to_string());
                }
            };
            for d in f.definitions.iter().filter(|d| !in_impl(d)) {
                let head = d
                    .qualified_name
                    .split([':', '.', '/', '\\', '#'])
                    .find(|s| !s.is_empty())
                    .unwrap_or("");
                add(head);
                if !path_parts.contains(head) {
                    declared.push(head.to_string());
                }
            }
            for p in &f.packages {
                add(p);
                add(head_segment(p));
            }
            if JVM_LANGS.contains(&lang) {
                let pk = t.jvm_packages.entry(lang.to_string()).or_default();
                for p in &f.packages {
                    pk.insert(p.trim().to_string());
                }
                for imp in &f.imports {
                    if matches!(imp.kind.as_str(), "scala-package" | "package") {
                        pk.insert(imp.path.trim().to_string());
                    }
                }
                // `com.example.Service.run` (Groovy, Scala): the package
                // is the lowercase segments before the first type.
                for d in &f.definitions {
                    let segs: Vec<&str> = d
                        .qualified_name
                        .split(['.', ':'])
                        .filter(|s| !s.is_empty())
                        .collect();
                    let n = segs
                        .iter()
                        .take_while(|s| s.starts_with(|c: char| c.is_ascii_lowercase()))
                        .count();
                    // A package needs a type after it, and two segments
                    // (a bare `run` is a method, not a package).
                    if n >= 2 && n < segs.len() {
                        pk.insert(segs[..n].join("."));
                    }
                }
                pk.remove("");
            }
            for u in &f.external_uses {
                if u.kind == ExternalUseKind::Declares {
                    add(&u.module);
                }
            }
            for c in &f.classes {
                add(c.class_qn.rsplit(['.', ':', '\\']).next().unwrap_or(""));
            }
            for d in f.definitions.iter().filter(|d| !in_impl(d)) {
                // Every type segment of a qualified name: `Node` in
                // `crate::ast::Node::kind`.
                for seg in d.qualified_name.split([':', '.', '/', '\\', '#']) {
                    if seg.starts_with(char::is_uppercase) {
                        add(seg.split('<').next().unwrap_or(seg));
                    }
                }
            }
            for imp in &f.imports {
                if imp.kind == "crate-root" {
                    add(&imp.path);
                    add(head_segment(&imp.path));
                }
                if lang == "php" && imp.kind == "package" {
                    let ns = imp.path.trim().trim_matches('\\');
                    if !ns.is_empty() {
                        t.php_namespaces.insert(ns.to_ascii_lowercase());
                    }
                }
            }
            {
                let d = t.declared.entry(lang.to_string()).or_default();
                for n in declared {
                    d.insert(n);
                }
                for p in &f.packages {
                    d.insert(p.trim().to_string());
                    d.insert(head_segment(p).trim().to_string());
                }
                for u in &f.external_uses {
                    if u.kind == ExternalUseKind::Declares {
                        d.insert(u.module.trim().to_string());
                    }
                }
                for c in &f.classes {
                    d.insert(
                        c.class_qn
                            .rsplit(['.', ':', '\\'])
                            .next()
                            .unwrap_or("")
                            .to_string(),
                    );
                }
                for def in f.definitions.iter().filter(|d| !in_impl(d)) {
                    for seg in def.qualified_name.split([':', '.', '/', '\\', '#']) {
                        if seg.starts_with(char::is_uppercase) {
                            d.insert(seg.split('<').next().unwrap_or(seg).to_string());
                        }
                    }
                }
                for imp in &f.imports {
                    if imp.kind == "crate-root" {
                        d.insert(imp.path.trim().to_string());
                        d.insert(head_segment(&imp.path).trim().to_string());
                    }
                }
                d.remove("");
            }
            // A view template read as code (Jinja `.html` under
            // `templates/`, JSP, Razor, HAML/ERB, EEx) is no module: its
            // path names nothing an import reaches (`templates/django/`
            // does not make `from django import template` the tree's).
            if crate::heads::is_view_template(f) {
                continue;
            }
            if let Some(stem) = f.path.file_stem().and_then(|s| s.to_str()) {
                add(stem);
                // OCaml, F#, Haskell, Elixir: `util.ml` is module `Util`.
                let mut cap = stem.to_string();
                if let Some(c) = cap.get_mut(0..1) {
                    c.make_ascii_uppercase();
                }
                add(&cap);
            }
            // Inside the tree only: the directories it sits in are not
            // the tree's names.
            let tree = std::path::PathBuf::from(f.path_in_tree().into_owned());
            for c in tree.parent().into_iter().flat_map(|p| p.components()) {
                if let std::path::Component::Normal(s) = c
                    && let Some(s) = s.to_str()
                {
                    add(s);
                }
            }
            let p = tree.with_extension("");
            t.paths.push(p.to_string_lossy().replace('\\', "/"));
        }
        t.paths.sort();
        for p in &t.paths {
            let last = p.rsplit('/').next().unwrap_or(p).to_string();
            t.by_last.entry(last).or_default().push(p.clone());
        }
        t.names_lower = t
            .names
            .get("php")
            .into_iter()
            .flatten()
            .map(|n| n.to_ascii_lowercase())
            .collect();
        t
    }

    /// Whether `name`, written as the head of a receiver in `lang`, can
    /// name something of the tree's rather than a variable of that name.
    /// A file or directory name is in scope by itself only in the
    /// languages whose modules are their files (OCaml, F#, Erlang,
    /// Elixir, Haskell, Lean, Rust) or whose class names autoload from
    /// them (Ruby, PHP, Perl); anywhere else (`hub.ts`, `hub.py`, a `hub`
    /// directory) it takes an import, which binds the name.
    fn names_in_scope(&self, lang: &str, name: &str) -> bool {
        if FILE_NAMES_IN_SCOPE.contains(&lang) {
            return self.knows(lang, name);
        }
        self.declared.get(lang).is_some_and(|s| s.contains(name))
    }

    /// Whether a PHP name is a namespace the tree declares, or a class or
    /// function the tree declares directly in one (`App\Repository\X`
    /// under `namespace App\Repository;` with a class `X`), compared
    /// ignoring case as PHP does. Only the name's own namespace counts,
    /// never an ancestor (a tree declaring `namespace Vendor\App;` may
    /// still use a package's `Vendor\App\Common\f`), and the name must
    /// be the tree's too: Symfony's PHP config files declare the
    /// package's own `namespace …\Loader\Configurator;` to call its
    /// `service()`.
    fn declares_php_namespace(&self, name: &str) -> bool {
        if self.php_namespaces.is_empty() {
            return false;
        }
        let n = name.trim().trim_start_matches('\\');
        self.php_namespaces.contains(&n.to_ascii_lowercase())
            || n.rsplit_once('\\').is_some_and(|(ns, last)| {
                // The name as the tree writes it: a class `Service` is
                // not a function `service`.
                self.php_namespaces.contains(&ns.to_ascii_lowercase())
                    && self.names.get("php").is_some_and(|s| s.contains(last))
            })
    }

    /// JVM: whether the tree declares packages at all in `lang`, and if
    /// so whether `module` is one of them, below one, or a package one of
    /// them sits below (`import com.mycorp._` for `com.mycorp.app`).
    fn declares_jvm_package(&self, lang: &str, module: &str) -> Option<bool> {
        let pk = self.jvm_packages.get(lang).filter(|p| !p.is_empty())?;
        let m = module
            .trim()
            .trim_end_matches("._")
            .trim_end_matches(".*")
            .trim_end_matches('.');
        Some(pk.iter().any(|p| {
            m == p
                || m.strip_prefix(p.as_str())
                    .is_some_and(|r| r.starts_with('.'))
                || p.strip_prefix(m).is_some_and(|r| r.starts_with('.'))
        }))
    }

    /// JVM: whether `head` is the first segment of a package the tree
    /// declares (`com` for `com.mycorp.app`).
    fn is_jvm_package_root(&self, lang: &str, head: &str) -> bool {
        self.jvm_packages.get(lang).is_some_and(|pk| {
            pk.iter()
                .any(|p| p.split('.').next().is_some_and(|h| h == head))
        })
    }

    fn knows(&self, lang: &str, name: &str) -> bool {
        self.names.get(lang).is_some_and(|s| s.contains(name))
            // PHP namespaces and class names are case-insensitive.
            || (lang == "php" && self.names_lower.contains(&name.to_ascii_lowercase()))
    }

    /// Whether an include-style path names an analyzed file.
    fn names_file(&self, module: &str) -> bool {
        let m = module
            .trim()
            .trim_matches(['"', '\'', '<', '>'])
            .trim_start_matches("./");
        if m.is_empty() {
            return false;
        }
        let m = m.replace('\\', "/");
        let stem = std::path::Path::new(&m).with_extension("");
        let stem = stem.to_string_lossy();
        // Only paths with the same last segment can match: indexed, so a
        // lookup is not a scan of every file in the tree.
        let last = stem.rsplit('/').next().unwrap_or(&stem);
        self.by_last.get(last).is_some_and(|ps| {
            ps.iter().any(|p| {
                p.ends_with(stem.as_ref())
                    && (p.len() == stem.len() || p[..p.len() - stem.len()].ends_with('/'))
            })
        })
    }
}

/// The first segment of a module path.
fn head_segment(m: &str) -> &str {
    let m = m.trim().trim_start_matches(['@', ':', '\\']);
    m.split([':', '.', '/', '\\', '#'])
        .find(|s| !s.is_empty())
        .unwrap_or("")
}

/// The leading identifier of a receiver or qualifier: `os` in
/// `os.path`, `Command` in `Command::new("git").arg(…)`, `$x` in `$x->f`.
fn leading_ident(rh: &str) -> &str {
    let rh = rh.trim().trim_start_matches("::").trim_start_matches('\\');
    let end = rh
        .char_indices()
        .find(|&(i, c)| {
            !(c.is_alphanumeric() || c == '_' || (i == 0 && matches!(c, '$' | '@' | ':')))
        })
        .map_or(rh.len(), |(i, _)| i);
    &rh[..end]
}

/// The separator a language writes between module segments.
fn separator(lang: &str) -> &'static str {
    match lang {
        "rust" | "cpp" | "perl" | "ruby" | "php" | "c" | "objc" => "::",
        "clojure" => "/",
        "erlang" => ":",
        _ => ".",
    }
}

/// Map a module as written to its distribution unit.
fn library_of(lang: &str, module: &str, class: Class) -> String {
    let m = module.trim().trim_matches(['"', '\'']);
    // C# `global::System.Console`: the alias qualifier names the root
    // namespace and is no part of the library's name.
    let m = if lang == "csharp" {
        m.strip_prefix("global::").unwrap_or(m)
    } else {
        m
    };
    let segs = |sep: &[char]| -> Vec<&str> {
        m.split(sep).filter(|s| !s.is_empty()).collect::<Vec<_>>()
    };
    match lang {
        "javascript" | "typescript" => {
            if let Some(rest) = m.strip_prefix("node:") {
                return format!("node:{}", rest.split('/').next().unwrap_or(rest));
            }
            if m.starts_with("npm:") || m.starts_with("jsr:") {
                return m.to_string();
            }
            let s = segs(&['/']);
            if m.starts_with('@') && s.len() >= 2 {
                format!("{}/{}", s[0], s[1])
            } else {
                s.first().map_or(m.to_string(), |x| x.to_string())
            }
        }
        "go" => {
            let s = segs(&['/']);
            if class == Class::Stdlib || !s.first().is_some_and(|h| h.contains('.')) {
                return m.to_string();
            }
            let n = match s[0] {
                "github.com" | "gitlab.com" | "bitbucket.org" | "golang.org"
                | "codeberg.org" | "gitee.com" | "sr.ht" | "git.sr.ht" => 3,
                "gopkg.in" => 2,
                _ => 2,
            };
            let mut end = n.min(s.len());
            // A major-version suffix is part of the module path:
            // `github.com/gdamore/tcell/v2`.
            if s.get(end).is_some_and(|v| {
                v.len() > 1
                    && v.starts_with('v')
                    && v[1..].chars().all(|c| c.is_ascii_digit())
            }) {
                end += 1;
            }
            s[..end].join("/")
        }
        "java" | "kotlin" | "scala" | "groovy" => {
            let mut s = segs(&['.']);
            // A static import names a member of a type
            // (`org.junit.Assert.fail`), a Kotlin one may name a top-level
            // function or property (`androidx.lifecycle.viewModelScope`;
            // Kotlin packages have no capitals): the package is what
            // precedes it.
            if let Some(ty) = s
                .iter()
                .position(|l| {
                    l.starts_with(char::is_uppercase)
                        || (lang == "kotlin" && l.contains(char::is_uppercase))
                })
                .filter(|&n| n > 0)
            {
                s.truncate(ty);
            }
            while s.len() > 1
                && s.last().is_some_and(|l| {
                    l.starts_with(char::is_uppercase) || *l == "*" || *l == "_"
                })
            {
                s.pop();
            }
            let n = if class == Class::Stdlib { 2 } else { 3 };
            s[..n.min(s.len())].join(".")
        }
        "csharp" | "fsharp" | "powershell" => {
            let s = segs(&['.']);
            s[..2.min(s.len())].join(".")
        }
        "php" => {
            let s = segs(&['\\']);
            s[..2.min(s.len())].join("\\")
        }
        "c" | "cpp" | "objc" if class == Class::System => {
            cgg_core::stdlib::c_system_header_family(m).to_string()
        }
        "c" | "cpp" | "objc" if class == Class::Stdlib => {
            if lang == "c" {
                "libc".to_string()
            } else {
                "std".to_string()
            }
        }
        // A C++ path (`boost::asio::io_context`): its top namespace.
        "cpp" if m.contains("::") => m
            .split("::")
            .find(|s| !s.is_empty())
            .unwrap_or(m)
            .to_string(),
        "c" | "cpp" | "objc" => {
            let h = m.trim_matches(['<', '>']);
            match h.split_once('/') {
                Some((dir, _)) => dir.to_string(),
                None => h
                    .strip_suffix(".h")
                    .or_else(|| h.strip_suffix(".hpp"))
                    .or_else(|| h.strip_suffix(".hh"))
                    // Objective-C `@import Foundation.NSString;`.
                    .or_else(|| h.split('.').next().filter(|_| lang == "objc"))
                    .unwrap_or(h)
                    .to_string(),
            }
        }
        "dart" => {
            if let Some(rest) = m.strip_prefix("package:") {
                rest.split('/').next().unwrap_or(rest).to_string()
            } else {
                m.split('/').next().unwrap_or(m).to_string()
            }
        }
        "ruby" | "lean" => m.split(['/', '.']).next().unwrap_or(m).to_string(),
        "haskell" => {
            let s = segs(&['.']);
            s[..2.min(s.len())].join(".")
        }
        "smithy" => m.split('#').next().unwrap_or(m).to_string(),
        "vhdl" => m.split('.').next().unwrap_or(m).to_string(),
        "proto" | "openapi" | "asyncapi" | "hcl" | "starlark" | "nix" | "cmake"
        | "verilog" | "solidity" | "asm" => {
            if lang == "solidity" && m.starts_with('@') {
                let s = segs(&['/']);
                return s[..2.min(s.len())].join("/");
            }
            if lang == "starlark" && m.starts_with('@') {
                return m.split("//").next().unwrap_or(m).to_string();
            }
            m.to_string()
        }
        "rust" | "perl" => {
            let h = m.trim_start_matches("::");
            h.split("::").next().unwrap_or(h).to_string()
        }
        "clojure" => {
            let s = segs(&['.']);
            if class == Class::Stdlib {
                s[..2.min(s.len())].join(".")
            } else {
                s.first().map_or(m.to_string(), |x| x.to_string())
            }
        }
        _ => {
            let h = m.trim_start_matches('.');
            h.split(['.', ':', '/'])
                .find(|s| !s.is_empty())
                .unwrap_or(h)
                .to_string()
        }
    }
}

/// Import kinds that declare the file's own identity, not a dependency.
fn is_identity_kind(lang: &str, kind: &str) -> bool {
    matches!(
        kind,
        "package"
            | "package-root"
            | "package-path"
            | "package-name"
            | "package-export"
            | "local-export"
            | "crate-root"
            | "scala-package"
            | "perl-package"
            | "elixir-module"
            | "elixir-impl"
            | "perl-isa"
            | "behaviour"
            | "re-export"
            | "reexport"
            | "pub-use"
            | "zig-module"
            | "zig-instance"
            | "part"
            | "part-of"
            | "part-of-library"
    ) || (kind == "library" && lang == "dart")
        || kind == "export"
}

/// Per-file context for attribution.
struct FileCtx<'a> {
    lang: &'a str,
    binds: HashMap<String, Bind>,
    /// External modules imported whole (`from m import *`, `using N`,
    /// `open M`, `use M`): the candidates for a bare unattributed call.
    wildcards: BTreeSet<String>,
    /// A wildcard import of another library, hidden by its module's scope,
    /// still reaches this view ([`Pass::narrow`]): the one wildcard the
    /// view sees is no evidence that it supplies a name nothing binds.
    narrowed: bool,
    /// Java: the packages imported whole (`import java.sql.*;`), which
    /// supply types no import names, and whether the tree is known to
    /// declare such a type itself.
    type_wildcards: Vec<(String, Class)>,
    tree_types: Option<&'a HashSet<String>>,
    imports: Vec<ClassifiedImport>,
    /// Third-party C-family headers: (library, header).
    c_headers: Vec<String>,
    refs: HashMap<(u32, &'a str), &'a RefRecord>,
    uses_at: HashMap<u32, Vec<&'a ExternalUse>>,
    uses_by_line: HashMap<u32, Vec<&'a ExternalUse>>,
    /// Locals whose every recorded type is one construction head bound by
    /// a non-internal import (`const hub = new Hub()`, `Hub` imported from
    /// `fancyfw`): variable → that head. Read when type propagation left
    /// the receiver as written.
    constructed: HashMap<&'a str, &'a str>,
    /// JS/TS: test-harness globals the file reaches unbound
    /// (`FileFacts::harness_globals`), name → library.
    harness: HashMap<&'a str, &'static str>,
    /// Sites whose receiver head is one of `harness` but a local or
    /// parameter binds it there.
    harness_shadowed: HashSet<u32>,
    /// Sites whose receiver head names an import or a standard-library
    /// module but a local or parameter binds it there (`def f(parser,
    /// token): token.split_contents()`): the value, never the module.
    head_shadowed: HashSet<u32>,
    /// Sites whose receiver is a local of their own function that no type
    /// record of the file describes: `constructed` is about another local
    /// of the name (issue #44).
    typed_elsewhere: HashSet<u32>,
    /// JS/TS names bound to a module's default export (`import express
    /// from "express"`): the library's own entry point, read like the
    /// module itself when a receiver is followed back to a call of it.
    default_imports: HashSet<String>,
    /// `from m import a as b` / `import { a as b }`: `b` → `a`, so a
    /// process API called under another name is still that API.
    renames: HashMap<String, String>,
    /// A name a from-style import takes out of a module (`from m import
    /// a as b`, `import { a as b } from 'm'`, Dart `show a`): the local
    /// name → the name the module exports it under (`b` → `a`).
    members: HashMap<String, String>,
    /// Kotlin: the import paths that end in a declaration, which is every
    /// one without a `.*`. A top-level function's (`kotlinx.coroutines
    /// .launch`) is spelled like a package below its own.
    declarations: HashSet<&'a str>,
}

impl FileCtx<'_> {
    /// The library `module`, an import of this file, belongs to
    /// ([`library_of`]).
    fn library(&self, module: &str, class: Class) -> String {
        let package = match module.rsplit_once('.') {
            Some((package, _)) if self.declarations.contains(module) => package,
            _ => module,
        };
        library_of(self.lang, package, class)
    }

    /// Java: the package a whole-package import supplies the type `name`
    /// from, nothing nearer declaring it: the imported JDK package that
    /// declares it (two declaring it would not compile), or the only
    /// imported package that may, when every other is a JDK package that
    /// does not and `java.lang` does not either.
    fn wildcard_type(&self, name: &str) -> Option<(String, Class)> {
        if self.type_wildcards.is_empty()
            || !name.starts_with(char::is_uppercase)
            // A one-letter name is a type parameter.
            || name.chars().count() < 2
            || self.tree_types.is_none_or(|t| t.contains(name))
        {
            return None;
        }
        let declares = |p: &str| stdlib::java_package_declares(p, name);
        let known: Vec<_> = self
            .type_wildcards
            .iter()
            .filter(|(p, _)| declares(p) == Some(true))
            .collect();
        if let [(p, class)] = known.as_slice() {
            return Some((p.clone(), *class));
        }
        if !known.is_empty() || declares("java.lang") == Some(true) {
            return None;
        }
        let open: Vec<_> = self
            .type_wildcards
            .iter()
            .filter(|(p, _)| declares(p).is_none())
            .collect();
        match open.as_slice() {
            [(p, class)] if *class != Class::Internal => Some((p.clone(), *class)),
            _ => None,
        }
    }
}

struct Pass {
    memo: std::cell::RefCell<HashMap<(String, bool, String), Class>>,
    tails: std::cell::RefCell<HashMap<String, HashSet<String>>>,
    tree: TreeNames,
    vocab: WorkspaceVocab,
}

impl Pass {
    /// [`Self::classify_uncached`], memoized: a module is judged once per
    /// run however many call sites name it. Only C-family `include`
    /// changes the answer, so it is the one part of `kind` in the key.
    fn classify(&self, lang: &str, kind: &str, module: &str) -> Class {
        let key = (lang.to_string(), kind == "include", module.to_string());
        if let Some(c) = self.memo.borrow().get(&key) {
            return *c;
        }
        let c = self.classify_uncached(lang, kind, module);
        self.memo.borrow_mut().insert(key, c);
        c
    }

    /// The last identifier of every process / library-load API entry of
    /// `lang`, built once per language.
    fn api_tails(&self, lang: &str) -> std::cell::Ref<'_, HashSet<String>> {
        if !self.tails.borrow().contains_key(lang) {
            let set: HashSet<String> = externals_table(PROCESS_SPAWN_APIS, lang)
                .iter()
                .chain(externals_table(PROCESS_FORK_APIS, lang))
                .chain(externals_table(LIBRARY_LOAD_APIS, lang))
                .filter_map(|e| {
                    unify(e)
                        .rsplit('.')
                        .next()
                        .map(|t| t.trim_end_matches(')').to_string())
                })
                .collect();
            self.tails.borrow_mut().insert(lang.to_string(), set);
        }
        std::cell::Ref::map(self.tails.borrow(), |m| &m[lang])
    }

    fn classify_uncached(&self, lang: &str, kind: &str, module: &str) -> Class {
        let m = module.trim().trim_matches(['"', '\'']);
        // Nothing nameable, or a path built at run time (`source "$CONF"`):
        // not a library cgg can name.
        let m = m.strip_prefix("global::").unwrap_or(m);
        if m.is_empty()
            || !m.chars().any(char::is_alphanumeric)
            || m.starts_with(['$', '(', '{'])
            || m.contains("${")
            || m.starts_with("../")
            || (lang == "vhdl" && (m == "work" || m.starts_with("work.")))
        {
            return Class::Internal;
        }
        if matches!(lang, "c" | "cpp" | "objc") {
            // A quoted include names the project's own header, found or
            // not (a generated `config.h` is not in the source tree).
            if kind == "include" {
                return Class::Internal;
            }
            return match c_header_class(m) {
                Some(false) => Class::Stdlib,
                Some(true) => Class::System,
                None if self.tree.names_file(m) => Class::Internal,
                None => Class::External,
            };
        }
        if m.starts_with('.')
            || m.starts_with('/')
            || m.starts_with("self::")
            || m.starts_with("crate::")
            || m.starts_with("super::")
            || m == "self"
            || m == "crate"
            || m == "super"
            || m.starts_with("$crate")
            || m.starts_with("//")
            || m.starts_with(':') && lang == "starlark"
        {
            return Class::Internal;
        }
        // A package of a module the tree's `go.mod` declares, though its
        // first element has no dot (`module my-app`), as Go's
        // standard-library rule would read it.
        if lang == "go" && self.vocab.go_in_module(m) {
            return Class::Internal;
        }
        // A PHP namespace some file of the tree declares, or a name in
        // one (`App\Repository\WatchlistRepository`).
        if lang == "php" && self.tree.declares_php_namespace(m) {
            return Class::Internal;
        }
        // C#: `Microsoft` is a standard-library receiver (`csharp.txt`),
        // but a `Microsoft.*` namespace is a package (EF Core, ASP.NET
        // Core, `Microsoft.Extensions.*`) unless the standard-library
        // module list names it (`Microsoft.CSharp`, `Microsoft.Win32`).
        let ms_package = lang == "csharp"
            && m.starts_with("Microsoft.")
            && !stdlib::stdlib_modules(lang)
                .iter()
                .any(|s| m == *s || m.starts_with(&format!("{s}.")));
        if !ms_package && self.is_stdlib(lang, m) {
            if externals_table(OS_BINDING_MODULES, lang)
                .iter()
                .any(|o| *o == m || m.starts_with(&format!("{o}.")))
            {
                return Class::System;
            }
            return Class::Stdlib;
        }
        // The resolver's own judgement where it has one.
        let judged = match lang {
            "python" | "kivy" => Some(self.vocab.py_workspace(m)),
            "javascript" | "typescript" => Some(self.vocab.js_workspace(m)),
            "go" => Some(self.vocab.go_workspace(m, true)),
            _ => None,
        };
        if let Some(ws) = judged {
            return if ws {
                Class::Internal
            } else {
                self.external_class(lang, m)
            };
        }
        if self.tree.names_file(m) {
            return Class::Internal;
        }
        // JVM: a name headed by the first segment of a package the tree
        // declares is the tree's only under one of its packages:
        // `io.circe` is not the tree's for having `io.app`, nor
        // `com.google…` for `com.mycorp`. Any other head (an in-tree
        // object, a Scala relative import) is read as before.
        if JVM_LANGS.contains(&lang)
            && m.contains('.')
            && self.tree.is_jvm_package_root(lang, head_segment(m))
            && let Some(own) = self.tree.declares_jvm_package(lang, m)
        {
            return if own || self.tree.knows(lang, m) {
                Class::Internal
            } else {
                self.external_class(lang, m)
            };
        }
        let head = head_segment(m);
        if self.tree.knows(lang, m) || (!head.is_empty() && self.tree.knows(lang, head)) {
            return Class::Internal;
        }
        self.external_class(lang, m)
    }

    fn external_class(&self, lang: &str, m: &str) -> Class {
        let lib = library_of(lang, m, Class::External);
        if externals_table(OS_BINDING_MODULES, lang).iter().any(|o| {
            *o == m
                || *o == lib
                || m.starts_with(&format!("{o}/"))
                || m.starts_with(&format!("{o}::"))
        }) {
            Class::System
        } else {
            Class::External
        }
    }

    fn is_stdlib(&self, lang: &str, m: &str) -> bool {
        if under_stdlib_root(lang, m) {
            return true;
        }
        match lang {
            "go" => {
                // Go's rule: a standard-library path has no dot in its
                // first element.
                return !m.split('/').next().unwrap_or(m).contains('.') && m != "C";
            }
            "dart" => return m.starts_with("dart:"),
            // JVM packages are reverse-domain: `io.netty`, `io.ktor` or
            // `org.x` say nothing through their first segment, which the
            // flat call vocabulary may list (`io` for `java.io`
            // qualifiers). Their standard library is exactly the
            // `STDLIB_ROOTS` packages and the module list.
            "java" | "kotlin" | "scala" | "groovy" | "clojure" if m.contains('.') => {
                return stdlib::stdlib_modules(lang).contains(&m);
            }
            _ => {}
        }
        let std = stdlib::stdlib_names(if lang == "kivy" { "python" } else { lang });
        let modules = stdlib::stdlib_modules(lang);
        match std {
            Some(s) => module_is_stdlib(m, s, modules, false),
            None => modules.contains(&m),
        }
    }

    /// The attribution context of `facts`. `visible` names the scoped
    /// imports ([`cgg_core::ImportRecord::scope`], by index) a set of
    /// call sites sees: the context then reads the module-level imports
    /// plus those, a scoped import shadowing a module-level binding of
    /// the same name (the innermost scope first). `None` reads every
    /// import, as the file's import inventory does.
    fn file_ctx<'a>(
        &'a self,
        facts: &'a FileFacts,
        visible: Option<&[usize]>,
    ) -> FileCtx<'a> {
        let lang = facts.language.as_str();
        // The import records this context reads, in reading order: for a
        // view, the visible scoped ones innermost first, then the
        // module-level ones.
        let order: Vec<usize> = match visible {
            None => (0..facts.imports.len()).collect(),
            Some(key) => {
                let mut scoped: Vec<usize> = key.to_vec();
                scoped.sort_by_key(|&n| {
                    let (s, e) = facts.imports[n].scope.unwrap_or((0, u32::MAX));
                    (e.saturating_sub(s), n)
                });
                scoped
                    .into_iter()
                    .chain(
                        (0..facts.imports.len())
                            .filter(|&n| facts.imports[n].scope.is_none()),
                    )
                    .collect()
            }
        };
        let view_imports: Option<Vec<cgg_core::ImportRecord>> = visible.map(|_| {
            let mut v: Vec<usize> = order.clone();
            v.sort_unstable();
            v.into_iter().map(|n| facts.imports[n].clone()).collect()
        });
        let heads = matches!(
            lang,
            "python"
                | "javascript"
                | "typescript"
                | "go"
                | "java"
                | "kotlin"
                | "scala"
                | "csharp"
                | "cpp"
        )
        .then(|| match &view_imports {
            Some(imports) => FileHeads::build_with(facts, imports, &self.vocab),
            None => FileHeads::build(facts, &self.vocab),
        });
        // Names a visible scoped import binds: a module-level import of
        // the same name is shadowed there, and an outer scoped one by an
        // inner one.
        let mut scoped_names: HashMap<String, usize> = HashMap::new();
        let mut ctx = FileCtx {
            lang,
            binds: HashMap::new(),
            wildcards: BTreeSet::new(),
            narrowed: false,
            type_wildcards: Vec::new(),
            tree_types: (lang == "java")
                .then(|| self.tree.declared.get(lang))
                .flatten(),
            imports: Vec::new(),
            c_headers: Vec::new(),
            default_imports: HashSet::new(),
            renames: HashMap::new(),
            members: HashMap::new(),
            declarations: if lang == "kotlin" {
                facts
                    .imports
                    .iter()
                    .map(|i| i.path.as_str())
                    .filter(|p| !facts.star_imports.iter().any(|s| s == p))
                    .collect()
            } else {
                HashSet::new()
            },
            refs: facts
                .references
                .iter()
                .map(|r| ((r.site_byte, r.name.as_str()), r))
                .collect(),
            uses_at: HashMap::new(),
            uses_by_line: HashMap::new(),
            constructed: HashMap::new(),
            harness: facts
                .harness_globals
                .iter()
                .filter_map(|n| {
                    cgg_core::stdlib::js_harness_global(n).map(|lib| (n.as_str(), lib))
                })
                .collect(),
            harness_shadowed: HashSet::new(),
            head_shadowed: HashSet::new(),
            typed_elsewhere: HashSet::new(),
        };
        if !ctx.harness.is_empty()
            && let Some(h) = heads.as_ref()
        {
            for r in &facts.references {
                let head = leading_ident(r.receiver_hint.trim());
                if ctx.harness.contains_key(head) && h.locals.shadows_receiver_head(r) {
                    ctx.harness_shadowed.insert(r.site_byte);
                }
            }
        }
        for u in &facts.external_uses {
            ctx.uses_at.entry(u.site_byte).or_default().push(u);
            ctx.uses_by_line.entry(u.site_line).or_default().push(u);
        }
        // `const run = require('child_process').execSync`: `run(…)` is
        // `execSync`.
        for u in facts.external_uses.iter().filter(|u| {
            u.kind == ExternalUseKind::Import
                && u.form == "require-member"
                && u.symbol != u.alias
        }) {
            ctx.renames.insert(u.alias.clone(), u.symbol.clone());
        }
        let visible_at =
            |byte: u32| order.iter().any(|&n| facts.imports[n].site_byte == byte);
        let bind = |ctx: &mut FileCtx,
                    scoped_names: &mut HashMap<String, usize>,
                    scoped: Option<usize>,
                    local: &str,
                    module: &str,
                    class: Class,
                    module_binding: bool| {
            let local = local.trim();
            if local.is_empty() || local == "*" || local == "_" {
                return;
            }
            if visible.is_some() {
                // The first scoped import to bind a name (the innermost)
                // is the binding; a later one, or a module-level one, is
                // shadowed.
                match (scoped, scoped_names.get(local)) {
                    (Some(n), Some(&by)) if n != by => return,
                    (None, Some(_)) => return,
                    (Some(n), None) => {
                        scoped_names.insert(local.to_string(), n);
                    }
                    _ => {}
                }
            }
            // A heads-judged binding is the resolver's verdict.
            let class = match heads.as_ref().and_then(|h| h.binding(local)) {
                Some((_, false, _))
                    if class != Class::Stdlib && class != Class::System =>
                {
                    Class::Internal
                }
                Some((_, true, _)) if class == Class::Internal => Class::External,
                _ => class,
            };
            ctx.binds
                .entry(local.to_string())
                .and_modify(|b| {
                    if class == Class::Internal {
                        b.class = Class::Internal;
                        b.module = module.to_string();
                    }
                })
                .or_insert_with(|| Bind {
                    module: module.to_string(),
                    class,
                    module_binding,
                });
        };
        // Dart `import 'u' show A, B` with no prefix brings `A` and `B`
        // into scope bare, as a Python from-import does; behind a prefix
        // (`as p show A`) they are reached through `p` only.
        let dart_prefixed: HashSet<u32> = if lang == "dart" {
            facts
                .imports
                .iter()
                .filter(|i| i.kind == "import" && !i.alias.trim().is_empty())
                .map(|i| i.site_byte)
                .collect()
        } else {
            HashSet::new()
        };
        // The exported name behind a local one a from-style import bound,
        // when that import's binding is the one in force.
        let note_member = |ctx: &mut FileCtx,
                           local: &str,
                           exported: &str,
                           module: &str| {
            let (local, exported) = (local.trim(), exported.trim());
            if local.is_empty() || exported.is_empty() || ctx.members.contains_key(local)
            {
                return;
            }
            if ctx
                .binds
                .get(local)
                .is_some_and(|b| !b.module_binding && b.module == module)
            {
                ctx.members.insert(local.to_string(), exported.to_string());
            }
        };
        // What an in-tree Elixir `use` expands to is written in another file:
        // its aliases name modules here, and it is no import site.
        let brought: Vec<bool> = cgg_lang::plugins::elixir::expansions(facts)
            .map(|(_, brought)| brought)
            .collect();
        let records = order
            .iter()
            .filter(|&&n| !brought[n] || facts.imports[n].kind == "alias")
            .map(|&n| {
                let i = &facts.imports[n];
                let kind = if lang == "dart"
                    && i.kind == "show"
                    && !dart_prefixed.contains(&i.site_byte)
                {
                    "from-import"
                } else {
                    i.kind.as_str()
                };
                (
                    kind,
                    i.path.as_str(),
                    i.alias.as_str(),
                    if brought[n] { 0 } else { i.site_line },
                    i.scope.map(|_| n),
                )
            })
            .chain(
                facts
                    .external_uses
                    .iter()
                    .filter(|u| {
                        u.kind == ExternalUseKind::Import
                            && u.form != cgg_lang::externals::FORM_DESTRUCTURED_REQUIRE
                    })
                    .map(|u| {
                        (
                            "side-import",
                            u.module.as_str(),
                            u.alias.as_str(),
                            u.site_line,
                            None,
                        )
                    }),
            );
        for (kind, path, alias, line, scoped) in records {
            if is_identity_kind(lang, kind) {
                continue;
            }
            match kind {
                "from-import" | "import-member" | "refer" if !path.trim().is_empty() => {
                    let module = path.trim();
                    let class = self.classify(lang, kind, module);
                    ctx.imports.push(ClassifiedImport {
                        module: module.to_string(),
                        alias: alias.to_string(),
                        line,
                        class,
                    });
                    for item in alias.split([',', ' ']).filter(|s| !s.is_empty()) {
                        if item == "*" {
                            if class != Class::Internal {
                                ctx.wildcards.insert(module.to_string());
                            }
                            continue;
                        }
                        if item == "as" {
                            continue;
                        }
                        bind(
                            &mut ctx,
                            &mut scoped_names,
                            scoped,
                            item,
                            module,
                            class,
                            false,
                        );
                        note_member(&mut ctx, item, item, module);
                    }
                    // `from m import a as b`: the bound name is the last word.
                    for item in alias.split(',') {
                        if let Some((a, b)) = item.split_once(" as ")
                            && a.trim() == "default"
                            && matches!(lang, "javascript" | "typescript")
                            && class != Class::Internal
                        {
                            ctx.default_imports.insert(b.trim().to_string());
                        }
                        if let Some((a, b)) = item.split_once(" as ") {
                            let (a, b) = (a.trim(), b.trim());
                            if !a.is_empty() && !b.is_empty() && a != b {
                                ctx.renames.insert(b.to_string(), a.to_string());
                            }
                            bind(
                                &mut ctx,
                                &mut scoped_names,
                                scoped,
                                b,
                                module,
                                class,
                                false,
                            );
                            // `a as b`: the first pass noted `b` as itself.
                            if ctx.members.get(b).is_some_and(|m| m == b) {
                                ctx.members.remove(b);
                            }
                            note_member(&mut ctx, b, a, module);
                        }
                    }
                }
                _ => {
                    // Python keeps `import a, b as c` as one record.
                    let whole = if lang == "python" && path.contains(',') {
                        path.split(',')
                            .map(str::trim)
                            .map(str::to_string)
                            .collect::<Vec<_>>()
                    } else {
                        vec![path.trim().to_string()]
                    };
                    for item in whole {
                        let (module, local_alias) = match item.split_once(" as ") {
                            Some((m, a)) => (m.trim().to_string(), a.trim().to_string()),
                            None => (item.clone(), alias.trim().to_string()),
                        };
                        let module = module.trim_matches(['"', '\'']).to_string();
                        if module.is_empty() {
                            continue;
                        }
                        // C++ `namespace x = a::b;`: a namespace, not a
                        // header; in-tree when the tree declares its top
                        // namespace.
                        let ns_alias = lang == "cpp" && kind == "namespace-alias";
                        // A namespace's library is its top namespace.
                        let module = if ns_alias {
                            module
                                .split("::")
                                .find(|s| !s.is_empty())
                                .unwrap_or("")
                                .to_string()
                        } else {
                            module
                        };
                        let class = if ns_alias {
                            // `std` is the standard library even in a tree
                            // that opens `namespace std` to specialize.
                            let top = module.as_str();
                            if top.is_empty() {
                                Class::Internal
                            } else if top == stdlib_library_name(lang)
                                || self.is_stdlib(lang, top)
                            {
                                Class::Stdlib
                            } else if self
                                .tree
                                .def_heads
                                .get(lang)
                                .is_some_and(|h| h.contains(top))
                            {
                                // A namespace the tree's own definitions
                                // open; a directory of that name is not one.
                                Class::Internal
                            } else {
                                Class::External
                            }
                        } else {
                            self.classify(lang, kind, &module)
                        };
                        ctx.imports.push(ClassifiedImport {
                            module: module.clone(),
                            alias: local_alias.clone(),
                            line,
                            class,
                        });
                        // Java and Groovy record `import a.b.*` as `a.b`
                        // named `b`; a type import names a type, so a
                        // lowercase name is the package's wildcard, which
                        // binds no name (`http.send()` through a local
                        // `http` is not `io.micronaut.http`'s).
                        if matches!(lang, "java" | "groovy")
                            && kind == "import"
                            && local_alias.starts_with(char::is_lowercase)
                            && module.rsplit('.').next() == Some(local_alias.as_str())
                        {
                            if lang == "java"
                                && !ctx.type_wildcards.iter().any(|(m, _)| *m == module)
                            {
                                ctx.type_wildcards.push((module, class));
                            }
                            continue;
                        }
                        // `import a.b.f as g`: a call of `g` is one of `f`.
                        if lang == "kotlin"
                            && let Some((_, f)) = module.rsplit_once('.')
                            && f.starts_with(char::is_lowercase)
                            && !local_alias.is_empty()
                            && f != local_alias
                        {
                            ctx.renames.insert(local_alias.clone(), f.to_string());
                        }
                        if ns_alias {
                            bind(
                                &mut ctx,
                                &mut scoped_names,
                                scoped,
                                &local_alias,
                                &module,
                                class,
                                true,
                            );
                            continue;
                        }
                        if matches!(lang, "c" | "cpp" | "objc") {
                            if class == Class::External {
                                ctx.c_headers.push(module.clone());
                            }
                            continue;
                        }
                        let wildcard = module.ends_with("::*")
                            || module.ends_with(".*")
                            || module.ends_with("._")
                            || matches!(
                                kind,
                                // Never OCaml's `module-use` (a module named
                                // qualified, `Lwt.return`): it opens nothing.
                                "open" | "using" | "refer-all" | "use"
                            ) && matches!(
                                lang,
                                "ocaml"
                                    | "fsharp"
                                    | "csharp"
                                    | "haskell"
                                    | "vhdl"
                                    | "lean"
                                    | "julia"
                                    | "elixir"
                            )
                            || (lang == "haskell"
                                && kind.starts_with("import")
                                && local_alias.is_empty());
                        if wildcard && class != Class::Internal {
                            ctx.wildcards.insert(
                                module
                                    .trim_end_matches("::*")
                                    .trim_end_matches(".*")
                                    .to_string(),
                            );
                        }
                        // A QL import is recorded as its file (`a/b/M.qll`,
                        // `a/b/M.qll::Inner`): it binds the module's name.
                        let named = if lang == "ql" {
                            module
                                .split("::")
                                .next()
                                .unwrap_or(&module)
                                .trim_end_matches(".qll")
                                .to_string()
                        } else {
                            module.clone()
                        };
                        let last = named
                            .rsplit([':', '.', '/', '\\'])
                            .find(|s| !s.is_empty() && *s != "*")
                            .unwrap_or(&module)
                            .trim_end_matches(".h")
                            .to_string();
                        let first = head_segment(&module).to_string();
                        if !local_alias.is_empty() {
                            bind(
                                &mut ctx,
                                &mut scoped_names,
                                scoped,
                                &local_alias,
                                &module,
                                class,
                                true,
                            );
                        } else {
                            // `import a.b` binds `a` in Python; most other
                            // languages bind the last segment.
                            let module_binding = !last.starts_with(char::is_uppercase)
                                || matches!(
                                    lang,
                                    "go" | "ruby"
                                        | "elixir"
                                        | "haskell"
                                        | "ocaml"
                                        | "lua"
                                        | "perl"
                                        | "r"
                                        | "julia"
                                        | "erlang"
                                        | "lean"
                                );
                            if lang == "python" {
                                bind(
                                    &mut ctx,
                                    &mut scoped_names,
                                    scoped,
                                    &first,
                                    &first,
                                    class,
                                    true,
                                );
                            } else if lang == "go" {
                                bind(
                                    &mut ctx,
                                    &mut scoped_names,
                                    scoped,
                                    &last.replace('-', "_"),
                                    &module,
                                    class,
                                    true,
                                );
                                // The package name the resolver reads: a
                                // major-version suffix or a `go-` prefix is
                                // not part of it (`…/go-redis/v9` binds
                                // `redis`).
                                let pkg = crate::heads::go_package_name(&module);
                                if pkg != last {
                                    bind(
                                        &mut ctx,
                                        &mut scoped_names,
                                        scoped,
                                        &pkg.replace('-', "_"),
                                        &module,
                                        class,
                                        true,
                                    );
                                }
                            } else {
                                bind(
                                    &mut ctx,
                                    &mut scoped_names,
                                    scoped,
                                    &last,
                                    &module,
                                    class,
                                    module_binding,
                                );
                            }
                            if matches!(
                                lang,
                                "elixir"
                                    | "haskell"
                                    | "ocaml"
                                    | "fsharp"
                                    | "lean"
                                    | "julia"
                                    | "perl"
                                    | "ruby"
                                    | "lua"
                            ) {
                                bind(
                                    &mut ctx,
                                    &mut scoped_names,
                                    scoped,
                                    &module,
                                    &module,
                                    class,
                                    true,
                                );
                            }
                        }
                    }
                }
            }
        }
        // `const { a: b } = require('m')`: the import record names `b`
        // only; the module exports it as `a`.
        for u in facts
            .external_uses
            .iter()
            .filter(|u| u.form == cgg_lang::externals::FORM_DESTRUCTURED_REQUIRE)
        {
            if visible_at(u.site_byte)
                && ctx
                    .binds
                    .get(&u.alias)
                    .is_some_and(|b| !b.module_binding && b.module == u.module)
            {
                if u.symbol != u.alias {
                    ctx.renames.insert(u.alias.clone(), u.symbol.clone());
                }
                ctx.members.insert(u.alias.clone(), u.symbol.clone());
            }
        }
        // An import's name list (Haskell `import M (f)`, Erlang
        // `-import(m, [f/1])`, Perl `use M qw(f)`, Fortran `use m, only:
        // f`) takes each name out of its module, as a from-import does: a
        // bare `f` is that module's. Not a hiding list, a qualified-only
        // Haskell import or a Perl `:tag`.
        for list in facts.import_lists.iter().filter(|l| !l.hiding) {
            let Some((n, rec)) = facts
                .imports
                .iter()
                .enumerate()
                .find(|(_, i)| i.site_byte == list.site_byte && i.path == list.path)
            else {
                continue;
            };
            // A scoped import (Fortran's `use` inside a program unit)
            // binds only where this view sees it.
            let scoped = rec.scope.map(|_| n);
            if scoped.is_some() && visible.is_some_and(|v| !v.contains(&n)) {
                continue;
            }
            if rec.kind == "import qualified" || is_identity_kind(lang, &rec.kind) {
                continue;
            }
            let module = list.path.trim();
            if module.is_empty() {
                continue;
            }
            let class = self.classify(lang, &rec.kind, module);
            for name in &list.names {
                if !name.starts_with(|c: char| c.is_alphabetic() || c == '_') {
                    continue;
                }
                if !ctx.binds.contains_key(name.as_str()) {
                    bind(
                        &mut ctx,
                        &mut scoped_names,
                        scoped,
                        name,
                        module,
                        class,
                        false,
                    );
                }
            }
        }
        // Locals typed from a construction through an import: one head
        // for every record of the name, or none.
        let mut heads_of: HashMap<&str, Option<&str>> = HashMap::new();
        for t in facts.local_types.iter().filter(|t| !t.type_name.is_empty()) {
            let head = if t.type_module.is_empty() {
                leading_ident(&t.type_name)
            } else {
                leading_ident(&t.type_module)
            };
            heads_of
                .entry(t.var_name.as_str())
                .and_modify(|h| {
                    if *h != Some(head) {
                        *h = None;
                    }
                })
                .or_insert(Some(head));
        }
        for (var, head) in heads_of {
            if let Some(head) = head
                && !head.is_empty()
                && var != head
                && !ctx.binds.contains_key(var)
                && ctx
                    .binds
                    .get(head)
                    .is_some_and(|b| b.class != Class::Internal)
            {
                ctx.constructed.insert(var, head);
            }
        }
        if !facts.locals.is_empty() {
            let own;
            let locals = match heads.as_ref() {
                Some(h) => &h.locals,
                None => {
                    own = crate::scope::FileLocals::build(facts);
                    &own
                }
            };
            for r in &facts.references {
                let head = leading_ident(r.receiver_hint.trim()).trim_start_matches('$');
                if !head.is_empty()
                    && (ctx.binds.contains_key(head)
                        || (module_headed(lang) && self.is_stdlib(lang, head)))
                    && locals.shadows_receiver_head(r)
                {
                    ctx.head_shadowed.insert(r.site_byte);
                }
                if ctx.constructed.contains_key(head)
                    && let Some(b) = locals.binding_decl_at(head, r.site_byte)
                    && !facts.local_types.iter().any(|t| {
                        t.var_name == head
                            && !t.type_name.is_empty()
                            && b.decl <= t.scope_byte
                            && t.scope_byte < b.end
                    })
                {
                    ctx.typed_elsewhere.insert(r.site_byte);
                }
            }
        }
        ctx
    }

    /// Mark `view`, one of a file's scoped-import views, narrowed when an
    /// import that re-opens in-tree code (Rust's `use super::*`) is visible
    /// in it and the `whole` file globs a library the view does not see.
    /// Such a glob brings what its module globs along, so fewer visible
    /// imports are no better evidence for a guess there. A sibling scope's
    /// import that nothing re-opens is out of reach, and hides nothing.
    fn narrow(&self, view: &mut FileCtx, whole: &FileCtx) {
        let libraries = |c: &FileCtx| -> BTreeSet<String> {
            c.wildcards
                .iter()
                .map(|m| library_of(c.lang, m, self.classify(c.lang, "import", m)))
                .collect()
        };
        view.narrowed = view.lang == "rust"
            && view
                .imports
                .iter()
                .any(|i| i.class == Class::Internal && i.module.ends_with("::*"))
            && view.wildcards.len() < whole.wildcards.len()
            && !libraries(whole).is_subset(&libraries(view));
    }

    /// C#: the one third-party library the file's namespace imports
    /// (`using`, global ones included) come from, however many of its
    /// namespaces are imported and whatever standard-library namespaces
    /// sit beside them. `None` when there are several, or none.
    fn sole_third_party(&self, ctx: &FileCtx) -> Option<String> {
        let mut libs: BTreeMap<String, String> = BTreeMap::new();
        for m in &ctx.wildcards {
            let class = self.classify(ctx.lang, "using", m);
            if class == Class::External {
                libs.entry(library_of(ctx.lang, m, class))
                    .or_insert_with(|| m.clone());
            }
        }
        (libs.len() == 1).then(|| libs.into_values().next().unwrap_or_default())
    }
}

/// Languages whose stdlib calls name a module (`os.getcwd`, `string.format`,
/// `lists:map`), so the module is a better library name than the
/// language's stdlib as a whole.
fn module_headed(lang: &str) -> bool {
    matches!(
        lang,
        "python"
            | "kivy"
            | "lua"
            | "ruby"
            | "perl"
            | "r"
            | "julia"
            | "elixir"
            | "erlang"
            | "ocaml"
            | "haskell"
            | "go"
            | "clojure"
            | "fsharp"
            | "lean"
            | "nix"
            | "zig"
    )
}

/// Unify a qualified API name for matching: every separator becomes `.`.
fn unify(s: &str) -> String {
    s.replace("::", ".")
        .replace(['/', ':', '\\'], ".")
        .replace("->", ".")
}

/// Whether an API table entry matches the call. A bare entry matches only
/// a bare call; a qualified one matches the call's written qualifier or
/// the module it is bound to.
fn api_matches(entry: &str, qual: &str, name: &str, module: Option<&str>) -> bool {
    let e = unify(entry);
    if !e.contains('.') && !entry.contains('(') {
        // A bare entry is a bare call of it, or a module whose default
        // export is the API (`crossSpawn(…)` bound to `cross-spawn`).
        return qual.is_empty() && (name == entry || module == Some(entry));
    }
    // An import of the class itself (`use Symfony\…\Process;`) is the
    // module a construction of it goes through.
    let module_is_name = module
        .filter(|m| qual.is_empty() && unify(m).rsplit('.').next() == Some(name))
        .map(unify)
        .unwrap_or_default();
    let candidates = [
        unify(&format!("{qual}.{name}")),
        module
            .map(|m| unify(&format!("{m}.{name}")))
            .unwrap_or_default(),
        module_is_name,
    ];
    candidates.iter().filter(|c| !c.is_empty()).any(|c| {
        c == &e || c.ends_with(&format!(".{e}")) || c.ends_with(&e) && e.contains('(')
    })
}

/// One attributed site before aggregation.
#[derive(Clone)]
struct Attributed {
    kind: ExternalKind,
    language: String,
    library: String,
    module: String,
    symbol: String,
    evidence: ExternalEvidence,
    confidence: Confidence,
}

impl Pass {
    fn attribute(
        &self,
        ctx: &FileCtx,
        c: &AuditUnresolvedCall,
        bucket_stdlib: bool,
        recv: Option<&Receivers>,
    ) -> Attributed {
        let lang = ctx.lang;
        let r = ctx.refs.get(&(c.site_byte, c.name.as_str())).copied();
        // Type propagation replaced the receiver the source wrote with a
        // type it inferred (`self._c` → `AsyncClient`): what the import
        // binds is then the type's library, not a path the call writes.
        let rewritten = recv.is_some_and(|rv| rv.as_written(c, r).is_some())
            || r.is_some_and(|r| {
                !c.receiver_hint.is_empty() && r.receiver_hint != c.receiver_hint
            });
        let (qual, name): (String, String) = if !c.receiver_hint.is_empty() {
            (c.receiver_hint.clone(), c.name.clone())
        } else if matches!(lang, "r" | "julia") && !c.name.contains("::") {
            (String::new(), c.name.clone())
        } else {
            let (q, n, _) = split_qualified_name(&c.name);
            (q.trim_end_matches(':').to_string(), n.to_string())
        };
        // PHP function names ignore case: `STRLEN` and `strlen` are one.
        let name = match lang == "php" && qual.is_empty() && bucket_stdlib {
            true => name.to_ascii_lowercase(),
            false => name,
        };
        let sep = separator(lang);
        let mk = |kind,
                  library: String,
                  module: String,
                  symbol: String,
                  evidence: ExternalEvidence| {
            let mut confidence = evidence.confidence();
            if evidence == ExternalEvidence::TypedReceiver
                && r.is_some_and(|r| r.weak_receiver_type)
            {
                confidence = Confidence::Low;
            }
            Attributed {
                kind,
                language: lang.to_string(),
                library,
                module,
                symbol,
                evidence,
                confidence,
            }
        };
        let kind_of = |class: Class| match class {
            Class::Stdlib => ExternalKind::Stdlib,
            Class::System => ExternalKind::System,
            _ => ExternalKind::ThirdParty,
        };
        // A call through a handle on a library loaded at run time, or a
        // lookup of one of its symbols: the library's symbol.
        if let Some(u) = handles::site_use(ctx, c) {
            let (lib, sym, ev) = handles::attribution(u);
            return mk(ExternalKind::Native, lib.clone(), lib, sym, ev);
        }
        // PowerShell `notepad.exe a.txt`: the plugin splits the command
        // at its extension (`notepad` . `exe`); it is a program.
        if lang == "powershell"
            && !qual.is_empty()
            && matches!(
                name.to_ascii_lowercase().as_str(),
                "exe" | "cmd" | "bat" | "com" | "ps1" | "sh" | "py" | "msi"
            )
            && qual.chars().all(|ch| {
                ch.is_alphanumeric() || matches!(ch, '_' | '-' | '.' | '\\' | '/' | ':')
            })
        {
            let prog = program_of(&format!("{qual}.{name}"));
            return mk(
                ExternalKind::Process,
                prog.clone(),
                prog,
                String::new(),
                ExternalEvidence::LiteralArgument,
            );
        }
        // Shell commands: the program is the command.
        if matches!(lang, "bash" | "powershell") && qual.is_empty() {
            let n = name.as_str();
            // `sudo make`, `exec nginx`, `bash -c "docker ps"`: the
            // program the command runs.
            if let Some(u) = ctx
                .uses_at
                .get(&c.site_byte)
                .into_iter()
                .flatten()
                .chain(ctx.uses_by_line.get(&c.site_line).into_iter().flatten())
                .find(|u| {
                    u.kind == ExternalUseKind::ProcessSpawn
                        && u.form == cgg_lang::externals::spawn::FORM_COMMAND
                        && u.symbol == n.rsplit('/').next().unwrap_or(n)
                })
            {
                let prog = program_of(&u.module);
                let base = n.rsplit('/').next().unwrap_or(n);
                // `exec 2>&1`, `eval echo …`, `builtin printf`: the shell
                // itself, no program.
                let runs = process::shell_wrapper_runs(base, &u.module);
                if runs && (prog != base || !SHELL_BUILTINS.contains(&base)) {
                    let ev = if prog == DYNAMIC {
                        ExternalEvidence::None
                    } else {
                        ExternalEvidence::LiteralArgument
                    };
                    return mk(ExternalKind::Process, prog.clone(), prog, n.into(), ev);
                }
            }
            let builtin = lang == "bash" && SHELL_BUILTINS.contains(&n);
            // `%`/`?` are the `ForEach-Object`/`Where-Object` aliases.
            let cmdlet = lang == "powershell"
                && (matches!(n, "%" | "?")
                    || (n.contains('-')
                        && n.chars().next().is_some_and(char::is_uppercase)));
            // A cmdlet that runs a program (`Start-Process git`): the
            // program is the call's, as a Python `subprocess.run` is.
            if cmdlet
                && externals_table(PROCESS_SPAWN_APIS, lang)
                    .iter()
                    .any(|e| e.eq_ignore_ascii_case(n))
            {
                let prog = ctx
                    .uses_at
                    .get(&c.site_byte)
                    .into_iter()
                    .flatten()
                    .chain(ctx.uses_by_line.get(&c.site_line).into_iter().flatten())
                    .find(|u| u.kind == ExternalUseKind::ProcessSpawn)
                    .map(|u| program_of(&u.module))
                    .unwrap_or_else(|| DYNAMIC.into());
                let ev = if prog == DYNAMIC {
                    ExternalEvidence::None
                } else {
                    ExternalEvidence::LiteralArgument
                };
                return mk(ExternalKind::Process, prog.clone(), prog, n.into(), ev);
            }
            if builtin || cmdlet {
                return mk(
                    ExternalKind::Stdlib,
                    stdlib_library_name(lang).into(),
                    String::new(),
                    n.into(),
                    ExternalEvidence::StdlibScreen,
                );
            }
            // A capitalized PowerShell command that is not Verb-Noun is a
            // module's function (Pester `Should`, `It`), not a program.
            if lang == "powershell"
                && n.starts_with(char::is_uppercase)
                && !n.contains('.')
            {
                return mk(
                    ExternalKind::Unattributed,
                    String::new(),
                    String::new(),
                    n.into(),
                    ExternalEvidence::None,
                );
            }
            let prog = program_of(n);
            let ev = if prog == DYNAMIC {
                ExternalEvidence::None
            } else {
                ExternalEvidence::LiteralArgument
            };
            return mk(ExternalKind::Process, prog.clone(), prog, String::new(), ev);
        }
        // Resolve the library the call goes through.
        let head = leading_ident(&qual).trim_start_matches('$').to_string();
        let chain = qual.contains('(') || qual.contains('[');
        let mut found: Option<(ExternalKind, String, String, ExternalEvidence)> = None;
        // A test harness's global object the file does not bind (`cy`,
        // `vi`): the library's, chained calls included; never a Cypress
        // custom command the run registers, which is project code.
        if found.is_none()
            && !qual.is_empty()
            && !ctx.binds.contains_key(&head)
            && !ctx.harness_shadowed.contains(&c.site_byte)
            && !self.vocab.cypress_command(&head, &name)
            && let Some(lib) = ctx.harness.get(head.as_str())
        {
            found = Some((
                ExternalKind::ThirdParty,
                (*lib).to_string(),
                (*lib).to_string(),
                ExternalEvidence::HarnessGlobal,
            ));
        }
        // A receiver type propagation rewrote is first followed as the
        // source wrote it: what it holds (a construction, a call's
        // result, a declared type) names the value better than the type
        // inferred for it.
        let mut followed: Option<Vec<String>> = None;
        // The chain reached a value that is no longer its head's library's.
        let mut left_library = false;
        if found.is_none()
            && rewritten
            && !qual.is_empty()
            && let Some(rv) = recv
            && let Some(o) = rv.site_origin(ctx, c, r, &qual, false)
        {
            followed = Some(o.path);
            found = Some((o.kind, o.library, o.module, o.evidence));
        }
        let mut opaque = false;
        // A receiver typed with an annotation that names no class
        // (`a: Any`): nothing here says whose the method is.
        if found.is_none()
            && lang == "python"
            && (rewritten
                || r.is_some_and(|r| {
                    r.typed_receiver || r.weak_receiver_type || r.retyped_receiver
                }))
        {
            let bound = ctx.binds.get(&head).filter(|b| b.class != Class::Internal);
            let library =
                bound.map_or("typing".into(), |b| ctx.library(&b.module, b.class));
            let named = match bound {
                Some(b) if b.module_binding => qual.rsplit('.').next().unwrap_or(&qual),
                _ => ctx.members.get(&head).map_or(head.as_str(), String::as_str),
            };
            opaque = stdlib::is_receiver_opaque_type(lang, &library, named);
            left_library = opaque;
        }
        if found.is_none() && !left_library && !qual.is_empty() && !head.is_empty() {
            if let Some(b) = ctx.binds.get(&head)
                && b.class != Class::Internal
                && !ctx.head_shadowed.contains(&c.site_byte)
            {
                // A chained call is the dependency's only when the head is
                // the module itself or a type (`requests.get(u).json()`,
                // `Command::new(…).arg(…)`), never a symbol taken out of
                // one: `verify(mock).run()` returns a workspace value.
                let type_head = head.starts_with(char::is_uppercase);
                if chain && !b.module_binding && !type_head {
                    // fall through to the rungs below
                } else if chain
                    && receivers::follows(lang)
                    && receivers::chain_leaves_library(
                        lang,
                        &ctx.library(&b.module, b.class),
                        &b.module,
                        &qual,
                        &name,
                        b.module_binding,
                    )
                {
                    left_library = true;
                    // The chain reached a value that is no longer the
                    // library's (`h.digest("hex").padStart(8)`): the
                    // rungs below judge it as written.
                } else {
                    let ev = if chain {
                        ExternalEvidence::ChainHead
                    } else if rewritten
                        || r.is_some_and(|r| {
                            r.typed_receiver || r.weak_receiver_type || r.retyped_receiver
                        })
                    {
                        ExternalEvidence::TypedReceiver
                    } else {
                        ExternalEvidence::QualifiedImport
                    };
                    found = Some((
                        kind_of(b.class),
                        ctx.library(&b.module, b.class),
                        b.module.clone(),
                        ev,
                    ));
                }
            } else if !chain && !ctx.binds.contains_key(&head) {
                // A path written whole, through no import: `std::fs::read`,
                // `serde_json::from_str`, `os.path.join` (Python binds it).
                let plain_path = qual
                    .chars()
                    .all(|ch| ch.is_alphanumeric() || matches!(ch, '_' | ':' | '.'));
                let own = matches!(
                    head.as_str(),
                    "Self" | "self" | "super" | "crate" | "this" | "base"
                ) || self.tree.knows(lang, &head);
                // Rust: a crate path starts lowercase; an unimported
                // capitalized head is a type of this module or the
                // prelude, never a dependency.
                let crate_shaped =
                    lang != "rust" || head.starts_with(|ch: char| ch.is_lowercase());
                // Languages whose qualified call names its module outright,
                // with no import needed: Erlang `m:f`, Elixir `Mod.f`, OCaml
                // `M.f`, Perl `Pkg::f`, R `pkg::f`.
                // Elixir/OCaml modules are capitalized (a lowercase head is
                // a variable: `conn.assigns`); a Perl package is written
                // with `::`, and `main`/`SUPER`/`shift` are not packages.
                let capital = head.starts_with(char::is_uppercase);
                let names_module = match lang {
                    "erlang" | "r" => true,
                    "elixir" | "ocaml" => capital,
                    "perl" => {
                        qual.contains("::")
                            && !matches!(
                                head.as_str(),
                                "main" | "SUPER" | "CORE" | "__PACKAGE__"
                            )
                    }
                    _ => false,
                };
                let path_written = plain_path
                    && !own
                    && crate_shaped
                    && (names_module
                        || r.is_some_and(|r| r.path_receiver)
                        || qual.contains("::"));
                if path_written {
                    let class = self.classify(lang, "import", &qual);
                    if class != Class::Internal {
                        // A path type propagation wrote in place of the
                        // receiver is a type it inferred.
                        let ev = if rewritten {
                            ExternalEvidence::TypedReceiver
                        } else {
                            ExternalEvidence::QualifiedImport
                        };
                        found = Some((
                            kind_of(class),
                            library_of(lang, &qual, class),
                            qual.clone(),
                            ev,
                        ));
                    }
                } else if self.is_stdlib(lang, &head)
                    && bucket_stdlib
                    && module_headed(lang)
                    && !ctx.head_shadowed.contains(&c.site_byte)
                {
                    found = Some((
                        ExternalKind::Stdlib,
                        library_of(lang, &head, Class::Stdlib),
                        head.clone(),
                        ExternalEvidence::StdlibScreen,
                    ));
                } else if lang == "rust"
                    && !own
                    && cgg_core::rust_types::PRELUDE_TYPES.contains(&head.as_str())
                {
                    // `v.push()` typed `Vec<u32>`: the prelude's, never a
                    // glob import's (`use bevy::prelude::*`).
                    found = Some((
                        ExternalKind::Stdlib,
                        stdlib_library_name(lang).to_string(),
                        stdlib_library_name(lang).to_string(),
                        ExternalEvidence::StdlibScreen,
                    ));
                } else if lang == "csharp"
                    && stdlib::CSHARP_TYPE_KEYWORDS.contains(&head.as_str())
                {
                    // `string.IsNullOrEmpty`, `int.Parse`: `System` types.
                    found = Some((
                        ExternalKind::Stdlib,
                        library_of(lang, "System", Class::Stdlib),
                        "System".into(),
                        ExternalEvidence::StdlibScreen,
                    ));
                } else if !own
                    && head.starts_with(char::is_uppercase)
                    && !bucket_stdlib
                    && ctx.wildcards.len() > 1
                    && lang == "csharp"
                    && !ctx.narrowed
                    && let Some(m) = self.sole_third_party(ctx)
                {
                    // `builder.ToTable()` typed `EntityTypeBuilder`, in a
                    // file whose only third-party namespaces are
                    // `Microsoft.EntityFrameworkCore.*`.
                    let class = self.classify(lang, "using", &m);
                    found = Some((
                        kind_of(class),
                        library_of(lang, &m, class),
                        m,
                        ExternalEvidence::SoleWildcard,
                    ));
                } else if !own
                    && head.starts_with(char::is_uppercase)
                    && !bucket_stdlib
                    && ctx.wildcards.len() == 1
                    && !ctx.narrowed
                    // Lean's prelude namespaces (`Option`, `List`) are
                    // open everywhere; an import does not supply them.
                    && lang != "lean"
                    // Java and Groovy record a wildcard only for `import
                    // static X.*`, which brings X's members, never a type
                    // (`Assertions.assertTrue`, `LOGGER.warn` are not
                    // Hamcrest's for `import static …Matchers.*`).
                    && !matches!(lang, "java" | "groovy")
                {
                    // `JsonConvert.Serialize()` after `using Newtonsoft.Json;`
                    // as the file's only external wildcard import.
                    let m = ctx.wildcards.iter().next().cloned().unwrap_or_default();
                    let class = self.classify(lang, "import", &m);
                    found = Some((
                        kind_of(class),
                        library_of(lang, &m, class),
                        m,
                        ExternalEvidence::SoleWildcard,
                    ));
                } else if !own
                    && head.starts_with(char::is_uppercase)
                    && !bucket_stdlib
                    && matches!(lang, "objc" | "swift")
                    && ctx.c_headers.len() + ctx.wildcards.len() == 1
                    && !ctx.narrowed
                {
                    let m = ctx
                        .c_headers
                        .first()
                        .or(ctx.wildcards.iter().next())
                        .cloned()
                        .unwrap_or_default();
                    let class = self.classify(lang, "import", &m);
                    found = Some((
                        kind_of(class),
                        library_of(lang, &m, class),
                        m,
                        ExternalEvidence::SoleWildcard,
                    ));
                }
            }
        }
        // A receiver whose type is a construction written through an
        // import (`hub = fancyfw.Hub()`): type propagation rewrote the
        // receiver to the class and kept the module it was written
        // through (`RefRecord::receiver_module`). The call goes to that
        // library, at `medium` at most (`ConstructedReceiver`): the
        // local's type is a file-wide guess, never certain.
        // A receiver propagation left as written whose every type record
        // is a construction through such an import (`const hub = new
        // Hub()` at module level): the same reading, from the file's types.
        let from_types = (found.is_none()
            && !chain
            && !qual.contains('.')
            && !ctx.typed_elsewhere.contains(&c.site_byte))
        .then(|| ctx.constructed.get(head.as_str()).copied())
        .flatten();
        let written_module = r
            .and_then(|r| r.receiver_module.as_deref())
            .filter(|m| !m.is_empty())
            .or(from_types);
        // The symbol names the type (`Hub.on`), as a rewritten receiver
        // would, not the variable.
        let constructed_type = from_types.filter(|_| {
            !r.is_some_and(|r| {
                r.receiver_module.as_deref().is_some_and(|m| !m.is_empty())
            })
        });
        if found.is_none()
            && !qual.is_empty()
            && let Some(m) = written_module
        {
            let mhead = leading_ident(m).trim_start_matches('$');
            // A library load (`ctypes.CDLL(p)`) constructs a handle on
            // the loaded library, whose functions are not the loader's.
            let load = format!("{m}.{qual}");
            let load: Vec<&str> = load
                .split(['.', ':', '/', '\\'])
                .filter(|s| !s.is_empty())
                .collect();
            if let Some(b) = ctx.binds.get(mhead)
                && b.class != Class::Internal
                && !self.tree.names_in_scope(lang, &head)
                && !receivers::is_library_load(lang, &load)
            {
                let rest = m[mhead.len()..].trim_start_matches(['.', ':', '/']);
                let written = if rest.is_empty() || !b.module_binding {
                    b.module.clone()
                } else {
                    format!("{}{sep}{rest}", b.module)
                };
                found = Some((
                    kind_of(b.class),
                    ctx.library(&b.module, b.class),
                    written,
                    ExternalEvidence::ConstructedReceiver,
                ));
            }
        }
        // A receiver that is a local, parameter or field holding a value
        // a library made: followed back through the file's bindings to
        // the construction, declared type or call it came from.
        if found.is_none()
            && followed.is_none()
            && !qual.is_empty()
            && let Some(rv) = recv
            && let Some(o) = rv.site_origin(ctx, c, r, &qual, true)
        {
            followed = Some(o.path);
            found = Some((o.kind, o.library, o.module, o.evidence));
        }
        // Java: a bare call of a method the enclosing class inherits from
        // a library (`refresh()` in a class extending one of its types).
        if found.is_none()
            && qual.is_empty()
            && lang == "java"
            && !ctx.binds.contains_key(name.as_str())
            && let Some(o) = recv.and_then(|rv| rv.bare_origin(c))
        {
            followed = Some(o.path);
            found = Some((o.kind, o.library, o.module, o.evidence));
        }
        // C#: `this._t.Send()`, `_t` declared with a type only the one
        // outside namespace can supply, is read as `_t.Send()` is once
        // propagation has typed it (the sole-wildcard rung above).
        let mut field_type: Option<String> = None;
        if found.is_none()
            && lang == "csharp"
            && !bucket_stdlib
            && !ctx.narrowed
            && qual.starts_with("this.")
            && let Some(ty) = recv.and_then(|rv| rv.site_tree_type(ctx, c, r, &qual))
            && ty.starts_with(char::is_uppercase)
            && !self.tree.knows(lang, &ty)
            && let Some(m) = self.sole_third_party(ctx)
        {
            let class = self.classify(lang, "using", &m);
            found = Some((
                kind_of(class),
                library_of(lang, &m, class),
                m,
                ExternalEvidence::SoleWildcard,
            ));
            field_type = Some(ty);
        }
        // Assembly calls a C library function by its symbol.
        if found.is_none() && qual.is_empty() && lang == "asm" {
            let n = name.trim_start_matches('_');
            if stdlib::stdlib_names("c").is_some_and(|s| s.contains(n)) {
                found = Some((
                    ExternalKind::Stdlib,
                    "libc".into(),
                    "libc".into(),
                    ExternalEvidence::StdlibScreen,
                ));
            } else if ctx.binds.contains_key(name.as_str()) {
                found = Some((
                    ExternalKind::ThirdParty,
                    "<extern>".into(),
                    "<extern>".into(),
                    ExternalEvidence::SelectiveImport,
                ));
            }
        }
        if found.is_none()
            && qual.is_empty()
            && let Some(b) = ctx.binds.get(name.as_str())
            && b.class != Class::Internal
        {
            found = Some((
                kind_of(b.class),
                ctx.library(&b.module, b.class),
                b.module.clone(),
                ExternalEvidence::SelectiveImport,
            ));
        }
        // The resolver refused the call as written through an out-of-tree
        // import. It records that only when the tree has a callable of the
        // name, so the rungs above, which any such call goes through, come
        // first: an unrelated in-tree namesake never changes how a site is
        // named. The refusal speaks for a site they left unread, or read as
        // a guess.
        // Dart and Swift imports name no type: the resolver infers the
        // module as the rungs above do, and has nothing to add.
        if let UnresolvedReason::ExternalModule { module } = &c.reason
            && !left_library
            && !matches!(lang, "dart" | "swift")
            && found.as_ref().is_none_or(|f| {
                matches!(
                    f.3,
                    ExternalEvidence::SoleWildcard | ExternalEvidence::StdlibScreen
                )
            })
        {
            let class = match self.classify(lang, "import", module) {
                Class::Internal => Class::External,
                class => class,
            };
            found = Some((
                kind_of(class),
                ctx.library(module, class),
                module.clone(),
                ExternalEvidence::ResolverRefusal,
            ));
        }
        // C family: the OS interface, then a prefix of an included header.
        if found.is_none()
            && qual.is_empty()
            && matches!(lang, "c" | "cpp" | "objc" | "asm")
        {
            if SYSTEM_APIS.contains(&name.as_str()) {
                let lib = if name.starts_with(char::is_uppercase) {
                    "win32"
                } else {
                    "posix"
                };
                found = Some((
                    ExternalKind::System,
                    lib.into(),
                    lib.into(),
                    ExternalEvidence::SystemInterface,
                ));
            } else if !bucket_stdlib {
                let lname = name.to_ascii_lowercase();
                let hits: Vec<&String> = ctx
                    .c_headers
                    .iter()
                    .filter(|h| {
                        let lib =
                            library_of(lang, h, Class::External).to_ascii_lowercase();
                        let lib = lib.trim_start_matches("lib");
                        lib.len() >= 2 && lname.starts_with(lib)
                    })
                    .collect();
                if hits.len() == 1 {
                    let h = hits[0];
                    found = Some((
                        ExternalKind::ThirdParty,
                        library_of(lang, h, Class::External),
                        h.clone(),
                        ExternalEvidence::NamePrefix,
                    ));
                } else if ctx.c_headers.len() == 1 {
                    let h = &ctx.c_headers[0];
                    found = Some((
                        ExternalKind::ThirdParty,
                        library_of(lang, h, Class::External),
                        h.clone(),
                        ExternalEvidence::SoleWildcard,
                    ));
                }
            }
        }
        // Verilog `$display`, `$finish`: system tasks are the language's own.
        if found.is_none()
            && qual.is_empty()
            && lang == "verilog"
            && name.starts_with('$')
        {
            found = Some((
                ExternalKind::Stdlib,
                "system-tasks".into(),
                "system-tasks".into(),
                ExternalEvidence::StdlibScreen,
            ));
        }
        // Verilog/VHDL: an instance of a module the tree never defines is a
        // vendor primitive or IP core.
        if found.is_none()
            && qual.is_empty()
            && !bucket_stdlib
            && matches!(lang, "verilog" | "vhdl")
            // A Verilog call that is no instance counts its arguments.
            && (lang == "vhdl"
                || ctx
                    .refs
                    .get(&(c.site_byte, name.as_str()))
                    .is_none_or(|r| r.arity.is_none()))
        {
            found = Some((
                ExternalKind::ThirdParty,
                name.clone(),
                name.clone(),
                ExternalEvidence::UndefinedInstance,
            ));
        }
        // Off a chain that left its head's library, only the method's own
        // name says standard library, not the head's.
        if found.is_none()
            && bucket_stdlib
            && !opaque
            && !ctx.head_shadowed.contains(&c.site_byte)
            && (!left_library
                || stdlib::stdlib_names(lang).is_some_and(|s| s.contains(name.as_str())))
        {
            let lib = stdlib_library_name(lang).to_string();
            found = Some((
                ExternalKind::Stdlib,
                lib.clone(),
                lib,
                ExternalEvidence::StdlibScreen,
            ));
        }
        if found.is_none()
            && qual.is_empty()
            && ctx.wildcards.len() == 1
            && !ctx.narrowed
            // A callee that is an expression (`(f)(x)`) is no import's name.
            && !name.contains(['(', '{', ' '])
        {
            let m = ctx.wildcards.iter().next().cloned().unwrap_or_default();
            let class = self.classify(lang, "import", &m);
            found = Some((
                kind_of(class),
                library_of(lang, &m, class),
                m,
                ExternalEvidence::SoleWildcard,
            ));
        }
        // cgo: `C.f()` through `import "C"` is a native call.
        if lang == "go" && head == "C" && ctx.binds.contains_key("C") {
            found = Some((
                ExternalKind::Native,
                "cgo".into(),
                "C".into(),
                ExternalEvidence::ForeignDeclaration,
            ));
        }
        // Process and native boundaries override the library's kind.
        let module = found.as_ref().map(|f| f.2.as_str());
        let uses = ctx.uses_at.get(&c.site_byte);
        // A plugin may anchor the site at the callee rather than the call
        // node; then the record on the same line, naming this callee, is
        // the one.
        let literal = |k: ExternalUseKind| {
            let assign = cgg_lang::externals::spawn::FORM_PROGRAM_ASSIGN;
            uses.and_then(|v| v.iter().find(|u| u.kind == k && u.form != assign))
                .or_else(|| {
                    // Several on the line: the nearest before the site.
                    ctx.uses_by_line.get(&c.site_line).and_then(|v| {
                        v.iter()
                            .filter(|u| {
                                u.kind == k
                                    && u.form != assign
                                    && unify(&u.symbol).ends_with(&unify(&name))
                            })
                            .min_by_key(|u| {
                                (
                                    u.site_byte > c.site_byte,
                                    c.site_byte.abs_diff(u.site_byte),
                                )
                            })
                    })
                })
                .map(|u| u.module.clone())
        };
        // A spawn construct the extractor saw whole (backticks, a Perl
        // pipe `open`, Groovy `"cmd".execute()`, Scala `"cmd".!`): a
        // process exit whatever the call's own name is.
        let tail_of = |s: &str| -> String {
            s.rsplit(['.', ':', '/', '>'])
                .next()
                .unwrap_or(s)
                .to_string()
        };
        if let Some(u) = uses
            .into_iter()
            .flatten()
            .chain(ctx.uses_by_line.get(&c.site_line).into_iter().flatten())
            .filter(|u| {
                u.kind == ExternalUseKind::ProcessSpawn
                    && cgg_lang::externals::spawn::CONFIRMED_FORMS
                        .contains(&u.form.as_str())
                    && tail_of(&u.symbol).eq_ignore_ascii_case(&tail_of(&name))
            })
            .min_by_key(|u| {
                (u.site_byte > c.site_byte, c.site_byte.abs_diff(u.site_byte))
            })
        {
            let prog = program_of(&u.module);
            let ev = if prog == DYNAMIC {
                ExternalEvidence::None
            } else {
                ExternalEvidence::LiteralArgument
            };
            let via = if qual.is_empty() || qual.starts_with(['"', '\'', '[']) {
                name.clone()
            } else {
                format!("{qual}{sep}{name}")
            };
            return mk(ExternalKind::Process, prog.clone(), prog, via, ev);
        }
        // `from os import system as sysc`: the API is `system`.
        let api_name = if qual.is_empty() {
            ctx.renames
                .get(&name)
                .cloned()
                .unwrap_or_else(|| name.clone())
        } else {
            name.clone()
        };
        // Only a call whose own name ends an API entry can be one.
        let api_tail = api_name.rsplit(['.', ':', '/']).next().unwrap_or(&api_name);
        let maybe_api = self.api_tails(lang).contains(api_tail);
        // The API as the source reaches it: qualified as written, else
        // by the module that binds the bare name (`exec` bound by
        // `require('child_process')` is `child_process.exec`).
        let api_via = || -> String {
            if !qual.is_empty() {
                // Erlang/Clojure names may carry their qualifier already.
                if api_name.starts_with(&format!("{qual}{sep}")) {
                    return api_name.clone();
                }
                return format!("{qual}{sep}{api_name}");
            }
            match ctx.binds.get(&name).map(|b| b.module.as_str()) {
                Some(m) if !m.is_empty() && m != api_name.as_str() => {
                    let m = m.trim_matches(['"', '\'']);
                    if m.ends_with(&format!("{sep}{api_name}"))
                        || unify(m).ends_with(&format!(".{api_name}"))
                    {
                        m.to_string()
                    } else {
                        format!("{m}{sep}{api_name}")
                    }
                }
                _ => api_name.clone(),
            }
        };
        let spawn_entry = if maybe_api {
            externals_table(PROCESS_SPAWN_APIS, lang)
                .iter()
                .find(|e| api_matches(e, &qual, &api_name, module))
                .copied()
        } else {
            None
        };
        // A bare JavaScript/TypeScript name is a process API only through
        // a process module's binding: `exec` is everyday vocabulary.
        let spawn_entry = spawn_entry.filter(|e| {
            !matches!(lang, "javascript" | "typescript")
                || !qual.is_empty()
                || unify(e).contains('.')
                || module.is_some_and(|m| {
                    JS_SPAWN_MODULES.contains(&m)
                        || JS_SPAWN_MODULES.contains(&m.trim_start_matches("node:"))
                })
        });
        // A process module called as a function under any local name
        // (`const crossSpawn = require('cross-spawn'); crossSpawn(…)`).
        let spawn_entry = spawn_entry.or_else(|| {
            (matches!(lang, "javascript" | "typescript") && qual.is_empty())
                .then_some(())
                .and(module)
                .and_then(|m| {
                    cgg_core::stdlib::JS_CALLABLE_SPAWN_MODULES
                        .iter()
                        .find(|c| **c == m)
                        .copied()
                })
        });
        let lit = literal(ExternalUseKind::ProcessSpawn).filter(|l| !l.is_empty());
        // Julia's `open`/`read`/… run a program only when handed a
        // backtick command.
        let spawn_entry = spawn_entry.filter(|e| {
            lit.is_some()
                || !externals_table(PROCESS_APIS_NEEDING_COMMAND_LITERAL, lang)
                    .contains(e)
        });
        if spawn_entry.is_some() {
            let prog = lit
                .as_deref()
                .map(program_of)
                .unwrap_or_else(|| DYNAMIC.into());
            let ev = if prog == DYNAMIC {
                ExternalEvidence::None
            } else {
                ExternalEvidence::LiteralArgument
            };
            return mk(ExternalKind::Process, prog.clone(), prog, api_via(), ev);
        }
        // A fork: the same program, another process.
        if maybe_api
            && externals_table(PROCESS_FORK_APIS, lang)
                .iter()
                .any(|e| api_matches(e, &qual, &api_name, module))
        {
            return mk(
                ExternalKind::Process,
                FORK_LIBRARY.into(),
                FORK_LIBRARY.into(),
                api_via(),
                ExternalEvidence::SystemInterface,
            );
        }
        if maybe_api
            && externals_table(LIBRARY_LOAD_APIS, lang)
                .iter()
                .any(|e| api_matches(e, &qual, &name, module))
        {
            let lib = literal(ExternalUseKind::LibraryLoad)
                .unwrap_or_else(|| "<dynamic>".into());
            let ev = if lib == "<dynamic>" {
                ExternalEvidence::None
            } else {
                ExternalEvidence::LiteralArgument
            };
            let via = if qual.is_empty() {
                name.clone()
            } else {
                format!("{qual}{sep}{name}")
            };
            return mk(ExternalKind::Native, lib.clone(), lib, via, ev);
        }
        match found {
            Some((kind, library, module, evidence)) if followed.is_some() => {
                let path = followed.unwrap_or_default();
                let mut parts = vec![followed_module(&library, &module, &path)];
                parts.extend(path);
                parts.push(name.clone());
                parts.retain(|p| !p.is_empty());
                let mut a = mk(kind, library, module, parts.join(sep), evidence);
                // The value was followed to its own binding: a weak
                // propagated type does not lower what that declares.
                a.confidence = evidence.confidence();
                a
            }
            Some((kind, library, module, evidence)) => {
                let q = field_type.as_deref().or(constructed_type).unwrap_or(&qual);
                // A name taken out of a module (`from Crypto.Cipher import
                // DES`, `import { C } from 'a/b'`) is part of the path the
                // call goes through: `Cipher.DES.new`, never `Cipher.new`.
                let via = imported_name_path(ctx, &head, &module, &qual, evidence, sep);
                // `from os.path import join as pj`: the API is `join`.
                let name = if qual.is_empty()
                    && evidence == ExternalEvidence::SelectiveImport
                {
                    // A default import names no export of its own.
                    match ctx.renames.get(&name) {
                        Some(orig) if !matches!(orig.as_str(), "default" | "*" | "") => {
                            orig.clone()
                        }
                        _ => name,
                    }
                } else {
                    name
                };
                // Of a Java receiver whose type is known only what names a
                // type is part of the path (`Map.Entry`), not the field or
                // the expression it is (`this.names`, `names().first()`).
                let value = lang == "java"
                    && evidence == ExternalEvidence::ResolverRefusal
                    && !q
                        .split('.')
                        .all(|p| p.starts_with(char::is_uppercase) && !p.contains('('));
                let symbol = symbol_for(
                    &library,
                    via.as_deref().unwrap_or(&module),
                    q,
                    if value { q } else { &head },
                    &name,
                    sep,
                    evidence,
                );
                mk(kind, library, module, symbol, evidence)
            }
            None => mk(
                ExternalKind::Unattributed,
                String::new(),
                String::new(),
                cgg_core::external::leaf_name(&name),
                ExternalEvidence::None,
            ),
        }
    }
}

/// The module path a qualified call goes through when its head is a name
/// an import takes out of a module rather than the module itself: the
/// module followed by the name as the module exports it (`Crypto.Cipher.DES`
/// for `DES` of `from Crypto.Cipher import DES`, the original name for a
/// renamed import). `None` when the head is the module, the import's
/// module already ends with the name (`import a.b.C`), or the evidence
/// does not read the head's binding.
fn imported_name_path(
    ctx: &FileCtx,
    head: &str,
    module: &str,
    qual: &str,
    evidence: ExternalEvidence,
    sep: &str,
) -> Option<String> {
    if qual.is_empty() || head.is_empty() {
        return None;
    }
    if !matches!(
        evidence,
        ExternalEvidence::QualifiedImport
            | ExternalEvidence::TypedReceiver
            | ExternalEvidence::ChainHead
            | ExternalEvidence::ResolverRefusal
    ) {
        return None;
    }
    let b = ctx.binds.get(head)?;
    if b.module_binding || b.module != module {
        return None;
    }
    let orig = ctx.members.get(head)?.as_str();
    // A default import names no export of its own.
    if matches!(orig, "default" | "*" | "") {
        return None;
    }
    let m = module.trim().trim_matches(['"', '\'']);
    // A Zig `import-member` (`<file>#<members>`) writes its members already.
    if m.contains('#') {
        return None;
    }
    let last = m
        .rsplit(['.', ':', '/', '\\'])
        .find(|s| !s.is_empty())
        .unwrap_or(m);
    if last == orig {
        return None;
    }
    Some(format!("{m}{sep}{orig}"))
}

/// The part of a followed value's module below its library, written
/// before the path (`lib/go/thrift` for a `thrift.TProtocol` of
/// `github.com/apache/thrift`, `graph_objects` for `plotly.graph_objects`),
/// as [`symbol_for`] writes it; without its last segment when that is the
/// path's first element (a module that is the class itself).
fn followed_module(library: &str, module: &str, path: &[String]) -> String {
    let m = module.trim_start_matches("::");
    let rel = m
        .strip_prefix(library)
        .unwrap_or(m)
        .trim_start_matches(['.', ':', '/', '\\']);
    if rel.is_empty() {
        return String::new();
    }
    let first = path
        .first()
        .map(|p| p.trim_end_matches("(…)"))
        .unwrap_or("");
    match rel.rfind(['.', ':', '/', '\\']) {
        Some(i) if &rel[i + 1..] == first => {
            rel[..i].trim_end_matches(['.', ':', '/', '\\']).to_string()
        }
        None if rel == first => String::new(),
        _ => rel.to_string(),
    }
}

/// The symbol a site calls, relative to its library: `post` for
/// `requests.post`, `linalg.norm` for `np.linalg.norm`, `fs::read` for
/// `std::fs::read`, `Node::kind` for a `tree_sitter::Node` receiver.
fn symbol_for(
    library: &str,
    module: &str,
    qual: &str,
    head: &str,
    name: &str,
    sep: &str,
    evidence: ExternalEvidence,
) -> String {
    let rel = |path: &str| -> String {
        let p = path.trim_start_matches("::");
        // C#'s `global::` alias qualifier, as `library_of` reads it.
        let p = p.strip_prefix("global::").unwrap_or(p);
        let rest = p.strip_prefix(library).unwrap_or(p);
        rest.trim_start_matches(['.', ':', '/', '\\']).to_string()
    };
    let mut parts: Vec<String> = Vec::new();
    match evidence {
        ExternalEvidence::QualifiedImport
        | ExternalEvidence::TypedReceiver
        | ExternalEvidence::ResolverRefusal
            if !qual.is_empty() =>
        {
            let m = rel(module);
            if !m.is_empty() && module != qual {
                parts.push(m);
            }
            // The qualifier past its head: `linalg` in `np.linalg`.
            let tail = qual
                .strip_prefix(head)
                .unwrap_or("")
                .trim_start_matches(['.', ':', '/', '\\']);
            if module == qual {
                let q = rel(qual);
                if !q.is_empty() {
                    parts.push(q);
                }
            } else if !tail.is_empty() {
                parts.push(tail.to_string());
            }
        }
        ExternalEvidence::ConstructedReceiver => {
            // A module whose last segment is the type itself (Zig `Ast`
            // of `std.zig.Ast`) is written once: `zig.Ast.parse`, never
            // `zig.Ast.Ast.parse`.
            let m = rel(module);
            let first = qual.split(['.', ':', '/', '\\']).next().unwrap_or(qual);
            let m = match m.rsplit_once(['.', ':', '/', '\\']) {
                Some((pre, last)) if last == first => {
                    pre.trim_end_matches(':').to_string()
                }
                None if m == first => String::new(),
                _ => m,
            };
            if !m.is_empty() {
                parts.push(m);
            }
            parts.push(qual.to_string());
        }
        ExternalEvidence::ChainHead => {
            let m = rel(module);
            if !m.is_empty() {
                parts.push(format!("{m}(…)"));
            } else {
                parts.push(format!("{head}(…)"));
            }
        }
        ExternalEvidence::SelectiveImport => {
            // A binding recorded with the name it imports (Scala
            // `import io.circe.parser.decode` binds `decode` to the whole
            // path): the name is written once. A file path's last segment
            // (`lib/es/x` importing `x`) is the file, and stays.
            let m = rel(module);
            let m = match m.rsplit_once(['.', ':', '\\']) {
                Some((pre, last)) if last == name => {
                    pre.trim_end_matches(':').to_string()
                }
                None if m == name => String::new(),
                _ => m,
            };
            if !m.is_empty() {
                parts.push(m);
            }
        }
        // A receiver that is an expression (`f(x).y`, `"a b"`) names no
        // part of a library.
        _ => {
            if !qual.is_empty()
                && !qual.contains(['(', '[', '{', '"', '\'', '`'])
                && !qual.contains(char::is_whitespace)
            {
                parts.push(qual.to_string());
            }
        }
    }
    parts.push(cgg_core::external::leaf_name(name));
    parts.retain(|p| !p.is_empty());
    parts.join(sep)
}

/// The innermost callable of `file` containing `byte`.
fn enclosing(spans: &[(u32, u32, CallableId)], byte: u32) -> Option<CallableId> {
    spans
        .iter()
        .filter(|(s, e, _)| *s <= byte && byte < *e)
        .min_by_key(|(s, e, _)| e - s)
        .map(|(_, _, id)| *id)
}

#[derive(Default)]
struct LibAcc {
    modules: BTreeSet<String>,
    imports: Vec<ImportSite>,
    symbols: BTreeMap<String, u64>,
    callers: BTreeMap<(String, String, u32), (Option<CallableId>, u64)>,
    sites: Vec<ExternalSite>,
    handoffs: Vec<Handoff>,
    /// Some import or site of it is outside test code.
    outside_tests: bool,
}

/// The calls the graph binds in the tree on evidence, by (file, line,
/// callee simple name): what may outweigh a SQL label. An edge drawn from
/// the called name alone (`name-only`, `candidates`) is weaker than the SQL
/// API the label was read from (`session.createNativeQuery(q)` guessed to be
/// an unrelated class's method), so it counts only when the receiver names
/// the class too: `Spec.run(q)`, or `dataService.query(q)` to
/// `DataService.query`.
fn sql_calls_in_tree(
    graph: &Graph,
    facts: &HashMap<FileId, &FileFacts>,
) -> HashSet<(FileId, u32, String)> {
    // Only the files that have a SQL label to weigh.
    let labelled: HashSet<FileId> = facts
        .iter()
        .filter(|(_, f)| {
            f.view_refs
                .iter()
                .any(|v| v.kind == cgg_lang::sql_text::TEXT_KIND)
        })
        .map(|(id, _)| *id)
        .collect();
    let mut out = HashSet::new();
    if labelled.is_empty() {
        return out;
    }
    let owner = |qn: &str| {
        let tail = process::name_tail(qn);
        let head = qn.strip_suffix(tail).unwrap_or("");
        process::name_tail(head.trim_end_matches(['.', ':', '#'])).to_string()
    };
    let owners: HashSet<String> = graph
        .callables
        .values()
        .filter(|c| !c.synthetic)
        .map(|c| owner(&c.qualified_name))
        .collect();
    let mut receivers: HashMap<(FileId, u32, &str), Vec<&str>> = HashMap::new();
    for id in &labelled {
        for r in &facts[id].references {
            receivers
                .entry((*id, r.site_line, r.name.as_str()))
                .or_default()
                .push(process::name_tail(&r.receiver_hint));
        }
    }
    for e in &graph.edges {
        let (Some(src), Some(dst)) =
            (graph.callables.get(&e.src), graph.callables.get(&e.dst))
        else {
            continue;
        };
        if dst.synthetic || !labelled.contains(&src.file) {
            continue;
        }
        let name = process::name_tail(&dst.qualified_name);
        let guess = matches!(
            e.uncertain,
            Some(Uncertainty::NameOnly | Uncertainty::Candidates)
        );
        let named = || {
            let class = owner(&dst.qualified_name);
            receivers
                .get(&(src.file, e.site_line, name))
                .is_some_and(|rs| {
                    rs.iter().any(|r| {
                        !r.is_empty()
                            && (r.eq_ignore_ascii_case(&class)
                                || r.starts_with(char::is_uppercase)
                                    && owners.contains(*r))
                    })
                })
        };
        if !guess || named() {
            out.insert((src.file, e.site_line, name.to_string()));
        }
    }
    out
}

/// Build the inventory.
pub fn inventory(
    graph: &Graph,
    facts: &[FileFacts],
    records: &[AuditFileRecord],
    spec: &ExternalsSpec,
    handoffs: &crate::handoffs::HandoffBindings,
) -> ExternalsInventory {
    let pass = {
        let _s = cgg_core::profile::span("post::externals::vocab");
        Pass {
            memo: Default::default(),
            tails: Default::default(),
            tree: TreeNames::build(facts),
            vocab: WorkspaceVocab::build(graph, facts),
        }
    };
    let by_file: HashMap<FileId, &FileFacts> =
        facts.iter().map(|f| (f.file, f)).collect();
    let mut spans: HashMap<FileId, Vec<(u32, u32, CallableId)>> = HashMap::new();
    for c in graph.callables.values().filter(|c| !c.synthetic) {
        spans
            .entry(c.file)
            .or_default()
            .push((c.start_byte, c.end_byte, c.id));
    }
    for v in spans.values_mut() {
        v.sort();
    }
    // In-tree calls by (file, line, callee simple name): a process API
    // name the tree itself defines and the call reached is no exit.
    let in_tree_calls: HashSet<(FileId, u32, String)> = graph
        .edges
        .iter()
        .filter_map(|e| {
            let src = graph.callables.get(&e.src)?;
            let dst = graph.callables.get(&e.dst)?;
            (!dst.synthetic).then(|| {
                (
                    src.file,
                    e.site_line,
                    process::name_tail(&dst.qualified_name).to_string(),
                )
            })
        })
        .collect();

    let sql_in_tree = sql_calls_in_tree(graph, &by_file);

    let mut libs: BTreeMap<(ExternalKind, String, String), LibAcc> = BTreeMap::new();
    let mut unattributed: BTreeMap<(String, String), UnattributedGroup> = BTreeMap::new();
    let mut coverage: BTreeMap<String, (LanguageCoverage, BTreeSet<String>)> =
        BTreeMap::new();
    let mut totals = ExternalTotals::default();
    let mut leaves: Vec<LeafSite> = Vec::new();
    let mut accounted = 0u64;
    let mut decorated: Vec<DecoratedSite> = Vec::new();
    let ffi_run = ffi::RunIndex::default();
    // Library values other in-tree files bind (`imported-receiver`),
    // indexed only when a receiver reaches one.
    let imported = imported::Imported::new(&pass, graph, facts, records);

    for rec in records {
        let Some(f) = by_file.get(&rec.file) else {
            continue;
        };
        let ctx = {
            let _s = cgg_core::profile::span("post::externals::file-ctx");
            pass.file_ctx(f, None)
        };
        // A file with imports scoped to a function or block
        // (`ImportRecord::scope`) attributes each site through the
        // module-level imports plus the scoped ones visible at it, as the
        // resolver binds it: one context per set of visible scoped
        // imports, built once.
        let scoped: Vec<usize> = f
            .imports
            .iter()
            .enumerate()
            .filter(|(_, i)| i.scope.is_some())
            .map(|(n, _)| n)
            .collect();
        let key_at = |byte: u32| -> Vec<usize> {
            scoped
                .iter()
                .copied()
                .filter(|&n| f.imports[n].visible_at(byte))
                .collect()
        };
        let views: BTreeMap<Vec<usize>, FileCtx> = if scoped.is_empty() {
            BTreeMap::new()
        } else {
            let _s = cgg_core::profile::span("post::externals::file-ctx");
            let keys: BTreeSet<Vec<usize>> = rec
                .stdlib_calls
                .iter()
                .chain(rec.external_calls.iter())
                .map(|c| c.site_byte)
                .chain(
                    f.external_uses
                        .iter()
                        .filter(|u| u.kind == ExternalUseKind::QualifiedCall)
                        .map(|u| u.site_byte),
                )
                .map(key_at)
                .collect();
            keys.into_iter()
                .map(|k| {
                    let mut v = pass.file_ctx(f, Some(&k));
                    pass.narrow(&mut v, &ctx);
                    (k, v)
                })
                .collect()
        };
        let ctx_at = |byte: u32| -> &FileCtx {
            if scoped.is_empty() {
                &ctx
            } else {
                views.get(&key_at(byte)).unwrap_or(&ctx)
            }
        };
        let _site_span = cgg_core::profile::span("post::externals::sites");
        let lang = f.language.clone();
        let path = rec.path.display().to_string();
        let cov = coverage.entry(lang.clone()).or_insert_with(|| {
            (
                LanguageCoverage {
                    language: lang.clone(),
                    ..Default::default()
                },
                BTreeSet::new(),
            )
        });
        cov.0.files += 1;
        // A project's `global using` is an import site of the file writing
        // it only (`ImportRecord::is_ambient`, line 0 elsewhere), and so is
        // an Elixir `use`'s line.
        let written = |i: &&ClassifiedImport| {
            !matches!(lang.as_str(), "csharp" | "elixir") || i.line != 0
        };
        cov.0.imports += ctx.imports.iter().filter(written).count() as u64;
        for i in &f.imports {
            if !is_identity_kind(&lang, &i.kind) {
                cov.1.insert(i.kind.clone());
            }
        }
        for u in &f.external_uses {
            if u.kind != ExternalUseKind::CallbackArg {
                cov.1.insert(u.form.clone());
            }
        }
        let file_test = graph
            .files
            .get(&rec.file)
            .is_some_and(|fr| fr.test_role.is_some());
        let caller_qn = |id: Option<CallableId>| -> String {
            id.and_then(|id| graph.callables.get(&id))
                .map(|c| c.qualified_name.clone())
                .unwrap_or_else(|| format!("<toplevel>::{path}"))
        };
        // Imports into the inventory.
        for imp in ctx.imports.iter().filter(written) {
            let kind = match imp.class {
                Class::Internal => continue,
                Class::Stdlib => ExternalKind::Stdlib,
                Class::System => ExternalKind::System,
                Class::External => ExternalKind::ThirdParty,
            };
            if !spec.shows(kind) {
                continue;
            }
            let class = imp.class;
            let lib = ctx.library(&imp.module, class);
            let acc = libs.entry((kind, lang.clone(), lib)).or_default();
            acc.outside_tests |= !file_test;
            acc.modules.insert(imp.module.clone());
            acc.imports.push(ImportSite {
                path: path.clone(),
                line: imp.line,
                module: imp.module.clone(),
                alias: imp.alias.clone(),
            });
        }
        let file_spans = spans.get(&rec.file).map(Vec::as_slice).unwrap_or(&[]);
        // Set around recording a `sql` site whose statement groups the
        // spec does not select (`--externals=sql:write`): withheld.
        let sql_withheld = std::cell::Cell::new(false);
        let mut record = |a: Attributed,
                          caller: Option<CallableId>,
                          line: u32,
                          byte: u32,
                          libs: &mut BTreeMap<(ExternalKind, String, String), LibAcc>,
                          unattributed: &mut BTreeMap<
            (String, String),
            UnattributedGroup,
        >,
                          cov: &mut LanguageCoverage| {
            accounted += 1;
            totals.sites += 1;
            *totals.by_kind.entry(a.kind.slug().into()).or_default() += 1;
            cov.sites += 1;
            if a.kind == ExternalKind::Unattributed {
                cov.unattributed += 1;
            } else {
                cov.attributed += 1;
            }
            if !spec.shows(a.kind) || a.kind == ExternalKind::Sql && sql_withheld.get() {
                *totals.withheld.entry(a.kind.slug().into()).or_default() += 1;
                return;
            }
            *totals
                .by_confidence
                .entry(conf_slug(a.confidence).into())
                .or_default() += 1;
            let site = ExternalSite {
                caller,
                caller_qualified_name: caller_qn(caller),
                path: path.clone(),
                line,
                symbol: a.symbol.clone(),
                evidence: a.evidence,
                confidence: a.confidence,
                sql: None,
            };
            if a.kind == ExternalKind::Unattributed {
                let g = unattributed
                    .entry((a.language.clone(), a.symbol.clone()))
                    .or_insert_with(|| UnattributedGroup {
                        language: a.language.clone(),
                        name: a.symbol.clone(),
                        ..Default::default()
                    });
                g.sites += 1;
                if g.sample.len() < 5 {
                    g.sample.push(site);
                }
                leaves.push(LeafSite {
                    kind: a.kind,
                    library: a.language.clone(),
                    symbol: a.symbol,
                    caller,
                    file: rec.file,
                    line,
                    byte,
                    confidence: a.confidence,
                });
                return;
            }
            let acc = libs
                .entry((a.kind, a.language.clone(), a.library.clone()))
                .or_default();
            acc.outside_tests |= !file_test
                && caller
                    .and_then(|id| graph.callables.get(&id))
                    .is_none_or(|c| c.test_role.is_none());
            if !a.module.is_empty() {
                acc.modules.insert(a.module.clone());
            }
            *acc.symbols.entry(a.symbol.clone()).or_default() += 1;
            let ck = (
                site.caller_qualified_name.clone(),
                path.clone(),
                caller
                    .and_then(|id| graph.callables.get(&id))
                    .map_or(0, |c| c.start_line),
            );
            acc.callers.entry(ck).or_insert((caller, 0)).1 += 1;
            acc.sites.push(site);
            leaves.push(LeafSite {
                kind: a.kind,
                library: a.library,
                symbol: a.symbol,
                caller,
                file: rec.file,
                line,
                byte,
                confidence: a.confidence,
            });
        };
        // Receivers to follow back: only a file that records bindings or
        // had a receiver rewritten has any.
        let recv = (receivers::follows(&lang)
            && (!rec.external_calls.is_empty() || !rec.stdlib_calls.is_empty()))
        .then(|| Receivers::build(f, rec).with_cross(&imported));
        // Foreign-function declarations: their exits hang off the callable
        // declared, or off the calls using a declaration with none.
        let mut ffi_decls =
            ffi::FileDecls::build(graph, f, file_spans, &ffi_run, &|m| match pass
                .classify(&lang, "import", m)
            {
                Class::Internal => None,
                Class::Stdlib => Some(ExternalKind::Stdlib),
                Class::System => Some(ExternalKind::System),
                Class::External => Some(ExternalKind::ThirdParty),
            });
        // Calls that send SQL (`cgg_lang::sql_text`, embedded `EXEC SQL`):
        // a bucket site at one becomes a `sql` site of the API's library
        // (one site, enriched, never counted twice); the rest are sites of
        // their own below.
        let sql_sites: Vec<(u32, u32, cgg_lang::sql_text::TextSite)> = f
            .view_refs
            .iter()
            .filter(|v| v.kind == cgg_lang::sql_text::TEXT_KIND)
            .map(|v| (v.site_byte, v.site_line, cgg_lang::sql_text::parse_site(v)))
            .collect();
        let mut sql_claimed: Vec<bool> = vec![false; sql_sites.len()];
        let mut bucket_bytes: HashSet<(u32, &str)> = HashSet::new();
        let mut claimed_handles: HashSet<u32> = HashSet::new();
        let mut bucket_lines: HashSet<(u32, String)> = HashSet::new();
        for (calls, is_std) in [(&rec.stdlib_calls, true), (&rec.external_calls, false)] {
            for c in calls {
                bucket_bytes.insert((c.site_byte, c.name.as_str()));
                bucket_lines.insert((
                    c.site_line,
                    process::name_tail(&c.name).to_ascii_lowercase(),
                ));
                let site_ctx = ctx_at(c.site_byte);
                // A call through a loaded-library handle is the handle's
                // (`loaded-library-receiver`); a declaration only claims the
                // calls no handle reading covers.
                let through_handle = handles::site_use(site_ctx, c).is_some_and(|u| {
                    claimed_handles.insert(u.site_byte);
                    true
                });
                // Asked either way: a declaration a call uses is not left
                // at the file's top level.
                let declared = ffi_decls.attribute_call(c);
                let mut a = match declared.filter(|_| !through_handle) {
                    Some(a) => a,
                    None => pass.attribute(site_ctx, c, is_std, recv.as_ref()),
                };
                let caller = c.src.or_else(|| enclosing(file_spans, c.site_byte));
                // A process object whose program an assignment in the same
                // callable names (`psi.FileName = "dotnet"`, then
                // `Process.Start(psi)`).
                // `[t launch]` on an object given a program
                // (`t.launchPath = @"/usr/bin/git"`) is that program's exit,
                // whatever the message's own attribution was.
                if a.kind != ExternalKind::Process
                    && let Some(u) = f.external_uses.iter().find(|u| {
                        u.site_byte == c.site_byte
                            && u.form == cgg_lang::externals::spawn::FORM_LAUNCH_OBJECT
                    })
                    && let Some(prog) = process::assigned_program(
                        f,
                        c.site_byte,
                        c.site_line,
                        &c.name,
                        |b| enclosing(file_spans, b) == caller,
                    )
                {
                    a = Attributed {
                        kind: ExternalKind::Process,
                        language: a.language.clone(),
                        library: prog.clone(),
                        module: prog,
                        symbol: u.symbol.clone(),
                        evidence: ExternalEvidence::LiteralArgument,
                        confidence: ExternalEvidence::LiteralArgument.confidence(),
                    };
                }
                if a.kind == ExternalKind::Process
                    && a.library == DYNAMIC
                    && let Some(prog) = process::assigned_program(
                        f,
                        c.site_byte,
                        c.site_line,
                        &c.name,
                        |b| enclosing(file_spans, b) == caller,
                    )
                {
                    a.library = prog.clone();
                    a.module = prog;
                    a.evidence = ExternalEvidence::LiteralArgument;
                    a.confidence = a.evidence.confidence();
                }
                // A database API call handed SQL text: the `sql` exit of its
                // library, named by the statement's verb.
                let mut sql_info = None;
                if !sql_sites.is_empty() {
                    let tail = process::name_tail(&c.name);
                    if let Some(k) =
                        sql_sites.iter().enumerate().position(|(k, (b, _, t))| {
                            !sql_claimed[k] && *b == c.site_byte && t.callee == tail
                        })
                    {
                        sql_claimed[k] = true;
                        let (lib, info, a2) = sql_attributed(a, &sql_sites[k].2);
                        a = a2;
                        sql_info = Some((lib, info));
                    }
                }
                // In-tree callables passed to this call as values: handed
                // to the library it is attributed to.
                if a.kind != ExternalKind::Unattributed
                    && spec.shows(a.kind)
                    && let Some(uses) = site_ctx.uses_by_line.get(&c.site_line)
                {
                    let tail = c.name.rsplit(['.', ':', '/']).next().unwrap_or(&c.name);
                    for u in uses.iter().filter(|u| {
                        u.kind == ExternalUseKind::CallbackArg && u.symbol == tail
                    }) {
                        // The callable the argument names, as the resolver
                        // reads it (`crate::handoffs`); none, no hand-off.
                        let Some(target) = handoffs
                            .get(rec.file, u.site_byte)
                            .or_else(|| {
                                let (file, start) =
                                    recv.as_ref()?.handoff_target(site_ctx, u)?;
                                let of = spans.get(&file)?;
                                let i = of.partition_point(|s| s.0 < start);
                                match &of[i..] {
                                    [one, rest @ ..]
                                        if one.0 == start
                                            && rest
                                                .first()
                                                .is_none_or(|r| r.0 != start) =>
                                    {
                                        Some(one.2)
                                    }
                                    _ => None,
                                }
                            })
                            .and_then(|id| graph.callables.get(&id))
                            .filter(|t| t.simple_name == u.module)
                        else {
                            continue;
                        };
                        let acc = libs
                            .entry((a.kind, a.language.clone(), a.library.clone()))
                            .or_default();
                        let h = Handoff {
                            callable: target.id,
                            qualified_name: target.qualified_name.clone(),
                            symbol: a.symbol.clone(),
                            path: path.clone(),
                            line: c.site_line,
                        };
                        if !acc.handoffs.contains(&h) {
                            acc.handoffs.push(h);
                        }
                    }
                }
                let sql_shown = sql_info
                    .as_ref()
                    .is_none_or(|(_, info)| spec.shows_sql(&info.groups));
                sql_withheld.set(!sql_shown);
                record(
                    a,
                    caller,
                    c.site_line,
                    c.site_byte,
                    &mut libs,
                    &mut unattributed,
                    &mut cov.0,
                );
                sql_withheld.set(false);
                if let Some((lib, info)) = sql_info
                    && sql_shown
                    && spec.shows(ExternalKind::Sql)
                {
                    attach_sql(&mut libs, &lang, &lib, info);
                }
            }
        }
        // SQL sites no bucket site carried (an `EXEC SQL` statement, a call
        // the resolver left in no bucket), unless the graph bound the call
        // in the tree: a `sql` site of their own.
        for (k, (byte, line, t)) in sql_sites.iter().enumerate() {
            if sql_claimed[k]
                || sql_in_tree.contains(&(rec.file, *line, t.callee.clone()))
            {
                continue;
            }
            let base = Attributed {
                kind: ExternalKind::Unattributed,
                language: lang.clone(),
                library: String::new(),
                module: String::new(),
                symbol: t.callee.clone(),
                evidence: ExternalEvidence::None,
                confidence: Confidence::Low,
            };
            let (lib, info, a) = sql_attributed(base, t);
            let caller = enclosing(file_spans, *byte);
            let sql_shown = spec.shows_sql(&info.groups);
            sql_withheld.set(!sql_shown);
            record(
                a,
                caller,
                *line,
                *byte,
                &mut libs,
                &mut unattributed,
                &mut cov.0,
            );
            sql_withheld.set(false);
            if sql_shown {
                attach_sql(&mut libs, &lang, &lib, info);
            }
        }
        // Java `native` / Kotlin `external` methods: implemented outside
        // the tree, in whatever library `System.loadLibrary` loads.
        if matches!(lang.as_str(), "java" | "kotlin" | "scala" | "groovy") {
            let jni = ffi::jni_library(f);
            for d in &f.definitions {
                if ffi::is_jvm_native(&lang, &d.attributes, &d.signature_hint, &jni) {
                    let caller = enclosing(file_spans, d.start_byte);
                    let a = Attributed {
                        kind: ExternalKind::Native,
                        language: lang.clone(),
                        library: jni.clone(),
                        module: jni.clone(),
                        symbol: d.simple_name.clone(),
                        evidence: ExternalEvidence::ForeignDeclaration,
                        confidence: Confidence::High,
                    };
                    record(
                        a,
                        caller,
                        d.start_line,
                        d.start_byte,
                        &mut libs,
                        &mut unattributed,
                        &mut cov.0,
                    );
                }
            }
        }
        // Decorators and annotations of a third-party library on this
        // file's callables: the head bound by an import, or a local typed
        // from a construction written through one. Markers of the
        // language itself are not a library's.
        for (_, _, id) in file_spans {
            let Some(c) = graph.callables.get(id) else {
                continue;
            };
            for attr in &c.attributes {
                // cgg's own labels (`sql-call:<library>`, `dynamic-sql`, `sql-read`) are
                // no library's decorator.
                if stdlib::is_language_marker(&lang, attr)
                    || cgg_lang::sql_text::is_label(attr)
                {
                    continue;
                }
                let body = attr
                    .trim_start_matches('@')
                    .trim_start_matches("#[")
                    .trim_start_matches('[');
                let head = leading_ident(body).trim_start_matches('\\');
                if head.is_empty() {
                    continue;
                }
                let bound = ctx.binds.get(head).or_else(|| {
                    let m = f
                        .local_types
                        .iter()
                        .rev()
                        .find(|t| t.var_name == head && !t.type_module.is_empty())?;
                    ctx.binds.get(leading_ident(&m.type_module))
                });
                if let Some(b) = bound
                    && b.class == Class::External
                {
                    decorated.push(DecoratedSite {
                        callable: c.id,
                        qualified_name: c.qualified_name.clone(),
                        language: lang.clone(),
                        library: ctx.library(&b.module, b.class),
                        attribute: attr.clone(),
                        file: rec.file,
                    });
                }
            }
        }
        // Calls through a library handle no bucket site carried (a call
        // through a function pointer local, one the resolver bound by
        // name): the library's symbol all the same.
        for u in handles::unclaimed(&f.external_uses, &claimed_handles) {
            let (lib, sym, evidence) = handles::attribution(u);
            let a = Attributed {
                kind: ExternalKind::Native,
                language: lang.clone(),
                library: lib.clone(),
                module: lib,
                symbol: sym,
                evidence,
                confidence: evidence.confidence(),
            };
            let caller = enclosing(file_spans, u.site_byte);
            record(
                a,
                caller,
                u.site_line,
                u.site_byte,
                &mut libs,
                &mut unattributed,
                &mut cov.0,
            );
        }
        // Side-channel sites the call graph does not carry.
        for u in &f.external_uses {
            let (kind, evidence) = match u.kind {
                // Read by `ffi::FileDecls`, recorded below.
                ExternalUseKind::ForeignDecl => continue,
                ExternalUseKind::Syscall => {
                    (ExternalKind::System, ExternalEvidence::SystemInterface)
                }
                ExternalUseKind::Provider => {
                    let class = pass.classify(&lang, "provider", &u.module);
                    if class == Class::Internal {
                        continue;
                    }
                    (
                        if class == Class::Stdlib {
                            ExternalKind::Stdlib
                        } else {
                            ExternalKind::ThirdParty
                        },
                        ExternalEvidence::QualifiedImport,
                    )
                }
                ExternalUseKind::QualifiedCall => {
                    if bucket_bytes.contains(&(u.site_byte, u.symbol.as_str())) {
                        continue;
                    }
                    let c = AuditUnresolvedCall::new(
                        None,
                        rec.file,
                        u.site_line,
                        u.site_byte,
                        u.symbol.clone(),
                        u.module.clone(),
                        UnresolvedReason::NoCandidateInFile,
                    );
                    // A qualified call through an in-tree module bound
                    // nothing only if the resolver never saw it; skip
                    // internal ones.
                    let head = leading_ident(&u.module).to_string();
                    let ctx = ctx_at(u.site_byte);
                    if ctx
                        .binds
                        .get(&head)
                        .is_some_and(|b| b.class == Class::Internal)
                        || pass.tree.knows(&lang, &head) && !pass.is_stdlib(&lang, &head)
                    {
                        continue;
                    }
                    let a =
                        pass.attribute(ctx, &c, pass.is_stdlib(&lang, &u.module), None);
                    let caller = enclosing(file_spans, u.site_byte);
                    record(
                        a,
                        caller,
                        u.site_line,
                        u.site_byte,
                        &mut libs,
                        &mut unattributed,
                        &mut cov.0,
                    );
                    continue;
                }
                ExternalUseKind::ProcessSpawn => {
                    // A spawn no audit site carried (backticks, a call the
                    // plugin records under another name or not at all).
                    let consumed = bucket_lines.contains(&(
                        u.site_line,
                        process::name_tail(&u.symbol).to_ascii_lowercase(),
                    ));
                    let Some(a) = (!consumed)
                        .then(|| {
                            pass.process_use(&lang, u, |line, name| {
                                in_tree_calls.contains(&(
                                    rec.file,
                                    line,
                                    name.to_string(),
                                ))
                            })
                        })
                        .flatten()
                    else {
                        continue;
                    };
                    let caller = enclosing(file_spans, u.site_byte);
                    // A dynamic spawn through an object a program was
                    // assigned to earlier in the same callable.
                    let mut a = a;
                    if a.kind == ExternalKind::Process && a.library == DYNAMIC {
                        match process::assigned_program(
                            f,
                            u.site_byte,
                            u.site_line,
                            &u.symbol,
                            |b| enclosing(file_spans, b) == caller,
                        ) {
                            Some(p) => {
                                a.library = p.clone();
                                a.module = p;
                                a.evidence = ExternalEvidence::LiteralArgument;
                                a.confidence = a.evidence.confidence();
                            }
                            None if u.form
                                == cgg_lang::externals::spawn::FORM_LAUNCH_OBJECT =>
                            {
                                continue;
                            }
                            None => {}
                        }
                    }
                    record(
                        a,
                        caller,
                        u.site_line,
                        u.site_byte,
                        &mut libs,
                        &mut unattributed,
                        &mut cov.0,
                    );
                    continue;
                }
                ExternalUseKind::Import
                | ExternalUseKind::LibraryLoad
                | ExternalUseKind::Declares
                | ExternalUseKind::CallbackArg
                | ExternalUseKind::HandleCall => continue,
            };
            let library = if u.module.is_empty() {
                "<dynamic>".to_string()
            } else {
                u.module.clone()
            };
            let a = Attributed {
                kind,
                language: lang.clone(),
                library: if kind == ExternalKind::ThirdParty
                    || kind == ExternalKind::Stdlib
                {
                    library_of(&lang, &library, Class::External)
                } else {
                    library.clone()
                },
                module: library,
                symbol: if u.symbol.is_empty() {
                    u.form.clone()
                } else {
                    u.symbol.clone()
                },
                evidence,
                confidence: evidence.confidence(),
            };
            let caller = enclosing(file_spans, u.site_byte);
            record(
                a,
                caller,
                u.site_line,
                u.site_byte,
                &mut libs,
                &mut unattributed,
                &mut cov.0,
            );
        }
        for (a, caller, line, byte) in ffi_decls.into_records(file_spans) {
            record(
                a,
                caller,
                line,
                byte,
                &mut libs,
                &mut unattributed,
                &mut cov.0,
            );
        }
    }

    // PHP namespaces are case-insensitive: `GuzzleHttp\Client` and
    // `guzzlehttp\client` are one library, named as the tree spells it
    // most often (ties: the first spelling in byte order).
    merge_php_case(&mut libs, &mut leaves, &by_file);

    // Assemble, most-used first within each kind.
    let mut libraries: Vec<Library> = libs
        .into_iter()
        .map(|((kind, language, name), acc)| {
            let mut symbols: Vec<SymbolUse> = acc
                .symbols
                .into_iter()
                .map(|(symbol, sites)| SymbolUse { symbol, sites })
                .collect();
            symbols.sort_by(|a, b| {
                b.sites.cmp(&a.sites).then_with(|| a.symbol.cmp(&b.symbol))
            });
            let mut callers: Vec<CallerUse> = acc
                .callers
                .into_iter()
                .map(|((qn, path, line), (callable, sites))| CallerUse {
                    callable,
                    qualified_name: qn,
                    path,
                    line,
                    sites,
                })
                .collect();
            callers.sort_by(|a, b| {
                b.sites
                    .cmp(&a.sites)
                    .then_with(|| a.qualified_name.cmp(&b.qualified_name))
            });
            Library {
                id: String::new(),
                kind,
                language,
                name,
                modules: acc.modules.into_iter().collect(),
                imports: acc.imports,
                symbols,
                callers,
                sites: acc.sites,
                branches: Vec::new(),
                handoffs: acc.handoffs,
                test_only: !acc.outside_tests,
            }
        })
        .collect();
    libraries.sort_by(|a, b| {
        kind_rank(a.kind)
            .cmp(&kind_rank(b.kind))
            .then_with(|| b.sites.len().cmp(&a.sites.len()))
            .then_with(|| b.imports.len().cmp(&a.imports.len()))
            .then_with(|| a.language.cmp(&b.language))
            .then_with(|| a.name.cmp(&b.name))
    });
    for (i, l) in libraries.iter_mut().enumerate() {
        l.id = format!("L{i}");
        *totals
            .libraries_by_kind
            .entry(l.kind.slug().into())
            .or_default() += 1;
    }
    let mut unattributed: Vec<UnattributedGroup> = unattributed.into_values().collect();
    unattributed.sort_by(|a, b| {
        b.sites
            .cmp(&a.sites)
            .then_with(|| (&a.language, &a.name).cmp(&(&b.language, &b.name)))
    });

    let coverage = coverage
        .into_values()
        .map(|(mut c, forms)| {
            c.forms = forms.into_iter().collect();
            c
        })
        .collect();

    ExternalsInventory {
        report: ExternalsReport {
            schema: EXTERNALS_SCHEMA.to_string(),
            cgg_version: cgg_core::CGG_VERSION.to_string(),
            disclaimer: EXTERNALS_DISCLAIMER.to_string(),
            kinds: spec.kinds().to_vec(),
            totals,
            coverage,
            libraries,
            unattributed,
        },
        leaves,
        accounted,
        decorated,
    }
}

/// Merge PHP libraries whose names differ only in case into the spelling
/// with the most imports and sites, renaming the leaves to match.
fn merge_php_case(
    libs: &mut BTreeMap<(ExternalKind, String, String), LibAcc>,
    leaves: &mut [LeafSite],
    by_file: &HashMap<FileId, &FileFacts>,
) {
    let mut groups: BTreeMap<(ExternalKind, String), Vec<String>> = BTreeMap::new();
    for (kind, lang, name) in libs.keys() {
        if lang == "php" {
            groups
                .entry((*kind, name.to_ascii_lowercase()))
                .or_default()
                .push(name.clone());
        }
    }
    let mut renamed: HashMap<(ExternalKind, String), String> = HashMap::new();
    for ((kind, _), names) in groups {
        if names.len() < 2 {
            continue;
        }
        let weight = |n: &String| {
            libs.get(&(kind, "php".to_string(), n.clone()))
                .map_or(0, |a| a.imports.len() + a.sites.len())
        };
        // `names` is in byte order (the map's): the first of the heaviest.
        let canon = names
            .iter()
            .max_by(|a, b| weight(a).cmp(&weight(b)).then_with(|| b.cmp(a)))
            .cloned()
            .unwrap_or_default();
        let mut into = libs
            .remove(&(kind, "php".to_string(), canon.clone()))
            .unwrap_or_default();
        for n in names.iter().filter(|n| **n != canon) {
            let Some(acc) = libs.remove(&(kind, "php".to_string(), n.clone())) else {
                continue;
            };
            into.modules.extend(acc.modules);
            into.imports.extend(acc.imports);
            for (sym, c) in acc.symbols {
                *into.symbols.entry(sym).or_default() += c;
            }
            for (k, (id, c)) in acc.callers {
                into.callers.entry(k).or_insert((id, 0)).1 += c;
            }
            into.sites.extend(acc.sites);
            for h in acc.handoffs {
                if !into.handoffs.contains(&h) {
                    into.handoffs.push(h);
                }
            }
            into.outside_tests |= acc.outside_tests;
            renamed.insert((kind, n.clone()), canon.clone());
        }
        into.imports
            .sort_by(|a, b| (&a.path, a.line).cmp(&(&b.path, b.line)));
        into.sites
            .sort_by(|a, b| (&a.path, a.line).cmp(&(&b.path, b.line)));
        libs.insert((kind, "php".to_string(), canon), into);
    }
    if renamed.is_empty() {
        return;
    }
    for l in leaves.iter_mut() {
        if by_file.get(&l.file).is_some_and(|f| f.language == "php")
            && let Some(c) = renamed.get(&(l.kind, l.library.clone()))
        {
            l.library = c.clone();
        }
    }
}

/// A site's attribution as a call sending SQL: kind `sql`, the API's
/// library, the first verb (`<dynamic>` when none is literal) as its
/// symbol. Evidence that already named a library is kept; otherwise it is
/// the API table's (`sql-api`).
fn sql_attributed(
    a: Attributed,
    t: &cgg_lang::sql_text::TextSite,
) -> (String, cgg_core::externals::SqlStatement, Attributed) {
    let (evidence, confidence) = match a.kind {
        ExternalKind::ThirdParty | ExternalKind::Stdlib | ExternalKind::System => {
            (a.evidence, a.confidence)
        }
        _ => (
            ExternalEvidence::SqlApi,
            ExternalEvidence::SqlApi.confidence(),
        ),
    };
    let symbol = t
        .verbs
        .first()
        .cloned()
        .unwrap_or_else(|| DYNAMIC.to_string());
    let module = if a.module.is_empty() {
        t.library.clone()
    } else {
        a.module.clone()
    };
    let info = cgg_core::externals::SqlStatement {
        verbs: t.verbs.clone(),
        procedures: t.procedures.clone(),
        dynamic: t.dynamic,
        parameter: t.parameter,
        groups: t.groups.clone(),
        inferred: t.inferred,
        conflict: t.conflict,
    };
    (
        t.library.clone(),
        info,
        Attributed {
            kind: ExternalKind::Sql,
            language: a.language,
            library: t.library.clone(),
            module,
            symbol,
            evidence,
            confidence,
        },
    )
}

/// Hang the statement on the `sql` site just recorded (when it is shown).
fn attach_sql(
    libs: &mut BTreeMap<(ExternalKind, String, String), LibAcc>,
    lang: &str,
    lib: &str,
    info: cgg_core::externals::SqlStatement,
) {
    if let Some(site) = libs
        .get_mut(&(ExternalKind::Sql, lang.to_string(), lib.to_string()))
        .and_then(|acc| acc.sites.last_mut())
    {
        site.sql = Some(info);
    }
}

fn kind_rank(k: ExternalKind) -> usize {
    ExternalKind::ALL
        .iter()
        .position(|x| *x == k)
        .unwrap_or(usize::MAX)
}

fn conf_slug(c: Confidence) -> &'static str {
    match c {
        Confidence::High => "high",
        Confidence::Medium => "medium",
        Confidence::Low => "low",
    }
}

/// Fill each library's example branches: up to three chains from a root
/// (a callable nothing calls, or a framework entry) down to its busiest
/// boundary callers. One multi-source BFS from every root, parent
/// pointers kept, so the whole fill is O(V + E).
pub fn fill_branches(report: &mut ExternalsReport, graph: &Graph) {
    use std::collections::VecDeque;
    let mut callers_of: HashMap<CallableId, Vec<CallableId>> = HashMap::new();
    let mut out: HashMap<CallableId, Vec<CallableId>> = HashMap::new();
    let mut has_in: HashSet<CallableId> = HashSet::new();
    for e in &graph.edges {
        if e.src == e.dst {
            continue;
        }
        if graph
            .callables
            .get(&e.dst)
            .is_some_and(|c| c.synthetic && c.framework_entry.is_none())
        {
            continue;
        }
        out.entry(e.src).or_default().push(e.dst);
        callers_of.entry(e.dst).or_default().push(e.src);
        has_in.insert(e.dst);
    }
    // Roots in graph order, so the result is stable.
    let mut parent: HashMap<CallableId, Option<CallableId>> = HashMap::new();
    let mut queue: VecDeque<CallableId> = VecDeque::new();
    for (id, c) in &graph.callables {
        if (!c.synthetic || c.framework_entry.is_some()) && !has_in.contains(id) {
            parent.insert(*id, None);
            queue.push_back(*id);
        }
    }
    while let Some(n) = queue.pop_front() {
        if let Some(next) = out.get(&n) {
            for m in next {
                if !parent.contains_key(m) {
                    parent.insert(*m, Some(n));
                    queue.push_back(*m);
                }
            }
        }
    }
    let qn = |id: CallableId| {
        graph
            .callables
            .get(&id)
            .map_or_else(String::new, |c| c.qualified_name.clone())
    };
    for lib in &mut report.libraries {
        let mut branches = Vec::new();
        for caller in lib.callers.iter().take(3) {
            let Some(id) = caller.callable else {
                continue;
            };
            let mut chain = vec![];
            let mut cur = Some(id);
            let mut guard = 0;
            while let Some(c) = cur {
                chain.push(qn(c));
                cur = parent.get(&c).copied().flatten();
                guard += 1;
                if guard > 64 {
                    break;
                }
            }
            chain.reverse();
            let sym = lib
                .sites
                .iter()
                .find(|s| s.caller == Some(id))
                .map_or_else(String::new, |s| s.symbol.clone());
            chain.push(format!("{}::{}", lib.name, sym));
            branches.push(chain);
        }
        lib.branches = branches;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn libraries_normalize_per_language() {
        assert_eq!(
            library_of("javascript", "@scope/pkg/sub", Class::External),
            "@scope/pkg"
        );
        assert_eq!(
            library_of("javascript", "lodash/fp", Class::External),
            "lodash"
        );
        assert_eq!(
            library_of("javascript", "node:fs/promises", Class::Stdlib),
            "node:fs"
        );
        assert_eq!(
            library_of("go", "github.com/a/b/c/d", Class::External),
            "github.com/a/b"
        );
        assert_eq!(library_of("go", "net/http", Class::Stdlib), "net/http");
        assert_eq!(
            library_of("go", "github.com/gdamore/tcell/v2", Class::External),
            "github.com/gdamore/tcell/v2"
        );
        assert_eq!(
            library_of(
                "java",
                "com.google.common.collect.ImmutableMap",
                Class::External
            ),
            "com.google.common"
        );
        assert_eq!(
            library_of("rust", "tree_sitter::Node", Class::External),
            "tree_sitter"
        );
        assert_eq!(library_of("python", "os.path", Class::Stdlib), "os");
        assert_eq!(library_of("c", "curl/curl.h", Class::External), "curl");
        assert_eq!(library_of("c", "zlib.h", Class::External), "zlib");
        assert_eq!(
            library_of("dart", "package:http/http.dart", Class::External),
            "http"
        );
        assert_eq!(
            library_of("php", "GuzzleHttp\\Client", Class::External),
            "GuzzleHttp\\Client"
        );
        assert_eq!(
            library_of("starlark", "@rules_cc//cc:defs.bzl", Class::External),
            "@rules_cc"
        );
        assert_eq!(
            library_of(
                "solidity",
                "@openzeppelin/contracts/token/ERC20.sol",
                Class::External
            ),
            "@openzeppelin/contracts"
        );
    }

    #[test]
    fn api_tables_match_written_and_bound_forms() {
        assert!(api_matches("subprocess.run", "subprocess", "run", None));
        assert!(api_matches("subprocess.run", "", "run", Some("subprocess")));
        assert!(!api_matches("system", "obj", "system", None));
        assert!(api_matches("system", "", "system", None));
        assert!(api_matches(
            "Command::new",
            "Command",
            "new",
            Some("std::process::Command")
        ));
        assert!(api_matches(
            "getRuntime().exec",
            "Runtime.getRuntime()",
            "exec",
            None
        ));
        assert_eq!(program_of("/usr/bin/git status"), "git");
        assert_eq!(program_of("$CURL -s"), "<dynamic>");
    }

    #[test]
    fn leading_ident_reads_heads() {
        assert_eq!(leading_ident("os.path"), "os");
        assert_eq!(leading_ident("Command::new(\"git\").arg(x)"), "Command");
        assert_eq!(leading_ident("::std::fs"), "std");
    }
}
