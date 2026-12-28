//! Module-scoped resolution (FINDINGS A4, A5).
//!
//! A call written through an import of a *workspace* module names that
//! module: `svc.spawnJob()` after `import * as svc from './svc'`,
//! `legacy.run()` after `const legacy = require('./legacy')`,
//! `helpers.f()` after `from . import helpers`, `pkg.sub.jobs.Runner().m()`
//! after `import pkg`, `jobs.NewRunner().M()` through a Go package. The
//! cross-file resolver used to look such a call up by its bare name —
//! JavaScript qualified names carry no module, so the lookup returned
//! whichever same-named function was indexed last — or let it fall
//! through to duck-typed fan-out, which added every same-named method in
//! the tree beside the right one.
//!
//! Here the import is followed to the file it names and the call is
//! looked up *in that file*, through the module's own re-exports (`export
//! * from`, `export { a as b } from`, `module.exports = { … }`, a package
//! `__init__.py`'s `from .x import y`). When the call goes through a
//! module and the module's file cannot be determined, or provides nothing
//! the call can name, the call is refused and recorded
//! ([`Scoped::Refused`]) — never bound by name somewhere else.
//!
//! Every lookup is keyed by file, so no answer depends on the order
//! callables were indexed in, and nothing here is built from a list of
//! names: the inputs are import records, file paths, package manifests
//! and qualified names.

use std::collections::{HashMap, HashSet};
use std::path::{Component, Path, PathBuf};

use cgg_core::{
    FileFacts, RefRecord,
    graph::Graph,
    ids::{CallableId, FileId},
};

use crate::heads::WorkspaceVocab;
use crate::js_objects::{Found, Objects};
use crate::ts_namespaces::FileNamespaces;
use cgg_core::{JsMemberValue, JsObject};

/// Re-export chains longer than this are not followed (a cycle is cut by
/// the visited set first).
const MAX_DEPTH: u8 = 8;

/// The local name the JS/TS plugin gives an export it cannot name.
const UNKNOWN_EXPORT: &str = "<value>";

/// File extensions a JavaScript / TypeScript specifier may omit, in the
/// order a specifier is probed with them.
const JS_EXTS: &[&str] = &["ts", "tsx", "js", "jsx", "mjs", "cjs", "mts", "cts"];

/// What module-scoped resolution decided for one call.
#[derive(Debug, PartialEq)]
pub(crate) enum Scoped {
    /// The call names these callables inside the module it is written
    /// through. `certain` when the lookup was exact (a qualified name in
    /// the module's file), rather than a member found by name inside it.
    Bound {
        cids: Vec<CallableId>,
        certain: bool,
    },
    /// The call is through a workspace module that provides nothing it
    /// can name (or whose file cannot be determined). Carries the import
    /// as written.
    Refused(String),
    /// `new X()` / `X()` for a class the module declares without an
    /// explicit constructor.
    NoCtor,
    /// Several copies of one definition (one name declared in several
    /// files) and nothing the caller can see singles one out: nothing
    /// binds, and the site keeps its ordinary unresolved record.
    Ambiguous,
    /// The call is a member of the type of a module-level instance the
    /// call is written through (`import { store } from "./db"`, `db`
    /// building `new Store()`). `certain` as for [`Self::Bound`]; when not,
    /// the type was read off a binding that may be written again.
    Instance {
        cids: Vec<CallableId>,
        certain: bool,
    },
    /// The call is on a value whose type comes from a dependency (a Go
    /// package function declared to return `ext.T`): the external bucket,
    /// with the import path.
    External(String),
}

/// The files a JS/TS specifier names, best first, and whether that is
/// a single file the specifier names exactly (a relative path, a
/// workspace package's own directory) rather than every file a path
/// alias's suffix matches.
#[derive(Debug, Clone, Default, PartialEq)]
struct JsTargets {
    files: Vec<(FileId, (u8, usize))>,
    exact: bool,
}

/// What one lookup across a [`JsTargets`] found.
enum Pick {
    /// One provider (or several that agree), and whether exact.
    One(Vec<CallableId>, bool),
    /// Several matching modules provide different callables and nothing
    /// ranks one first.
    Ambiguous,
    /// No target provides the name.
    Miss,
}

/// A JS/TS module's exports that are not plain top-level definitions.
#[derive(Debug, Default)]
struct JsExports {
    /// `export * from 'spec'`, `module.exports = require('spec')`: the
    /// files `spec` names, best first (resolved once, when the index is
    /// built).
    star: Vec<Vec<FileId>>,
    /// `export * as ns from 'spec'`: `(ns, files)`.
    namespace: Vec<(String, Vec<FileId>)>,
    /// `export { orig as exported } from 'spec'`: `(exported, orig, files)`.
    named: Vec<(String, String, Vec<FileId>)>,
    /// `export { local as exported }`, `export default local`,
    /// `module.exports = { local }`: `(exported, local)`.
    local: Vec<(String, String)>,
}

/// One segment of a receiver path: an identifier, and whether the
/// segment is called (`Runner()` in `pkg.Runner().m()`).
#[derive(Debug, Clone, Copy, PartialEq)]
struct Seg<'r> {
    ident: &'r str,
    called: bool,
}

/// The path a module lookup reads for `f`: the path inside the tree
/// ([`FileFacts::tree_path`]), so that a directory the tree sits in can
/// neither complete a module path nor be missing from a root-level
/// file's, whatever the spelling of the root. Every path the index
/// compares is of this one form.
fn tree_of(f: &FileFacts) -> &Path {
    if f.tree_path.is_empty() {
        &f.path
    } else {
        Path::new(&f.tree_path)
    }
}

/// Whole-tree index, built once per run.
#[derive(Debug, Default)]
pub(crate) struct ModuleIndex<'a> {
    /// `(file, qualified name)` → callables, in graph order.
    by_file_qn: HashMap<(FileId, &'a str), Vec<CallableId>>,
    /// `(file, simple name)` → callables, in graph order.
    by_file_simple: HashMap<(FileId, &'a str), Vec<CallableId>>,
    /// `(file, owner)` for every owner a JS/TS member names (`Runner` of
    /// `Runner.start`): the classes a module declares.
    js_owners: HashSet<(FileId, &'a str)>,
    /// Callables strictly inside another callable of the same file — not
    /// something a module can export.
    nested: HashSet<CallableId>,
    qn_of: HashMap<CallableId, &'a str>,
    /// Go callables' signatures, for a constructor's result type.
    go_sig: HashMap<CallableId, &'a str>,
    paths: HashMap<FileId, &'a Path>,
    facts: HashMap<FileId, &'a FileFacts>,
    /// JS/TS: lexically normalized path → file.
    js_by_path: HashMap<PathBuf, FileId>,
    /// JS/TS: module key (path without extension; a directory for its
    /// `index` file) by its last segment.
    js_by_last: HashMap<String, Vec<(Vec<String>, FileId)>>,
    js_exports: HashMap<FileId, JsExports>,
    /// JS/TS: a workspace package's name (`package.json` / `deno.json`)
    /// → the directory its files share, where its manifest sits.
    js_pkg_roots: HashMap<String, PathBuf>,
    /// JS/TS: the package each file belongs to (its `package-name`).
    js_pkg_of: HashMap<FileId, &'a str>,
    /// JS/TS: the specifiers packages' `exports` maps give their files
    /// (`@std/assert/instance-of` → `assert/instance_of.ts`).
    js_exported: HashMap<&'a str, Vec<FileId>>,
    /// JS/TS: path-alias prefixes (tsconfig `paths`, import maps).
    js_alias_prefixes: Vec<String>,
    /// JS/TS: package names and exact aliases the tree declares.
    js_known_packages: HashSet<String>,
    /// JS/TS: names some file writes to the global scope or declares there.
    js_globals: HashSet<&'a str>,
    /// JS/TS: the packages a file of which copies names it does not write
    /// out to the global scope ([`cgg_core::JsFacts::global_names`]).
    js_open_globals: HashSet<Option<&'a str>>,
    /// Go: every `go.mod` module path the tree declares.
    go_modules: Vec<&'a str>,
    /// Python: file → (dotted module name, is a package `__init__.py`).
    py_module_of: HashMap<FileId, (&'a str, bool)>,
    /// Python: dotted module name → files, in walk order.
    py_by_module: HashMap<&'a str, Vec<FileId>>,
    /// Python: normalized path (`pkg/sampler_helpers.py`) → file. The
    /// fallback for implicit namespace packages (PEP 420: no
    /// `__init__.py` anywhere above), whose dotted module names never
    /// land in `py_by_module`. Keys are relative to [`Self::py_path_root`].
    py_by_path: HashMap<String, FileId>,
    /// The directory components every Python file's path shares — the
    /// importable root those paths spell, whatever the invocation's root
    /// argument looked like (`C:\tree\pkg\mod.py` beside
    /// `C:\tree\main.py` share `C:\tree`, so the file answers to
    /// `pkg.mod`).
    py_path_root: Vec<String>,
    /// Python: each file's `from M import x [as y]` with `M` made
    /// absolute: `(local, module, orig)`, `orig` `*` for a star import.
    py_from: HashMap<FileId, Vec<(String, String, String)>>,
    /// Python: qualified names of every class the tree declares, and
    /// whether it declares bases (other than `object`) — a method it lacks
    /// may then be inherited from outside the tree.
    py_classes: HashMap<&'a str, bool>,
    /// Go: package import path → files (from `go.mod`).
    go_by_path: HashMap<&'a str, Vec<FileId>>,
    /// Go: directory path by its last segment, for a tree without
    /// `go.mod`.
    go_by_last_dir: HashMap<String, Vec<(Vec<String>, FileId)>>,
    /// Go: file → package clause name (the qualified-name prefix).
    go_pkg: HashMap<FileId, &'a str>,
    /// Go: directory → its files, for the calling package.
    go_dir_files: HashMap<PathBuf, Vec<FileId>>,
    /// Go: each file's import bindings, `(name, import path, external)`.
    go_imports: HashMap<FileId, Vec<(String, String, bool)>>,
    /// The file each indexed callable is declared in.
    file_of: HashMap<CallableId, FileId>,
    /// JS/TS and Go callables' start bytes, for [`Self::definitions_at`],
    /// and whether each is a function.
    start_of: HashMap<CallableId, (u32, bool)>,
    /// The callables of [`SETTLED_BY_PLACE`]'s languages, by where they
    /// start.
    by_place: HashMap<(FileId, u32), Vec<CallableId>>,
    /// The TypeScript namespaces of the files that write any.
    ts_namespaces: HashMap<FileId, FileNamespaces<'a>>,
    /// JS/TS: the module-level object literals of the files that write any.
    js_objects: HashMap<FileId, Objects<'a>>,
    /// The functions they hold, and whether something may replace each.
    js_object_functions: HashMap<CallableId, bool>,
    /// The same functions and the shorthand methods nested in a module's
    /// export, by where they start.
    js_function_at: HashMap<(FileId, u32), CallableId>,
    /// JS/TS: the names a file binds at its own level to a member of
    /// something (`export const save = api.save`); `None` for one bound
    /// twice.
    js_reads: HashMap<(FileId, &'a str), Option<&'a cgg_core::JsRead>>,
    /// Lua: module name's last segment (a file stem, or the directory of
    /// an `init.lua`) → each file's path segments as a module path
    /// (`a/b.lua` and `a/b/init.lua` are both `a.b`).
    lua_by_last: HashMap<String, Vec<(Vec<String>, FileId)>>,
    /// A file's own module- or package-level binding whose type the file
    /// takes from a dependency (`export const redis = new Redis()` with
    /// `Redis` from `ioredis`; Go `var c = redis.NewClient()`; Python `hub
    /// = Hub()` with `from fancypy import Hub`): `(file, name)` → the
    /// dependency. A call through the name from another file is that
    /// dependency's (see [`FileModules::resolve`]).
    module_type_deps: HashMap<(FileId, String), String>,
    /// A file's own module- or package-level binding whose type is the
    /// tree's (`export const store = new Store()`, Python `store =
    /// Store()`, Go `var Default = NewStore()`): `(file, name)` → the type
    /// as the plugin wrote it, and whether the binding may be written
    /// again (a `let`, a Python module global). `None` when the file's
    /// records of the name disagree. A call through the name from another
    /// file is a member of that type (see [`FileModules::resolve`]).
    module_instances: HashMap<(FileId, String), Option<(String, bool)>>,
    /// `(owner type's last segment, member name)` of every indexed
    /// member: a member the instance lookup could not place is not then
    /// looked for in the bases of a type that may declare it itself.
    owner_members: HashSet<(&'a str, &'a str)>,
}

/// Languages whose settled calls ([`FileFacts::ns_calls`]) name their
/// definitions by file and start byte alone: one function's definitions
/// may be spread over files that spell its qualified name differently.
pub(crate) const SETTLED_BY_PLACE: &[&str] = &[
    "apex", "asyncapi", "fortran", "graphql", "groovy", "java", "julia", "lua", "nix",
    "ocaml", "openapi", "proto", "python", "ql", "r", "ruby", "scala", "smithy",
    "solidity", "starlark",
];

fn indexed(lang: &str) -> bool {
    matches!(lang, "javascript" | "typescript" | "python" | "go" | "lua")
}

impl<'a> ModuleIndex<'a> {
    pub(crate) fn build(
        graph: &'a Graph,
        facts: &'a [FileFacts],
        vocab: &WorkspaceVocab,
    ) -> Self {
        let mut ix = ModuleIndex {
            js_alias_prefixes: vocab.js_alias_prefixes.clone(),
            js_known_packages: vocab.npm_packages.clone(),
            ts_namespaces: facts
                .iter()
                .filter_map(|f| Some((f.file, FileNamespaces::of(f)?)))
                .collect(),
            js_objects: facts
                .iter()
                .filter(|f| !f.js_objects.is_empty())
                .map(|f| (f.file, Objects::of(f)))
                .collect(),
            ..ModuleIndex::default()
        };
        let object_functions: HashMap<(FileId, u32), bool> = facts
            .iter()
            .flat_map(|f| {
                crate::js_objects::functions(f).map(|(at, d)| ((f.file, at), d))
            })
            .collect();
        let option_methods: HashSet<(FileId, u32)> = facts
            .iter()
            .flat_map(|f| crate::js_objects::option_methods(f).map(|at| (f.file, at)))
            .collect();
        let aura_helpers: HashSet<FileId> = facts
            .iter()
            .filter(|f| crate::aura_helpers::is_helper(f))
            .map(|f| f.file)
            .collect();
        for (f, js) in facts.iter().filter_map(|f| Some((f, f.js.as_ref()?))) {
            for n in &js.global_names {
                if n == "*" {
                    ix.js_open_globals.insert(js_package_name(f));
                } else {
                    ix.js_globals.insert(n);
                }
            }
        }
        for f in facts {
            for r in f.js_reads.iter().filter(|r| r.scope.is_none()) {
                ix.js_reads
                    .entry((f.file, r.name.as_str()))
                    .and_modify(|v| *v = None)
                    .or_insert(Some(r));
            }
        }
        let mut per_file: HashMap<FileId, Vec<(u32, u32, CallableId)>> = HashMap::new();
        for c in graph.callables.values() {
            if SETTLED_BY_PLACE.contains(&c.language.as_str()) {
                ix.by_place
                    .entry((c.file, c.start_byte))
                    .or_default()
                    .push(c.id);
            }
            if !indexed(&c.language) {
                continue;
            }
            let qn = c.qualified_name.as_str();
            ix.by_file_qn.entry((c.file, qn)).or_default().push(c.id);
            ix.by_file_simple
                .entry((c.file, c.simple_name.as_str()))
                .or_default()
                .push(c.id);
            ix.qn_of.insert(c.id, qn);
            ix.file_of.insert(c.id, c.file);
            if let Some((owner, _)) = qn.rsplit_once(['.', ':']) {
                let owner = owner.rsplit(['.', ':']).next().unwrap_or(owner);
                ix.owner_members.insert((owner, c.simple_name.as_str()));
            }
            if c.language == "go" {
                ix.go_sig.insert(c.id, c.signature_hint.as_str());
            }
            let in_object = matches!(c.language.as_str(), "javascript" | "typescript")
                .then(|| object_functions.get(&(c.file, c.start_byte)))
                .flatten();
            if let Some(doubtful) = in_object {
                ix.js_object_functions.insert(c.id, *doubtful);
                ix.js_function_at.insert((c.file, c.start_byte), c.id);
            } else if matches!(c.language.as_str(), "javascript" | "typescript")
                && let Some((owner, _)) = qn.rsplit_once('.')
            {
                ix.js_owners.insert((c.file, owner));
            }
            if option_methods.contains(&(c.file, c.start_byte)) {
                ix.js_function_at.insert((c.file, c.start_byte), c.id);
            }
            if matches!(c.language.as_str(), "javascript" | "typescript" | "go")
                || aura_helpers.contains(&c.file)
            {
                ix.start_of.insert(
                    c.id,
                    (c.start_byte, c.kind == cgg_core::CallableKind::Function),
                );
            }
            // A synthetic callable (`--module-scope-calls`' `<module>`,
            // which spans the whole file) encloses nothing: as a parent it
            // would make every top-level definition "nested" and hide it
            // from every importer.
            if !c.synthetic {
                per_file.entry(c.file).or_default().push((
                    c.start_byte,
                    c.end_byte,
                    c.id,
                ));
            }
        }
        for spans in per_file.values_mut() {
            // Outermost first at equal starts. A span strictly inside the
            // innermost open one is nested; an identical span (an
            // overload, a re-declaration) is not.
            spans.sort_by(|a, b| a.0.cmp(&b.0).then(b.1.cmp(&a.1)));
            let mut open: Vec<(u32, u32)> = Vec::new();
            for &(s, e, id) in spans.iter() {
                while open.last().is_some_and(|&(_, end)| end <= s) {
                    open.pop();
                }
                if open
                    .last()
                    .is_some_and(|&(os, oe)| os <= s && e <= oe && (os, oe) != (s, e))
                {
                    ix.nested.insert(id);
                }
                open.push((s, e));
            }
        }
        // Python file paths, for the namespace-package fallback below:
        // their common directory prefix is the importable root the
        // written dotted paths spell.
        let mut py_paths: Vec<(FileId, Vec<String>)> = Vec::new();
        for f in facts {
            ix.paths.insert(f.file, tree_of(f));
            ix.facts.insert(f.file, f);
            match f.language.as_str() {
                "lua" => {
                    let mut segs =
                        normal_components(&normalize(&tree_of(f).with_extension("")));
                    if segs.last().is_some_and(|l| l == "init") {
                        segs.pop();
                    }
                    if let Some(last) = segs.last() {
                        ix.lua_by_last
                            .entry(last.clone())
                            .or_default()
                            .push((segs.clone(), f.file));
                    }
                }
                "javascript" | "typescript" => ix.add_js_file(f),
                "python" => {
                    py_paths.push((f.file, normal_components(&normalize(tree_of(f)))));
                    if let Some(m) = f.packages.first() {
                        let is_init =
                            tree_of(f).file_name().is_some_and(|n| n == "__init__.py");
                        ix.py_module_of.insert(f.file, (m.as_str(), is_init));
                        ix.py_by_module.entry(m.as_str()).or_default().push(f.file);
                    }
                    for c in &f.classes {
                        let based = c.base_types.iter().any(|b| b.trim() != "object");
                        ix.py_classes.insert(c.class_qn.as_str(), based);
                    }
                }
                "go" => {
                    for imp in &f.imports {
                        match imp.kind.as_str() {
                            "package-path" => ix
                                .go_by_path
                                .entry(imp.alias.as_str())
                                .or_default()
                                .push(f.file),
                            "package-root" => {
                                ix.go_pkg.insert(f.file, imp.path.as_str());
                            }
                            _ => {}
                        }
                    }
                    if let Some(dir) = tree_of(f).parent() {
                        let segs = normal_components(&normalize(dir));
                        if let Some(last) = segs.last() {
                            ix.go_by_last_dir
                                .entry(last.clone())
                                .or_default()
                                .push((segs.clone(), f.file));
                        }
                        ix.go_dir_files
                            .entry(normalize(dir))
                            .or_default()
                            .push(f.file);
                    }
                    for m in &f.packages {
                        if !ix.go_modules.contains(&m.as_str()) {
                            ix.go_modules.push(m.as_str());
                        }
                    }
                    let has_module = !f.packages.is_empty();
                    let mut binds = Vec::new();
                    for imp in f.imports.iter().filter(|i| i.kind == "import") {
                        let path = imp.path.trim();
                        if path.is_empty() {
                            continue;
                        }
                        let external = !vocab.go_workspace(path, has_module);
                        for name in go_import_names(path, imp.alias.trim()) {
                            binds.push((name, path.to_string(), external));
                        }
                    }
                    ix.go_imports.insert(f.file, binds);
                }
                _ => {}
            }
        }
        // A package's root: the deepest directory every file carrying its
        // name shares (each file lists the manifests above it).
        // Only the package a file belongs to counts — not every name it
        // may import through (a tsconfig `paths` key `"@calcom/lib"` in
        // another package would stretch the root over both).
        let mut roots: HashMap<String, Vec<Component<'a>>> = HashMap::new();
        for f in facts
            .iter()
            .filter(|f| matches!(f.language.as_str(), "javascript" | "typescript"))
        {
            let Some(dir) = tree_of(f).parent() else {
                continue;
            };
            let comps: Vec<Component<'a>> = dir.components().collect();
            for imp in f.imports.iter().filter(|i| i.kind == "package-export") {
                ix.js_exported
                    .entry(imp.alias.as_str())
                    .or_default()
                    .push(f.file);
            }
            for imp in f.imports.iter().filter(|i| i.kind == "package-name") {
                let name = imp.alias.as_str();
                ix.js_pkg_of.insert(f.file, name);
                roots
                    .entry(name.to_string())
                    .and_modify(|r| {
                        let n = r.iter().zip(&comps).take_while(|(a, b)| a == b).count();
                        r.truncate(n);
                    })
                    .or_insert_with(|| comps.clone());
            }
        }
        ix.js_pkg_roots = roots
            .into_iter()
            .map(|(name, comps)| (name, normalize(&comps.iter().collect::<PathBuf>())))
            .collect();
        // Export tables last: their specifiers resolve against every file.
        for f in facts
            .iter()
            .filter(|f| matches!(f.language.as_str(), "javascript" | "typescript"))
        {
            let ex = ix.js_export_table(f);
            if !(ex.star.is_empty()
                && ex.namespace.is_empty()
                && ex.named.is_empty()
                && ex.local.is_empty())
            {
                ix.js_exports.insert(f.file, ex);
            }
        }
        // Absolute `from` modules need every file's own module name.
        for f in facts.iter().filter(|f| f.language == "python") {
            let mut out = Vec::new();
            for imp in f.imports.iter().filter(|i| i.kind == "from-import") {
                let Some(module) = ix.py_abs(f.file, imp.path.trim()) else {
                    continue;
                };
                for item in imp.alias.split(',') {
                    let item = item.trim().trim_matches(|c| c == '(' || c == ')');
                    let (orig, local) = match item.split_once(" as ") {
                        Some((o, l)) => (o.trim(), l.trim()),
                        None => (item, item),
                    };
                    if !orig.is_empty() {
                        out.push((local.to_string(), module.clone(), orig.to_string()));
                    }
                }
            }
            if !out.is_empty() {
                ix.py_from.insert(f.file, out);
            }
        }
        // The importable root the Python paths spell: the directory
        // components they all share. `C:\tree\pkg\mod.py` beside
        // `C:\tree\main.py` roots at `C:\tree`, so `pkg/mod.py` answers
        // to `pkg.mod` whether the tree was invoked as `.` or by its
        // absolute path. One Python file roots at its own directory —
        // package paths then resolve through the module table alone.
        let mut root: Vec<String> = py_paths
            .first()
            .map(|(_, c)| {
                let stem = c.len().saturating_sub(1);
                c[..stem].to_vec()
            })
            .unwrap_or_default();
        for (_, comps) in &py_paths {
            let stem = comps.len().saturating_sub(1);
            let n = root
                .iter()
                .zip(comps[..stem].iter())
                .take_while(|(a, b)| a == b)
                .count();
            root.truncate(n);
            if root.is_empty() {
                break;
            }
        }
        ix.py_path_root = root;
        for (file, comps) in py_paths {
            let rel = &comps[ix.py_path_root.len()..];
            if !rel.is_empty() && rel.last().is_some_and(|l| l.ends_with(".py")) {
                ix.py_by_path.insert(rel.join("/"), file);
            }
        }
        for f in facts {
            if f.module_types.is_empty() || !indexed(&f.language) {
                continue;
            }
            let heads = crate::heads::FileHeads::build(f, vocab);
            // A name typed twice is a dependency's only when both say so.
            let mut deps: Vec<(&str, Option<String>)> = Vec::new();
            for m in &f.module_types {
                // A copy of another file's Go `var` (`decl_byte` past the
                // file) is that file's to judge.
                if m.decl_byte == u32::MAX {
                    continue;
                }
                let dep = heads
                    .binding(leading_ident(&m.type_name))
                    .filter(|(_, external, _)| *external)
                    .map(|(module, _, _)| module.to_string());
                match deps.iter_mut().find(|(n, _)| *n == m.var_name) {
                    Some((_, d)) if *d != dep => *d = None,
                    Some(_) => {}
                    None => deps.push((m.var_name.as_str(), dep)),
                }
            }
            for (name, dep) in deps {
                if let Some(dep) = dep {
                    ix.module_type_deps.insert((f.file, name.to_string()), dep);
                }
            }
            for m in &f.module_types {
                if m.decl_byte == u32::MAX
                    || ix
                        .module_type_deps
                        .contains_key(&(f.file, m.var_name.clone()))
                    || heads
                        .binding(leading_ident(&m.type_name))
                        .is_some_and(|(_, external, _)| external)
                {
                    continue;
                }
                let read = Some((m.type_name.clone(), m.mutable));
                ix.module_instances
                    .entry((f.file, m.var_name.clone()))
                    .and_modify(|e| {
                        if e.as_ref().is_some_and(|(t, _)| *t != m.type_name) {
                            *e = None;
                        } else if let Some((_, mutable)) = e {
                            *mutable |= m.mutable;
                        }
                    })
                    .or_insert(read);
            }
        }
        ix
    }

    /// The dependency every one of `files` takes its own binding `name`'s
    /// type from (see [`Self::module_type_deps`]); `None` unless all agree.
    fn module_type_dep(
        &self,
        files: impl IntoIterator<Item = FileId>,
        name: &str,
    ) -> Option<String> {
        let mut found: Option<&String> = None;
        let mut any = false;
        for f in files {
            any = true;
            let dep = self.module_type_deps.get(&(f, name.to_string()))?;
            if found.is_some_and(|d| d != dep) {
                return None;
            }
            found = Some(dep);
        }
        any.then(|| found.cloned()).flatten()
    }

    /// The type the tree's module-level binding `name` of `file` holds
    /// (see [`Self::module_instances`]), and whether it may be written
    /// again.
    fn module_instance(&self, file: FileId, name: &str) -> Option<(&str, bool)> {
        self.module_instances
            .get(&(file, name.to_string()))?
            .as_ref()
            .map(|(t, m)| (t.as_str(), *m))
    }

    /// A call on the tree's instance `name` that `files` (the copies of
    /// one module) bind at module level: the member `lookup` finds on the
    /// instance's type in each file, else one its bases declare. One set
    /// of callables over every copy binds; certain when the binding is
    /// never written again and one file holds it.
    fn instance_member(
        &self,
        files: &[FileId],
        name: &str,
        class_of: &dyn Fn(FileId, &str) -> Option<String>,
        lookup: &dyn Fn(FileId, &str) -> Vec<CallableId>,
        bases: &dyn Fn(&str, &str) -> Option<Vec<CallableId>>,
        method: &str,
    ) -> Option<Scoped> {
        let mut found: Vec<Vec<CallableId>> = Vec::new();
        let mut certain = files.len() == 1;
        for &t in files {
            let Some((written, mutable)) = self.module_instance(t, name) else {
                continue;
            };
            let Some(class) = class_of(t, written) else {
                continue;
            };
            let mut ids = lookup(t, &class);
            if ids.is_empty() {
                // Only a type that declares no member of the name reads
                // its bases: one the lookup could not place (a class a
                // CommonJS `require` binds) may declare it itself.
                let last = class.rsplit('.').next().unwrap_or(&class);
                if self.owner_members.contains(&(last, method)) {
                    return None;
                }
                ids = bases(last, method).unwrap_or_default();
                certain = false;
            }
            if ids.is_empty() {
                continue;
            }
            certain &= !mutable;
            ids.sort();
            ids.dedup();
            if !found.contains(&ids) {
                found.push(ids);
            }
        }
        match found.len() {
            1 => Some(Scoped::Instance {
                cids: found.pop().unwrap_or_default(),
                certain,
            }),
            _ => None,
        }
    }

    /// Go: the dependency a package-level `var name` of the calling
    /// package, declared in another of its files, is an instance of. A
    /// test file's variables are seen only from the package's test files.
    fn go_package_var_dep(&self, file: FileId, name: &str) -> Option<String> {
        let (path, pkg) = (self.paths.get(&file)?, self.go_pkg.get(&file)?);
        let dir = path.parent().map(normalize)?;
        let is_test = |f: &FileId| {
            self.paths
                .get(f)
                .and_then(|p| p.file_name())
                .and_then(|n| n.to_str())
                .is_some_and(|n| n.ends_with("_test.go"))
        };
        let caller_test = is_test(&file);
        let declaring: Vec<FileId> = self
            .go_dir_files
            .get(&dir)?
            .iter()
            .copied()
            .filter(|f| *f != file && self.go_pkg.get(f) == Some(pkg))
            .filter(|f| caller_test || !is_test(f))
            .filter(|f| self.module_type_deps.contains_key(&(*f, name.to_string())))
            .collect();
        self.module_type_dep(declaring, name)
    }

    fn add_js_file(&mut self, f: &'a FileFacts) {
        let p = normalize(tree_of(f));
        self.js_by_path.entry(p.clone()).or_insert(f.file);
        let mut segs = normal_components(&p);
        if let Some(last) = segs.pop() {
            let stem = strip_js_ext(&last).to_string();
            if stem == "index" && !segs.is_empty() {
                self.push_js_key(segs.clone(), f.file);
            }
            segs.push(stem);
            self.push_js_key(segs, f.file);
        }
    }

    /// The function the name `name` stands for at the level of `m`: its
    /// own, or one it imports.
    pub(crate) fn js_function_named(&self, m: FileId, name: &str) -> Vec<CallableId> {
        let own = self.js_module_level(m, name);
        if !own.is_empty() {
            return own;
        }
        self.js_follow_import(m, name, &[], true, "", 0, &mut HashSet::new())
    }

    /// Whether the bare call `r` of `from` may reach `target` though nothing
    /// the file declares or imports is behind it: the call's name is bound
    /// where it stands after all, or the function is global. Another file's
    /// class in a function is reached by a name the file imports alone.
    pub(crate) fn js_bare_reaches(
        &self,
        from: FileId,
        r: &cgg_core::RefRecord,
        target: &cgg_core::CallableNode,
    ) -> bool {
        let Some(f) = self.facts.get(&from) else {
            return true;
        };
        if from == target.file {
            return true;
        }
        let name = r.name.as_str();
        let of = self.facts.get(&target.file).and_then(|t| t.js.as_deref());
        let at = target.start_byte;
        if target.kind == cgg_core::CallableKind::Constructor
            && of.is_some_and(|js| {
                js.inner_classes.iter().any(|(s, e)| *s <= at && at < *e)
            })
            && !f.imports.iter().any(|i| import_binds(&i.alias, name))
        {
            return false;
        }
        let unbound = f.js.as_ref().is_some_and(|js| {
            js.unbound
                .binary_search_by(|n| n.as_str().cmp(name))
                .is_ok()
                || js.unbound_sites.binary_search(&r.site_byte).is_ok()
        });
        !unbound
            || self.js_globals.contains(name)
            || !self.facts.contains_key(&target.file)
            || of.is_some_and(|js| js.script)
            || self.js_open_globals.contains(&js_package_name(f))
    }

    fn js_export_table(&self, f: &FileFacts) -> JsExports {
        let mut ex = JsExports::default();
        for imp in &f.imports {
            match imp.kind.as_str() {
                "re-export" => {
                    let files: Vec<FileId> = self
                        .js_resolve(f.file, imp.path.trim())
                        .files
                        .into_iter()
                        .map(|(f, _)| f)
                        .collect();
                    for item in imp.alias.split(',') {
                        let item = item.trim();
                        if item == "*" {
                            ex.star.push(files.clone());
                        } else if let Some(ns) = item.strip_prefix("* as ") {
                            ex.namespace.push((ns.trim().to_string(), files.clone()));
                        } else if !item.is_empty() {
                            let (orig, exported) = split_as(item);
                            ex.named.push((
                                exported.to_string(),
                                orig.to_string(),
                                files.clone(),
                            ));
                        }
                    }
                }
                "local-export" => {
                    for item in imp.alias.split(',') {
                        let item = item.trim();
                        if !item.is_empty() {
                            let (local, exported) = split_as(item);
                            ex.local.push((exported.to_string(), local.to_string()));
                        }
                    }
                }
                _ => {}
            }
        }
        ex
    }

    fn push_js_key(&mut self, key: Vec<String>, file: FileId) {
        if let Some(last) = key.last() {
            self.js_by_last
                .entry(last.clone())
                .or_default()
                .push((key.clone(), file));
        }
    }

    // ---------------------------------------------------------------
    // JavaScript / TypeScript
    // ---------------------------------------------------------------

    /// The files a specifier written in `from` names. Relative: the one
    /// file Node/TypeScript resolution finds (extension and `index`
    /// probing, `.js` written for a `.ts` source); a workspace package by
    /// name: its own directory. Both exact. Otherwise (a path alias, a
    /// Deno root-relative `/x.ts`): every file whose module path ends with
    /// the longest suffix of the specifier any file has, ranked — the
    /// importer's own package first, then the files sharing the longest
    /// directory prefix with it. The caller looks the name up in all of
    /// them.
    fn js_resolve(&self, from: FileId, spec: &str) -> JsTargets {
        let exact = |f: Option<FileId>| JsTargets {
            files: f.into_iter().map(|f| (f, (0, 0))).collect(),
            exact: true,
        };
        let spec = spec.trim();
        if spec.contains(['!', '?']) {
            return JsTargets::default();
        }
        if spec == "."
            || spec == ".."
            || spec.starts_with("./")
            || spec.starts_with("../")
        {
            let Some(from_path) = self.paths.get(&from) else {
                return JsTargets::default();
            };
            let dir = from_path.parent().unwrap_or(Path::new(""));
            return exact(self.js_probe(&normalize(&dir.join(spec))));
        }
        // A specifier a package's `exports` map names (`@std/assert/
        // instance-of` → `instance_of.ts`).
        if let Some([f]) = self.js_exported.get(spec).map(Vec::as_slice) {
            return exact(Some(*f));
        }
        // A workspace package by name: its own directory, entry file
        // (`index`, Deno's `mod`, under `src/` too) or the sub-path. A
        // sub-path it does not hold (a build directory such as `dist/`)
        // is looked for below the package only, never in another package
        // whose files end the same way.
        let mut within: Option<&Path> = None;
        if let Some((name, root)) = self
            .js_pkg_roots
            .iter()
            .filter(|(n, _)| {
                spec == n.as_str()
                    || spec
                        .strip_prefix(n.as_str())
                        .is_some_and(|r| r.starts_with('/'))
            })
            .max_by_key(|(n, _)| n.len())
        {
            let rest = spec[name.len()..].trim_start_matches('/');
            let found = if rest.is_empty() {
                ["index", "mod", "src/index", "src/mod"]
                    .iter()
                    .find_map(|entry| self.js_probe(&root.join(entry)))
            } else {
                self.js_probe(&normalize(&root.join(rest)))
                    .or_else(|| self.js_probe(&normalize(&root.join("src").join(rest))))
            };
            if found.is_some() {
                return exact(found);
            }
            within = Some(root.as_path());
        }
        let trimmed = spec
            .trim_start_matches(['@', '~', '#', '$'])
            .trim_start_matches('/');
        let mut segs: Vec<String> = trimmed
            .split('/')
            .filter(|s| !s.is_empty() && *s != "." && *s != "..")
            .map(str::to_string)
            .collect();
        if let Some(last) = segs.last_mut() {
            *last = strip_js_ext(last).to_string();
        }
        let own_root = self
            .js_pkg_of
            .get(&from)
            .and_then(|n| self.js_pkg_roots.get(*n));
        let here: Vec<Component<'_>> = self
            .paths
            .get(&from)
            .map(|p| p.components().collect())
            .unwrap_or_default();
        // Only a path alias (`@/x`, `~/x`, `#x`, `$lib/x`, a tsconfig
        // `paths` prefix, a Deno root-relative `/x`) stands for a directory
        // its first segment does not name. A bare specifier (`next/
        // navigation`) matches only as a whole and only inside the
        // importer's own package (`baseUrl`, `NODE_PATH`): that a
        // `navigation.ts` exists somewhere says nothing.
        let aliased = self.js_prefix_alias(spec);
        // `__mocks__/some-package.ts` stands in for the package only while
        // Jest runs: what ships imports the package itself.
        let mocks = |p: &Path| p.components().any(|c| c.as_os_str() == "__mocks__");
        let unmocked = !aliased
            && self
                .paths
                .get(&from)
                .is_some_and(|p| cgg_core::classify_test_file(p, "typescript").is_none());
        let tries = if aliased {
            segs.len()
        } else {
            segs.len().min(1)
        };
        for k in 0..tries {
            let suffix = &segs[k..];
            let Some(cands) = suffix.last().and_then(|l| self.js_by_last.get(l)) else {
                continue;
            };
            let mut hits: Vec<(FileId, (u8, usize))> = Vec::new();
            for (key, file) in cands {
                // A module never imports itself (`import dayjs from
                // "dayjs"` inside the workspace's own `dayjs` package).
                if !key.ends_with(suffix)
                    || *file == from
                    || hits.iter().any(|(f, _)| f == file)
                {
                    continue;
                }
                let Some(p) = self.paths.get(file) else {
                    continue;
                };
                if within.is_some_and(|r| !normalize(p).starts_with(r)) {
                    continue;
                }
                if unmocked && mocks(p) {
                    continue;
                }
                let own = own_root.is_some_and(|r| normalize(p).starts_with(r));
                // `baseUrl` / `NODE_PATH` resolve within the importer's own
                // project: `react` is not another package's `react/` dir.
                if !aliased && own_root.is_some() && !own {
                    continue;
                }
                let shared = p
                    .components()
                    .zip(&here)
                    .take_while(|(a, b)| a == *b)
                    .count();
                hits.push((*file, (u8::from(own), shared)));
            }
            if !hits.is_empty() {
                // Best first; equal ranks keep walk order.
                hits.sort_by_key(|h| std::cmp::Reverse(h.1));
                return JsTargets {
                    files: hits,
                    exact: false,
                };
            }
        }
        JsTargets::default()
    }

    /// Whether `from`'s tsconfig maps every bare specifier into the tree
    /// (a catch-all `"*"` `paths` key): its bare specifiers name files.
    fn js_catch_all(&self, from: FileId) -> bool {
        self.facts
            .get(&from)
            .is_some_and(|f| f.packages.iter().any(|p| p == "*"))
    }

    /// Whether `spec` is a path alias whose head stands for a directory
    /// (`@/x`, `~/x`, `#x`, `$lib/x`, a tsconfig `paths` prefix, a Deno
    /// root-relative `/x`).
    fn js_prefix_alias(&self, spec: &str) -> bool {
        // A package or exact alias the tree names (`@acme/net` in a
        // `package.json` of the tree): its head is no directory either.
        self.js_known_packages.contains(spec)
            || self
                .js_known_packages
                .contains(crate::heads::npm_package_of(spec))
            || spec.starts_with(['/', '~', '#', '$'])
            || spec.starts_with("@/")
            || self
                .js_alias_prefixes
                .iter()
                .any(|p| spec.starts_with(p.as_str()))
    }

    /// The label for a call through `b` that its module does not provide:
    /// refused — unless the module was only a guess at what a bare
    /// specifier names (a same-named file of the importer's package, as
    /// `baseUrl` would find it, such as a test stub of the package), and
    /// then the package is the likelier reading.
    fn js_miss(&self, from: FileId, b: &JsBinding) -> Scoped {
        let bare = !b.spec.starts_with('.')
            && !self.js_prefix_alias(&b.spec)
            && !self.js_catch_all(from);
        if bare && !b.targets.exact {
            Scoped::External(b.spec.clone())
        } else {
            Scoped::Refused(b.spec.clone())
        }
    }

    /// Look a name up in every target and choose: the one provider, the
    /// best-ranked of several, or none (`Ambiguous`) when the best rank
    /// is shared by providers that disagree.
    fn js_pick(
        &self,
        targets: &JsTargets,
        mut lookup: impl FnMut(FileId) -> (Vec<CallableId>, bool),
    ) -> Pick {
        let mut provs: Vec<((u8, usize), Vec<CallableId>, bool)> = Vec::new();
        for (t, rank) in &targets.files {
            let (ids, certain) = lookup(*t);
            if !ids.is_empty() && !provs.iter().any(|(_, p, _)| *p == ids) {
                provs.push((*rank, ids, certain));
            }
        }
        let Some(best) = provs.iter().map(|(r, _, _)| *r).max() else {
            return Pick::Miss;
        };
        let mut top: Vec<_> = provs.into_iter().filter(|(r, _, _)| *r == best).collect();
        if top.len() == 1 {
            let (_, ids, certain) = top.pop().unwrap_or_default();
            Pick::One(ids, certain)
        } else {
            Pick::Ambiguous
        }
    }

    /// Whether `m` defines anything named `name` at all — nested in a
    /// function, a member of a returned object, `this.name = …` in a
    /// constructor. A call through the module may reach it by a value cgg
    /// does not type, so a miss is not proof of absence.
    fn js_defines_somewhere(&self, m: FileId, name: &str) -> bool {
        self.by_file_simple
            .get(&(m, name))
            .is_some_and(|v| !v.is_empty())
    }

    /// Whether `m` exports a class (one with members) as `export` —
    /// directly, or through `export default X` / `export { X as e }`.
    fn js_declares_class(&self, m: FileId, export: &str) -> bool {
        self.js_owners.contains(&(m, export))
            || self.js_exports.get(&m).is_some_and(|ex| {
                ex.local.iter().any(|(e, l)| {
                    e == export && self.js_owners.contains(&(m, l.as_str()))
                })
            })
    }

    /// The dependency `m` exports `export` from: `import x from "dep";
    /// export default x` (or `export { x }`), `export { x } from "dep"`,
    /// `export * from "dep"`, where `dep` is a package the tree does not
    /// contain. Asked only once the lookup missed.
    fn js_export_from_dependency(&self, m: FileId, export: &str) -> Option<String> {
        let f = self.facts.get(&m)?;
        let ex = self.js_exports.get(&m)?;
        let unfound = |spec: &str| -> bool {
            let rel = spec.starts_with('.') || spec.starts_with('/');
            !rel && self.js_resolve(m, spec).files.is_empty()
        };
        for (_, local) in ex.local.iter().filter(|(e, _)| e == export) {
            for imp in &f.imports {
                let binds = match imp.kind.as_str() {
                    "from-import" => imp
                        .alias
                        .split(',')
                        .any(|item| split_as(item.trim()).1 == local),
                    "import" => imp.alias.trim() == local,
                    _ => false,
                };
                let spec = imp.path.trim();
                if binds && unfound(spec) {
                    return Some(spec.to_string());
                }
            }
        }
        for imp in f.imports.iter().filter(|i| i.kind == "re-export") {
            let spec = imp.path.trim();
            // `export { x } from "dep"`, or `export * from "dep"` for a
            // name the module itself does not provide.
            let names = imp.alias.split(',').any(|item| {
                let item = item.trim();
                if item == "*" {
                    export != "default"
                } else {
                    !item.starts_with("* as ") && split_as(item).1 == export
                }
            });
            if names && unfound(spec) {
                return Some(spec.to_string());
            }
        }
        None
    }

    /// Whether `m`'s default export is a value cgg could not name
    /// (`export default createX()`, `module.exports = makeThing()`).
    /// So is a default export naming a variable (`const router =
    /// express.Router(); module.exports = router`), or an import whose
    /// value is one of those.
    fn js_unknown_default(&self, m: FileId) -> bool {
        self.js_unknown_default_at(m, 0)
    }

    fn js_unknown_default_at(&self, m: FileId, depth: u8) -> bool {
        if depth > MAX_DEPTH {
            return false;
        }
        let Some(ex) = self.js_exports.get(&m) else {
            return false;
        };
        ex.local
            .iter()
            .filter(|(e, _)| e == "default")
            .any(|(_, l)| self.js_unknown_value(m, l, depth))
            // `module.exports = require('./m')`: `./m`'s value.
            || ex
                .named
                .iter()
                .filter(|(e, o, _)| e == "default" && o == "default")
                .any(|(_, _, files)| {
                    files
                        .iter()
                        .any(|t| self.js_unknown_default_at(*t, depth + 1))
                })
    }

    /// Whether the module-level name `l` of `m` is a value cgg cannot
    /// read: not a function or class `m` declares, and not an import of
    /// one.
    fn js_unknown_value(&self, m: FileId, l: &str, depth: u8) -> bool {
        if l == UNKNOWN_EXPORT {
            return true;
        }
        if !self.js_module_level(m, l).is_empty() || self.js_owners.contains(&(m, l)) {
            return false;
        }
        let Some(f) = self.facts.get(&m) else {
            return true;
        };
        for imp in &f.imports {
            let orig = match imp.kind.as_str() {
                "from-import" => imp.alias.split(',').find_map(|item| {
                    let (o, local) = split_as(item.trim());
                    (local == l).then_some(Some(o))
                }),
                "import" if imp.alias.trim() == l => Some(None),
                _ => None,
            };
            let Some(orig) = orig else { continue };
            let targets = self.js_resolve(m, imp.path.trim()).files;
            return match orig {
                // A namespace / `require()` / default binding: that
                // module's value.
                None | Some("default") => targets
                    .iter()
                    .any(|(t, _)| self.js_unknown_default_at(*t, depth + 1)),
                Some(o) => targets.iter().any(|(t, _)| {
                    self.js_module_level(*t, o).is_empty()
                        && !self.js_owners.contains(&(*t, o))
                }),
            };
        }
        // A local variable.
        true
    }

    /// The callables named `qn` ([`NsCall::qn`]) that start at one of `defs`.
    pub(crate) fn definitions_at(
        &self,
        qn: &str,
        defs: &[(FileId, u32)],
    ) -> Vec<CallableId> {
        let mut out: Vec<CallableId> = Vec::new();
        for (file, start) in defs {
            for id in self.by_place.get(&(*file, *start)).into_iter().flatten() {
                if !out.contains(id) {
                    out.push(*id);
                }
            }
            let named = |n| self.by_file_qn.get(&(*file, n)).into_iter().flatten();
            for id in qn.split('\n').flat_map(named) {
                if self.start_of.get(id).is_some_and(|(s, _)| s == start)
                    && !out.contains(id)
                {
                    out.push(*id);
                }
            }
        }
        out
    }

    fn js_probe(&self, base: &Path) -> Option<FileId> {
        let raw = base.to_string_lossy();
        let has_ext = base
            .extension()
            .and_then(|e| e.to_str())
            .is_some_and(|e| JS_EXTS.contains(&e));
        if has_ext && let Some(f) = self.js_by_path.get(base) {
            return Some(*f);
        }
        for ext in JS_EXTS {
            if let Some(f) = self.js_by_path.get(&PathBuf::from(format!("{raw}.{ext}"))) {
                return Some(*f);
            }
        }
        // `./svc.js` written in a TypeScript source names `svc.ts`.
        if let Some(stem) = ["js", "jsx", "mjs", "cjs"]
            .iter()
            .find_map(|e| raw.strip_suffix(&format!(".{e}")))
        {
            for ext in ["ts", "tsx", "mts", "cts"] {
                if let Some(f) =
                    self.js_by_path.get(&PathBuf::from(format!("{stem}.{ext}")))
                {
                    return Some(*f);
                }
            }
        }
        for ext in JS_EXTS {
            if let Some(f) = self.js_by_path.get(&base.join(format!("index.{ext}"))) {
                return Some(*f);
            }
        }
        None
    }

    /// Top-level callables of `m` named `name`.
    fn js_module_level(&self, m: FileId, name: &str) -> Vec<CallableId> {
        self.by_file_qn
            .get(&(m, name))
            .map(|v| {
                v.iter()
                    .copied()
                    .filter(|c| !self.nested.contains(c))
                    .collect()
            })
            .unwrap_or_default()
    }

    /// Whether the callable `id`, named `qn` in `m`, is a member of a
    /// TypeScript namespace the namespace does not export.
    fn ts_hidden(&self, m: FileId, qn: &str, id: CallableId) -> bool {
        self.ts_namespaces.get(&m).is_some_and(|ns| {
            ns.hides(qn, self.start_of.get(&id).is_some_and(|(_, f)| *f))
        })
    }

    /// Whether `id` is a function, constructor or static method a
    /// TypeScript namespace holds.
    pub(crate) fn ts_namespace_member(&self, id: CallableId) -> bool {
        self.start_of.get(&id).is_some_and(|(at, _)| {
            self.file_of
                .get(&id)
                .and_then(|m| self.facts.get(m))
                .is_some_and(|f| f.ns_members.contains(at))
        })
    }

    /// Whether `m` declares the TypeScript namespace `path`: its members
    /// are known, so a miss there is one.
    fn ts_namespace(&self, m: FileId, path: &str) -> bool {
        self.ts_namespaces
            .get(&m)
            .is_some_and(|ns| ns.declares(path))
    }

    /// What `m` exports as `path.name` (`path` empty: the export `name`
    /// itself; `["Runner"]`: member `name` of the export `Runner`;
    /// `["default"]`: of the default export).
    fn js_lookup(
        &self,
        m: FileId,
        path: &[String],
        name: &str,
        depth: u8,
        seen: &mut HashSet<(FileId, String)>,
    ) -> Vec<CallableId> {
        if depth > MAX_DEPTH {
            return Vec::new();
        }
        let key = if path.is_empty() {
            name.to_string()
        } else {
            format!("{}.{name}", path.join("."))
        };
        if !seen.insert((m, key.clone())) {
            return Vec::new();
        }
        let ids = self.js_object_member(m, path, name, depth, seen);
        if !ids.is_empty() {
            return ids;
        }
        let ids = self.js_read_member(m, path, name, depth, seen);
        if !ids.is_empty() {
            return ids;
        }
        let ex = self.js_exports.get(&m);
        if path.is_empty() {
            let ids = self.js_module_level(m, name);
            if !ids.is_empty() {
                return ids;
            }
        } else {
            let ids: Vec<CallableId> = self
                .by_file_qn
                .get(&(m, key.as_str()))
                .map(|v| {
                    v.iter()
                        .copied()
                        .filter(|c| !self.nested.contains(c))
                        .filter(|c| !self.ts_hidden(m, &key, *c))
                        .collect()
                })
                .unwrap_or_default();
            if !ids.is_empty() {
                return ids;
            }
        }
        let Some(ex) = ex else {
            // No export table: an imported binding re-exported implicitly
            // is not a thing; only a local `export { x }` re-exports.
            return Vec::new();
        };
        // The name the export path starts with: the export itself, or the
        // object it is a member of.
        let (head, rest): (&str, &[String]) = match path.split_first() {
            Some((h, r)) => (h.as_str(), r),
            None => (name, &[]),
        };
        let with_head = |h: &str| -> Vec<String> {
            let mut p = vec![h.to_string()];
            p.extend(rest.iter().cloned());
            p
        };
        // `export { local as head }` / `export default local`.
        for (exported, local) in ex.local.iter().filter(|(e, _)| e == head) {
            let ids = if local != head {
                if path.is_empty() {
                    self.js_lookup(m, &[], local, depth + 1, seen)
                } else {
                    self.js_lookup(m, &with_head(local), name, depth + 1, seen)
                }
            } else {
                Vec::new()
            };
            if !ids.is_empty() {
                return ids;
            }
            // The local name is itself imported into `m`.
            let ids =
                self.js_follow_import(m, local, rest, path.is_empty(), name, depth, seen);
            if !ids.is_empty() {
                return ids;
            }
            let _ = exported;
        }
        // `export { orig as head } from 'spec'`.
        for (_, orig, files) in ex.named.iter().filter(|(e, _, _)| e == head) {
            for &t in files {
                let ids = if path.is_empty() {
                    self.js_lookup(t, &[], orig, depth + 1, seen)
                } else {
                    self.js_lookup(t, &with_head(orig), name, depth + 1, seen)
                };
                if !ids.is_empty() {
                    return ids;
                }
            }
        }
        // `export * as head from 'spec'`; called itself (`{ doExport:
        // require('./exporter') }` then `m.doExport()`), it is that
        // module's default.
        for (_, files) in ex.namespace.iter().filter(|(ns, _)| ns == head) {
            for &t in files {
                let ids = if path.is_empty() {
                    self.js_lookup(t, &[], "default", depth + 1, seen)
                } else {
                    self.js_lookup(t, rest, name, depth + 1, seen)
                };
                if !ids.is_empty() {
                    return ids;
                }
            }
        }
        // `export * from 'spec'`: a name two star sources both provide is
        // ambiguous, and a module does not export it at all.
        if head != "default" {
            let mut found: Vec<Vec<CallableId>> = Vec::new();
            for files in &ex.star {
                for &t in files {
                    let ids = self.js_lookup(t, path, name, depth + 1, seen);
                    if !ids.is_empty() && !found.contains(&ids) {
                        found.push(ids);
                    }
                }
            }
            if found.len() == 1 {
                return found.pop().unwrap_or_default();
            }
        }
        // `const { load } = require('./a')`, `./a` ending in
        // `module.exports = api`.
        if path.is_empty() && name != "default" {
            let api = ex.local.iter().find(|(e, l)| {
                e == "default" && self.js_objects.get(&m).is_some_and(|o| o.has(l))
            });
            if let Some((_, api)) = api {
                return self.js_lookup(
                    m,
                    std::slice::from_ref(api),
                    name,
                    depth + 1,
                    seen,
                );
            }
        }
        Vec::new()
    }

    /// The function `path.name` leads to through the object literals `m`
    /// binds at module level, `default` being the one it exports.
    fn js_object_member(
        &self,
        m: FileId,
        path: &[String],
        name: &str,
        depth: u8,
        seen: &mut HashSet<(FileId, String)>,
    ) -> Vec<CallableId> {
        let Some(objects) = self.js_objects.get(&m) else {
            return Vec::new();
        };
        let mut keys: Vec<&str> = path.iter().map(String::as_str).collect();
        keys.push(name);
        // `require('./a').load`, or `load` of an `import a from './a'`.
        let exports = match keys.as_slice() {
            ["default", rest @ ..] => rest,
            all => all,
        };
        let found = objects
            .follow(keys[0], &keys[1..])
            .or_else(|| objects.follow("", exports));
        match found {
            Some(Found::Function(start)) => {
                let id = self.js_function_at.get(&(m, start)).copied();
                id.into_iter().collect()
            }
            Some(Found::Path(written)) => self.js_written(m, &written, depth, seen),
            Some(Found::Spread(written)) => {
                for path in &written {
                    let ids = self.js_written(m, path, depth, seen);
                    if !ids.is_empty() {
                        return ids;
                    }
                    if !self.js_import_lacks(m, path) {
                        break;
                    }
                }
                Vec::new()
            }
            None => Vec::new(),
        }
    }

    /// The function the path `written` names at the level of `m`: its own,
    /// or an import's.
    fn js_written(
        &self,
        m: FileId,
        written: &[&str],
        depth: u8,
        seen: &mut HashSet<(FileId, String)>,
    ) -> Vec<CallableId> {
        let Some((last, path)) = written.split_last() else {
            return Vec::new();
        };
        let path: Vec<String> = path.iter().map(|s| s.to_string()).collect();
        let ids = self.js_lookup(m, &path, last, depth + 1, seen);
        if !ids.is_empty() {
            return ids;
        }
        let (head, rest) = match path.split_first() {
            Some((h, r)) => (h.as_str(), r),
            None => (*last, [].as_slice()),
        };
        self.js_follow_import(m, head, rest, path.is_empty(), last, depth, seen)
    }

    /// Whether `path`, which names nothing callable, is `ns.name` with
    /// `import * as ns` of a module of the tree that has no export `name`.
    fn js_import_lacks(&self, m: FileId, path: &[&str]) -> bool {
        let [ns, name] = path else {
            return false;
        };
        let Some((files, None)) = self.js_import_of(m, ns) else {
            return false;
        };
        let [t] = files.as_slice() else {
            return false;
        };
        // What an `export *` of a dependency brings is unknown.
        !self.js_unknown_default(*t)
            && !self.js_defines_somewhere(*t, name)
            && self.js_exports.get(t).is_none_or(|ex| {
                ex.star.is_empty()
                    && !ex.local.iter().any(|(e, _)| e == name)
                    && !ex.named.iter().any(|(e, _, _)| e == name)
            })
    }

    /// The function a path through the object literals of `m` leads to.
    pub(crate) fn js_own_path(
        &self,
        m: FileId,
        receiver: &str,
        name: &str,
    ) -> Option<Vec<CallableId>> {
        let path: Vec<String> = receiver.split('.').map(str::to_string).collect();
        self.js_objects.get(&m).filter(|o| o.has(&path[0]))?;
        let ids = self.js_object_member(m, &path, name, 0, &mut HashSet::new());
        (!ids.is_empty() && !self.js_replaceable(&ids)).then_some(ids)
    }

    /// The object literal at `(file, path)`.
    pub(crate) fn js_object(&self, (m, path): &(FileId, String)) -> Option<&'a JsObject> {
        self.js_objects.get(m)?.get(path)
    }

    /// The object literal the key `key` of the one at `at` holds, by name,
    /// through an import or in place; `None` when something may replace it.
    pub(crate) fn js_object_under(
        &self,
        at: &(FileId, String),
        key: &str,
    ) -> Option<(FileId, String)> {
        let member = self.js_object(at)?.members.iter().find(|m| m.name == key)?;
        match &member.value {
            _ if member.doubtful => None,
            JsMemberValue::Object => Some((at.0, format!("{}.{key}", at.1))),
            JsMemberValue::Name(n) if !n.contains('.') => {
                self.js_named_object(at.0, n, 0)
            }
            _ => None,
        }
    }

    /// The object literal the name `local` stands for at the level of `m`.
    pub(crate) fn js_named_object(
        &self,
        m: FileId,
        local: &str,
        depth: u8,
    ) -> Option<(FileId, String)> {
        if self.js_objects.get(&m).is_some_and(|o| o.has(local)) {
            return Some((m, local.to_string()));
        }
        let (files, export) = self.js_import_of(m, local)?;
        let [t] = files.as_slice() else {
            return None;
        };
        self.js_exported_object(*t, export.as_deref().unwrap_or("default"), depth + 1)
    }

    /// The object literal `m` exports as `name`.
    pub(crate) fn js_exported_object(
        &self,
        m: FileId,
        name: &str,
        depth: u8,
    ) -> Option<(FileId, String)> {
        if depth > MAX_DEPTH {
            return None;
        }
        let objects = self.js_objects.get(&m);
        if objects.is_some_and(|o| o.has(name)) {
            return Some((m, name.to_string()));
        }
        if name == "default" && objects.is_some_and(|o| o.has("")) {
            return Some((m, String::new()));
        }
        self.js_export_hops(m, name)
            .into_iter()
            .find_map(|hop| match hop {
                JsExportHop::Local(l) => self.js_named_object(m, &l, depth + 1),
                JsExportHop::From(orig, files) => match files.as_slice() {
                    [t] => self.js_exported_object(*t, &orig, depth + 1),
                    _ => None,
                },
            })
    }

    /// The best files an import of `m` binding `local` names, and what it
    /// imports of them (`None`: the module itself).
    pub(crate) fn js_import_of(
        &self,
        m: FileId,
        local: &str,
    ) -> Option<(Vec<FileId>, Option<String>)> {
        self.facts.get(&m)?.imports.iter().find_map(|imp| {
            let orig = match imp.kind.as_str() {
                "from-import" => imp.alias.split(',').find_map(|item| {
                    let (orig, l) = split_as(item.trim());
                    (l == local).then(|| Some(orig.to_string()))
                }),
                "import" if imp.alias.trim() == local => Some(None),
                _ => None,
            }?;
            let files = self.js_resolve(m, imp.path.trim()).files;
            let best = files.iter().map(|(_, rank)| *rank).max()?;
            let files = files.into_iter().filter(|(_, r)| *r == best);
            Some((files.map(|(f, _)| f).collect(), orig))
        })
    }

    /// The function the key `name` of the object literal at `at` holds.
    pub(crate) fn js_function_under(
        &self,
        at: &(FileId, String),
        name: &str,
    ) -> Vec<CallableId> {
        let path: Vec<String> = at.1.split('.').map(str::to_string).collect();
        self.js_object_member(at.0, &path, name, 0, &mut HashSet::new())
    }

    /// The JS/TS files below `dir`, a path written in `from`, with their
    /// paths below it without the extension.
    pub(crate) fn js_files_below(
        &self,
        from: FileId,
        dir: &str,
    ) -> Vec<(String, FileId)> {
        let Some(base) = self.paths.get(&from).and_then(|p| p.parent()) else {
            return Vec::new();
        };
        let base = normalize(&base.join(dir));
        let mut found: Vec<(String, FileId)> = self
            .js_by_path
            .iter()
            .filter_map(|(p, f)| {
                let below = p.strip_prefix(&base).ok()?;
                (below.extension()? == "js")
                    .then(|| (normal_components(&below.with_extension("")).join("/"), *f))
            })
            .collect();
        found.sort();
        found
    }

    /// The function `path.name` leads to where its head is a name `m`
    /// binds to a member of something (`export const save = api.save`,
    /// `export const { users } = nest`).
    fn js_read_member(
        &self,
        m: FileId,
        path: &[String],
        name: &str,
        depth: u8,
        seen: &mut HashSet<(FileId, String)>,
    ) -> Vec<CallableId> {
        let head = path.first().map_or(name, String::as_str);
        let Some(read) = self.js_reads.get(&(m, head)).copied().flatten() else {
            return Vec::new();
        };
        let mut written = read.path.clone();
        if let Some((_, rest)) = path.split_first() {
            written.extend(rest.iter().cloned());
            written.push(name.to_string());
        }
        let Some(last) = written.pop() else {
            return Vec::new();
        };
        let Some((head, rest)) = written.split_first() else {
            return Vec::new();
        };
        if let Some((spec, _)) = loaded_module(head) {
            return match self.js_resolve(m, spec).files.as_slice() {
                [(t, _)] => self.js_lookup(*t, rest, &last, depth + 1, seen),
                _ => Vec::new(),
            };
        }
        let ids = self.js_lookup(m, &written, &last, depth + 1, seen);
        if !ids.is_empty() {
            return ids;
        }
        self.js_follow_import(m, head, rest, false, &last, depth, seen)
    }

    /// Whether `id` is a function a module-level object literal holds.
    pub(crate) fn js_object_function(&self, id: CallableId) -> bool {
        self.js_object_functions.contains_key(&id)
    }

    /// Whether a key of an object literal holds one of `ids` and something
    /// may replace it.
    fn js_replaceable(&self, ids: &[CallableId]) -> bool {
        ids.iter()
            .any(|id| self.js_object_functions.get(id) == Some(&true))
    }

    /// What `api.load` is in `m`, `api` one of its imports.
    pub(crate) fn js_import_member(&self, m: FileId, path: &str) -> Vec<CallableId> {
        let mut segs: Vec<String> = path.split('.').map(str::to_string).collect();
        let name = segs.pop().unwrap_or_default();
        let Some((head, rest)) = segs.split_first() else {
            return Vec::new();
        };
        self.js_follow_import(m, head, rest, false, &name, 0, &mut HashSet::new())
    }

    /// `import { x as local } from 'spec'` (or a default / namespace
    /// import) in `m`, followed to what `spec` exports.
    #[allow(clippy::too_many_arguments)]
    fn js_follow_import(
        &self,
        m: FileId,
        local: &str,
        rest: &[String],
        is_value: bool,
        name: &str,
        depth: u8,
        seen: &mut HashSet<(FileId, String)>,
    ) -> Vec<CallableId> {
        let Some(f) = self.facts.get(&m) else {
            return Vec::new();
        };
        for imp in &f.imports {
            let bound = match imp.kind.as_str() {
                "from-import" => imp.alias.split(',').find_map(|item| {
                    let (orig, l) = split_as(item.trim());
                    (l == local).then(|| Some(orig.to_string()))
                }),
                "import" if imp.alias.trim() == local => Some(None),
                _ => None,
            };
            let Some(orig) = bound else { continue };
            for (t, _) in self.js_resolve(m, imp.path.trim()).files {
                let ids = match (&orig, is_value) {
                    // `import { a as local }; export { local }`.
                    (Some(o), true) => self.js_lookup(t, &[], o, depth + 1, seen),
                    (Some(o), false) => {
                        let mut p = vec![o.clone()];
                        p.extend(rest.iter().cloned());
                        self.js_lookup(t, &p, name, depth + 1, seen)
                    }
                    // `import * as local; export { local }`.
                    (None, true) => Vec::new(),
                    // A namespace or `require()` binding: the module, or
                    // (CommonJS) the value it exports as `module.exports`.
                    (None, false) => {
                        let ids = self.js_lookup(t, rest, name, depth + 1, seen);
                        if ids.is_empty() {
                            self.js_lookup(
                                t,
                                &with_head("default", rest),
                                name,
                                depth + 1,
                                seen,
                            )
                        } else {
                            ids
                        }
                    }
                };
                if !ids.is_empty() {
                    return ids;
                }
            }
        }
        Vec::new()
    }

    /// Members of `m` named `name` that all belong to one owner — the
    /// methods of a default-exported instance or object.
    fn js_members_of_one_owner(&self, m: FileId, name: &str) -> Vec<CallableId> {
        let Some(ids) = self.by_file_simple.get(&(m, name)) else {
            return Vec::new();
        };
        let ids: Vec<CallableId> = ids
            .iter()
            .copied()
            .filter(|c| !self.nested.contains(c))
            .collect();
        let owners: HashSet<&str> = ids
            .iter()
            .filter_map(|c| self.qn_of.get(c))
            .map(|qn| qn.rsplit_once('.').map_or("", |(o, _)| o))
            .collect();
        if owners.len() == 1 { ids } else { Vec::new() }
    }

    // ---------------------------------------------------------------
    // Python
    // ---------------------------------------------------------------

    /// `from <spec> import …` written in `file`, made absolute.
    pub(crate) fn py_abs(&self, file: FileId, spec: &str) -> Option<String> {
        let spec = spec.trim();
        if !spec.starts_with('.') {
            return (!spec.is_empty()).then(|| spec.to_string());
        }
        let level = spec.chars().take_while(|c| *c == '.').count();
        let rest = &spec[level..];
        let (module, is_init) = self.py_module_of.get(&file)?;
        let mut segs: Vec<&str> = module.split('.').collect();
        if !is_init {
            segs.pop();
        }
        for _ in 1..level {
            segs.pop()?;
        }
        segs.extend(rest.split('.').filter(|s| !s.is_empty()));
        (!segs.is_empty()).then(|| segs.join("."))
    }

    /// `pkg.name` where `pkg`'s `__init__.py` itself binds `name` (`from
    /// .mailer import email_service`): the attribute, not the submodule of
    /// the same name.
    fn py_package_binds(&self, abs: &[String]) -> bool {
        let Some((name, pkg)) = abs.split_last() else {
            return false;
        };
        let pkg = pkg.join(".");
        self.py_by_module.get(pkg.as_str()).is_some_and(|files| {
            files.iter().any(|f| {
                self.py_module_of.get(f).is_some_and(|(_, init)| *init)
                    && self
                        .py_from
                        .get(f)
                        .is_some_and(|v| v.iter().any(|(l, _, _)| l == name))
            })
        })
    }

    /// The qualified-name prefix of a Python module file.
    fn py_prefix(&self, file: FileId) -> Option<String> {
        let (m, is_init) = self.py_module_of.get(&file)?;
        Some(if *is_init {
            format!("{m}.__init__")
        } else {
            (*m).to_string()
        })
    }

    /// The module names a Python file answers to: its importable module
    /// name (`packages`), and the module its root-relative path spells
    /// (`pkg/samplers.py` → `pkg.samplers`). The two readings of
    /// where a file sits — the second the only one an implicit namespace
    /// package (no `__init__.py`) has, and the one a written constructor
    /// path like `pkg.samplers.Sampler` names.
    pub(crate) fn py_file_modules(&self, f: FileId) -> Vec<String> {
        let mut out: Vec<String> = self
            .facts
            .get(&f)
            .map(|facts| facts.packages.clone())
            .unwrap_or_default();
        if let Some(p) = self.paths.get(&f) {
            let mut comps = normal_components(&normalize(p));
            // Below the importable root (see `build`): `C:\tree\pkg\mod.py`
            // names `pkg.mod`, not the machine it ran on.
            if comps.len() >= self.py_path_root.len()
                && comps[..self.py_path_root.len()] == self.py_path_root[..]
            {
                comps.drain(..self.py_path_root.len());
            }
            let Some(last) = comps.last() else {
                return out;
            };
            if last == "__init__.py" {
                if comps.len() > 1 {
                    out.push(comps[..comps.len() - 1].join("."));
                }
            } else if let Some(stem) = last.strip_suffix(".py") {
                let mut segs: Vec<&str> = comps[..comps.len() - 1]
                    .iter()
                    .map(String::as_str)
                    .collect();
                segs.push(stem);
                out.push(segs.join("."));
            }
        }
        out
    }

    /// The longest prefix of `segs` that is a module the tree has, with
    /// what remains of the path. Several files under one name (two
    /// script directories each with a `utils.py`) narrow to the caller's
    /// own directory, as `sys.path[0]` would.
    fn py_split(&self, caller: FileId, segs: &[String]) -> Option<(Vec<FileId>, usize)> {
        for k in (1..=segs.len()).rev() {
            let name = segs[..k].join(".");
            if let Some(files) = self.py_by_module.get(name.as_str()) {
                if files.len() > 1 {
                    let dir = self.paths.get(&caller).and_then(|p| p.parent());
                    let near: Vec<FileId> = files
                        .iter()
                        .copied()
                        .filter(|f| self.paths.get(f).and_then(|p| p.parent()) == dir)
                        .collect();
                    if !near.is_empty() {
                        return Some((near, k));
                    }
                }
                return Some((files.clone(), k));
            }
            // A path the module table does not know may still name a
            // file: implicit namespace packages (PEP 420) carry no
            // `__init__.py`, so `pkg.sampler_helpers` exists as
            // `pkg/sampler_helpers.py` while `py_by_module` only holds
            // the bare stem. A file at the *written* path is the module
            // the call goes through.
            let path = segs[..k].join("/");
            if let Some(f) = self.py_by_path.get(&format!("{path}.py")) {
                return Some((vec![*f], k));
            }
        }
        None
    }

    /// `rest.name` inside module file `t`, through the module's own
    /// `from x import y` re-exports.
    fn py_lookup(
        &self,
        t: FileId,
        rest: &[String],
        name: &str,
        depth: u8,
        seen: &mut HashSet<(FileId, String)>,
    ) -> Vec<CallableId> {
        if depth > MAX_DEPTH {
            return Vec::new();
        }
        let Some(prefix) = self.py_prefix(t) else {
            return Vec::new();
        };
        let mut qn = prefix;
        for r in rest {
            qn.push('.');
            qn.push_str(r);
        }
        qn.push('.');
        qn.push_str(name);
        if !seen.insert((t, qn.clone())) {
            return Vec::new();
        }
        if let Some(ids) = self.by_file_qn.get(&(t, qn.as_str()))
            && !ids.is_empty()
        {
            return ids.clone();
        }
        let head = rest.first().map_or(name, String::as_str);
        let Some(froms) = self.py_from.get(&t) else {
            return Vec::new();
        };
        // `from .core import head` in this module.
        for (_, module, orig) in froms.iter().filter(|(l, _, o)| l == head && o != "*") {
            let mut target: Vec<String> = module.split('.').map(str::to_string).collect();
            // `pkg.helper` → `helper` in `pkg.core`; `pkg.Runner.m` →
            // `m` under `Runner` in `pkg.jobs`.
            let found = if rest.is_empty() {
                self.py_path_lookup(t, &target, orig, depth + 1, seen)
            } else {
                target.push(orig.clone());
                target.extend(rest.iter().skip(1).cloned());
                self.py_path_lookup(t, &target, name, depth + 1, seen)
            };
            if let Some(ids) = found {
                return ids;
            }
        }
        // `from .core import *`: a name only one star source provides.
        let mut found: Vec<Vec<CallableId>> = Vec::new();
        for (_, module, _) in froms.iter().filter(|(_, _, o)| o == "*") {
            let mut target: Vec<String> = module.split('.').map(str::to_string).collect();
            target.extend(rest.iter().cloned());
            if let Some(ids) = self.py_path_lookup(t, &target, name, depth + 1, seen)
                && !found.contains(&ids)
            {
                found.push(ids);
            }
        }
        if found.len() == 1 {
            return found.pop().unwrap_or_default();
        }
        Vec::new()
    }

    /// `path.name`, with `path` absolute and possibly naming a module,
    /// then members inside it.
    fn py_path_lookup(
        &self,
        caller: FileId,
        path: &[String],
        name: &str,
        depth: u8,
        seen: &mut HashSet<(FileId, String)>,
    ) -> Option<Vec<CallableId>> {
        let (files, k) = self.py_split(caller, path)?;
        let mut found: Vec<Vec<CallableId>> = Vec::new();
        for t in files {
            let ids = self.py_lookup(t, &path[k..], name, depth, seen);
            if !ids.is_empty() && !found.contains(&ids) {
                found.push(ids);
            }
        }
        (found.len() == 1).then(|| found.pop().unwrap_or_default())
    }

    // ---------------------------------------------------------------
    // Go
    // ---------------------------------------------------------------

    /// The files of the package an import path names: by the package's
    /// own import path where a `go.mod` gave one, otherwise by the
    /// longest directory suffix of the path any directory has (a
    /// GOPATH-era or vendored tree). An external test package
    /// (`package x_test`) is never what an import reaches.
    fn go_files(&self, path: &str) -> Vec<FileId> {
        let not_test =
            |f: &FileId| !self.go_pkg.get(f).is_some_and(|p| p.ends_with("_test"));
        if let Some(files) = self.go_by_path.get(path) {
            return files.iter().copied().filter(not_test).collect();
        }
        let segs: Vec<String> = path
            .split('/')
            .filter(|s| !s.is_empty())
            .map(str::to_string)
            .collect();
        for k in 0..segs.len() {
            let suffix = &segs[k..];
            let Some(cands) = suffix.last().and_then(|l| self.go_by_last_dir.get(l))
            else {
                continue;
            };
            let mut dirs: Vec<&Vec<String>> = Vec::new();
            let mut files: Vec<FileId> = Vec::new();
            for (dir, f) in cands {
                if dir.ends_with(suffix) {
                    if !dirs.contains(&dir) {
                        dirs.push(dir);
                    }
                    files.push(*f);
                }
            }
            match dirs.len() {
                0 => continue,
                1 => return files.into_iter().filter(not_test).collect(),
                _ => return Vec::new(),
            }
        }
        Vec::new()
    }

    /// Go: whether a walked directory is `vendor/<import path>`, the
    /// place `go mod vendor` puts a dependency's package.
    fn go_vendored(&self, path: &str) -> bool {
        let mut want = vec!["vendor".to_string()];
        want.extend(
            path.split('/')
                .filter(|s| !s.is_empty())
                .map(str::to_string),
        );
        want.last()
            .and_then(|l| self.go_by_last_dir.get(l))
            .is_some_and(|cands| cands.iter().any(|(dir, _)| dir.ends_with(&want)))
    }

    /// The files a Lua `require` names: those whose module path (path
    /// segments, `init.lua` standing for its directory) ends with the
    /// module's dotted segments. Several copies (vendored, per-platform)
    /// are all returned; the caller narrows them.
    fn lua_files(&self, module: &str) -> Vec<FileId> {
        let segs: Vec<&str> =
            module.split(['.', '/']).filter(|s| !s.is_empty()).collect();
        let Some(cands) = segs.last().and_then(|l| self.lua_by_last.get(*l)) else {
            return Vec::new();
        };
        let mut out: Vec<FileId> = cands
            .iter()
            .filter(|(path, _)| {
                path.len() >= segs.len()
                    && path[path.len() - segs.len()..]
                        .iter()
                        .zip(&segs)
                        .all(|(a, b)| a == b)
            })
            .map(|(_, f)| *f)
            .collect();
        out.sort();
        out.dedup();
        out
    }

    /// The functions a Lua module file provides under `name`: members of
    /// one table (`M.name`, `M:name`) — the table the module returns —
    /// never a function nested deeper (`M.sub.name`) or a local one.
    fn lua_members(&self, file: FileId, name: &str) -> Vec<CallableId> {
        let mut out: Vec<CallableId> = self
            .by_file_simple
            .get(&(file, name))
            .into_iter()
            .flatten()
            .copied()
            .filter(|id| {
                self.qn_of.get(id).is_some_and(|qn| {
                    qn.strip_suffix(name)
                        .and_then(|p| p.strip_suffix(['.', ':']))
                        .is_some_and(|owner| {
                            !owner.is_empty() && !owner.contains(['.', ':'])
                        })
                })
            })
            .collect();
        // A field of the table the file returns that names one of its
        // file-level functions (`return { check = check_phase }`).
        if let Some(f) = self.facts.get(&file) {
            for (_, local) in f.module_returns.iter().filter(|(k, _)| k == name) {
                out.extend(
                    self.by_file_simple
                        .get(&(file, local.as_str()))
                        .into_iter()
                        .flatten()
                        .copied()
                        .filter(|id| self.qn_of.get(id).is_some_and(|qn| qn == local)),
                );
            }
        }
        out.sort();
        out.dedup();
        out
    }

    /// The calling Go file's own package: callables named `name` at
    /// package level in the files of its directory that share its package
    /// clause.
    fn go_same_package(&self, file: FileId, name: &str) -> Vec<CallableId> {
        let (Some(path), Some(pkg)) = (self.paths.get(&file), self.go_pkg.get(&file))
        else {
            return Vec::new();
        };
        let Some(dir) = path.parent().map(normalize) else {
            return Vec::new();
        };
        let files: Vec<FileId> = self
            .go_dir_files
            .get(&dir)
            .map(|v| {
                v.iter()
                    .copied()
                    .filter(|f| self.go_pkg.get(f) == Some(pkg))
                    .collect()
            })
            .unwrap_or_default();
        self.go_lookup(&files, name)
    }

    /// Callables of package `files` whose qualified name is the package
    /// name joined with `tail`.
    fn go_lookup(&self, files: &[FileId], tail: &str) -> Vec<CallableId> {
        let mut out = Vec::new();
        for f in files {
            let Some(pkg) = self.go_pkg.get(f) else {
                continue;
            };
            let qn = format!("{pkg}.{tail}");
            if let Some(ids) = self.by_file_qn.get(&(*f, qn.as_str())) {
                for id in ids {
                    if !out.contains(id) {
                        out.push(*id);
                    }
                }
            }
        }
        out
    }
}

/// The calling file's module bindings, judged against the workspace.
#[derive(Debug, Default)]
pub(crate) struct FileModules {
    js: HashMap<String, JsBinding>,
    /// Python: local name → absolute dotted path it binds.
    py: HashMap<String, String>,
    /// Go: local name → package import path.
    go: HashMap<String, String>,
    /// Go: whether the file sits under a `go.mod` (module mode).
    go_has_module: bool,
    /// Go: byte spans where a parameter or local shadows an import name.
    go_shadow: HashMap<String, Vec<(u32, u32)>>,
    /// Simple names the file defines: a bare call to one may be the
    /// local definition shadowing an import.
    own_defs: HashSet<String>,
    /// Lua: local name → the module a `require` bound to it.
    lua: HashMap<String, String>,
    /// The files the calling file's include-style imports reach: the C
    /// family's `#include` closure, and the files a Bash `source`, Ruby
    /// `require`, R `source()`, PowerShell dot-source, Solidity `import`
    /// or CMake `include` names (WS19). A name the
    /// closure declares is read from these files, never from a same-named
    /// definition elsewhere in the tree.
    /// Keyed as the closure walk left it (file → remaining depth).
    pub(crate) includes: HashMap<cgg_core::FileId, u8>,
    /// Of `includes`, the files an include reached only through a path
    /// suffix several files share (`require 'helper'` with two
    /// `helper.rb`): the include could name any of them, so a binding
    /// into one is a guess, never `high`. The C family picks the nearest
    /// include root and lands here unless that pick was the only match
    /// or a sole best ancestor root.
    pub(crate) uncertain_includes: HashSet<cgg_core::FileId>,
    /// Bash: a function name, a file of `includes` that defines it after
    /// sourcing the files listed, and those files.
    pub(crate) sourced_overrides: Vec<(String, cgg_core::FileId, Vec<cgg_core::FileId>)>,
    /// C family: the declarations the calling file or its `#include`
    /// closure holds that were merged into bodies elsewhere
    /// (`FileFacts::unified_decls`), by qualified name, in file order.
    pub(crate) declared: HashMap<String, Vec<DeclaredBodies>>,
}

/// A C-family declaration merged into the body or bodies of its exact
/// signature elsewhere ([`cgg_core::UnifiedDecl`]), with those bodies
/// as callables: which of several same-named bodies a call through the
/// declaration means.
#[derive(Debug, Clone)]
pub(crate) struct DeclaredBodies {
    /// The file holding the declaration.
    pub(crate) file: cgg_core::FileId,
    pub(crate) bodies: Vec<cgg_core::CallableId>,
    /// See [`cgg_core::UnifiedDecl::macro_alternative`].
    pub(crate) macro_alternative: bool,
}

#[derive(Debug, Clone, PartialEq)]
enum JsKind {
    /// `import * as m`, `const m = require(…)`, `import m = require(…)`.
    Namespace,
    /// `import m from …`.
    Default,
    /// `import { orig as m } from …`.
    Named(String),
}

#[derive(Debug, Clone, PartialEq)]
struct JsBinding {
    spec: String,
    kind: JsKind,
    /// The files `spec` names, resolved once per calling file.
    targets: JsTargets,
}

impl FileModules {
    /// Python: a dotted name written in the file (`mm.sub`) with its head
    /// read through the file's import bindings (`import p.m as mm` makes
    /// it `p.m.sub`). `None` when no workspace import binds the head.
    pub(crate) fn py_expand(&self, dotted: &str) -> Option<String> {
        let (head, rest) = dotted.split_once('.').unwrap_or((dotted, ""));
        let abs = self.py.get(head)?;
        Some(if rest.is_empty() {
            abs.clone()
        } else {
            format!("{abs}.{rest}")
        })
    }

    pub(crate) fn build(
        ix: &ModuleIndex<'_>,
        facts: &FileFacts,
        vocab: &WorkspaceVocab,
    ) -> Self {
        let mut fm = FileModules {
            own_defs: facts
                .definitions
                .iter()
                .map(|d| d.simple_name.clone())
                .collect(),
            ..FileModules::default()
        };
        match facts.language.as_str() {
            "lua" => {
                // A name bound by two different requires is left alone.
                let mut conflicted: HashSet<&str> = HashSet::new();
                for imp in facts.imports.iter().filter(|i| i.kind == "require") {
                    let (name, path) = (imp.alias.trim(), imp.path.trim());
                    if name.is_empty() || path.is_empty() || conflicted.contains(name) {
                        continue;
                    }
                    match fm.lua.get(name) {
                        Some(p) if p != path => {
                            fm.lua.remove(name);
                            conflicted.insert(name);
                        }
                        _ => {
                            fm.lua.insert(name.to_string(), path.to_string());
                        }
                    }
                }
            }
            "javascript" | "typescript" => {
                // What a function loads (`const { save } = require('./a')`)
                // hides the file's own function there.
                for imp in facts.imports.iter().filter(|i| i.scope.is_some()) {
                    for item in imp.alias.split(',') {
                        fm.own_defs.remove(split_as(item).1);
                    }
                }
                // A name two imports bind is left to the old reading.
                let mut conflicted: HashSet<String> = HashSet::new();
                let mut bind = |name: &str, b: JsBinding| {
                    let name = name.trim();
                    if name.is_empty() || conflicted.contains(name) {
                        return;
                    }
                    match fm.js.get(name) {
                        Some(prev) if *prev != b => {
                            fm.js.remove(name);
                            conflicted.insert(name.to_string());
                        }
                        Some(_) => {}
                        None => {
                            fm.js.insert(name.to_string(), b);
                        }
                    }
                };
                for imp in &facts.imports {
                    let spec = imp.path.trim();
                    if spec.is_empty() || !vocab.js_workspace(spec) {
                        continue;
                    }
                    match imp.kind.as_str() {
                        "import" if !imp.alias.trim().is_empty() => bind(
                            &imp.alias,
                            JsBinding {
                                spec: spec.to_string(),
                                kind: JsKind::Namespace,
                                targets: ix.js_resolve(facts.file, spec),
                            },
                        ),
                        "from-import" => {
                            let targets = ix.js_resolve(facts.file, spec);
                            for item in imp.alias.split(',') {
                                let (orig, local) = split_as(item.trim());
                                if orig.is_empty() {
                                    continue;
                                }
                                let kind = if orig == "default" {
                                    JsKind::Default
                                } else {
                                    JsKind::Named(orig.to_string())
                                };
                                bind(
                                    local,
                                    JsBinding {
                                        spec: spec.to_string(),
                                        kind,
                                        targets: targets.clone(),
                                    },
                                );
                            }
                        }
                        _ => {}
                    }
                }
            }
            "python" => {
                for imp in &facts.imports {
                    match imp.kind.as_str() {
                        "import" => {
                            let whole = if imp.alias.trim().is_empty() {
                                imp.path.clone()
                            } else {
                                format!("{} as {}", imp.path.trim(), imp.alias.trim())
                            };
                            for item in whole.split(',') {
                                let item = item.trim();
                                let (module, local) = match item.split_once(" as ") {
                                    Some((m, a)) => (m.trim(), a.trim()),
                                    None => {
                                        let head = item.split('.').next().unwrap_or(item);
                                        (head, head)
                                    }
                                };
                                if module.is_empty() || !vocab.py_workspace(module) {
                                    continue;
                                }
                                fm.py.insert(local.to_string(), module.to_string());
                            }
                        }
                        "from-import" => {
                            let raw = imp.path.trim();
                            if raw.is_empty() || !vocab.py_workspace(raw) {
                                continue;
                            }
                            let Some(module) = ix.py_abs(facts.file, raw) else {
                                continue;
                            };
                            for item in imp.alias.split(',') {
                                let item =
                                    item.trim().trim_matches(|c| c == '(' || c == ')');
                                let (orig, local) = split_as(item);
                                if orig.is_empty() || orig == "*" {
                                    continue;
                                }
                                fm.py.insert(
                                    local.to_string(),
                                    format!("{module}.{orig}"),
                                );
                            }
                        }
                        _ => {}
                    }
                }
            }
            "go" => {
                let has_module = !facts.packages.is_empty();
                fm.go_has_module = has_module;
                // `<local>` opens a shadow of the name, the next untyped
                // entry for it closes it (see the plugin).
                let mut by_name: HashMap<&str, Vec<(u32, &str)>> = HashMap::new();
                for lt in &facts.local_types {
                    by_name
                        .entry(lt.var_name.as_str())
                        .or_default()
                        .push((lt.scope_byte, lt.type_name.as_str()));
                }
                for (name, mut entries) in by_name {
                    entries.sort_by_key(|(b, _)| *b);
                    let mut open: Option<u32> = None;
                    for (b, ty) in entries {
                        if ty.starts_with('<') {
                            open.get_or_insert(b);
                        } else if ty.is_empty()
                            && let Some(start) = open.take()
                        {
                            fm.go_shadow
                                .entry(name.to_string())
                                .or_default()
                                .push((start, b));
                        }
                    }
                }
                for imp in facts.imports.iter().filter(|i| i.kind == "import") {
                    let path = imp.path.trim();
                    if path.is_empty() || !vocab.go_workspace(path, has_module) {
                        continue;
                    }
                    for name in go_import_names(path, imp.alias.trim()) {
                        fm.go.insert(name, path.to_string());
                    }
                }
            }
            _ => {}
        }
        fm
    }

    /// Module-scoped resolution of one call. `None`: the call is not
    /// written through a workspace module binding this pass can judge, and
    /// the resolver's other steps apply. A refusal is returned only when
    /// the lookup is decisive — the receiver is the module itself
    /// (`mod.f()`, `import { f }; f()`), or a path ending in a class the
    /// module provides whose method set is known. A path through a
    /// module-level value, a function's result of unknown type, or a
    /// chain returns `None`. `bases(owner, name)` is the resolver's
    /// inheritance walk.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn resolve(
        &self,
        ix: &ModuleIndex<'_>,
        lang: &str,
        file: FileId,
        r: &RefRecord,
        caller_sig: Option<&str>,
        ctor_names: &[&str],
        bases: &dyn Fn(&str, &str) -> Option<Vec<CallableId>>,
    ) -> Option<Scoped> {
        let rh = r.receiver_hint.trim();
        if rh == cgg_core::VALUE_REF_HINT || rh == cgg_core::STRING_REF_HINT {
            return None;
        }
        // A parameter of the calling function named like an import shadows
        // it (`def f(helpers): helpers.x()`): not this pass's to judge.
        let head = if rh.is_empty() {
            r.name.as_str()
        } else {
            leading_ident(rh.strip_prefix("new ").unwrap_or(rh))
        };
        if lang != "go" && caller_sig.is_some_and(|sig| param_names(sig).contains(&head))
        {
            return None;
        }
        match lang {
            "javascript" | "typescript" => {
                self.resolve_js(ix, file, r, rh, ctor_names, bases)
            }
            "python" => self.resolve_py(ix, file, r, rh, bases),
            "go" => self.resolve_go(ix, file, r, rh, bases),
            "lua" => self.resolve_lua(ix, file, r, rh),
            _ => None,
        }
    }

    /// A Lua call through a name a `require` bound (`util.f()`,
    /// `util:f()`): the member of the table the required module file
    /// defines; a module no file of the tree is, a dependency. A deeper
    /// path (`util.sub.f()`) is a dependency's when the module is, and
    /// otherwise left to the other readings.
    /// Lua: whether a `require` binds `name` in the file.
    pub(crate) fn binds_lua(&self, name: &str) -> bool {
        self.lua.contains_key(name)
    }

    fn resolve_lua(
        &self,
        ix: &ModuleIndex<'_>,
        file: FileId,
        r: &RefRecord,
        rh: &str,
    ) -> Option<Scoped> {
        if rh.is_empty() {
            // `local config = require("config")` then `config()`: the
            // value the module returns, a function of its own or a table
            // whose `__call` it declares. A module file of the tree holds
            // that function; a global `config` of another file is never
            // it. A dependency's module is the dependency's.
            if r.dot_call || self.own_defs.contains(r.name.as_str()) {
                return None;
            }
            let module = self.lua.get(r.name.as_str())?;
            let files = ix.lua_files(module);
            if files.is_empty() {
                return Some(Scoped::External(module.clone()));
            }
            // The module returns one of its file-level functions by name
            // (`return schema_topological_sort`): that function, whatever
            // the local the caller binds it to is called.
            let mut returned: Vec<CallableId> = files
                .iter()
                .flat_map(|f| {
                    ix.facts
                        .get(f)
                        .into_iter()
                        .flat_map(|ff| ff.module_returns.iter())
                        .filter(|(k, _)| k.is_empty())
                        .flat_map(move |(_, local)| {
                            ix.by_file_simple
                                .get(&(*f, local.as_str()))
                                .into_iter()
                                .flatten()
                                .copied()
                                .filter(move |id| {
                                    ix.qn_of.get(id).is_some_and(|qn| qn == local)
                                })
                        })
                })
                .collect();
            returned.sort();
            returned.dedup();
            if !returned.is_empty() {
                let certain = returned.len() == 1 && files.len() == 1;
                return Some(Scoped::Bound {
                    cids: returned,
                    certain,
                });
            }
            // Otherwise a table whose `__call` delegates to a function of
            // the file, found by the name the caller gives the module: a
            // guess.
            let mut ids: Vec<CallableId> = files
                .iter()
                .flat_map(|f| {
                    ix.by_file_simple
                        .get(&(*f, r.name.as_str()))
                        .into_iter()
                        .flatten()
                        .copied()
                })
                .collect();
            ids.sort();
            ids.dedup();
            return Some(match ids.len() {
                0 => Scoped::Refused(module.clone()),
                _ => Scoped::Bound {
                    cids: ids,
                    certain: false,
                },
            });
        }
        let head = leading_ident(rh);
        let module = self.lua.get(head)?;
        let files = ix.lua_files(module);
        if files.is_empty() {
            return Some(Scoped::External(module.clone()));
        }
        if rh != head {
            return None;
        }
        // Copies of one module: those nearest the caller (longest shared
        // directory prefix) provide the call.
        let caller_dir = ix
            .paths
            .get(&file)
            .and_then(|p| p.parent())
            .map(|p| normal_components(&normalize(p)))
            .unwrap_or_default();
        let shared = |f: &FileId| {
            let dir = ix
                .paths
                .get(f)
                .and_then(|p| p.parent())
                .map(|p| normal_components(&normalize(p)))
                .unwrap_or_default();
            dir.iter()
                .zip(&caller_dir)
                .take_while(|(a, b)| a == b)
                .count()
        };
        let mut provs: Vec<(usize, Vec<CallableId>)> = files
            .iter()
            .map(|f| (shared(f), ix.lua_members(*f, &r.name)))
            .filter(|(_, ids)| !ids.is_empty())
            .collect();
        let Some(best) = provs.iter().map(|(n, _)| *n).max() else {
            return Some(Scoped::Refused(module.clone()));
        };
        provs.retain(|(n, _)| *n == best);
        match provs.as_slice() {
            [(_, ids)] => Some(Scoped::Bound {
                cids: ids.clone(),
                certain: true,
            }),
            _ => Some(Scoped::Ambiguous),
        }
    }

    fn resolve_js(
        &self,
        ix: &ModuleIndex<'_>,
        file: FileId,
        r: &RefRecord,
        rh: &str,
        ctor_names: &[&str],
        bases: &dyn Fn(&str, &str) -> Option<Vec<CallableId>>,
    ) -> Option<Scoped> {
        let mut seen = HashSet::new();
        if rh.is_empty() {
            // A bare call to an imported name. The file's own definition
            // of the name, if any, is what intra-file already weighed.
            if r.dot_call || self.own_defs.contains(r.name.as_str()) {
                return None;
            }
            let b = self.js.get(r.name.as_str())?;
            if b.targets.files.is_empty() {
                return Some(js_unfound(&b.spec));
            }
            let export = match &b.kind {
                JsKind::Named(orig) => orig.clone(),
                JsKind::Default | JsKind::Namespace => "default".to_string(),
            };
            let pick = ix.js_pick(&b.targets, |t| {
                let mut ids = ix.js_lookup(t, &[], &export, 0, &mut seen);
                if ids.is_empty() {
                    // `new Runner()`: the class's constructor.
                    for ctor in ctor_names {
                        ids = ix.js_lookup(
                            t,
                            std::slice::from_ref(&export),
                            ctor,
                            0,
                            &mut seen,
                        );
                        if !ids.is_empty() {
                            break;
                        }
                    }
                }
                let certain = !ix.js_replaceable(&ids);
                (ids, certain)
            });
            return match pick {
                Pick::One(cids, certain) => Some(Scoped::Bound { cids, certain }),
                Pick::Ambiguous => None,
                Pick::Miss => {
                    let targets = || b.targets.files.iter().map(|(t, _)| *t);
                    if targets().any(|t| ix.js_declares_class(t, &export)) {
                        Some(Scoped::NoCtor)
                    } else if targets().any(|t| {
                        // An unreadable `module.exports` value: its
                        // properties are unknown too.
                        ix.js_unknown_default(t) || ix.js_defines_somewhere(t, &export)
                    }) {
                        None
                    } else if let Some(dep) =
                        targets().find_map(|t| ix.js_export_from_dependency(t, &export))
                    {
                        // `@scope/dayjs` re-exporting the `dayjs` package.
                        Some(Scoped::External(dep))
                    } else {
                        Some(ix.js_miss(file, b))
                    }
                }
            };
        }
        // `new Foo().m()` arrives as the type `Foo`, flagged as one.
        let constructed = rh.starts_with("new ") || r.typed_receiver;
        let expr = rh.strip_prefix("new ").unwrap_or(rh).trim();
        // `require('./m').api.save()`: as through a name bound to it.
        let loaded = loaded_module(expr).map(|(spec, rest)| {
            let binding = JsBinding {
                spec: spec.to_string(),
                kind: JsKind::Namespace,
                targets: ix.js_resolve(file, spec),
            };
            (binding, format!("m{rest}"))
        });
        let (b, expr) = match &loaded {
            Some((b, expr)) => (b, expr.as_str()),
            None => (self.js.get(leading_ident(expr))?, expr),
        };
        // A receiver that is not a plain path (an index, a literal) goes
        // through a value: not this pass's to judge.
        let (segs, _) = parse_receiver(expr)?;
        // `useThing().get()`, `svc.make().run()`, a builder chain: a call
        // on what a call returned, whose type is unknown. Only the class
        // a `new` constructs may carry the call.
        let last = segs.len() - 1;
        if segs
            .iter()
            .enumerate()
            .any(|(i, s)| s.called && !(constructed && i == last))
        {
            return None;
        }
        let rest: Vec<String> = segs[1..].iter().map(|s| s.ident.to_string()).collect();
        // `import { api } from './a'` (or `a.api` through a namespace
        // import), the module's own `api` an object literal: the function
        // its key holds, whatever type the binding is annotated with.
        let instance = match (&b.kind, rest.as_slice()) {
            (JsKind::Named(orig), []) => Some(orig.as_str()),
            (JsKind::Namespace, [name]) => Some(name.as_str()),
            _ => None,
        };
        if !constructed && let Some(name) = instance {
            let path = [name.to_string()];
            let held = ix.js_pick(&b.targets, |t| {
                let ids = match ix.js_objects.get(&t).is_some_and(|o| o.has(name)) {
                    true => ix.js_object_member(t, &path, &r.name, 0, &mut seen),
                    false => Vec::new(),
                };
                let certain = !ix.js_replaceable(&ids);
                (ids, certain)
            });
            if let Pick::One(cids, certain) = held {
                return Some(Scoped::Bound { cids, certain });
            }
        }
        // `import { redis } from "./db"`, where the module's own `redis`
        // is an instance of a dependency's class (`export const redis =
        // new Redis()`, `Redis` from `ioredis`): the call is the
        // dependency's, never a same-named function of the tree.
        if rest.is_empty()
            && !constructed
            && let JsKind::Named(orig) = &b.kind
            && let Some(dep) =
                ix.module_type_dep(b.targets.files.iter().map(|(t, _)| *t), orig)
        {
            return Some(Scoped::External(dep));
        }
        // `import { store } from "./db"` (or `db.store` through a
        // namespace import), where the module's own `store` is an instance
        // of a class of the tree (`export const store = new Store()`): a
        // member of that class, never a same-named method of another.
        if !constructed
            && let Some(name) = instance
            && let Some(bound) = ix.instance_member(
                &b.targets.files.iter().map(|(t, _)| *t).collect::<Vec<_>>(),
                name,
                &|t, written| {
                    let facts = ix.facts.get(&t)?;
                    crate::type_hints::js_module_class_type(facts, written)
                        .map(str::to_string)
                },
                &|t, class| {
                    let mut seen = HashSet::new();
                    ix.js_lookup(t, &[class.to_string()], &r.name, 0, &mut seen)
                },
                bases,
                &r.name,
            )
        {
            return Some(bound);
        }
        if b.targets.files.is_empty() {
            // A package the tree lacks: external. A relative module cgg did
            // not analyze (`types.d.ts`, `data.json`) is decisive only for
            // `mod.f()`; a member of a type or value it declares may be
            // implemented anywhere.
            let decisive = rest.is_empty() && !constructed && b.kind == JsKind::Namespace;
            return match js_unfound(&b.spec) {
                Scoped::Refused(_) if !decisive => None,
                other => Some(other),
            };
        }
        // The receiver is a TypeScript namespace the module writes, whose
        // members are all known: nothing else is one.
        let namespace = match &b.kind {
            JsKind::Named(orig) => with_head(orig, &rest),
            _ => rest.clone(),
        }
        .join(".");
        let in_namespace = |t: FileId| ix.ts_namespace(t, &namespace);
        let pick = ix.js_pick(&b.targets, |t| {
            let mut certain = true;
            let mut ids = match &b.kind {
                JsKind::Namespace => {
                    let mut ids = ix.js_lookup(t, &rest, &r.name, 0, &mut seen);
                    if ids.is_empty() {
                        // CommonJS: `require()` returns `module.exports`,
                        // which may be a class or an object.
                        ids = ix.js_lookup(
                            t,
                            &with_head("default", &rest),
                            &r.name,
                            0,
                            &mut seen,
                        );
                    }
                    if ids.is_empty() && !constructed {
                        // `new ns.Runner()`: the class's constructor, as
                        // for `new Runner()` after a named import; `new
                        // ns.A.Runner()` through a TypeScript namespace.
                        let mut class = rest.clone();
                        class.push(r.name.clone());
                        for ctor in ctor_names {
                            ids = ix.js_lookup(t, &class, ctor, 0, &mut seen);
                            if !ids.is_empty() {
                                break;
                            }
                        }
                    }
                    ids
                }
                JsKind::Default => {
                    let ids = ix.js_lookup(
                        t,
                        &with_head("default", &rest),
                        &r.name,
                        0,
                        &mut seen,
                    );
                    if ids.is_empty() {
                        ix.js_lookup(t, &rest, &r.name, 0, &mut seen)
                    } else {
                        ids
                    }
                }
                JsKind::Named(orig) => {
                    let mut path = with_head(orig, &rest);
                    let mut ids = ix.js_lookup(t, &path, &r.name, 0, &mut seen);
                    if ids.is_empty() && !constructed {
                        // `new A.Runner()`, `A` a TypeScript namespace.
                        path.push(r.name.clone());
                        for ctor in ctor_names {
                            ids = ix.js_lookup(t, &path, ctor, 0, &mut seen);
                            if !ids.is_empty() {
                                break;
                            }
                        }
                    }
                    ids
                }
            };
            if ids.is_empty() && rest.is_empty() && !in_namespace(t) {
                let class = match &b.kind {
                    JsKind::Named(orig) => Some(orig.as_str()),
                    _ => None,
                };
                if let Some(orig) = class.filter(|o| ix.js_owners.contains(&(t, *o))) {
                    // A class: a method it inherits.
                    if let Some(inherited) = bases(orig, &r.name) {
                        ids = inherited;
                        certain = false;
                    }
                } else {
                    // A default-exported instance or object literal, or an
                    // exported object or namespace (`export const api = {
                    // get() {} }`): its members, when they belong to one
                    // owner.
                    ids = ix.js_members_of_one_owner(t, &r.name);
                    certain = false;
                }
            }
            let certain = certain && !ix.js_replaceable(&ids);
            (ids, certain)
        });
        match pick {
            Pick::One(cids, certain) => Some(Scoped::Bound { cids, certain }),
            Pick::Ambiguous => None,
            // Decisive only for `mod.f()` through a namespace binding of a
            // module whose exports cgg can read: anything else — a
            // property path, an instance, a class whose bases may hold the
            // method — keeps the resolver's other readings.
            Pick::Miss if b.targets.files.iter().any(|(t, _)| in_namespace(*t)) => {
                // `new A.C()`, `C` writing no constructor, is told apart
                // from a member `A` does not export.
                let class = format!("{namespace}.{}", r.name);
                let declares = |t| ix.js_declares_class(t, &class);
                Some(if b.targets.files.iter().any(|(t, _)| declares(*t)) {
                    Scoped::NoCtor
                } else {
                    Scoped::Refused(b.spec.clone())
                })
            }
            Pick::Miss => {
                if rest.is_empty()
                    && !constructed
                    && b.kind == JsKind::Namespace
                    && b.targets
                        .files
                        .iter()
                        .any(|(t, _)| ix.js_declares_class(*t, &r.name))
                {
                    // `new ns.Runner()` for a class with no constructor.
                    return Some(Scoped::NoCtor);
                }
                let decisive = rest.is_empty()
                    && !constructed
                    && b.kind == JsKind::Namespace
                    && !b.targets.files.iter().any(|(t, _)| {
                        ix.js_unknown_default(*t) || ix.js_defines_somewhere(*t, &r.name)
                    });
                if !decisive {
                    return None;
                }
                Some(
                    match b
                        .targets
                        .files
                        .iter()
                        .find_map(|(t, _)| ix.js_export_from_dependency(*t, &r.name))
                    {
                        Some(dep) => Scoped::External(dep),
                        None => ix.js_miss(file, b),
                    },
                )
            }
        }
    }

    fn resolve_py(
        &self,
        ix: &ModuleIndex<'_>,
        file: FileId,
        r: &RefRecord,
        rh: &str,
        bases: &dyn Fn(&str, &str) -> Option<Vec<CallableId>>,
    ) -> Option<Scoped> {
        let mut seen = HashSet::new();
        if rh.is_empty() {
            // `from .x import f; f()`: exact, through re-exports; a miss
            // leaves the call to the resolver's other steps.
            if r.dot_call || self.own_defs.contains(r.name.as_str()) {
                return None;
            }
            let path = self.py.get(r.name.as_str())?;
            let mut segs: Vec<String> = path.split('.').map(str::to_string).collect();
            let orig = segs.pop()?;
            if let Some(cids) = ix
                .py_path_lookup(file, &segs, &orig, 0, &mut seen)
                .filter(|ids| !ids.is_empty())
            {
                return Some(Scoped::Bound {
                    cids,
                    certain: true,
                });
            }
            // The name is a module of the tree (`from pkg import config`
            // with a `pkg/config.py`, `import pkg.config as config`) that
            // its package does not re-bind: `config()` calls a module
            // object, which defines no function to bind it to — never a
            // same-named function of another file.
            let abs: Vec<String> = path.split('.').map(str::to_string).collect();
            let is_module = ix.py_split(file, &abs).is_some_and(|(_, k)| k == abs.len())
                && !ix.py_package_binds(&abs);
            return is_module.then(|| Scoped::Refused(path.clone()));
        }
        let head = leading_ident(rh);
        let bound = self.py.get(head)?;
        let mut abs: Vec<String> = bound.split('.').map(str::to_string).collect();
        // Is the binding itself a module (`import pkg`, `from . import
        // helpers`), or a name taken out of one (`from .jobs import
        // Runner`, or `from app import email_service` where the package
        // re-binds `email_service` to an instance)? Only through a module
        // can a miss be a refusal.
        let module_head = ix.py_split(file, &abs).is_some_and(|(_, k)| k == abs.len())
            && !ix.py_package_binds(&abs);
        let (segs, _) = parse_receiver(rh)?;
        // `pkg.Runner().m()`: a call is allowed only as the receiver's
        // last segment — the instance a class builds; any other call is a
        // value of unknown type.
        if segs[..segs.len() - 1].iter().any(|s| s.called) {
            return None;
        }
        abs.extend(segs[1..].iter().map(|s| s.ident.to_string()));
        let (files, k) = ix.py_split(file, &abs)?;
        let rest = &abs[k..];
        let mut found: Vec<Vec<CallableId>> = Vec::new();
        for t in &files {
            let ids = ix.py_lookup(*t, rest, &r.name, 0, &mut seen);
            if !ids.is_empty() && !found.contains(&ids) {
                found.push(ids);
            }
        }
        if found.len() == 1 {
            return Some(Scoped::Bound {
                cids: found.pop().unwrap_or_default(),
                certain: true,
            });
        }
        if !found.is_empty() {
            return None;
        }
        // The path ends in a class the module declares: its bases first.
        let class_based = files.iter().find_map(|t| {
            let p = ix.py_prefix(*t)?;
            ix.py_classes
                .get(format!("{p}.{}", rest.join(".")).as_str())
                .copied()
        });
        if let Some(based) = class_based
            && let Some(class) = rest.last()
        {
            if let Some(inherited) = bases(class, &r.name) {
                return Some(Scoped::Bound {
                    cids: inherited,
                    certain: false,
                });
            }
            // A class with no bases: its method set is what it declares.
            return (module_head && !based).then(|| Scoped::Refused(bound.clone()));
        }
        // `from db import hub; hub.m()` / `db.hub.m()`, where the module's
        // own `hub` is an instance of a dependency's class (`hub = Hub()`,
        // `Hub` from `fancypy`): the call is the dependency's.
        if let [name] = rest
            && let Some(dep) = ix.module_type_dep(files.iter().copied(), name)
        {
            return Some(Scoped::External(dep));
        }
        // `from db import store; store.get()` / `db.store.get()`, where the
        // module's own `store` is an instance of a class of the tree
        // (`store = Store()`): that class's member.
        if let [name] = rest
            && let Some(bound) = ix.instance_member(
                &files,
                name,
                &|_, written| Some(written.to_string()),
                &|t, class| {
                    let mut seen = HashSet::new();
                    let path: Vec<String> =
                        class.split('.').map(str::to_string).collect();
                    ix.py_lookup(t, &path, &r.name, 0, &mut seen)
                },
                bases,
                &r.name,
            )
        {
            return Some(bound);
        }
        // `mod.f()` with the module itself as the receiver is decisive; a
        // path through a module-level value (`mod.instance.m()`) is not.
        (module_head && rest.is_empty()).then(|| Scoped::Refused(bound.clone()))
    }

    fn resolve_go(
        &self,
        ix: &ModuleIndex<'_>,
        file: FileId,
        r: &RefRecord,
        rh: &str,
        bases: &dyn Fn(&str, &str) -> Option<Vec<CallableId>>,
    ) -> Option<Scoped> {
        if rh.is_empty() {
            // A bare name in Go is the calling package's own: the files of
            // its directory under the same package clause.
            if r.dot_call {
                return None;
            }
            let ids = ix.go_same_package(file, &r.name);
            return (!ids.is_empty()).then_some(Scoped::Bound {
                cids: ids,
                certain: true,
            });
        }
        let head = leading_ident(rh);
        let Some(path) = self.go.get(head) else {
            // `c.Get()` where `c` is a package-level `var` another file of
            // the package declares as a dependency's type (`var c =
            // redis.NewClient()`), which this file does not import: the
            // call is the dependency's. (A file importing the package had
            // the variable's type copied in: `share_go_package_types`.)
            if rh == head
                && !r.typed_receiver
                && !r.retyped_receiver
                && let Some(dep) = ix.go_package_var_dep(file, head)
            {
                return Some(Scoped::External(dep));
            }
            // `getCronMap().Start()`, or a local made by that call: a bare
            // call names a function of the calling package, and its value
            // has the type that function declares it returns (WS27).
            let (segs, _) = parse_receiver(rh)?;
            let [f] = segs.as_slice() else {
                return None;
            };
            if !f.called {
                return None;
            }
            let callee = ix.go_same_package(file, f.ident);
            return Self::go_call_result(ix, &callee, r, bases, &|tail| {
                ix.go_same_package(file, tail)
            });
        };
        // A parameter or local named like the import (`c *app.Ctx` in a
        // file importing `c ".../client"`) is the receiver here.
        if self.go_shadow.get(head).is_some_and(|spans| {
            spans
                .iter()
                .any(|(s, e)| *s <= r.site_byte && r.site_byte < *e)
        }) {
            return None;
        }
        let (segs, _) = parse_receiver(rh)?;
        // In module mode an import path no `go.mod` of the tree covers is
        // a dependency (`reflect`), even when a directory shares its name.
        // A package the run walked under `vendor/<import path>` is the
        // tree's own copy of that dependency (`go mod vendor` writes no
        // `go.mod` there), so the import binds to it.
        if !ix.go_by_path.contains_key(path.as_str())
            && self.go_has_module
            && !ix.go_modules.iter().any(|m| {
                path == m || path.strip_prefix(m).is_some_and(|r| r.starts_with('/'))
            })
            && !ix.go_vendored(path)
        {
            return Some(Scoped::External(path.clone()));
        }
        let files = ix.go_files(path);
        if files.is_empty() {
            return Some(Scoped::Refused(path.clone()));
        }
        let found = |ids: Vec<CallableId>, certain: bool| {
            (!ids.is_empty()).then_some(Scoped::Bound { cids: ids, certain })
        };
        match &segs[1..] {
            // `jobs.SpawnJob()`: the package itself is the receiver — the
            // one decisive miss.
            [] if !segs[0].called => {
                let ids = ix.go_lookup(&files, &r.name);
                Some(found(ids, true).unwrap_or_else(|| Scoped::Refused(path.clone())))
            }
            // `jobs.Runner` (a typed receiver): its method, else one its
            // bases declare. A package-level variable (`ttl.CacheDefault`)
            // or a method an embedded field promotes is not provably
            // absent, so a miss keeps the other readings.
            [t] if !t.called => {
                let ids = ix.go_lookup(&files, &format!("{}.{}", t.ident, r.name));
                found(ids, true)
                    .or_else(|| bases(t.ident, &r.name).and_then(|b| found(b, false)))
                    .or_else(|| {
                        Self::go_package_var_member(ix, &files, t.ident, r, bases)
                    })
            }
            // `jobs.NewRunner()`: the method of the type the function
            // declares it returns.
            [f] => {
                let callee = ix.go_lookup(&files, f.ident);
                Self::go_call_result(ix, &callee, r, bases, &|tail| {
                    ix.go_lookup(&files, tail)
                })
            }
            _ => None,
        }
    }

    /// `db.Default.Get()`: the method `r` names on the type of the
    /// package-level `var` `name` one file of the package `files`
    /// declares (`var Default = NewStore()`, `var Other = &Store{}`,
    /// `var C = cache.New()`). A Go variable's type never changes.
    fn go_package_var_member(
        ix: &ModuleIndex<'_>,
        files: &[FileId],
        name: &str,
        r: &RefRecord,
        bases: &dyn Fn(&str, &str) -> Option<Vec<CallableId>>,
    ) -> Option<Scoped> {
        let found = |ids: Vec<CallableId>, certain: bool| {
            (!ids.is_empty()).then_some(Scoped::Instance { cids: ids, certain })
        };
        let mut declared = files
            .iter()
            .filter_map(|f| ix.module_instance(*f, name).map(|(t, _)| (*f, t)));
        let (decl_file, written) = declared.next()?;
        if declared.next().is_some() {
            return None;
        }
        let (pkg_files, tail) = match written.split_once('.') {
            None => (files.to_vec(), written),
            Some((q, tail)) => {
                let (_, qpath, external) = ix
                    .go_imports
                    .get(&decl_file)?
                    .iter()
                    .find(|(n, _, _)| n == q)?;
                if *external {
                    return Some(Scoped::External(qpath.clone()));
                }
                (ix.go_files(qpath), tail)
            }
        };
        if let Some(f) = tail.strip_suffix("()") {
            let callee = ix.go_lookup(&pkg_files, f);
            return Self::go_call_result(ix, &callee, r, bases, &|t| {
                ix.go_lookup(&pkg_files, t)
            })
            .map(|s| match s {
                Scoped::Bound { cids, certain } => Scoped::Instance { cids, certain },
                other => other,
            });
        }
        found(
            ix.go_lookup(&pkg_files, &format!("{tail}.{}", r.name)),
            true,
        )
        .or_else(|| {
            (!ix.owner_members.contains(&(tail, r.name.as_str())))
                .then(|| bases(tail, &r.name).and_then(|b| found(b, false)))
                .flatten()
        })
    }

    /// The method `r` names on the type `callee` declares it returns:
    /// a type of the callee's own package (looked up through `own`), or
    /// one of another package, read through the callee's imports.
    fn go_call_result(
        ix: &ModuleIndex<'_>,
        callee: &[CallableId],
        r: &RefRecord,
        bases: &dyn Fn(&str, &str) -> Option<Vec<CallableId>>,
        own: &dyn Fn(&str) -> Vec<CallableId>,
    ) -> Option<Scoped> {
        let found = |ids: Vec<CallableId>, certain: bool| {
            (!ids.is_empty()).then_some(Scoped::Bound { cids: ids, certain })
        };
        let (cid, ty) = callee.iter().find_map(|c| {
            ix.go_sig
                .get(c)
                .and_then(|s| go_result_type(s))
                .map(|t| (*c, t))
        })?;
        match ty.split_once('.') {
            // The function's own package.
            None => {
                let ids = own(&format!("{ty}.{}", r.name));
                found(ids, true)
                    .or_else(|| bases(&ty, &r.name).and_then(|b| found(b, false)))
            }
            // Another package, read through the callee's imports.
            Some((q, t)) => {
                let callee_file = ix.file_of.get(&cid)?;
                let (_, qpath, external) = ix
                    .go_imports
                    .get(callee_file)?
                    .iter()
                    .find(|(n, _, _)| n == q)?;
                if *external {
                    return Some(Scoped::External(qpath.clone()));
                }
                let qfiles = ix.go_files(qpath);
                found(ix.go_lookup(&qfiles, &format!("{t}.{}", r.name)), true)
            }
        }
    }
}

/// The npm package a JS/TS file belongs to (its `package-name` record).
fn js_package_name(f: &FileFacts) -> Option<&str> {
    f.imports
        .iter()
        .find(|i| i.kind == "package-name")
        .map(|i| i.alias.as_str())
}

/// A JS/TS module no analyzed file is: a relative specifier names a file
/// of the tree that was not analyzed (refused); a bare one names a package
/// the tree does not contain — a dependency (`next/headers`, `lexical`),
/// whatever directory shares its first segment.
fn js_unfound(spec: &str) -> Scoped {
    let relative =
        spec.starts_with("./") || spec.starts_with("../") || spec == "." || spec == "..";
    if relative {
        Scoped::Refused(spec.to_string())
    } else {
        Scoped::External(spec.to_string())
    }
}

/// The parameter names of a signature's parameter list (`def f(self, a,
/// b=1)`, `function f(a, {b})`, `(c: Ctx, ...rest) =>`): each piece's
/// leading identifier.
fn param_names(sig: &str) -> Vec<&str> {
    let Some(open) = sig.find('(') else {
        return Vec::new();
    };
    let Some(len) = group_end(&sig[open..], b'(', b')') else {
        return Vec::new();
    };
    let inner = &sig[open + 1..open + len];
    let mut out = Vec::new();
    let mut depth = 0i32;
    let mut start = 0usize;
    let bytes = inner.as_bytes();
    for i in 0..=bytes.len() {
        let at_end = i == bytes.len();
        if !at_end {
            match bytes[i] {
                b'(' | b'[' | b'{' | b'<' => depth += 1,
                b')' | b']' | b'}' | b'>' => depth -= 1,
                _ => {}
            }
        }
        if at_end || (bytes[i] == b',' && depth == 0) {
            let piece = inner[start..i].trim().trim_start_matches(['*', '.', '&']);
            let ident = leading_ident(piece);
            if !ident.is_empty() {
                out.push(ident);
            }
            start = i + 1;
        }
    }
    out
}

/// The names a Go import binds: its alias, or (unaliased) the path's last
/// element and the package name it implies. `_` and `.` bind none.
pub(crate) fn go_import_names(path: &str, alias: &str) -> Vec<String> {
    if !alias.is_empty() {
        return if alias == "_" || alias == "." {
            Vec::new()
        } else {
            vec![alias.to_string()]
        };
    }
    let raw_last = path.rsplit('/').next().unwrap_or(path).to_string();
    let pkg = crate::heads::go_package_name(path);
    if pkg == raw_last {
        vec![raw_last]
    } else {
        vec![raw_last, pkg]
    }
}

/// `[head, rest…]`.
fn with_head(head: &str, rest: &[String]) -> Vec<String> {
    let mut p = vec![head.to_string()];
    p.extend(rest.iter().cloned());
    p
}

/// `orig as alias` → `(orig, alias)`; `name` → `(name, name)`.
fn split_as(item: &str) -> (&str, &str) {
    match item.split_once(" as ") {
        Some((o, a)) => (o.trim(), a.trim()),
        None => (item.trim(), item.trim()),
    }
}

/// Whether an import record's `alias` (`f`, `a, b as c`) binds `name`.
fn import_binds(alias: &str, name: &str) -> bool {
    alias.split(',').any(|item| split_as(item.trim()).1 == name)
}

/// The leading identifier of a receiver expression.
fn leading_ident(rh: &str) -> &str {
    let end = rh
        .char_indices()
        .find(|(_, c)| !(c.is_alphanumeric() || *c == '_' || *c == '$'))
        .map_or(rh.len(), |(i, _)| i);
    &rh[..end]
}

/// The specifier and what follows of `require('./m').api`.
pub(crate) fn loaded_module(expr: &str) -> Option<(&str, &str)> {
    let inner = expr.strip_prefix("require(")?;
    let quote = inner.chars().next().filter(|c| matches!(c, '\'' | '"'))?;
    let (spec, rest) = inner[1..].split_once(quote)?;
    let rest = rest.strip_prefix(')')?;
    (!spec.is_empty() && (rest.is_empty() || rest.starts_with('.')))
        .then_some((spec, rest))
}

/// A receiver written as a dotted path of identifiers, each optionally
/// followed by one argument list (`pkg.sub.Runner()`, `jobs.NewRunner()`).
/// `None` for anything else — an index, a literal, a nested expression.
/// The flag says whether any segment is called.
fn parse_receiver(rh: &str) -> Option<(Vec<Seg<'_>>, bool)> {
    let bytes = rh.as_bytes();
    let mut segs = Vec::new();
    let mut i = 0usize;
    let mut any_call = false;
    loop {
        let start = i;
        while i < bytes.len()
            && (bytes[i].is_ascii_alphanumeric() || matches!(bytes[i], b'_' | b'$'))
        {
            i += 1;
        }
        // Non-ASCII identifiers: take the run of non-separator chars.
        while i < bytes.len() && bytes[i] >= 0x80 {
            i += 1;
            while i < bytes.len()
                && (bytes[i].is_ascii_alphanumeric()
                    || matches!(bytes[i], b'_' | b'$')
                    || bytes[i] >= 0x80)
            {
                i += 1;
            }
        }
        if i == start {
            return None;
        }
        let ident = rh.get(start..i)?;
        let mut called = false;
        if i < bytes.len() && bytes[i] == b'(' {
            let mut depth = 0i32;
            let mut j = i;
            while j < bytes.len() {
                match bytes[j] {
                    b'(' => depth += 1,
                    b')' => {
                        depth -= 1;
                        if depth == 0 {
                            break;
                        }
                    }
                    _ => {}
                }
                j += 1;
            }
            if depth != 0 {
                return None;
            }
            i = j + 1;
            called = true;
            any_call = true;
        }
        segs.push(Seg { ident, called });
        if i == bytes.len() {
            break;
        }
        if bytes[i] != b'.' {
            return None;
        }
        i += 1;
    }
    Some((segs, any_call))
}

/// The type a Go function declares it returns, unwrapped to a nominal
/// name: `func NewRunner() *Runner` → `Runner`, `func Open(p string)
/// (*DB, error)` → `DB`, `func New() *pkg.T[K]` → `pkg.T`.
pub(crate) fn go_result_type(sig: &str) -> Option<String> {
    let s = sig.trim();
    let s = s.strip_prefix("func")?.trim_start();
    // Skip a method receiver.
    let s = if s.starts_with('(') {
        &s[group_end(s, b'(', b')')? + 1..]
    } else {
        s
    };
    let s = s.trim_start();
    // Name and type parameters.
    let name_end = s.find(['(', '['])?;
    let mut rest = &s[name_end..];
    if rest.starts_with('[') {
        rest = &rest[group_end(rest, b'[', b']')? + 1..];
    }
    let rest = rest.trim_start();
    if !rest.starts_with('(') {
        return None;
    }
    let after = rest[group_end(rest, b'(', b')')? + 1..].trim();
    let after = after.split('{').next().unwrap_or("").trim();
    let first = if let Some(inner) = after.strip_prefix('(') {
        let end = inner.rfind(')')?;
        let inner = &inner[..end];
        let first = inner.split(',').next().unwrap_or("").trim();
        // `(r *Runner, err error)`: a named result.
        first.rsplit(' ').next().unwrap_or(first).trim()
    } else {
        after
    };
    let ty = first.trim_start_matches('*').trim();
    let ty = ty.split('[').next().unwrap_or(ty).trim();
    let ok = !ty.is_empty()
        && ty
            .chars()
            .all(|c| c.is_alphanumeric() || c == '_' || c == '.');
    ok.then(|| ty.to_string())
}

/// Index of the delimiter closing the group `s` opens with `open`.
fn group_end(s: &str, open: u8, close: u8) -> Option<usize> {
    let mut depth = 0i32;
    for (i, b) in s.bytes().enumerate() {
        if b == open {
            depth += 1;
        } else if b == close {
            depth -= 1;
            if depth == 0 {
                return Some(i);
            }
        }
    }
    None
}

fn strip_js_ext(name: &str) -> &str {
    match name.rsplit_once('.') {
        Some((stem, ext)) if JS_EXTS.contains(&ext) && !stem.is_empty() => stem,
        _ => name,
    }
}

/// Resolve `.` and `..` without touching the filesystem; a `..` above the
/// first component is kept.
pub(crate) fn normalize(p: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for c in p.components() {
        match c {
            Component::CurDir => {}
            Component::ParentDir => {
                if matches!(out.components().next_back(), Some(Component::Normal(_))) {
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

fn normal_components(p: &Path) -> Vec<String> {
    p.components()
        .filter_map(|c| match c {
            Component::Normal(s) => s.to_str().map(str::to_string),
            _ => None,
        })
        .collect()
}

/// What a JS/TS module file does with a name it exports, beyond a plain
/// top-level declaration (read by the externals pass, which follows an
/// imported value back to the file that binds it).
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum JsExportHop {
    /// `export { local as name }`: the file's own `local`.
    Local(String),
    /// `export { orig as name } from 'spec'`, or `export * from 'spec'`
    /// (`orig` = `name`): `orig` of those files.
    From(String, Vec<FileId>),
}

/// How a JS/TS file's import binds a local name.
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum JsImportOf {
    /// `import * as m`, `const m = require(…)`: the module itself.
    Namespace,
    /// `import { orig as m }`: one export.
    Named(String),
}

/// Lookups the externals pass reads ([`crate::externals`]'s imported
/// receivers): the same tables the resolver's module scoping reads,
/// exposed without its callable lookups.
impl ModuleIndex<'_> {
    /// Python: the module files a dotted path names, and how many of its
    /// segments that module spells (see [`Self::py_split`]).
    pub(crate) fn py_module_split(
        &self,
        caller: FileId,
        segs: &[String],
    ) -> Option<(Vec<FileId>, usize)> {
        self.py_split(caller, segs)
    }

    /// Python: the files whose names `file` takes whole (`from m import
    /// *`); empty when one such module is not the tree's, which could
    /// supply any name.
    pub(crate) fn py_star_files(&self, file: FileId) -> Vec<FileId> {
        let mut out: Vec<FileId> = Vec::new();
        let froms = self.py_from.get(&file).map(Vec::as_slice).unwrap_or(&[]);
        for (_, module, _) in froms.iter().filter(|(_, _, o)| o == "*") {
            let segs: Vec<String> = module.split('.').map(str::to_string).collect();
            match self.py_split(file, &segs) {
                Some((files, k)) if k == segs.len() => out.extend(files),
                _ => return Vec::new(),
            }
        }
        out.sort();
        out.dedup();
        out
    }

    /// Go: the files of the package an import path names.
    pub(crate) fn go_package_files(&self, path: &str) -> Vec<FileId> {
        self.go_files(path)
    }

    /// Go: the other files of `file`'s package (its directory, its
    /// package clause); a test file's only when `file` is one too.
    pub(crate) fn go_package_siblings(&self, file: FileId) -> Vec<FileId> {
        let (Some(path), Some(pkg)) = (self.paths.get(&file), self.go_pkg.get(&file))
        else {
            return Vec::new();
        };
        let Some(dir) = path.parent().map(normalize) else {
            return Vec::new();
        };
        let is_test = |f: &FileId| {
            self.paths
                .get(f)
                .and_then(|p| p.file_name())
                .and_then(|n| n.to_str())
                .is_some_and(|n| n.ends_with("_test.go"))
        };
        let caller_test = is_test(&file);
        let mut out: Vec<FileId> = self
            .go_dir_files
            .get(&dir)
            .into_iter()
            .flatten()
            .copied()
            .filter(|f| *f != file && self.go_pkg.get(f) == Some(pkg))
            .filter(|f| caller_test || !is_test(f))
            .collect();
        out.sort();
        out
    }

    /// Lua: the files a `require` names.
    pub(crate) fn lua_module_files(&self, module: &str) -> Vec<FileId> {
        self.lua_files(module)
    }

    /// JS/TS: how `file` exports `name` other than as a declaration of
    /// its own: a local rename, a named re-export, or each `export *`.
    pub(crate) fn js_export_hops(&self, file: FileId, name: &str) -> Vec<JsExportHop> {
        let Some(ex) = self.js_exports.get(&file) else {
            return Vec::new();
        };
        let mut out = Vec::new();
        for (exported, local) in &ex.local {
            if exported == name && local != name {
                out.push(JsExportHop::Local(local.clone()));
            }
        }
        for (exported, orig, files) in &ex.named {
            if exported == name {
                out.push(JsExportHop::From(orig.clone(), files.clone()));
            }
        }
        for files in &ex.star {
            out.push(JsExportHop::From(name.to_string(), files.clone()));
        }
        out
    }
}

impl FileModules {
    /// Python: the absolute dotted path a workspace import binds `name`
    /// to (`from core import hub` → `core.hub`).
    pub(crate) fn py_binding(&self, name: &str) -> Option<&str> {
        self.py.get(name).map(String::as_str)
    }

    /// Go: the workspace import path `name` binds.
    pub(crate) fn go_binding(&self, name: &str) -> Option<&str> {
        self.go.get(name).map(String::as_str)
    }

    /// Lua: the module a `require` bound to `name`.
    pub(crate) fn lua_binding(&self, name: &str) -> Option<&str> {
        self.lua.get(name).map(String::as_str)
    }

    /// Whether an import of the file binds the head of a call: of its
    /// receiver, or the bare name.
    pub(crate) fn binds_js(&self, receiver: &str, name: &str) -> bool {
        let head = match receiver {
            "" => name,
            r => leading_ident(r.strip_prefix("new ").unwrap_or(r)),
        };
        self.js.contains_key(head)
    }

    /// JS/TS: what a workspace import binds `name` to, and the files its
    /// specifier names when they are one exact file (a relative path, a
    /// workspace package's own entry).
    pub(crate) fn js_binding(&self, name: &str) -> Option<(JsImportOf, FileId)> {
        let b = self.js.get(name)?;
        let [(file, _)] = b.targets.files.as_slice() else {
            return None;
        };
        if !b.targets.exact {
            return None;
        }
        let kind = match &b.kind {
            JsKind::Namespace => JsImportOf::Namespace,
            JsKind::Named(orig) => JsImportOf::Named(orig.clone()),
            JsKind::Default => return None,
        };
        Some((kind, *file))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn segs(rh: &str) -> Option<Vec<(String, bool)>> {
        parse_receiver(rh).map(|(s, _)| {
            s.into_iter()
                .map(|x| (x.ident.to_string(), x.called))
                .collect()
        })
    }

    #[test]
    fn receiver_paths_and_the_shapes_that_are_not_paths() {
        assert_eq!(segs("svc"), Some(vec![("svc".into(), false)]));
        assert_eq!(
            segs("pkg.sub.Runner(cfg.x, 1)"),
            Some(vec![
                ("pkg".into(), false),
                ("sub".into(), false),
                ("Runner".into(), true)
            ])
        );
        assert_eq!(
            segs("jobs.NewRunner()"),
            Some(vec![("jobs".into(), false), ("NewRunner".into(), true)])
        );
        for not_a_path in ["a[0]", "a.b[1].c", "(x)", "a.", "a..b", "f(", "\"s\"", ""] {
            assert_eq!(segs(not_a_path), None, "{not_a_path}");
        }
    }

    #[test]
    fn go_result_types() {
        let t = |s: &str| go_result_type(s);
        assert_eq!(t("func NewRunner() *Runner").as_deref(), Some("Runner"));
        assert_eq!(t("func Open(p string) (*DB, error)").as_deref(), Some("DB"));
        assert_eq!(
            t("func Open(p string) (db *DB, err error)").as_deref(),
            Some("DB")
        );
        assert_eq!(
            t("func New[K comparable](k K) *Box[K] {").as_deref(),
            Some("Box")
        );
        assert_eq!(
            t("func (s *S) Client() *http.Client").as_deref(),
            Some("http.Client")
        );
        assert_eq!(t("func Do()"), None);
        assert_eq!(t("func Each(f func(int)) []T"), None);
    }

    #[test]
    fn python_relative_imports_are_made_absolute() {
        let mut ix = ModuleIndex::default();
        let (init, module) = (FileId::new(1), FileId::new(2));
        ix.py_module_of.insert(init, ("pkg.sub", true));
        ix.py_module_of.insert(module, ("pkg.sub.mod", false));
        assert_eq!(ix.py_abs(module, ".").as_deref(), Some("pkg.sub"));
        assert_eq!(ix.py_abs(module, ".jobs").as_deref(), Some("pkg.sub.jobs"));
        assert_eq!(ix.py_abs(module, "..core").as_deref(), Some("pkg.core"));
        assert_eq!(ix.py_abs(init, ".jobs").as_deref(), Some("pkg.sub.jobs"));
        assert_eq!(ix.py_abs(module, "....x"), None);
        assert_eq!(ix.py_abs(module, "abs.mod").as_deref(), Some("abs.mod"));
    }

    #[test]
    fn py_split_falls_back_to_the_written_path_for_namespace_packages() {
        // PEP 420: no `__init__.py` anywhere above `pkg/`, so the module
        // table holds bare stems only (`sampler_helpers`) and a written
        // `pkg.sampler_helpers` names a file the table never registered.
        let mut ix = ModuleIndex::default();
        let (caller, helper) = (FileId::new(1), FileId::new(2));
        ix.paths.insert(caller, Path::new("main.py"));
        ix.paths.insert(helper, Path::new("pkg/sampler_helpers.py"));
        ix.py_module_of.insert(helper, ("sampler_helpers", false));
        ix.py_by_module
            .entry("sampler_helpers")
            .or_default()
            .push(helper);
        ix.py_by_path
            .insert("pkg/sampler_helpers.py".into(), helper);
        assert_eq!(
            ix.py_split(caller, &["pkg".into(), "sampler_helpers".into()]),
            Some((vec![helper], 2)),
            "the written path is the module the call goes through"
        );
        assert_eq!(
            ix.py_split(caller, &["pkg".into(), "missing".into()]),
            None,
            "a path no file carries stays a miss"
        );
        assert_eq!(
            ix.py_split(caller, &["pkg".into()]),
            None,
            "a package directory without `__init__.py` binds nothing"
        );
    }

    #[test]
    fn py_split_module_table_beats_the_path_fallback() {
        // A proper package registers its module; the module hit wins over
        // any path form, and the fallback only fills the table's gaps.
        let mut ix = ModuleIndex::default();
        let (caller, leaf) = (FileId::new(1), FileId::new(2));
        ix.paths.insert(caller, Path::new("main.py"));
        ix.paths.insert(leaf, Path::new("pkg/mod.py"));
        ix.py_module_of.insert(leaf, ("pkg.mod", false));
        ix.py_by_module.entry("pkg.mod").or_default().push(leaf);
        ix.py_by_path.insert("pkg/mod.py".into(), leaf);
        assert_eq!(
            ix.py_split(caller, &["pkg".into(), "mod".into()]),
            Some((vec![leaf], 2))
        );
    }
}
